//! The ratio profile: smaller LZ4 output, slower compression. Decoding does
//! not change.

use std::io::Write;

use lz4rip::block::{RatioCompressor, compress, compress_ratio, decompress};
use lz4rip::frame::FrameEncoder;

/// Some English text with Markdown and code.
const TEXT: &[u8] = include_bytes!("../CHANGELOG.md");

fn main() {
    let fast = compress(TEXT);
    let small = compress_ratio(TEXT);
    assert_eq!(decompress(&small, TEXT.len()).unwrap(), TEXT);
    println!(
        "{} bytes: {} default, {} ratio profile",
        TEXT.len(),
        fast.len(),
        small.len()
    );

    // Reuses its tables across calls, with the same output.
    let mut comp = RatioCompressor::new();
    assert_eq!(comp.compress(TEXT), small);

    // Frames take the ratio profile too.
    let mut enc = FrameEncoder::new(Vec::new()).ratio_profile();
    enc.write_all(TEXT).unwrap();
    println!("ratio frame: {} bytes", enc.finish().unwrap().len());
}
