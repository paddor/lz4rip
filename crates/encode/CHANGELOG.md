# Changelog

## [Unreleased]

## [0.10.24] - 2026-12-04

### Changed

- MSRV is 1.88 (was 1.89). Nothing needed 1.89: let chains and `as_chunks`
  are stable since 1.88.

## [0.10.23] - 2026-12-03

### Changed

- Below 64 KiB the `Standard` profile hashes 5 bytes and uses C lz4's skip
  shift 6, where it used lz4_flex's 4-byte hash and shift 5. It skips 4-byte
  matches, which save at most a byte each, and writes C lz4's size, about
  lz4_flex's, in fewer sequences. On 256 B-32 KiB Silesia slices lz4rip
  decodes it 22-30% faster on the i7-8700B and 25-46% faster on the Apple
  M5, and a kept `Compressor` compresses them up to 22% faster (one-shot
  calls up to 21%). Sizes change by -0.4 to +0.3 points from 512 B. Inputs
  of up to 256 B keep shift 5: shift 6 made 256 B messages 19% slower on the
  M5, and 64-256 B with a dictionary 9-18% slower. Without a dictionary they
  come out 0.4-0.8 points larger and decode 9-30% faster; a kept
  `Compressor` on the M5 compresses 64 B messages 9% slower. Its output no
  longer equals lz4_flex's.
- A `Standard` `DictCompressor` also matches within inputs of up to 128 B,
  where it probed only the dictionary. With a 2 KiB dictionary, 64-128 B
  Silesia slices compress to 82-84% instead of 94-95% (C lz4: 81-83%), up to
  23% slower on the i7-8700B and 9% on the M5, still 1.2-1.4x as fast as
  C lz4.

## [0.10.22] - 2026-12-03

### Added

- `Profile`, the compression profile: `Fast` (the default), `Standard` and
  `Ratio`. It has one-shot `compress`, `compress_into` and
  `compress_append`, and `Compressor::with_profile` and
  `DictCompressor::with_profile` take it. `compress_ratio*`,
  `RatioCompressor` and `RatioDictCompressor` stay, as shorthands for
  `Profile::Ratio`.
- The `Standard` profile, for data that is stored. Below 64 KiB of input it
  uses lz4_flex's settings (4-byte hash, skip shift 5) and writes lz4_flex's
  output, 13-31% faster in one-shot calls. From 64 KiB it keeps lz4_flex's
  16 KB table with skip shift 4 (lz4_flex 5, `Fast` 3). On the 12 Silesia
  files it writes 48.0% (`Fast` 51.5%, lz4_flex 47.7%, C lz4 47.6%) and
  compresses at 516 MB/s (lz4_flex 440, C lz4 507), and lz4rip decodes it
  28% faster than lz4_flex decodes its own output. Data that barely
  compresses stays fast: x-ray at 5.6 GB/s, 3.8x lz4_flex. `Fast`
  compresses Silesia 13% faster and x-ray 2.3x as fast. On the Apple M5
  it compresses Silesia at 1097 MB/s (lz4_flex 936, C lz4 1022). A `Compressor`
  with this profile makes its 8 KB and 16 KB tables on the first input
  below and from 64 KiB, so one for small messages never makes the large
  one.

### Changed

- One-shot compression of inputs under 64 KiB keeps its 8 KB table on the
  stack instead of allocating one per call, and tables on the heap start
  on a cache line. `malloc` aligns to 16 bytes, and zeroing an 8 KB table
  16 bytes past a 32-byte boundary made a one-shot compression of 256 B
  12% slower, depending on what the program had allocated before. One-shot
  calls are now about 50% faster at 64 B and 25-35% faster at 256 B.

## [0.10.21] - 2026-12-01

### Added

- `compress_append` and `compress_ratio_append`, and `compress_append` on
  `Compressor`, `CompressorRef`, `DictCompressor`, `DictCompressorRef`,
  `RatioCompressor` and `RatioDictCompressor`. They append a block to a
  `Vec` with the same bytes as `compress`. The `Vec` reserves the worst
  case but is zero-filled 64 KiB at a time as the compressor writes, so it
  touches about as much memory as the block takes. Without `unsafe`, a
  caller had to zero-fill the worst case first, or compress into a kept
  buffer and copy. On 2 MiB Silesia chunks, each into a fresh buffer,
  `compress_append` takes 10% less time than zero-filling the worst case
  and compressing into it, with half the page faults. Where the memory is
  already in use, it is within 1%; 256 B messages into a reused `Vec`
  take 6 ns (3.5%) longer.

