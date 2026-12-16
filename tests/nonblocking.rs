#![cfg(feature = "frame")]
//! A `FrameDecoder` on a reader that returns `WouldBlock` must decode like one
//! on a blocking reader: the same output, frame ends, and errors, wherever
//! the reader stops (#139).

use std::io::{self, BufRead, Read, Write};

use lz4rip::frame::{BlockMode, BlockSize, FrameDecoder, FrameEncoder, FrameInfo};

const DICT_ID: u32 = 7;

/// Serves `data` up to `gate`, then returns `WouldBlock`, and EOF at the end.
struct Gated<'a> {
    data: &'a [u8],
    pos: usize,
    gate: usize,
}

impl Read for Gated<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.gate && self.gate < self.data.len() {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = out.len().min(self.gate - self.pos);
        out[..n].copy_from_slice(&self.data[self.pos..][..n]);
        self.pos += n;
        Ok(n)
    }
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    /// `read` calls of this many bytes.
    Read(usize),
    /// `read_to_end` calls, each into a new buffer if `fresh`, so linked
    /// blocks cannot find their history in it.
    ToEnd {
        fresh: bool,
    },
    FillBuf,
    /// `read` calls of 100 bytes and `read_to_end` calls by turns.
    Mixed,
}

/// The output, its length at each frame end the decoder reported, and the
/// error that ended it.
type Decoded = (Vec<u8>, Vec<usize>, Result<(), String>);

/// How a reader serves its data: the bytes it has at the start, then the
/// bytes it serves more after each `WouldBlock`.
#[derive(Clone, Copy, Debug)]
struct Gates {
    first: usize,
    step: usize,
}

/// Gates that serve 0 bytes at first, then `step` more each time.
fn steps(steps: &[usize]) -> Vec<Gates> {
    steps.iter().map(|&step| Gates { first: 0, step }).collect()
}

/// Gates whose first read stops 10 bytes into each block of `frame` after
/// its first, so `read_to_end` blocks in a frame it started, after decoding
/// whole blocks that later ones refer to.
fn midway(frame: &[u8]) -> Vec<Gates> {
    block_offsets(frame)
        .into_iter()
        .skip(1)
        .map(|at| Gates {
            first: at + 10,
            step: 1000,
        })
        .collect()
}

/// Decodes `data` with reads in `mode`. With `gates`, the reader returns
/// `WouldBlock` wherever they stop it; without, it serves all at once.
fn decode(
    data: &[u8],
    gates: Option<Gates>,
    mode: Mode,
    dict: Option<&[u8]>,
    stop_at_frame_end: bool,
) -> Decoded {
    let gate = gates.map_or(data.len(), |gates| gates.first.min(data.len()));
    let reader = Gated { data, pos: 0, gate };
    let mut dec = match dict {
        Some(dict) => FrameDecoder::with_dictionary(reader, dict, DICT_ID),
        None => FrameDecoder::new(reader),
    };
    if stop_at_frame_end {
        dec = dec.stop_at_frame_end();
    }
    let (mut out, mut ends) = (Vec::new(), Vec::new());
    let mut buf = vec![0; 100];
    for call in 0.. {
        let result = match mode {
            Mode::Read(len) => {
                buf.resize(len, 0);
                dec.read(&mut buf)
                    .inspect(|&n| out.extend_from_slice(&buf[..n]))
            }
            Mode::ToEnd { fresh: false } => dec.read_to_end(&mut out).map(|_| 0),
            Mode::ToEnd { fresh: true } => {
                let mut part = Vec::new();
                let result = dec.read_to_end(&mut part).map(|_| 0);
                out.extend_from_slice(&part);
                result
            }
            Mode::FillBuf => match dec.fill_buf() {
                Ok(block) => {
                    let n = block.len();
                    out.extend_from_slice(block);
                    dec.consume(n);
                    Ok(n)
                }
                Err(e) => Err(e),
            },
            Mode::Mixed if call % 2 == 0 => dec
                .read(&mut buf)
                .inspect(|&n| out.extend_from_slice(&buf[..n])),
            Mode::Mixed => dec.read_to_end(&mut out).map(|_| 0),
        };
        match result {
            // A frame's end, or the input's.
            Ok(0) => {
                ends.push(out.len());
                if dec.get_ref().pos == data.len() {
                    break;
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let reader = dec.get_mut();
                assert!(
                    reader.gate < data.len(),
                    "WouldBlock from the decoder itself"
                );
                reader.gate = (reader.gate + gates.unwrap().step).min(data.len());
            }
            Err(e) => return (out, ends, Err(e.to_string())),
        }
    }
    (out, ends, Ok(()))
}

fn assert_resumes(name: &str, data: &[u8], gates: &[Gates], dict: Option<&[u8]>) {
    let modes = [
        Mode::Read(4096),
        Mode::Read(1),
        Mode::ToEnd { fresh: false },
        Mode::ToEnd { fresh: true },
        Mode::FillBuf,
        Mode::Mixed,
    ];
    for stop in [false, true] {
        for mode in modes {
            let expected = decode(data, None, mode, dict, stop);
            for &gates in gates {
                let got = decode(data, Some(gates), mode, dict, stop);
                assert!(
                    got == expected,
                    "{name}: {mode:?}, {gates:?}, stop_at_frame_end {stop}: got {} bytes, \
                     ends {:?}, {:?}; expected {} bytes, ends {:?}, {:?}",
                    got.0.len(),
                    got.1,
                    got.2,
                    expected.0.len(),
                    expected.1,
                    expected.2,
                );
            }
        }
    }
}

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x as u8
        })
        .collect()
}

