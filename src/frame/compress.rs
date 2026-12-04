use std::{
    fmt,
    hash::Hasher,
    io::{self, Write},
};
use twox_hash::XxHash32;

use lz4rip_core::{CompressError, Sink, SliceSink, WINDOW_SIZE};
use lz4rip_encode::{
    HashTableU32, Profile, RatioTable, StandardTable, compress_into_sink_with_dict,
    compress_into_sink_with_table, compress_ratio_into_sink_with_dict,
    compress_ratio_into_sink_with_table, compress_standard_into_sink_with_dict,
    compress_standard_into_sink_with_table, get_maximum_output_size, seed_table_with_input,
};

use super::Error;
use super::{
    BlockSize,
    header::{BLOCK_INFO_SIZE, BlockInfo, BlockMode, FrameInfo, MAX_FRAME_INFO_SIZE},
};

fn vec_sink_for_compression(
    vec: &mut Vec<u8>,
    offset: usize,
    pos: usize,
    required_capacity: usize,
) -> SliceSink<'_> {
    vec.resize(offset + required_capacity, 0);
    SliceSink::new(&mut vec[offset..], pos)
}

/// The sink a block compresses into. A block that would not come out
/// smaller than its input is stored uncompressed, so the compressor stops
/// before copying its final literal run (see [`Sink::STOP_IF_NOT_SMALLER`]).
/// On incompressible input that run is the whole block. Only for blocks that
/// compress from position 0 of their input: independent ones and a frame's
/// first block, in the fast and standard profiles: in the ratio profile it
/// made compressible blocks 2-6% slower (numaflow, fat LTO), so those keep
/// `SliceSink`.
struct BlockSink<'a>(SliceSink<'a>);

impl Sink for BlockSink<'_> {
    const STOP_IF_NOT_SMALLER: bool = true;

    #[inline]
    fn push(&mut self, byte: u8) {
        self.0.push(byte);
    }

    #[inline]
    fn pos(&self) -> usize {
        self.0.pos()
    }

    #[inline]
    fn capacity(&self) -> usize {
        self.0.capacity()
    }

    #[inline]
    fn extend_from_slice(&mut self, data: &[u8]) {
        self.0.extend_from_slice(data);
    }

    #[inline]
    fn extend_from_slice_wild(&mut self, data: &[u8], copy_len: usize) {
        self.0.extend_from_slice_wild(data, copy_len);
    }

    #[inline]
    fn extend_from_within_overlapping(&mut self, start: usize, num_bytes: usize) {
        self.0.extend_from_within_overlapping(start, num_bytes);
    }

    #[inline]
    fn output_mut_with_pos(&mut self) -> (&mut [u8], &mut usize) {
        self.0.output_mut_with_pos()
    }
}

/// The encoder's hash table for blocks that need one (see `write_block`),
/// per profile.
enum CompressionTable {
    Fast(HashTableU32),
    Standard(StandardTable),
    Ratio(RatioTable),
}

impl CompressionTable {
    /// NOTE: with the ratio profile, a frame's second block makes a 64 KB
    /// table. Kept: it serves every later block of the frame.
    fn new(profile: Profile) -> Self {
        match profile {
            Profile::Ratio => Self::Ratio(RatioTable::new()),
            Profile::Standard => Self::Standard(StandardTable::new()),
            _ => Self::Fast(HashTableU32::new()),
        }
    }

    fn clear(&mut self) {
        match self {
            Self::Fast(t) => t.clear(),
            Self::Standard(t) => t.clear(),
            Self::Ratio(t) => t.clear(),
        }
    }

    fn reposition(&mut self, offset: u32) {
        match self {
            Self::Fast(t) => t.reposition(offset),
            Self::Standard(t) => t.reposition(offset),
            Self::Ratio(t) => t.reposition(offset),
        }
    }

