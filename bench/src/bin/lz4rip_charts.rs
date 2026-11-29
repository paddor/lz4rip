#![allow(clippy::too_many_arguments)]

use plotters::coord::Shift;
use plotters::prelude::*;
use plotters::style::text_anchor::{HPos, Pos, VPos};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};

const BG: RGBColor = RGBColor(0x0d, 0x11, 0x17);
const GRID: RGBColor = RGBColor(0x21, 0x26, 0x2d);
const AXIS: RGBColor = RGBColor(0x30, 0x36, 0x3d);
const TEXT: RGBColor = RGBColor(0xe6, 0xed, 0xf3);
const MUTED: RGBColor = RGBColor(0x7d, 0x85, 0x90);
const FAINT: RGBColor = RGBColor(0x48, 0x4f, 0x58);
const UNSAFE: &str = "#F85149";

const FONT_BUMP: u32 = 1;
const HEADER_SUBTITLE_OFFSET: i32 = 18;
const LEGEND_ROW_H: f64 = 20.0;
const TRANSFER_RATE: f64 = 1e9;

const SILESIA: &[&str] = &[
    "dickens", "mozilla", "mr", "nci", "ooffice", "osdb", "reymont", "samba", "sao", "webster",
    "x-ray", "xml",
];
const COMPRESSIBLE: &[&str] = &[
    "dickens", "mozilla", "nci", "ooffice", "osdb", "reymont", "samba", "webster", "xml",
];
const INCOMPRESSIBLE: &[&str] = &["mr", "sao", "x-ray"];

const MAIN_CODEC_ORDER: &[&str] = &["C lz4", "lz4rip", "lz4_flex unsafe", "lz4_flex"];
const DICT_CODEC_ORDER: &[&str] = &["C lz4 (dict 2K)", "lz4rip (dict 2K)"];
const SWEEP_CODEC_ORDER: &[&str] = &[
    "C lz4",
    "C lz4 (dict)",
    "lz4rip",
    "lz4rip (dict)",
    "lz4_flex unsafe",
    "lz4_flex",
];
const SWEEP_LEGEND_COLS: usize = 4;
const RATIO_CODEC_ORDER: &[&str] = &["C lz4 HC 2", "lz4rip ratio"];

/// A codec drawn in faint gray, as a reference point for the others. Its
/// rows come from another chart's cache.
struct Reference {
    codec: &'static str,
    label: &'static str,
    cache: &'static str,
}

impl Reference {
    fn style(&self) -> CodecStyle {
        codec(self.codec, self.label, 0x6e7681, 0x3d444d)
    }

    /// `rows` plus the reference rows from its cache.
    fn add_rows(&self, rows: &mut Vec<BenchRow>, dir: &Path) {
        rows.retain(|r| r.codec != self.codec);
        rows.extend(
            load_cache_dir(&dir.join(self.cache))
                .into_iter()
                .filter(|r| r.codec == self.codec),
        );
    }
}

/// lz4rip's default mode on the ratio sweep, from the `--sweep` rows.
const LZ4RIP_REFERENCE: Reference = Reference {
    codec: "lz4rip",
    label: "lz4rip default",
    cache: "sweep",
};

/// A slice sweep chart: compress, roundtrip and ratio over slice sizes.
struct SweepChart {
    file: &'static str,
    title: &'static str,
    codecs: &'static [&'static str],
    cache: &'static str,
    bench: &'static str,
    /// Dashed lines without a dictionary, solid lines with dots with one.
    /// Otherwise every line is solid with dots.
    dict_styles: bool,
    /// Drawn as a faint dashed line under the others.
    reference: Option<Reference>,
}

const MAIN_SWEEP: SweepChart = SweepChart {
    file: "sweep.svg",
    title: "12-file Silesia Slice Sweep: LZ4 (log X, linear Y)",
    codecs: SWEEP_CODEC_ORDER,
    cache: "sweep",
    bench: "cargo run --release --example lz4rip_bench -- --sweep",
    dict_styles: true,
    reference: None,
};

const RATIO_SWEEP: SweepChart = SweepChart {
    file: "ratio_sweep.svg",
    title: "12-file Silesia Slice Sweep: LZ4 Ratio Modes (log X, linear Y)",
    codecs: RATIO_CODEC_ORDER,
    cache: "ratio/sweep",
    bench: "cargo run --release --example lz4rip_bench -- --ratio",
    dict_styles: false,
    reference: Some(LZ4RIP_REFERENCE),
};
const STRUCTURED_CODEC_ORDER: &[&str] = &["C lz4", "lz4rip", "lz4_flex unsafe", "lz4_flex"];
const STRUCTURED_DICT_CODEC_ORDER: &[&str] = &["C lz4 (dict 2K)", "lz4rip (dict 2K)"];

const SMALL_PREFIXES: &[&str] = &["dickens", "nci", "xml", "x-ray"];
const SMALL_ENCODE_CODEC_ORDER: &[&str] = &["C lz4", "lz4rip", "lz4_flex unsafe", "lz4_flex"];
const SMALL_DECODE_CODEC_ORDER: &[&str] = &["C lz4", "lz4rip", "lz4_flex unsafe", "lz4_flex"];
const SMALL_SIZES: &[usize] = &[
    512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576,
];

const SWEEP_SIZES: &[usize] = &[
    64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576,
];
const STRUCTURED_SIZES: &[usize] = &[256, 512, 1024, 2048, 4096, 8192];

#[derive(Clone)]
struct CodecStyle {
    key: &'static str,
    label: &'static str,
    color: RGBColor,
    dim: RGBColor,
}

struct Config {
    target: String,
    hw_label: Option<String>,
    styles: Vec<CodecStyle>,
}

#[derive(Deserialize, Clone)]
struct BenchRow {
    codec: String,
    input: String,
    input_size: usize,
    compressed_size: usize,
    compress_ns: f64,
    decompress_ns: f64,
    /// Version of the codec measured (`X.Y.Z`), if the bench recorded one.
    #[serde(default)]
    version: Option<String>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Args::parse()?;
    let cfg = Config::new();
    let out_dir = args.output_dir.unwrap_or_else(|| {
        let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        p.pop();
        p.push("doc");
        p.push("charts");
        p.push(&cfg.target);
        p
    });

