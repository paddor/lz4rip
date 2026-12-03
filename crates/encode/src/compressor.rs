//! Owning block compressors (alloc).

use core::fmt;

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::compress::{
    CompressorRefN, DEFAULT_DICT_ENTRIES, DEFAULT_NODICT_ENTRIES, HashTableU32U16,
    INCREASE_STEPSIZE_BITSHIFT, Out, Profile, RatioDictTables, RatioSmallTable, RatioTable,
    STANDARD_SKIP, STANDARD_SMALL_SKIP, STANDARD_TINY, STANDARD_TINY_SKIP, StandardTables, VecSink,
    compress_dict_tables_as, compress_ratio_dict_tables, compress_ratio_tables,
    compress_ratio_with_dict_out, finish_vec, get_maximum_output_size, init_dict,
};
use lz4rip_core::CompressError;
use lz4rip_core::SliceSink;
use lz4rip_core::{MINMATCH, WINDOW_SIZE};

/// A reusable no-dict block compressor (owning) with `N` hash-table entries.
///
/// [`Compressor`] is the default-sized alias (8 KB table). Use this generic
/// form to pick a smaller table, e.g. `CompressorN::<512>::new()` for a 2 KB
/// table. `N` must be a power of two (checked at compile time). `N` sizes
/// the [`Fast`](Profile::Fast) profile's table; for another profile, use
/// [`Compressor::with_profile`].
///
/// This is the ergonomic owning API for use with `alloc`. For a no-alloc
/// variant, see [`CompressorRef`](crate::CompressorRef). For a dictionary-seeded
/// compressor, see [`DictCompressor`].
///
/// For one-shot compression, use [`compress`](crate::compress) or
/// [`compress_into`](crate::compress_into) instead.
///
/// # Example
/// ```
/// use lz4rip_encode::{Compressor, get_maximum_output_size};
///
/// let mut comp = Compressor::new();
/// let input = b"hello world, hello world, hello!";
/// let mut output = vec![0u8; get_maximum_output_size(input.len())];
/// let compressed_len = comp.compress_into(input, &mut output).unwrap();
/// ```
#[derive(Debug)]
pub struct CompressorN<const N: usize = DEFAULT_NODICT_ENTRIES> {
    state: PlainState<N>,
}

/// A [`CompressorN`]'s tables, per profile. The other profiles' tables are
/// boxed, so the enum keeps its tag in a value the fast state's
/// `compressible` flag cannot take, and the fast state sits where
/// `CompressorRef` sat before profiles existed: 8 bytes further in, after a
/// separate tag, the fast wrapper compiled 3 bytes longer, and on a CPU with
/// the JCC erratum a kept `Compressor` lost 4% on 64 B inputs.
#[derive(Debug)]
enum PlainState<const N: usize> {
    Fast(CompressorRefN<N>),
    Other(Box<OtherPlainState>),
}

/// The standard and ratio profiles' tables.
#[derive(Debug)]
enum OtherPlainState {
    Standard(StandardTables),
    Ratio(RatioCompressor),
}

impl OtherPlainState {
    fn heap_size(&self) -> usize {
        size_of::<Self>()
            + match self {
                OtherPlainState::Standard(c) => c.heap_size(),
                OtherPlainState::Ratio(c) => c.heap_size(),
            }
    }

    /// The other profiles' arm of [`CompressorN::compress_into`], out of
    /// line, so the fast profile falls through.
    #[cold]
    #[inline(never)]
    fn compress_into(&mut self, input: &[u8], output: &mut [u8]) -> Result<usize, CompressError> {
        match self {
            OtherPlainState::Standard(c) => c.compress_into(input, output),
            OtherPlainState::Ratio(c) => c.compress_into(input, output),
        }
    }

    /// The other profiles' arm of [`CompressorN::compress_append`].
    #[cold]
    #[inline(never)]
    fn compress_append(&mut self, input: &[u8], output: &mut Vec<u8>) -> usize {
        match self {
            OtherPlainState::Standard(c) => c.compress_append(input, output),
            OtherPlainState::Ratio(c) => c.compress_append(input, output),
        }
    }
}

