#![cfg(feature = "alloc")]
//! `Profile`: its one-shot methods, `Compressor::with_profile`,
//! `DictCompressor::with_profile` and `FrameEncoder::profile`. Every profile
//! writes plain LZ4: lz4rip's decoders and C lz4 decode it.

use lz4rip::block::{
    Compressor, DictCompressor, Profile, RatioCompressor, RatioDictCompressor, compress,
    compress_append, compress_ratio, decompress, decompress_into_with_dict,
    get_maximum_output_size,
};

const PROFILES: [Profile; 3] = [Profile::Fast, Profile::Standard, Profile::Ratio];

/// Pseudo-random words from a skewed vocabulary: text-like data.
fn words(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize
    };
    let vocab: Vec<Vec<u8>> = (0..2000)
        .map(|_| {
            let n = 2 + next() % 9;
            (0..n).map(|_| b'a' + (next() % 26) as u8).collect()
        })
        .collect();
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        // Squaring skews picks toward the front of the vocabulary.
        let r = next() % vocab.len();
        out.extend_from_slice(&vocab[r * r / vocab.len()]);
        out.push(if next() % 12 == 0 { b'\n' } else { b' ' });
    }
    out.truncate(len);
    out
}

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect()
}

const SIZES: &[usize] = &[
    0, 1, 12, 13, 100, 1024, 4096, 4097, 65534, 65535, 65536, 200_000, 600_000,
];

#[test]
fn one_shot_roundtrips_and_entry_points_agree() {
    for profile in PROFILES {
        for &len in SIZES {
            for input in [words(len, len as u64), noise(len, len as u64 + 1)] {
                let one_shot = profile.compress(&input);
                assert_eq!(
                    decompress(&one_shot, len).unwrap(),
                    input,
                    "{profile:?} len {len}"
                );

                let mut out = vec![0u8; get_maximum_output_size(len)];
                let n = profile.compress_into(&input, &mut out).unwrap();
                assert_eq!(&out[..n], &one_shot[..], "{profile:?} into, len {len}");

                let mut appended = b"head".to_vec();
                let n = profile.compress_append(&input, &mut appended);
                assert_eq!(n, one_shot.len(), "{profile:?} append, len {len}");
                assert_eq!(
                    &appended[4..],
                    &one_shot[..],
                    "{profile:?} append, len {len}"
                );
            }
        }
    }
}

#[test]
fn shorthands_equal_their_profiles() {
    for &len in SIZES {
        let input = words(len, len as u64 + 2);
        assert_eq!(Profile::default(), Profile::Fast);
        assert_eq!(Profile::Fast.compress(&input), compress(&input));
        let mut out = Vec::new();
        compress_append(&input, &mut out);
        assert_eq!(Profile::Fast.compress(&input), out);
        assert_eq!(Profile::Ratio.compress(&input), compress_ratio(&input));
    }
}

#[test]
fn output_too_small_is_an_error() {
    let input = words(10_000, 7);
    let mut out = vec![0u8; get_maximum_output_size(input.len()) - 1];
    for profile in PROFILES {
        assert!(profile.compress_into(&input, &mut out).is_err());
        assert!(
            Compressor::with_profile(profile)
                .compress_into(&input, &mut out)
                .is_err()
        );
    }
}

/// Standard sits between the other two on text.
#[test]
fn standard_between_fast_and_ratio_on_text() {
    for len in [8 * 1024, 64 * 1024, 512 * 1024] {
        let input = words(len, 42);
        let [fast, standard, ratio] = PROFILES.map(|p| p.compress(&input).len());
        assert!(
            standard < fast,
            "len {len}: standard {standard} >= fast {fast}"
        );
        assert!(
            ratio < standard,
            "len {len}: ratio {ratio} >= standard {standard}"
        );
    }
}

/// From 64 KiB, Standard writes about what lz4_flex writes: the same 16 KB
/// table, with a faster skip (1.2% more on this word list, 0.7% on Silesia).
#[test]
fn standard_within_two_percent_of_lz4_flex_from_64k() {
    for len in [65_536, 200_000, 600_000] {
        let input = words(len, 43);
        let standard = Profile::Standard.compress(&input).len();
        let flex = lz4_flex_upstream::block::compress(&input).len();
        assert!(
            standard * 100 <= flex * 102,
            "len {len}: standard {standard}, lz4_flex {flex}"
        );
    }
}

