# lz4rip

Fast LZ4 compression for Rust with no `unsafe`. Originally derived from
[lz4_flex](https://github.com/PSeitz/lz4_flex).

## Why lz4rip

- **Fast compression.** 1.6-1.7x as fast as C lz4, for about 9% larger output.
- **Small messages.** 1.7-3x as fast as C lz4 from 256 B to 8 KiB, with or
  without a dictionary.
- **lz4_flex's ratio, faster.** The `Standard` profile writes lz4_flex's
  output size, 1.3-1.4x as fast.
- **Smaller output.** The `Ratio` profile writes 7% less than C lz4, at
  1.5-2x the speed of C lz4's HC level 2.
- **Fast decoding.** 1.4x as fast as lz4_flex. On an Apple M5, 1.25x as fast
  as C lz4.
- **No `unsafe`.** Every crate is `#![forbid(unsafe_code)]`.
- **Small tables.** 8 KB by default, down to 512 B.
- **Dictionary training** built in.
- **`no_std`, no `alloc`, 32-bit and WebAssembly**
  ([JSR](https://jsr.io/@paddor/lz4rip), [npm](https://www.npmjs.com/package/@paddor/lz4rip)).

See [Performance](#performance) for the numbers and
[DESIGN.md](https://github.com/paddor/lz4rip/blob/main/DESIGN.md) for how it
works.

## Performance

Single core, AMD EPYC 9R14 (Zen 4, AWS c7a.2xlarge) and Apple M5 (Debian 13
VM), state reused between messages. Each codec decodes its own output.

![LZ4 Pipeline Summary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/summary.svg)
![LZ4 Speed vs Ratio](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/tradeoff.svg)

<details>
<summary>x86_64 details (per file, slice sizes, dictionaries, small inputs)</summary>

![LZ4 Pipeline Detail](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/pipeline.svg)
![LZ4 Size Sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/sweep.svg)
![LZ4 Size Sweep with a 2 KiB Dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/sweep_dict2k.svg)
![LZ4 Dict 2K](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/dict2k.svg)
![LZ4 Structured Dict 2K](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/structured/dict2k.svg)
![LZ4 Structured No Dict](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/structured/no_dict.svg)
![LZ4 Small Input Encode](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/small_encode.svg)
![LZ4 Small Input Decode](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/x86_64/small_decode.svg)
</details>

<details>
<summary>AArch64 (Apple M5, Debian 13 VM)</summary>

![Apple M5 pipeline summary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/summary.svg)
![Apple M5 speed vs ratio](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/tradeoff.svg)
![Apple M5 per-file pipeline](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/pipeline.svg)
![Apple M5 slice size sweep](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/sweep.svg)
![Apple M5 slice size sweep with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/sweep_dict2k.svg)
![Apple M5 full files with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/dict2k.svg)
![Apple M5 small slices with a 2 KiB dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/structured/dict2k.svg)
![Apple M5 small slices without a dictionary](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/structured/no_dict.svg)
![Apple M5 small input compression](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/small_encode.svg)
![Apple M5 small input decompression](https://raw.githubusercontent.com/paddor/lz4rip/main/doc/charts/aarch64/small_decode.svg)
</details>

On Skylake through Comet Lake, build with the JCC erratum mitigation: up to
26% faster, same output. The x86_64 charts use it.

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

- `_into` functions write into caller buffers and need no `alloc`.
- `compress_append` and `decompress_append` append to a `Vec`.
- [Examples](https://github.com/paddor/lz4rip/tree/main/examples): caller
  buffers, small tables, dictionary training, profiles, frames, validation.

## Profiles

All profiles write the same LZ4 format.

| Profile | For | API |
|---|---|---|
| `Fast` (default) | messages and transfers, CPU-bound pipelines | `compress*`, `Compressor::new`, `DictCompressor::new`, `FrameEncoder::new` |
| `Standard` | stored data and slow links | `Profile::Standard.compress*`, `Compressor::with_profile`, `DictCompressor::with_profile`, `FrameEncoder::profile` |
| `Ratio` | formats that must stay LZ4, where size matters more than CPU | `compress_ratio*`, `RatioCompressor`, `RatioDictCompressor`, `FrameEncoder::ratio_profile`, or `Profile::Ratio` with the calls above |

```rust
use lz4rip::block::{Compressor, Profile};

let block = Profile::Standard.compress(input);
let mut comp = Compressor::with_profile(Profile::Standard);
let block = comp.compress(input);
```

12 Silesia files, whole, one core:

| | output | compress, i7-8700B | decompress, i7-8700B | compress, M5 |
|---|---:|---:|---:|---:|
| lz4rip `Fast` | 51.5% | 611 MB/s | 3226 MB/s | 1207 MB/s |
| lz4rip `Standard` | 48.0% | 543 MB/s | 3152 MB/s | 1097 MB/s |
| lz4rip `Ratio` | 44.2% | 375 MB/s | 2892 MB/s | 972 MB/s |
| lz4_flex 0.14.2 | 47.7% | 440 MB/s | 2385 MB/s | 936 MB/s |
| C lz4 1.10.0 | 47.6% | 507 MB/s | 3332 MB/s | 1022 MB/s |
| C lz4 1.10.0 HC 2 | 42.1% | 238 MB/s | 2932 MB/s | 485 MB/s |

- Below 64 KiB `Standard` hashes 5 bytes where lz4_flex hashes 4: about
  lz4_flex's size in fewer matches. On 256 B-32 KiB slices it compresses
  1.3-2x and decodes 1.3-1.7x as fast.
- With a 2 KiB dictionary, `Standard` compresses 64-128 B slices to 82-84%
  (C lz4: 81-83%), 1.05-1.3x as fast as C lz4.
- `Ratio` is a one-pass search like C lz4's HC level 2
  ([MID](https://github.com/paddor/lz4rip/blob/main/DESIGN.md#c-lz4s-hc-levels-and-mid)).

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