const _: () =
    assert!(size_of::<PlainState<DEFAULT_NODICT_ENTRIES>>() == size_of::<CompressorRefN>());

/// A reusable no-dict block compressor (owning) with the default 8 KB table.
pub type Compressor = CompressorN<DEFAULT_NODICT_ENTRIES>;

impl<const N: usize> Default for CompressorN<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> CompressorN<N> {
    /// Create a new compressor without a dictionary, with the
    /// [`Fast`](Profile::Fast) profile.
    #[must_use]
    pub fn new() -> Self {
        CompressorN {
            state: PlainState::Fast(CompressorRefN::<N>::new()),
        }
    }

    /// Bytes this compressor holds on the heap: its tables, and for the
    /// standard and ratio profiles a box of a few dozen bytes around them.
    pub fn heap_size(&self) -> usize {
        match &self.state {
            PlainState::Fast(c) => c.heap_size(),
            PlainState::Other(o) => o.heap_size(),
        }
    }

    /// Compress `input` into `output`, returning the number of compressed bytes.
    ///
    /// `output` must be at least [`get_maximum_output_size`](crate::get_maximum_output_size)`(input.len())` bytes.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        // The fast profile runs `CompressorRef::compress_into` as before
        // profiles existed, and falls through: the other profiles' arm is
        // out of line. One generic path for all three took 3.5% more
        // instructions on 64 B inputs.
        match &mut self.state {
            PlainState::Fast(c) => c.compress_into(input, output),
            PlainState::Other(o) => o.compress_into(input, output),
        }
    }

    /// Compress `input` and append it to `output`, returning the number of
    /// bytes appended. See [`compress_append`](crate::compress_append) for
    /// how `output` grows.
    pub fn compress_append(&mut self, input: &[u8], output: &mut Vec<u8>) -> usize {
        match &mut self.state {
            PlainState::Fast(c) => c.compress_append(input, output),
            PlainState::Other(o) => o.compress_append(input, output),
        }
    }

    /// Compress `input` into a new `Vec<u8>`.
    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let max = get_maximum_output_size(input.len());
        let mut out = alloc::vec![0u8; max];
        let n = self.compress_into(input, &mut out).unwrap();
        finish_vec(out, max, n)
    }
}

impl Compressor {
    /// Create a new compressor without a dictionary, with `profile`.
    ///
    /// ```
    /// use lz4rip_encode::{Compressor, Profile};
    ///
    /// let mut comp = Compressor::with_profile(Profile::Standard);
    /// let compressed = comp.compress(b"hello world, hello world, hello!");
    /// ```
    #[must_use]
    pub fn with_profile(profile: Profile) -> Self {
        let state = match profile {
            Profile::Fast => PlainState::Fast(CompressorRefN::new()),
            Profile::Standard => {
                PlainState::Other(Box::new(OtherPlainState::Standard(StandardTables::new())))
            }
            Profile::Ratio => {
                PlainState::Other(Box::new(OtherPlainState::Ratio(RatioCompressor::new())))
            }
        };
        Compressor { state }
    }
}

/// A reusable dict block compressor (owning) with `N` entries per table.
///
/// [`DictCompressor`] is the default-sized alias (two 8 KB tables). Use this
/// generic form to pick smaller tables, e.g. `DictCompressorN::<1024>::new(dict)`
/// for two 2 KB tables. `N` must be a power of two (checked at compile time).
/// `N` sizes the [`Fast`](Profile::Fast) profile's tables; for another
/// profile, use [`DictCompressor::with_profile`].
///
/// This is the ergonomic owning dict API for use with `alloc`. For a no-alloc
/// variant that borrows the dictionary, see
/// [`DictCompressorRef`](crate::DictCompressorRef).
///
/// # Example
/// ```
/// use lz4rip_encode::{DictCompressor, get_maximum_output_size};
///
/// let dict = b"the quick brown fox";
/// let mut comp = DictCompressor::new(dict);
/// let input = b"the quick brown fox jumps";
/// let mut output = vec![0u8; get_maximum_output_size(input.len())];
/// let compressed_len = comp.compress_into(input, &mut output).unwrap();
/// ```
pub struct DictCompressorN<const N: usize = DEFAULT_DICT_ENTRIES> {
    /// Trimmed dictionary bytes (empty when the dictionary was shorter than
    /// [`MINMATCH`]), for every profile.
    dict: Vec<u8>,
    state: DictState<N>,
}