#[test]
fn compressor_roundtrips_across_sizes() {
    for profile in PROFILES {
        let mut comp = Compressor::with_profile(profile);
        let mut out = Vec::new();
        for i in 0..400u64 {
            let len = [13, 64, 200, 256, 900, 1500, 5000, 70_000][i as usize % 8];
            let input = if i % 5 == 0 {
                noise(len, i)
            } else {
                words(len, i)
            };
            let compressed = comp.compress(&input);
            assert_eq!(
                decompress(&compressed, len).unwrap(),
                input,
                "{profile:?} call {i}"
            );
            let mut into = vec![0u8; get_maximum_output_size(len)];
            let n = comp.compress_into(&input, &mut into).unwrap();
            assert_eq!(decompress(&into[..n], len).unwrap(), input);
            out.clear();
            comp.compress_append(&input, &mut out);
            assert_eq!(decompress(&out, len).unwrap(), input);
        }
    }
}

/// `with_profile(Fast)` is `new()`, and `with_profile(Ratio)` is
/// `RatioCompressor`.
#[test]
fn compressor_profiles_match_their_types() {
    let mut fast = Compressor::with_profile(Profile::Fast);
    let mut new = Compressor::new();
    let mut ratio = Compressor::with_profile(Profile::Ratio);
    let mut ratio_type = RatioCompressor::new();
    for i in 0..300u64 {
        let len = [13, 64, 256, 700, 3000, 9000, 80_000][i as usize % 7];
        let input = words(len, i + 100);
        assert_eq!(fast.compress(&input), new.compress(&input), "fast call {i}");
        assert_eq!(
            ratio.compress(&input),
            ratio_type.compress(&input),
            "ratio call {i}"
        );
    }
    // The profile boxes its tables.
    let extra = ratio.heap_size() - ratio_type.heap_size();
    assert!(extra < 256, "{extra} B more");
    assert_eq!(fast.heap_size(), new.heap_size());
}

/// Below 64 KiB, Standard hashes 5 bytes where lz4_flex hashes 4. It skips
/// 4-byte matches, which save at most a byte each, so it writes about
/// lz4_flex's size on Silesia in fewer sequences. This word list repeats
/// short words, which favors 4-byte matches: 4.4% more at 65,000 B.
#[test]
fn standard_within_five_percent_of_lz4_flex_below_64k() {
    for len in [1000, 4096, 30_000, 65_000] {
        let input = words(len, 44);
        let standard = Profile::Standard.compress(&input).len();
        let flex = lz4_flex_upstream::block::compress(&input).len();
        assert!(
            standard * 100 <= flex * 105,
            "len {len}: standard {standard}, lz4_flex {flex}"
        );
    }
}

/// A standard dict compressor also matches within inputs of up to 128 B,
/// where the fast one probes only the dictionary.
#[test]
fn standard_dict_matches_within_small_inputs() {
    let dict = words(2_000, 21);
    let half = noise(60, 49);
    let input = [&half[..], &half[..]].concat();
    let fast = DictCompressor::new(&dict).compress(&input).len();
    let standard = DictCompressor::with_profile(&dict, Profile::Standard)
        .compress(&input)
        .len();
    assert!(standard + 40 < fast, "standard {standard}, fast {fast}");
}

/// Dict compressors reuse their main table for inputs of up to 1 KB, the
/// standard one from 0 B, and its `u16` positions wrap every 64 KB of them.
/// Stale entries must act like an empty table.
#[test]
fn dict_compressor_epoch_wraps_match_fresh() {
    let dict = words(2_000, 26);
    let corpus = words(64 * 1024, 27);
    let sizes = [0, 1, 12, 13, 64, 128, 129, 700, 1024];
    for profile in [Profile::Fast, Profile::Standard] {
        let mut reused = DictCompressor::with_profile(&dict, profile);
        // About 200 KB of inputs up to 1 KB: the positions wrap 3 times.
        for i in 0..1_000 {
            let size = sizes[i % sizes.len()];
            let start = i * 997 % (corpus.len() - size);
            let input = &corpus[start..start + size];
            let fresh = DictCompressor::with_profile(&dict, profile).compress(input);
            assert_eq!(reused.compress(input), fresh, "{profile:?} {i}, len {size}");
            let mut back = vec![0u8; size];
            decompress_into_with_dict(&fresh, &mut back, &dict).unwrap();
            assert_eq!(back, input, "{profile:?} {i}, len {size}");
        }
    }
}

