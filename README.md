# lz4rip

Fast LZ4 compression for Rust with no `unsafe`. Slightly ahead of C lz4's encoding throughput.

Originally derived from [lz4_flex](https://github.com/PSeitz/lz4_flex).

## Why lz4rip

- **Encodes slightly faster than C lz4, with no `unsafe`.** Every crate is `#![forbid(unsafe_code)]`. See [SAFETY.md](https://github.com/paddor/lz4rip/blob/main/SAFETY.md).
- **8 KB hash tables, or smaller.** Half the L1d footprint of C lz4 and lz4_flex by default; the table size is a compile-time const generic, so constrained targets can drop to a 2 KB, 1 KB, or 512 B table.
- **Built-in dictionary training.** `DictTrainer` learns a dictionary from your data. No external tools needed.
- **Hot-loop friendly.** Epoch-based table reuse skips clearing between calls for small inputs.
- **`no_std` and no-alloc ready.** Block format works without `std` or even `alloc`. Hash tables live on the stack when `alloc` is off. Frame format requires `std`.
- **32-bit Linux.** `i686-unknown-linux-gnu` and
  `armv7-unknown-linux-gnueabihf` are tested in CI. Streams and frames are
  bounded by platform address-space limits.
- **WebAssembly.** Available as `@paddor/lz4rip` on [JSR](https://jsr.io/@paddor/lz4rip) and [npm](https://www.npmjs.com/package/@paddor/lz4rip). Block compress and decompress, dictionaries.

See [DESIGN.md](https://github.com/paddor/lz4rip/blob/main/DESIGN.md) for how it all works.

## Performance

lz4rip is tuned for transfer speed, not compression ratio. It skips over
non-matching data more aggressively than C lz4 and lz4_flex, which costs about
9% ratio on compressible data (2.18x vs 2.39x) but makes compression faster,
especially on incompressible input where the skip acceleration dominates.

If the format must stay LZ4 and ratio matters, use the [ratio
profile](#ratio-profile). On 512 KiB Silesia chunks its output is 7% smaller
than C lz4's, at 74% of its compression speed, and it compresses 1.6x as fast
as C lz4's HC level 2.

On Intel Skylake-family CPUs (Skylake through Comet Lake), build with the JCC
erratum mitigation:

```sh
RUSTFLAGS="-C llvm-args=-x86-branches-within-32B-boundaries" cargo build --release
```

On an i7-8700B this makes compression 16-26% faster on 2-64 KB inputs and
with a dictionary, and decompression up to 14% faster. Output does not change.
Other CPUs do not need it. C lz4 1.11 enables the same mitigation in its own
build.

Charts use the full 12-file Silesia corpus. The x86_64 charts build both
lz4rip and C lz4 with the JCC erratum mitigation (see `.cargo/config.toml`).

![LZ4 Pipeline Summary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/summary.svg)

<details>
<summary>x86_64 Silesia details (per-file, slice sweep, dictionary)</summary>

![LZ4 Pipeline Detail](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/pipeline.svg)
![LZ4 Size Sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/sweep.svg)
![LZ4 Dict 2K](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/dict2k.svg)
</details>

<details>
<summary>x86_64 Silesia slices, 256 B to 8 KiB (with and without dictionary)</summary>

![LZ4 Structured Dict 2K](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/structured/dict2k.svg)
![LZ4 Structured No Dict](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/structured/no_dict.svg)
</details>

<details>
<summary>x86_64 small inputs (Silesia slices from 512 B to 1 MiB, encode and decode)</summary>

![LZ4 Small Input Encode](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/small_encode.svg)
![LZ4 Small Input Decode](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/small_decode.svg)
</details>

<details>
<summary>AArch64 Silesia results (Apple M5, Debian 13 VM)</summary>

![Apple M5 pipeline summary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/summary.svg)
![Apple M5 per-file pipeline](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/pipeline.svg)
![Apple M5 slice size sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/sweep.svg)
![Apple M5 full files with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/dict2k.svg)
![Apple M5 small slices with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/structured/dict2k.svg)
![Apple M5 small slices without a dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/structured/no_dict.svg)
![Apple M5 small input compression](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/small_encode.svg)
![Apple M5 small input decompression](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/small_decode.svg)
</details>

## Block format

```rust
use lz4rip::block::{compress, decompress_into};

let input = b"Hello people, what's up?";
let compressed = compress(input);

let mut output = vec![0u8; input.len()];
let n = decompress_into(&compressed, &mut output).unwrap();
assert_eq!(&output[..n], input);
```

The `_into` variants write into a caller-provided buffer. The plain variants
allocate and require the `alloc` feature.

`decompress_append` appends to a `Vec`:

```rust
use lz4rip::block::{compress, decompress_append};

let input = b"Hello people, what's up?";
let compressed = compress(input);

let mut output = Vec::new();
let n = decompress_append(&compressed, &mut output, input.len()).unwrap();
assert_eq!(&output[..n], input);
```

Untrusted raw blocks can be validated without allocating or reconstructing the
decoded payload. Validation checks the complete block grammar, match offsets,
and exact decoded size. It does not validate application payload meaning.

```rust
use lz4rip::block::{compress, validate_block};

let input = b"record group";
let compressed = compress(input);
let validation = validate_block(&compressed, input.len()).unwrap();
assert_eq!(validation.decoded_len, input.len());
```

Use `validate_block_with_dict` when decompression will use an external
dictionary. Both validators work in `no_std` without `alloc`, and their memory
use does not depend on decoded size.

### No-alloc / embedded

All `_into` functions and the `CompressorRef`/`DictCompressorRef`/`DecompressorRef`
structs work without `alloc`. Hash tables are stack-allocated (8 KB per compress
call at the standard size).

On memory-constrained targets, pick a smaller hash table via the const-generic
form. `CompressorRefN::<N>` (no-dict) and `DictCompressorRefN::<N>` (dict) take an
entry count `N` (power of two, at least `MIN_ENTRIES` = 256). `CompressorRefN::<512>`
is a 2 KB table; `::<256>` is 1 KB. Smaller tables only trade compression ratio for
memory, never correctness. The standard `CompressorRef` / `DictCompressorRef` are
aliases at the default 8 KB size.

```rust
use lz4rip::block::{CompressorRefN, get_maximum_output_size};

// 2 KB no-dict hash table instead of the default 8 KB.
let mut comp = CompressorRefN::<512>::new();
let input = b"telemetry frame payload, repeated fields, repeated fields";
let mut out = [0u8; 128];
let n = comp.compress_into(input, &mut out).unwrap();
# assert!(n > 0);
```

**Recommended presets.** Measured ratio cost of shrinking the table (no-dict
across the corpus, dict over synthetic small messages):

| Workload | Preset | Footprint | Ratio cost |
|---|---|---|---|
| Dict + small messages (≤ ~1 KB) | `DictCompressorRefN::<256>` | 512 B/table | ~1% |
| Dict, with margin | `DictCompressorRefN::<512>` | 1 KB/table | ~0.5% |
| No-dict, messages ≤ ~1 KB | `CompressorRefN::<256>` | 1 KB | ~0% |
| No-dict, general small | `CompressorRefN::<512>` | 2 KB | small |

For small messages, the workload constrained targets actually compress, table
size is nearly free: a 2 KB dictionary fills only a few hundred hash buckets, so
even a 256-entry table covers the useful matches. The larger penalties (+20-30%
ratio) only appear on 34 KB+ inputs. Smaller tables are often slightly *faster*
too (less L1d pressure, cheaper clears).

**Landscape context.** LZ4 decompression needs no hash table at all, so
decode-only on tiny chips is a solved problem (ARM published a 42-instruction
Cortex-M0 decompressor). Compression is the bottleneck: C lz4 offers
`LZ4_MEMORY_USAGE` to shrink its table (down to 1 KB at `=10`), but it is a
global `#define` that rebuilds the library. No other Rust LZ4 crate exposes a
table-size knob. The const-generic approach here lets you monomorphize different
sizes in the same binary (e.g. 512 B for telemetry, 8 KB for bulk) with zero
runtime cost.

One-shot block compression works without `alloc`:

```rust
use lz4rip::block::{compress_into, decompress_into, get_maximum_output_size};

let input = b"Hello people, what's up?";
let mut compressed = [0u8; 256];
let n = compress_into(input, &mut compressed).unwrap();

let mut output = [0u8; 64];
let m = decompress_into(&compressed[..n], &mut output).unwrap();
assert_eq!(&output[..m], input);
```

One-shot dictionary compression is also available without `alloc`:

```rust
use lz4rip::block::{compress_into_with_dict, decompress_into_with_dict, get_maximum_output_size};

let dict = b"shared context bytes...";
let input = b"context bytes appear in messages";
let mut compressed = [0u8; 256];
let n = compress_into_with_dict(input, &mut compressed, dict).unwrap();

let mut output = [0u8; 64];
let m = decompress_into_with_dict(&compressed[..n], &mut output, dict).unwrap();
assert_eq!(&output[..m], input);
```

### Dictionary compression

Pre-seed the compressor and decompressor with shared context for better ratios
on small messages. `DictCompressor` clones the dictionary into owned storage.
For zero-copy, use `DictCompressorRef` / `DecompressorRef`.

```rust
use lz4rip::block::{DictCompressor, Decompressor, get_maximum_output_size};

let dict = b"shared context bytes...";
let mut comp = DictCompressor::new(dict);
let decomp = Decompressor::with_dict(dict);

let input = b"context bytes appear in messages";
let mut buf = vec![0u8; get_maximum_output_size(input.len())];
let n = comp.compress_into(input, &mut buf).unwrap();

let output = decomp.decompress(&buf[..n], input.len()).unwrap();
assert_eq!(&output[..], input);
```

### Dictionary training

Build a dictionary from sample data using the built-in COVER trainer.
Requires the `alloc` feature.

```rust
use lz4rip::block::DictTrainer;

let mut trainer = DictTrainer::new(2048); // max dict size in bytes
for sample in &samples {
    trainer.add_sample(sample);
}
let dict = trainer.train();
// Use with DictCompressor::new(&dict) / Decompressor::with_dict(&dict)
```

### Ratio profile

`compress_ratio`, `compress_ratio_into` and `RatioCompressor` compress to
smaller output, more slowly, for formats that must stay LZ4. Requires the
`alloc` feature. Decoding does not change.

```rust
use lz4rip::block::{RatioCompressor, compress_ratio, decompress};

let input = b"hello world, hello world, hello world!";
let compressed = compress_ratio(input);
assert_eq!(decompress(&compressed, input.len()).unwrap(), input);

// Reuses its tables across calls; same output as `compress_ratio`.
let mut comp = RatioCompressor::new();
assert_eq!(comp.compress(input), compressed);
```

Up to 4 KiB of input it uses C lz4's settings and matches its ratio. Larger
inputs use a 16K-entry table (64 KB) and also index the ends of each match
(x86_64, chunks compressed alone):

| | Silesia 512 KiB | Markdown 512 KiB | mixed 64 KiB |
|---|---:|---:|---:|
| lz4rip | 51.6% / 580 MB/s | 48.9% / 454 MB/s | 52.9% / 530 MB/s |
| lz4rip ratio profile | 44.5% / 377 MB/s | 40.5% / 321 MB/s | 46.9% / 422 MB/s |
| C lz4 | 47.8% / 509 MB/s | 44.1% / 429 MB/s | 48.6% / 450 MB/s |
| lz4_flex | 47.9% / 508 MB/s | 44.1% / 417 MB/s | 49.1% / 492 MB/s |
| C lz4 HC level 2 | 42.3% / 234 MB/s | 38.2% / 224 MB/s | 44.6% / 209 MB/s |

See [DESIGN.md](https://github.com/paddor/lz4rip/blob/main/DESIGN.md#ratio-profile) for the settings and the corpora.

C lz4's HC level 2 ([MID](https://github.com/paddor/lz4rip/blob/main/DESIGN.md#c-lz4s-hc-levels-and-mid), its fastest HC
level) writes 5-6% smaller output, but the ratio profile compresses 1.4-2x
as fast. On Silesia slices from 64 B to 1 MiB, with reused state, it
compresses 1.4-2.5x as fast as HC level 2 on compressible data and 1.9-6.3x
on incompressible data. Gray is lz4rip's default mode, for reference:

![LZ4 Ratio Modes Sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/ratio_sweep.svg)

<details>
<summary>AArch64 ratio profile (Apple M5, Debian 13 VM)</summary>

![Apple M5 ratio profile size sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/ratio_sweep.svg)
</details>

## Frame format

The frame format (feature `frame`, on by default) wraps block compression in the
standard LZ4 frame container with checksums, content size, and streaming support.

```rust
use lz4rip::frame::{FrameEncoder, FrameDecoder};
use std::io::{Write, Read};

// Compress
// FrameEncoder::with_dictionary(wtr, dict, dict_id) for dictionary support
let mut encoder = FrameEncoder::new(Vec::new());
encoder.write_all(b"Hello frame format!").unwrap();
let compressed = encoder.finish().unwrap();

// Decompress
let mut decoder = FrameDecoder::new(&compressed[..]);
let mut output = String::new();
decoder.read_to_string(&mut output).unwrap();
assert_eq!(output, "Hello frame format!");
```

Frame blocks are independent by default for speed. Use `BlockMode::Linked` when
ratio matters more and the stream has repeated data across block boundaries:

```rust
use lz4rip::frame::{BlockMode, FrameEncoder, FrameInfo};
use std::io::Write;

const MESSAGE_REPEAT_COUNT: usize = 4096;

let frame_info = FrameInfo::new().block_mode(BlockMode::Linked);
let mut encoder = FrameEncoder::with_frame_info(frame_info, Vec::new());
encoder
    .write_all(&b"repeated data across frame blocks".repeat(MESSAGE_REPEAT_COUNT))
    .unwrap();
let compressed = encoder.finish().unwrap();
```

`FrameEncoder::ratio_profile()` compresses frame blocks with the [ratio
profile](#ratio-profile).

Linked blocks also work with frame dictionaries:

```rust
use lz4rip::frame::{BlockMode, FrameEncoder, FrameInfo};
use std::io::Write;

const DICT_ID: u32 = u32::from_be_bytes(*b"lz4r");
const MESSAGE_REPEAT_COUNT: usize = 4096;

let dict = b"shared prefix bytes";
let frame_info = FrameInfo::new().block_mode(BlockMode::Linked);
let mut encoder =
    FrameEncoder::with_dictionary(Vec::new(), dict, DICT_ID, Some(frame_info)).unwrap();
encoder
    .write_all(&b"shared prefix bytes in the message".repeat(MESSAGE_REPEAT_COUNT))
    .unwrap();
let compressed = encoder.finish().unwrap();
```

## Safety

[SAFETY.md](https://github.com/paddor/lz4rip/blob/main/SAFETY.md) describes how lz4rip stays fast without `unsafe` and catalogs C lz4 memory safety bugs that Rust prevents by construction.

All codec paths are fuzz-tested (12 targets covering block and frame round-trip,
dictionary round-trip, corruption resistance, cross-validation against C lz4,
output-leak detection, bitflips, crafted tokens, and tiny hash tables).

## Development

[DEVELOPMENT.md](https://github.com/paddor/lz4rip/blob/main/DEVELOPMENT.md) covers benchmarking, fuzzing, and feature flags.