/// A [`DictCompressorN`]'s tables, per profile. The other profiles' tables
/// are boxed: their out-of-line arm then gets no pointer into the compressor.
/// One that did kept fat LTO from treating a dictionary of constant length
/// as constant in the fast arm, which cost it 50 instructions per 64 B input.
/// The tag is a niche of the fast tables' pointers, which the fast arm loads
/// anyway.
enum DictState<const N: usize> {
    Fast(DictTables<N>),
    Other(Box<OtherDictState<N>>),
}

/// The standard and ratio profiles' tables. The standard profile skips
/// slower and also matches within inputs of up to 128 B.
enum OtherDictState<const N: usize> {
    Standard(DictTables<N>),
    Ratio(RatioDictTables),
}

impl<const N: usize> DictState<N> {
    fn heap_size(&self) -> usize {
        match self {
            DictState::Fast(t) => t.heap_size(),
            DictState::Other(o) => size_of::<OtherDictState<N>>() + o.heap_size(),
        }
    }
}

impl<const N: usize> OtherDictState<N> {
    fn heap_size(&self) -> usize {
        match self {
            OtherDictState::Standard(t) => t.heap_size(),
            OtherDictState::Ratio(t) => t.heap_size(),
        }
    }

    /// The other profiles' arm of [`DictCompressorN::compress_into`], out of
    /// line, so the fast profile falls through.
    #[cold]
    #[inline(never)]
    fn compress_into(
        &mut self,
        dict: &[u8],
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        match self {
            OtherDictState::Standard(t) if input.len() <= STANDARD_TINY => t
                .compress_into_skip::<false, STANDARD_TINY_SKIP, STANDARD_SKIP>(
                    dict, input, output,
                ),
            OtherDictState::Standard(t) => t
                .compress_into_skip::<false, STANDARD_SMALL_SKIP, STANDARD_SKIP>(
                    dict, input, output,
                ),
            OtherDictState::Ratio(t) => {
                ratio_dict_out(t, dict, input, &mut SliceSink::new(output, 0))
            }
        }
    }

    /// The other profiles' arm of [`DictCompressorN::compress_append`].
    #[cold]
    #[inline(never)]
    fn compress_append(&mut self, dict: &[u8], input: &[u8], output: &mut Vec<u8>) -> usize {
        match self {
            OtherDictState::Standard(t) if input.len() <= STANDARD_TINY => t
                .compress_append_skip::<false, STANDARD_TINY_SKIP, STANDARD_SKIP>(
                    dict, input, output,
                ),
            OtherDictState::Standard(t) => t
                .compress_append_skip::<false, STANDARD_SMALL_SKIP, STANDARD_SKIP>(
                    dict, input, output,
                ),
            OtherDictState::Ratio(t) => {
                ratio_dict_out(t, dict, input, &mut VecSink::new(output, input)).unwrap()
            }
        }
    }
}

/// The dictionary hashed once into `pristine`, and the main table.
struct DictTables<const N: usize> {
    table: HashTableU32U16<N>,
    pristine: HashTableU32U16<N>,
    main_base: usize,
}

const _: () = assert!(
    size_of::<DictState<DEFAULT_DICT_ENTRIES>>() == size_of::<DictTables<DEFAULT_DICT_ENTRIES>>()
);

/// A reusable dict block compressor (owning) with the default 8 KB tables.
pub type DictCompressor = DictCompressorN<DEFAULT_DICT_ENTRIES>;

impl<const N: usize> fmt::Debug for DictCompressorN<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DictCompressor")
            .field("dict_len", &self.dict.len())
            .finish()
    }
}

