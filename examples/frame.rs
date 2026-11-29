//! LZ4 frames: streaming, linked blocks, dictionaries, one frame per record.

use std::io::{Read, Write};

use lz4rip::frame::{BlockMode, BlockSize, FrameDecoder, FrameEncoder, FrameInfo};

const RECORD: &[u8] = br#"{"user":"alice","action":"login","status":"ok"}"#;
const DICT: &[u8] = br#"{"user":"","action":"login","status":"ok"}"#;
const DICT_ID: u32 = u32::from_be_bytes(*b"lz4r");

fn encode(mut enc: FrameEncoder<Vec<u8>>, data: &[u8]) -> Vec<u8> {
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

fn decode(mut dec: FrameDecoder<&[u8]>) -> Vec<u8> {
    let mut out = Vec::new();
    dec.read_to_end(&mut out).unwrap();
    out
}

/// 48 KiB of noise, sent four times. Independent blocks find only the
/// repeats inside each 64 KiB block.
fn data() -> Vec<u8> {
    let mut x = 1u32;
    let chunk: Vec<u8> = (0..48 * 1024)
        .map(|_| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (x >> 24) as u8
        })
        .collect();
    chunk.repeat(4)
}

fn main() {
    let data = data();

    // Independent blocks, the default. The default block size follows the
    // first write; this sets 64 KiB.
    let independent = FrameInfo::new().block_size(BlockSize::Max64KB);
    let frame = encode(
        FrameEncoder::with_frame_info(independent, Vec::new()),
        &data,
    );
    assert_eq!(decode(FrameDecoder::new(&frame[..])), data);
    println!(
        "independent blocks: {} -> {} bytes",
        data.len(),
        frame.len()
    );

    // Linked blocks: matches reach into earlier blocks.
    let linked = independent.block_mode(BlockMode::Linked);
    let frame = encode(FrameEncoder::with_frame_info(linked, Vec::new()), &data);
    assert_eq!(decode(FrameDecoder::new(&frame[..])), data);
    println!("linked blocks: {} -> {} bytes", data.len(), frame.len());

    // A dictionary frame. The decoder needs the same dictionary and id.
    let enc = FrameEncoder::with_dictionary(Vec::new(), DICT, DICT_ID, None).unwrap();
    let frame = encode(enc, RECORD);
    let dec = FrameDecoder::with_dictionary(&frame[..], DICT, DICT_ID);
    assert_eq!(decode(dec), RECORD);
    let plain = encode(FrameEncoder::new(Vec::new()), RECORD);
    println!(
        "record: {} bytes, frame {} bytes, {} with the dictionary",
        RECORD.len(),
        plain.len(),
        frame.len()
    );

    // One frame per record. `stop_at_frame_end` makes `read` return 0 at
    // each frame's end, and the next read decodes the next frame.
    let records: Vec<u8> = [&b"first record"[..], b"second record"]
        .iter()
        .flat_map(|r| encode(FrameEncoder::new(Vec::new()), r))
        .collect();
    let mut dec = FrameDecoder::new(&records[..]).stop_at_frame_end();
    for expected in [&b"first record"[..], b"second record"] {
        let mut record = Vec::new();
        dec.read_to_end(&mut record).unwrap();
        assert_eq!(record, expected);
    }
}
