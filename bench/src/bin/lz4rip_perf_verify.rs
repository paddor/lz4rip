//! Local performance gate for lz4rip's encode and decode paths.
//!
//! Floors come from `.perf_hw` in the repository root, which is ignored:
//! each machine keeps its own, per build. Without it, loose smoke floors
//! apply. See "Performance gate" in `DEVELOPMENT.md`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use lz4rip::block::DictTrainer;
// lz4rip's API, compiled in a library crate as in applications.
use lz4rip_bench::{self as app, Frame};

const KIB: usize = 1024;
const MIB: usize = 1024 * KIB;

/// Inputs per case, so small cases cycle through distinct data.
const CASE_BYTES: usize = MIB;
const MAX_INPUTS: usize = 256;

/// `FrameEncoder` cases write their input this many bytes at a time.
const FRAME_CHUNK: usize = 64 * KIB;

/// The dictionary size for dictionary cases, as for small messages.
const DICT_SIZE: usize = 2 * KIB;

/// The lowest share of the median a suggested floor keeps, however widely
/// a case's runs spread.
const MIN_KEEP: f64 = 0.85;

/// One timed batch runs at least this long, so reading the clock costs well
/// under 1% of it.
const MIN_BATCH_NS: u64 = 100_000;

/// Workers run with this `argv[0]`. `std::env::args` copies it to the heap,
/// so the length of the binary's path there moved every later buffer, and
/// small cases by up to 20%, with where the binary lies.
const WORKER_ARG0: &str = "lz4rip_perf_verify";

/// The capacity of corpus paths, so where the corpus lies does not move a
/// worker's later buffers either.
const PATH_CAPACITY: usize = 4096;

/// The Silesia corpus. The `silesia` cases run only when all are present.
const SILESIA: &[&str] = &[
    "dickens", "mozilla", "mr", "nci", "ooffice", "osdb", "reymont", "samba", "sao", "webster",
    "x-ray", "xml",
];

/// A way to build the gate. Builds differ in code generation, so each keeps
/// its own floors.
struct Build {
    name: &'static str,
    about: &'static str,
    /// `CARGO_ENCODED_RUSTFLAGS`, or `None` for the repository's config.
    rustflags: Option<&'static str>,
    lto: bool,
}

/// Starts every function on a 64-byte line. Without the JCC erratum flag, a
/// hot loop's speed on Skylake-family CPUs depends on its address mod 32,
/// which any code placed before it moves: the same encoder loop measured 11%
/// slower at 0 mod 32 than at 16. Pinned, the portable builds compare code,
/// not where the linker put it.
const PINNED: &str = "-Cllvm-args=-align-all-functions=6";

/// The repository's config sets the JCC erratum flag on x86_64 and nothing
/// elsewhere, so the `repo` build pins functions there: on the Apple M5 the
/// same `Compressor` code measured 20% apart at two placements.
const REPO_FLAGS: Option<&str> = if cfg!(target_arch = "x86_64") {
    None
} else {
    Some(PINNED)
};

const BUILDS: &[Build] = &[
    Build {
        name: "repo",
        about: "the repository's `.cargo/config.toml`: JCC erratum flag on x86_64; elsewhere functions on 64-byte lines",
        rustflags: REPO_FLAGS,
        lto: false,
    },
    Build {
        name: "portable",
        about: "as dependent crates build, with functions on 64-byte lines",
        rustflags: Some(PINNED),
        lto: false,
    },
    Build {
        name: "portable-lto",
        about: "portable with fat LTO and one codegen unit",
        rustflags: Some(PINNED),
        lto: true,
    },
];

/// The build this binary is, as `--builds` names it at compile time. A
/// plain `cargo run` from the repository root builds `repo`.
fn build_name() -> &'static str {
    option_env!("LZ4RIP_PERF_BUILD").unwrap_or("repo")
}

#[derive(Clone, Copy)]
enum Data {
    /// JSON log lines.
    Text,
    /// Little-endian sensor records: timestamp, id, `f32` value, flags.
    Binary,
    /// Training metric points: key, noisy `f64` value, step, timestamp.
    /// Few long matches and many short ones.
    Points,
    /// Random bytes, which lz4rip passes through as literals.
    Random,
    /// An Arrow-like `Int64` column: `n as i64` for consecutive `n`.
    Int64,
    /// An Arrow-like `Float64` column: `n as f64 * 1.5` for consecutive `n`.
    Float64,
    /// Slices spread over every Silesia file, when the corpus is present.
    Silesia,
}

#[derive(Clone, Copy)]
enum Op {
    /// `block::compress`, one call per input.
    Compress,
    /// `block::compress_into` a reused buffer.
    CompressInto,
    /// One kept `block::Compressor`, `compress_into` a reused buffer.
    Compressor,
    /// `block::Profile::Standard.compress`, one call per input.
    Standard,
    /// One kept `block::Compressor::with_profile(Standard)`, `compress_into`
    /// a reused buffer.
    StandardCompressor,
    /// One kept `block::DictCompressor::with_profile(dict, Standard)`,
    /// `compress_into` a reused buffer.
    StandardDict,
    /// `block::compress_ratio`, one call per input.
    Ratio,
    /// One kept `block::RatioCompressor`, `compress_into` a reused buffer.
    RatioCompressor,
    /// One kept `block::DictCompressor`, `compress_into` a reused buffer.
    Dict,
    /// One kept `block::RatioDictCompressor`, `compress_into` a reused
    /// buffer.
    RatioDict,
    /// A new `FrameEncoder` per input into a `Vec`, fed 64 KiB at a time.
    Frame,
    /// As `Frame`, with linked blocks.
    FrameLinked,
    /// As `Frame`, with the standard profile.
    FrameStandard,
    /// As `Frame`, with the ratio profile.
    FrameRatio,
    /// `block::decompress` of `block::compress` blocks, sized exactly.
    Decompress,
    /// `block::decompress_into` a reused buffer, of `block::compress` blocks.
    DecompressInto,
    /// `block::decompress_into` a reused buffer, of
    /// `block::Profile::Standard` blocks.
    DecompressStandard,
    /// `block::decompress_into` a reused buffer, of `block::compress_ratio`
    /// blocks.
    DecompressRatio,
    /// One kept `block::Decompressor::with_dict`, `decompress_into` a reused
    /// buffer, of `DictCompressor` blocks.
    DecompressDict,
    /// A new `FrameDecoder` per frame, `read_to_end` a reused `Vec`, of
    /// `Frame` frames.
    FrameDecode,
    /// As `FrameDecode`, of `FrameLinked` frames.
    FrameDecodeLinked,
}

