//! Stand-in for an application's library crate, as `crates/bench-app` is for
//! `lz4rip_bench`.
//!
//! `lz4rip_perf_verify` calls lz4rip through this crate, so lz4rip's generic
//! and `#[inline]` code compiles in a library crate, as in applications.
//! Compiled in the gate binary instead, the compiler could specialize the
//! codec on the gate's own calls.

#![forbid(unsafe_code)]

use std::io::{self, Read as _, Write as _};

use lz4rip::block::{self, CompressError, DecompressError};
use lz4rip::frame::{BlockMode, FrameDecoder, FrameEncoder, FrameInfo};

/// [`lz4rip::block::get_maximum_output_size`].
pub fn get_maximum_output_size(input_len: usize) -> usize {
    block::get_maximum_output_size(input_len)
}

/// [`lz4rip::block::compress`].
pub fn compress(input: &[u8]) -> Vec<u8> {
    block::compress(input)
}

/// [`lz4rip::block::compress_into`].
pub fn compress_into(input: &[u8], output: &mut [u8]) -> Result<usize, CompressError> {
    block::compress_into(input, output)
}

/// [`lz4rip::block::compress_ratio`].
pub fn compress_ratio(input: &[u8]) -> Vec<u8> {
    block::compress_ratio(input)
}

/// [`lz4rip::block::Profile::compress`].
pub fn compress_profile(input: &[u8], profile: block::Profile) -> Vec<u8> {
    profile.compress(input)
}

/// [`lz4rip::block::decompress`].
pub fn decompress(input: &[u8], uncompressed_size: usize) -> Result<Vec<u8>, DecompressError> {
    block::decompress(input, uncompressed_size)
}

/// [`lz4rip::block::decompress_into`].
pub fn decompress_into(input: &[u8], output: &mut [u8]) -> Result<usize, DecompressError> {
    block::decompress_into(input, output)
}

/// [`lz4rip::block::Compressor`].
#[derive(Debug, Default)]
pub struct Compressor(block::Compressor);

impl Compressor {
    /// Create a compressor.
    pub fn new() -> Self {
        Self(block::Compressor::new())
    }

    /// Create a compressor with `profile`.
    pub fn with_profile(profile: block::Profile) -> Self {
        Self(block::Compressor::with_profile(profile))
    }

    /// Compress `input` into `output`.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.0.compress_into(input, output)
    }
}

/// [`lz4rip::block::RatioCompressor`].
#[derive(Debug, Default)]
pub struct RatioCompressor(block::RatioCompressor);

impl RatioCompressor {
    /// Create a compressor.
    pub fn new() -> Self {
        Self(block::RatioCompressor::new())
    }

    /// Compress `input` into `output`.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.0.compress_into(input, output)
    }
}

/// [`lz4rip::block::DictCompressor`].
#[derive(Debug)]
pub struct DictCompressor(block::DictCompressor);

impl DictCompressor {
    /// Create a compressor for `dict`.
    pub fn new(dict: &[u8]) -> Self {
        Self(block::DictCompressor::new(dict))
    }

    /// Create a compressor for `dict` with `profile`.
    pub fn with_profile(dict: &[u8], profile: block::Profile) -> Self {
        Self(block::DictCompressor::with_profile(dict, profile))
    }

    /// Compress `input` into `output`.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.0.compress_into(input, output)
    }
}

/// [`lz4rip::block::RatioDictCompressor`].
#[derive(Debug)]
pub struct RatioDictCompressor(block::RatioDictCompressor);

impl RatioDictCompressor {
    /// Create a compressor for `dict`.
    pub fn new(dict: &[u8]) -> Self {
        Self(block::RatioDictCompressor::new(dict))
    }

    /// Compress `input` into `output`.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.0.compress_into(input, output)
    }
}

/// [`lz4rip::block::Decompressor`].
#[derive(Debug)]
pub struct Decompressor(block::Decompressor);

impl Decompressor {
    /// Create a decompressor for `dict`.
    pub fn with_dict(dict: &[u8]) -> Self {
        Self(block::Decompressor::with_dict(dict))
    }

    /// Decompress `input` into `output`.
    pub fn decompress_into(
        &self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, DecompressError> {
        self.0.decompress_into(input, output)
    }
}

/// How [`frame_compress`] sets up its `FrameEncoder`.
#[derive(Clone, Copy, Debug)]
pub enum Frame {
    /// Default settings: independent blocks, block size from the first
    /// write.
    Independent,
    /// Linked blocks.
    Linked,
    /// Default settings with the standard profile.
    Standard,
    /// Default settings with the ratio profile.
    Ratio,
}

/// One frame of `input` from a new [`FrameEncoder`] into a `Vec`, written
/// `chunk` bytes at a time.
pub fn frame_compress(input: &[u8], chunk: usize, frame: Frame) -> io::Result<Vec<u8>> {
    let mut info = FrameInfo::new();
    if let Frame::Linked = frame {
        info = info.block_mode(BlockMode::Linked);
    }
    let mut enc = FrameEncoder::with_frame_info(info, Vec::new());
    match frame {
        Frame::Standard => enc = enc.profile(block::Profile::Standard),
        Frame::Ratio => enc = enc.ratio_profile(),
        Frame::Independent | Frame::Linked => {}
    }
    for part in input.chunks(chunk) {
        enc.write_all(part)?;
    }
    Ok(enc.finish()?)
}

/// Decodes `frame` with a new [`FrameDecoder`], appending to `output`.
pub fn frame_decompress(frame: &[u8], output: &mut Vec<u8>) -> io::Result<usize> {
    FrameDecoder::new(frame).read_to_end(output)
}