/// Text over two 64 KiB blocks, so linked blocks refer to earlier ones, then
/// noise that fills the third block, which the encoder stores uncompressed.
fn payload() -> Vec<u8> {
    let mut data = Vec::new();
    for i in 0..3300 {
        writeln!(data, "event {} service=ingest level=info", i % 97).unwrap();
    }
    data.extend(noise(90_000, 1));
    for i in 0..1200 {
        writeln!(data, "event {} service=ingest level=warn", i % 89).unwrap();
    }
    data
}

fn encode(info: FrameInfo, dict: Option<&[u8]>, data: &[u8]) -> Vec<u8> {
    let mut enc = match dict {
        Some(dict) => FrameEncoder::with_dictionary(Vec::new(), dict, DICT_ID, Some(info)).unwrap(),
        None => FrameEncoder::with_frame_info(info, Vec::new()),
    };
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

/// Where each block of a valid `frame` starts, from its header's flags.
fn block_offsets(frame: &[u8]) -> Vec<usize> {
    let flags = frame[4];
    let mut at = 7 + 8 * usize::from(flags & 0x08 != 0) + 4 * usize::from(flags & 0x01 != 0);
    let checksum = 4 * usize::from(flags & 0x10 != 0);
    let mut offsets = Vec::new();
    loop {
        let size = u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        if size == 0 {
            return offsets;
        }
        offsets.push(at);
        at += 4 + (size & 0x7FFF_FFFF) as usize + checksum;
    }
}

fn infos(len: usize) -> impl Iterator<Item = FrameInfo> {
    (0..16).map(move |bits| {
        FrameInfo::new()
            .block_size(BlockSize::Max64KB)
            .block_mode(if bits & 1 != 0 {
                BlockMode::Linked
            } else {
                BlockMode::Independent
            })
            .block_checksums(bits & 2 != 0)
            .content_checksum(bits & 4 != 0)
            .content_size((bits & 8 != 0).then_some(len as u64))
    })
}

#[test]
fn frames_decode_alike_wherever_the_reader_blocks() {
    let data = payload();
    for info in infos(data.len()) {
        let frame = encode(info, None, &data);
        let name = format!("{info:?}");
        let uncompressed = block_offsets(&frame)
            .iter()
            .filter(|&&at| frame[at + 3] & 0x80 != 0)
            .count();
        assert_eq!(uncompressed, 1, "{name}");
        let mut gates = steps(&[7, 1000, 4093]);
        gates.extend(midway(&frame));
        assert_resumes(&name, &frame, &gates, None);
        // Two frames, with an empty one between them.
        let empty = encode(info.content_size(None), None, b"");
        let three = [&frame[..], &empty, &frame].concat();
        let mut gates = steps(&[997]);
        gates.extend(midway(&three));
        assert_resumes(&format!("three frames, {name}"), &three, &gates, None);
    }
}

#[test]
fn frame_decodes_alike_when_the_reader_blocks_at_every_byte() {
    let mut data = payload();
    data.truncate(80_000);
    let info = FrameInfo::new()
        .block_size(BlockSize::Max64KB)
        .block_mode(BlockMode::Linked)
        .block_checksums(true)
        .content_checksum(true);
    let frame = encode(info, None, &data);
    assert_resumes("every byte", &frame, &steps(&[1]), None);
}

#[test]
fn dictionary_frames_decode_alike_wherever_the_reader_blocks() {
    let dict = b"event 0 service=ingest level=info\n".repeat(30);
    let data = payload();
    for mode in [BlockMode::Independent, BlockMode::Linked] {
        let info = FrameInfo::new()
            .block_size(BlockSize::Max64KB)
            .block_mode(mode)
            .content_checksum(true);
        let frame = encode(info, Some(&dict), &data);
        let mut gates = steps(&[3, 1000]);
        gates.extend(midway(&frame));
        assert_resumes(&format!("dict {mode:?}"), &frame, &gates, Some(&dict));
    }
}

#[test]
fn malformed_frames_fail_alike_wherever_the_reader_blocks() {
    let data = payload();
    for info in infos(data.len()) {
        let frame = encode(info, None, &data);
        let name = format!("{info:?}");
        // Cut in the header, the first block, a later one, and the end mark.
        for cut in [5, 20, frame.len() / 2, frame.len() - 2] {
            let mut gates = steps(&[7, 1000]);
            gates.extend(midway(&frame));
            assert_resumes(
                &format!("cut at {cut}, {name}"),
                &frame[..cut],
                &gates,
                None,
            );
        }
        // Bytes changed in the header, in block data, and at the end.
        for at in [5, frame.len() / 3, frame.len() - 1] {
            let mut bad = frame.clone();
            bad[at] ^= 0x41;
            let mut gates = steps(&[7, 1000]);
            gates.extend(midway(&frame));
            assert_resumes(&format!("bad byte at {at}, {name}"), &bad, &gates, None);
        }
    }
}

#[test]
fn read_to_end_resumes_after_would_block() {
    // As in #139: a source that has delivered part of a block. The first
    // read decodes what it can, the next ones resume once more arrives.
    let data = b"line 000000 -----\n".repeat(2000);
    let frame = encode(FrameInfo::new(), None, &data);
    let mut dec = FrameDecoder::new(Gated {
        data: &frame,
        pos: 0,
        gate: frame.len() / 2,
    });
    let mut out = Vec::new();
    let err = dec.read_to_end(&mut out).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
    assert_eq!(dec.get_ref().pos, frame.len() / 2);
    dec.get_mut().gate = frame.len();
    dec.read_to_end(&mut out).unwrap();
    assert_eq!(out, data);
}
