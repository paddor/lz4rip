#![no_main]
//! A `FrameDecoder` on a reader that returns `WouldBlock` must decode like one
//! on a blocking reader: the same bytes and the same errors, wherever the
//! reader stops, with `read`, with `read_to_end` into new buffers, and with
//! both by turns. For arbitrary bytes and for valid frames of any settings.
use libfuzzer_sys::fuzz_target;
use lz4rip::frame::{BlockMode, BlockSize, FrameDecoder, FrameEncoder, FrameInfo};
use std::io::{self, Read, Write};

/// Serves `data` up to `gate`, then `WouldBlock`, and EOF at the end. Each
/// `WouldBlock` serves the next of `steps` more bytes.
struct Gated<'a> {
    data: &'a [u8],
    pos: usize,
    gate: usize,
    steps: &'a [u8],
    next: usize,
}

impl Read for Gated<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.gate && self.gate < self.data.len() {
            let step = self.steps.get(self.next % self.steps.len().max(1));
            self.next += 1;
            // Steps of 1-255 bytes, or 1-64 KiB for a step byte of 0.
            let step = match step {
                Some(0) => 1 + self.next * 977 % 65_536,
                Some(&step) => step as usize,
                None => 1,
            };
            self.gate = (self.gate + step).min(self.data.len());
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let n = out.len().min(self.gate - self.pos);
        out[..n].copy_from_slice(&self.data[self.pos..][..n]);
        self.pos += n;
        Ok(n)
    }
}

/// Decodes with `read` calls of `chunk` bytes (`read_to_end` calls into new
/// buffers for 0, both by turns for 1), retrying on `WouldBlock`.
fn decode(data: &[u8], steps: Option<&[u8]>, chunk: usize) -> (Vec<u8>, Result<(), String>) {
    let gate = if steps.is_some() { 0 } else { data.len() };
    let steps = steps.unwrap_or_default();
    let mut dec = FrameDecoder::new(Gated {
        data,
        pos: 0,
        gate,
        steps,
        next: 0,
    });
    let mut out = Vec::new();
    let mut buf = vec![0; chunk.max(100)];
    for call in 0usize.. {
        let result = if chunk == 0 || (chunk == 1 && call % 2 == 1) {
            let mut part = Vec::new();
            let result = dec.read_to_end(&mut part);
            out.extend_from_slice(&part);
            result.map(|_| 0)
        } else {
            let len = if chunk == 1 { 100 } else { chunk };
            dec.read(&mut buf[..len]).inspect(|&n| out.extend_from_slice(&buf[..n]))
        };
        match result {
            Ok(0) if dec.get_ref().pos == data.len() => break,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return (out, Err(e.to_string())),
        }
    }
    (out, Ok(()))
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 8 {
        return;
    }
    let (ctl, rest) = data.split_at(8);
    let chunk = ctl[0] as usize % 300;
    let steps = &ctl[4..8];
    let info = FrameInfo::new()
        .block_mode(if ctl[1] & 1 != 0 {
            BlockMode::Linked
        } else {
            BlockMode::Independent
        })
        .block_size(BlockSize::Max64KB)
        .block_checksums(ctl[1] & 2 != 0)
        .content_checksum(ctl[1] & 4 != 0);
    // Repeated, so frames span several blocks.
    let content = rest.repeat(ctl[2] as usize % 48 + 1);
    let info = if ctl[1] & 8 != 0 {
        info.content_size(Some(content.len() as u64))
    } else {
        info
    };
    let mut enc = FrameEncoder::with_frame_info(info, Vec::new());
    enc.write_all(&content).unwrap();
    let frame = enc.finish().unwrap();
    // A valid frame, two of them, a cut one, and the raw bytes.
    let two = [&frame[..], &frame[..]].concat();
    let cut = &frame[..frame.len() - 1 - ctl[3] as usize % frame.len().min(64)];
    for input in [&frame[..], &two[..], cut, rest] {
        assert!(decode(input, Some(steps), chunk) == decode(input, None, chunk));
    }
    assert!(decode(&frame, Some(steps), chunk) == (content, Ok(())));
});