impl Op {
    const fn encodes(self) -> bool {
        !matches!(
            self,
            Op::Decompress
                | Op::DecompressInto
                | Op::DecompressStandard
                | Op::DecompressRatio
                | Op::DecompressDict
                | Op::FrameDecode
                | Op::FrameDecodeLinked
        )
    }

    const fn uses_dict(self) -> bool {
        matches!(
            self,
            Op::Dict | Op::StandardDict | Op::RatioDict | Op::DecompressDict
        )
    }
}

struct Case {
    section: &'static str,
    key: &'static str,
    op: Op,
    data: Data,
    len: usize,
}

const fn case(section: &'static str, key: &'static str, op: Op, data: Data, len: usize) -> Case {
    Case {
        section,
        key,
        op,
        data,
        len,
    }
}

/// Every case, named `section.key`. The shapes follow how lz4rip is used:
/// one-shot block calls per message, compressors kept across messages, the
/// ratio profile, dictionaries for small messages, frame streams and
/// per-message frames, and the matching decoders. Sizes run from 64 B
/// messages to 4 MiB streams.
#[rustfmt::skip]
fn cases() -> Vec<Case> {
    use Data::{Binary, Float64, Int64, Points, Random, Silesia, Text};
    use Op::*;
    vec![
        case("compress", "64b", Compress, Text, 64),
        case("compress", "256b", Compress, Text, 256),
        case("compress", "1k", Compress, Text, KIB),
        case("compress", "4k", Compress, Text, 4 * KIB),
        case("compress", "16k", Compress, Text, 16 * KIB),
        case("compress", "64k", Compress, Text, 64 * KIB),
        case("compress", "256k", Compress, Text, 256 * KIB),
        case("compress", "1m", Compress, Text, MIB),
        case("compress_into", "256b", CompressInto, Text, 256),
        case("compress_into", "4k", CompressInto, Text, 4 * KIB),
        case("compress_into", "64k", CompressInto, Text, 64 * KIB),
        case("compressor", "64b", Compressor, Text, 64),
        case("compressor", "256b", Compressor, Text, 256),
        case("compressor", "1k", Compressor, Text, KIB),
        case("compressor", "4k", Compressor, Text, 4 * KIB),
        case("compressor", "16k", Compressor, Text, 16 * KIB),
        case("compressor", "64k", Compressor, Text, 64 * KIB),
        case("compressor", "1m", Compressor, Text, MIB),
        case("compressor", "4k_bin", Compressor, Binary, 4 * KIB),
        case("compressor", "64k_bin", Compressor, Binary, 64 * KIB),
        case("compressor", "4k_points", Compressor, Points, 4 * KIB),
        case("compressor", "64k_points", Compressor, Points, 64 * KIB),
        case("standard", "1k", Standard, Text, KIB),
        case("standard", "16k", Standard, Text, 16 * KIB),
        case("standard", "256k", Standard, Text, 256 * KIB),
        case("standard_compressor", "256b", StandardCompressor, Text, 256),
        case("standard_compressor", "4k", StandardCompressor, Text, 4 * KIB),
        case("standard_compressor", "64k", StandardCompressor, Text, 64 * KIB),
        case("standard_dict", "256b", StandardDict, Text, 256),
        case("standard_dict", "1k", StandardDict, Text, KIB),
        case("ratio", "1k", Ratio, Text, KIB),
        case("ratio", "16k", Ratio, Text, 16 * KIB),
        case("ratio", "256k", Ratio, Text, 256 * KIB),
        case("ratio_compressor", "256b", RatioCompressor, Text, 256),
        case("ratio_compressor", "4k", RatioCompressor, Text, 4 * KIB),
        case("ratio_compressor", "64k", RatioCompressor, Text, 64 * KIB),
        case("dict", "64b", Dict, Text, 64),
        case("dict", "256b", Dict, Text, 256),
        case("dict", "1k", Dict, Text, KIB),
        case("dict", "4k", Dict, Text, 4 * KIB),
        case("ratio_dict", "256b", RatioDict, Text, 256),
        case("ratio_dict", "1k", RatioDict, Text, KIB),
        case("frame", "1k", Frame, Text, KIB),
        case("frame", "64k", Frame, Text, 64 * KIB),
        case("frame", "4m", Frame, Text, 4 * MIB),
        case("frame", "4m_linked", FrameLinked, Text, 4 * MIB),
        case("frame", "1m_standard", FrameStandard, Text, MIB),
        case("frame", "1m_ratio", FrameRatio, Text, MIB),
        case("incompressible", "compress_4k", Compress, Random, 4 * KIB),
        case("incompressible", "compressor_64k", Compressor, Random, 64 * KIB),
        case("incompressible", "frame_1m", Frame, Random, MIB),
        case("incompressible", "standard_compressor_64k", StandardCompressor, Random, 64 * KIB),
        case("incompressible", "decompress_into_64k", DecompressInto, Random, 64 * KIB),
        case("decompress", "64b", Decompress, Text, 64),
        case("decompress", "1k", Decompress, Text, KIB),
        case("decompress", "16k", Decompress, Text, 16 * KIB),
        case("decompress", "256k", Decompress, Text, 256 * KIB),
        case("decompress_into", "64b", DecompressInto, Text, 64),
        case("decompress_into", "256b", DecompressInto, Text, 256),
        case("decompress_into", "1k", DecompressInto, Text, KIB),
        case("decompress_into", "4k", DecompressInto, Text, 4 * KIB),
        case("decompress_into", "16k", DecompressInto, Text, 16 * KIB),
        case("decompress_into", "64k", DecompressInto, Text, 64 * KIB),
        case("decompress_into", "1m", DecompressInto, Text, MIB),
        case("decompress_into", "64k_bin", DecompressInto, Binary, 64 * KIB),
        case("decompress_into", "64k_points", DecompressInto, Points, 64 * KIB),
        case("decompress_into", "64k_standard", DecompressStandard, Text, 64 * KIB),
        case("decompress_into", "4k_ratio", DecompressRatio, Text, 4 * KIB),
        case("decompress_into", "64k_ratio", DecompressRatio, Text, 64 * KIB),
        case("dict_decode", "64b", DecompressDict, Text, 64),
        case("dict_decode", "256b", DecompressDict, Text, 256),
        case("dict_decode", "1k", DecompressDict, Text, KIB),
        case("frame_decode", "1k", FrameDecode, Text, KIB),
        case("frame_decode", "64k", FrameDecode, Text, 64 * KIB),
        case("frame_decode", "4m", FrameDecode, Text, 4 * MIB),
        case("frame_decode", "4m_linked", FrameDecodeLinked, Text, 4 * MIB),
        case("columnar_decode", "i64_64k", DecompressInto, Int64, 64 * KIB),
        case("columnar_decode", "f64_64k", DecompressInto, Float64, 64 * KIB),
        case("silesia", "compress_1k", Compress, Silesia, KIB),
        case("silesia", "compress_64k", Compress, Silesia, 64 * KIB),
        case("silesia", "compressor_4k", Compressor, Silesia, 4 * KIB),
        case("silesia", "compressor_16k", Compressor, Silesia, 16 * KIB),
        case("silesia", "compressor_256k", Compressor, Silesia, 256 * KIB),
        case("silesia", "ratio_compressor_64k", RatioCompressor, Silesia, 64 * KIB),
        case("silesia", "frame_1m", Frame, Silesia, MIB),
        case("silesia", "decompress_into_4k", DecompressInto, Silesia, 4 * KIB),
        case("silesia", "decompress_into_64k", DecompressInto, Silesia, 64 * KIB),
        case("silesia", "decompress_into_1m", DecompressInto, Silesia, MIB),
        case("silesia", "frame_decode_1m", FrameDecode, Silesia, MIB),
    ]
}