impl<const N: usize> DictTables<N> {
    fn heap_size(&self) -> usize {
        self.table.heap_size() + self.pristine.heap_size()
    }

    /// Tables for `dict`, already trimmed.
    fn new(dict: &[u8]) -> Self {
        let mut pristine = HashTableU32U16::<N>::new();
        let mut dict_ref = dict;
        init_dict(&mut pristine, &mut dict_ref);
        DictTables {
            table: HashTableU32U16::<N>::new(),
            pristine,
            main_base: 1,
        }
    }

    /// Inputs up to 128 B probe only `pristine` if `SMALL_READONLY`.
    #[inline]
    fn compress_into_skip<
        const SMALL_READONLY: bool,
        const SMALL_SKIP: usize,
        const LARGE_SKIP: usize,
    >(
        &mut self,
        dict: &[u8],
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        compress_dict_tables_as::<N, SMALL_READONLY, SMALL_SKIP, LARGE_SKIP, _>(
            &mut self.table,
            &mut self.pristine,
            &mut self.main_base,
            dict,
            input,
            &mut SliceSink::new(output, 0),
        )
    }

    #[inline]
    fn compress_append_skip<
        const SMALL_READONLY: bool,
        const SMALL_SKIP: usize,
        const LARGE_SKIP: usize,
    >(
        &mut self,
        dict: &[u8],
        input: &[u8],
        output: &mut Vec<u8>,
    ) -> usize {
        compress_dict_tables_as::<N, SMALL_READONLY, SMALL_SKIP, LARGE_SKIP, _>(
            &mut self.table,
            &mut self.pristine,
            &mut self.main_base,
            dict,
            input,
            &mut VecSink::new(output, input),
        )
        .unwrap()
    }
}

/// `dict` trimmed to the last [`WINDOW_SIZE`] bytes, or empty when shorter
/// than [`MINMATCH`].
fn trim_dict(dict: &[u8]) -> &[u8] {
    if dict.len() < MINMATCH {
        b"".as_slice()
    } else if dict.len() > WINDOW_SIZE {
        &dict[dict.len() - WINDOW_SIZE..]
    } else {
        dict
    }
}

/// The ratio profile with `dict`, already trimmed, and `tables`.
fn ratio_dict_out<S: Out>(
    tables: &mut RatioDictTables,
    dict: &[u8],
    input: &[u8],
    output: &mut S,
) -> Result<usize, CompressError> {
    if dict.is_empty() {
        return compress_ratio_with_dict_out::<false, S>(input, output, b"");
    }
    compress_ratio_dict_tables(tables, dict, input, output)
}

impl<const N: usize> DictCompressorN<N> {
    /// Create a new compressor seeded with an external dictionary, with the
    /// [`Fast`](Profile::Fast) profile.
    ///
    /// The dictionary is cloned into owned storage. If `dict` is longer than the
    /// LZ4 window it is trimmed to the last [`WINDOW_SIZE`] bytes. A dictionary
    /// shorter than 4 bytes is ignored (no dict matches); use [`Compressor`] for
    /// that case.
    #[must_use]
    pub fn new(dict: &[u8]) -> Self {
        let dict = trim_dict(dict);
        DictCompressorN {
            state: DictState::Fast(DictTables::new(dict)),
            dict: dict.to_vec(),
        }
    }

    /// Bytes this compressor holds on the heap: its tables and its copy of
    /// the dictionary.
    pub fn heap_size(&self) -> usize {
        self.dict.capacity() + self.state.heap_size()
    }