    fn seed(&mut self, input: &[u8], input_stream_offset: usize) {
        match self {
            Self::Fast(t) => seed_table_with_input(t, input, input_stream_offset),
            Self::Standard(t) => seed_table_with_input(t, input, input_stream_offset),
            Self::Ratio(t) => seed_table_with_input(t, input, input_stream_offset),
        }
    }
}

/// The encoder's table for `profile`, made by the first block that needs it
/// and cleared when a previous frame may have left entries in it.
fn block_table<'a>(
    table: &'a mut Option<CompressionTable>,
    dirty: &mut bool,
    profile: Profile,
) -> &'a mut CompressionTable {
    let table = table.get_or_insert_with(|| CompressionTable::new(profile));
    if core::mem::take(dirty) {
        table.clear();
    }
    table
}

/// A writer for compressing a LZ4 stream.
///
/// This `FrameEncoder` wraps any other writer that implements `io::Write`.
/// Bytes written to this writer are compressed using the [LZ4 frame
/// format](https://github.com/lz4/lz4/blob/dev/doc/lz4_Frame_format.md).
///
/// Writes are buffered automatically, so there's no need to wrap the given
/// writer in a `std::io::BufWriter`.
///
/// To ensure a well formed stream the encoder must be finalized by calling
/// either the [`finish()`], [`try_finish()`], or [`auto_finish()`] methods.
///
/// After a write, flush, or finalization error, the encoder cannot be reused.
/// Later operations return errors. Use [`into_inner`](Self::into_inner) to
/// recover the writer and discard the incomplete frame.
///
/// [`finish()`]: Self::finish
/// [`try_finish()`]: Self::try_finish
/// [`auto_finish()`]: Self::auto_finish
///
/// # Example 1
/// Compressing data into a file.
///
/// ```no_run
/// use std::io::Write;
/// let compressed_file = std::fs::File::create("datafile").unwrap();
/// let mut compressor = lz4rip::frame::FrameEncoder::new(compressed_file);
/// compressor.write_all(b"Hello, world!").unwrap();
/// compressor.finish().unwrap();
/// ```
///
/// # Example 2
/// Compressing multiple writes using linked blocks.
///
/// ```no_run
/// use std::io::Write;
/// let compressed_file = std::fs::File::create("datafile").unwrap();
/// let mut frame_info = lz4rip::frame::FrameInfo::new();
/// frame_info.block_mode = lz4rip::frame::BlockMode::Linked;
/// let mut compressor = lz4rip::frame::FrameEncoder::with_frame_info(frame_info, compressed_file);
/// for i in 0..10u64 {
///     write!(compressor, "record {i}\n").unwrap();
/// }
/// compressor.finish().unwrap();
/// ```
pub struct FrameEncoder<W: io::Write> {
    src: Vec<u8>,
    src_start: usize,
    src_end: usize,
    ext_dict_offset: usize,
    ext_dict_len: usize,
    src_stream_offset: usize,
    profile: Profile,
    w: W,
    content_hasher: XxHash32,
    content_len: u64,
    dst: Vec<u8>,
    /// Made by the first block that needs it. A frame of one small
    /// independent block never does. Declared after the buffers, so it is
    /// freed after them: it is allocated last, so it sits at the heap top,
    /// and freeing it first made glibc trim the heap twice per frame.
    compression_table: Option<CompressionTable>,
    /// Set when a frame starts after one that may have used the table. The
    /// next block that uses it clears it first, so frames that never do
    /// (one small independent block) skip the clear.
    table_dirty: bool,
    is_frame_open: bool,
    failed: bool,
    data_to_frame_written: bool,
    frame_info: FrameInfo,
    /// Set when the encoder was made with [`BlockSize::Auto`]: each frame
    /// picks its block size from its first write.
    auto_block_size: bool,
    dict: Vec<u8>,
}

/// The least `src` takes when it grows. Serde writes a field or a byte at a
/// time, and from nothing, `src` would grow ten times for a 1 KiB message.
const MIN_SRC_CAPACITY: usize = 1024;

