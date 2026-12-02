//! LZ4 block compression.

#![deny(warnings)]
#![deny(missing_docs)]
#![deny(missing_debug_implementations)]
#![deny(unreachable_pub)]
#![deny(rust_2018_idioms)]
#![deny(future_incompatible)]
#![forbid(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]
// `optimize_attribute` is stable since 1.101. The gate keeps older nightlies
// working.
#![cfg_attr(feature = "nightly", allow(stable_features))]
#![cfg_attr(feature = "nightly", feature(optimize_attribute))]

#[cfg(feature = "alloc")]
extern crate alloc;

mod compress;
#[cfg(feature = "alloc")]
mod compressor;
#[cfg(feature = "alloc")]
mod dict;
pub(crate) mod hashtable;

pub use compress::{
    CompressorRef, CompressorRefN, DEFAULT_DICT_ENTRIES, DEFAULT_NODICT_ENTRIES, DictCompressorRef,
    DictCompressorRefN, MIN_ENTRIES, compress_into, compress_into_with_dict,
    get_maximum_output_size,
};
#[cfg(feature = "alloc")]
pub use compress::{
    Profile, compress, compress_append, compress_ratio, compress_ratio_append, compress_ratio_into,
};
#[cfg(feature = "alloc")]
pub use compressor::{
    Compressor, CompressorN, DictCompressor, DictCompressorN, RatioCompressor, RatioDictCompressor,
};
#[cfg(feature = "alloc")]
pub use dict::DictTrainer;
pub use lz4rip_core::CompressError;

// Cross-crate plumbing for the lz4rip facade (frame module + tests).
// Public for workspace access but not part of the stable API.
#[doc(hidden)]
pub use compress::{RatioTable, StandardTable};
#[doc(hidden)]
pub use compress::{compress_into_sink_with_dict, seed_table_with_input, write_integer};
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub use compress::{compress_ratio_into_sink_with_dict, compress_standard_into_sink_with_dict};
#[doc(hidden)]
pub use hashtable::HashTableU32;

/// Compress with a caller-owned `HashTableU32`.
///
/// This is cross-crate plumbing for the frame encoder. The table must belong
/// to the logical compression stream described by `input`, `input_pos`,
/// `ext_dict`, and `input_stream_offset`. A table from another stream reads
/// only inside the buffers, but can produce invalid output.
#[doc(hidden)]
pub fn compress_into_sink_with_table<
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    const READONLY: bool,
    S: lz4rip_core::Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut hashtable::HashTableU32,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, lz4rip_core::CompressError> {
    compress::compress_into_sink_with_table_inner::<USE_DICT, HAS_OFFSET, READONLY, _>(
        input,
        input_pos,
        output,
        table,
        ext_dict,
        input_stream_offset,
    )
}

/// [`compress_into_sink_with_table`] with the ratio profile and a
/// [`RatioTable`].
#[doc(hidden)]
pub fn compress_ratio_into_sink_with_table<
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    S: lz4rip_core::Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut RatioTable,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, lz4rip_core::CompressError> {
    compress::compress_ratio_into_sink_with_table_inner::<USE_DICT, HAS_OFFSET, _>(
        input,
        input_pos,
        output,
        table,
        ext_dict,
        input_stream_offset,
    )
}

/// [`compress_into_sink_with_table`] with the standard profile and a
/// [`StandardTable`].
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub fn compress_standard_into_sink_with_table<
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    S: lz4rip_core::Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut StandardTable,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, lz4rip_core::CompressError> {
    compress::compress_standard_into_sink_with_table_inner::<USE_DICT, HAS_OFFSET, _>(
        input,
        input_pos,
        output,
        table,
        ext_dict,
        input_stream_offset,
    )
}