    /// Compress `input` into `output`, returning the number of compressed bytes.
    ///
    /// `output` must be at least [`get_maximum_output_size`](crate::get_maximum_output_size)`(input.len())` bytes.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        let DictCompressorN { dict, state } = self;
        match state {
            DictState::Fast(t) => t
                .compress_into_skip::<true, INCREASE_STEPSIZE_BITSHIFT, INCREASE_STEPSIZE_BITSHIFT>(
                    dict, input, output,
                ),
            DictState::Other(o) => o.compress_into(dict, input, output),
        }
    }

    /// Compress `input` and append it to `output`, returning the number of
    /// bytes appended. See [`compress_append`](crate::compress_append) for
    /// how `output` grows.
    pub fn compress_append(&mut self, input: &[u8], output: &mut Vec<u8>) -> usize {
        let DictCompressorN { dict, state } = self;
        match state {
            DictState::Fast(t) => t
                .compress_append_skip::<true, INCREASE_STEPSIZE_BITSHIFT, INCREASE_STEPSIZE_BITSHIFT>(
                    dict, input, output,
                ),
            DictState::Other(o) => o.compress_append(dict, input, output),
        }
    }

    /// Compress `input` into a new `Vec<u8>`.
    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let max = get_maximum_output_size(input.len());
        let mut out = alloc::vec![0u8; max];
        let n = self.compress_into(input, &mut out).unwrap();
        finish_vec(out, max, n)
    }
}

impl DictCompressor {
    /// Create a new compressor seeded with an external dictionary, with
    /// `profile`. See [`new`](Self::new) for how `dict` is used.
    ///
    /// ```
    /// use lz4rip_encode::{DictCompressor, Profile};
    ///
    /// let mut comp = DictCompressor::with_profile(b"the quick brown fox", Profile::Standard);
    /// let compressed = comp.compress(b"the quick brown fox jumps");
    /// ```
    #[must_use]
    pub fn with_profile(dict: &[u8], profile: Profile) -> Self {
        let dict = trim_dict(dict);
        let state = match profile {
            Profile::Fast => DictState::Fast(DictTables::new(dict)),
            Profile::Standard => {
                DictState::Other(Box::new(OtherDictState::Standard(DictTables::new(dict))))
            }
            Profile::Ratio => {
                DictState::Other(Box::new(OtherDictState::Ratio(RatioDictTables::default())))
            }
        };
        DictCompressor {
            dict: dict.to_vec(),
            state,
        }
    }
}

/// A reusable no-dict block compressor with the ratio profile.
///
/// Output equals [`compress_ratio_into`](crate::compress_ratio_into)'s:
/// smaller than [`Compressor`]'s, at slower compression. It owns an 8 KB
/// table, and a 64 KB one from its first input above 4 KiB. Inputs up to
/// 256 B reuse the small one across calls; larger inputs clear a table per
/// call.
///
/// # Example
/// ```
/// use lz4rip_encode::{RatioCompressor, get_maximum_output_size};
///
/// let mut comp = RatioCompressor::new();
/// let input = b"hello world, hello world, hello!";
/// let mut output = vec![0u8; get_maximum_output_size(input.len())];
/// let compressed_len = comp.compress_into(input, &mut output).unwrap();
/// ```
pub struct RatioCompressor {
    small: RatioSmallTable,
    /// Where the next small input's positions start in `small`.
    small_offset: usize,
    /// Made by the first input above 4 KiB.
    large: Option<RatioTable>,
}

impl fmt::Debug for RatioCompressor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RatioCompressor").finish_non_exhaustive()
    }
}

impl Default for RatioCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl RatioCompressor {
    /// Create a new compressor.
    #[must_use]
    pub fn new() -> Self {
        RatioCompressor {
            small: RatioSmallTable::new(),
            small_offset: 1,
            large: None,
        }
    }

    /// Bytes this compressor holds on the heap: its 8 KB table, and the
    /// 64 KB one once an input above 4 KiB made it.
    pub fn heap_size(&self) -> usize {
        self.small.heap_size() + self.large.as_ref().map_or(0, RatioTable::heap_size)
    }