### Fixed

- The package includes the MIT `LICENSE` file.

## [0.10.20] - 2026-11-29

### Changed

- On AArch64, the ratio profile tests the input and dictionary candidates at
  once where it has a stream offset: frame blocks after a frame's first, and
  `RatioDictCompressor` when dictionary plus input exceed 64 KiB. Output is
  unchanged. On an Apple M5, ratio frames of Silesia compress 23% faster with
  linked 64 KiB blocks, 29% with independent 64 KiB blocks and 11% with
  linked 4 MiB blocks (geomean), and `RatioDictCompressor` with a 16 KiB
  dictionary and 64 KiB messages 24% faster. reymont is 2-5% slower.

## [0.10.19] - 2026-11-27

### Changed

- With a sink whose `STOP_IF_NOT_SMALLER` is set, the compressor returns
  `OutputTooSmall` before copying a block's final literal run when the
  block would not shrink. The frame encoder uses it to store such blocks
  raw without the copy. Other sinks compile to the same instructions.
- A kept `Compressor` clears its table for inputs over 512 B when the last
  such input saved at least 1/32 of its bytes, instead of reusing it for
  every input up to 1 KiB: on a partly filled table, the check for entries
  from this call mispredicts. Rotating 1 KiB inputs compress 8% faster;
  incompressible streams keep the reuse. Output at 513 B-1 KiB changes by
  -0.8% to +0.5%.

## [0.10.18] - 2026-11-26

### Added

- `RatioDictCompressor`: the ratio profile with a dictionary, hashed once
  and copied for each input instead of hashed for each input. Output is
  unchanged: with a 2 KB dictionary, 64 B messages compress 3.6-4.3x as
  fast, 256 B 1.8-2.8x and 1 KiB 1.15-1.4x.
- `heap_size()` on `Compressor`, `DictCompressor`, `RatioCompressor` and
  `RatioDictCompressor`: the bytes each holds on the heap.

### Changed

- `get_maximum_output_size` returns C lz4's `LZ4_compressBound`,
  `n + n / 255 + 16`, instead of `1.1 * n + 20`. Buffers sized with it are up
  to 9% smaller, and every compressor accepts them. Output is unchanged.
- `compress`, `compress_ratio` and the compressors' `compress` give back
  spare capacity of 4 KiB or more. They allocate for incompressible input,
  so a result that compresses well kept up to the input's size in spare
  capacity. Smaller spares stay, to skip a reallocation per small message.
- Heap hash tables are zeroed by writing instead of with `calloc`. On fresh
  memory, `calloc` left the zeroing to the OS, and as the compressor reads
  each entry before writing it, each page faulted twice.
- `DictTrainer::train` takes about a third of the memory: 2.4 MB instead of
  7.0 MB above the samples for a 64 KB dictionary from 512 KB of samples,
  and runs 7% faster. It scores segments with a sliding sum instead of an
  array of prefix sums (8 bytes per sample byte, made again for each
  segment), and moves the samples into one buffer of the exact size,
  freeing each as it goes. Dictionaries are unchanged.

## [0.10.17] - 2026-11-26

### Changed

- `RatioCompressor` makes its 64 KB table on its first input above 4 KiB,
  not when it is created, so one that only compresses small inputs takes
  8 KB instead of 72 KB. Output is unchanged.

## [0.10.16] - 2026-11-26

### Added

- Ratio profile: `compress_ratio`, `compress_ratio_into` and
  `RatioCompressor` compress to smaller output, more slowly, for formats
  that must stay LZ4. Up to 4 KiB of input they use C lz4's settings and
  match its ratio. Larger inputs use a 16K-entry table (64 KB) and also
  index the ends of each match. On 512 KiB Silesia chunks (x86_64), output
  is 14% smaller than the default's and 7% smaller than C lz4's and
  lz4_flex's. Compression runs at 377 MB/s, vs 580 for the default and 509
  for C lz4. Needs `alloc`. Decoding and default compression do not change.

### Fixed

