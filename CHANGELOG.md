# Changelog

## [Unreleased]

## [0.12.23] - 2026-12-24

### Fixed

- `compress_append` no longer outgrows the capacity it reserves. With
  incompressible input of about 4 KB or more, it asked for a few bytes past
  `get_maximum_output_size`, and the `Vec` doubled: a 100 MiB input took
  210 MB of capacity instead of 105 MB. The bytes written are the same.

## [0.12.22] - 2026-12-17

### Fixed

- `FrameDecoder` decodes streams of more than 4 GiB on 32-bit targets such
  as wasm32. It counted its output in a `usize`, so with no limit it failed
  with `DecompressedSizeLimit` at 4 GiB. `max_output: Some(usize::MAX)`
  means no limit too.

## [0.12.21] - 2026-12-16

### Fixed

- `FrameDecoder` resumes after its reader returns `WouldBlock`. Before, it
  lost the bytes of the header or block it was reading, so the next read
  failed. Now it keeps its place, so it can decode from a non-blocking
  reader, such as an adapter over an async stream (#139). Other read
  errors still abandon the frame. On the i7-8700B the perf gate decodes
  1 KiB frames 2.5-4.4% slower, depending on the build; frames from 64 KiB
  up are unchanged.

## [0.12.20] - 2026-12-09

### Changed

- The block decoder reads the next token together with the match offset,
  and now does so on x86-64 too, not only on AArch64. This shortens the
  chain from one token to the next, which limits decoding of data with many
  short matches. Output is unchanged. On the i7-8700B the perf gate decoder
  cases run 7% faster at the median, and text from 1 KiB up 6-15%. The PR
  measured 6% on the Apple M5 and 8-14% on Emerald Rapids and Cascade Lake,
  and Arrow parquet's `words` input decoded 9-23% faster. On those x86
  machines, 256 B blocks got 2-3% slower and 64 B dictionary blocks up to
  7.5% (#134).

## [0.12.19] - 2026-12-09

### Changed

- After a match, the encoder tests whether another match starts right away.
  When none does, the search no longer repeats that test at the same
  position. Output is unchanged. On the i7-8700B the perf gate compression
  cases run 2.5-5% faster at the median. Data with many short matches gains
  most: on an Emerald Rapids CPU, Arrow Decimal128 and Utf8 columns took 4%
  and 17% fewer cycles to compress (#131).
- The WASM package (JSR, npm) 0.2.35 builds on this release, so its
  compression skips the repeated test too.

## [0.12.18] - 2026-12-08

### Fixed

- `DictCompressor` and `DictCompressorRef` need only pointer alignment
  instead of 64 bytes, and shrink from 256 B and 192 B to 48 B and 40 B on
  64-bit targets. pyo3 keeps a `#[pyclass]` struct inside a Python object,
  which is only 16-byte aligned, so a Python binding that held a
  `DictCompressor` directly read it misaligned, and debug builds aborted.
  Builds without `alloc` keep the tables inline and 64-byte aligned.

## [0.12.17] - 2026-12-06

### Changed

- One-shot compression of small inputs without a dictionary (`compress`,
  `compress_into`, `compress_append`, and `Profile::Fast` and `Standard`)
  uses a smaller hash table: 512 B up to 128 B of input, 2 KB up to 512 B.
  Zeroing the 8 KB table took most of such a call. On the Apple M5 Pro,
  `compress_into` runs 3.5x as fast on 64 B inputs, 2.6-2.9x on 128 B,
  1.4-1.8x on 256 B and 1.15-1.4x on 512 B. Output grows by 0.04% at 64 B
  and 0.2% at 512 B over nine data sets, 0.55% on the worst. Larger inputs,
  dictionaries, the reusable compressors and the ratio profile are
  unchanged. A frame's first independent block of up to 512 B compresses
  the same way.
- The WASM package (JSR, npm) 0.2.34 builds on this release, so its one-shot
  `compress` gets the same speedup.

## [0.12.16] - 2026-12-04

### Added

- The WASM package (JSR, npm) takes a compression profile: `compress(data,
  profile)`, `new Compressor(profile)`, `Compressor.withDict(dict, profile)`
  and `compressFrame(data, { profile })` accept `"fast"`, `"standard"` or
  `"ratio"`. An unknown profile throws.

### Changed

- The WASM package compresses with `"standard"` by default, not `"ratio"`.
  In Node 24 on an i7-8700B it compresses Silesia files 1.1-1.5x faster
  (x-ray 4.7x) for 1.5-15% larger output. JSON messages and a glTF mesh
  stay within 1% in size, at 0.9-1.2x the speed. Pass `"ratio"` for the
  old output.

### Fixed

- The npm package reads its WASM in Node through `process.getBuiltinModule`,
  so Vite builds no longer warn that `node:fs/promises` was externalized for
  the browser. The README shows the `optimizeDeps.exclude` setting that
  Vite's dev server needs.

## [0.12.15] - 2026-12-04

### Changed

- MSRV is 1.88 (was 1.89). Nothing needed 1.89: let chains and `as_chunks`
  are stable since 1.88.
- `FrameEncoder` compresses a frame's first block, and independent blocks
  from 64 KiB, from a clean table without stream offsets, as the block API
  does. The perf gate's multi-block `Fast` and `Standard` frames compress
  9-21% faster on the i7-8700B and 11-17% on the Apple M5; Arrow-like
  `Decimal128` columns 13-28%, x-ray with `Standard` 31-39%, 64 KiB blocks
  of random bytes 14%. Linked and `Ratio` frames are unchanged. Blocks after
  the first can come out a few bytes different: they now index their first
  position.
- A kept `FrameEncoder` writes each frame as a fresh one does. It clears its
  table only when a frame uses it, and a frame's first independent block
  under 64 KiB takes the block API's small-input path even when the encoder
  already has a table.
- `FrameDecoder` sizes a block that decodes to more than 8 times its
  compressed length from a scan of its sequences, and decodes it again
  into exactly that. It used to decode it again into the frame's whole
  block size, zeroed first: in a frame that declares 4 MiB blocks and no
  content size, a 512 B block zeroed 4 MiB. arrow-ipc's reader bench on 200
  columns with 4 MiB blocks reads 90% faster, 256-row batches 24-27%.

### Fixed

- A kept `FrameEncoder` with linked blocks panicked on the next frame after
  a frame longer than its block size plus 64 KiB.
- A kept `FrameEncoder` made with `BlockSize::Auto` picks each frame's block
  size from that frame's first write. It kept the first frame's, so a 1 KB
  frame after a 300 KB one declared 4 MiB blocks.

## [0.12.14] - 2026-12-03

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
- The WASM package (JSR, npm) compresses with the `Ratio` profile: 2-14%
  smaller output than `Fast`, up to 2x slower. On links up to 5 MB/s it
  finishes compress, transfer and decompress 1-13% sooner than `Fast` and
  up to 7% sooner than `Standard` (Node 24, i7-8700B).

## [0.12.13] - 2026-12-03

### Added

- `Profile`, the compression profile: `Fast` (the default), `Standard` and
  `Ratio`. It has one-shot `compress`, `compress_into` and
  `compress_append`, and `Compressor::with_profile`,
  `DictCompressor::with_profile` and `FrameEncoder::profile` take it.
  `compress_ratio*`, `RatioCompressor`, `RatioDictCompressor` and
  `FrameEncoder::ratio_profile` stay, as shorthands for `Profile::Ratio`.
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

## [0.12.12] - 2026-12-01

### Added

- `lz4rip_perf_verify` in `bench/`, a performance gate. It measures
  throughput and ratio of the block, dictionary, ratio-profile and frame
  paths, from 64 B messages to 4 MiB streams, in three builds, and fails
  when a case falls below this machine's floor in the ignored `.perf_hw`.
  See "Performance gate" in `DEVELOPMENT.md`.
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

### Changed

- Without a dictionary, the block decoder copies a short match that does
  not overlap its source in one 18-byte step instead of three dependent
  8-byte steps, which made each load wait for the store before it when the
  offset was short. Such matches at offsets of 4 to 7 now stay in the fast
  loop too. On an i7-8700B, 64 KiB blocks of Int64 and Float64 columns
  (Arrow shuffle data) decode in 23% and 21% less time, and Silesia blocks
  of 1 to 64 KiB in 2.6% less (geomean, up to 8% on xml and reymont). An
  Apple M5 gains about 1%. Decoding with a dictionary is unchanged.

### Fixed

- The `lz4rip-core`, `lz4rip-decode` and `lz4rip-encode` packages
  include the MIT `LICENSE` file. Only the `lz4rip` package did.

## [0.12.11] - 2026-11-29

### Changed

- On AArch64, the block decoder reads each sequence's next token together
  with its match offset, so the next sequence does not wait for that load.
  On an Apple M5, 16 KiB XML and NCI blocks decode 21% and 27% faster. x86
  is unchanged: the same change made it slower there.
- On AArch64, the ratio profile tests the input and dictionary candidates at
  once where it has a stream offset: frame blocks after a frame's first, and
  `RatioDictCompressor` when dictionary plus input exceed 64 KiB. Output is
  unchanged. On an Apple M5, ratio frames of Silesia compress 23% faster with
  linked 64 KiB blocks, 29% with independent 64 KiB blocks and 11% with
  linked 4 MiB blocks (geomean), and `RatioDictCompressor` with a 16 KiB
  dictionary and 64 KiB messages 24% faster. reymont is 2-5% slower.
- Shorter README and DESIGN.md. New examples `no_alloc`, `dictionary`,
  `ratio`, `frame` and `validate`, listed in `examples/README.md`.

## [0.12.10] - 2026-11-27

### Added

- `frame::FrameDecoder::stop_at_frame_end()`: at each frame's end mark,
  `read` returns 0 and `fill_buf` an empty slice, as lz4_flex's decoder
  does, and the next read decodes the next frame. Formats that store one
  frame per record, such as WARC files, need it to find where each frame
  ends. The default is unchanged: concatenated frames read as one stream.

### Changed

- `frame::FrameDecoder::read_to_end` decodes blocks, and reads raw blocks,
  straight into the caller's `Vec` instead of the decoder's buffer plus a
  copy. Linked blocks take their history from the frame's earlier output
  in that `Vec`. A block that fails leaves the `Vec` as it was. RocketMQ
  message bodies decode 7-14% faster (random 16 KiB bodies 999 to 482 ns),
  Numaflow messages up to 19%.
- `frame::FrameEncoder` stores a block that does not shrink without first
  copying its final literal run, the whole block on incompressible input.
  Frames are byte-identical. RocketMQ random bodies compress 15-23% faster.
- `block::decompress` and `Decompressor::decompress` append a block that is
  one literal-only sequence, as incompressible input gives, without zero
  filling or calling the decoder, and allocate with `Vec::with_capacity`.
  Qdrant's 149 B payload values decode 32% faster, and `decompress(input,
  1 MB)` of a 4 KiB incompressible block takes 0.4 µs instead of 25 µs.
- A kept `block::Compressor` clears its table for inputs over 512 B when
  the last such input saved at least 1/32 of its bytes, instead of reusing
  it for every input up to 1 KiB. Each probe of a reused table branches on
  whether its entry is from this call, and once a compressible input has
  filled part of the table that branch mispredicts. Rotating 1 KiB inputs
  compress 8% faster (Qdrant's 880 B JSON payloads 15%), and a kept
  `Compressor` is faster than `compress_into` at every size from 64 B to
  4 KiB. Incompressible streams keep the reuse. One input compressed over
  and over at 768 B-1 KiB is up to 2.3x slower, still faster than
  `compress_into`. Output at 513 B-1 KiB changes by -0.8% to +0.5%.
- `lz4rip-core` 0.7.0: `Sink` gains the associated const
  `STOP_IF_NOT_SMALLER` (default `false`), which the frame encoder's early
  stop uses. `Sink` is no longer dyn compatible; `lz4rip`'s API does not
  change.

## [0.12.9] - 2026-11-26

### Added

- `block::RatioDictCompressor`: the ratio profile with a dictionary. Before,
  only a frame encoder combined the two, and it hashed the dictionary for
  each frame. The compressor hashes it once and copies its table for each
  input, with the same output: with a 2 KB dictionary, 64 B messages
  compress 3.6-4.3x as fast, 256 B 1.8-2.8x and 1 KiB 1.15-1.4x. It holds
  16 KB of tables while inputs and dictionary stay within 4 KiB, more for
  larger inputs, made on first use. Its output decodes with
  `block::decompress_into_with_dict` and C lz4's dictionary decoder.
- `heap_size()` on `block::Compressor`, `DictCompressor`, `RatioCompressor`,
  `RatioDictCompressor` and `Decompressor`: the bytes each holds on the heap,
  its tables made so far and its copy of the dictionary. A binding can
  report the memory per connection with it.

### Changed

- `frame::FrameEncoder` and `frame::FrameDecoder` allocate their buffers as a
  frame's data needs them, instead of whole blocks when the frame starts: an
  encoder took 136 KiB and a decoder 128 KiB for 64 KiB blocks, however
  small the frame. A frame of one small message now takes about its size,
  and a stream takes whole blocks from its second block. With glibc, a
  process that makes an encoder and decoder per small frame, as a cache that
  stores values as frames does, also stops growing and trimming its heap for
  each frame: 22,500 frames of 1 KiB, each encoded and decoded, took 66
  `brk` calls instead of 45,076. In such a process (x86_64, ratio profile,
  value length and value written separately), frames of 256 B to 16 KiB
  compress 47-85% faster and decode 9-87% faster, 64 KiB ones 3% and 22%.
  256 KiB frames decode 1-6% slower. In a warm benchmark loop, a new encoder
  and decoder per frame compress 256 B and 1 KiB frames 1-8% faster and
  decode them 7-17% faster. Larger frames and whole-file streams do not
  change (within 2%).
- `frame::FrameDecoder::read_to_end` trusts a frame's declared content size
  for up to 16x what the frame has decoded, and for all of it once that is
  within 16x again, instead of up to 128 MiB at the first block. A frame of
  1,000 bytes that declares 1 GiB took 128 MiB of capacity; it now peaks at
  147 KB. Large frames of the declared size still end with exactly that
  capacity and decode as fast (10-51 MB Silesia files, within 0.7%).
- `block::get_maximum_output_size` returns C lz4's `LZ4_compressBound`,
  `n + n / 255 + 16`, instead of `1.1 * n + 20`. Buffers sized with it are up
  to 9% smaller, and every compressor accepts them. Output is unchanged. The
  WASM package's `compressBound` follows at its next release.
- `block::compress`, `block::compress_ratio`, the compressors' `compress`,
  `block::decompress` and `Decompressor::decompress` give back spare
  capacity of 4 KiB or more. They allocate for the worst case: a message
  that compresses 30x kept 30x its size, and a 256 B message decoded with a
  maximum size of 1 MiB kept about 60 KiB. The reallocation costs that
  decode 3%. Smaller spares stay, so other small messages pay nothing.
- Hash tables on the heap are zeroed by writing instead of with `calloc`. On
  fresh memory, `calloc` left the zeroing to the OS, and as the compressor
  reads each entry before writing it, each page faulted twice: a frame
  encoder for 64 KiB values compressed 10% slower when its table grew the
  heap.
- `DictTrainer::train` takes about a third of the memory: 2.4 MB instead of
  7.0 MB above the samples for a 64 KB dictionary from 512 KB of samples,
  and runs 7% faster. Dictionaries are unchanged.

## [0.12.8] - 2026-11-26

### Changed

- `frame::FrameDecoder` zeroes less output for frames with no declared
  content size. A compressed block first decodes into at most 8x its length
  instead of the whole block size (64 KiB to 4 MiB). A new decoder per small
  frame decodes 1 KiB Silesia slices 63% faster, 4 KiB 31% and 16 KiB 2.5%
  (x86_64). A block that decodes to more is decoded again: 64 KiB slices of
  xml and nci, which compress more than 8x, decoded 4-8% slower. Reused
  decoders do not change.
- `frame::FrameEncoder` compresses a frame's first independent block under
  64 KiB as the block API does, and makes its own table only for later
  blocks. A frame of one small block compresses 6-11% faster at 256 B to
  16 KiB, and 13-62% faster with `ratio_profile`, which no longer makes a
  64 KB table for it. Default output is up to 1.8% smaller. Ratio output at
  4 KiB uses C lz4's settings, as `block::compress_ratio` does. Streams do
  not change.

## [0.12.7] - 2026-11-26

The changes are in `lz4rip-encode` 0.10.17, which this release requires.

### Changed

- `block::RatioCompressor` makes its 64 KB table on its first input above
  4 KiB, not when it is created. A compressor that only sees small messages,
  as one per connection does, takes 8 KB instead of 72 KB. Output is
  unchanged.

## [0.12.6] - 2026-11-26

The changes are in `lz4rip-encode` 0.10.16, which this release requires.

### Added

- Ratio profile: `block::compress_ratio`, `block::compress_ratio_into`,
  `block::RatioCompressor` and `frame::FrameEncoder::ratio_profile` compress
  to smaller output, more slowly, for formats that must stay LZ4. Up to
  4 KiB of input they use C lz4's settings and match its ratio. Larger
  inputs use a 16K-entry table (64 KB) and also index the ends of each
  match. On 512 KiB Silesia chunks (x86_64), output is 14% smaller than the
  default's and 7% smaller than C lz4's and lz4_flex's. Compression runs at
  377 MB/s, vs 580 for the default and 509 for C lz4. Needs `alloc`.
  Decoding and default compression do not change.
- `lz4rip_bench --ratio` measures the ratio profile against C lz4's HC level
  2 (MID) on Silesia slices, with reused state. The new chart
  `ratio_sweep.svg` shows it compressing 1.4-2.5x as fast as HC level 2 on
  compressible slices and 1.9-6.3x on incompressible ones, with lz4rip's
  default mode as a gray reference.

### Fixed

- `DictTrainer::train` no longer panics for a `max_dict_size` of 4 to 31
  bytes. It cut the samples into segments of `max_dict_size / 4` bytes,
  shorter than the 8-byte strings it scores them by. Segments now hold at
  least one such string.

## [0.12.5] - 2026-11-22

The fix is in `lz4rip-decode` 0.11.2, which this release requires.

### Fixed

- `decompress`, `decompress_append`, and the same methods of `Decompressor`
  and `DecompressorRef` cap sizes from 128 KiB on at `255 * input.len()`, the
  most a block can decode to. Before, they trusted the given size, so a size
  read from a corrupt or hostile header could request gigabytes for a few
  input bytes. Results and errors do not change.
- For those sizes they take a fresh output buffer from `alloc_zeroed` instead
  of writing zeros into it. Since 0.12.0 they touched every byte of the given
  size up front (since 0.11.11 with `paranoid` and on 32-bit targets).

## [0.12.4] - 2026-11-22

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
  Output differs from 0.12.3 for these sizes. Other sizes and no-dict
  compression are unchanged.

## [0.12.3] - 2026-11-18

### Changed

- Compressed output is the same on every target. 32-bit targets (including
  wasm32) and big-endian targets now hash like 64-bit little-endian ones, so
  their output differs from earlier versions. wasm32 compresses 32% faster
  (geomean, Silesia), i686 8% faster. x86_64 is unchanged.
  Big-endian targets hashed the wrong bytes before and found fewer matches:
  on s390x, a 4 KiB text sample compressed 36% larger.

## [0.12.2] - 2026-11-14

### Added

- npm package `@paddor/lz4rip` with Node-compatible WASM initialization,
  types, and tests, built from the JSR WASM crate with web bindings.
- npm release workflow that builds, smoke-tests, and publishes
  `@paddor/lz4rip` from GitHub Actions with OIDC provenance.
- `Debug` for `DictTrainer`, `AutoFinishEncoder` and `SliceSink`. It prints
  sizes, not buffer contents. All library crates now deny
  `missing_debug_implementations`, `unreachable_pub`, `rust_2018_idioms`
  and `future_incompatible`.

### Changed

- Dictionary compression looks for matches within the input before matches
  in the dict, as C lz4 does. On 512 B-32 KiB inputs output is 3-12%
  smaller, compression 3-35% faster and decompression 6-19% faster (Silesia
  prefixes, trained 2 KB dict, x86_64). Inputs up to 256 B and from 64 KiB
  are unchanged. Output differs from 0.12.1.
- `lz4rip_bench` gives C lz4 its dictionary the way `lz4frame` does: indexed
  once (`LZ4_loadDictSlow`) and attached per call (`LZ4_attach_dictionary`),
  instead of `LZ4_loadDict` on every call. C dict compression measures up to
  6.5x faster on small inputs, and the dict charts change with it.
- `lz4rip_bench --structured`, `--structured-dict` and `--sweep` walk up to
  64 distinct slices per file and size, as `--small` does, instead of
  repeating one prefix, which let the branch predictor learn it. All codecs
  reuse their state, as in a hot loop. `--sweep` without a dict used the
  one-shot `compress_into` before, which set up a fresh table per call and
  made lz4rip look 2.5x slower than C at 64 B.
- Builds inside this repository use the JCC erratum mitigation on x86_64
  Linux, for lz4rip and C lz4 alike (`.cargo/config.toml`). The x86_64
  charts are measured with it. The README shows how applications can enable
  it on Intel Skylake-family CPUs.

### Fixed

- Require `twox-hash` 2.1.3. Older `XxHash32` adds the input length with a
  checked add, so debug builds could panic on frame checksums for some
  inputs (twox-hash#120).

## [0.12.1] - 2026-10-20

### Changed

- Faster compression when a library crate calls the encoder, as in most
  applications: `lz4rip-encode` 0.10.11 compressed up to 20% slower than
  0.10.10 there. Against 0.12.0 (geomean per size): 64 B-8 KiB 10-26%
  faster, 16-32 KiB 13%, 64 KiB-1 MiB 2-3%, structured messages 36%, whole
  Silesia files 2%. With a dictionary: 18-23% at 64-256 B, flat (±1%) at
  512 B-32 KiB, 4-7% from 64 KiB. Some very compressible inputs are slower:
  `nci` 4-5% from 128 KiB, single 16-64 KiB slices of `nci`, `xml` and
  `reymont` 6-17%. Output is byte-identical.
- `lz4rip_bench` calls the codecs through a library crate and builds with
  Cargo's default codegen units, as applications do. The x86_64 charts are
  regenerated with it.

## [0.12.0] - 2026-10-20

### Removed

- `decompress_into_uninit`, and the `decompress_into_uninit` methods of
  `DecompressorRef` and `Decompressor`. Safe Rust has no stable way to view a
  filled `[MaybeUninit<u8>]` as `[u8]`. Use `decompress_into` or
  `decompress_append`. This is a breaking change: `lz4rip` `0.12.0`,
  `lz4rip-decode` `0.11.0`.

### Changed

- No `unsafe` code: every crate is `#![forbid(unsafe_code)]`. The encoder's
  reads, match counter, and output writes are safe code, and its output is
  byte-identical. Compression time against 0.11.12: Silesia corpus 0.7%
  slower, rotating 2-64 KiB slices 1.5-3% faster, 128 KiB-1 MiB 2.7% slower,
  512 B-1 KiB 7-9% slower, repeated 512 B-4 KiB messages with a dictionary
  5-6.5% slower.
- `decompress_append` and `decompress` zero-fill the new bytes before
  decoding into them: 8-14% slower on 256 B-64 KiB blocks. `decompress_into`
  is unchanged.
- The decoder copies literal runs over 256 bytes with one exact copy instead
  of the 32-byte loop. On rotating Silesia slices the gap to the former
  unchecked decoder drops from 10-16% to under 4%; x-ray decodes 10-27% faster
  from 8 KiB up.
- The `paranoid` feature has no effect. It stays so existing feature lists
  build.
- MSRV is 1.89.
- Bump the JSR/WASM package to `0.2.19`.

## [0.11.12] - 2026-10-19

### Changed

- The decoder is safe code in every build. `lz4rip-decode` keeps `unsafe` only
  at the uninitialized-output boundary: layout views between `[u8]` and
  `[MaybeUninit<u8>]`, and the `decompress_into_uninit` and
  `decompress_append` entry points. `paranoid` now only makes it decode into
  `[u8]`. Against the former unchecked decoder: 10-26% faster on JSON and text
  messages of 256 B to 4 KiB, and 1.6% slower on the Silesia corpus.
- Dict compression is faster on small inputs, with byte-identical output:
  35-40% at 128-256 B, 20% at 512 B, 12% at 1 KB, and 3% at 2-16 KB on a
  stream of different messages. `DictCompressor` and `DictCompressorRef` reuse
  their main table across calls for inputs up to 1 KB instead of clearing it,
  and the dict probe skips checks the dict + input < 64 KB bound already
  covers.
- Bump the JSR/WASM package to `0.2.18`.

## [0.11.11] - 2026-10-17

### Added

- `decompress_into_uninit` decodes into `&mut [MaybeUninit<u8>]` and returns
  the initialized prefix. `decompress_append` appends to a `Vec` by decoding
  into its spare capacity. Neither zero-fills the output first. Both are also
  methods on `DecompressorRef` and `Decompressor`. Paranoid and 32-bit builds
  still zero-fill.

### Changed

- `decompress` and the `decompress` methods of `DecompressorRef` and
  `Decompressor` no longer zero-fill the new `Vec`.
- Paranoid builds of `lz4rip-decode` deny `unsafe_code` instead of forbidding
  it. One `unsafe` block remains, in `decompress_into_uninit`: it views the
  zero-filled caller buffer as bytes.
- `lz4rip-core`: `slice_copy` is generic over `T: Copy`. This bumps
  `lz4rip-core` to `0.6.0`.
- Bump the JSR/WASM package to `0.2.17`.

### Fixed

- `--features nightly` builds again on nightly 1.101 and newer, which
  stabilized `optimize_attribute`.

## [0.11.10] - 2026-09-27

### Changed

- Bump the JSR/WASM package to `0.2.16`.

### Fixed

- `FrameDecoder::read_to_end` reserves a frame's declared content size, up to
  128 MiB, before appending its first block. It used to grow the output block
  by block: a 10 MB frame decoded into a 16 MiB buffer after 8 reallocations.
- `FrameDecoder` sizes and zeroes its buffers for at most a frame's declared
  content size instead of the frame's maximum block size. A 2 KB frame that
  declared its size and used 4 MB blocks took 8.4 MB of heap and spent 99% of
  its decode time zeroing a 4 MB buffer.
- A reused `FrameDecoder` keeps its zeroed buffers across frames instead of
  zeroing them again for every frame.

## [0.11.9] - 2026-09-27

### Fixed

- Fix excessive compression CPU cost for small blocks introduced in 0.11.7
  by restoring faster match skipping, at the cost of slightly larger output.

## [0.11.8] - 2026-09-26

### Added

- Add the `fuzz_decoder_reuse` fuzz target. It checks that a reused
  `FrameDecoder` or block `Decompressor` decodes every input like a new one,
  including after malformed inputs.

### Changed

- Bump the JSR/WASM package to `0.2.14`.

### Fixed

- `FrameDecoder` abandons the current frame state after a read error. The next
  read expects a frame header at the reader's current position. Before, a retry
  skipped the failed block and could finish the frame without an error, and a
  reader replaced through `get_mut` failed valid frames with `BlockTooBig`.
- `FrameDecoder` no longer counts an uncompressed block toward `max_output`
  when reading or checking that block fails.
- `FrameDecoder` rejects a linked block that decodes to more than the frame's
  maximum block size. Once the 64 KB history window wrapped, such blocks were
  accepted. C lz4 rejects them.

## [0.11.7] - 2026-09-25

### Added

- Add `validate_block` and `validate_block_with_dict`: no-alloc raw block
  validation with exact decoded-size and dictionary checks, without
  reconstructing or retaining decoded bytes. A size mismatch returns the new
  `DecompressError::DecodedSizeMismatch`.
- Add `--small` to the benchmark and the `small_encode.svg` and
  `small_decode.svg` charts: 64 distinct Silesia slices per size, from 512 B
  to 1 MiB.

### Changed

- `Compressor` and `CompressorRef` reuse their hash table across calls only
  for inputs up to 1 KB (was 8 KB). Larger inputs clear it. On a stream of
  different messages this encodes 2-8 KB text 50-70% faster and XML and
  database records 10-25% faster. Incompressible input of that size encodes
  up to 26% slower.
- Inputs from 1 KB to 16 KB grow the skip step more slowly after misses.
  Short text compresses better: 2 KB slices of dickens at 1.17 instead of
  1.10.
- Faster decoding of long matches with offsets from 16 to 31: they take the
  wide copy path. 3-15% faster on Silesia slices from 512 B to 64 KB.
- Bump `lz4rip-core` to 0.5.6, `lz4rip-encode` to 0.10.7, and
  `lz4rip-decode` to 0.10.4, and raise the facade crate's dependency floors to
  those versions.
- Bump the JSR/WASM package to `0.2.13`.

## [0.11.6] - 2026-09-10

### Fixed

- Fix JSR package initialization after `deno bundle` by importing WASM and
  its generated bindings through the module graph.
- Decode concatenated frames with smaller block sizes or different block modes
  without failing debug assertions about buffer capacity.
- Continue reading past empty data blocks instead of returning premature EOF
  before later content and frame completion checks.
- Forward `FrameEncoder::flush` to the wrapped writer and propagate its errors.
- Keep `FrameEncoder` failed after write, flush, or finalization errors,
  including partial writes and `WouldBlock`. Discard the incomplete frame and
  create a new encoder after an error.

### Changed

- Bump the JSR/WASM package to `0.2.12`.

## [0.11.5] - 2026-08-22

### Changed

- Bumped `lz4rip-encode` to 0.10.6 and raised the facade crate dependency
  floor to that version.
- Bumped the JSR/WASM package metadata to 0.2.11.

## [0.11.4] - 2026-08-22

### Changed

- Bumped the JSR/WASM package metadata to 0.2.10.

### Fixed

- `CompressorRef` and `Compressor` now clear stale table offsets when their
  internal stream epoch overflows.

## [0.11.3] - 2026-08-07

### Added

- JSR/WASM frame compression and decompression APIs with dictionary and
  decompressed-size-limit options.
- First-class JSR/WASM `Dictionary` object for LZ4 frame dictionary bytes and
  dictionary IDs.
- `FrameDecoderOptions` and `FrameDecoder::with_options` for configuring
  dictionaries and capping total decompressed output across concatenated LZ4
  frames.

### Changed

- Bumped the JSR/WASM package metadata to 0.2.9.

### Fixed

- The JSR package now ships `lz4rip_wasm_bg.wasm` under the filename expected
  by wasm-bindgen glue, avoiding bundler warnings for a missing WASM asset.
- `FrameDecoder` now reads concatenated LZ4 frames as one full stream,
  including empty frames before later data.

## [0.11.2] - 2026-07-20

### Added

- 32-bit Linux CI coverage for block/frame compression and decompression,
  including dictionary training and dictionary compression.
- `CompressError::InputTooLarge` for 32-bit inputs or logical compression
  streams that exceed the target's addressable safety limits.

### Changed

- 32-bit targets use the paranoid-safe encode/decode internals by default.
- On 32-bit targets, compression stream-size checks now return errors instead
  of panicking.
- Bumped the JSR/WASM package metadata to 0.2.7.

## [0.11.1] - 2026-07-13

### Changed

- Functions with caller-upheld preconditions are now `unsafe fn` in
  default builds. Each unsafe operation inside the body requires its own
  explicit `unsafe {}` block (`#![deny(unsafe_op_in_unsafe_fn)]`).
  Callers wrap each call in `paranoid_unsafe_call!(...)`, a
  cfg-conditional macro that expands to `unsafe { expr }` in default
  builds and passes through `expr` in paranoid builds.

## [0.11.0] - 2026-07-11

### Added

- `Copy` derive on `FrameInfo`.

### Changed

- The decompressor validates that the sink position does not exceed
  capacity at entry, catching corrupted state before the hot loop.
- Updated the JSR publish workflow to run `jsr publish` from GitHub
  Actions for provenance-backed CI publishing.
- Bumped JSR package `@paddor/lz4rip` to 0.2.5.

## [0.10.2] - 2026-07-07

### Changed

- `lz4rip-encode` marks the doc-hidden `compress_into_sink_with_table`
  frame-encoder plumbing as `unsafe` in default builds and documents the
  caller-owned `HashTableU32` stream invariants. The `paranoid` build keeps
  the same plumbing safe because it uses bounds-checked memory accesses.
- The main benchmark corpus now uses the standard Silesia corpus plus
  `hdfs.json`. Only `hdfs.json` remains tracked under `corpus/`; small test
  fixtures are generated in the test helper.
- Refreshed x86_64 benchmark charts from the Silesia-plus-HDFS cache and
  updated checked-in benchmark labels.
- Bumped the JSR/WASM package metadata to 0.2.4 for the `jsr-publish`
  workflow.
- Expanded JSR/WASM tests for reusable decompression, dictionary reuse,
  consumed trainers, corrupt input, and exact output-size validation. The
  `jsr-publish` workflow now runs Deno tests before publishing.

## [0.10.1] - 2026-07-05

### Added

- Frame dictionary compression now supports `BlockMode::Linked`, so blocks after the first can reference previous decoded blocks instead of only the external dictionary.

## [0.10.0] - 2026-07-04

### Added

- `paranoid` feature: compiles every crate with `#![forbid(unsafe_code)]`, replacing each unchecked memory op with a safe twin of the same signature. No `unsafe` at all; byte-for-byte compatible with the default build.
- Const-generic hash table size. `CompressorRefN`, `DictCompressorRefN`, `CompressorN`, and `DictCompressorN` take a compile-time entry count `N` (power of two, at least `MIN_ENTRIES` = 256) for memory-constrained targets, e.g. `CompressorRefN::<512>::new()` for a 2 KB table. The standard `CompressorRef`/`DictCompressorRef`/`Compressor`/`DictCompressor` are aliases at the default 8 KB size. `N` is validated at compile time.

### Changed

- Split the compressor into separate no-dict and dict types. `CompressorRef::with_dict(d)` becomes `DictCompressorRef::new(d)` and `Compressor::with_dict(d)` becomes `DictCompressor::new(d)` (breaking). `CompressorRef` no longer has a lifetime parameter. The decompressor's `with_dict` is unchanged.
- Removed the self-referential `from_raw_parts` from the owning compressor; the dictionary and hash tables are now sibling fields. `crates/encode/src/compressor.rs` is now `#![forbid(unsafe_code)]`. The isolated-unsafe boundary is now 15 blocks in 3 modules (was 16 in 4).
- Renamed crate-private fast-path helpers from `*_unchecked` to `*_inbounds` where the name describes the caller precondition rather than the default implementation.
- Paranoid encoder: remove saturating arithmetic from the safe match-length loop after validating the in-bounds precondition with debug assertions.
- Rust 2024 edition.

### Fixed

- Dictionary decompression no longer panics on corrupt input where a match spans the external dictionary and continues into the output with a remainder shorter than the match offset. `SliceSink::extend_from_within_overlapping` now clamps its overlap seed to the remainder (matching `copy_within_overlapping`), so such input returns an error instead of overshooting the output buffer. Found by `fuzz_decomp_corrupt_block`.
- The internal `HashTable` trait and generic `compress_internal` entry point are no longer re-exported. The frame encoder now uses a concrete `HashTableU32` wrapper, so downstream safe code cannot corrupt hash-table invariants that guard unchecked match reads.
- The generic `decompress_internal` entry point is no longer re-exported. The frame decoder now uses a concrete `SliceSink` wrapper, so downstream safe code cannot supply a `Sink` whose capacity does not match the output slice trusted by the unsafe fast path.

## [0.9.3] - 2026-06-28

### Changed

- Dictionary compression: read-only path for inputs <= 256 bytes skips hash table writes and uses the dict table as the sole match source.
- Dictionary compression: probe dict table before main table, restructure to keep `input_stream_offset` live in a register across both checks.
- Unchecked hash reads in `HashTableU32U16` and `HashTableU32`, eliminating bounds checks that pinned `input.len()` in a GPR. Shrinks `compress_with_dict_table` by 168 bytes.
- Drop `shrink_to_fit()` on compress return vecs.

### Fixed

- Skip slow tests (30K+ byte inputs) under miri.

## [0.9.2] - 2026-06-27

### Changed

- Exclude `jsr/` from crate package.

## [0.9.1] - 2026-06-27

### Added

- Compile-time static assertion that `Compressor` does not implement `Clone` (self-referential struct; cloning would be UB).
- 16 adversarial dictionary compression tests covering boundary-crossing matches, compressor reuse, corrupted/wrong-dict decompression, edge sizes, and the u16 table fallback. All pass under miri.

## [0.9.0] - 2026-06-24

### Security

- Bound `read_integer` loop to prevent CPU-time DoS on crafted streams with long runs of 0xFF continuation bytes.
- `get_maximum_output_size` saturates to `usize::MAX` on 32-bit overflow instead of truncating.
- Enforce `Compressor` drop order with `ManuallyDrop` and explicit `Drop` impl (previously relied on field declaration order).

### Added

- `Decompressor::new()` constructor and `Default` impl for decompression without a dictionary.
- JSR/WASM package (`@paddor/lz4rip`): LZ4 block compression compiled to WebAssembly with dictionary support.

### Fixed

- Dead code on `wasm32`: gated `get_batch_arch` and `U32_HASH_BYTES` to 64-bit targets.

## [0.8.5] - 2026-06-20

- Added `SECURITY.md` with private vulnerability reporting instructions.

## [0.8.4] - 2026-06-20

- Updated DESIGN.md and SAFETY.md for the crate split: file paths, unsafe block inventory, compile-time specialization, 32-bit hash fallback, crate split rationale section.
- Chart legend: "encapsulated unsafe" replaces "safe API".

## [0.8.3] - 2026-06-19

- Removed `doc/charts/**/*.svg` from the facade crate's `include` list. Charts use absolute GitHub URLs and were dead weight (~89 KB).
- Added `README.md` to `lz4rip-core`, `lz4rip-encode`, and `lz4rip-decode` subcrates.

## [0.8.2] - 2026-06-19

### Fixed

- **Soundness**: `VerifiedSliceSink` was `#[doc(hidden)] pub` with a safe constructor, but its `Sink` methods used `get_unchecked_mut`. Safe code could construct one and trigger OOB writes. Removed the pub re-export; the frame module now uses `SliceSink` instead.
- **Soundness**: `HashTable::get_at`/`put_at` were safe trait methods using `get_unchecked` on fixed-size arrays. `HashTableU32` was `#[doc(hidden)] pub`, so external code could call `get_at(999999)` and read OOB. Switched to checked indexing.
- **Soundness**: `HashTable::get_hash_at_unchecked` did unchecked pointer reads from safe code. Replaced per-type unsafe implementations with a default impl that delegates to the checked `get_hash_at`.
- Hardened `count_same_bytes_unchecked`: replaced `source.len() - candidate` with `saturating_sub` to prevent wrapping on precondition violation.
- Expanded safety comment on `Compressor` to document all five invariants for the self-referential `from_raw_parts`.

## [0.8.1] - 2026-06-18

### Fixed

- `AutoFinishEncoder::write`/`flush` now return `io::Error` instead of panicking when called after `finish()`.
- `FrameDecoder::read_block` now returns `io::Error` instead of panicking when no frame header has been read.
- Removed dead code: unused `MATCH_LEN_MASK` constant, stale `#[allow(dead_code)]` on `HashTableU32::reposition`.
- Fixed clippy pedantic lints: unreadable numeric literals, uninlined format args, unnecessary semicolon, `doc_markdown` backticks.

### Added

- `#[must_use]` on `compress()`, `get_maximum_output_size()`, `CompressorRef::new()`, `CompressorRef::with_dict()`.

## [0.8.0] - 2026-06-18

### Breaking

- `Decompressor::new(dict)` renamed to `Decompressor::with_dict(dict)`, restoring the v0.5 constructor name. Same rename on `DecompressorRef`.

### Changed

- Chart legend: "lz4rip (safe API, Rust)".

## [0.7.0] - 2026-06-18

### Breaking

- `Compressor<'a>` renamed to `CompressorRef<'a>` (no-alloc, borrows dictionary).
- `Decompressor<'a>` renamed to `DecompressorRef<'a>` (no-alloc, borrows dictionary).

### Added

- `Compressor` (no lifetime parameter, requires `alloc`): owns dictionary as `Vec<u8>`, restoring the v0.5 ergonomic API. Wraps `CompressorRef` internally with one contained `unsafe` for the self-referential borrow.
- `Decompressor` (no lifetime parameter, requires `alloc`): owns dictionary as `Vec<u8>`, delegates to `DecompressorRef` per call. Zero `unsafe`.

## [0.6.0] - 2026-06-18

### Breaking

- `Compressor` is now `Compressor<'a>`: borrows the dictionary (`&'a [u8]`) instead of cloning into `Vec<u8>`. `Compressor::new()` returns `Compressor<'static>`. Code that stored `Compressor` in a struct without a lifetime parameter needs updating.
- `Decompressor` is now `Decompressor<'a>`: borrows the dictionary instead of cloning. Same migration as `Compressor`.

### Added

- No-alloc support for block compress and decompress. Hash tables are stack-allocated (~8 KB) when the `alloc` feature is off. All `_into` functions, `Compressor`, and `Decompressor` work without `alloc`.
- `alloc` feature flag on `lz4rip`, `lz4rip-encode`, and `lz4rip-decode`. `std` implies `alloc`. Without `alloc`, `compress()`/`decompress()` (Vec-returning), and `DictTrainer` are unavailable.
- `compress_into_with_dict(input, output, dict)` free function for one-shot dictionary compression without a `Compressor` struct.
- CI: `cargo check --no-default-features` for encode, decode, and facade crates.

## [0.5.2] - 2026-06-17

- Fixed nightly clippy: removed duplicated `#[forbid(unsafe_code)]` attributes in `lz4rip-encode` and `lz4rip-decode` (redundant with crate-level `#[forbid]` on `mod` declarations), added `Default` impl for `HashTableU32`

## [0.5.1] - 2026-06-16

- Fixed version in README dependency example

## [0.5.0] - 2026-06-16

### Changed

- Split into workspace: `lz4rip-core`, `lz4rip-encode`, `lz4rip-decode`. Encoder and decoder are separate LLVM compilation units, eliminating the LTO poisoning class of regressions (dead encoder code shifting register allocation in the decoder). Public API unchanged.
- Decompress: `likely()` hint on fast-path gate. Previously a dead end due to register allocation interference when encoder and decoder shared a module; the crate split makes it effective. 4-17% decompress improvement across Silesia corpus, gap vs C lz4 drops from 10-33% to 2-21%.

## [0.4.0] - 2026-06-11

### Breaking

- Removed legacy frame decoding (`LZ4F_LEGACY_MAGIC_NUMBER`, `FrameInfo::is_legacy_frame()`, `BlockSize::Max8MB`). Only standard LZ4 frames (magic `0x184D2204`) are supported.

### Changed

- Hash tables are 8 KB across the board: 4K×u16 (8 KB) for inputs below 64 KB, 2K×u32 (8 KB) above. Half the 16 KB that C lz4 and lz4_flex use.
- `Compressor` uses epoch-based table reuse for inputs up to 8 KB, skipping the hash table clear between calls
- `Compressor::with_dict` uses dual 2K×u16 tables (8 KB total): a cleared main table and a read-only pristine table probed on main-table miss. Falls back to single-table path when dict+input exceeds u16 range.
- `Compressor` internals restructured as `Plain`/`Dict` enum, each variant holds only the tables it needs
- `compress_internal` is self-contained (no `Option<&T>` dict_table parameter in the hot loop). Separate `compress_with_dict_table` for the dual-table dict path.

### Added

- `DictTrainer`: COVER-based dictionary trainer for block compression. Collects samples, selects high-frequency segments, outputs a raw dict for `Compressor::with_dict`

## [0.3.1] - 2026-06-08

- Added `categories = ["compression"]` to Cargo.toml metadata

## [0.3.0] - 2026-06-07

### Breaking

- Removed `compress_prepend_size` and `decompress_size_prepended` (free functions and `Compressor`/`Decompressor` methods). The 4-byte-size-prefixed block format was non-standard. Callers who need a size prefix can prepend it themselves.
- Removed `uncompressed_size` helper from `block` module.

## [0.2.1] - 2026-06-05

- README: moved performance charts to top, added sweep chart, moved CVE table to SAFETY.md
- Bench: pipeline_chart filters inputs to displayed codecs (fixes stray json_1k.json on aarch64)
- Charts: unified widths (summary/pipeline/sweep 850px, dict2k 400px)

## [0.2.0] - 2026-06-05

- Decompress: inline wildcopy for literals (32B chunks) and matches (tiered 8/16/32B), replacing memmove calls
- Decompress: fast-path-v2 handles short-literal/long-match tokens inline, avoiding the fully bounds-checked slow path
- Decompress: unified 16B literal / 18B match copy width on both x86_64 and aarch64 (aarch64 geomean vs C lz4: 1.61x -> 1.07x)
- Decompress: removed dead `wild_copy_32` and `wild_match_copy_32` (aarch64-only, replaced by unified paths)
- Bench: added lz4_flex unsafe (v0.11, crates.io) as fourth benchmark codec
- Bench: added `--sweep` mode for input-size sweep charts (64B-1MB synthetic JSON, with/without dict)
- README: replaced compress_prepend_size example, added function overview, dictionary and frame examples

## [0.1.0] - 2026-06-05

- Originally derived from PSeitz/lz4_flex
- Remove all unsafe code paths (safe-encode/safe-decode features)
- VerifiedSliceSink: pre-verified capacity eliminates per-write bounds checks
- Hash table: 5-byte hash, 8K U16 entries, unchecked lookups
- Decompress: offset>=8 fast path with copy_nonoverlapping
- Dictionary support for blocks and frames
- forbid(unsafe_code) on compress, decompress, sink, frame modules
- Benchmark suite with pipeline chart generation
