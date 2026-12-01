use lz4rip::block::{
    Compressor, CompressorRef, DecompressError, Decompressor, DecompressorRef, DictCompressor,
    DictCompressorRef, RatioCompressor, RatioDictCompressor, compress, compress_append,
    compress_ratio, compress_ratio_append, decompress, decompress_append, decompress_into,
};

/// Mixes literal runs, runs with periods 1 to 20, and copies of earlier
/// output, so decoding takes every match-copy path.
fn mixed_payload(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let r = next();
        match r % 4 {
            0 => {
                let n = 1 + (r >> 8) as usize % 80;
                out.extend((0..n).map(|_| next() as u8));
            }
            1 => {
                let period = 1 + (r >> 8) as usize % 20;
                let n = 4 + (r >> 16) as usize % 300;
                let pattern: Vec<u8> = (0..period).map(|_| next() as u8).collect();
                out.extend(pattern.iter().cycle().take(n));
            }
            _ if out.len() < 64 => out.extend_from_slice(b"the quick brown fox jumps over "),
            _ => {
                let n = 4 + (r >> 8) as usize % 200;
                let start = out.len() - 1 - (r >> 24) as usize % out.len().min(65_535);
                for i in 0..n {
                    out.push(out[start + i]);
                }
            }
        }
    }
    out.truncate(len);
    out
}

fn check_block(data: &[u8]) {
    let compressed = compress(data);

    // Exact size takes the slow tail paths; slack takes the wildcopy paths.
    for slack in [0, 64] {
        let mut buf = vec![0u8; data.len() + slack];
        let n = decompress_into(&compressed, &mut buf).unwrap();
        assert_eq!(&buf[..n], data);
    }

    let mut appended = b"prefix".to_vec();
    let n = decompress_append(&compressed, &mut appended, data.len()).unwrap();
    assert_eq!(n, data.len());
    assert_eq!(&appended[..6], b"prefix");
    assert_eq!(&appended[6..], data);
}

#[test]
fn into_and_append_match_input() {
    for (i, len) in [0, 1, 15, 16, 64, 300, 1000, 5000].into_iter().enumerate() {
        check_block(&mixed_payload(len, i as u64 + 1));
    }
}

#[test]
fn into_and_append_match_input_large() {
    check_block(&mixed_payload(70_000, 7));
}

#[test]
fn append_twice_concatenates() {
    let a = mixed_payload(700, 1);
    let b = mixed_payload(900, 2);
    let mut out = Vec::new();
    decompress_append(&compress(&a), &mut out, a.len()).unwrap();
    decompress_append(&compress(&b), &mut out, b.len()).unwrap();
    assert_eq!(&out[..a.len()], a);
    assert_eq!(&out[a.len()..], b);
}

#[test]
fn append_error_keeps_vec() {
    let data = mixed_payload(1000, 3);
    let compressed = compress(&data);
    let mut out = b"prefix".to_vec();

    let err = decompress_append(&compressed, &mut out, data.len() - 1).unwrap_err();
    assert!(matches!(err, DecompressError::OutputTooSmall { .. }));
    assert_eq!(out, b"prefix");

    let truncated = &compressed[..compressed.len() / 2];
    assert!(decompress_append(truncated, &mut out, data.len()).is_err());
    assert_eq!(out, b"prefix");
}

#[test]
fn append_does_not_reference_existing_bytes() {
    // Zero literals, then a match at offset 1 with nothing decoded before it.
    let block = [0x00, 0x01, 0x00];
    let mut out = b"abcd".to_vec();
    assert_eq!(
        decompress_append(&block, &mut out, 16),
        Err(DecompressError::OffsetOutOfBounds)
    );
    assert_eq!(out, b"abcd");
    assert_eq!(
        decompress_into(&block, &mut [0u8; 16]),
        Err(DecompressError::OffsetOutOfBounds)
    );
}

#[test]
fn append_errors_match_into() {
    let data = mixed_payload(1000, 4);
    let compressed = compress(&data);
    for (input, cap) in [
        (&compressed[..], data.len() - 1),
        (&compressed[..compressed.len() - 3], data.len()),
        (&[0x00, 0x00, 0x00][..], 16),
        (&[0x10][..], 16),
    ] {
        let expected = decompress_into(input, &mut vec![0u8; cap]).unwrap_err();
        let mut out = b"prefix".to_vec();
        assert_eq!(decompress_append(input, &mut out, cap), Err(expected));
        assert_eq!(out, b"prefix");
    }
}

#[test]
fn dict_into_and_append_match_input() {
    let corpus = mixed_payload(6000, 5);
    let (dict, input) = corpus.split_at(2048);
    // Starts with dictionary content, so early matches reach into the dict.
    let input = [&dict[1000..1500], input].concat();
    let compressed = DictCompressor::new(dict).compress(&input);

    let owned = Decompressor::with_dict(dict);
    let borrowed = DecompressorRef::with_dict(dict);

    let mut buf = vec![0u8; input.len()];
    assert_eq!(
        owned.decompress_into(&compressed, &mut buf),
        Ok(input.len())
    );
    assert_eq!(buf, input);
    let mut buf = vec![0u8; input.len() + 64];
    assert_eq!(
        borrowed.decompress_into(&compressed, &mut buf),
        Ok(input.len())
    );
    assert_eq!(&buf[..input.len()], input);

    let mut out = b"prefix".to_vec();
    assert_eq!(
        owned.decompress_append(&compressed, &mut out, input.len()),
        Ok(input.len())
    );
    assert_eq!(&out[6..], input);

    let mut out = Vec::new();
    assert_eq!(
        borrowed.decompress_append(&compressed, &mut out, input.len()),
        Ok(input.len())
    );
    assert_eq!(out, input);
}