impl<W: io::Write> FrameEncoder<W> {
    /// The most bytes `src` holds: one block, or with linked blocks two
    /// blocks and the window before them.
    fn src_limit(&self) -> usize {
        let max_block_size = self.frame_info.block_size.get_size();
        if self.frame_info.block_mode == BlockMode::Linked {
            max_block_size * 2 + WINDOW_SIZE
        } else {
            max_block_size
        }
    }

    /// Grows `src` to hold `end` bytes. During a frame's first block it
    /// doubles from what the data needs, so a frame of one small message
    /// allocates little. A later block makes the frame a stream, so `src`
    /// then takes its whole limit at once.
    #[cold]
    #[inline(never)]
    fn grow_src(&mut self, end: usize) {
        let limit = self.src_limit();
        debug_assert!(end <= limit);
        let capacity = if self.content_len == 0 {
            (self.src.capacity() * 2)
                .max(MIN_SRC_CAPACITY)
                .min(limit)
                .max(end)
        } else {
            limit
        };
        self.src.reserve_exact(capacity - self.src.len());
    }

    /// Returns a wrapper around `self` that will finish the stream on drop.
    pub fn auto_finish(self) -> AutoFinishEncoder<W> {
        AutoFinishEncoder {
            encoder: Some(self),
        }
    }

    /// Creates a new Encoder with the specified FrameInfo.
    pub fn with_frame_info(frame_info: FrameInfo, wtr: W) -> Self {
        FrameEncoder {
            src: Vec::new(),
            w: wtr,
            compression_table: None,
            table_dirty: false,
            profile: Profile::Fast,
            content_hasher: XxHash32::with_seed(0),
            content_len: 0,
            dst: Vec::new(),
            is_frame_open: false,
            failed: false,
            data_to_frame_written: false,
            auto_block_size: frame_info.block_size == BlockSize::Auto,
            frame_info,
            src_start: 0,
            src_end: 0,
            ext_dict_offset: 0,
            ext_dict_len: 0,
            src_stream_offset: 0,
            dict: Vec::new(),
        }
    }

    /// Creates a new Encoder with the default settings.
    pub fn new(wtr: W) -> Self {
        Self::with_frame_info(Default::default(), wtr)
    }

    /// Creates a new Encoder that compresses every block using the supplied external
    /// dictionary.
    ///
    /// When `frame_info` is `None`, uses default settings with
    /// [`BlockMode::Independent`]. When `Some`, the supplied settings are used.
    pub fn with_dictionary(
        wtr: W,
        dict: &[u8],
        dict_id: u32,
        frame_info: Option<FrameInfo>,
    ) -> Result<Self, Error> {
        let mut frame_info = frame_info.unwrap_or_default();
        frame_info.dict_id = Some(dict_id);
        let mut enc = Self::with_frame_info(frame_info, wtr);
        enc.dict = dict.to_vec();
        Ok(enc)
    }

    /// Compress with `profile` (default [`Profile::Fast`]). A frame's first
    /// block, when independent and under 64 KiB, compresses as
    /// [`Profile::compress_into`](crate::block::Profile::compress_into) does.
    /// Other blocks compress as it compresses inputs from 64 KiB, the ratio
    /// profile as it compresses inputs over 4 KiB. Decoding is unchanged.
    ///
    /// Call it before the first write. Called later, it applies from the next
    /// block, which then finds no matches in earlier blocks.
    ///
    /// ```
    /// use std::io::Write;
    /// use lz4rip::{Profile, frame::FrameEncoder};
    ///
    /// let mut enc = FrameEncoder::new(Vec::new()).profile(Profile::Standard);
    /// enc.write_all(b"Hello, world! Hello, world!").unwrap();
    /// let compressed = enc.finish().unwrap();
    /// ```
    #[must_use]
    pub fn profile(mut self, profile: Profile) -> Self {
        self.profile = profile;
        self.compression_table = None;
        self.table_dirty = false;
        self
    }

