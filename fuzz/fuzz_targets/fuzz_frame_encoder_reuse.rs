#![no_main]
//! A kept `FrameEncoder` writes each frame byte for byte as a fresh one does,
//! and C lz4 and lz4rip decode every frame it writes, lz4rip both with
//! `read_to_end` and with `read` in small chunks. Frames run up to 320 KiB,
//! so blocks reach 64 KiB and linked windows slide.
use std::io::{Read, Write};

use libfuzzer_sys::fuzz_target;
use lz4rip::Profile;
use lz4rip::frame::{BlockMode, BlockSize, FrameDecoder, FrameEncoder, FrameInfo};

const MAX_FRAME: usize = 320 * 1024;
const MAX_FRAMES: usize = 4;
const PIECE: usize = 1024;
const DICT_ID: u32 = 0x0D1C_7002;

#[derive(Debug, arbitrary::Arbitrary)]
struct Frame {
    len: u32,
    chunk: u16,
    /// Out of 255: the share of 1 KiB pieces that are random bytes.
    noise: u8,
    seed: u64,
    flush: bool,
    /// Switch the kept encoder to this profile before the frame.
    profile: Option<u8>,
}

#[derive(Debug, arbitrary::Arbitrary)]
struct Input {
    config: u8,
    block_size: u8,
    /// Chunk for `read`, in 8-byte steps.
    read_chunk: u16,
    sample: Vec<u8>,
    frames: Vec<Frame>,
}

fn profile(selector: u8) -> Profile {
    [Profile::Fast, Profile::Standard, Profile::Ratio][usize::from(selector) % 3]
}

/// `len` bytes: the sample repeated, with some pieces replaced by noise.
fn frame_data(sample: &[u8], frame: &Frame) -> Vec<u8> {
    let len = frame.len as usize % (MAX_FRAME + 1);
    let mut x = frame.seed | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut data = Vec::with_capacity(len);
    while data.len() < len {
        let piece = PIECE.min(len - data.len());
        if (next() & 0xFF) < u64::from(frame.noise) {
            data.extend((0..piece).map(|_| next() as u8));
        } else {
            let start = data.len();
            data.extend((start..start + piece).map(|i| sample[i % sample.len()]));
        }
    }
    data
}

fn new_encoder(info: FrameInfo, dict: Option<&[u8]>, profile: Profile) -> FrameEncoder<Vec<u8>> {
    match dict {
        Some(dict) => FrameEncoder::with_dictionary(Vec::new(), dict, DICT_ID, Some(info)).unwrap(),
        None => FrameEncoder::with_frame_info(info, Vec::new()),
    }
    .profile(profile)
}

fn write_frame(enc: &mut FrameEncoder<Vec<u8>>, data: &[u8], chunk: usize, flush: bool) -> Vec<u8> {
    for piece in data.chunks(chunk) {
        enc.write_all(piece).unwrap();
        if flush {
            enc.flush().unwrap();
        }
    }
    enc.try_finish().unwrap();
    std::mem::take(enc.get_mut())
}

fuzz_target!(|input: Input| {
    let Input {
        config,
        block_size,
        read_chunk,
        sample,
        frames,
    } = input;
    if sample.is_empty() || frames.is_empty() {
        return;
    }
    let mode = [BlockMode::Independent, BlockMode::Linked][usize::from(config) % 2];
    let size = [
        BlockSize::Auto,
        BlockSize::Max64KB,
        BlockSize::Max256KB,
        BlockSize::Max1MB,
        BlockSize::Max4MB,
    ][usize::from(block_size) % 5];
    let checksums = config & 0x40 != 0;
    let dict = (config & 0x80 != 0).then(|| &sample[..sample.len().min(64 * 1024)]);
    let info = FrameInfo::new()
        .block_mode(mode)
        .block_size(size)
        .block_checksums(checksums)
        .content_checksum(checksums);

    let mut current = profile(config / 2);
    let mut kept = Some(new_encoder(info, dict, current));
    for frame in frames.iter().take(MAX_FRAMES) {
        if let Some(selector) = frame.profile {
            current = profile(selector);
            kept = kept.map(|enc| enc.profile(current));
        }
        let kept = kept.as_mut().unwrap();
        let data = frame_data(&sample, frame);
        // `try_finish` with nothing written since the last frame writes
        // nothing; a fresh encoder writes an empty frame.
        if data.is_empty() {
            continue;
        }
        let chunk = usize::from(frame.chunk).max(1) * 8;

        let got = write_frame(kept, &data, chunk, frame.flush);
        let want = write_frame(
            &mut new_encoder(info, dict, current),
            &data,
            chunk,
            frame.flush,
        );
        assert!(
            got == want,
            "kept encoder differs from a fresh one: {current:?} {mode:?} {size:?}, {} B",
            data.len()
        );

        let mut decoded = Vec::new();
        match dict {
            Some(dict) => FrameDecoder::with_dictionary(&got[..], dict, DICT_ID)
                .read_to_end(&mut decoded)
                .unwrap(),
            None => FrameDecoder::new(&got[..])
                .read_to_end(&mut decoded)
                .unwrap(),
        };
        assert!(decoded == data, "lz4rip decode differs");

        let mut decoder = match dict {
            Some(dict) => FrameDecoder::with_dictionary(&got[..], dict, DICT_ID),
            None => FrameDecoder::new(&got[..]),
        };
        let mut buf = vec![0; (usize::from(read_chunk) + 1) * 8];
        decoded.clear();
        loop {
            let n = decoder.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            decoded.extend_from_slice(&buf[..n]);
        }
        assert!(decoded == data, "lz4rip read decode differs");

        let mut decoder = lzzzz::lz4f::ReadDecompressor::new(&got[..]).unwrap();
        if let Some(dict) = dict {
            decoder.set_dict(dict);
        }
        let mut decoded = Vec::new();
        decoder.read_to_end(&mut decoded).unwrap();
        assert!(decoded == data, "C lz4 decode differs");
    }
});