/// Loose floors for machines without `.perf_hw`. They catch collapses,
/// such as tables cleared per call, not percent-level regressions.
const SMOKE: &[(&str, f64)] = &[
    ("compress.16k_mb_s", 50.0),
    ("compressor.1k_mb_s", 40.0),
    ("ratio_compressor.4k_mb_s", 20.0),
    ("dict.256b_mb_s", 20.0),
    ("frame.4m_mb_s", 50.0),
    ("decompress_into.16k_mb_s", 200.0),
    ("dict_decode.256b_mb_s", 100.0),
    ("frame_decode.4m_mb_s", 200.0),
];

/// SplitMix64: small, seeded, and the same on every machine.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn text(len: usize, seed: u64) -> Vec<u8> {
    const LEVELS: &[&str] = &["info", "info", "info", "debug", "warn", "error"];
    const PATHS: &[&str] = &["items", "users", "orders", "sessions", "metrics"];
    const WORDS: &[&str] = &[
        "request", "served", "from", "cache", "miss", "hit", "user", "session", "timeout", "retry",
        "upstream", "payload", "accepted", "rejected", "queue", "flush", "commit", "batch", "of",
        "records", "after", "the", "slow", "path",
    ];
    let mut rng = Rng(seed);
    let mut ts = 1_731_900_000_000 + seed * 7_919;
    let mut out = String::with_capacity(len + 256);
    while out.len() < len {
        ts += rng.below(40);
        let level = LEVELS[rng.below(LEVELS.len() as u64) as usize];
        let path = PATHS[rng.below(PATHS.len() as u64) as usize];
        let status = [200, 200, 200, 201, 204, 304, 404, 500][rng.below(8) as usize];
        let _ = write!(
            out,
            "{{\"ts\":{ts},\"host\":\"node-{}\",\"level\":\"{level}\",\"path\":\"/api/v1/{path}/{}\",\"status\":{status},\"bytes\":{},\"ms\":{}.{},\"msg\":\"",
            rng.below(24),
            rng.below(100_000),
            rng.below(65_536),
            rng.below(300),
            rng.below(10),
        );
        for i in 0..2 + rng.below(7) {
            if i > 0 {
                out.push(' ');
            }
            out.push_str(WORDS[rng.below(WORDS.len() as u64) as usize]);
        }
        out.push_str("\"}\n");
    }
    let mut out = out.into_bytes();
    out.truncate(len);
    out
}