    /// Compress with the ratio profile: smaller output, slower compression.
    /// The same as [`profile`](Self::profile)`(Profile::Ratio)`.
    ///
    /// ```
    /// use std::io::Write;
    /// let mut enc = lz4rip::frame::FrameEncoder::new(Vec::new()).ratio_profile();
    /// enc.write_all(b"Hello, world! Hello, world!").unwrap();
    /// let compressed = enc.finish().unwrap();
    /// ```
    #[must_use]
    pub fn ratio_profile(self) -> Self {
        self.profile(Profile::Ratio)
    }

    /// The frame information used by this Encoder.
    pub fn frame_info(&self) -> &FrameInfo {
        &self.frame_info
    }

    /// Consumes this encoder, flushing internal buffer and writing stream terminator.
    pub fn finish(mut self) -> Result<W, Error> {
        self.try_finish()?;
        Ok(self.w)
    }

    /// Attempt to finish this output stream, flushing internal buffer and writing stream
    /// terminator.
    pub fn try_finish(&mut self) -> Result<(), Error> {
        self.flush()?;
        if !self.is_frame_open && self.data_to_frame_written {
            return Ok(());
        }
        self.failed = true;
        if !self.is_frame_open {
            self.begin_frame(0)?;
        }
        self.end_frame()?;
        self.data_to_frame_written = true;
        self.failed = false;
        Ok(())
    }

    /// Returns the underlying writer _without_ flushing the stream.
    pub fn into_inner(self) -> W {
        self.w
    }

    /// Gets a reference to the underlying writer in this encoder.
    pub fn get_ref(&self) -> &W {
        &self.w
    }

