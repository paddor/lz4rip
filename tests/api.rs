use lz4rip::block::{
    Compressor, CompressorRef, DecompressError, Decompressor, DictCompressor, DictCompressorRef,
};
use lz4rip::frame::{FrameDecoder, FrameEncoder};

#[test]
fn compressor_decompressor_debug() {
    let comp = Compressor::new();
    let dbg = format!("{comp:?}");
    assert!(dbg.contains("Compressor"), "{dbg}");

    let decomp = Decompressor::with_dict(b"test");
    let dbg = format!("{decomp:?}");
    assert!(dbg.contains("Decompressor"), "{dbg}");
}

#[test]
fn error_types_are_clone_eq() {
    let e1 = DecompressError::OffsetZero;
    let e2 = e1.clone();
    assert_eq!(e1, e2);
}

/// Python allocates objects 16-byte aligned, and pyo3 stores a `#[pyclass]`
/// struct inline without raising that alignment.
#[test]
fn types_fit_16_byte_alignment() {
    use core::mem::align_of;
    assert!(align_of::<Compressor>() <= 16);
    assert!(align_of::<CompressorRef>() <= 16);
    assert!(align_of::<DictCompressor>() <= 16);
    assert!(align_of::<DictCompressorRef<'static>>() <= 16);
    assert!(align_of::<Decompressor>() <= 16);
    assert!(align_of::<FrameEncoder<Vec<u8>>>() <= 16);
    assert!(align_of::<FrameDecoder<&[u8]>>() <= 16);
}