fn binary(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed);
    let mut ts = 1_731_900_000_000u64 + seed * 7_919;
    let mut value = 20.0f32;
    let mut out = Vec::with_capacity(len + 32);
    while out.len() < len {
        ts += 1_000 + rng.below(16);
        value += (rng.below(201) as f32 - 100.0) / 400.0;
        out.extend_from_slice(&ts.to_le_bytes());
        out.extend_from_slice(&(rng.below(64) as u32).to_le_bytes());
        out.extend_from_slice(&value.to_le_bytes());
        out.extend_from_slice(&(rng.below(4) as u16).to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Six metrics per training step: a decaying loss, rising accuracy, a
/// learning rate, a gradient norm, throughput and a memory gauge, each with
/// noise in its low bits, as a metrics client batches them.
fn points(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed ^ 0x7068_6f74_6f6e);
    let mut step = 12_000 + seed * 1_000;
    let mut ts = 1_731_000_000_000u64 + seed * 7_919;
    let mut out = Vec::with_capacity(len + 32);
    let noise = |rng: &mut Rng| rng.unit() + rng.unit() + rng.unit() - 1.5;
    while out.len() < len {
        let s = step as f64;
        let loss = 0.35 + 2.5 / (1.0 + s / 2_000.0);
        let values = [
            loss + 0.04 * noise(&mut rng),
            0.95 - 0.6 / (1.0 + s / 1_500.0) + 0.01 * noise(&mut rng),
            3e-4 * (s / 2_000.0).min(1.0),
            0.8 + 0.25 * noise(&mut rng),
            (48_000.0 + 900.0 * noise(&mut rng)).round(),
            37.25,
        ];
        for (key, value) in values.into_iter().enumerate() {
            out.extend_from_slice(&(key as u32).to_le_bytes());
            out.extend_from_slice(&value.to_le_bytes());
            out.extend_from_slice(&step.to_le_bytes());
            out.extend_from_slice(&(ts + key as u64 / 3).to_le_bytes());
        }
        step += 1;
        ts += 330 + rng.below(40);
    }
    out.truncate(len);
    out
}

fn random(len: usize, seed: u64) -> Vec<u8> {
    let mut rng = Rng(seed ^ 0x7261_6e64);
    let mut out = Vec::with_capacity(len + 8);
    while out.len() < len {
        out.extend_from_slice(&rng.next().to_le_bytes());
    }
    out.truncate(len);
    out
}

/// Input `seed` of a column holds the values after input `seed - 1`'s.
fn column(len: usize, seed: u64, value: impl Fn(u64) -> [u8; 8]) -> Vec<u8> {
    let first = seed * (len / 8) as u64;
    let mut out: Vec<u8> = (first..).take(len.div_ceil(8)).flat_map(value).collect();
    out.truncate(len);
    out
}

fn inputs(case: &Case) -> Vec<Vec<u8>> {
    if let Data::Silesia = case.data {
        return silesia(case.len);
    }
    let count = (CASE_BYTES / case.len).clamp(1, MAX_INPUTS);
    (0..count as u64)
        .map(|seed| match case.data {
            Data::Text => text(case.len, seed),
            Data::Binary => binary(case.len, seed),
            Data::Points => points(case.len, seed),
            Data::Random => random(case.len, seed),
            Data::Int64 => column(case.len, seed, |n| (n as i64).to_le_bytes()),
            Data::Float64 => column(case.len, seed, |n| (n as f64 * 1.5).to_le_bytes()),
            Data::Silesia => unreachable!(),
        })
        .collect()
}

/// `LZ4RIP_PERF_CORPUS`, or `corpus/silesia` in the repository root, where
/// `lz4rip_bench` downloads it.
fn corpus_dir() -> PathBuf {
    let mut dir = PathBuf::with_capacity(PATH_CAPACITY);
    match std::env::var_os("LZ4RIP_PERF_CORPUS") {
        Some(path) => dir.push(path),
        None => dir.push(concat!(env!("CARGO_MANIFEST_DIR"), "/../corpus/silesia")),
    }
    dir
}

/// The Silesia files missing from the corpus directory.
fn corpus_missing() -> Vec<&'static str> {
    let dir = corpus_dir();
    SILESIA
        .iter()
        .copied()
        .filter(|name| !dir.join(name).is_file())
        .collect()
}

/// The same share of every Silesia file, as `len`-byte slices centered in
/// evenly spaced parts of it. Reads only the slices.
fn silesia(len: usize) -> Vec<Vec<u8>> {
    let dir = corpus_dir();
    let per_file = (CASE_BYTES / SILESIA.len() / len).max(1);
    let read = |path: &Path, inputs: &mut Vec<Vec<u8>>| -> std::io::Result<()> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len() as usize;
        assert!(size >= len, "{} is under {len} bytes", path.display());
        let room = size - len;
        for j in 0..per_file {
            let offset = room * (2 * j + 1) / (2 * per_file);
            let mut slice = vec![0; len];
            file.seek(SeekFrom::Start(offset as u64))?;
            file.read_exact(&mut slice)?;
            inputs.push(slice);
        }
        Ok(())
    };
    let mut inputs = Vec::new();
    for name in SILESIA {
        let mut path = PathBuf::with_capacity(PATH_CAPACITY);
        path.push(&dir);
        path.push(name);
        read(&path, &mut inputs).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    }
    inputs
}

/// A dictionary trained on log lines like the inputs, but none of them.
fn dictionary() -> Vec<u8> {
    let mut trainer = DictTrainer::new(DICT_SIZE);
    for seed in 10_000..10_032 {
        trainer.add_sample(&text(512, seed));
    }
    let dict = trainer.train();
    assert!(!dict.is_empty(), "the trainer made no dictionary");
    dict
}

fn cpu_nanos() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid, writable timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

struct Settings {
    rounds: usize,
    round_ns: u64,
    repeat: usize,
}

/// The fastest of `rounds` rounds, in nanoseconds per call of `f`. Process
/// CPU time leaves out time the VM spent elsewhere.
fn time<F: FnMut()>(settings: &Settings, mut f: F) -> f64 {
    for _ in 0..2 {
        f();
    }
    let mut batch = 1u64;
    loop {
        let start = cpu_nanos();
        for _ in 0..batch {
            f();
        }
        if cpu_nanos() - start >= MIN_BATCH_NS || batch >= 1 << 20 {
            break;
        }
        batch *= 2;
    }
    let mut best = f64::MAX;
    for _ in 0..settings.rounds {
        let mut calls = 0u64;
        let start = cpu_nanos();
        while cpu_nanos() - start < settings.round_ns {
            for _ in 0..batch {
                f();
            }
            calls += batch;
        }
        best = best.min((cpu_nanos() - start) as f64 / calls as f64);
    }
    best
}