- `DictTrainer::train` no longer panics for a `max_dict_size` of 4 to 31
  bytes. It cut the samples into segments of `max_dict_size / 4` bytes,
  shorter than the 8-byte strings it scores them by. Segments now hold at
  least one such string.

## [0.10.15] - 2026-11-22

### Changed

- Dictionary compression finds matches within 129-256 B inputs too
  (`DICT_READONLY_LIMIT` is now 128 B, was 256 B). With a 2 KB dict, output
  of 129-256 B Silesia slices is 12-16% smaller on compressible files and
  7-15% on incompressible ones. At 256 B it is now smaller than no-dict
  output.
  This trades speed for ratio on purpose: compress + decompress takes
  29-70% and 27-45% longer. At 256 B on compressible files, compression
  drops from 1525 to 895 MB/s, still 2.3x C lz4 (x86_64). Messages that
  match mostly in the dict gain under 1% and take 10-21% longer.
  Output differs from 0.10.14 for these sizes. Other sizes and no-dict
  compression are unchanged.

## [0.10.14] - 2026-11-18

### Changed

- Compressed output is the same on every target. 32-bit targets (including
  wasm32) and big-endian targets now hash like 64-bit little-endian ones, so
  their output differs from earlier versions. wasm32 compresses 32% faster
  (geomean, Silesia), i686 8% faster. x86_64 is unchanged.
  Big-endian targets hashed the wrong bytes before and found fewer matches:
  on s390x, a 4 KiB text sample compressed 36% larger.

## [0.10.13] - 2026-11-14

### Added

- `Debug` for `DictTrainer`. It prints sizes, not sample contents.

### Changed

- Dictionary compression looks for matches within the input before matches
  in the dict, as C lz4 does. On 512 B-32 KiB inputs output is 3-12%
  smaller, compression 3-35% faster and decompression 6-19% faster (Silesia
  prefixes, trained 2 KB dict, x86_64). Inputs up to 256 B and from 64 KiB
  are unchanged. Output differs from 0.10.12.

## [0.10.12] - 2026-10-20

### Changed

- Faster compression when a library crate calls the encoder, as in most
  applications. There the compiler could not prove the search loop's reads
  in bounds and kept their checks, so 0.10.11 compressed up to 20% slower
  than 0.10.10. With lz4rip's bench calling it that way, against 0.10.11
  (geomean per size): 64 B-8 KiB 10-26% faster, 16-32 KiB 13%, 64 KiB-1 MiB
  2-3%, structured messages 36%, whole Silesia files 2%. With a dictionary:
  18-23% at 64-256 B, flat (±1%) at 512 B-32 KiB, 4-7% from 64 KiB. Some
  very compressible inputs are slower: `nci` 4-5% from 128 KiB, single
  16-64 KiB slices of `nci`, `xml` and `reymont` 6-17%. Output is
  byte-identical.

## [0.10.11] - 2026-10-20

### Changed

- No `unsafe` code: the crate is `#![forbid(unsafe_code)]`. Reads, the match
  counter, and output writes are safe code, and the output is byte-identical.
  Compression time against 0.10.10: Silesia corpus 0.7% slower, rotating
  2-64 KiB slices 1.5-3% faster, 128 KiB-1 MiB 2.7% slower, 512 B-1 KiB 7-9%
  slower, repeated 512 B-4 KiB messages with a dictionary 5-6.5% slower.
- The doc-hidden `compress_into_sink_with_table` is a safe `fn`.
- The `paranoid` feature has no effect.
- MSRV is 1.89.

## [0.10.10] - 2026-10-19

### Changed

- Dict compression is faster on small inputs, with byte-identical output:
  35-40% at 128-256 B, 20% at 512 B, 12% at 1 KB, and 3% at 2-16 KB on a
  stream of different messages. `DictCompressor` and `DictCompressorRef` reuse
  their main table across calls for inputs up to 1 KB instead of clearing it,
  and the dict probe skips checks the dict + input < 64 KB bound already
  covers.

## [0.10.9] - 2026-10-17

### Changed

- Depend on `lz4rip-core` `0.6.0`.

### Fixed

- `--features nightly` builds again on nightly 1.101 and newer, which
  stabilized `optimize_attribute`.

## [0.10.8] - 2026-09-27

### Fixed

- Reduce compression CPU cost for small blocks by restoring faster match
  skipping, at the cost of slightly larger output.