/// A standard compressor makes its 8 KB table on its first input below
/// 64 KiB and its 16 KB table on its first larger one, so one for small
/// messages never holds the large table, nor one for large chunks the small.
#[test]
fn standard_compressor_makes_tables_lazily() {
    let mut small_first = Compressor::with_profile(Profile::Standard);
    // No table yet, only the box around them.
    let boxed = small_first.heap_size();
    assert!(boxed < 256, "{boxed} B");
    for len in [64, 256, 4096, 65_534] {
        small_first.compress(&words(len, 46));
        assert_eq!(small_first.heap_size() - boxed, 8 * 1024, "len {len}");
    }
    small_first.compress(&words(65_535, 47));
    assert_eq!(small_first.heap_size() - boxed, 24 * 1024);

    let mut large_first = Compressor::with_profile(Profile::Standard);
    large_first.compress(&words(200_000, 48));
    assert_eq!(large_first.heap_size() - boxed, 16 * 1024);
}

/// Dicts of every size class: ignored (under 4 bytes), small, and over the
/// 64 KiB window.
const DICT_SIZES: &[usize] = &[0, 3, 4, 100, 2_000, 30_000, 70_000];

#[test]
fn dict_compressor_roundtrips() {
    for profile in PROFILES {
        for &dict_len in DICT_SIZES {
            let dict = words(dict_len, 21);
            let mut comp = DictCompressor::with_profile(&dict, profile);
            for &len in SIZES {
                for input in [words(len, len as u64 + 5), noise(len, len as u64 + 6)] {
                    let compressed = comp.compress(&input);
                    let mut back = vec![0u8; len];
                    let n = decompress_into_with_dict(&compressed, &mut back, &dict).unwrap();
                    assert_eq!(n, len);
                    assert_eq!(back, input, "{profile:?} dict {dict_len}, len {len}");

                    let mut out = Vec::new();
                    comp.compress_append(&input, &mut out);
                    let n = decompress_into_with_dict(&out, &mut back, &dict).unwrap();
                    assert_eq!(&back[..n], &input[..]);
                }
            }
        }
    }
}

#[test]
fn dict_compressor_profiles_match_their_types() {
    for &dict_len in DICT_SIZES {
        let dict = words(dict_len, 22);
        let mut fast = DictCompressor::with_profile(&dict, Profile::Fast);
        let mut new = DictCompressor::new(&dict);
        let mut ratio = DictCompressor::with_profile(&dict, Profile::Ratio);
        let mut ratio_type = RatioDictCompressor::new(&dict);
        for i in 0..100u64 {
            let len = [0, 13, 64, 300, 1500, 4000, 9000, 70_000][i as usize % 8];
            let input = words(len, i);
            assert_eq!(
                fast.compress(&input),
                new.compress(&input),
                "dict {dict_len}"
            );
            assert_eq!(
                ratio.compress(&input),
                ratio_type.compress(&input),
                "dict {dict_len}"
            );
        }
        assert_eq!(fast.heap_size(), new.heap_size());
        // The profile boxes its tables' state.
        let extra = ratio.heap_size() - ratio_type.heap_size();
        assert!(extra < 512, "dict {dict_len}: {extra} B more");
    }
}

#[test]
fn standard_dict_compressor_uses_the_dict() {
    let dict = words(4_000, 24);
    let mut with_dict = DictCompressor::with_profile(&dict, Profile::Standard);
    let mut without = Compressor::with_profile(Profile::Standard);
    for (start, len) in [(0, 200), (1_000, 600), (2_500, 1_400)] {
        let input = &dict[start..start + len];
        let small = with_dict.compress(input).len();
        let plain = without.compress(input).len();
        assert!(
            small * 4 < plain,
            "len {len}: {small} with dict, {plain} without"
        );
    }
}

#[cfg(not(all(target_arch = "arm", target_os = "linux", target_env = "gnu")))]
#[test]
fn c_lz4_decodes_every_profile() {
    let dict = words(2_000, 25);
    for profile in PROFILES {
        let mut comp = Compressor::with_profile(profile);
        let mut dict_comp = DictCompressor::with_profile(&dict, profile);
        for &len in SIZES {
            for input in [words(len, len as u64 + 3), noise(len, len as u64 + 4)] {
                for compressed in [profile.compress(&input), comp.compress(&input)] {
                    let mut out = vec![0u8; len];
                    let n = lzzzz::lz4::decompress(&compressed, &mut out).unwrap();
                    assert_eq!(n, len);
                    assert_eq!(out, input, "{profile:?} len {len}");
                }
                let compressed = dict_comp.compress(&input);
                let mut out = vec![0u8; len];
                let n = lzzzz::lz4::decompress_with_dict(&compressed, &mut out, &dict).unwrap();
                assert_eq!(n, len);
                assert_eq!(out, input, "{profile:?} dict, len {len}");
            }
        }
    }
}

