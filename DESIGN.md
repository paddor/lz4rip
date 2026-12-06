# Design

How lz4rip differs from C lz4 and lz4_flex, and why.
[CHANGELOG.md](CHANGELOG.md) has the measurements.

## Skip acceleration

After a failed match, the compressor skips ahead with a growing step: one more
byte every `1 << SKIP` misses. C lz4 uses 6, lz4_flex 5. The `Fast` profile
uses 3, so incompressible input passes through several times faster, for a
few points of ratio. `Standard` uses 6 below 64 KiB (5 up to 256 B) and 4
above, `Ratio` 6.

## Hash tables

| Table | Value | Default | Used for |
|---|---|---|---|
| `HashTableU32U16<N>` | `u16` | 4096 entries, 8 KB | dict + input under 64 KB |
| `HashTableU32<N>` | `u32` | 2048 entries, 8 KB | everything else |

8 KB is half of C lz4's and lz4_flex's tables. `N` is a const generic power of
two, at least 256 (`MIN_ENTRIES`). A smaller table costs ratio, never
correctness.

Tables are reused across calls where that beats clearing them:

- **No dict, up to 1 KB** (`EPOCH_THRESHOLD`): the stream offset advances, so
  old entries fail the candidate test.
- **Dict + input under 64 KB**: a main table for the input, probed first, and
  a read-only pristine table of the dict. Inputs up to 1 KB reuse the main
  table from a base that advances per call; with `Fast`, inputs up to 128 B
  probe only the pristine table.
- **Dict + input from 64 KB**: a fresh `HashTableU32` seeded from the dict.

Tables are zeroed by writing, not by `calloc`: a fresh `calloc` page faults
once on the read and again on the write. One-shot calls below 64 KiB keep
their table on the stack. Heap tables start on a cache line.

A one-shot call zeroes a fresh table, and on small inputs that costs more
than the search. Without a dict, `Fast` and `Standard` size it to the input:
256 entries up to 128 B (`ONE_SHOT_TINY`), 1024 up to 512 B
(`ONE_SHOT_SMALL`). That is two entries per input byte, the cap zstd puts on
its hash table for small inputs.

## 5-byte hash

C lz4 hashes 4 bytes with a 32-bit constant. lz4rip hashes 5 bytes of an
8-byte load with a 64-bit prime: fewer collisions in 2K-4K entry tables. The
hash uses `u64` math on a little-endian view, so output does not depend on
pointer width or endianness.

## Specialization

One `#[inline(never)]` encoder loop, `compress_core`, compiles once per path:

| Parameter | Effect |
|---|---|
| `T: HashTable` | value width, entry count, hash |
| `USE_DICT` | dictionary lookups |
| `HAS_OFFSET` | stream offset (epoch reuse, frames, dicts) |
| `READONLY` | probe the pristine dict table only (inputs up to 128 B) |
| `NEAR` | dict and input fit one 64 KiB window: no distance test |
| `SKIP` | skip shift |
| `FILL` | index match starts and ends (ratio profile) |
| `S: Sink` | output sink |

`compress_with_dict_table` runs the two-table dict path. Both loops hash the
next position while they check the current one, as C lz4 does.

The decoder has two loops, like C lz4's `LZ4_FAST_DEC_LOOP`. The fast loop
handles lengths with at most one extension byte, offsets from 8 and blocks
that end in literals, while both buffers have headroom. The general path
decodes any other token with checked reads.

## AArch64

- **Decoder:** the fast loop reads the next token together with the match
  offset, so the next iteration does not wait for a load. x86 does not use
  this.
- **Encoder:** ratio paths with a stream offset test the input and the dict
  candidate at once, with clamped reads, so both loads issue before the
  branch.

## No unsafe

Every crate is `#![forbid(unsafe_code)]`. The hot loops keep few bounds
checks, because each read sits under a test the compiler can see:

- An input candidate lies below `next_cur`, which just passed the loop's exit
  test. A dict candidate is a `u16` with `candidate + 4 <= dict.len()`.
- Output goes through `rest`, the unwritten tail of the output slice. A short
  sequence takes one `first_chunk_mut::<19>()` test.
- The decoder copies fixed-size chunks at 32-bit positions, and the fast
  loop's two headroom tests cover every chunk.
- On inputs over 64 KiB, `core::hint::black_box(input)` keeps the length test
  that check elimination needs.

`get_maximum_output_size` is C lz4's bound, `n + n / 255 + 16`.

`decompress` and `decompress_append` zero-fill the new bytes, then decode. A
literal-only block skips the fill. Sizes from 128 KiB are capped at
`255 * input.len()`, since callers often read them from untrusted headers.