struct Measured {
    mb_s: f64,
    /// Input over output bytes, for encode cases.
    ratio: Option<f64>,
}

fn max_len(inputs: &[Vec<u8>]) -> usize {
    inputs.iter().map(Vec::len).max().unwrap_or(0)
}

/// Times `enc` into a reused buffer over all inputs. Returns nanoseconds
/// per pass and the output bytes of one pass.
fn encode_into(
    settings: &Settings,
    inputs: &[Vec<u8>],
    mut enc: impl FnMut(&[u8], &mut [u8]) -> usize,
) -> (f64, usize) {
    use std::hint::black_box;
    let mut buf = vec![0u8; app::get_maximum_output_size(max_len(inputs))];
    let out_bytes = inputs.iter().map(|i| enc(i, &mut buf)).sum();
    let ns = time(settings, || {
        for i in inputs {
            black_box(enc(black_box(i), &mut buf));
        }
    });
    (ns, out_bytes)
}

/// Times `enc`, which returns a new `Vec` per input.
fn encode_vec(
    settings: &Settings,
    inputs: &[Vec<u8>],
    mut enc: impl FnMut(&[u8]) -> Vec<u8>,
) -> (f64, usize) {
    use std::hint::black_box;
    let out_bytes = inputs.iter().map(|i| enc(i).len()).sum();
    let ns = time(settings, || {
        for i in inputs {
            black_box(enc(black_box(i)));
        }
    });
    (ns, out_bytes)
}

/// One frame per input from a new `FrameEncoder` set up as `kind`.
fn frame_with(kind: Frame) -> impl Fn(&[u8]) -> Vec<u8> {
    move |i| app::frame_compress(i, FRAME_CHUNK, kind).unwrap()
}

/// Checks that `dec` restores every input from its block, then times it
/// into a reused buffer of the largest input's size.
fn decode_into(
    case: &Case,
    settings: &Settings,
    inputs: &[Vec<u8>],
    blocks: &[Vec<u8>],
    mut dec: impl FnMut(&[u8], &mut [u8]) -> usize,
) -> f64 {
    use std::hint::black_box;
    let mut out = vec![0u8; max_len(inputs)];
    for (b, i) in blocks.iter().zip(inputs) {
        let n = dec(b, &mut out);
        assert_eq!(&out[..n], i.as_slice(), "{}.{}", case.section, case.key);
    }
    time(settings, || {
        for b in blocks {
            black_box(dec(black_box(b), &mut out));
        }
    })
}

/// Times one pass over all inputs and returns throughput in MB/s of
/// uncompressed bytes.
fn measure(case: &Case, inputs: &[Vec<u8>], dict: &[u8], settings: &Settings) -> Measured {
    use std::hint::black_box;
    let bytes: usize = inputs.iter().map(Vec::len).sum();
    let (ns, out_bytes) = match case.op {
        Op::Compress => encode_vec(settings, inputs, app::compress),
        Op::Standard => encode_vec(settings, inputs, |i| {
            app::compress_profile(i, lz4rip::block::Profile::Standard)
        }),
        Op::Ratio => encode_vec(settings, inputs, app::compress_ratio),
        Op::Frame => encode_vec(settings, inputs, frame_with(Frame::Independent)),
        Op::FrameLinked => encode_vec(settings, inputs, frame_with(Frame::Linked)),
        Op::FrameStandard => encode_vec(settings, inputs, frame_with(Frame::Standard)),
        Op::FrameRatio => encode_vec(settings, inputs, frame_with(Frame::Ratio)),
        Op::CompressInto => encode_into(settings, inputs, |i, o| app::compress_into(i, o).unwrap()),
        Op::Compressor => {
            let mut enc = app::Compressor::new();
            encode_into(settings, inputs, |i, o| enc.compress_into(i, o).unwrap())
        }
        Op::StandardCompressor => {
            let mut enc = app::Compressor::with_profile(lz4rip::block::Profile::Standard);
            encode_into(settings, inputs, |i, o| enc.compress_into(i, o).unwrap())
        }
        Op::RatioCompressor => {
            let mut enc = app::RatioCompressor::new();
            encode_into(settings, inputs, |i, o| enc.compress_into(i, o).unwrap())
        }
        Op::Dict => {
            let mut enc = app::DictCompressor::new(dict);
            encode_into(settings, inputs, |i, o| enc.compress_into(i, o).unwrap())
        }
        Op::StandardDict => {
            let mut enc = app::DictCompressor::with_profile(dict, lz4rip::block::Profile::Standard);
            encode_into(settings, inputs, |i, o| enc.compress_into(i, o).unwrap())
        }
        Op::RatioDict => {
            let mut enc = app::RatioDictCompressor::new(dict);
            encode_into(settings, inputs, |i, o| enc.compress_into(i, o).unwrap())
        }
        Op::Decompress => {
            let blocks: Vec<Vec<u8>> = inputs.iter().map(|i| app::compress(i)).collect();
            for (b, i) in blocks.iter().zip(inputs) {
                let out = app::decompress(b, i.len()).unwrap();
                assert_eq!(&out, i, "{}.{}", case.section, case.key);
            }
            let ns = time(settings, || {
                for (b, i) in blocks.iter().zip(inputs) {
                    black_box(app::decompress(black_box(b), i.len()).unwrap());
                }
            });
            (ns, 0)
        }
        Op::DecompressInto | Op::DecompressStandard | Op::DecompressRatio => {
            let blocks: Vec<Vec<u8>> = match case.op {
                Op::DecompressInto => inputs.iter().map(|i| app::compress(i)).collect(),
                Op::DecompressStandard => inputs
                    .iter()
                    .map(|i| app::compress_profile(i, lz4rip::block::Profile::Standard))
                    .collect(),
                _ => inputs.iter().map(|i| app::compress_ratio(i)).collect(),
            };
            let ns = decode_into(case, settings, inputs, &blocks, |b, o| {
                app::decompress_into(b, o).unwrap()
            });
            (ns, 0)
        }
        Op::DecompressDict => {
            let mut enc = app::DictCompressor::new(dict);
            let blocks: Vec<Vec<u8>> = inputs
                .iter()
                .map(|i| {
                    let mut out = vec![0; app::get_maximum_output_size(i.len())];
                    let n = enc.compress_into(i, &mut out).unwrap();
                    out.truncate(n);
                    out
                })
                .collect();
            let dec = app::Decompressor::with_dict(dict);
            let ns = decode_into(case, settings, inputs, &blocks, |b, o| {
                dec.decompress_into(b, o).unwrap()
            });
            (ns, 0)
        }
        Op::FrameDecode | Op::FrameDecodeLinked => {
            let kind = match case.op {
                Op::FrameDecode => Frame::Independent,
                _ => Frame::Linked,
            };
            let encode = frame_with(kind);
            let frames: Vec<Vec<u8>> = inputs.iter().map(|i| encode(i)).collect();
            let mut out = Vec::new();
            for (f, i) in frames.iter().zip(inputs) {
                out.clear();
                app::frame_decompress(f, &mut out).unwrap();
                assert_eq!(&out, i, "{}.{}", case.section, case.key);
            }
            let ns = time(settings, || {
                for f in &frames {
                    out.clear();
                    black_box(app::frame_decompress(black_box(f), &mut out).unwrap());
                }
            });
            (ns, 0)
        }
    };
    Measured {
        mb_s: bytes as f64 / ns * 1e3,
        ratio: case.op.encodes().then(|| bytes as f64 / out_bytes as f64),
    }
}