    match args.chart {
        ChartKind::All => {
            std::fs::create_dir_all(&out_dir)?;
            draw_pipeline(&cfg, &out_dir)?;
            draw_summary(&cfg, &out_dir)?;
            draw_dict2k(&cfg, &out_dir)?;
            draw_sweep(&cfg, &out_dir, &MAIN_SWEEP)?;
            draw_sweep(&cfg, &out_dir, &RATIO_SWEEP)?;
            let structured_dir = out_dir.join("structured");
            std::fs::create_dir_all(&structured_dir)?;
            draw_structured(&cfg, &structured_dir, false)?;
            draw_structured(&cfg, &structured_dir, true)?;
            draw_small(&cfg, &out_dir, false)?;
            draw_small(&cfg, &out_dir, true)?;
        }
        ChartKind::SmallEncode => {
            std::fs::create_dir_all(&out_dir)?;
            draw_small(&cfg, &out_dir, false)?;
        }
        ChartKind::SmallDecode => {
            std::fs::create_dir_all(&out_dir)?;
            draw_small(&cfg, &out_dir, true)?;
        }
        ChartKind::Pipeline => {
            std::fs::create_dir_all(&out_dir)?;
            draw_pipeline(&cfg, &out_dir)?;
        }
        ChartKind::Summary => {
            std::fs::create_dir_all(&out_dir)?;
            draw_summary(&cfg, &out_dir)?;
        }
        ChartKind::Ratio => {
            std::fs::create_dir_all(&out_dir)?;
            draw_sweep(&cfg, &out_dir, &RATIO_SWEEP)?;
        }
        ChartKind::Dict2k => {
            std::fs::create_dir_all(&out_dir)?;
            draw_dict2k(&cfg, &out_dir)?;
        }
        ChartKind::Sweep => {
            std::fs::create_dir_all(&out_dir)?;
            draw_sweep(&cfg, &out_dir, &MAIN_SWEEP)?;
        }
        ChartKind::Structured => {
            std::fs::create_dir_all(&out_dir)?;
            draw_structured(&cfg, &out_dir, false)?;
            draw_structured(&cfg, &out_dir, true)?;
        }
        ChartKind::StructuredNoDict => {
            std::fs::create_dir_all(&out_dir)?;
            draw_structured(&cfg, &out_dir, false)?;
        }
        ChartKind::StructuredDict2k => {
            std::fs::create_dir_all(&out_dir)?;
            draw_structured(&cfg, &out_dir, true)?;
        }
    }

    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChartKind {
    All,
    Pipeline,
    Summary,
    Dict2k,
    Sweep,
    Ratio,
    Structured,
    StructuredNoDict,
    StructuredDict2k,
    SmallEncode,
    SmallDecode,
}

struct Args {
    chart: ChartKind,
    output_dir: Option<PathBuf>,
}

impl Args {
    fn parse() -> Result<Self, Box<dyn Error>> {
        let mut chart = ChartKind::All;
        let mut output_dir = None;

        for arg in std::env::args().skip(1) {
            if arg == "-h" || arg == "--help" {
                print_help();
                std::process::exit(0);
            }
            if let Some(kind) = parse_chart_kind(&arg) {
                chart = kind;
            } else {
                output_dir = Some(PathBuf::from(arg));
            }
        }

        Ok(Self { chart, output_dir })
    }
}

fn print_help() {
    println!(
        "Usage: lz4rip_charts [all|summary|pipeline|dict2k|sweep|ratio|structured|structured-no-dict|structured-dict2k|small-encode|small-decode] [OUT_DIR]"
    );
}

fn parse_chart_kind(s: &str) -> Option<ChartKind> {
    match s {
        "all" => Some(ChartKind::All),
        "summary" => Some(ChartKind::Summary),
        "pipeline" => Some(ChartKind::Pipeline),
        "dict2k" => Some(ChartKind::Dict2k),
        "sweep" => Some(ChartKind::Sweep),
        "ratio" => Some(ChartKind::Ratio),
        "structured" => Some(ChartKind::Structured),
        "structured-no-dict" | "structured_no_dict" => Some(ChartKind::StructuredNoDict),
        "structured-dict2k" | "structured_dict2k" => Some(ChartKind::StructuredDict2k),
        "small-encode" | "small_encode" => Some(ChartKind::SmallEncode),
        "small-decode" | "small_decode" => Some(ChartKind::SmallDecode),
        _ => None,
    }
}

impl Config {
    fn new() -> Self {
        Self {
            target: std::env::consts::ARCH.into(),
            hw_label: detect_hardware(),
            styles: vec![
                codec("C lz4", "lz4 (C, unsafe)", 0x60a5fa, 0x4680c4),
                codec("lz4rip", "lz4rip (safe)", 0xf87171, 0xc45050),
                codec("lz4_flex unsafe", "lz4_flex (unsafe)", 0xf59e0b, 0xc47d08),
                codec("lz4_flex", "lz4_flex (safe)", 0x4ade80, 0x3aaf60),
                codec(
                    "C lz4 (dict 2K)",
                    "lz4 (C, dict, unsafe)",
                    0x60a5fa,
                    0x4680c4,
                ),
                codec("lz4rip (dict 2K)", "lz4rip (dict)", 0xf87171, 0xc45050),
                codec(
                    "C lz4 HC 2",
                    "lz4 HC level 2 (C, unsafe)",
                    0x60a5fa,
                    0x4680c4,
                ),
                codec("lz4rip ratio", "lz4rip ratio (safe)", 0xf87171, 0xc45050),
            ],
        }
    }

    fn style(&self, key: &str) -> Option<&CodecStyle> {
        self.styles.iter().find(|s| s.key == key)
    }
}

/// The style of `key`: `reference` if it is that codec, else its own.
fn chart_style<'a>(
    cfg: &'a Config,
    reference: Option<&'a CodecStyle>,
    key: &str,
) -> Option<&'a CodecStyle> {
    reference
        .filter(|r| r.key == key)
        .or_else(|| cfg.style(key))
}

fn codec(key: &'static str, label: &'static str, color: u32, dim: u32) -> CodecStyle {
    CodecStyle {
        key,
        label,
        color: hex_color(color),
        dim: hex_color(dim),
    }
}

fn hex_color(v: u32) -> RGBColor {
    RGBColor(
        ((v >> 16) & 0xff) as u8,
        ((v >> 8) & 0xff) as u8,
        (v & 0xff) as u8,
    )
}

fn detect_hardware() -> Option<String> {
    let hw_conf = read_chart_hw();
    let mut cpu = std::env::var("LZ4RIP_CPU").ok();
    if cpu.is_none() && cfg!(target_os = "macos") {
        cpu = std::process::Command::new("sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
    }
    if cpu.is_none() {
        cpu = std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|content| {
                content
                    .lines()
                    .find(|l| l.starts_with("model name"))
                    .and_then(|l| l.split_once(':'))
                    .map(|(_, v)| {
                        v.trim()
                            .replace("(R)", "")
                            .replace("(TM)", "")
                            .replace("CPU ", "")
                    })
            });
    }

    let mut extras = Vec::new();
    if std::fs::read_to_string("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor")
        .is_ok_and(|s| s.trim() == "performance")
    {
        extras.push("performance governor".to_string());
    }
    for (path, off_val) in [
        ("/sys/devices/system/cpu/intel_pstate/no_turbo", "1"),
        ("/sys/devices/system/cpu/cpufreq/boost", "0"),
    ] {
        if let Ok(s) = std::fs::read_to_string(path) {
            if s.trim() == off_val {
                extras.push("turbo off".to_string());
            }
            break;
        }
    }
    if extras.is_empty()
        && let Ok(hw) = std::env::var("LZ4RIP_HW_EXTRAS")
    {
        extras.extend(
            hw.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        );
    }
    let postfix = std::env::var("LZ4RIP_HW_POSTFIX")
        .ok()
        .or_else(|| hw_conf.get("postfix").cloned());
    if let Some(postfix) = postfix {
        for value in postfix
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            if !extras.iter().any(|existing| existing == &value) {
                extras.push(value);
            }
        }
    }

    let prefix = std::env::var("LZ4RIP_HW_PREFIX")
        .ok()
        .or_else(|| hw_conf.get("prefix").cloned());
    let mut parts = Vec::new();
    if let Some(prefix) = prefix.filter(|s| !s.trim().is_empty()) {
        parts.push(prefix);
    }
    match (cpu, extras.is_empty()) {
        (Some(mut cpu), false) => {
            cpu.push_str(", ");
            cpu.push_str(&extras.join(", "));
            parts.push(cpu);
        }
        (Some(cpu), true) => parts.push(cpu),
        (None, false) => parts.push(extras.join(", ")),
        (None, true) => {}
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn read_chart_hw() -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for path in [Path::new(".chart_hw"), Path::new("../.chart_hw")] {
        let Ok(content) = std::fs::read_to_string(path) else {
            continue;
        };
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = line.split_once('=') {
                map.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
        break;
    }
    map
}

fn cache_dir(cfg: &Config) -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join(".cache")
        .join("lz4rip")
        .join(&cfg.target)
}

fn load_cache_dir(path: &Path) -> Vec<BenchRow> {
    let mut rows = Vec::new();
    let Ok(entries) = std::fs::read_dir(path) else {
        return rows;
    };
    let mut files = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .collect::<Vec<_>>();
    files.sort();

    for file in files {
        let Ok(content) = std::fs::read_to_string(&file) else {
            continue;
        };
        for line in content.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Ok(row) = serde_json::from_str::<BenchRow>(line) {
                rows.push(row);
            }
        }
    }
    rows
}