#[cfg(feature = "frame")]
mod frame {
    use super::{PROFILES, noise, words};
    use lz4rip::Profile;
    use lz4rip::frame::{BlockMode, BlockSize, FrameDecoder, FrameEncoder, FrameInfo};
    use std::io::{Read, Write};

    fn encode(enc: FrameEncoder<Vec<u8>>, input: &[u8], chunk: usize) -> Vec<u8> {
        let mut enc = enc;
        for c in input.chunks(chunk.max(1)) {
            enc.write_all(c).unwrap();
        }
        enc.finish().unwrap()
    }

    fn decode(mut dec: FrameDecoder<&[u8]>) -> Vec<u8> {
        let mut out = Vec::new();
        dec.read_to_end(&mut out).unwrap();
        out
    }

    fn infos() -> Vec<FrameInfo> {
        let mut v = Vec::new();
        for mode in [BlockMode::Independent, BlockMode::Linked] {
            for size in [BlockSize::Max64KB, BlockSize::Max256KB] {
                v.push(
                    FrameInfo::new()
                        .block_mode(mode)
                        .block_size(size)
                        .content_checksum(true),
                );
            }
        }
        v
    }

    #[test]
    fn roundtrip() {
        for profile in PROFILES {
            for info in infos() {
                for len in [0, 1000, 70_000, 300_000] {
                    for input in [words(len, 9), noise(len, 10)] {
                        for chunk in [7_000, 100_000] {
                            let enc =
                                FrameEncoder::with_frame_info(info, Vec::new()).profile(profile);
                            let compressed = encode(enc, &input, chunk);
                            assert_eq!(decode(FrameDecoder::new(&compressed)), input);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dictionary_roundtrip() {
        let dict = words(20_000, 11);
        for profile in PROFILES {
            for info in infos() {
                for len in [0, 1000, 300_000] {
                    let input = words(len, 12);
                    let enc = FrameEncoder::with_dictionary(Vec::new(), &dict, 5, Some(info))
                        .unwrap()
                        .profile(profile);
                    let compressed = encode(enc, &input, 50_000);
                    let dec = FrameDecoder::with_dictionary(&compressed[..], &dict, 5);
                    assert_eq!(decode(dec), input);
                }
            }
        }
    }

    #[test]
    fn ratio_profile_is_profile_ratio() {
        let input = words(300_000, 15);
        for info in infos() {
            let a = encode(
                FrameEncoder::with_frame_info(info, Vec::new()).ratio_profile(),
                &input,
                70_000,
            );
            let b = encode(
                FrameEncoder::with_frame_info(info, Vec::new()).profile(Profile::Ratio),
                &input,
                70_000,
            );
            assert_eq!(a, b, "{info:?}");
        }
    }

    #[test]
    fn standard_between_fast_and_ratio() {
        let input = words(1 << 20, 13);
        for info in infos() {
            let [fast, standard, ratio] = PROFILES.map(|p| {
                let enc = FrameEncoder::with_frame_info(info, Vec::new()).profile(p);
                encode(enc, &input, input.len()).len()
            });
            assert!(
                standard < fast,
                "{info:?}: standard {standard} >= fast {fast}"
            );
            assert!(
                ratio < standard,
                "{info:?}: ratio {ratio} >= standard {standard}"
            );
        }
    }

    #[cfg(not(all(target_arch = "arm", target_os = "linux", target_env = "gnu")))]
    #[test]
    fn c_lz4_decodes_standard_frames() {
        let input = words(300_000, 14);
        for info in infos() {
            let enc = FrameEncoder::with_frame_info(info, Vec::new()).profile(Profile::Standard);
            let compressed = encode(enc, &input, 70_000);
            let mut out = Vec::new();
            lzzzz::lz4f::decompress_to_vec(&compressed, &mut out).unwrap();
            assert_eq!(out, input);
        }
    }
}
