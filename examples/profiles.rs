//! Profiles: `Fast` (the default), `Standard` for C lz4's and lz4_flex's
//! output size, and `Ratio` for smaller output. Decoding does not change.

use std::io::Write;

use lz4rip::block::{Compressor, Profile, RatioCompressor, compress_ratio, decompress};
use lz4rip::frame::FrameEncoder;

/// Some English text with Markdown and code.
const TEXT: &[u8] = include_bytes!("../CHANGELOG.md");

fn main() {
    for profile in [Profile::Fast, Profile::Standard, Profile::Ratio] {
        let block = profile.compress(TEXT);
        assert_eq!(decompress(&block, TEXT.len()).unwrap(), TEXT);
        println!("{} bytes: {} {profile:?}", TEXT.len(), block.len());
    }

    // A kept compressor reuses its tables across calls.
    let mut comp = Compressor::with_profile(Profile::Standard);
    let block = comp.compress(TEXT);
    assert_eq!(decompress(&block, TEXT.len()).unwrap(), TEXT);

    // The ratio profile has shorthands of its own, with the same output.
    let mut ratio = RatioCompressor::new();
    assert_eq!(ratio.compress(TEXT), compress_ratio(TEXT));
    assert_eq!(compress_ratio(TEXT), Profile::Ratio.compress(TEXT));

    // Frames take a profile too.
    let mut enc = FrameEncoder::new(Vec::new()).profile(Profile::Standard);
    enc.write_all(TEXT).unwrap();
    println!("standard frame: {} bytes", enc.finish().unwrap().len());
}