fn select_codecs(rows: &[BenchRow], order: &[&'static str]) -> Vec<&'static str> {
    order
        .iter()
        .copied()
        .filter(|codec| rows.iter().any(|r| r.codec == *codec))
        .collect()
}

/// `label` with `v<version>` after the codec name (its first word), when the
/// rows of `codec` record a version.
fn codec_label(label: &str, rows: &[BenchRow], codec: &str) -> String {
    let version = rows
        .iter()
        .find(|r| r.codec == codec)
        .and_then(|r| r.version.as_deref());
    match (version, label.split_once(' ')) {
        (Some(v), Some((name, rest))) => format!("{name} v{v} {rest}"),
        (Some(v), None) => format!("{label} v{v}"),
        (None, _) => label.to_string(),
    }
}

fn require_silesia_rows(
    rows: &[BenchRow],
    codecs: &[&str],
    chart: &str,
) -> Result<(), Box<dyn Error>> {
    let mut missing = Vec::new();
    for codec in codecs {
        for input in SILESIA {
            if !rows.iter().any(|r| r.codec == *codec && r.input == *input) {
                missing.push(format!("{codec} {input}"));
            }
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let shown = missing.into_iter().take(24).collect::<Vec<_>>().join(", ");
    Err(format!(
        "{chart}: missing required 12-file Silesia cache rows ({shown}). Run `cargo run --release --example lz4rip_bench` first."
    )
    .into())
}

fn main_rows(cfg: &Config) -> Vec<BenchRow> {
    let allowed = SILESIA.iter().copied().collect::<BTreeSet<_>>();
    load_cache_dir(&cache_dir(cfg))
        .into_iter()
        .filter(|r| allowed.contains(r.input.as_str()))
        .collect()
}

fn draw_summary(cfg: &Config, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let rows = main_rows(cfg);
    let codecs = select_codecs(&rows, MAIN_CODEC_ORDER);
    if codecs.is_empty() {
        return Err(
            "summary: no main cache rows. Run `cargo run --release --example lz4rip_bench` first."
                .into(),
        );
    }
    require_silesia_rows(&rows, &codecs, "summary")?;

    let groups = [
        ("Compressible", COMPRESSIBLE),
        ("Incompressible", INCOMPRESSIBLE),
    ];
    let mut group_data = BTreeMap::new();
    for (group, files) in groups {
        for codec in &codecs {
            let subset = rows
                .iter()
                .filter(|r| r.codec == *codec && files.contains(&r.input.as_str()))
                .cloned()
                .collect::<Vec<_>>();
            if let Some(parts) = aggregate_pipeline(&subset) {
                group_data.insert((group.to_string(), (*codec).to_string()), parts);
            }
        }
    }

    let width = 850;
    let height = 480;
    let x_left = 70.0;
    let x_right = 830.0;
    let plot_w = x_right - x_left;
    let p_top = if cfg.hw_label.is_some() { 62.0 } else { 45.0 };
    let p_bot = 318.0;
    let y_max = group_data
        .values()
        .map(|(a, b, c)| a + b + c)
        .fold(0.0, f64::max)
        * 1.15;

    let path = output_path(out_dir, "summary.svg");
    let area = root(&path, width, height)?;
    chart_header(
        &area,
        width,
        "12-file Silesia: LZ4 Pipeline @1 GB/s aggregate (lower is better)",
        cfg.hw_label.as_deref(),
        22,
    )?;
    vtext(
        &area,
        "seconds / GB",
        22,
        px((p_top + p_bot) / 2.0),
        11,
        TEXT,
    )?;
    draw_y_grid(&area, x_left, x_right, p_top, p_bot, y_max, false)?;

    let group_w = plot_w / groups.len() as f64;
    let bar_w = (group_w * 0.7 / codecs.len() as f64).min(50.0).round();
    // Whole-pixel pitch, so every gap in a group rounds to the same width.
    let bar_step = (bar_w + bar_w * 0.15 / codecs.len() as f64).round();
    let group_gap = group_w * 0.2;
    for (gi, (group, _)) in groups.iter().enumerate() {
        let group_x = (x_left + gi as f64 * group_w + group_gap / 2.0).round();
        for (ci, codec) in codecs.iter().enumerate() {
            let Some(parts) = group_data.get(&((*group).to_string(), (*codec).to_string())) else {
                continue;
            };
            let Some(style) = cfg.style(codec) else {
                continue;
            };
            draw_stack(
                &area,
                group_x + ci as f64 * bar_step,
                bar_w,
                p_top,
                p_bot,
                y_max,
                *parts,
                style,
            )?;
        }
        text(
            &area,
            *group,
            px(group_x + codecs.len() as f64 * bar_w / 2.0),
            px(p_bot + 20.0),
            11,
            TEXT,
            HPos::Center,
            true,
        )?;
    }

    let leg_y = p_bot + 52.0;
    draw_legend(
        &area,
        cfg,
        &rows,
        &codecs,
        width as f64 / 2.0 - 200.0,
        leg_y,
        2,
    )?;
    let rows = codecs.len().div_ceil(2);
    draw_segment_legend(
        &area,
        width as f64 / 2.0,
        leg_y + rows as f64 * LEGEND_ROW_H + 18.0,
    )?;
    area.present()?;
    drop(area);
    finish_svg(&path, width, height)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn draw_pipeline(cfg: &Config, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let rows = main_rows(cfg);
    let codecs = select_codecs(&rows, MAIN_CODEC_ORDER);
    if codecs.is_empty() {
        return Err(
            "pipeline: no main cache rows. Run `cargo run --release --example lz4rip_bench` first."
                .into(),
        );
    }
    require_silesia_rows(&rows, &codecs, "pipeline")?;

    let mut stacks = BTreeMap::new();
    let mut input_sizes = BTreeMap::new();
    for row in &rows {
        if !codecs.iter().any(|c| row.codec == *c) {
            continue;
        }
        stacks.insert(
            (row.input.clone(), row.codec.clone()),
            compute_pipeline(row),
        );
        input_sizes.insert(row.input.clone(), row.input_size);
    }

    let width = 850;
    let height = 760;
    let x_left = 55.0;
    let x_right = 830.0;
    let plot_w = x_right - x_left;
    let panel_h = 240.0;
    let panel_gap = 70.0;
    let top = if cfg.hw_label.is_some() { 62.0 } else { 43.0 };
    let panel_tops = [top, top + panel_h + panel_gap];
    let y_max = stacks
        .values()
        .map(|(a, b, c)| a + b + c)
        .fold(0.0, f64::max)
        * 1.1;

    let path = output_path(out_dir, "pipeline.svg");
    let area = root(&path, width, height)?;
    chart_header(
        &area,
        width,
        "12-file Silesia: Per-file LZ4 pipeline @1 GB/s (lower is better)",
        cfg.hw_label.as_deref(),
        22,
    )?;
    vtext(
        &area,
        "seconds / GB",
        22,
        px((panel_tops[0] + panel_tops[1] + panel_h) / 2.0),
        11,
        TEXT,
    )?;

    let mid = SILESIA.len().div_ceil(2);
    let panels = [&SILESIA[..mid], &SILESIA[mid..]];
    for (pi, panel_inputs) in panels.iter().enumerate() {
        let p_top = panel_tops[pi];
        let p_bot = p_top + panel_h;
        draw_y_grid(&area, x_left, x_right, p_top, p_bot, y_max, false)?;

        let group_w = plot_w / panel_inputs.len() as f64;
        let bar_w = group_w * 0.75 / codecs.len() as f64;
        let gap = group_w * 0.25;
        for (gi, input) in panel_inputs.iter().enumerate() {
            let group_x = x_left + gi as f64 * group_w + gap / 2.0;
            for (ci, codec) in codecs.iter().enumerate() {
                let Some(parts) = stacks.get(&((*input).to_string(), (*codec).to_string())) else {
                    continue;
                };
                let Some(style) = cfg.style(codec) else {
                    continue;
                };
                draw_stack(
                    &area,
                    group_x + ci as f64 * bar_w,
                    bar_w,
                    p_top,
                    p_bot,
                    y_max,
                    *parts,
                    style,
                )?;
            }
            let cx = group_x + codecs.len() as f64 * bar_w / 2.0;
            text(
                &area,
                *input,
                px(cx),
                px(p_bot + 17.0),
                10,
                TEXT,
                HPos::Center,
                true,
            )?;
            text(
                &area,
                human_size(*input_sizes.get(*input).unwrap_or(&0)),
                px(cx),
                px(p_bot + 32.0),
                9,
                MUTED,
                HPos::Center,
                false,
            )?;
        }
    }

    let leg_y = panel_tops[1] + panel_h + 50.0;
    draw_legend(
        &area,
        cfg,
        &rows,
        &codecs,
        width as f64 / 2.0 - 200.0,
        leg_y,
        2,
    )?;
    let rows = codecs.len().div_ceil(2);
    draw_segment_legend(
        &area,
        width as f64 / 2.0,
        leg_y + rows as f64 * LEGEND_ROW_H + 18.0,
    )?;
    area.present()?;
    drop(area);
    finish_svg(&path, width, height)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn draw_dict2k(cfg: &Config, out_dir: &Path) -> Result<(), Box<dyn Error>> {
    let rows = main_rows(cfg);
    let codecs = select_codecs(&rows, DICT_CODEC_ORDER);
    if codecs.is_empty() {
        return Err("dict2k: no dict cache rows. Run `cargo run --release --example lz4rip_bench -- --dict-silesia` first.".into());
    }
    require_silesia_rows(&rows, &codecs, "dict2k")?;

    let mut data = BTreeMap::new();
    for codec in &codecs {
        let subset = rows
            .iter()
            .filter(|r| r.codec == *codec)
            .cloned()
            .collect::<Vec<_>>();
        if let Some(parts) = aggregate_pipeline(&subset) {
            data.insert((*codec).to_string(), parts);
        }
    }

    let width = 520;
    let height = 360;
    let x_left = 70.0;
    let x_right = 490.0;
    let p_top = if cfg.hw_label.is_some() { 62.0 } else { 45.0 };
    let p_bot = 240.0;
    let plot_w = x_right - x_left;
    let y_max = data.values().map(|(a, b, c)| a + b + c).fold(0.0, f64::max) * 1.15;

    let path = output_path(out_dir, "dict2k.svg");
    let area = root(&path, width, height)?;
    chart_header(
        &area,
        width,
        "12-file Silesia + Dict 2K: Pipeline @1 GB/s (lower is better)",
        cfg.hw_label.as_deref(),
        22,
    )?;
    vtext(
        &area,
        "seconds / GB",
        22,
        px((p_top + p_bot) / 2.0),
        11,
        TEXT,
    )?;
    draw_y_grid(&area, x_left, x_right, p_top, p_bot, y_max, true)?;

    let bar_w = plot_w * 0.24;
    let gap = plot_w * 0.1;
    let total = codecs.len() as f64 * bar_w + (codecs.len() - 1) as f64 * gap;
    let start_x = x_left + (plot_w - total) / 2.0;
    for (ci, codec) in codecs.iter().enumerate() {
        let Some(parts) = data.get(*codec) else {
            continue;
        };
        let Some(style) = cfg.style(codec) else {
            continue;
        };
        let x = start_x + ci as f64 * (bar_w + gap);
        draw_stack(&area, x, bar_w, p_top, p_bot, y_max, *parts, style)?;
        text(
            &area,
            codec_label(style.label, &rows, codec),
            px(x + bar_w / 2.0),
            px(p_bot + 18.0),
            10,
            TEXT,
            HPos::Center,
            true,
        )?;
    }

    draw_segment_legend(&area, width as f64 / 2.0, p_bot + 58.0)?;
    text(
        &area,
        "2 KB dictionary trained from 1 KB slices of each Silesia file",
        px(width as f64 / 2.0),
        px(height as f64 - 18.0),
        9,
        FAINT,
        HPos::Center,
        false,
    )?;
    area.present()?;
    drop(area);
    finish_svg(&path, width, height)?;
    println!("wrote {}", path.display());
    Ok(())
}

struct SweepPanel {
    title: &'static str,
    axis: &'static str,
    value: fn(&BenchRow) -> Option<f64>,
    format_tick: fn(f64) -> String,
    shared_y_scale: bool,
}

fn draw_sweep(cfg: &Config, out_dir: &Path, chart: &SweepChart) -> Result<(), Box<dyn Error>> {
    let mut rows = load_cache_dir(&cache_dir(cfg).join(chart.cache));
    let codecs = select_codecs(&rows, chart.codecs);
    if codecs.is_empty() {
        return Err(format!(
            "{}: no cache rows. Run `{}` first.",
            chart.file, chart.bench
        )
        .into());
    }
    if let Some(r) = &chart.reference {
        r.add_rows(&mut rows, &cache_dir(cfg));
    }
    let reference = chart.reference.as_ref().map(Reference::style);
    let reference_key = reference
        .as_ref()
        .map(|r| r.key)
        .filter(|key| rows.iter().any(|r| r.codec == *key));
    // The reference first, so the compared codecs draw over it.
    let lines = reference_key
        .into_iter()
        .chain(codecs.iter().copied())
        .collect::<Vec<_>>();

    let mut grouped: BTreeMap<(String, usize), Vec<BenchRow>> = BTreeMap::new();
    for row in &rows {
        if lines.iter().any(|c| row.codec == *c) {
            grouped
                .entry((row.codec.clone(), row.input_size))
                .or_default()
                .push(row.clone());
        }
    }
    let sizes = SWEEP_SIZES
        .iter()
        .copied()
        .filter(|size| {
            codecs
                .iter()
                .any(|codec| grouped.contains_key(&((*codec).to_string(), *size)))
        })
        .collect::<Vec<_>>();
    if sizes.len() < 2 {
        return Err("sweep: not enough size points in cache".into());
    }

    let mut seen = BTreeSet::new();
    let legend_codecs = codecs
        .iter()
        .map(|codec| sweep_base_codec(codec))
        .filter(|codec| seen.insert(*codec))
        .chain(reference_key)
        .collect::<Vec<_>>();
    let panels = [
        SweepPanel {
            title: "Compress",
            axis: "throughput",
            value: |r| (r.compress_ns > 0.0).then(|| r.input_size as f64 / r.compress_ns * 1000.0),
            format_tick: fmt_throughput,
            shared_y_scale: false,
        },
        SweepPanel {
            title: "Roundtrip (compress + decompress)",
            axis: "throughput",
            value: |r| {
                let ns = r.compress_ns + r.decompress_ns;
                (ns > 0.0).then(|| r.input_size as f64 / ns * 1000.0)
            },
            format_tick: fmt_throughput,
            shared_y_scale: false,
        },
        SweepPanel {
            title: "Compression ratio",
            axis: "ratio (input / compressed)",
            value: |r| {
                (r.compressed_size > 0).then(|| r.input_size as f64 / r.compressed_size as f64)
            },
            format_tick: |v| format!("{v}×"),
            shared_y_scale: true,
        },
    ];
    let groups = [
        ("Compressible", COMPRESSIBLE),
        ("Incompressible", INCOMPRESSIBLE),
    ];
    let width = 850;
    let legend_rows = legend_codecs.len().div_ceil(SWEEP_LEGEND_COLS);
    let margin_l = 80.0;
    let margin_r = 25.0;
    let margin_top = if cfg.hw_label.is_some() { 62.0 } else { 43.0 };
    let panel_gap = 75.0;
    let panel_h = 200.0;
    let column_gap = 90.0;
    let panel_top = margin_top + 50.0;
    let total_h = panels.len() as f64 * panel_h + (panels.len() - 1) as f64 * panel_gap;
    let plot_bottom = panel_top + total_h;
    let height = (plot_bottom + 110.0 + (legend_rows - 1) as f64 * LEGEND_ROW_H) as u32;
    let plot_w = (width as f64 - margin_l - margin_r - column_gap) / groups.len() as f64;

    let path = output_path(out_dir, chart.file);
    let area = root(&path, width, height)?;
    chart_header(&area, width, chart.title, cfg.hw_label.as_deref(), 22)?;
    for (gi, (group, files)) in groups.iter().enumerate() {
        let x_left = margin_l + gi as f64 * (plot_w + column_gap);
        text(
            &area,
            format!("{group} ({} files)", files.len()),
            px(x_left + plot_w / 2.0),
            px(panel_top - 40.0),
            13,
            TEXT,
            HPos::Center,
            true,
        )?;
        text(
            &area,
            "input slice size",
            px(x_left + plot_w / 2.0),
            px(plot_bottom + 32.0),
            11,
            TEXT,
            HPos::Center,
            true,
        )?;
    }
    for (i, panel) in panels.iter().enumerate() {
        let metrics = groups.map(|(_, files)| {
            grouped
                .iter()
                .filter_map(|(key, rows)| {
                    let value = geomean(
                        rows.iter()
                            .filter(|r| {
                                r.input
                                    .rsplit_once('_')
                                    .is_some_and(|(file, _)| files.contains(&file))
                            })
                            .filter_map(panel.value),
                    )?;
                    Some((key.clone(), value))
                })
                .collect::<BTreeMap<_, _>>()
        });
        for (gi, group_metrics) in metrics.iter().enumerate() {
            let value_max = if panel.shared_y_scale {
                metrics
                    .iter()
                    .flat_map(|group| group.values())
                    .copied()
                    .fold(0.0, f64::max)
            } else {
                group_metrics.values().copied().fold(0.0, f64::max)
            } * 1.15;
            draw_sweep_panel(
                cfg,
                reference.as_ref(),
                &area,
                group_metrics,
                &lines,
                &sizes,
                panel_top + i as f64 * (panel_h + panel_gap),
                panel_h,
                margin_l + gi as f64 * (plot_w + column_gap),
                plot_w,
                panel,
                value_max,
                chart.dict_styles,
            )?;
        }
    }

    draw_sweep_legend(
        &area,
        cfg,
        chart.reference.as_ref(),
        &rows,
        &legend_codecs,
        margin_l,
        plot_bottom + 56.0,
        chart.dict_styles,
    )?;
    area.present()?;
    drop(area);
    finish_svg(&path, width, height)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn draw_structured(cfg: &Config, out_dir: &Path, dict: bool) -> Result<(), Box<dyn Error>> {
    let rows = load_cache_dir(&cache_dir(cfg).join("structured"));
    let order = if dict {
        STRUCTURED_DICT_CODEC_ORDER
    } else {
        STRUCTURED_CODEC_ORDER
    };
    let codecs = select_codecs(&rows, order);
    if codecs.is_empty() {
        let cmd = if dict {
            "--structured-dict"
        } else {
            "--structured"
        };
        return Err(format!(
            "structured: no cache rows. Run `cargo run --release --example lz4rip_bench -- {cmd}` first."
        )
        .into());
    }

    let mut grouped: BTreeMap<(usize, String), Vec<BenchRow>> = BTreeMap::new();
    for row in &rows {
        if codecs.iter().any(|c| row.codec == *c) && STRUCTURED_SIZES.contains(&row.input_size) {
            grouped
                .entry((row.input_size, row.codec.clone()))
                .or_default()
                .push(row.clone());
        }
    }
    let sizes = STRUCTURED_SIZES
        .iter()
        .copied()
        .filter(|size| {
            codecs
                .iter()
                .any(|codec| grouped.contains_key(&(*size, (*codec).to_string())))
        })
        .collect::<Vec<_>>();
    if sizes.is_empty() {
        return Err("structured: no Silesia slice rows in cache".into());
    }

    let mut stacks = BTreeMap::new();
    let mut y_max: f64 = 0.0;
    for size in &sizes {
        for codec in &codecs {
            if let Some(rows) = grouped.get(&(*size, (*codec).to_string()))
                && let Some(parts) = aggregate_pipeline(rows)
            {
                y_max = y_max.max(parts.0 + parts.1 + parts.2);
                stacks.insert((*size, (*codec).to_string()), parts);
            }
        }
    }
    y_max *= 1.1;

    let width = 850;
    let height = 510;
    let x_left = 55.0;
    let x_right = 830.0;
    let p_top = if cfg.hw_label.is_some() { 62.0 } else { 45.0 };
    let p_bot = p_top + 340.0;
    let plot_w = x_right - x_left;
    let file_name = if dict { "dict2k.svg" } else { "no_dict.svg" };
    let path = output_path(out_dir, file_name);
    let area = root(&path, width, height)?;
    let title = if dict {
        "12-file Silesia Slices + Dict 2K"
    } else {
        "12-file Silesia Slices: Compressor Reuse"
    };
    chart_header(
        &area,
        width,
        &format!("{title}: Pipeline @1 GB/s (lower is better)"),
        cfg.hw_label.as_deref(),
        22,
    )?;
    vtext(
        &area,
        "seconds / GB",
        22,
        px((p_top + p_bot) / 2.0),
        11,
        TEXT,
    )?;
    draw_y_grid(&area, x_left, x_right, p_top, p_bot, y_max, false)?;

    let group_w = plot_w / sizes.len() as f64;
    let n_slots = 4.0;
    let bar_w = group_w * 0.75 / n_slots;
    let gap = group_w * 0.25;
    for (gi, size) in sizes.iter().enumerate() {
        let group_x = x_left + gi as f64 * group_w + gap / 2.0;
        for codec in &codecs {
            let slot = slot_for(codec);
            let Some(parts) = stacks.get(&(*size, (*codec).to_string())) else {
                continue;
            };
            let Some(style) = cfg.style(codec) else {
                continue;
            };
            draw_stack(
                &area,
                group_x + slot as f64 * bar_w,
                bar_w,
                p_top,
                p_bot,
                y_max,
                *parts,
                style,
            )?;
        }
        text(
            &area,
            fmt_size(*size),
            px(group_x + n_slots * bar_w / 2.0),
            px(p_bot + 18.0),
            10,
            TEXT,
            HPos::Center,
            true,
        )?;
    }

    let leg_y = p_bot + 42.0;
    draw_legend(
        &area,
        cfg,
        &rows,
        &codecs,
        width as f64 / 2.0 - 200.0,
        leg_y,
        2,
    )?;
    let rows = codecs.len().div_ceil(2);
    draw_segment_legend(
        &area,
        width as f64 / 2.0,
        leg_y + rows as f64 * LEGEND_ROW_H + 18.0,
    )?;
    area.present()?;
    drop(area);
    finish_svg(&path, width, height)?;
    println!("wrote {}", path.display());
    Ok(())
}

/// Throughput against input size on leading slices of four Silesia files:
/// `small_encode.svg` or `small_decode.svg`.
fn draw_small(cfg: &Config, out_dir: &Path, decode: bool) -> Result<(), Box<dyn Error>> {
    let rows = load_cache_dir(&cache_dir(cfg).join("small"));
    let sizes = SMALL_SIZES;
    let (order, file, what) = if decode {
        (SMALL_DECODE_CODEC_ORDER, "small_decode.svg", "Decode")
    } else {
        (SMALL_ENCODE_CODEC_ORDER, "small_encode.svg", "Encode")
    };
    let codecs = select_codecs(&rows, order);
    if codecs.is_empty() {
        return Err(
            "small: no cache rows. Run `cargo run --release --example lz4rip_bench -- --small` first."
                .into(),
        );
    }
    let mbs = |row: &BenchRow| {
        let ns = if decode {
            row.decompress_ns
        } else {
            row.compress_ns
        };
        (ns > 0.0).then(|| row.input_size as f64 / ns * 1000.0)
    };
    let value = |codec: &str, prefix: &str, size: usize| {
        let name = format!("{prefix}_{size}");
        rows.iter()
            .rev()
            .find(|r| r.codec == codec && r.input == name)
            .and_then(mbs)
    };
    // Decode of each codec's own output, drawn thin next to its C lz4 line.
    let own_codec = |codec: &str| (decode && codec != "C lz4").then(|| format!("{codec} (own)"));

    let width = 830;
    let panel_w = 700.0;
    let panel_h = 220.0;
    let top = if cfg.hw_label.is_some() { 66.0 } else { 48.0 };
    let left = 90.0;
    let gap = 50.0;
    let n = SMALL_PREFIXES.len() as f64;
    let total_h = n * panel_h + (n - 1.0) * gap;
    let height = (top + total_h + if decode { 134.0 } else { 110.0 }) as u32;
    let path = output_path(out_dir, file);
    let area = root(&path, width, height)?;
    chart_header(
        &area,
        width,
        &if decode {
            "Decode Throughput vs Input Size (64 distinct Silesia slices, C lz4 blocks)".to_string()
        } else {
            "Encode Throughput vs Input Size (64 distinct Silesia slices, no dictionary)"
                .to_string()
        },
        cfg.hw_label.as_deref(),
        18,
    )?;

    let x_min = (sizes[0] as f64 / 1.25).log10();
    let x_max = (*sizes.last().unwrap() as f64 * 1.25).log10();
    for (pi, prefix) in SMALL_PREFIXES.iter().enumerate() {
        let p_top = top + pi as f64 * (panel_h + gap);
        let p_bot = p_top + panel_h;
        let x_right = left + panel_w;
        let values = codecs
            .iter()
            .flat_map(|c| [Some(c.to_string()), own_codec(c)])
            .flatten()
            .flat_map(|c| sizes.iter().filter_map(move |&s| value(&c, prefix, s)))
            .collect::<Vec<_>>();
        if values.is_empty() {
            continue;
        }
        let y_min = values.iter().copied().fold(f64::INFINITY, f64::min) / 1.15;
        let y_max = values.iter().copied().fold(0.0, f64::max) * 1.15;
        let map_x =
            |size: usize| left + ((size as f64).log10() - x_min) / (x_max - x_min) * panel_w;
        let map_y = |v: f64| {
            p_bot - (v.log10() - y_min.log10()) / (y_max.log10() - y_min.log10()) * panel_h
        };

        text(
            &area,
            *prefix,
            px((left + x_right) / 2.0),
            px(p_top - 12.0),
            12,
            TEXT,
            HPos::Center,
            true,
        )?;
        line(&area, left, p_bot, x_right, p_bot, AXIS, 2)?;
        for &size in sizes {
            let x = map_x(size);
            line(&area, x, p_top, x, p_bot, GRID, 1)?;
            text(
                &area,
                fmt_size(size),
                px(x),
                px(p_bot + 16.0),
                9,
                MUTED,
                HPos::Center,
                false,
            )?;
        }
        for tick in log_ticks(y_min, y_max) {
            let y = map_y(tick);
            if p_top + 5.0 < y && y < p_bot - 5.0 {
                line(&area, left, y, x_right, y, GRID, 1)?;
                text(
                    &area,
                    format!("{tick:.0}"),
                    px(left - 8.0),
                    px(y),
                    9,
                    MUTED,
                    HPos::Right,
                    false,
                )?;
            }
        }
        for codec in &codecs {
            let Some(style) = cfg.style(codec) else {
                continue;
            };
            let pts = sizes
                .iter()
                .filter_map(|&s| value(codec, prefix, s).map(|v| (map_x(s), map_y(v))))
                .collect::<Vec<_>>();
            polyline(&area, &pts, style.color, 2, 1.0, false)?;
            for (x, y) in pts {
                dot(&area, x, y, 3, style.color)?;
            }
            if let Some(own) = own_codec(codec) {
                let pts = sizes
                    .iter()
                    .filter_map(|&s| value(&own, prefix, s).map(|v| (map_x(s), map_y(v))))
                    .collect::<Vec<_>>();
                polyline(&area, &pts, style.color, 1, 0.6, false)?;
            }
        }
    }
    vtext(
        &area,
        &format!("{} MB/s (log scale)", what.to_lowercase()),
        20,
        px(top + total_h / 2.0),
        11,
        TEXT,
    )?;
    draw_legend(
        &area,
        cfg,
        &rows,
        &codecs,
        left + 40.0,
        top + total_h + 50.0,
        2,
    )?;
    if decode {
        text(
            &area,
            "thick = decoding C lz4's blocks, thin = decoding its own output",
            px(width as f64 / 2.0),
            px(height as f64 - 14.0),
            10,
            MUTED,
            HPos::Center,
            false,
        )?;
    }
    area.present()?;
    drop(area);
    finish_svg(&path, width, height)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn draw_sweep_panel(
    cfg: &Config,
    reference: Option<&CodecStyle>,
    area: &Area<'_>,
    metrics: &BTreeMap<(String, usize), f64>,
    codecs: &[&str],
    sizes: &[usize],
    panel_top: f64,
    panel_h: f64,
    margin_l: f64,
    plot_w: f64,
    panel: &SweepPanel,
    value_max: f64,
    dict_styles: bool,
) -> Result<(), Box<dyn Error>> {
    let y_bot = panel_top + panel_h;
    let x_right = margin_l + plot_w;
    if metrics.is_empty() {
        return Ok(());
    }

    let log_min = (sizes[0] as f64).log10();
    let log_max = (*sizes.last().unwrap() as f64).log10();
    let x_pos =
        |size: usize| margin_l + ((size as f64).log10() - log_min) / (log_max - log_min) * plot_w;
    let mut step = nice_step(value_max, 5);
    if value_max / step <= 3.0 {
        // The jump from a 2 to a 5 step leaves too few ticks. Allow more lines.
        step = nice_step(value_max, 7);
    }
    let tick_count = (value_max / step).ceil() as usize;
    let y_max = tick_count as f64 * step;
    let y_pos = |v: f64| y_bot - v / y_max * panel_h;

    text(
        area,
        panel.title,
        px(margin_l + plot_w / 2.0),
        px(panel_top - 13.0),
        12,
        TEXT,
        HPos::Center,
        true,
    )?;
    vtext(
        area,
        panel.axis,
        px(margin_l - 55.0),
        px(panel_top + panel_h / 2.0),
        10,
        TEXT,
    )?;
    line(area, margin_l, y_bot, x_right, y_bot, AXIS, 2)?;
    line(area, margin_l, panel_top, margin_l, y_bot, AXIS, 1)?;
    line(area, x_right, panel_top, x_right, y_bot, AXIS, 1)?;

    for size in sizes {
        let xx = x_pos(*size);
        line(area, xx, y_bot, xx, y_bot + 4.0, FAINT, 1)?;
        text(
            area,
            fmt_size(*size),
            px(xx),
            px(y_bot + 18.0),
            9,
            MUTED,
            HPos::Center,
            false,
        )?;
    }

    for i in 0..=tick_count {
        let tick = i as f64 * step;
        let yy = y_pos(tick);
        if yy < panel_top || yy > y_bot {
            continue;
        }
        line(area, margin_l, yy, x_right, yy, GRID, 1)?;
        text(
            area,
            (panel.format_tick)(tick),
            px(margin_l - 7.0),
            px(yy),
            9,
            MUTED,
            HPos::Right,
            false,
        )?;
    }
    for codec in codecs {
        let base = sweep_base_codec(codec);
        let Some(style) = chart_style(cfg, reference, base) else {
            continue;
        };
        let is_reference = reference.is_some_and(|r| r.key == *codec);
        let solid = !is_reference && (!dict_styles || base != *codec);
        let mut points = Vec::new();
        for size in sizes {
            if let Some(value) = metrics.get(&((*codec).to_string(), *size)) {
                points.push((x_pos(*size), y_pos(*value)));
            }
        }
        polyline(area, &points, style.color, 2, 1.0, !solid)?;
        if solid {
            for (x, y) in points {
                dot(area, x, y, 3, style.color)?;
            }
        }
    }
    Ok(())
}

fn aggregate_pipeline(rows: &[BenchRow]) -> Option<(f64, f64, f64)> {
    let total_input: usize = rows.iter().map(|r| r.input_size).sum();
    if total_input == 0 {
        return None;
    }
    let total_compressed: usize = rows.iter().map(|r| r.compressed_size).sum();
    let total_compress_ns: f64 = rows.iter().map(|r| r.compress_ns).sum();
    let total_decompress_ns: f64 = rows.iter().map(|r| r.decompress_ns).sum();
    let per_gb = 1e9 / total_input as f64;
    Some((
        total_compress_ns / 1e9 * per_gb,
        (total_compressed as f64 / total_input as f64) * (1e9 / TRANSFER_RATE),
        total_decompress_ns / 1e9 * per_gb,
    ))
}

fn compute_pipeline(row: &BenchRow) -> (f64, f64, f64) {
    let per_gb = 1e9 / row.input_size as f64;
    (
        row.compress_ns / 1e9 * per_gb,
        (row.compressed_size as f64 / row.input_size as f64) * (1e9 / TRANSFER_RATE),
        row.decompress_ns / 1e9 * per_gb,
    )
}

fn slot_for(codec: &str) -> usize {
    match codec {
        "C lz4" | "C lz4 (dict 2K)" => 0,
        "lz4rip" | "lz4rip (dict 2K)" => 1,
        "lz4_flex unsafe" => 2,
        "lz4_flex" => 3,
        _ => 0,
    }
}

fn geomean(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut n = 0usize;
    let mut sum = 0.0;
    for v in values {
        if v <= 0.0 {
            continue;
        }
        n += 1;
        sum += v.ln();
    }
    (n > 0).then(|| (sum / n as f64).exp())
}

fn output_path(out_dir: &Path, name: &str) -> PathBuf {
    out_dir.join(name)
}

type Area<'a> = DrawingArea<SVGBackend<'a>, Shift>;

fn root(path: &Path, width: u32, height: u32) -> Result<Area<'_>, Box<dyn Error>> {
    let area = SVGBackend::new(path, (width, height)).into_drawing_area();
    area.fill(&BG)?;
    Ok(area)
}

fn finish_svg(path: &Path, width: u32, height: u32) -> Result<(), Box<dyn Error>> {
    let mut svg = std::fs::read_to_string(path)?;
    svg = svg.replacen(
        &format!("<svg width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\""),
        &format!("<svg viewBox=\"0 0 {width} {height}\""),
        1,
    );
    svg = svg.replacen(
        "xmlns=\"http://www.w3.org/2000/svg\"",
        "xmlns=\"http://www.w3.org/2000/svg\" font-family=\"system-ui, -apple-system, sans-serif\"",
        1,
    );
    svg = svg.replace(
        "unsafe",
        &format!("<tspan fill=\"{UNSAFE}\">unsafe</tspan>"),
    );
    std::fs::write(path, svg)?;
    Ok(())
}

fn text(
    area: &Area<'_>,
    s: impl Into<String>,
    x: i32,
    y: i32,
    size: u32,
    color: RGBColor,
    hpos: HPos,
    bold: bool,
) -> Result<(), Box<dyn Error>> {
    let mut font = ("sans-serif", size + FONT_BUMP).into_font();
    if bold {
        font = font.style(FontStyle::Bold);
    }
    let style = TextStyle::from(font)
        .color(&color)
        .pos(Pos::new(hpos, VPos::Center));
    area.draw(&Text::new(s.into(), (x, y), style))?;
    Ok(())
}

fn vtext(
    area: &Area<'_>,
    s: &str,
    x: i32,
    y: i32,
    size: u32,
    color: RGBColor,
) -> Result<(), Box<dyn Error>> {
    let font = ("sans-serif", size + FONT_BUMP)
        .into_font()
        .style(FontStyle::Bold)
        .transform(FontTransform::Rotate270);
    let style = TextStyle::from(font)
        .color(&color)
        .pos(Pos::new(HPos::Center, VPos::Center));
    area.draw(&Text::new(s.to_string(), (x, y), style))?;
    Ok(())
}

fn rect(
    area: &Area<'_>,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    color: RGBColor,
) -> Result<(), Box<dyn Error>> {
    area.draw(&Rectangle::new(
        [(px(x1), px(y1)), (px(x2), px(y2))],
        ShapeStyle::from(&color).filled(),
    ))?;
    Ok(())
}

fn line(
    area: &Area<'_>,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    color: RGBColor,
    width: u32,
) -> Result<(), Box<dyn Error>> {
    area.draw(&PathElement::new(
        vec![(px(x1), px(y1)), (px(x2), px(y2))],
        color.stroke_width(width),
    ))?;
    Ok(())
}

fn polyline(
    area: &Area<'_>,
    points: &[(f64, f64)],
    color: RGBColor,
    width: u32,
    alpha: f64,
    dashed: bool,
) -> Result<(), Box<dyn Error>> {
    if points.len() < 2 {
        return Ok(());
    }
    if dashed {
        for pair in points.windows(2) {
            dashed_line(area, pair[0], pair[1], color, width)?;
        }
    } else {
        area.draw(&PathElement::new(
            points
                .iter()
                .map(|&(x, y)| (px(x), px(y)))
                .collect::<Vec<_>>(),
            color.mix(alpha).stroke_width(width),
        ))?;
    }
    Ok(())
}

fn dashed_line(
    area: &Area<'_>,
    a: (f64, f64),
    b: (f64, f64),
    color: RGBColor,
    width: u32,
) -> Result<(), Box<dyn Error>> {
    let dx = b.0 - a.0;
    let dy = b.1 - a.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len == 0.0 {
        return Ok(());
    }
    let dash = 5.0;
    let gap = 4.0;
    let mut pos = 0.0;
    while pos < len {
        let end = (pos + dash).min(len);
        let t1 = pos / len;
        let t2 = end / len;
        line(
            area,
            a.0 + dx * t1,
            a.1 + dy * t1,
            a.0 + dx * t2,
            a.1 + dy * t2,
            color,
            width,
        )?;
        pos += dash + gap;
    }
    Ok(())
}

fn dot(area: &Area<'_>, x: f64, y: f64, r: i32, color: RGBColor) -> Result<(), Box<dyn Error>> {
    area.draw(&Circle::new(
        (px(x), px(y)),
        r,
        ShapeStyle::from(&color).filled(),
    ))?;
    Ok(())
}

fn draw_stack(
    area: &Area<'_>,
    x: f64,
    width: f64,
    p_top: f64,
    p_bot: f64,
    y_max: f64,
    parts: (f64, f64, f64),
    style: &CodecStyle,
) -> Result<(), Box<dyn Error>> {
    let (comp, transfer, decomp) = parts;
    let map_y = |v: f64| p_bot - (v / y_max) * (p_bot - p_top);
    rect(area, x, map_y(comp), x + width, p_bot, style.color)?;
    rect(
        area,
        x,
        map_y(comp + transfer),
        x + width,
        map_y(comp),
        style.dim,
    )?;
    rect(
        area,
        x,
        map_y(comp + transfer + decomp),
        x + width,
        map_y(comp + transfer),
        style.color,
    )?;
    Ok(())
}

fn draw_y_grid(
    area: &Area<'_>,
    x_left: f64,
    x_right: f64,
    p_top: f64,
    p_bot: f64,
    y_max: f64,
    one_decimal: bool,
) -> Result<(), Box<dyn Error>> {
    let map_y = |v: f64| p_bot - (v / y_max) * (p_bot - p_top);
    let step = nice_step(y_max, 5);
    // A step below 1 needs decimals, or 0.5 and 1.5 print as 0 and 2.
    let step_decimals = if step < 1.0 {
        (-step.log10().floor()) as usize
    } else {
        0
    };
    let decimals = step_decimals.max(usize::from(one_decimal));
    let mut v = step;
    while v <= y_max {
        let yy = map_y(v);
        line(area, x_left, yy, x_right, yy, GRID, 1)?;
        let label = format!("{v:.decimals$}");
        text(
            area,
            label,
            px(x_left - 8.0),
            px(yy),
            10,
            MUTED,
            HPos::Right,
            false,
        )?;
        v += step;
    }
    line(area, x_left, p_bot, x_right, p_bot, AXIS, 2)?;
    Ok(())
}

fn chart_header(
    area: &Area<'_>,
    width: u32,
    title: &str,
    hw: Option<&str>,
    y: i32,
) -> Result<(), Box<dyn Error>> {
    let mid = (width / 2) as i32;
    text(area, title, mid, y, 14, TEXT, HPos::Center, true)?;
    if let Some(hw) = hw {
        text(
            area,
            hw,
            mid,
            y + HEADER_SUBTITLE_OFFSET,
            10,
            MUTED,
            HPos::Center,
            false,
        )?;
    }
    Ok(())
}

fn draw_legend(
    area: &Area<'_>,
    cfg: &Config,
    data: &[BenchRow],
    items: &[&str],
    x: f64,
    y: f64,
    columns: usize,
) -> Result<(), Box<dyn Error>> {
    let rows = items.len().div_ceil(columns);
    for (i, key) in items.iter().enumerate() {
        let col = i / rows;
        let row = i % rows;
        let Some(style) = cfg.style(key) else {
            continue;
        };
        let lx = x + col as f64 * 230.0;
        let ly = y + row as f64 * LEGEND_ROW_H;
        rect(area, lx, ly - 6.0, lx + 12.0, ly + 6.0, style.color)?;
        text(
            area,
            codec_label(style.label, data, key),
            px(lx + 18.0),
            px(ly),
            10,
            TEXT,
            HPos::Left,
            false,
        )?;
    }
    Ok(())
}

fn draw_segment_legend(area: &Area<'_>, mid_x: f64, y: f64) -> Result<(), Box<dyn Error>> {
    text(
        area,
        "bright = compress + decompress",
        px(mid_x - 210.0),
        px(y),
        9,
        TEXT,
        HPos::Left,
        false,
    )?;
    text(
        area,
        "dim = transfer @1 GB/s",
        px(mid_x + 30.0),
        px(y),
        9,
        MUTED,
        HPos::Left,
        false,
    )?;
    Ok(())
}

fn draw_sweep_legend(
    area: &Area<'_>,
    cfg: &Config,
    reference: Option<&Reference>,
    data: &[BenchRow],
    codecs: &[&str],
    x: f64,
    y: f64,
    dict_styles: bool,
) -> Result<(), Box<dyn Error>> {
    let reference_style = reference.map(Reference::style);
    let label = |codec: &str| match reference {
        Some(r) if r.codec == codec => r.label.to_string(),
        _ => codec_label(sweep_label(codec), data, codec),
    };
    // About 5.5 px per character at size 10, plus the swatch and a gap.
    let longest = codecs.iter().map(|c| label(c).len()).max().unwrap_or(0);
    let col_w = (longest as f64 * 5.5 + 30.0).max(175.0);
    for (i, codec) in codecs.iter().enumerate() {
        let Some(style) = chart_style(cfg, reference_style.as_ref(), codec) else {
            continue;
        };
        let lx = x + (i % SWEEP_LEGEND_COLS) as f64 * col_w;
        let ly = y + (i / SWEEP_LEGEND_COLS) as f64 * LEGEND_ROW_H;
        if reference.is_some_and(|r| r.codec == *codec) {
            dashed_line(area, (lx - 2.0, ly), (lx + 14.0, ly), style.color, 2)?;
        } else {
            rect(area, lx, ly - 6.0, lx + 12.0, ly + 6.0, style.color)?;
        }
        text(
            area,
            label(codec),
            px(lx + 18.0),
            px(ly),
            10,
            TEXT,
            HPos::Left,
            false,
        )?;
    }
    if !dict_styles {
        return Ok(());
    }
    let style_y = y + codecs.len().div_ceil(SWEEP_LEGEND_COLS) as f64 * LEGEND_ROW_H + 4.0;
    line(area, x, style_y, x + 20.0, style_y, MUTED, 2)?;
    dot(area, x + 10.0, style_y, 3, MUTED)?;
    text(
        area,
        "solid = with 2 KiB dictionary",
        px(x + 26.0),
        px(style_y),
        9,
        MUTED,
        HPos::Left,
        false,
    )?;
    dashed_line(area, (x + 250.0, style_y), (x + 270.0, style_y), MUTED, 2)?;
    text(
        area,
        "dashed = no dictionary",
        px(x + 276.0),
        px(style_y),
        9,
        MUTED,
        HPos::Left,
        false,
    )?;
    Ok(())
}

fn px(v: f64) -> i32 {
    v.round() as i32
}

fn nice_step(max_val: f64, target_lines: usize) -> f64 {
    if max_val <= 0.0 {
        return 1.0;
    }
    let raw = max_val / target_lines as f64;
    let mag = 10.0_f64.powf(raw.max(1e-9).log10().floor());
    for s in [1.0, 2.0, 5.0, 10.0] {
        let step = s * mag;
        if max_val / step <= target_lines as f64 + 1.0 {
            return step;
        }
    }
    mag * 10.0
}

/// Log-axis ticks at 1, 2 and 5 per decade. A range too narrow for three of
/// those gets a tick at every multiple instead.
fn log_ticks(min_val: f64, max_val: f64) -> Vec<f64> {
    let ticks = log_ticks_at(min_val, max_val, &[1.0, 2.0, 5.0]);
    if ticks.len() >= 3 {
        return ticks;
    }
    log_ticks_at(
        min_val,
        max_val,
        &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0],
    )
}

fn log_ticks_at(min_val: f64, max_val: f64, mults: &[f64]) -> Vec<f64> {
    let lo = min_val.log10().floor() as i32;
    let hi = max_val.log10().ceil() as i32;
    let mut ticks = Vec::new();
    for exp in lo..=hi {
        for &mult in mults {
            let tick = mult * 10.0_f64.powi(exp);
            if min_val <= tick && tick <= max_val {
                ticks.push(tick);
            }
        }
    }
    ticks
}

fn human_size(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1} MB", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.0} KB", n as f64 / 1_000.0)
    } else {
        format!("{n} B")
    }
}

fn fmt_size(n: usize) -> String {
    if n >= 1_048_576 {
        format!("{}M", n / 1_048_576)
    } else if n >= 1024 {
        format!("{}K", n / 1024)
    } else {
        n.to_string()
    }
}

fn fmt_throughput(v: f64) -> String {
    if v >= 1e3 {
        format!("{} GB/s", v / 1e3)
    } else {
        format!("{v:.0} MB/s")
    }
}

fn sweep_base_codec(codec: &str) -> &str {
    codec.strip_suffix(" (dict)").unwrap_or(codec)
}

fn sweep_label(codec: &str) -> &'static str {
    match codec {
        "C lz4" => "lz4 (C, unsafe)",
        "lz4rip" => "lz4rip",
        "lz4_flex unsafe" => "lz4_flex (unsafe)",
        "lz4_flex" => "lz4_flex (safe)",
        "C lz4 HC 2" => "lz4 HC level 2 (C, unsafe)",
        "lz4rip ratio" => "lz4rip ratio",
        _ => "unknown",
    }
}