/// `.perf_hw`: `[build.section]` headers and `key=value` lines, `#`
/// comments. Keys come back as `build.section.key`.
fn parse_floors(contents: &str) -> BTreeMap<String, f64> {
    let mut section = String::new();
    let mut floors = BTreeMap::new();
    for line in contents.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = name.trim().to_string();
        } else if let Some((key, value)) = line.split_once('=') {
            let value = value
                .trim()
                .parse()
                .unwrap_or_else(|_| panic!("bad value in .perf_hw: {line}"));
            floors.insert(format!("{section}.{}", key.trim()), value);
        }
    }
    floors
}

fn hw_path() -> PathBuf {
    std::env::var_os("LZ4RIP_PERF_HW").map_or_else(
        || PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.perf_hw")),
        PathBuf::from,
    )
}

/// Pins the process to `LZ4RIP_PERF_CPU`, by default the last CPU it may
/// run on. `LZ4RIP_PERF_CPU=none` leaves it unpinned.
fn pin() -> String {
    let wanted = std::env::var("LZ4RIP_PERF_CPU").ok();
    if wanted.as_deref() == Some("none") {
        return "unpinned".into();
    }
    // SAFETY: `set` is a plain bitmask that the calls below only read and
    // write within its size.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        let size = std::mem::size_of::<libc::cpu_set_t>();
        if libc::sched_getaffinity(0, size, &mut set) != 0 {
            return "unpinned (sched_getaffinity failed)".into();
        }
        let cpu = match wanted {
            Some(cpu) => cpu
                .parse()
                .expect("LZ4RIP_PERF_CPU must be a CPU number or none"),
            None => match (0..libc::CPU_SETSIZE as usize)
                .rev()
                .find(|&c| libc::CPU_ISSET(c, &set))
            {
                Some(cpu) => cpu,
                None => return "unpinned".into(),
            },
        };
        libc::CPU_ZERO(&mut set);
        libc::CPU_SET(cpu, &mut set);
        assert_eq!(
            libc::sched_setaffinity(0, size, &set),
            0,
            "cannot pin to CPU {cpu}"
        );
        format!("cpu {cpu}")
    }
}

fn env_number(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |v| {
        v.parse()
            .unwrap_or_else(|_| panic!("{name} must be a number"))
    })
}

struct Options {
    cases: Vec<String>,
    builds: Vec<&'static Build>,
    measure_only: bool,
    list: bool,
    /// Measure one case and print the result for the parent.
    worker: Option<String>,
    suggest: Option<f64>,
    repeat: usize,
    /// The arguments to hand each build's gate.
    passthrough: Vec<String>,
}

