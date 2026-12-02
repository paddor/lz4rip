# Design

How lz4rip differs from C lz4 and lz4_flex, and why. Numbers are from x86_64
(i7-8700B) unless noted. [CHANGELOG.md](CHANGELOG.md) has the measurements
behind each change.

## Skip acceleration

After a failed match, the compressor skips ahead with a growing step: one more
byte every `1 << INCREASE_STEPSIZE_BITSHIFT` misses. C lz4 uses 6 (after 64
misses), lz4_flex 5, lz4rip 3 (after 8), and the standard profile 5 below
64 KiB and 4 from 64 KiB. On Silesia the default's 3 compresses
incompressible data 3.4x as fast and text 11% faster than C lz4's 6, for
about 8 pp worse ratio on text. Compress plus transfer breaks even with C
lz4's setting at 50 MB/s and takes 8% less time at 1 GB/s. For data that
is stored or slower links, use the [standard](#standard-profile) or
[ratio](#ratio-profile) profile.

## Hash tables

| Table | Value | Default | Used for |
|---|---|---|---|
| `HashTableU32U16<N>` | `u16` | 4096 entries, 8 KB | dict + input under 64 KB |
| `HashTableU32<N>` | `u32` | 2048 entries, 8 KB | everything else |

8 KB is half of C lz4's and lz4_flex's tables. `N` is a const generic, a power
of two of at least 256 (`MIN_ENTRIES`). A smaller table costs ratio, never
correctness: 256 entries add about 1% output on messages up to 1 KB, and
20-30% from 34 KB. Presets: `DictCompressorRefN::<256>` (512 B per table) with
a dict, `CompressorRefN::<256>` or `<512>` (1-2 KB) without.

Tables are reused across calls instead of cleared where that is faster:

- **No dict, up to 1 KB** (`EPOCH_THRESHOLD`): the stream offset advances, so
  old entries fail the candidate test. From 512 B, only while inputs barely
  compress. On compressible input the stale test mispredicts, and the clear
  is cheaper.
- **Dict, dict + input under 64 KB**: a main table for the input, probed
  first, and a read-only pristine table of the dict. Inputs up to 1 KB reuse
  the main table from a base that advances per call. Inputs up to 128 B probe
  only the pristine table.
- **Dict, dict + input from 64 KB**: a fresh `HashTableU32` seeded from the
  dict. The dict then helps about the first 64 KB of output.

With `alloc`, tables are zeroed by writing, not by `calloc`. Fresh `calloc`
pages map the shared zero page, and the compressor reads each entry before it
writes it, so each page faults twice. That cost 10% on 64 KiB frames.

One-shot calls below 64 KiB keep their table on the stack, as C lz4 does by
default, and heap tables start on a cache line. `malloc` aligns to 16 bytes:
zeroing an 8 KB table 16 bytes past a 32-byte boundary filled the store
buffer twice as often, and a one-shot compression of 256 B took 12% longer.
Which offset a call got depended on what the program had allocated before.
Without the allocation, one-shot calls are about 50% faster at 64 B and
25-35% at 256 B.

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
| `SKIP` | skip shift: 3, or 6 for the ratio profile |
| `FILL` | index match starts and ends (ratio profile) |
| `S: Sink` | output sink |

`compress_with_dict_table` runs the two-table dict path. Both loops hash the
next position while they check the current one, as C lz4 does.

The decoder has two loops, like C lz4's `LZ4_FAST_DEC_LOOP`. The fast loop
takes literal and match lengths with at most one extension byte and offsets
from 8 (or a match fully in the dict), while both buffers have headroom. It
also finishes a block that ends in literals, the shape of small
incompressible messages. The general path decodes any other token with
checked reads.

## AArch64

- **Decoder:** the fast loop reads the next token together with the match
  offset, so the next iteration does not wait for a load. On an Apple M5,
  16 KiB XML and NCI blocks decode 21% and 27% faster. On Coffee Lake it was
  slower, so x86 does not use it.
- **Encoder:** ratio-profile paths with a stream offset (frame blocks, a dict
  with more than 64 KiB of dict + input) test the input and the dict
  candidate at once, with reads clamped to valid positions, then pick the
  source. Both loads issue before the branch. On the M5, ratio frames of
  Silesia compress 11-29% faster (geomean per block mode). Output does not
  change.

## No unsafe

Every crate is `#![forbid(unsafe_code)]`. The hot loops keep few bounds
checks, because each read sits under a test the compiler can see:

- An input candidate must lie below `next_cur`, which just passed the loop's
  exit test. A dict candidate is a `u16` with `candidate + 4 <= dict.len()`.
- Output goes through `rest`, the unwritten tail of the output slice. A short
  sequence takes one `first_chunk_mut::<19>()` test.
- The decoder copies fixed-size chunks. Positions are 32-bit, so `pos + k`
  cannot wrap, and the fast loop's two headroom tests cover every chunk.
  Windows are sliced so their length is the checked quantity.
- On inputs over 64 KiB the caller's dispatch lets LLVM drop the length test
  the check elimination needs. `core::hint::black_box(input)` keeps it.
- Some always-true tests stay. Removing them cost 3-10% in branch misses.

Against the former `unsafe` builds, the safe encoder and decoder are 0.7% and
1.6% slower on Silesia. Small inputs range from 9% slower (512 B-1 KiB
compression) to 26% faster (256 B-4 KiB text decoding). `get_maximum_output_size` is
C lz4's bound, `n + n / 255 + 16`.

`decompress` and `decompress_append` zero-fill the new bytes, then decode:
8-14% slower than decoding into spare capacity. A literal-only block, as
incompressible input gives, skips the fill. Sizes from 128 KiB are capped at
`255 * input.len()`, the most a block can decode to, since callers often read
them from untrusted headers.

`compress_append` cannot write into spare capacity either, and
zero-filling the worst case first touches every page of a fresh buffer.
It reserves the worst case but zero-fills 64 KiB at a time. When a
sequence or the final literal run may not fit, the compress loop records
it and returns; `Out::drive` zero-fills more, writes it and calls the loop
again, which resumes after it, so the bytes equal a fixed buffer's. Only a
sequence that fails the short form's 19-byte test is checked: checking
every sequence cost 6%. For a `Sink`, `Out::GROWS` is false and none of
this is compiled. On 2 MiB chunks into fresh buffers, this takes 10% less
time than zero-filling the worst case, with half the page faults.

## Dictionary compression

The dict is hashed once, every 3rd position, into the pristine table. Each
input probes its own main table first, then the pristine table, as C lz4 does:
matches within the input are usually longer. Inputs up to 128 B probe only the
pristine table.

The 129-256 B range trades speed for ratio on purpose: 12-16% smaller output
on compressible Silesia slices with a 2 KB dict, for 29-70% more time. At 256 B
it still compresses 2.3x as fast as C lz4.

Dicts over 64 KB are trimmed to their last 64 KB. Dicts under 4 bytes are
ignored. Dict and no-dict compressors are separate types, so a no-dict one
carries one table.

## Profiles

`Profile` picks the search: `Fast` (the default), `Standard` or `Ratio`. The
one-shot calls (`Profile::compress*`), `Compressor::with_profile`,
`DictCompressor::with_profile` and `FrameEncoder::profile` take it. The
owning compressors hold one state per profile and branch on it once per
call. `with_profile` exists only on the default-size aliases, and
`CompressorRef(N)`, `DictCompressorRef(N)` and the `N` of
`CompressorN`/`DictCompressorN` stay `Fast`: they are the no-alloc and
small-table paths. The older `compress_ratio*`, `RatioCompressor`,
`RatioDictCompressor` and `ratio_profile` are the same as `Profile::Ratio`.

## Standard profile

`Standard` runs `compress_core` with lz4_flex's settings below 64 KiB of
input: the 4K-entry `u16` table with a 4-byte hash, skip shift 5. From
64 KiB and for frame blocks it keeps lz4_flex's 4K-entry `u32` table (16 KB)
and 5-byte hash, with skip shift 4. Its `Compressor` makes each table on the
first input that needs it, and reuses the small one across calls up to
256 B. Its `DictCompressor` uses the default's dictionary tables with the
4-byte hash and the same two skip shifts.

Below 64 KiB its output is lz4_flex's, except sometimes at the end of an
input: lz4rip stops searching when the next position passes the limit, as C
lz4 does, lz4_flex one probe later (142 bytes over 19,438 small files). From
64 KiB, on the Silesia files, it writes 0.7% more than lz4_flex and
compresses 17% faster, 3.8x on x-ray. Against `Fast` it writes 5-7% less and
compresses 12-40% more slowly, half as fast on x-ray. `Fast` stays the
default: it wins compress plus transfer above 20-55 MB/s for messages and
140-170 MB/s for larger inputs.

Tried and dropped:

- Skip shift 5 from 64 KiB too. It writes lz4_flex's bytes there, but
  compresses media only 16% faster than lz4_flex instead of 28%, and x-ray
  1.25x instead of 3.6x.
- Skip shift 4 and the 5-byte hash below 64 KiB: 1.4-2.8% larger than
  lz4_flex on 256 B-16 KiB slices, 5% on short-word text.
- Shift 5 that switches to the default's step growth after 64-512 misses.
  x-ray compressed up to 9x as fast as with lz4_flex, but the extra step
  arithmetic on every probe cost compressible data 5-11 points of speed.
- Keeping the skip step after a match shorter than 8 bytes instead of
  resetting it. On media, 45% of matches are 5-7 bytes long and each reset
  costs 32 single-step probes at shift 5, but it made media only 20% faster
  than lz4_flex instead of 15%.
- An 8K-entry table (32 KB) with skip shift 4: 1% smaller than lz4_flex, but
  no faster on VM images.

## Ratio profile

`compress_ratio`, `RatioCompressor`, `RatioDictCompressor` and
`FrameEncoder::ratio_profile` trade compression speed for smaller output, for
formats that must stay LZ4. They run `compress_core` with other parameters:

| Input (with dict) | Table | Hash | `SKIP` | `FILL` |
|---|---|---|---:|---|
| up to 4 KiB | 4K x `u16` (8 KB) | 4 bytes | 6 | no |
| 4-64 KiB | 16K x `u16` (32 KB) | 5 bytes | 6 | yes |
| from 64 KiB, frame blocks | 16K x `u32` (64 KB) | 5 bytes | 6 | yes |

Up to 4 KiB these are C lz4's settings. `FILL` indexes two positions after
each match start and two before its end, as C lz4's MID mode does. The search
stays one pass, one probe per position. `RatioCompressor` reuses its small
table for inputs up to 256 B, which made 64 B inputs 2x as fast.
`RatioDictCompressor` hashes the dict once per size class and copies that
table per input: 3.6-4.3x as fast at 64 B as hashing the dict per input.

Ratio output decodes 4-22% slower than default output: more matches, and
shorter ones.

Tried and dropped:

- 4-byte hash above 4 KiB: larger output, slower.
- 32K or 64K entries: 0.2-0.6 pp smaller output per doubling, 5-11% slower.
- Lazy matching at `cur + 1`: the gain and cost of one table doubling.
- Skip shift 4 or 5: 0.1-0.3 pp larger output for 1-4% speed.

### C lz4's HC levels and MID

C lz4's HC API maps its level to a search (lz4 1.10, `lz4hc.c`):

| Level | Search |
|---|---|
| 1-2 | MID: one probe in each of two tables |
| 3-9 | hash chain, 4 to 256 earlier positions |
| 10-12 | optimal parser |

MID is a single pass with two 16K-entry tables (128 KB): one keyed by 7 bytes,
one by 4. It also probes `ip + 1` on short matches and indexes positions
inside each match. Its skip grows slowly, so it is slow on incompressible
input. The ratio charts compare against level 2 because it is the fastest HC
level and the same kind of search as the ratio profile.

## Frames

The frame code wraps the block code.

- A frame's first independent block under 64 KiB compresses as the block API
  does, with no table of its own. Later blocks, linked blocks and larger
  blocks share one table. It is not cleared between blocks: positions keep
  growing, so entries from earlier independent blocks fail the range test.
- The decoder decodes into initialized memory, so it zeroes its output, but
  only up to each block's decode limit. Without a declared content size the
  first limit is 8x the compressed block (`FIRST_LIMIT_EXPANSION`). A block
  that decodes to more is decoded again with the full limit.
- Buffers grow as a frame's data needs them, from 1 KiB, instead of reserving
  whole blocks per frame. `read_to_end` trusts a declared content size for up
  to 16x what has decoded (`RESERVE_EXPANSION`).
- The encoder frees its table last. Freed first, at the heap top, it made
  glibc trim and regrow the heap twice per frame.

## Crate split

Four crates: `lz4rip` (facade, frame format), `lz4rip-core` (`Sink`, errors),
`lz4rip-encode` and `lz4rip-decode`. Separate encode and decode crates are
separate LLVM codegen units, so dead code in one path cannot shift register
allocation in the other (a 1.8x LTO regression before the split). Users
depend on `lz4rip` alone.

## Scope

LZ4-HC, LZ4-OPT and LZ4-MID are out of scope. The ratio profile stays a
single-pass search with one table. Use zstd ([zrip](https://github.com/paddor/zrip))
when ratio matters and the format is free.