    /// Gets a mutable reference to the underlying writer in this encoder.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.w
    }

    fn end_frame(&mut self) -> Result<(), Error> {
        debug_assert!(self.is_frame_open);
        if let Some(expected) = self.frame_info.content_size
            && expected != self.content_len
        {
            return Err(Error::ContentLengthError {
                expected,
                actual: self.content_len,
            });
        }

        let mut block_info_buffer = [0u8; BLOCK_INFO_SIZE];
        BlockInfo::EndMark.write(&mut block_info_buffer[..])?;
        self.w.write_all(&block_info_buffer[..])?;
        if self.frame_info.content_checksum {
            let content_checksum = self.content_hasher.finish() as u32;
            self.w.write_all(&content_checksum.to_le_bytes())?;
        }

        self.is_frame_open = false;
        Ok(())
    }

    #[cfg(target_pointer_width = "32")]
    #[inline]
    fn add_stream_offset(&mut self, delta: usize) -> io::Result<()> {
        self.src_stream_offset = self
            .src_stream_offset
            .checked_add(delta)
            .ok_or(Error::CompressionError(CompressError::InputTooLarge))?;
        Ok(())
    }

    fn begin_frame(&mut self, buf_len: usize) -> io::Result<()> {
        if self.auto_block_size {
            self.frame_info.block_size = BlockSize::from_buf_length(buf_len);
        }
        let mut frame_info_buffer = [0u8; MAX_FRAME_INFO_SIZE];
        let size = self.frame_info.write(&mut frame_info_buffer)?;
        self.w.write_all(&frame_info_buffer[..size])?;

        if self.content_len != 0 {
            self.content_len = 0;
            self.src_stream_offset = 0;
            self.src.clear();
            self.src_start = 0;
            self.src_end = 0;
            self.ext_dict_offset = 0;
            self.ext_dict_len = 0;
            self.content_hasher = XxHash32::with_seed(0);
            self.table_dirty = self.compression_table.is_some();
        }
        self.is_frame_open = true;
        Ok(())
    }

    fn write_block(&mut self) -> io::Result<()> {
        debug_assert!(self.is_frame_open);
        let max_block_size = self.frame_info.block_size.get_size();
        debug_assert!(self.src_end - self.src_start <= max_block_size);

        #[cfg(target_pointer_width = "32")]
        let should_reposition = {
            let reposition_threshold = u32::MAX as usize / 2;
            self.src_stream_offset
                >= reposition_threshold.saturating_sub(max_block_size + WINDOW_SIZE)
        };
        #[cfg(not(target_pointer_width = "32"))]
        let should_reposition =
            self.src_stream_offset + max_block_size + WINDOW_SIZE >= u32::MAX as usize / 2;

        if should_reposition {
            if let Some(table) = &mut self.compression_table {
                table.reposition((self.src_stream_offset - self.ext_dict_len) as _);
            }
            self.src_stream_offset = self.ext_dict_len;
        }

        let input = &self.src[..self.src_end];
        let src = &input[self.src_start..];

        let dst_required_size = get_maximum_output_size(src.len());
        let first_frame_block = self.content_len == 0;

        let sink = vec_sink_for_compression(&mut self.dst, 0, 0, dst_required_size);
        let ext_dict = &self.src[self.ext_dict_offset..self.ext_dict_offset + self.ext_dict_len];
        let independent = self.frame_info.block_mode == BlockMode::Independent;
        let compress_result = if !self.dict.is_empty() && (independent || first_frame_block) {
            debug_assert_eq!(self.ext_dict_len, 0);
            match self.profile {
                Profile::Ratio => {
                    compress_ratio_into_sink_with_dict::<true>(src, &mut { sink }, &self.dict)
                }
                Profile::Standard => compress_standard_into_sink_with_dict::<true>(
                    src,
                    &mut BlockSink(sink),
                    &self.dict,
                ),
                _ => compress_into_sink_with_dict::<true>(src, &mut BlockSink(sink), &self.dict),
            }
        } else if independent && first_frame_block && src.len() < u16::MAX as usize {
            // A frame's first independent block under 64 KiB compresses as
            // the block API does: its small-input tables are faster and find
            // more matches, a frame of one block allocates no table of its
            // own, and a kept encoder writes what a fresh one does. Later
            // blocks share one table, which they need not clear.
            match self.profile {
                Profile::Ratio => {
                    compress_ratio_into_sink_with_dict::<false>(src, &mut { sink }, b"")
                }
                Profile::Standard => {
                    compress_standard_into_sink_with_dict::<false>(src, &mut BlockSink(sink), b"")
                }
                _ => compress_into_sink_with_dict::<false>(src, &mut BlockSink(sink), b""),
            }
        } else if self.ext_dict_len != 0 {
            debug_assert_eq!(self.frame_info.block_mode, BlockMode::Linked);
            let (start, offset) = (self.src_start, self.src_stream_offset);
            let profile = self.profile;
            let sink = &mut { sink };
            match block_table(&mut self.compression_table, &mut self.table_dirty, profile) {
                CompressionTable::Fast(t) => compress_into_sink_with_table::<true, true, false, _>(
                    input, start, sink, t, ext_dict, offset,
                ),
                CompressionTable::Standard(t) => {
                    compress_standard_into_sink_with_table::<true, true, _>(
                        input, start, sink, t, ext_dict, offset,
                    )
                }
                CompressionTable::Ratio(t) => compress_ratio_into_sink_with_table::<true, true, _>(
                    input, start, sink, t, ext_dict, offset,
                ),
            }
        } else {
            let (start, offset) = (self.src_start, self.src_stream_offset);
            let profile = self.profile;
            let table = block_table(&mut self.compression_table, &mut self.table_dirty, profile);
            if start == 0 && profile != Profile::Ratio {
                let sink = &mut BlockSink(sink);
                // A frame's first block finds the table clean at offset 0. An
                // independent block from 64 KiB clears it, which costs little
                // next to compressing the block. From a clean table, the loop
                // without stream offsets writes the same bytes in fewer
                // instructions.
                debug_assert!(!first_frame_block || offset == 0);
                let clean = first_frame_block || (independent && src.len() >= u16::MAX as usize);
                if clean && !first_frame_block {
                    table.clear();
                }
                match table {
                    CompressionTable::Fast(t) if clean => {
                        compress_into_sink_with_table::<false, false, false, _>(
                            input, 0, sink, t, b"", 0,
                        )
                    }
                    CompressionTable::Standard(t) if clean => {
                        compress_standard_into_sink_with_table::<false, false, _>(
                            input, 0, sink, t, b"", 0,
                        )
                    }
                    CompressionTable::Fast(t) => {
                        compress_into_sink_with_table::<false, true, false, _>(
                            input, start, sink, t, b"", offset,
                        )
                    }
                    CompressionTable::Standard(t) => {
                        compress_standard_into_sink_with_table::<false, true, _>(
                            input, start, sink, t, b"", offset,
                        )
                    }
                    CompressionTable::Ratio(t) => {
                        compress_ratio_into_sink_with_table::<false, true, _>(
                            input, start, sink, t, b"", offset,
                        )
                    }
                }
            } else {
                let sink = &mut { sink };
                match table {
                    CompressionTable::Fast(t) => {
                        compress_into_sink_with_table::<false, true, false, _>(
                            input, start, sink, t, b"", offset,
                        )
                    }
                    CompressionTable::Standard(t) => {
                        compress_standard_into_sink_with_table::<false, true, _>(
                            input, start, sink, t, b"", offset,
                        )
                    }
                    CompressionTable::Ratio(t) => {
                        compress_ratio_into_sink_with_table::<false, true, _>(
                            input, start, sink, t, b"", offset,
                        )
                    }
                }
            }
        };

        // `OutputTooSmall`: the block would not come out smaller (see
        // `BlockSink`). `dst` always holds the largest output.
        let (block_info, block_data) = match compress_result {
            Ok(comp_len) if comp_len < src.len() => {
                (BlockInfo::Compressed(comp_len as _), &self.dst[..comp_len])
            }
            Ok(_) | Err(CompressError::OutputTooSmall) => {
                (BlockInfo::Uncompressed(src.len() as _), src)
            }
            Err(e) => return Err(Error::CompressionError(e).into()),
        };

        if self.frame_info.block_mode == BlockMode::Linked
            && !self.dict.is_empty()
            && first_frame_block
        {
            block_table(
                &mut self.compression_table,
                &mut self.table_dirty,
                self.profile,
            )
            .seed(src, self.src_stream_offset);
        }

        let mut block_info_buffer = [0u8; BLOCK_INFO_SIZE];
        block_info.write(&mut block_info_buffer[..])?;
        self.w.write_all(&block_info_buffer[..])?;
        self.w.write_all(block_data)?;
        if self.frame_info.block_checksums {
            let block_checksum = XxHash32::oneshot(0, block_data);
            self.w.write_all(&block_checksum.to_le_bytes())?;
        }

        if self.frame_info.content_checksum {
            self.content_hasher.write(src);
        }

        self.content_len += src.len() as u64;
        self.src_start += src.len();
        debug_assert_eq!(self.src_start, self.src_end);
        if self.frame_info.block_mode == BlockMode::Linked {
            if self.src_start >= max_block_size + WINDOW_SIZE {
                self.ext_dict_offset = self.src_end - WINDOW_SIZE;
                self.ext_dict_len = WINDOW_SIZE;
                #[cfg(target_pointer_width = "32")]
                self.add_stream_offset(self.src_end)?;
                #[cfg(not(target_pointer_width = "32"))]
                {
                    self.src_stream_offset += self.src_end;
                }
                self.src_start = 0;
                self.src_end = 0;
            } else if self.src_start + self.ext_dict_len > WINDOW_SIZE {
                let delta = self
                    .ext_dict_len
                    .min(self.src_start + self.ext_dict_len - WINDOW_SIZE);
                self.ext_dict_offset += delta;
                self.ext_dict_len -= delta;
                debug_assert!(self.src_start + self.ext_dict_len >= WINDOW_SIZE)
            }
            debug_assert!(
                self.ext_dict_len == 0 || self.src_start + max_block_size <= self.ext_dict_offset
            );
        } else {
            debug_assert_eq!(self.ext_dict_len, 0);
            self.src_start = 0;
            self.src_end = 0;
            #[cfg(target_pointer_width = "32")]
            self.add_stream_offset(src.len())?;
            #[cfg(not(target_pointer_width = "32"))]
            {
                self.src_stream_offset += src.len();
            }
        }
        debug_assert!(self.src_start <= self.src_end);
        debug_assert!(self.src_start + max_block_size <= self.src_limit());
        Ok(())
    }
}