fn parse_args() -> Options {
    let mut options = Options {
        cases: Vec::new(),
        builds: Vec::new(),
        measure_only: false,
        list: false,
        worker: None,
        suggest: None,
        repeat: 1,
        passthrough: Vec::new(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |what: &str| args.next().unwrap_or_else(|| panic!("{arg} needs {what}"));
        match arg.as_str() {
            "--builds" => {
                let names = value("build names, such as repo,portable");
                for name in names.split(',') {
                    if name == "all" {
                        options.builds.extend(BUILDS.iter());
                        continue;
                    }
                    let build = BUILDS.iter().find(|b| b.name == name).unwrap_or_else(|| {
                        panic!(
                            "unknown build {name}; builds: all, {}",
                            BUILDS.iter().map(|b| b.name).collect::<Vec<_>>().join(", ")
                        )
                    });
                    options.builds.push(build);
                }
                continue;
            }
            "--case" => {
                let name = value("a name");
                options.passthrough.extend([arg.clone(), name.clone()]);
                options.cases.push(name);
                continue;
            }
            "--repeat" => {
                let n = value("a count");
                options.repeat = n.parse().expect("--repeat needs a count");
                assert!(options.repeat > 0, "--repeat must be positive");
                options.passthrough.extend([arg.clone(), n]);
                continue;
            }
            "--suggest" => {
                let f = value("a fraction, such as 0.95");
                let fraction: f64 = f.parse().expect("--suggest needs a fraction");
                assert!(
                    fraction > 0.0 && fraction <= 1.0,
                    "--suggest takes a fraction in (0, 1]"
                );
                options.suggest = Some(fraction);
                options.passthrough.extend([arg.clone(), f]);
                continue;
            }
            "--worker" => {
                options.worker = Some(value("a case name"));
                continue;
            }
            "--measure-only" => options.measure_only = true,
            "--list" => options.list = true,
            _ => panic!("unknown option: {arg} (see DEVELOPMENT.md, \"Performance gate\")"),
        }
        options.passthrough.push(arg);
    }
    options
}

/// Builds the gate as `build` next to this binary's target directory and
/// returns the binary.
fn build_gate(build: &Build) -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    // `<target>/release/lz4rip_perf_verify`
    let target = exe
        .parent()
        .and_then(Path::parent)
        .expect("binary under <target>/release");
    let dir = target.join(format!("perf-{}", build.name));
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut cmd = Command::new(cargo);
    // From the repository root, so its `.cargo/config.toml` applies.
    cmd.current_dir(&root)
        .args([
            "build",
            "--release",
            "--quiet",
            "--bin",
            "lz4rip_perf_verify",
        ])
        .arg("--manifest-path")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .env("CARGO_TARGET_DIR", &dir)
        .env("LZ4RIP_PERF_BUILD", build.name)
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    if let Some(flags) = build.rustflags {
        cmd.env("CARGO_ENCODED_RUSTFLAGS", flags);
    }
    if build.lto {
        cmd.env("CARGO_PROFILE_RELEASE_LTO", "fat")
            .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1");
    }
    eprintln!("building {}: {}", build.name, build.about);
    let status = cmd.status().expect("cannot run cargo");
    assert!(status.success(), "building {} failed", build.name);
    dir.join("release").join("lz4rip_perf_verify")
}

/// Builds and runs the gate once per build, serially. Returns whether every
/// build passed.
fn run_builds(options: &Options) -> bool {
    let bins: Vec<(&Build, PathBuf)> = options.builds.iter().map(|&b| (b, build_gate(b))).collect();
    let mut floors = String::new();
    let mut failed = Vec::new();
    for (build, bin) in bins {
        eprintln!("\n== {}", build.name);
        let mut cmd = Command::new(&bin);
        cmd.args(&options.passthrough)
            .env("LZ4RIP_PERF_CHILD", "1")
            .stderr(Stdio::inherit())
            .stdout(if options.suggest.is_some() {
                Stdio::piped()
            } else {
                Stdio::inherit()
            });
        let output = cmd.output().expect("cannot run the gate");
        floors.push_str(&String::from_utf8(output.stdout).unwrap());
        if !output.status.success() {
            failed.push(build.name);
        }
    }
    if let Some(fraction) = options.suggest {
        print!("{}{floors}", floors_header(fraction));
    }
    if !failed.is_empty() {
        eprintln!("\nFAIL in builds: {}", failed.join(", "));
    }
    failed.is_empty()
}

fn floors_header(fraction: f64) -> String {
    format!(
        "# lz4rip perf gate floors for this machine. This file is ignored.\n\
         # {:.0}% of the median throughput, less where runs spread more\n\
         # (down to {:.0}%); ratios as measured.\n",
        fraction * 100.0,
        MIN_KEEP * 100.0
    )
}

/// Worker mode: measures one case once and prints `mb_s ratio` (`-` for
/// decode cases) on stdout.
fn worker(name: &str, settings: &Settings) {
    let all = cases();
    let case = all
        .iter()
        .find(|c| format!("{}.{}", c.section, c.key) == name)
        .unwrap_or_else(|| panic!("no case {name}"));
    pin();
    let dict = if case.op.uses_dict() {
        dictionary()
    } else {
        Vec::new()
    };
    let inputs = inputs(case);
    let m = measure(case, &inputs, &dict, settings);
    match m.ratio {
        Some(r) => println!("{} {r}", m.mb_s),
        None => println!("{} -", m.mb_s),
    }
}

/// Measures `case` in `--repeat` fresh worker processes and returns the
/// median and the spread of their throughputs, `(max - min) / median`.
/// A new process per run leaves no heap from earlier cases and puts the
/// spread across processes, as the checks see it.
fn run_case(case: &Case, settings: &Settings) -> (Measured, f64) {
    let exe = std::env::current_exe().expect("current_exe");
    let name = format!("{}.{}", case.section, case.key);
    let mut runs: Vec<Measured> = (0..settings.repeat)
        .map(|_| {
            let output = Command::new(&exe)
                .arg0(WORKER_ARG0)
                .args(["--worker", &name])
                .stderr(Stdio::inherit())
                .output()
                .expect("cannot run a worker");
            assert!(output.status.success(), "worker failed: {name}");
            let text = String::from_utf8(output.stdout).unwrap();
            let mut fields = text.split_whitespace();
            let mut next = || fields.next().expect("worker output");
            let mb_s = next().parse().unwrap();
            let ratio = match next() {
                "-" => None,
                r => Some(r.parse().unwrap()),
            };
            Measured { mb_s, ratio }
        })
        .collect();
    runs.sort_by(|a, b| a.mb_s.total_cmp(&b.mb_s));
    let spread = (runs[runs.len() - 1].mb_s - runs[0].mb_s) / runs[runs.len() / 2].mb_s;
    (runs.swap_remove(runs.len() / 2), spread)
}

