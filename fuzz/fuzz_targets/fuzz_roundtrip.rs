#![no_main]
use libfuzzer_sys::fuzz_target;

use lz4rip::block::{compress_into, decompress, decompress_into, get_maximum_output_size};

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    data: Vec<u8>,
    #[arbitrary(with = |u: &mut arbitrary::Unstructured| u.int_in_range(1..=8u8))]
    repeat: u8,
    /// Chunk size for the reused `RatioCompressor`.
    #[arbitrary(with = |u: &mut arbitrary::Unstructured| u.int_in_range(1..=600u16))]
    chunk: u16,
    /// Passes over the chunks: up to 96 KiB through one compressor, enough
    /// to wrap its small table's `u16` positions.
    #[arbitrary(with = |u: &mut arbitrary::Unstructured| u.int_in_range(1..=3u8))]
    rounds: u8,
    /// Chunk size for the reused `Compressor`, across its 512 B and 1 KiB
    /// table reuse limits.
    #[arbitrary(with = |u: &mut arbitrary::Unstructured| u.int_in_range(1..=1200u16))]
    plain_chunk: u16,
}

fuzz_target!(|input: Input| {
    // Repeat data to cross the 64KB hash table boundary (HashTable4KU16 → HashTable4K).
    let mut payload = Vec::with_capacity(input.data.len() * input.repeat as usize);
    for _ in 0..input.repeat {
        payload.extend_from_slice(&input.data);
    }

    // compress + decompress API
    let compressed = lz4rip::compress(&payload);
    let decompressed = decompress(&compressed, payload.len()).unwrap();
    assert_eq!(payload, decompressed);

    // into-buffer API: exact-size output buffer
    let max_out = get_maximum_output_size(payload.len());
    let mut comp_buf = vec![0u8; max_out];
    let comp_len = compress_into(&payload, &mut comp_buf).unwrap();
    let mut decomp_buf = vec![0u8; payload.len()];
    let decomp_len = decompress_into(&comp_buf[..comp_len], &mut decomp_buf).unwrap();
    assert_eq!(&payload[..], &decomp_buf[..decomp_len]);

    // append API: same bytes as `compress`, after what the `Vec` held
    let mut appended = input.data[..input.data.len().min(7)].to_vec();
    let prefix = appended.len();
    assert_eq!(lz4rip::compress_append(&payload, &mut appended), compressed.len());
    assert_eq!(&appended[..prefix], &input.data[..prefix]);
    assert_eq!(&appended[prefix..], &compressed[..]);

    // ratio profile: one-shot and reusable compressor give the same output
    let ratio = lz4rip::compress_ratio(&payload);
    assert_eq!(decompress(&ratio, payload.len()).unwrap(), payload);
    let mut comp = lz4rip::block::RatioCompressor::new();
    assert_eq!(comp.compress(&payload), ratio);

    // One compressor over many chunks, as in a hot loop: chunks up to 256 B
    // reuse its table, larger ones clear it.
    for _ in 0..input.rounds {
        for c in payload.chunks(input.chunk as usize) {
            assert_eq!(comp.compress(c), lz4rip::compress_ratio(c));
        }
    }

    // standard profile: one-shot round-trips; a reused compressor over the
    // same chunks round-trips and appends the same bytes as its twin
    let standard = lz4rip::Profile::Standard.compress(&payload);
    assert_eq!(decompress(&standard, payload.len()).unwrap(), payload);
    let mut appended = Vec::new();
    lz4rip::Profile::Standard.compress_append(&payload, &mut appended);
    assert_eq!(appended, standard);
    let mut std_comp = lz4rip::block::Compressor::with_profile(lz4rip::Profile::Standard);
    let mut std_twin = lz4rip::block::Compressor::with_profile(lz4rip::Profile::Standard);
    let mut std_stream = Vec::new();
    for _ in 0..input.rounds {
        for c in payload.chunks(input.plain_chunk as usize) {
            let block = std_comp.compress(c);
            assert_eq!(decompress(&block, c.len()).unwrap(), c);
            let start = std_stream.len();
            assert_eq!(std_twin.compress_append(c, &mut std_stream), block.len());
            assert_eq!(&std_stream[start..], &block[..]);
        }
    }

    // One plain compressor over many chunks: whether a chunk reuses the
    // table depends on its size and on how well earlier chunks compressed.
    // A twin appending into one `Vec` writes the same bytes.
    let mut plain = lz4rip::block::Compressor::new();
    let mut twin = lz4rip::block::Compressor::new();
    let mut stream = Vec::new();
    for _ in 0..input.rounds {
        for c in payload.chunks(input.plain_chunk as usize) {
            let block = plain.compress(c);
            assert_eq!(decompress(&block, c.len()).unwrap(), c);
            let start = stream.len();
            assert_eq!(twin.compress_append(c, &mut stream), block.len());
            assert_eq!(&stream[start..], &block[..]);
        }
    }
});