impl<W: io::Write> io::Write for FrameEncoder<W> {
    fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(io::Error::other("encoder cannot be reused after an error"));
        }
        // Any early return leaves the encoder failed, including partial writes.
        self.failed = true;
        if !self.is_frame_open && !buf.is_empty() {
            self.begin_frame(buf.len())?;
        }
        let buf_len = buf.len();
        while !buf.is_empty() {
            let src_filled = self.src_end - self.src_start;
            let max_fill_len = self.frame_info.block_size.get_size() - src_filled;
            if max_fill_len == 0 {
                self.write_block()?;
                debug_assert_eq!(self.src_end, self.src_start);
                continue;
            }

            let fill_len = max_fill_len.min(buf.len());
            // NOTE: this check costs writers of a byte at a time (serde's
            // `Vec<u8>`) 3-4% at 1 KiB and 64 KiB. Kept: reserving the whole
            // block up front cost small frames far more.
            if self.src_end + fill_len > self.src.capacity() {
                self.grow_src(self.src_end + fill_len);
            }
            vec_copy_overwriting(&mut self.src, self.src_end, &buf[..fill_len]);
            buf = &buf[fill_len..];
            self.src_end += fill_len;
        }
        self.failed = false;
        Ok(buf_len)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(io::Error::other("encoder cannot be reused after an error"));
        }
        self.failed = true;
        if self.src_start != self.src_end {
            self.write_block()?;
        }
        self.w.flush()?;
        self.failed = false;
        Ok(())
    }
}