    /// Compress `input` into `output`, returning the number of compressed bytes.
    ///
    /// `output` must be at least [`get_maximum_output_size`](crate::get_maximum_output_size)`(input.len())` bytes.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.compress_out(input, &mut SliceSink::new(output, 0))
    }

    /// Compress `input` and append it to `output`, returning the number of
    /// bytes appended. See [`compress_append`](crate::compress_append) for
    /// how `output` grows.
    pub fn compress_append(&mut self, input: &[u8], output: &mut Vec<u8>) -> usize {
        self.compress_out(input, &mut VecSink::new(output, input))
            .unwrap()
    }

    pub(crate) fn compress_out<S: Out>(
        &mut self,
        input: &[u8],
        output: &mut S,
    ) -> Result<usize, CompressError> {
        compress_ratio_tables(
            &mut self.small,
            &mut self.small_offset,
            &mut self.large,
            input,
            output,
        )
    }

    /// Compress `input` into a new `Vec<u8>`.
    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let max = get_maximum_output_size(input.len());
        let mut out = alloc::vec![0u8; max];
        let n = self.compress_into(input, &mut out).unwrap();
        finish_vec(out, max, n)
    }
}

/// A reusable block compressor with the ratio profile and a dictionary.
///
/// Output equals the ratio profile's with the same dictionary hashed for each
/// input, as a frame encoder with a dictionary compresses a block. This
/// compressor hashes the dictionary once per size class of
/// dictionary + input and copies that table for each input instead: 8 KB up to
/// 4 KiB, 32 KB below 64 KiB, and 64 KB above. A class's tables are made by
/// its first input, two per class. Decode with the same dictionary, e.g.
/// [`decompress_into_with_dict`](https://docs.rs/lz4rip/latest/lz4rip/block/fn.decompress_into_with_dict.html).
///
/// A dictionary longer than the LZ4 window is trimmed to its last
/// [`WINDOW_SIZE`] bytes. One shorter than 4 bytes is ignored: the output is
/// then [`RatioCompressor`]'s, and each call makes its own table.
///
/// # Example
/// ```
/// use lz4rip_encode::{RatioDictCompressor, get_maximum_output_size};
///
/// let dict = b"hello world, hello rust, hello lz4";
/// let mut comp = RatioDictCompressor::new(dict);
/// let input = b"hello world, hello lz4!";
/// let mut output = vec![0u8; get_maximum_output_size(input.len())];
/// let compressed_len = comp.compress_into(input, &mut output).unwrap();
/// ```
pub struct RatioDictCompressor {
    dict: Vec<u8>,
    tables: RatioDictTables,
}

impl fmt::Debug for RatioDictCompressor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RatioDictCompressor")
            .field("dict_len", &self.dict.len())
            .finish_non_exhaustive()
    }
}

impl RatioDictCompressor {
    /// Create a new compressor with a copy of `dict`. Its tables are made by
    /// the first inputs that need them.
    #[must_use]
    pub fn new(dict: &[u8]) -> Self {
        RatioDictCompressor {
            dict: trim_dict(dict).to_vec(),
            tables: RatioDictTables::default(),
        }
    }

    /// Compress `input` into `output`, returning the number of compressed bytes.
    ///
    /// `output` must be at least [`get_maximum_output_size`](crate::get_maximum_output_size)`(input.len())` bytes.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.compress_out(input, &mut SliceSink::new(output, 0))
    }

    /// Compress `input` and append it to `output`, returning the number of
    /// bytes appended. See [`compress_append`](crate::compress_append) for
    /// how `output` grows.
    pub fn compress_append(&mut self, input: &[u8], output: &mut Vec<u8>) -> usize {
        self.compress_out(input, &mut VecSink::new(output, input))
            .unwrap()
    }

    pub(crate) fn compress_out<S: Out>(
        &mut self,
        input: &[u8],
        output: &mut S,
    ) -> Result<usize, CompressError> {
        ratio_dict_out(&mut self.tables, &self.dict, input, output)
    }

    /// Compress `input` into a new `Vec<u8>`.
    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let max = get_maximum_output_size(input.len());
        let mut out = alloc::vec![0u8; max];
        let n = self.compress_into(input, &mut out).unwrap();
        finish_vec(out, max, n)
    }

    /// Bytes this compressor holds on the heap: its copy of the dictionary,
    /// and the tables its inputs have made so far.
    pub fn heap_size(&self) -> usize {
        self.dict.capacity() + self.tables.heap_size()
    }
}
