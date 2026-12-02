extern crate libc;
extern crate lz4_flex_unsafe;
extern crate lz4_flex_upstream;

// Codecs are called through a library crate, as in applications. See
// `crates/bench-app`.
use lz4rip_bench_app as app;
use std::io::Write;
use std::os::raw::{c_int, c_void};
use std::path::PathBuf;
use std::process::Command;

#[repr(C)]
struct LZ4Stream {
    _opaque: [u8; 0],
}

#[repr(C)]
struct LZ4StreamHC {
    _opaque: [u8; 0],
}

unsafe extern "C" {
    fn LZ4_createStream() -> *mut LZ4Stream;
    fn LZ4_freeStream(stream: *mut LZ4Stream) -> c_int;
    fn LZ4_resetStream_fast(stream: *mut LZ4Stream);
    fn LZ4_loadDictSlow(stream: *mut LZ4Stream, dict: *const u8, dict_size: c_int) -> c_int;
    fn LZ4_attach_dictionary(working: *mut LZ4Stream, dict_stream: *const LZ4Stream);
    fn LZ4_compress_fast_continue(
        stream: *mut LZ4Stream,
        src: *const u8,
        dst: *mut u8,
        src_size: c_int,
        dst_capacity: c_int,
        acceleration: c_int,
    ) -> c_int;
    fn LZ4_createStreamHC() -> *mut LZ4StreamHC;
    fn LZ4_freeStreamHC(stream: *mut LZ4StreamHC) -> c_int;
    fn LZ4_compress_HC_extStateHC_fastReset(
        state: *mut c_void,
        src: *const u8,
        dst: *mut u8,
        src_size: c_int,
        dst_capacity: c_int,
        level: c_int,
    ) -> c_int;
    fn LZ4_decompress_safe_usingDict(
        src: *const u8,
        dst: *mut u8,
        compressed_size: c_int,
        dst_capacity: c_int,
        dict: *const u8,
        dict_size: c_int,
    ) -> c_int;
}

/// C lz4 with a dictionary. Compression works as `lz4frame`'s `LZ4F_CDict`
/// does: the dictionary is indexed once into its own stream, and each call
/// attaches it to a reset working stream instead of indexing it again.
struct CDict<'a> {
    work: *mut LZ4Stream,
    // Points into `dict`.
    dict_stream: *mut LZ4Stream,
    dict: &'a [u8],
}

impl<'a> CDict<'a> {
    fn new(dict: &'a [u8]) -> Self {
        let work = unsafe { LZ4_createStream() };
        let dict_stream = unsafe { LZ4_createStream() };
        assert!(!work.is_null() && !dict_stream.is_null());
        unsafe { LZ4_loadDictSlow(dict_stream, dict.as_ptr(), dict.len() as c_int) };
        Self {
            work,
            dict_stream,
            dict,
        }
    }

    fn compress(&mut self, src: &[u8], dst: &mut [u8]) -> usize {
        let n = unsafe {
            LZ4_resetStream_fast(self.work);
            LZ4_attach_dictionary(self.work, self.dict_stream);
            LZ4_compress_fast_continue(
                self.work,
                src.as_ptr(),
                dst.as_mut_ptr(),
                src.len() as c_int,
                dst.len() as c_int,
                1,
            )
        };
        assert!(n > 0, "C lz4 dict compress failed");
        n as usize
    }

    fn decompress(&self, src: &[u8], dst: &mut [u8]) -> c_int {
        unsafe {
            LZ4_decompress_safe_usingDict(
                src.as_ptr(),
                dst.as_mut_ptr(),
                src.len() as c_int,
                dst.len() as c_int,
                self.dict.as_ptr(),
                self.dict.len() as c_int,
            )
        }
    }

    /// Compresses `data` and checks that it decodes back.
    fn roundtrip(&mut self, data: &[u8], comp_buf: &mut [u8], decomp_buf: &mut [u8]) -> Vec<u8> {
        let n = self.compress(data, comp_buf);
        let compressed = comp_buf[..n].to_vec();
        assert_eq!(
            self.decompress(&compressed, decomp_buf),
            data.len() as c_int
        );
        assert_eq!(
            &decomp_buf[..data.len()],
            data,
            "C lz4 dict roundtrip failed"
        );
        compressed
    }
}

impl Drop for CDict<'_> {
    fn drop(&mut self) {
        unsafe {
            LZ4_freeStream(self.work);
            LZ4_freeStream(self.dict_stream);
        }
    }
}

fn cpu_nanos() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

#[derive(Clone)]
struct BenchResult {
    codec: String,
    input_name: String,
    input_size: usize,
    compressed_size: usize,
    compress_ns: f64,
    decompress_ns: f64,
    /// Version of the codec measured (`X.Y.Z`), none for lz4rip.
    version: Option<String>,
}