/// A literal-only block, as incompressible input gives, skips the zero fill
/// on the `Vec` APIs. Results and errors stay those of `decompress_into`.
#[test]
fn literal_only_blocks_match_into() {
    for len in [0usize, 1, 14, 15, 16, 269, 270, 271, 524, 525, 4096] {
        let data: Vec<u8> = (0..len as u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect();
        let mut block = Vec::new();
        if len < 15 {
            block.push((len as u8) << 4);
        } else {
            block.push(0xF0);
            let mut rest = len - 15;
            while rest >= 255 {
                block.push(255);
                rest -= 255;
            }
            block.push(rest as u8);
        }
        block.extend_from_slice(&data);
        for limit in [len.saturating_sub(1), len, len + 1, 1 << 20] {
            let mut buf = vec![0u8; limit];
            let expected = decompress_into(&block, &mut buf).map(|n| buf[..n].to_vec());
            assert_eq!(
                decompress(&block, limit),
                expected,
                "len {len} limit {limit}"
            );
            let dict = Decompressor::with_dict(b"some dictionary");
            assert_eq!(
                dict.decompress(&block, limit),
                expected,
                "len {len} limit {limit}"
            );
            for prefix in [&b""[..], b"prefix"] {
                let mut out = prefix.to_vec();
                let result = decompress_append(&block, &mut out, limit);
                assert_eq!(
                    result,
                    expected.as_ref().map(Vec::len).map_err(Clone::clone)
                );
                let want = match &expected {
                    Ok(decoded) => [prefix, decoded].concat(),
                    Err(_) => prefix.to_vec(),
                };
                assert_eq!(out, want, "len {len} limit {limit}");
            }
        }
    }
}

/// Inputs for the compress-append tests: up to 2 MiB, so outputs pass the
/// 64 KiB zero-fill step many times.
fn compress_inputs() -> Vec<Vec<u8>> {
    let mut inputs: Vec<Vec<u8>> = [0, 1, 12, 13, 100, 1024, 5000, 70_000, 2 << 20]
        .into_iter()
        .enumerate()
        .map(|(i, len)| mixed_payload(len, i as u64 + 11))
        .collect();
    inputs.push(vec![0u8; 3 << 20]);
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    inputs.push(
        (0..300_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect(),
    );
    inputs
}

/// Appends each input with `append` after a prefix and checks the bytes
/// equal `compress`'s and `decode` back.
fn check_compress_append(
    mut compress: impl FnMut(&[u8]) -> Vec<u8>,
    mut append: impl FnMut(&[u8], &mut Vec<u8>) -> usize,
    decode: impl Fn(&[u8], usize) -> Vec<u8>,
) {
    for input in compress_inputs() {
        let want = compress(&input);
        let mut out = b"prefix".to_vec();
        let n = append(&input, &mut out);
        assert_eq!(n, want.len(), "len {}", input.len());
        assert_eq!(&out[..6], b"prefix");
        assert!(out[6..] == want[..], "len {}", input.len());
        assert!(decode(&out[6..], input.len()) == input);
    }
}

fn plain(block: &[u8], len: usize) -> Vec<u8> {
    decompress(block, len).unwrap()
}

#[test]
fn compress_append_matches_compress() {
    check_compress_append(compress, compress_append, plain);
    check_compress_append(compress_ratio, compress_ratio_append, plain);

    let (mut a, mut b) = (Compressor::new(), Compressor::new());
    check_compress_append(|i| a.compress(i), |i, o| b.compress_append(i, o), plain);
    let (mut a, mut b) = (CompressorRef::new(), CompressorRef::new());
    check_compress_append(|i| a.compress(i), |i, o| b.compress_append(i, o), plain);
    let (mut a, mut b) = (RatioCompressor::new(), RatioCompressor::new());
    check_compress_append(|i| a.compress(i), |i, o| b.compress_append(i, o), plain);
}

#[test]
fn dict_compress_append_matches_compress() {
    let dict = mixed_payload(4096, 21);
    let decoder = Decompressor::with_dict(&dict);
    let decode = |block: &[u8], len| decoder.decompress(block, len).unwrap();
    let (mut a, mut b) = (DictCompressor::new(&dict), DictCompressor::new(&dict));
    check_compress_append(|i| a.compress(i), |i, o| b.compress_append(i, o), decode);
    let (mut a, mut b) = (DictCompressorRef::new(&dict), DictCompressorRef::new(&dict));
    check_compress_append(|i| a.compress(i), |i, o| b.compress_append(i, o), decode);
    let (mut a, mut b) = (
        RatioDictCompressor::new(&dict),
        RatioDictCompressor::new(&dict),
    );
    check_compress_append(|i| a.compress(i), |i, o| b.compress_append(i, o), decode);
}

#[test]
fn compress_append_twice_concatenates() {
    let a = mixed_payload(70_000, 31);
    let b = mixed_payload(900, 32);
    let mut out = Vec::new();
    let n = compress_append(&a, &mut out);
    compress_append(&b, &mut out);
    assert_eq!(decompress(&out[..n], a.len()).unwrap(), a);
    assert_eq!(decompress(&out[n..], b.len()).unwrap(), b);
}