/// A wrapper around an [`FrameEncoder<W>`] that finishes the stream on drop.
#[derive(Debug)]
pub struct AutoFinishEncoder<W: Write> {
    encoder: Option<FrameEncoder<W>>,
}

impl<W: io::Write> Drop for AutoFinishEncoder<W> {
    fn drop(&mut self) {
        if let Some(mut encoder) = self.encoder.take() {
            let _ = encoder.try_finish();
        }
    }
}

impl<W: Write> Write for AutoFinishEncoder<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.encoder
            .as_mut()
            .ok_or_else(|| io::Error::other("encoder already finished"))
            .and_then(|enc| enc.write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.encoder
            .as_mut()
            .ok_or_else(|| io::Error::other("encoder already finished"))
            .and_then(|enc| enc.flush())
    }
}

impl<W: fmt::Debug + io::Write> fmt::Debug for FrameEncoder<W> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameEncoder")
            .field("w", &self.w)
            .field("frame_info", &self.frame_info)
            .field("auto_block_size", &self.auto_block_size)
            .field("is_frame_open", &self.is_frame_open)
            .field("content_hasher", &self.content_hasher)
            .field("content_len", &self.content_len)
            .field("compression_table", &"{ ... }")
            .field("data_to_frame_written", &self.data_to_frame_written)
            .field("dst", &"[...]")
            .field("src", &"[...]")
            .field("src_start", &self.src_start)
            .field("src_end", &self.src_end)
            .field("ext_dict_offset", &self.ext_dict_offset)
            .field("ext_dict_len", &self.ext_dict_len)
            .field("src_stream_offset", &self.src_stream_offset)
            .finish()
    }
}

#[inline]
fn vec_copy_overwriting(target: &mut Vec<u8>, target_start: usize, src: &[u8]) {
    debug_assert!(target_start + src.len() <= target.capacity());

    let overwrite_len = (target.len() - target_start).min(src.len());
    target[target_start..target_start + overwrite_len].copy_from_slice(&src[..overwrite_len]);
    target.extend_from_slice(&src[overwrite_len..]);
}