fn main() {
    let options = parse_args();
    let settings = Settings {
        rounds: env_number("LZ4RIP_PERF_ROUNDS", 7) as usize,
        round_ns: env_number("LZ4RIP_PERF_ROUND_MS", 50) * 1_000_000,
        repeat: options.repeat,
    };
    if let Some(name) = &options.worker {
        worker(name, &settings);
        return;
    }
    if !options.builds.is_empty() && !options.list {
        let passed = run_builds(&options);
        std::process::exit(i32::from(!passed));
    }
    let all = cases();
    if options.list {
        for case in &all {
            println!("{}.{}", case.section, case.key);
        }
        return;
    }
    // `--case` takes a section (`compressor`) or one case (`compressor.1k`).
    let missing = corpus_missing();
    let have_corpus = missing.is_empty();
    let selected: Vec<&Case> = all
        .iter()
        .filter(|c| !matches!(c.data, Data::Silesia) || have_corpus)
        .filter(|c| {
            options.cases.is_empty()
                || options
                    .cases
                    .iter()
                    .any(|n| *n == c.section || *n == format!("{}.{}", c.section, c.key))
        })
        .collect();
    assert!(!selected.is_empty(), "no case matches {:?}", options.cases);

    let build = build_name();
    let path = hw_path();
    let (floors, source) = match std::fs::read_to_string(&path) {
        Ok(contents) => (parse_floors(&contents), path.display().to_string()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            SMOKE
                .iter()
                .map(|&(k, v)| (format!("{build}.{k}"), v))
                .collect(),
            "smoke floors (no .perf_hw)".to_string(),
        ),
        Err(e) => panic!("cannot read {}: {e}", path.display()),
    };
    let check = !options.measure_only && options.suggest.is_none();
    let placement = pin();
    eprintln!(
        "build {build}; {placement}; {} rounds of {} ms, best of each, median of {} processes; floors: {}",
        settings.rounds,
        settings.round_ns / 1_000_000,
        settings.repeat,
        if check {
            source.as_str()
        } else {
            "not checked"
        },
    );
    if !have_corpus {
        eprintln!(
            "Silesia corpus incomplete in {} (missing {}): skipping silesia cases",
            corpus_dir().display(),
            missing.join(", ")
        );
    }
    if check {
        let unknown: Vec<&String> = floors
            .keys()
            .filter(|k| {
                let known_build = BUILDS
                    .iter()
                    .any(|b| k.starts_with(&format!("{}.", b.name)));
                let known_case = all.iter().any(|c| {
                    BUILDS
                        .iter()
                        .any(|b| k.starts_with(&format!("{}.{}.{}_", b.name, c.section, c.key)))
                });
                !known_build || !known_case
            })
            .collect();
        assert!(unknown.is_empty(), "unknown keys in floors: {unknown:?}");
        if !floors.keys().any(|k| k.starts_with(&format!("{build}."))) {
            eprintln!("no floors for build {build} in {source}");
        }
    }

    let mut failed = Vec::new();
    let mut suggested: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for case in selected {
        let name = format!("{}.{}", case.section, case.key);
        let speed_key = format!("{build}.{name}_mb_s");
        let ratio_key = format!("{build}.{name}_ratio");
        let (mut m, spread) = run_case(case, &settings);
        let below = |m: &Measured| {
            check
                && (floors.get(&speed_key).is_some_and(|&f| m.mb_s < f)
                    || floors
                        .get(&ratio_key)
                        .is_some_and(|&f| m.ratio.is_some_and(|r| r < f)))
        };
        // A miss is measured once more in a new process, keeping the faster
        // run, so one disturbed run does not fail the gate.
        if below(&m) {
            let (again, _) = run_case(case, &settings);
            if again.mb_s > m.mb_s {
                m = again;
            }
        }
        let mut line = format!("{name:<36} {:>10.1} MB/s", m.mb_s);
        if let Some(floor) = floors.get(&speed_key).filter(|_| check) {
            let _ = write!(
                line,
                " (floor {floor:.1}, {:+.1}%)",
                (m.mb_s / floor - 1.0) * 100.0
            );
        }
        if settings.repeat > 1 {
            let _ = write!(line, " spread {:.1}%", spread * 100.0);
        }
        if let Some(ratio) = m.ratio {
            let _ = write!(line, "  ratio {ratio:.3}");
            if let Some(floor) = floors.get(&ratio_key).filter(|_| check) {
                let _ = write!(line, " (floor {floor:.3})");
            }
        }
        if below(&m) {
            line.push_str("  FAIL");
            failed.push(name.clone());
        }
        // With `--suggest`, stdout carries only the floors file.
        if options.suggest.is_some() {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
        if let Some(fraction) = options.suggest {
            // A case whose runs spread widely gets three spreads of room,
            // but keeps at least `MIN_KEEP`.
            let keep = fraction.min(1.0 - 3.0 * spread).max(MIN_KEEP);
            let keys = suggested.entry(case.section).or_default();
            keys.push(format!("{}_mb_s={:.1}", case.key, m.mb_s * keep));
            if let Some(ratio) = m.ratio {
                // Output sizes are deterministic, so ratios need no margin.
                keys.push(format!(
                    "{}_ratio={:.3}",
                    case.key,
                    (ratio * 1000.0).floor() / 1000.0
                ));
            }
        }
    }

    if let Some(fraction) = options.suggest {
        if std::env::var_os("LZ4RIP_PERF_CHILD").is_none() {
            print!("{}", floors_header(fraction));
        }
        for (section, keys) in suggested {
            println!("\n[{build}.{section}]");
            for key in keys {
                println!("{key}");
            }
        }
    }
    if !failed.is_empty() {
        eprintln!("FAIL: {} below floor: {}", failed.len(), failed.join(", "));
        std::process::exit(1);
    }
}