impl BenchResult {
    fn to_json(&self) -> String {
        let version = self
            .version
            .as_ref()
            .map(|v| format!(r#", "version": "{v}""#))
            .unwrap_or_default();
        format!(
            r#"{{"codec": "{}", "input": "{}", "input_size": {}, "compressed_size": {}, "compress_ns": {:.1}, "decompress_ns": {:.1}{version}}}"#,
            self.codec,
            self.input_name,
            self.input_size,
            self.compressed_size,
            self.compress_ns,
            self.decompress_ns
        )
    }

    fn from_json(line: &str) -> Option<Self> {
        let line = line.trim().trim_matches(',');
        if line == "[" || line == "]" || line.is_empty() {
            return None;
        }
        let get = |key: &str| -> Option<String> {
            let prefix = format!("\"{key}\": ");
            let start = line.find(&prefix)? + prefix.len();
            let rest = &line[start..];
            if let Some(stripped) = rest.strip_prefix('"') {
                let end = stripped.find('"')?;
                Some(stripped[..end].to_string())
            } else {
                let end = rest.find([',', '}']).unwrap_or(rest.len());
                Some(rest[..end].to_string())
            }
        };
        Some(BenchResult {
            codec: get("codec")?,
            input_name: get("input")?,
            input_size: get("input_size")?.parse().ok()?,
            compressed_size: get("compressed_size")?.parse().ok()?,
            compress_ns: get("compress_ns")?.parse().ok()?,
            decompress_ns: get("decompress_ns")?.parse().ok()?,
            version: get("version"),
        })
    }
}

/// Version of the codec behind a result name. lz4rip has none: its results
/// always measure the working tree.
fn codec_version(codec: &str) -> Option<String> {
    if codec.starts_with("C lz4") {
        Some(lzzzz::version_string().to_string())
    } else if codec.starts_with("lz4_flex unsafe") {
        locked_version("lz4_flex", "registry+")
    } else if codec.starts_with("lz4_flex") {
        locked_version("lz4_flex", "git+")
    } else {
        None
    }
}

/// Version of package `name` from a `source` starting with `source_prefix`
/// in the workspace lockfile. The two lz4_flex variants differ by source.
fn locked_version(name: &str, source_prefix: &str) -> Option<String> {
    const LOCK: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.lock"));
    LOCK.split("[[package]]").find_map(|pkg| {
        let field = |key: &str| {
            pkg.lines().find_map(|l| {
                l.strip_prefix(key)?
                    .strip_prefix(" = \"")?
                    .strip_suffix('"')
            })
        };
        (field("name")? == name && field("source")?.starts_with(source_prefix))
            .then(|| field("version").map(str::to_string))
            .flatten()
    })
}

/// Minimum CPU time per timed batch. `CLOCK_PROCESS_CPUTIME_ID` is a real
/// syscall, so reading it once per call would dominate tiny inputs.
const MIN_BATCH_NS: u64 = 100_000;

fn bench_loop<F: FnMut()>(warmup: usize, target_ns: u64, rounds: usize, mut f: F) -> f64 {
    for _ in 0..warmup {
        f();
    }
    // Double the batch until one batch runs long enough that the timer read
    // costs well under 1% of it.
    let mut batch = 1u64;
    loop {
        let start = cpu_nanos();
        for _ in 0..batch {
            std::hint::black_box(&mut f)();
        }
        if cpu_nanos() - start >= MIN_BATCH_NS || batch >= 1 << 20 {
            break;
        }
        batch *= 2;
    }
    let mut best = f64::MAX;
    for _ in 0..rounds {
        let mut iters = 0u64;
        let start = cpu_nanos();
        loop {
            for _ in 0..batch {
                std::hint::black_box(&mut f)();
            }
            iters += batch;
            if cpu_nanos() - start >= target_ns {
                break;
            }
        }
        let elapsed = cpu_nanos() - start;
        let ns_per_op = elapsed as f64 / iters as f64;
        if ns_per_op < best {
            best = ns_per_op;
        }
    }
    best
}

/// One-shot compression and decompression of a whole file with `compress`
/// and `decompress`, after checking that the round trip restores `data`.
fn bench_whole(
    codec: &str,
    data: &[u8],
    name: &str,
    target_ns: u64,
    max_out: usize,
    mut compress: impl FnMut(&[u8], &mut [u8]) -> usize,
    mut decompress: impl FnMut(&[u8], &mut [u8]) -> usize,
) -> BenchResult {
    let mut comp_buf = vec![0u8; max_out];
    let comp_len = compress(data, &mut comp_buf);
    let compressed = comp_buf[..comp_len].to_vec();
    let mut decomp_buf = vec![0u8; data.len()];
    assert_eq!(
        decompress(&compressed, &mut decomp_buf),
        data.len(),
        "{codec}: wrong decoded length"
    );
    assert!(decomp_buf == data, "{codec}: wrong decoded bytes");

    let compress_ns = bench_loop(3, target_ns, 10, || {
        std::hint::black_box(compress(
            std::hint::black_box(data),
            std::hint::black_box(&mut comp_buf),
        ));
    });
    let decompress_ns = bench_loop(3, target_ns, 10, || {
        std::hint::black_box(decompress(
            std::hint::black_box(&compressed),
            std::hint::black_box(&mut decomp_buf),
        ));
    });

    BenchResult {
        codec: codec.to_string(),
        version: codec_version(codec),
        input_name: name.to_string(),
        input_size: data.len(),
        compressed_size: comp_len,
        compress_ns,
        decompress_ns,
    }
}

/// The lz4rip profile behind a codec name, with or without a dictionary
/// suffix: `lz4rip` is the fast profile.
fn lz4rip_profile(codec: &str) -> Option<app::lz4rip::Profile> {
    match codec.split(" (").next()? {
        "lz4rip" => Some(app::lz4rip::Profile::Fast),
        "lz4rip standard" => Some(app::lz4rip::Profile::Standard),
        "lz4rip ratio" => Some(app::lz4rip::Profile::Ratio),
        _ => None,
    }
}

/// Whole-file one-shot compression with an lz4rip profile. The fast profile
/// goes through `compress_into`, as most callers use it.
fn bench_lz4rip(codec: &str, data: &[u8], name: &str, target_ns: u64) -> BenchResult {
    let profile = lz4rip_profile(codec).expect("an lz4rip codec");
    let max_out = lz4rip::block::get_maximum_output_size(data.len());
    let decompress = |b: &[u8], o: &mut [u8]| app::lz4rip::decompress_into(b, o).unwrap();
    if profile == app::lz4rip::Profile::Fast {
        bench_whole(
            codec,
            data,
            name,
            target_ns,
            max_out,
            |d, o| app::lz4rip::compress_into(d, o).unwrap(),
            decompress,
        )
    } else {
        bench_whole(
            codec,
            data,
            name,
            target_ns,
            max_out,
            |d, o| app::lz4rip::compress_profile_into(profile, d, o).unwrap(),
            decompress,
        )
    }
}

/// Whole-file one-shot compression with C lz4's HC level 2.
fn bench_c_lz4_hc(data: &[u8], name: &str, target_ns: u64) -> BenchResult {
    bench_whole(
        "C lz4 HC 2",
        data,
        name,
        target_ns,
        lzzzz::lz4::max_compressed_size(data.len()),
        |d, o| lzzzz::lz4_hc::compress(d, o, C_LZ4_MID_LEVEL).unwrap(),
        |b, o| lzzzz::lz4::decompress(b, o).unwrap(),
    )
}

fn bench_lz4_flex_upstream(data: &[u8], name: &str, target_ns: u64) -> BenchResult {
    let max_out = lz4_flex_upstream::block::get_maximum_output_size(data.len());
    let mut comp_buf = vec![0u8; max_out];
    let comp_len = app::lz4_flex::compress_into(data, &mut comp_buf).unwrap();
    let compressed = comp_buf[..comp_len].to_vec();
    let mut decomp_buf = vec![0u8; data.len()];

    let compress_ns = bench_loop(3, target_ns, 10, || {
        let _ = app::lz4_flex::compress_into(
            std::hint::black_box(data),
            std::hint::black_box(&mut comp_buf),
        );
    });

    let decompress_ns = bench_loop(3, target_ns, 10, || {
        let _ = app::lz4_flex::decompress_into(
            std::hint::black_box(&compressed),
            std::hint::black_box(&mut decomp_buf),
        );
    });

    BenchResult {
        codec: "lz4_flex".to_string(),
        version: codec_version("lz4_flex"),
        input_name: name.to_string(),
        input_size: data.len(),
        compressed_size: comp_len,
        compress_ns,
        decompress_ns,
    }
}

fn bench_lz4_flex_unsafe(data: &[u8], name: &str, target_ns: u64) -> BenchResult {
    let max_out = lz4_flex_unsafe::block::get_maximum_output_size(data.len());
    let mut comp_buf = vec![0u8; max_out];
    let comp_len = app::lz4_flex_unsafe::compress_into(data, &mut comp_buf).unwrap();
    let compressed = comp_buf[..comp_len].to_vec();
    let mut decomp_buf = vec![0u8; data.len()];

    let compress_ns = bench_loop(3, target_ns, 10, || {
        let _ = app::lz4_flex_unsafe::compress_into(
            std::hint::black_box(data),
            std::hint::black_box(&mut comp_buf),
        );
    });

    let decompress_ns = bench_loop(3, target_ns, 10, || {
        let _ = app::lz4_flex_unsafe::decompress_into(
            std::hint::black_box(&compressed),
            std::hint::black_box(&mut decomp_buf),
        );
    });

    BenchResult {
        codec: "lz4_flex unsafe".to_string(),
        version: codec_version("lz4_flex unsafe"),
        input_name: name.to_string(),
        input_size: data.len(),
        compressed_size: comp_len,
        compress_ns,
        decompress_ns,
    }
}

fn bench_c_lz4(data: &[u8], name: &str, target_ns: u64) -> BenchResult {
    let max_out = lzzzz::lz4::max_compressed_size(data.len());
    let mut comp_buf = vec![0u8; max_out];
    let comp_len =
        lzzzz::lz4::compress(data, &mut comp_buf, lzzzz::lz4::ACC_LEVEL_DEFAULT).unwrap();
    let compressed = comp_buf[..comp_len].to_vec();
    let mut decomp_buf = vec![0u8; data.len()];

    let compress_ns = bench_loop(3, target_ns, 10, || {
        let _ = lzzzz::lz4::compress(
            std::hint::black_box(data),
            std::hint::black_box(&mut comp_buf),
            lzzzz::lz4::ACC_LEVEL_DEFAULT,
        );
    });

    let decompress_ns = bench_loop(3, target_ns, 10, || {
        let _ = lzzzz::lz4::decompress(
            std::hint::black_box(&compressed),
            std::hint::black_box(&mut decomp_buf),
        );
    });

    BenchResult {
        codec: "C lz4".to_string(),
        version: codec_version("C lz4"),
        input_name: name.to_string(),
        input_size: data.len(),
        compressed_size: comp_len,
        compress_ns,
        decompress_ns,
    }
}

fn bench_lz4rip_dict(data: &[u8], dict: &[u8], name: &str, target_ns: u64) -> BenchResult {
    let mut compressor = app::lz4rip::DictCompressor::new(dict);
    let max_out = lz4rip::block::get_maximum_output_size(data.len());
    let mut comp_buf = vec![0u8; max_out];
    let comp_len = compressor.compress_into(data, &mut comp_buf).unwrap();
    let compressed = comp_buf[..comp_len].to_vec();

    let decompressor = app::lz4rip::Decompressor::with_dict(dict);
    let mut decomp_buf = vec![0u8; data.len()];
    let check = decompressor
        .decompress_into(&compressed, &mut decomp_buf)
        .unwrap();
    assert_eq!(check, data.len());
    assert_eq!(&decomp_buf[..], data);

    let compress_ns = bench_loop(3, target_ns, 10, || {
        let _ = std::hint::black_box(&mut compressor).compress_into(
            std::hint::black_box(data),
            std::hint::black_box(&mut comp_buf),
        );
    });

    let decompress_ns = bench_loop(3, target_ns, 10, || {
        let _ = decompressor.decompress_into(
            std::hint::black_box(&compressed),
            std::hint::black_box(&mut decomp_buf),
        );
    });

    BenchResult {
        codec: LZ4RIP_DICT_CODEC.to_string(),
        version: codec_version(LZ4RIP_DICT_CODEC),
        input_name: name.to_string(),
        input_size: data.len(),
        compressed_size: comp_len,
        compress_ns,
        decompress_ns,
    }
}

fn bench_c_lz4_dict(data: &[u8], dict: &[u8], name: &str, target_ns: u64) -> BenchResult {
    let max_out = lzzzz::lz4::max_compressed_size(data.len());
    let mut comp_buf = vec![0u8; max_out];
    let mut decomp_buf = vec![0u8; data.len()];

    let mut c_dict = CDict::new(dict);
    let compressed = c_dict.roundtrip(data, &mut comp_buf, &mut decomp_buf);
    let comp_len = compressed.len();

    let compress_ns = bench_loop(3, target_ns, 10, || {
        c_dict.compress(
            std::hint::black_box(data),
            std::hint::black_box(&mut comp_buf),
        );
    });

    let decompress_ns = bench_loop(3, target_ns, 10, || {
        c_dict.decompress(
            std::hint::black_box(&compressed),
            std::hint::black_box(&mut decomp_buf),
        );
    });

    BenchResult {
        codec: "C lz4 (dict 2K)".to_string(),
        version: codec_version("C lz4 (dict 2K)"),
        input_name: name.to_string(),
        input_size: data.len(),
        compressed_size: comp_len,
        compress_ns,
        decompress_ns,
    }
}

fn arch() -> &'static str {
    std::env::consts::ARCH
}

fn cache_dir_for(subdir: &str) -> PathBuf {
    let dir = PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join(".cache")
        .join("lz4rip")
        .join(arch())
        .join(subdir);
    std::fs::create_dir_all(&dir).ok();
    dir
}

fn cache_dir() -> PathBuf {
    cache_dir_for("")
}

fn codec_cache_path(codec: &str) -> PathBuf {
    let filename = codec.replace(' ', "_").replace(['(', ')'], "");
    cache_dir().join(format!("{filename}.jsonl"))
}

fn codec_cache_path_in(subdir: &str, codec: &str) -> PathBuf {
    let filename = codec.replace(' ', "_").replace(['(', ')'], "");
    cache_dir_for(subdir).join(format!("{filename}.jsonl"))
}

fn load_cache(codecs: &[&str]) -> Vec<BenchResult> {
    let mut results = Vec::new();
    for codec in codecs {
        let path = codec_cache_path(codec);
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        results.extend(content.lines().filter_map(BenchResult::from_json));
    }
    results
}

fn save_cache(results: &[BenchResult], codecs: &[&str]) {
    for codec in codecs {
        let entries: Vec<_> = results.iter().filter(|r| r.codec == *codec).collect();
        if entries.is_empty() {
            continue;
        }
        let path = codec_cache_path(codec);
        let mut f = std::fs::File::create(&path).unwrap();
        for r in &entries {
            writeln!(f, "{}", r.to_json()).unwrap();
        }
        eprintln!("cached {} results to {}", entries.len(), path.display());
    }
}

fn save_results_to(subdir: &str, results: &[BenchResult]) {
    let mut by_codec: std::collections::HashMap<&str, Vec<&BenchResult>> =
        std::collections::HashMap::new();
    for r in results {
        by_codec.entry(r.codec.as_str()).or_default().push(r);
    }
    for (codec, entries) in &by_codec {
        let path = codec_cache_path_in(subdir, codec);
        let mut f = std::fs::File::create(&path).unwrap();
        for r in entries {
            writeln!(f, "{}", r.to_json()).unwrap();
        }
        eprintln!("cached {} results to {}", entries.len(), path.display());
    }
}

const LZ4RIP_CODEC: &str = "lz4rip";
const LZ4RIP_DICT_CODEC: &str = "lz4rip (dict 2K)";

/// Whole-file codecs: `lz4rip` is the fast profile; `C lz4 HC 2` is C
/// lz4's MID mode, the ratio profile's peer.
const CODECS: &[&str] = &[
    "C lz4",
    "C lz4 HC 2",
    "lz4rip",
    "lz4rip standard",
    "lz4rip ratio",
    "lz4_flex",
    "lz4_flex unsafe",
];
/// lz4rip's three profiles, as codec names.
const LZ4RIP_PROFILES: &[&str] = &["lz4rip", "lz4rip standard", "lz4rip ratio"];
const C_LZ4_MID_LEVEL: c_int = 2;
const DICT_CODECS: &[&str] = &["C lz4 (dict 2K)", "lz4rip (dict 2K)"];

const SILESIA_DOWNLOADS: &[(&str, &str)] = &[
    (
        "corpus/silesia/dickens",
        "https://sun.aei.polsl.pl/~sdeor/corpus/dickens.bz2",
    ),
    (
        "corpus/silesia/mozilla",
        "https://sun.aei.polsl.pl/~sdeor/corpus/mozilla.bz2",
    ),
    (
        "corpus/silesia/mr",
        "https://sun.aei.polsl.pl/~sdeor/corpus/mr.bz2",
    ),
    (
        "corpus/silesia/nci",
        "https://sun.aei.polsl.pl/~sdeor/corpus/nci.bz2",
    ),
    (
        "corpus/silesia/ooffice",
        "https://sun.aei.polsl.pl/~sdeor/corpus/ooffice.bz2",
    ),
    (
        "corpus/silesia/osdb",
        "https://sun.aei.polsl.pl/~sdeor/corpus/osdb.bz2",
    ),
    (
        "corpus/silesia/reymont",
        "https://sun.aei.polsl.pl/~sdeor/corpus/reymont.bz2",
    ),
    (
        "corpus/silesia/samba",
        "https://sun.aei.polsl.pl/~sdeor/corpus/samba.bz2",
    ),
    (
        "corpus/silesia/sao",
        "https://sun.aei.polsl.pl/~sdeor/corpus/sao.bz2",
    ),
    (
        "corpus/silesia/webster",
        "https://sun.aei.polsl.pl/~sdeor/corpus/webster.bz2",
    ),
    (
        "corpus/silesia/x-ray",
        "https://sun.aei.polsl.pl/~sdeor/corpus/x-ray.bz2",
    ),
    (
        "corpus/silesia/xml",
        "https://sun.aei.polsl.pl/~sdeor/corpus/xml.bz2",
    ),
];

fn ensure_corpus() {
    for &(path, url) in SILESIA_DOWNLOADS {
        if std::fs::metadata(path).is_ok() {
            continue;
        }
        eprintln!("downloading {url} ...");
        let dir = PathBuf::from(path).parent().unwrap().to_owned();
        std::fs::create_dir_all(&dir).ok();
        let status = Command::new("sh")
            .arg("-c")
            .arg(format!("curl -fSL '{url}' | bzip2 -d > '{path}'"))
            .status();
        match status {
            Ok(s) if s.success() => {
                let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
                eprintln!("  saved {path} ({size} bytes)");
            }
            _ => {
                eprintln!("  failed to download {path}, skipping");
                std::fs::remove_file(path).ok();
            }
        }
    }
}

const ALL_FILES: &[&str] = &[
    "corpus/silesia/dickens",
    "corpus/silesia/mozilla",
    "corpus/silesia/mr",
    "corpus/silesia/nci",
    "corpus/silesia/ooffice",
    "corpus/silesia/osdb",
    "corpus/silesia/reymont",
    "corpus/silesia/samba",
    "corpus/silesia/sao",
    "corpus/silesia/webster",
    "corpus/silesia/x-ray",
    "corpus/silesia/xml",
];

fn load_silesia_inputs() -> Vec<(String, Vec<u8>)> {
    let mut inputs = Vec::new();
    for &(path, _) in SILESIA_DOWNLOADS {
        match std::fs::read(path) {
            Ok(data) => {
                let name = path.rsplit('/').next().unwrap().to_string();
                inputs.push((name, data));
            }
            Err(e) => eprintln!("skipping {path}: {e}"),
        }
    }
    inputs
}

fn train_silesia_dict_from_inputs(inputs: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut trainer = lz4rip::block::DictTrainer::new(2048);
    for (_, data) in inputs {
        let sample_len = 1024.min(data.len());
        if sample_len < 4 {
            continue;
        }
        let start = (data.len() - sample_len) / 2;
        trainer.add_sample(&data[start..start + sample_len]);
    }
    let dict = trainer.train();
    eprintln!("trained Silesia dict: {} bytes", dict.len());
    dict
}

fn prefixed_input_name(name: &str, size: usize) -> String {
    format!("{name}_{size}")
}

const SWEEP_SIZES: &[usize] = &[
    64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576,
];

/// `--sweep` codecs: every profile with and without the 2 KiB dictionary,
/// C lz4 with both, its HC level 2 without one, and lz4_flex without one.
const SWEEP_CODECS: &[&str] = &[
    "lz4rip",
    "lz4rip (dict)",
    "lz4rip standard",
    "lz4rip standard (dict)",
    "lz4rip ratio",
    "lz4rip ratio (dict)",
    "C lz4",
    "C lz4 (dict)",
    "C lz4 HC 2",
    "lz4_flex unsafe",
    "lz4_flex",
];
fn run_sweep(only: &[String], dict: &[u8], inputs: &[(String, Vec<u8>)]) {
    let target_ns = 20_000_000u64;
    let mut all_results: Vec<BenchResult> = Vec::new();

    for &size in SWEEP_SIZES {
        for (source_name, source) in inputs {
            let slices = rotating_slices(source, size);
            if slices.is_empty() {
                continue;
            }
            let name = prefixed_input_name(source_name, size);
            for codec in SWEEP_CODECS {
                if !only.is_empty() && !only.iter().any(|o| codec.contains(o.as_str())) {
                    continue;
                }
                let (compress_ns, decompress_ns, blocks) = if codec.contains("dict") {
                    dict_encode_decode(codec, dict, &slices, target_ns)
                } else {
                    let (enc, blocks) = small_encode(codec, &slices, target_ns);
                    (
                        enc,
                        small_decode(codec, &blocks, &slices, target_ns),
                        blocks,
                    )
                };
                let r = per_message(codec, &name, &slices, &blocks, compress_ns, decompress_ns);
                eprintln!(
                    "  {codec} x {name} ({} slices): {:.0} ns comp, {:.0} ns decomp",
                    slices.len(),
                    r.compress_ns,
                    r.decompress_ns
                );
                all_results.push(r);
            }
        }
    }

    save_results_to("sweep", &all_results);
}

const SMALL_PREFIXES: &[&str] = &["dickens", "nci", "xml", "x-ray"];
const SMALL_SIZES: &[usize] = &[
    512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576,
];

/// Distinct consecutive slices per file and size for `--small`,
/// `--structured`, `--structured-dict` and `--sweep`. Each timed pass walks
/// all of them, so a codec never sees the same input twice in a row, as in a
/// stream of different messages. Repeating one input lets the branch
/// predictor learn it and distorts results.
const SLICES: usize = 64;

/// Up to `SLICES` consecutive `size`-byte slices from the start of `source`.
/// The first is the file prefix the single-input bench used.
fn rotating_slices(source: &[u8], size: usize) -> Vec<&[u8]> {
    source.chunks_exact(size).take(SLICES).collect()
}

/// One row for a pass over `slices`, as if for one message: times and the
/// compressed size are means over the slices. `--small` rows hold totals.
fn per_message(
    codec: &str,
    name: &str,
    slices: &[&[u8]],
    blocks: &[Vec<u8>],
    compress_ns: f64,
    decompress_ns: f64,
) -> BenchResult {
    let n = slices.len();
    let total: usize = blocks.iter().map(Vec::len).sum();
    BenchResult {
        codec: codec.to_string(),
        version: codec_version(codec),
        input_name: name.to_string(),
        input_size: slices[0].len(),
        compressed_size: (total + n / 2) / n,
        compress_ns: compress_ns / n as f64,
        decompress_ns: decompress_ns / n as f64,
    }
}

/// Compresses every slice in turn with `codec`, reusing its state. Returns
/// the time per pass over all slices and the compressed blocks.
fn small_encode(codec: &str, slices: &[&[u8]], target_ns: u64) -> (f64, Vec<Vec<u8>>) {
    let len = slices[0].len();
    let max_out = match codec {
        "lz4_flex" => lz4_flex_upstream::block::get_maximum_output_size(len),
        "lz4_flex unsafe" => lz4_flex_unsafe::block::get_maximum_output_size(len),
        _ => lz4rip::block::get_maximum_output_size(len),
    };
    let mut out = vec![0u8; max_out];
    let mut blocks = Vec::with_capacity(slices.len());
    match codec {
        "C lz4" => {
            let stream = unsafe { LZ4_createStream() };
            assert!(!stream.is_null());
            let compress = |data: &[u8], out: &mut [u8]| unsafe {
                LZ4_resetStream_fast(stream);
                let n = LZ4_compress_fast_continue(
                    stream,
                    data.as_ptr(),
                    out.as_mut_ptr(),
                    data.len() as c_int,
                    out.len() as c_int,
                    1,
                );
                assert!(n > 0, "C lz4 compress failed");
                n as usize
            };
            for s in slices {
                let n = compress(s, &mut out);
                blocks.push(out[..n].to_vec());
            }
            let ns = bench_loop(3, target_ns, 10, || {
                for s in slices {
                    std::hint::black_box(compress(std::hint::black_box(s), &mut out));
                }
            });
            unsafe { LZ4_freeStream(stream) };
            (ns, blocks)
        }
        "C lz4 HC 2" => {
            let stream = unsafe { LZ4_createStreamHC() };
            assert!(!stream.is_null());
            let result = time_encode(slices, &mut out, target_ns, |d, o| {
                let n = unsafe {
                    LZ4_compress_HC_extStateHC_fastReset(
                        stream.cast(),
                        d.as_ptr(),
                        o.as_mut_ptr(),
                        d.len() as c_int,
                        o.len() as c_int,
                        C_LZ4_MID_LEVEL,
                    )
                };
                assert!(n > 0, "C lz4 HC compress failed");
                n as usize
            });
            unsafe { LZ4_freeStreamHC(stream) };
            result
        }
        "lz4rip standard" => {
            let mut compressor =
                app::lz4rip::Compressor::with_profile(app::lz4rip::Profile::Standard);
            time_encode(slices, &mut out, target_ns, |d, o| {
                compressor.compress_into(d, o).unwrap()
            })
        }
        "lz4rip ratio" => {
            let mut compressor = app::lz4rip::RatioCompressor::new();
            time_encode(slices, &mut out, target_ns, |d, o| {
                compressor.compress_into(d, o).unwrap()
            })
        }
        "lz4_flex unsafe" => time_encode(slices, &mut out, target_ns, |d, o| {
            app::lz4_flex_unsafe::compress_into(d, o).unwrap()
        }),
        "lz4_flex" => time_encode(slices, &mut out, target_ns, |d, o| {
            app::lz4_flex::compress_into(d, o).unwrap()
        }),
        _ => {
            let mut compressor = app::lz4rip::Compressor::new();
            time_encode(slices, &mut out, target_ns, |d, o| {
                compressor.compress_into(d, o).unwrap()
            })
        }
    }
}

/// Collects `compress`'s blocks for `slices`, then times passes over them.
fn time_encode(
    slices: &[&[u8]],
    out: &mut [u8],
    target_ns: u64,
    mut compress: impl FnMut(&[u8], &mut [u8]) -> usize,
) -> (f64, Vec<Vec<u8>>) {
    let blocks = slices
        .iter()
        .map(|s| {
            let n = compress(s, out);
            out[..n].to_vec()
        })
        .collect();
    let ns = bench_loop(3, target_ns, 10, || {
        for s in slices {
            std::hint::black_box(compress(std::hint::black_box(s), out));
        }
    });
    (ns, blocks)
}

/// Decodes every block in turn with `codec`'s decoder after checking that
/// each one restores its slice. Returns the time per pass.
fn small_decode(codec: &str, blocks: &[Vec<u8>], slices: &[&[u8]], target_ns: u64) -> f64 {
    match codec {
        "C lz4" | "C lz4 HC 2" => time_decode(codec, blocks, slices, target_ns, |b, o| {
            lzzzz::lz4::decompress(b, o).unwrap()
        }),
        "lz4_flex unsafe" => time_decode(codec, blocks, slices, target_ns, |b, o| {
            app::lz4_flex_unsafe::decompress_into(b, o).unwrap()
        }),
        "lz4_flex" => time_decode(codec, blocks, slices, target_ns, |b, o| {
            app::lz4_flex::decompress_into(b, o).unwrap()
        }),
        _ => time_decode(codec, blocks, slices, target_ns, |b, o| {
            app::lz4rip::decompress_into(b, o).unwrap()
        }),
    }
}

fn time_decode(
    codec: &str,
    blocks: &[Vec<u8>],
    slices: &[&[u8]],
    target_ns: u64,
    mut decode: impl FnMut(&[u8], &mut [u8]) -> usize,
) -> f64 {
    let mut out = vec![0u8; slices[0].len()];
    for (b, s) in blocks.iter().zip(slices) {
        assert_eq!(
            decode(b, &mut out),
            s.len(),
            "{codec}: wrong decoded length"
        );
        assert_eq!(&out[..], *s, "{codec}: wrong decoded bytes");
    }
    bench_loop(3, target_ns, 10, || {
        for b in blocks {
            std::hint::black_box(decode(std::hint::black_box(b), &mut out));
        }
    })
}

/// `small_encode` and `small_decode` for the dict codecs: compresses every
/// slice in turn with one reused dict compressor, then decodes the blocks
/// with the dict. Returns the time per pass for each, and the blocks.
fn dict_encode_decode(
    codec: &str,
    dict: &[u8],
    slices: &[&[u8]],
    target_ns: u64,
) -> (f64, f64, Vec<Vec<u8>>) {
    let mut out = vec![0u8; lz4rip::block::get_maximum_output_size(slices[0].len())];
    if codec.starts_with("C lz4") {
        let mut c_dict = CDict::new(dict);
        let (enc, blocks) = time_encode(slices, &mut out, target_ns, |d, o| c_dict.compress(d, o));
        let dec = time_decode(codec, &blocks, slices, target_ns, |b, o| {
            usize::try_from(c_dict.decompress(b, o)).expect("C lz4 dict decode failed")
        });
        (enc, dec, blocks)
    } else {
        let profile = lz4rip_profile(codec).expect("an lz4rip dict codec");
        let mut compressor = app::lz4rip::DictCompressor::with_profile(dict, profile);
        let decompressor = app::lz4rip::Decompressor::with_dict(dict);
        let (enc, blocks) = time_encode(slices, &mut out, target_ns, |d, o| {
            compressor.compress_into(d, o).unwrap()
        });
        let dec = time_decode(codec, &blocks, slices, target_ns, |b, o| {
            decompressor.decompress_into(b, o).unwrap()
        });
        (enc, dec, blocks)
    }
}

/// Slices of four Silesia files, compressed with reused state as a hot loop
/// over messages of that size would. Each row covers one pass over up to
/// `SLICES` distinct slices: `input_size` and `compressed_size` are
/// totals, times are per pass. Every codec decodes C lz4's blocks, so decode
/// times compare the same input; `<codec> (own)` rows hold the decode time
/// of the codec's own output.
fn run_small(only: &[String], inputs: &[(String, Vec<u8>)]) {
    let target_ns = 20_000_000u64;
    let codecs = [
        LZ4RIP_CODEC,
        "lz4rip standard",
        "lz4rip ratio",
        "C lz4",
        "lz4_flex unsafe",
        "lz4_flex",
    ];
    let mut all_results: Vec<BenchResult> = Vec::new();

    for (source_name, source) in inputs {
        if !SMALL_PREFIXES.contains(&source_name.as_str()) {
            continue;
        }
        for &size in SMALL_SIZES {
            let slices = rotating_slices(source, size);
            if slices.is_empty() {
                continue;
            }
            let name = prefixed_input_name(source_name, size);
            let total_in = size * slices.len();
            let (_, c_blocks) = small_encode("C lz4", &slices, target_ns / 10);
            for codec in codecs {
                if !only.is_empty() && !only.iter().any(|o| codec.contains(o.as_str())) {
                    continue;
                }
                eprintln!(
                    "  {codec} x {name} ({} slices): benchmarking...",
                    slices.len()
                );
                let (compress_ns, own) = small_encode(codec, &slices, target_ns);
                let compressed_size = own.iter().map(Vec::len).sum();
                let row = |codec: String, decompress_ns: f64| BenchResult {
                    version: codec_version(&codec),
                    codec,
                    input_name: name.clone(),
                    input_size: total_in,
                    compressed_size,
                    compress_ns,
                    decompress_ns,
                };
                if codec != "C lz4" {
                    let own_ns = small_decode(codec, &own, &slices, target_ns);
                    all_results.push(row(format!("{codec} (own)"), own_ns));
                }
                let c_ns = small_decode(codec, &c_blocks, &slices, target_ns);
                all_results.push(row(codec.to_string(), c_ns));
            }
        }
    }

    save_results_to("small", &all_results);
}

const STRUCTURED_SIZES: &[usize] = &[256, 512, 1024, 2048, 4096, 8192];
const STRUCTURED_CODECS: &[&str] = &[
    "C lz4",
    "lz4rip",
    "lz4rip standard",
    "lz4rip ratio",
    "lz4_flex unsafe",
    "lz4_flex",
];

fn run_structured(only: &[String], inputs: &[(String, Vec<u8>)]) {
    let target_ns = 20_000_000u64;
    let mut all_results: Vec<BenchResult> = Vec::new();

    for (source_name, source) in inputs {
        for &size in STRUCTURED_SIZES {
            let slices = rotating_slices(source, size);
            if slices.is_empty() {
                continue;
            }
            let name = prefixed_input_name(source_name, size);
            for &codec in STRUCTURED_CODECS {
                if !only.is_empty() && !only.iter().any(|o| codec.contains(o.as_str())) {
                    continue;
                }
                eprintln!(
                    "  {codec} x {name} ({} slices): benchmarking...",
                    slices.len()
                );
                let (compress_ns, blocks) = small_encode(codec, &slices, target_ns);
                let decompress_ns = small_decode(codec, &blocks, &slices, target_ns);
                all_results.push(per_message(
                    codec,
                    &name,
                    &slices,
                    &blocks,
                    compress_ns,
                    decompress_ns,
                ));
            }
        }
    }

    save_results_to("structured", &all_results);
}

fn run_structured_dict(only: &[String], inputs: &[(String, Vec<u8>)], dict: &[u8]) {
    let target_ns = 20_000_000u64;
    let dict_codecs: &[&str] = &[
        "C lz4 (dict 2K)",
        "lz4rip (dict 2K)",
        "lz4rip standard (dict 2K)",
        "lz4rip ratio (dict 2K)",
    ];
    let mut all_results: Vec<BenchResult> = Vec::new();

    for (source_name, source) in inputs {
        for &size in STRUCTURED_SIZES {
            let slices = rotating_slices(source, size);
            if slices.is_empty() {
                continue;
            }
            let name = prefixed_input_name(source_name, size);
            for &codec in dict_codecs {
                if !only.is_empty() && !only.iter().any(|o| codec.contains(o.as_str())) {
                    continue;
                }
                eprintln!(
                    "  {codec} x {name} ({} slices): benchmarking...",
                    slices.len()
                );
                let (compress_ns, decompress_ns, blocks) =
                    dict_encode_decode(codec, dict, &slices, target_ns);
                all_results.push(per_message(
                    codec,
                    &name,
                    &slices,
                    &blocks,
                    compress_ns,
                    decompress_ns,
                ));
            }
        }
    }

    save_results_to("structured", &all_results);
}

fn main() {
    ensure_corpus();

    let args: Vec<String> = std::env::args().collect();
    let mut only: Vec<String> = Vec::new();
    let mut dict_path: Option<String> = None;
    let mut dict_silesia = false;
    let mut sweep_dict: Option<String> = None;
    let mut structured = false;
    let mut structured_dict = false;
    let mut small = false;
    let mut file_filter: Vec<String> = Vec::new();
    let mut extra_files: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--impl" => {
                i += 1;
                if i < args.len() {
                    only.push(args[i].clone());
                }
            }
            "--dict" => {
                i += 1;
                if i < args.len() {
                    dict_path = Some(args[i].clone());
                }
            }
            "--dict-silesia" => {
                dict_silesia = true;
            }
            "--sweep" => {
                if i + 1 < args.len() && !args[i + 1].starts_with('-') {
                    i += 1;
                    sweep_dict = Some(args[i].clone());
                } else {
                    sweep_dict = Some(String::new());
                }
            }
            "--structured" => {
                structured = true;
            }
            "--structured-dict" => {
                structured_dict = true;
            }
            "--small" => {
                small = true;
            }
            "--files" => {
                i += 1;
                if i < args.len() {
                    file_filter.extend(args[i].split(',').map(|s| s.to_string()));
                }
            }
            "--extra" => {
                i += 1;
                if i < args.len() {
                    extra_files.push(args[i].clone());
                }
            }
            _ => {}
        }
        i += 1;
    }

    if small {
        let inputs = load_silesia_inputs();
        run_small(&only, &inputs);
        return;
    }

    if structured {
        let inputs = load_silesia_inputs();
        run_structured(&only, &inputs);
        return;
    }

    if structured_dict {
        let inputs = load_silesia_inputs();
        let dict = train_silesia_dict_from_inputs(&inputs);
        run_structured_dict(&only, &inputs, &dict);
        return;
    }

    if sweep_dict.is_some() {
        let inputs = load_silesia_inputs();
        let dict = match sweep_dict {
            Some(ref dp) if !dp.is_empty() => {
                std::fs::read(dp).unwrap_or_else(|e| panic!("cannot read dict {dp}: {e}"))
            }
            _ => {
                eprintln!("  training sweep dict (2048 bytes)...");
                train_silesia_dict_from_inputs(&inputs)
            }
        };
        run_sweep(&only, &dict, &inputs);
        return;
    }

    let dict_data = if dict_silesia {
        let inputs = load_silesia_inputs();
        Some(train_silesia_dict_from_inputs(&inputs))
    } else {
        dict_path.map(|p| std::fs::read(&p).unwrap_or_else(|e| panic!("cannot read dict {p}: {e}")))
    };

    let codecs: &[&str] = if dict_data.is_some() {
        DICT_CODECS
    } else {
        CODECS
    };
    let target_ns = 20_000_000u64;
    let cached = load_cache(codecs);
    let mut results: Vec<BenchResult> = Vec::new();

    let all_paths: Vec<&str> = ALL_FILES
        .iter()
        .copied()
        .chain(extra_files.iter().map(|s| s.as_str()))
        .collect();

    for path in &all_paths {
        let name = path.rsplit('/').next().unwrap();
        if !file_filter.is_empty() && !file_filter.iter().any(|f| f == name) {
            continue;
        }

        let data = match std::fs::read(path) {
            Ok(d) => d,
            Err(_) => {
                eprintln!("skipping {path}: not found");
                continue;
            }
        };

        for &codec in codecs {
            let should_run = only.is_empty() || only.iter().any(|o| codec.contains(o.as_str()));

            if !should_run
                && let Some(c) = cached
                    .iter()
                    .find(|c| c.codec == codec && c.input_name == name)
            {
                eprintln!("  {codec} x {name}: cached");
                results.push(c.clone());
                continue;
            }

            eprintln!("  {codec} x {name}: benchmarking...");
            let r = if LZ4RIP_PROFILES.contains(&codec) {
                bench_lz4rip(codec, &data, name, target_ns)
            } else if codec == LZ4RIP_DICT_CODEC {
                bench_lz4rip_dict(&data, dict_data.as_ref().unwrap(), name, target_ns)
            } else {
                match codec {
                    "C lz4" => bench_c_lz4(&data, name, target_ns),
                    "C lz4 HC 2" => bench_c_lz4_hc(&data, name, target_ns),
                    "lz4_flex" => bench_lz4_flex_upstream(&data, name, target_ns),
                    "lz4_flex unsafe" => bench_lz4_flex_unsafe(&data, name, target_ns),
                    "C lz4 (dict 2K)" => {
                        bench_c_lz4_dict(&data, dict_data.as_ref().unwrap(), name, target_ns)
                    }
                    _ => unreachable!(),
                }
            };
            results.push(r);
        }
    }

    save_cache(&results, codecs);
}