`compress_append` reserves the worst case but zero-fills 64 KiB at a time.
When a sequence may not fit, the loop returns, `Out::drive` grows the buffer
and the loop resumes, so the output equals a fixed buffer's. A `Sink` compiles
none of this.

## Dictionary compression

The dict is hashed once, every 3rd position, into the pristine table. Each
input probes its own main table first, then the pristine table, as C lz4 does.
With `Fast`, inputs up to 128 B skip the main table: from 129 B, indexing the
input gives smaller output for more time. Dicts over 64 KB are trimmed to
their last 64 KB; dicts under 4 bytes are ignored. Dict and no-dict
compressors are separate types, so a no-dict one carries one table.

## Profiles

`Profile` selects `Fast` (the default), `Standard` or `Ratio` for one-shot
calls, `Compressor::with_profile`, `DictCompressor::with_profile` and
`FrameEncoder::profile`. The owning compressors keep the `Fast` state inline
and box the others. `CompressorRef`, `DictCompressorRef` and the `N`-sized
types are `Fast` only.

## Standard profile

| Input (with dict) | Table | Hash | `SKIP` |
|---|---|---|---:|
| up to 256 B | 4K x `u16` (8 KB) | 5 bytes | 5 |
| below 64 KiB | 4K x `u16` (8 KB) | 5 bytes | 6 |
| from 64 KiB, frame blocks | 4K x `u32` (16 KB) | 5 bytes | 4 |

One-shot calls without a dict use smaller tables up to 512 B (see
[Hash tables](#hash-tables)).

Below 64 KiB it skips as C lz4 does, except that inputs up to 256 B skip
faster: there the slower skip cost more time than it saved bytes. lz4_flex
hashes 4 bytes below 64 KiB, which finds 4-byte matches. Each saves at most a
byte and costs the decoder a sequence, so `Standard` writes about lz4_flex's
size in fewer, longer matches. From 64 KiB the table is lz4_flex's, with a
faster skip. Its `Compressor` makes each table on first use. Its
`DictCompressor` uses the default's dictionary tables, but also searches
inputs of up to 128 B, which the default matches only against the dictionary.

## Ratio profile

`Ratio` trades compression speed for smaller output, for formats that must
stay LZ4:

| Input (with dict) | Table | Hash | `SKIP` | `FILL` |
|---|---|---|---:|---|
| up to 4 KiB | 4K x `u16` (8 KB) | 4 bytes | 6 | no |
| 4-64 KiB | 16K x `u16` (32 KB) | 5 bytes | 6 | yes |
| from 64 KiB, frame blocks | 16K x `u32` (64 KB) | 5 bytes | 6 | yes |

Up to 4 KiB these are C lz4's settings. `FILL` indexes two positions after
each match start and two before its end, as C lz4's MID mode does. The search
stays one pass, one probe per position. `RatioCompressor` reuses its small
table for inputs up to 256 B. `RatioDictCompressor` hashes the dict once per
size class and copies that table per input.

### C lz4's HC levels and MID

| Level | Search |
|---|---|
| 1-2 | MID: one probe in each of two tables |
| 3-9 | hash chain, 4 to 256 earlier positions |
| 10-12 | optimal parser |

MID is a single pass with two 16K-entry tables, keyed by 7 and 4 bytes. It
also probes `ip + 1` on short matches and indexes positions inside each
match. The charts compare against level 2, the fastest HC level and the same
kind of search as the ratio profile.

## Frames

- A frame's first independent block under 64 KiB compresses as the block API
  does. A frame's other first blocks, and independent blocks from 64 KiB,
  compress from a clean table without stream offsets. Other blocks share the
  table uncleared: positions keep growing, so old entries fail the range
  test. A kept encoder clears the table when a new frame first uses it.
- The decoder zeroes its output only up to each block's decode limit: 8x the
  compressed block without a declared content size (`FIRST_LIMIT_EXPANSION`).
  A block that decodes to more is sized by a scan of its sequences
  (`decoded_len`) and decoded again; if that fails, with the full block
  size, so errors match an unlimited decode.
- Buffers grow as a frame's data needs them. `read_to_end` trusts a declared
  content size for up to 16x what has decoded (`RESERVE_EXPANSION`).
- The encoder frees its table last, so glibc does not trim and regrow the
  heap per frame.

## Crate split

Four crates: `lz4rip` (facade, frame format), `lz4rip-core` (`Sink`, errors),
`lz4rip-encode` and `lz4rip-decode`. Separate encode and decode crates are
separate LLVM codegen units, so dead code in one path cannot shift register
allocation in the other. Users depend on `lz4rip` alone.

## Scope

LZ4-HC, LZ4-OPT and LZ4-MID are out of scope. The ratio profile stays a
single-pass search with one table. Use zstd
([zrip](https://github.com/paddor/zrip)) when ratio matters and the format is
free.
