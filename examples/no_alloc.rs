//! Block compression without `alloc`: caller buffers and stack tables.
//!
//! Everything here also builds with `default-features = false`. Each
//! compressor holds its hash table inline, 8 KB at the default size.

use lz4rip::block::{
    CompressorRef, CompressorRefN, DecompressorRef, DictCompressorRefN, compress_into,
    decompress_into, get_maximum_output_size,
};

const MSG: &[u8] = b"telemetry frame payload, repeated fields, repeated fields";
const DICT: &[u8] = b"telemetry frame payload, repeated fields";

fn main() {
    let mut compressed = [0u8; get_maximum_output_size(MSG.len())];
    let mut output = [0u8; MSG.len()];

    // One-shot: a fresh table per call.
    let n = compress_into(MSG, &mut compressed).unwrap();
    let m = decompress_into(&compressed[..n], &mut output).unwrap();
    assert_eq!(&output[..m], MSG);
    println!("one-shot: {} -> {n} bytes", MSG.len());

    // A reused compressor does not clear its table for inputs up to 1 KB.
    let mut comp = CompressorRef::new();
    for _ in 0..3 {
        let n = comp.compress_into(MSG, &mut compressed).unwrap();
        let m = decompress_into(&compressed[..n], &mut output).unwrap();
        assert_eq!(&output[..m], MSG);
    }

    // A smaller table for constrained targets: 512 entries, 2 KB. It costs
    // ratio on large inputs, never correctness.
    let mut small = CompressorRefN::<512>::new();
    let n = small.compress_into(MSG, &mut compressed).unwrap();
    println!("2 KB table: {} -> {n} bytes", MSG.len());

    // A borrowed dictionary with 256-entry tables (512 B each).
    let mut dict_comp = DictCompressorRefN::<256>::new(DICT);
    let n = dict_comp.compress_into(MSG, &mut compressed).unwrap();
    let m = DecompressorRef::with_dict(DICT)
        .decompress_into(&compressed[..n], &mut output)
        .unwrap();
    assert_eq!(&output[..m], MSG);
    println!("dict, 512 B tables: {} -> {n} bytes", MSG.len());
}
