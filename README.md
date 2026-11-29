# lz4rip

Fast LZ4 compression for Rust with no `unsafe`. Originally derived from
[lz4_flex](https://github.com/PSeitz/lz4_flex).

## Why lz4rip

- **Fast compression.** 1.5-1.6x as fast as C lz4, for about 9% larger output.
- **Small messages.** About 2-3x as fast as C lz4 from 256 B to 8 KiB, with or
  without a dictionary.
- **Fast AArch64 decoding.** 1.2x as fast as C lz4 on an Apple M5.
- **No `unsafe`.** Every crate is `#![forbid(unsafe_code)]`.
- **Small tables.** 8 KB by default, down to 512 B.
- **Dictionary training** built in.
- **Ratio profile.** Smaller output than C lz4, for formats that must stay LZ4.
- **`no_std`, no `alloc`, 32-bit and WebAssembly**
  ([JSR](https://jsr.io/@paddor/lz4rip), [npm](https://www.npmjs.com/package/@paddor/lz4rip)).

See [Performance](#performance) for the numbers and
[DESIGN.md](https://github.com/paddor/lz4rip/blob/main/DESIGN.md) for how it
works.

## Performance

lz4rip is tuned for transfer speed, not ratio. It skips non-matching data
sooner than C lz4 and lz4_flex. That costs about 9% ratio on compressible data
(2.18x vs 2.39x), and makes compression faster, most of all on incompressible
input. Below about 50 MB/s of bandwidth the ratio matters more; use the
[ratio profile](#ratio-profile) there.

The charts are single-core, on an i7-8700B and an Apple M5 (Debian 13 VM),
with state reused between messages. Each codec decodes its own output.

![LZ4 Pipeline Summary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/summary.svg)

<details>
<summary>x86_64 details (per file, slice sizes, dictionaries, small inputs)</summary>

![LZ4 Pipeline Detail](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/pipeline.svg)
![LZ4 Size Sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/sweep.svg)
![LZ4 Dict 2K](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/dict2k.svg)
![LZ4 Structured Dict 2K](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/structured/dict2k.svg)
![LZ4 Structured No Dict](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/structured/no_dict.svg)
![LZ4 Small Input Encode](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/small_encode.svg)
![LZ4 Small Input Decode](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/small_decode.svg)
</details>

<details>
<summary>AArch64 (Apple M5, Debian 13 VM)</summary>

![Apple M5 pipeline summary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/summary.svg)
![Apple M5 per-file pipeline](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/pipeline.svg)
![Apple M5 slice size sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/sweep.svg)
![Apple M5 full files with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/dict2k.svg)
![Apple M5 small slices with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/structured/dict2k.svg)
![Apple M5 small slices without a dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/structured/no_dict.svg)
![Apple M5 small input compression](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/small_encode.svg)
![Apple M5 small input decompression](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/small_decode.svg)
</details>

On Intel Skylake-family CPUs (Skylake through Comet Lake), build with the JCC
erratum mitigation. It makes compression 16-26% faster on 2-64 KB inputs and
decompression up to 14% faster on an i7-8700B, and does not change output.
The x86_64 charts use it for lz4rip and C lz4.

```sh
RUSTFLAGS="-C llvm-args=-x86-branches-within-32B-boundaries" cargo build --release
```

## Usage

```rust
use lz4rip::block::{Decompressor, DictCompressor, compress, decompress};

// Block format. A block does not store its decoded size: keep it next to
// the block.
let block = compress(input);
let output = decompress(&block, input.len())?;

// With a dictionary, shared by both sides.
let mut comp = DictCompressor::new(&dict);
let block = comp.compress(input);
let output = Decompressor::with_dict(&dict).decompress(&block, input.len())?;
```

```rust
use std::io::{Read, Write};
use lz4rip::frame::{FrameDecoder, FrameEncoder};

// Frame format: streaming, checksums, standard `.lz4` files.
let mut enc = FrameEncoder::new(Vec::new());
enc.write_all(input)?;
let frame = enc.finish()?;

let mut output = Vec::new();
FrameDecoder::new(&frame[..]).read_to_end(&mut output)?;
```

The `_into` functions write into caller buffers and need no `alloc`.
`decompress_append` appends to a `Vec`. More in [`examples/`](https://github.com/paddor/lz4rip/tree/main/examples):

| Example | Shows |
|---|---|
| [`quickstart`](https://github.com/paddor/lz4rip/blob/main/examples/quickstart.rs) | block, dictionary and frame round trips |
| [`no_alloc`](https://github.com/paddor/lz4rip/blob/main/examples/no_alloc.rs) | caller buffers, stack tables, smaller tables |
| [`dictionary`](https://github.com/paddor/lz4rip/blob/main/examples/dictionary.rs) | training a dictionary |
| [`ratio`](https://github.com/paddor/lz4rip/blob/main/examples/ratio.rs) | the ratio profile |
| [`frame`](https://github.com/paddor/lz4rip/blob/main/examples/frame.rs) | linked blocks, frame dictionaries, one frame per record |
| [`validate`](https://github.com/paddor/lz4rip/blob/main/examples/validate.rs) | checking untrusted blocks without decoding them |

Run one with `cargo run --example frame`.

## Ratio profile

`compress_ratio`, `RatioCompressor`, `RatioDictCompressor` and
`FrameEncoder::ratio_profile()` write smaller output, more slowly. Decoding
does not change. Up to 4 KiB of input they use C lz4's settings and match its
ratio. Larger inputs use a 64 KB table and also index the ends of each match.
On x86_64, with each chunk compressed alone (output % / compression MB/s):

| | Silesia 512 KiB | Markdown 512 KiB | mixed 64 KiB |
|---|---:|---:|---:|
| lz4rip | 51.6% / 580 MB/s | 48.9% / 454 MB/s | 52.9% / 530 MB/s |
| lz4rip ratio profile | 44.5% / 377 MB/s | 40.5% / 321 MB/s | 46.9% / 422 MB/s |
| C lz4 | 47.8% / 509 MB/s | 44.1% / 429 MB/s | 48.6% / 450 MB/s |
| lz4_flex | 47.9% / 508 MB/s | 44.1% / 417 MB/s | 49.1% / 492 MB/s |
| C lz4 HC level 2 | 42.3% / 234 MB/s | 38.2% / 224 MB/s | 44.6% / 209 MB/s |

C lz4's HC level 2 ([MID](https://github.com/paddor/lz4rip/blob/main/DESIGN.md#c-lz4s-hc-levels-and-mid),
its fastest HC level) writes 5-6% smaller output. The ratio profile
compresses 1.4-2x as fast on these chunks. On Silesia slices from 64 B to
1 MiB it is 1.4-2.5x as fast on compressible data and 1.9-6.3x on
incompressible data. Gray is lz4rip's default mode:

![LZ4 Ratio Modes Sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/ratio_sweep.svg)

<details>
<summary>AArch64 ratio profile (Apple M5, Debian 13 VM)</summary>

![Apple M5 ratio profile size sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/ratio_sweep.svg)
</details>

## Features

- `std` (default): implies `alloc`.
- `frame` (default): the LZ4 frame format. Implies `std`.
- `alloc`: `Vec`-returning functions, owning compressors, `DictTrainer`,
  heap-allocated tables. Without it, tables live in the compressor on the
  stack.
- `nightly`: `#[optimize(size)]` on cold paths.

## Safety

[SAFETY.md](https://github.com/paddor/lz4rip/blob/main/SAFETY.md) describes
how lz4rip stays fast without `unsafe`, and lists C lz4 memory bugs that safe
Rust rules out. 16 fuzz targets cover block and frame round trips,
dictionaries, corrupt input, cross-checks against C lz4, output leaks and
tiny hash tables.

## Development

[DEVELOPMENT.md](https://github.com/paddor/lz4rip/blob/main/DEVELOPMENT.md)
covers tests, benchmarks, fuzzing and releases.
