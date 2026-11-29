//! LZ4 block compression.

use core::fmt;

use crate::hashtable::HashTable;
use crate::hashtable::{count_same_bytes, first4, rd32, rd64, rd64_upto};
#[cfg(feature = "alloc")]
use alloc::vec;
use lz4rip_core::CompressError;
use lz4rip_core::END_OFFSET;
use lz4rip_core::LZ4_MIN_LENGTH;
use lz4rip_core::MAX_DISTANCE;
use lz4rip_core::MFLIMIT;
use lz4rip_core::MINMATCH;
use lz4rip_core::Sink;
use lz4rip_core::SliceSink;
use lz4rip_core::WINDOW_SIZE;
use lz4rip_core::slice_copy;

#[cfg(feature = "alloc")]
use alloc::vec::Vec;

pub(crate) use crate::hashtable::HashTableU32;
pub(crate) use crate::hashtable::HashTableU32U16;
pub use crate::hashtable::{DEFAULT_DICT_ENTRIES, DEFAULT_NODICT_ENTRIES, MIN_ENTRIES};

/// Inputs up to this size reuse the no-dict hash table across calls (epoch-based
/// table reuse); larger inputs clear it. Independent of table entry count.
///
/// Reuse saves the table clear, which dominates tiny inputs. But each probe
/// then tests whether its entry is from this call, a branch the predictor
/// misses more often the more of the table the call has filled. From 2 KB up
/// the clear is faster on compressible data. Compressible inputs fill the
/// table fastest, so above `EPOCH_COMPRESSIBLE_THRESHOLD` they clear it too
/// (see DESIGN.md).
const EPOCH_THRESHOLD: usize = 1024;

/// Inputs above this size reuse the no-dict table only while the last input
/// above it saved less than 1/32 of its bytes. On compressible 512 B-1 KiB
/// inputs, reuse took 5-35% longer than the clear; on incompressible ones,
/// the clear took 25-60% longer.
const EPOCH_COMPRESSIBLE_THRESHOLD: usize = 512;

/// Skip acceleration: step grows by 1 every `1 << N` consecutive non-matches.
/// C lz4 uses 6; see DESIGN.md for tradeoff analysis.
/// Keep this constant even for small blocks: denser search costs substantially
/// more CPU on rotating messages, especially at 1-2 KiB.
const INCREASE_STEPSIZE_BITSHIFT: usize = 3;

/// Inputs up to this size use the dict table read-only: no main table, no
/// writes. This saves probes and writes but cannot match within the input.
/// Larger inputs search both tables to retain those matches.
const DICT_READONLY_LIMIT: usize = 128;

/// Ratio profile: inputs (with dict) up to this size use C lz4's settings, a
/// 4K-entry table with a 4-byte hash. Larger inputs use `RATIO_ENTRIES` and
/// index match ends too (`FILL`). At 4 KiB the small table gave slightly
/// smaller output, faster; at 8 KiB the large one did.
#[cfg(feature = "alloc")]
const RATIO_SMALL_LIMIT: usize = 4 * 1024;

/// Ratio profile table entries above `RATIO_SMALL_LIMIT` (64 KB as `u32`).
/// Bigger tables gained about 1% output per doubling at 512 KiB and cost
/// about 9% speed.
pub(crate) const RATIO_ENTRIES: usize = 16 * 1024;

/// Ratio profile skip shift, as C lz4.
const RATIO_SKIP: usize = 6;

/// Ratio profile: no-dict inputs up to this size reuse
/// [`RatioCompressor`](crate::RatioCompressor)'s small table across calls
/// instead of clearing it (epoch reuse). That made 64 B twice as fast and
/// 256 B 10% faster. The offset loop is slower: at 512 B reuse broke even,
/// at 1 KiB it was 12% slower and at 4 KiB 25% slower than clearing.
#[cfg(feature = "alloc")]
const RATIO_EPOCH_THRESHOLD: usize = 256;

/// Ratio profile table up to `RATIO_SMALL_LIMIT`.
#[cfg(feature = "alloc")]
pub(crate) type RatioSmallTable = HashTableU32U16<4096, true>;

/// Ratio profile table above `RATIO_SMALL_LIMIT`. Frames and inputs from
/// 64 KiB need its `u32` positions.
pub type RatioTable = HashTableU32<RATIO_ENTRIES>;

/// Ratio profile table above `RATIO_SMALL_LIMIT` while dict + input stays
/// below 64 KiB (32 KB of `u16` positions).
#[cfg(feature = "alloc")]
type RatioMidTable = HashTableU32U16<RATIO_ENTRIES>;

/// The tables of [`RatioDictCompressor`](crate::RatioDictCompressor), one
/// pair per size class of dict + input, as `compress_ratio_into_sink_with_dict`
/// picks them. Each pair holds the dict hashed once (`.0`) and a working copy
/// (`.1`), made by the first input of its class.
#[cfg(feature = "alloc")]
#[derive(Default)]
pub(crate) struct RatioDictTables {
    small: Option<(RatioSmallTable, RatioSmallTable)>,
    mid: Option<(RatioMidTable, RatioMidTable)>,
    large: Option<(RatioTable, RatioTable)>,
}

#[cfg(feature = "alloc")]
impl RatioDictTables {
    /// Bytes of the tables made so far.
    pub(crate) fn heap_size(&self) -> usize {
        let small = self
            .small
            .as_ref()
            .map_or(0, |(p, t)| p.heap_size() + t.heap_size());
        let mid = self
            .mid
            .as_ref()
            .map_or(0, |(p, t)| p.heap_size() + t.heap_size());
        let large = self
            .large
            .as_ref()
            .map_or(0, |(p, t)| p.heap_size() + t.heap_size());
        small + mid + large
    }
}

/// The table pair of a class: `dict` hashed into the first table, which the
/// working one copies for each input.
#[cfg(feature = "alloc")]
fn seeded_pair<T: HashTable>(new: fn() -> T, dict: &[u8]) -> (T, T) {
    let mut pristine = new();
    let mut dict = dict;
    init_dict(&mut pristine, &mut dict);
    (pristine, new())
}

/// Compress `input` with the ratio profile and `dict` (at least 4 and at most
/// `WINDOW_SIZE` bytes), hashing the dict once per size class instead of per
/// call. Each call copies the class's dict table (8 KB for inputs up to 4 KiB
/// with the dict), as C lz4 copies a dict's state for larger inputs. Output
/// equals `compress_ratio_into_sink_with_dict::<true>`.
#[cfg(feature = "alloc")]
pub(crate) fn compress_ratio_dict_tables(
    tables: &mut RatioDictTables,
    dict: &[u8],
    input: &[u8],
    output: &mut [u8],
) -> Result<usize, CompressError> {
    debug_assert!(dict.len() >= MINMATCH && dict.len() <= WINDOW_SIZE);
    let mut sink = SliceSink::new(output, 0);
    let span = dict.len() + input.len();
    if span <= RATIO_SMALL_LIMIT {
        let (pristine, table) = tables
            .small
            .get_or_insert_with(|| seeded_pair(RatioSmallTable::new, dict));
        table.copy_from(pristine);
        compress_core::<_, true, true, false, true, RATIO_SKIP, false, _>(
            input,
            0,
            &mut sink,
            table,
            dict,
            dict.len(),
        )
    } else if span < u16::MAX as usize {
        let (pristine, table) = tables
            .mid
            .get_or_insert_with(|| seeded_pair(RatioMidTable::new, dict));
        table.copy_from(pristine);
        compress_core::<_, true, true, false, true, RATIO_SKIP, true, _>(
            input,
            0,
            &mut sink,
            table,
            dict,
            dict.len(),
        )
    } else {
        let (pristine, table) = tables
            .large
            .get_or_insert_with(|| seeded_pair(RatioTable::new, dict));
        table.copy_from(pristine);
        compress_core::<_, true, true, false, false, RATIO_SKIP, true, _>(
            input,
            0,
            &mut sink,
            table,
            dict,
            dict.len(),
        )
    }
}

/// Dict inputs up to this size reuse the main table across calls (epoch
/// reuse) instead of clearing it. Above it, reuse gained nothing on a stream
/// of different messages and made repeated 8 KB text 20-30% slower.
const DICT_EPOCH_THRESHOLD: usize = 1024;

#[cfg(target_pointer_width = "32")]
#[inline]
fn ensure_stream_bounds(
    input_stream_offset: usize,
    input_len: usize,
    ext_dict_len: usize,
) -> Result<(), CompressError> {
    if ext_dict_len > input_stream_offset {
        return Err(CompressError::InputTooLarge);
    }
    let Some(span) = input_stream_offset
        .checked_add(input_len)
        .and_then(|i| i.checked_add(ext_dict_len))
    else {
        return Err(CompressError::InputTooLarge);
    };
    if span > isize::MAX as usize {
        return Err(CompressError::InputTooLarge);
    }
    Ok(())
}

#[cfg(not(target_pointer_width = "32"))]
#[inline]
fn assert_stream_bounds(input_stream_offset: usize, input_len: usize, ext_dict_len: usize) {
    assert!(ext_dict_len <= input_stream_offset);
    assert!(
        input_stream_offset
            .checked_add(input_len)
            .and_then(|i| i.checked_add(ext_dict_len))
            .is_some_and(|i| i <= isize::MAX as usize)
    );
}

#[inline]
fn token_from_literal(lit_len: usize) -> u8 {
    if lit_len < 0xF {
        (lit_len as u8) << 4
    } else {
        0xF0
    }
}

#[inline]
fn token_from_literal_and_match_length(lit_len: usize, duplicate_length: usize) -> u8 {
    let mut token = if lit_len < 0xF {
        (lit_len as u8) << 4
    } else {
        0xF0
    };

    token |= if duplicate_length < 0xF {
        duplicate_length as u8
    } else {
        0xF
    };

    token
}

/// Write a variable-length integer in the LZ4 encoding.
#[inline]
pub fn write_integer(output: &mut impl Sink, mut n: usize) {
    while n >= 0xFF {
        n -= 0xFF;
        push_byte(output, 0xFF);
    }
    push_byte(output, n as u8);
}

// The compress loops write into `rest`, the unwritten tail of the output
// buffer. Each write splits bytes off its front: one length test per write,
// and the window takes two registers (pointer, length) where a buffer and
// position take three.

/// Write `byte` to the front of `rest`.
#[inline(always)]
fn put_byte(rest: &mut [u8], byte: u8) -> &mut [u8] {
    let (first, tail) = rest.split_first_mut().unwrap();
    *first = byte;
    tail
}

/// Write `bytes` to the front of `rest`.
#[inline(always)]
fn put_slice<'a>(rest: &'a mut [u8], bytes: &[u8]) -> &'a mut [u8] {
    let (dst, tail) = rest.split_at_mut(bytes.len());
    slice_copy(bytes, dst);
    tail
}

/// Write a variable-length integer in the LZ4 encoding to the front of `rest`.
#[inline(always)]
fn put_integer(mut rest: &mut [u8], mut n: usize) -> &mut [u8] {
    while n >= 0xFF {
        n -= 0xFF;
        rest = put_byte(rest, 0xFF);
    }
    put_byte(rest, n as u8)
}

/// Write the final literal run `input[start..]` and return the bytes left
/// in `rest`.
#[cold]
fn handle_last_literals(rest: &mut [u8], input: &[u8], start: usize) -> usize {
    let lit_len = input.len() - start;
    let mut rest = put_byte(rest, token_from_literal(lit_len));
    if lit_len >= 0xF {
        rest = put_integer(rest, lit_len - 0xF);
    }
    put_slice(rest, &input[start..]).len()
}

/// Whether the final literal run from `start` makes the block at least as
/// long as `input`, with `written` bytes so far. For
/// [`Sink::STOP_IF_NOT_SMALLER`], which compresses from `input_pos` 0.
#[cold]
fn not_smaller(written: usize, input: &[u8], start: usize) -> bool {
    let lit_len = input.len() - start;
    let token_and_len = 1 + if lit_len >= 0xF {
        (lit_len - 0xF) / 0xFF + 1
    } else {
        0
    };
    written + token_and_len + lit_len >= input.len()
}

/// Mark the bytes up to `rest_len` written: `output` held `total` bytes
/// after `start`. Returns the number written.
#[inline(always)]
fn finish_output(pos: &mut usize, start: usize, total: usize, rest_len: usize) -> usize {
    let written = total - rest_len;
    *pos = start + written;
    written
}

#[inline]
fn backtrack_match(
    input: &[u8],
    cur: &mut usize,
    literal_start: usize,
    source: &[u8],
    candidate: &mut usize,
) {
    while *candidate > 0 && *cur > literal_start && input[*cur - 1] == source[*candidate - 1] {
        *cur -= 1;
        *candidate -= 1;
    }
}

/// Probe the current buffer and, for a split history, the dictionary. Clamp
/// the loads to readable positions, then reject out-of-range entries with the
/// byte comparisons. This lets AArch64 issue both loads before the branch.
#[cfg(any(target_arch = "aarch64", test))]
#[inline(always)]
fn stream_match<'a, const USE_DICT: bool>(
    input: &'a [u8],
    dict: &'a [u8],
    next_cur: usize,
    cur: usize,
    candidate: usize,
    stream_offset: usize,
    prefix: u32,
) -> Option<(&'a [u8], usize, u16)> {
    // A position before either slice wraps above its last readable index.
    let input_pos = candidate.wrapping_sub(stream_offset);
    let dict_pos = candidate.wrapping_sub(stream_offset - dict.len());
    let distance = cur.wrapping_sub(input_pos);
    let in_dict = USE_DICT && candidate < stream_offset;
    let input_match = (rd32(input, input_pos.min(next_cur)) == prefix) & (input_pos < next_cur);
    let dict_match = USE_DICT && dict.len() >= 4 && {
        let last = dict.len() - 4;
        (rd32(dict, dict_pos.min(last)) == prefix) & (dict_pos <= last)
    };
    if (input_match | dict_match) & (distance <= MAX_DISTANCE) {
        let (source, pos) = if in_dict {
            (dict, dict_pos)
        } else {
            (input, input_pos)
        };
        Some((source, pos, distance as u16))
    } else {
        None
    }
}

/// Core block compression loop, monomorphized over hash table type and dict mode.
///
/// `NEAR`: dict and input fit in one window, so every candidate from this
/// stream is within `MAX_DISTANCE` and needs no distance test.
#[inline(always)]
pub(crate) fn compress_internal<
    T: HashTable,
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    const READONLY: bool,
    const NEAR: bool,
    S: Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut T,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, CompressError> {
    compress_core::<T, USE_DICT, HAS_OFFSET, READONLY, NEAR, INCREASE_STEPSIZE_BITSHIFT, false, S>(
        input,
        input_pos,
        output,
        table,
        ext_dict,
        input_stream_offset,
    )
}

/// [`compress_internal`] with skip shift `SKIP`. `FILL` also indexes
/// positions at the start and end of each match (ratio profile).
#[inline(never)]
pub(crate) fn compress_core<
    T: HashTable,
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    const READONLY: bool,
    const NEAR: bool,
    const SKIP: usize,
    const FILL: bool,
    S: Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut T,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, CompressError> {
    let input = if NEAR {
        input
    } else {
        core::hint::black_box(input)
    };
    assert!(input_pos <= input.len());
    if USE_DICT {
        assert!(ext_dict.len() <= WINDOW_SIZE);
        #[cfg(target_pointer_width = "32")]
        ensure_stream_bounds(input_stream_offset, input.len(), ext_dict.len())?;
        #[cfg(not(target_pointer_width = "32"))]
        assert_stream_bounds(input_stream_offset, input.len(), ext_dict.len());
    } else {
        assert!(ext_dict.is_empty());
    }
    if !HAS_OFFSET {
        debug_assert_eq!(input_stream_offset, 0);
    }
    if READONLY {
        debug_assert!(USE_DICT && input_stream_offset == ext_dict.len());
        debug_assert!(ext_dict.len() + input.len() < u16::MAX as usize);
    }
    if NEAR {
        assert!(ext_dict.len() + input.len() <= MAX_DISTANCE + 1);
    }
    // `input_pos` is not kept for the test: one more live value in the
    // search loop cost compressible frame blocks up to 6%.
    assert!(!S::STOP_IF_NOT_SMALLER || input_pos == 0);
    let input_stream_offset = if HAS_OFFSET { input_stream_offset } else { 0 };
    let (out, out_pos) = output.output_mut_with_pos();
    let out_start = *out_pos;
    let mut rest = &mut out[out_start..];
    let out_total = rest.len();
    if out_total < get_maximum_output_size(input.len() - input_pos) {
        return Err(CompressError::OutputTooSmall);
    }

    // The first test is implied by the second, but tells the compiler
    // `input.len() >= LZ4_MIN_LENGTH` without knowing `input_pos`. The search
    // loop needs that to read without bounds checks when the call comes from
    // another crate, where the compiler cannot see the arguments.
    if input.len() < LZ4_MIN_LENGTH || input.len() - input_pos < LZ4_MIN_LENGTH {
        let left = handle_last_literals(rest, input, input_pos);
        return Ok(finish_output(out_pos, out_start, out_total, left));
    }

    let ext_dict_stream_offset = input_stream_offset - ext_dict.len();
    let end_pos_check = input.len() - MFLIMIT;
    let mut literal_start = input_pos;
    let mut cur = input_pos;

    if cur == 0 && input_stream_offset == 0 {
        let hash = T::get_hash_at(input, 0);
        if !READONLY {
            table.put_at(hash, 0);
        }
        cur = 1;
    }

    // Offset paths without a dictionary usually carry just the hash to avoid
    // spills. The AArch64 ratio loop keeps the prefix for its parallel probes.
    let parallel_probes = cfg!(target_arch = "aarch64") && HAS_OFFSET && FILL && !NEAR && !READONLY;
    let carry_hash = HAS_OFFSET && !USE_DICT && !parallel_probes;
    let mut forward_bytes = rd64(input, cur);
    let mut forward_hash = T::hash(forward_bytes);
    // The 4 bytes at `cur`, read there as `bytes`. `cur.min(next_cur)` is
    // `cur`, and the compiler sees it is at most `next_cur`, which passed the
    // exit test, so the read needs no bounds check.
    let curr_bytes = |cur: usize, next_cur: usize, bytes: u64| {
        if carry_hash {
            rd32(input, cur.min(next_cur))
        } else {
            first4(bytes)
        }
    };

    loop {
        let mut candidate;
        let mut candidate_source;
        let mut offset;
        let mut non_match_count = 1 << SKIP;

        loop {
            let step = non_match_count >> SKIP;
            non_match_count += 1;
            let next_cur = cur + step;

            if next_cur > end_pos_check + 1 {
                if S::STOP_IF_NOT_SMALLER
                    && not_smaller(out_total - rest.len(), input, literal_start)
                {
                    return Err(CompressError::OutputTooSmall);
                }
                let left = handle_last_literals(rest, input, literal_start);
                return Ok(finish_output(out_pos, out_start, out_total, left));
            }

            let bytes = forward_bytes;
            let hash = if carry_hash {
                forward_hash
            } else {
                T::hash(bytes)
            };
            candidate = table.get_at(hash);
            forward_bytes = rd64(input, next_cur);
            forward_hash = T::hash(forward_bytes);
            if !READONLY {
                table.put_at(hash, cur + input_stream_offset);
            }

            debug_assert!(READONLY || candidate <= input_stream_offset + cur);

            #[cfg(target_arch = "aarch64")]
            if parallel_probes {
                if let Some((source, pos, distance)) = stream_match::<USE_DICT>(
                    input,
                    ext_dict,
                    next_cur,
                    cur,
                    candidate,
                    input_stream_offset,
                    first4(bytes),
                ) {
                    candidate_source = source;
                    candidate = pos;
                    offset = distance;
                    break;
                }
                cur = next_cur;
                continue;
            }
            // Each branch bounds its candidate read so the compiler can
            // eliminate the bounds check.
            let cand_bytes;
            let input_pos = candidate.wrapping_sub(input_stream_offset);
            if READONLY {
                // Only the pristine dict table: every entry is a dict
                // position, and dict + input fit in `u16`, so it is within
                // `MAX_DISTANCE`. `init_dict` stores only positions with 8
                // readable bytes; the bound check covers an empty dict.
                if candidate + 4 > ext_dict.len() {
                    cur = next_cur;
                    continue;
                }
                debug_assert!(input_stream_offset + cur - candidate <= MAX_DISTANCE);
                // The dict starts the stream: `ext_dict_stream_offset` is 0.
                debug_assert_eq!(ext_dict_stream_offset, 0);
                offset = (input_stream_offset + cur - candidate) as u16;
                candidate_source = ext_dict;
                cand_bytes = rd32(ext_dict, candidate);
            } else if input_pos < next_cur
                && (!(HAS_OFFSET && !USE_DICT) || cur - input_pos <= MAX_DISTANCE)
            {
                // Table entries from this stream sit below
                // `input_stream_offset + cur`, so `input_pos < cur`;
                // `next_cur` passed the exit test. Most candidates fail the
                // byte compare, so the distance test comes after it. The
                // epoch path keeps an always-true distance test up front:
                // without it, it measured 5-10% slower at 512 B (branch
                // misses on the staleness test).
                if rd32(input, input_pos) == curr_bytes(cur, next_cur, bytes)
                    && (NEAR || cur - input_pos <= MAX_DISTANCE)
                {
                    offset = (cur - input_pos) as u16;
                    candidate = input_pos;
                    candidate_source = input;
                    break;
                }
                cur = next_cur;
                continue;
            } else if USE_DICT
                && candidate >= ext_dict_stream_offset
                && candidate - ext_dict_stream_offset + 4 <= ext_dict.len()
            {
                // `candidate` sits below `input_stream_offset` here. Distance
                // test after the byte compare, as above.
                let dict_pos = candidate - ext_dict_stream_offset;
                if rd32(ext_dict, dict_pos) == curr_bytes(cur, next_cur, bytes)
                    && (NEAR || input_stream_offset + cur - candidate <= MAX_DISTANCE)
                {
                    offset = (input_stream_offset + cur - candidate) as u16;
                    candidate = dict_pos;
                    candidate_source = ext_dict;
                    break;
                }
                cur = next_cur;
                continue;
            } else {
                cur = next_cur;
                continue;
            }
            if cand_bytes == curr_bytes(cur, next_cur, bytes) {
                break;
            }
            cur = next_cur;
        }

        loop {
            backtrack_match(
                input,
                &mut cur,
                literal_start,
                candidate_source,
                &mut candidate,
            );

            let lit_len = cur - literal_start;
            let match_start = cur;

            cur += MINMATCH;
            candidate += MINMATCH;
            let duplicate_length =
                count_same_bytes(input, &mut cur, candidate_source, candidate, END_OFFSET);

            if FILL && !READONLY {
                // Index two positions after the match start and two before
                // its end, as C lz4's MID mode does, so later matches can
                // start inside this one. `cur <= input.len() - END_OFFSET`, so
                // `p <= lim` fails only for a wrapped `cur - 5` (a 4-byte
                // match at the start of a linked block). The test also drops
                // the reads' bounds checks. Skipping end positions inside
                // short matches instead measured 7% slower (branches on the
                // match length).
                let lim = input.len() - 8;
                for p in [
                    match_start + 1,
                    match_start + 2,
                    cur.wrapping_sub(5),
                    cur - 3,
                ] {
                    if p <= lim {
                        table.put_at(T::hash(rd64(input, p)), p + input_stream_offset);
                    }
                }
            }

            let hash = T::hash(rd64_upto(input, cur - 2, input.len() - 8));
            if !READONLY {
                table.put_at(hash, cur - 2 + input_stream_offset);
            }

            rest = emit_sequence(
                rest,
                input,
                literal_start,
                lit_len,
                offset,
                duplicate_length,
            );
            literal_start = cur;

            if !USE_DICT && cur <= end_pos_check {
                let bytes = rd64(input, cur);
                let hash = T::hash(bytes);
                let rematch = table.get_at(hash);

                let rc = rematch.wrapping_sub(input_stream_offset);
                if rc < cur
                    && first4(bytes) == rd32(input, rc)
                    && (NEAR || cur - rc <= MAX_DISTANCE)
                {
                    table.put_at(hash, cur + input_stream_offset);
                    candidate = rc;
                    candidate_source = input;
                    offset = (cur - rc) as u16;
                    continue;
                }
                forward_bytes = bytes;
                forward_hash = hash;
            } else if cur <= end_pos_check {
                forward_bytes = rd64(input, cur);
                forward_hash = T::hash(forward_bytes);
            }
            break;
        }
    }
}

/// Compress with a caller-owned `HashTableU32`.
///
/// This is cross-crate plumbing for the frame encoder. It keeps the internal
/// `HashTable` trait private.
pub(crate) fn compress_into_sink_with_table_inner<
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    const READONLY: bool,
    S: Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut HashTableU32,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, CompressError> {
    compress_internal::<_, USE_DICT, HAS_OFFSET, READONLY, false, _>(
        input,
        input_pos,
        output,
        table,
        ext_dict,
        input_stream_offset,
    )
}

/// Seed a caller-owned `HashTableU32` from uncompressed input bytes.
///
/// This is cross-crate plumbing for the frame encoder. Dictionary-compressed
/// linked frames compress the first block with the normal dictionary path, then
/// seed the reusable linked-block table from that decoded block so later blocks
/// can reference it.
pub fn seed_table_with_input<const N: usize>(
    table: &mut HashTableU32<N>,
    input: &[u8],
    input_stream_offset: usize,
) {
    let mut i = 0usize;
    while i + 8 <= input.len() {
        let hash = <HashTableU32<N> as HashTable>::get_hash_at(input, i);
        table.put_at(hash, i + input_stream_offset);
        i += 3;
    }
}

/// Dual-table compression for `CompressorRef::with_dict`.
#[inline(never)]
fn compress_with_dict_table<T: HashTable, S: Sink>(
    input: &[u8],
    output: &mut S,
    table: &mut T,
    dict_table: &T,
    ext_dict: &[u8],
    input_stream_offset: usize,
    main_base: usize,
) -> Result<usize, CompressError> {
    debug_assert_eq!(input_stream_offset, ext_dict.len());
    debug_assert!(main_base + input.len() <= u16::MAX as usize);
    assert!(ext_dict.len() <= WINDOW_SIZE);
    #[cfg(target_pointer_width = "32")]
    ensure_stream_bounds(input_stream_offset, input.len(), ext_dict.len())?;
    #[cfg(not(target_pointer_width = "32"))]
    assert_stream_bounds(input_stream_offset, input.len(), ext_dict.len());
    let (out, out_pos) = output.output_mut_with_pos();
    let out_start = *out_pos;
    let mut rest = &mut out[out_start..];
    let out_total = rest.len();
    if out_total < get_maximum_output_size(input.len()) {
        return Err(CompressError::OutputTooSmall);
    }

    if input.len() < LZ4_MIN_LENGTH {
        let left = handle_last_literals(rest, input, 0);
        return Ok(finish_output(out_pos, out_start, out_total, left));
    }

    let end_pos_check = input.len() - MFLIMIT;
    let mut literal_start = 0;

    let hash = T::get_hash_at(input, 0);
    table.put_at(hash, main_base);
    let mut cur = 1;

    // Hash of the bytes at the next search position.
    let mut forward_hash = T::get_hash_at(input, cur);

    loop {
        let mut candidate;
        let candidate_source;
        let offset;
        let mut non_match_count = 1 << INCREASE_STEPSIZE_BITSHIFT;

        loop {
            let step = non_match_count >> INCREASE_STEPSIZE_BITSHIFT;
            non_match_count += 1;
            let next_cur = cur + step;

            if next_cur > end_pos_check + 1 {
                let left = handle_last_literals(rest, input, literal_start);
                return Ok(finish_output(out_pos, out_start, out_total, left));
            }

            let hash = forward_hash;
            forward_hash = T::get_hash_at(input, next_cur);
            // The 4 bytes at `cur`, read only for a candidate. See
            // `compress_internal`.
            let curr_bytes = || rd32(input, cur.min(next_cur));

            let main_candidate = table.get_at(hash);
            table.put_at(hash, cur + main_base);

            // Probe this input first, then the dict, as C lz4 does. An input
            // match is usually much longer than a dict match at the same spot.
            // Dict-first took short dict hits over them: output was 4-13%
            // larger at 512 B-8 KiB, and slower to write and decode.
            //
            // Main-table entries from earlier calls sit below `main_base`,
            // entries from this call below `main_base + cur`. Dict + input
            // fit in `u16`, so every candidate is within `MAX_DISTANCE`.
            // Comparing against `next_cur`, which passed the exit test, lets
            // the compiler drop the read's bounds check. The first test is
            // redundant (`main_pos` wraps), but dropping it measured 2-3%
            // slower: more branch misses.
            let main_pos = main_candidate.wrapping_sub(main_base);
            if main_candidate >= main_base && main_pos < next_cur {
                debug_assert!(main_pos < cur);
                if rd32(input, main_pos) == curr_bytes() {
                    offset = (cur - main_pos) as u16;
                    candidate = main_pos;
                    candidate_source = input;
                    break;
                }
            }

            let dict_candidate = dict_table.get_at(hash);
            // Pristine entries are dict positions, and dict + input fit in
            // `u16`, so a dict candidate is always within `MAX_DISTANCE`.
            // `init_dict` stores only positions with 8 readable bytes, so
            // requiring 4 loses nothing and lets the compiler drop the read's
            // bounds check (`dict_candidate` is a `u16`, so the add can't
            // wrap).
            if dict_candidate + 4 <= ext_dict.len() {
                debug_assert!(input_stream_offset + cur - dict_candidate <= MAX_DISTANCE);
                if rd32(ext_dict, dict_candidate) == curr_bytes() {
                    offset = (input_stream_offset + cur - dict_candidate) as u16;
                    candidate = dict_candidate;
                    candidate_source = ext_dict;
                    break;
                }
            }

            cur = next_cur;
        }

        backtrack_match(
            input,
            &mut cur,
            literal_start,
            candidate_source,
            &mut candidate,
        );

        let lit_len = cur - literal_start;

        cur += MINMATCH;
        candidate += MINMATCH;
        let duplicate_length =
            count_same_bytes(input, &mut cur, candidate_source, candidate, END_OFFSET);

        let hash = T::hash(rd64_upto(input, cur - 2, input.len() - 8));
        table.put_at(hash, cur - 2 + main_base);

        rest = emit_sequence(
            rest,
            input,
            literal_start,
            lit_len,
            offset,
            duplicate_length,
        );
        literal_start = cur;

        if cur <= end_pos_check {
            forward_hash = T::get_hash_at(input, cur);
        }
    }
}

#[inline]
fn push_byte(output: &mut impl Sink, el: u8) {
    output.push(el);
}

/// Write one sequence (token, literal run, offset, match length) to the
/// front of `rest`.
#[inline(always)]
fn emit_sequence<'a>(
    rest: &'a mut [u8],
    input: &[u8],
    literal_start: usize,
    lit_len: usize,
    offset: u16,
    match_len: usize,
) -> &'a mut [u8] {
    if lit_len < 0xF && match_len < 0xF {
        // No length bytes. Copy 16 literal bytes regardless of the run
        // length (the offset overwrites the excess), so one length test
        // per side covers the sequence and no branch picks a copy size.
        let src = input
            .get(literal_start..)
            .and_then(<[u8]>::first_chunk::<16>);
        if let (Some(seq), Some(src)) = (rest.first_chunk_mut::<19>(), src) {
            seq[0] = ((lit_len as u8) << 4) | match_len as u8;
            seq[1..17].copy_from_slice(src);
            seq[1 + lit_len..3 + lit_len].copy_from_slice(&offset.to_le_bytes());
            return &mut rest[3 + lit_len..];
        }
    }
    let literals = &input[literal_start..literal_start + lit_len];
    let mut rest = put_byte(
        rest,
        token_from_literal_and_match_length(lit_len, match_len),
    );
    if lit_len >= 0xF {
        rest = put_integer(rest, lit_len - 0xF);
    }
    rest = put_slice(rest, literals);
    rest = put_slice(rest, &offset.to_le_bytes());
    if match_len >= 0xF {
        rest = put_integer(rest, match_len - 0xF);
    }
    rest
}

/// Compress `input` into `output` with optional dictionary data.
pub fn compress_into_sink_with_dict<const USE_DICT: bool>(
    input: &[u8],
    output: &mut impl Sink,
    mut dict_data: &[u8],
) -> Result<usize, CompressError> {
    if USE_DICT && dict_data.len() < MINMATCH {
        return compress_into_sink_with_dict::<false>(input, output, b"");
    }
    // NOTE: a one-shot call makes its table per call (8 KB here, up to 64 KB
    // with the ratio profile). Kept: the reusable compressors
    // (`CompressorRef`, `DictCompressorRef`, `RatioCompressor`) are for loops.
    if dict_data.len() + input.len() < u16::MAX as usize {
        let mut dict: HashTableU32U16 = HashTableU32U16::new();
        init_dict(&mut dict, &mut dict_data);
        compress_internal::<_, USE_DICT, USE_DICT, false, true, _>(
            input,
            0,
            output,
            &mut dict,
            dict_data,
            dict_data.len(),
        )
    } else {
        let mut dict: HashTableU32 = HashTableU32::new();
        init_dict(&mut dict, &mut dict_data);
        compress_internal::<_, USE_DICT, USE_DICT, false, false, _>(
            input,
            0,
            output,
            &mut dict,
            dict_data,
            dict_data.len(),
        )
    }
}

/// [`compress_into_sink_with_dict`] with the ratio profile.
#[cfg(feature = "alloc")]
pub fn compress_ratio_into_sink_with_dict<const USE_DICT: bool>(
    input: &[u8],
    output: &mut impl Sink,
    mut dict_data: &[u8],
) -> Result<usize, CompressError> {
    if USE_DICT && dict_data.len() < MINMATCH {
        return compress_ratio_into_sink_with_dict::<false>(input, output, b"");
    }
    if dict_data.len() > WINDOW_SIZE {
        dict_data = &dict_data[dict_data.len() - WINDOW_SIZE..];
    }
    let span = dict_data.len() + input.len();
    if span <= RATIO_SMALL_LIMIT {
        let mut table = RatioSmallTable::new();
        if !USE_DICT && input.len() <= RATIO_EPOCH_THRESHOLD {
            // The loop `RatioCompressor` runs, for the same output.
            return compress_ratio_epoch(&mut table, 1, input, output);
        }
        init_dict(&mut table, &mut dict_data);
        compress_core::<_, USE_DICT, USE_DICT, false, true, RATIO_SKIP, false, _>(
            input,
            0,
            output,
            &mut table,
            dict_data,
            dict_data.len(),
        )
    } else if span < u16::MAX as usize {
        let mut table = HashTableU32U16::<RATIO_ENTRIES>::new();
        init_dict(&mut table, &mut dict_data);
        compress_core::<_, USE_DICT, USE_DICT, false, true, RATIO_SKIP, true, _>(
            input,
            0,
            output,
            &mut table,
            dict_data,
            dict_data.len(),
        )
    } else {
        let mut table = RatioTable::new();
        init_dict(&mut table, &mut dict_data);
        compress_core::<_, USE_DICT, USE_DICT, false, false, RATIO_SKIP, true, _>(
            input,
            0,
            output,
            &mut table,
            dict_data,
            dict_data.len(),
        )
    }
}

/// Compress with the ratio profile and a caller-owned [`RatioTable`].
///
/// Cross-crate plumbing for the frame encoder, as
/// `compress_into_sink_with_table_inner`.
pub(crate) fn compress_ratio_into_sink_with_table_inner<
    const USE_DICT: bool,
    const HAS_OFFSET: bool,
    S: Sink,
>(
    input: &[u8],
    input_pos: usize,
    output: &mut S,
    table: &mut RatioTable,
    ext_dict: &[u8],
    input_stream_offset: usize,
) -> Result<usize, CompressError> {
    compress_core::<_, USE_DICT, HAS_OFFSET, false, false, RATIO_SKIP, true, _>(
        input,
        input_pos,
        output,
        table,
        ext_dict,
        input_stream_offset,
    )
}

/// Ratio profile without a dict up to `RATIO_EPOCH_THRESHOLD`. Positions go
/// into `table` at `offset` (at least 1), so entries below it, from a fresh
/// table or earlier calls, fail the `input_pos < next_cur` test. A reused
/// table gives the same output as a fresh one.
#[cfg(feature = "alloc")]
fn compress_ratio_epoch<S: Sink>(
    table: &mut RatioSmallTable,
    offset: usize,
    input: &[u8],
    output: &mut S,
) -> Result<usize, CompressError> {
    debug_assert!(offset >= 1 && offset + input.len() <= u16::MAX as usize);
    compress_core::<_, false, true, false, true, RATIO_SKIP, false, _>(
        input, 0, output, table, b"", offset,
    )
}

/// Compress `input` with the ratio profile using caller-owned tables.
/// Shared by [`RatioCompressor`](crate::RatioCompressor); output equals
/// [`compress_ratio_into`]. `small_offset` is where the next small input's
/// positions start in `small`. `large` is made by the first input above
/// `RATIO_SMALL_LIMIT`.
#[cfg(feature = "alloc")]
pub(crate) fn compress_ratio_tables(
    small: &mut RatioSmallTable,
    small_offset: &mut usize,
    large: &mut Option<RatioTable>,
    input: &[u8],
    output: &mut [u8],
) -> Result<usize, CompressError> {
    let mut sink = SliceSink::new(output, 0);
    if input.len() <= RATIO_EPOCH_THRESHOLD {
        // Reuse `small` instead of clearing it (8 KB) per call. Each call
        // stores its positions above the last call's. Clear only when `u16`
        // positions would wrap.
        if *small_offset + input.len() > u16::MAX as usize {
            small.clear();
            *small_offset = 1;
        }
        let offset = *small_offset;
        *small_offset += input.len();
        compress_ratio_epoch(small, offset, input, &mut sink)
    } else if input.len() <= RATIO_SMALL_LIMIT {
        small.clear();
        // Positions from 0 to `input.len()` are in `small` now.
        *small_offset = input.len();
        compress_core::<_, false, false, false, true, RATIO_SKIP, false, _>(
            input, 0, &mut sink, small, b"", 0,
        )
    } else {
        // A new table is clear already.
        let large = match large {
            Some(table) => {
                table.clear();
                table
            }
            None => large.insert(RatioTable::new()),
        };
        if input.len() < u16::MAX as usize {
            compress_core::<_, false, false, false, true, RATIO_SKIP, true, _>(
                input, 0, &mut sink, large, b"", 0,
            )
        } else {
            compress_core::<_, false, false, false, false, RATIO_SKIP, true, _>(
                input, 0, &mut sink, large, b"", 0,
            )
        }
    }
}

#[inline]
pub(crate) fn init_dict<T: HashTable>(dict: &mut T, dict_data: &mut &[u8]) {
    if dict_data.len() > WINDOW_SIZE {
        *dict_data = &dict_data[dict_data.len() - WINDOW_SIZE..];
    }
    let mut i = 0usize;
    while i + 8 <= dict_data.len() {
        let hash = T::get_hash_at(dict_data, i);
        dict.put_at(hash, i);
        i += 3;
    }
}

/// Returns the maximum output size of the compressed data: C lz4's
/// `LZ4_compressBound`, `input_len + input_len / 255 + 16`. Use it to size
/// the output buffer.
///
/// Returns `usize::MAX` if the result would overflow (on 32-bit, inputs near
/// 4 GiB).
#[must_use]
#[inline]
pub const fn get_maximum_output_size(input_len: usize) -> usize {
    let raw = input_len as u64 + input_len as u64 / 255 + 16;
    if raw > usize::MAX as u64 {
        usize::MAX
    } else {
        raw as usize
    }
}

/// Spare capacity a returned `Vec` may keep. A result is allocated for the
/// worst case and often holds much less, so a caller that keeps many
/// results would hold that memory; from this much spare capacity the result
/// gives it back. Smaller results skip the reallocation.
#[cfg(feature = "alloc")]
const VEC_SPARE_LIMIT: usize = 4 * 1024;

/// Truncates `out`, a zeroed buffer of `max` bytes, to its `len` written
/// bytes and returns it, giving back spare capacity from [`VEC_SPARE_LIMIT`]
/// on. It tests the two lengths, not the `Vec`: reading its fields back after
/// the compression made 1 KiB `compress` calls 6% slower.
#[cfg(feature = "alloc")]
#[inline]
pub(crate) fn finish_vec(mut out: Vec<u8>, max: usize, len: usize) -> Vec<u8> {
    out.truncate(len);
    if max - len >= VEC_SPARE_LIMIT {
        shrink(&mut out);
    }
    out
}

#[cfg(feature = "alloc")]
#[cold]
#[inline(never)]
fn shrink(v: &mut Vec<u8>) {
    if v.capacity() - v.len() >= VEC_SPARE_LIMIT {
        v.shrink_to_fit();
    }
}

/// Compress all bytes of `input` into `output`.
/// output should be preallocated with a size of
/// `get_maximum_output_size`.
///
/// Returns the number of bytes written (compressed) into `output`.
#[inline]
pub fn compress_into(input: &[u8], output: &mut [u8]) -> Result<usize, CompressError> {
    compress_into_sink_with_dict::<false>(input, &mut SliceSink::new(output, 0), b"")
}

/// Compress all bytes of `input` into `output` using an external dictionary.
///
/// Returns the number of bytes written (compressed) into `output`.
#[inline]
pub fn compress_into_with_dict(
    input: &[u8],
    output: &mut [u8],
    dict: &[u8],
) -> Result<usize, CompressError> {
    compress_into_sink_with_dict::<true>(input, &mut SliceSink::new(output, 0), dict)
}

/// Compress all bytes of `input`.
#[must_use]
#[cfg(feature = "alloc")]
#[inline]
pub fn compress(input: &[u8]) -> Vec<u8> {
    let max_compressed_size = get_maximum_output_size(input.len());
    let mut compressed: Vec<u8> = vec![0u8; max_compressed_size];
    let compressed_len =
        compress_into_sink_with_dict::<false>(input, &mut SliceSink::new(&mut compressed, 0), b"")
            .unwrap();
    finish_vec(compressed, max_compressed_size, compressed_len)
}

/// Compress all bytes of `input` into `output` with the ratio profile.
///
/// Output is smaller than [`compress_into`]'s, and compression slower. Up
/// to 4 KiB of input the encoder uses C lz4's settings (4K-entry table,
/// 4-byte hash), with C lz4's ratio. Larger inputs use a 16K-entry table
/// and also index the ends of each match. On 512 KiB chunks of the Silesia
/// corpus, output is 14% smaller than [`compress_into`]'s and 7% smaller
/// than C lz4's, and compression takes 1.5x as long. Decoding is
/// unchanged.
///
/// The tables take up to 64 KB, so this needs `alloc`. To reuse them, use
/// [`RatioCompressor`](crate::RatioCompressor).
///
/// `output` must be at least [`get_maximum_output_size`]`(input.len())`
/// bytes. Returns the number of bytes written.
#[cfg(feature = "alloc")]
#[inline]
pub fn compress_ratio_into(input: &[u8], output: &mut [u8]) -> Result<usize, CompressError> {
    compress_ratio_into_sink_with_dict::<false>(input, &mut SliceSink::new(output, 0), b"")
}

/// Compress all bytes of `input` with the ratio profile. See
/// [`compress_ratio_into`].
#[must_use]
#[cfg(feature = "alloc")]
pub fn compress_ratio(input: &[u8]) -> Vec<u8> {
    let max = get_maximum_output_size(input.len());
    let mut compressed = vec![0u8; max];
    let len = compress_ratio_into(input, &mut compressed).unwrap();
    finish_vec(compressed, max, len)
}

/// A reusable no-dict block compressor with `N` hash-table entries.
///
/// [`CompressorRef`] is the standard-sized alias (8 KB table). Use this generic
/// form to pick a smaller table for memory-constrained (e.g. embedded) targets,
/// e.g. `CompressorRefN::<512>::new()` for a 2 KB table. `N` must be a power of
/// two (checked at compile time).
///
/// This is the no-alloc API. With `alloc`, use [`Compressor`](crate::Compressor)
/// instead. For one-shot compression, use [`compress_into`] instead.
///
/// # Example
/// ```
/// use lz4rip_encode::{CompressorRef, get_maximum_output_size};
///
/// let mut comp = CompressorRef::new();
/// let input = b"hello world, hello world, hello!";
/// let mut output = vec![0u8; get_maximum_output_size(input.len())];
/// let compressed_len = comp.compress_into(input, &mut output).unwrap();
/// ```
pub struct CompressorRefN<const N: usize = DEFAULT_NODICT_ENTRIES> {
    table: HashTableU32<N>,
    stream_offset: usize,
    /// The last input above `EPOCH_COMPRESSIBLE_THRESHOLD` compressed.
    compressible: bool,
}

/// A reusable no-dict block compressor with the standard 8 KB hash table.
pub type CompressorRef = CompressorRefN<DEFAULT_NODICT_ENTRIES>;

impl<const N: usize> fmt::Debug for CompressorRefN<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CompressorRef").finish_non_exhaustive()
    }
}

impl<const N: usize> CompressorRefN<N> {
    /// Create a new compressor without a dictionary.
    #[must_use]
    pub fn new() -> Self {
        CompressorRefN {
            table: HashTableU32::<N>::new(),
            stream_offset: 0,
            compressible: false,
        }
    }

    /// Bytes of the table on the heap.
    #[cfg(feature = "alloc")]
    pub(crate) fn heap_size(&self) -> usize {
        self.table.heap_size()
    }

    /// Compress `input` into `output`, returning the number of compressed bytes.
    ///
    /// `output` must be at least [`get_maximum_output_size`]`(input.len())` bytes.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        compress_plain_table(
            &mut self.table,
            &mut self.stream_offset,
            &mut self.compressible,
            input,
            output,
        )
    }

    /// Compress `input` into a new `Vec<u8>`.
    #[cfg(feature = "alloc")]
    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let max_compressed = get_maximum_output_size(input.len());
        let mut compressed = vec![0u8; max_compressed];
        let compressed_len = self.compress_into(input, &mut compressed).unwrap();
        finish_vec(compressed, max_compressed, compressed_len)
    }
}

/// A reusable dict block compressor (borrowing) with `N` entries per table.
///
/// [`DictCompressorRef`] is the standard-sized alias (two 8 KB tables). Use this
/// generic form to pick smaller tables for memory-constrained targets, e.g.
/// `DictCompressorRefN::<1024>::new(dict)` for two 2 KB tables. `N` must be a
/// power of two (checked at compile time).
///
/// This is the no-alloc dict API. With `alloc`, use
/// [`DictCompressor`](crate::DictCompressor) instead. Without a dictionary, use
/// [`CompressorRef`].
///
/// # Example
/// ```
/// use lz4rip_encode::{DictCompressorRef, get_maximum_output_size};
///
/// let dict = b"the quick brown fox";
/// let mut comp = DictCompressorRef::new(dict);
/// let input = b"the quick brown fox jumps";
/// let mut output = vec![0u8; get_maximum_output_size(input.len())];
/// let compressed_len = comp.compress_into(input, &mut output).unwrap();
/// ```
pub struct DictCompressorRefN<'a, const N: usize = DEFAULT_DICT_ENTRIES> {
    table: HashTableU32U16<N>,
    pristine: HashTableU32U16<N>,
    main_base: usize,
    dict: &'a [u8],
}

/// A reusable dict block compressor (borrowing) with the standard 8 KB tables.
pub type DictCompressorRef<'a> = DictCompressorRefN<'a, DEFAULT_DICT_ENTRIES>;

impl<const N: usize> fmt::Debug for DictCompressorRefN<'_, N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DictCompressorRef")
            .field("dict_len", &self.dict.len())
            .finish()
    }
}

impl<'a, const N: usize> DictCompressorRefN<'a, N> {
    /// Create a new compressor seeded with an external dictionary.
    ///
    /// If `dict` is longer than the LZ4 window it is trimmed to the last
    /// [`WINDOW_SIZE`](lz4rip_core::WINDOW_SIZE) bytes. A dictionary shorter than
    /// 4 bytes is ignored (no dict matches); use [`CompressorRef`] for that case.
    #[must_use]
    pub fn new(dict: &'a [u8]) -> Self {
        let trimmed = if dict.len() < MINMATCH {
            b"".as_slice()
        } else if dict.len() > WINDOW_SIZE {
            &dict[dict.len() - WINDOW_SIZE..]
        } else {
            dict
        };
        let mut pristine = HashTableU32U16::<N>::new();
        let mut dict_ref = trimmed;
        init_dict(&mut pristine, &mut dict_ref);
        DictCompressorRefN {
            table: HashTableU32U16::<N>::new(),
            pristine,
            main_base: 1,
            dict: trimmed,
        }
    }

    /// Compress `input` into `output`, returning the number of compressed bytes.
    ///
    /// `output` must be at least [`get_maximum_output_size`]`(input.len())` bytes.
    pub fn compress_into(
        &mut self,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<usize, CompressError> {
        compress_dict_tables(
            &mut self.table,
            &mut self.pristine,
            &mut self.main_base,
            self.dict,
            input,
            output,
        )
    }

    /// Compress `input` into a new `Vec<u8>`.
    #[cfg(feature = "alloc")]
    pub fn compress(&mut self, input: &[u8]) -> Vec<u8> {
        let max_compressed = get_maximum_output_size(input.len());
        let mut compressed = vec![0u8; max_compressed];
        let compressed_len = self.compress_into(input, &mut compressed).unwrap();
        finish_vec(compressed, max_compressed, compressed_len)
    }
}

/// Compress `input` using the dict main + pristine tables. Shared by
/// [`CompressorRef::compress_into`] and the owning [`Compressor`] so the dict
/// branch logic lives in one place regardless of how the tables are stored.
pub(crate) fn compress_dict_tables<const N: usize>(
    table: &mut HashTableU32U16<N>,
    pristine: &mut HashTableU32U16<N>,
    main_base: &mut usize,
    dict: &[u8],
    input: &[u8],
    output: &mut [u8],
) -> Result<usize, CompressError> {
    if input.len() <= DICT_READONLY_LIMIT && dict.len() + input.len() < u16::MAX as usize {
        compress_internal::<_, true, true, true, true, _>(
            input,
            0,
            &mut SliceSink::new(output, 0),
            pristine,
            dict,
            dict.len(),
        )
    } else if dict.len() + input.len() < u16::MAX as usize {
        // Main-table positions start at `main_base`, at least 1 so a cleared
        // table's zeros never pass as positions. Small inputs reuse the table
        // across calls (epoch reuse): earlier calls' entries sit below
        // `main_base`. Larger inputs clear it.
        if input.len() > DICT_EPOCH_THRESHOLD || *main_base + input.len() > u16::MAX as usize {
            table.clear();
            *main_base = 1;
        }
        let base = *main_base;
        *main_base += input.len();
        compress_with_dict_table(
            input,
            &mut SliceSink::new(output, 0),
            table,
            pristine,
            dict,
            dict.len(),
            base,
        )
    } else {
        // dict + input >= 64 KB: positions overflow u16, so use a u32 table sized
        // to this compressor's `N` (honors the const-generic knob instead of
        // allocating a standard 8 KB table). NOTE: it is made per call, under
        // 0.5% of a call this size, so it is not kept across calls.
        let mut u32_table = HashTableU32::<N>::new();
        let mut dict_data = dict;
        init_dict(&mut u32_table, &mut dict_data);
        compress_internal::<_, true, true, false, false, _>(
            input,
            0,
            &mut SliceSink::new(output, 0),
            &mut u32_table,
            dict_data,
            dict_data.len(),
        )
    }
}

/// Compress `input` using the plain (no-dict) table with epoch-based reuse.
/// Shared by [`CompressorRef::compress_into`] and the owning [`Compressor`].
/// `compressible` records whether the last input above
/// `EPOCH_COMPRESSIBLE_THRESHOLD` compressed.
pub(crate) fn compress_plain_table<const N: usize>(
    table: &mut HashTableU32<N>,
    stream_offset: &mut usize,
    compressible: &mut bool,
    input: &[u8],
    output: &mut [u8],
) -> Result<usize, CompressError> {
    let len = input.len();
    let reuse_limit = if *compressible {
        EPOCH_COMPRESSIBLE_THRESHOLD
    } else {
        EPOCH_THRESHOLD
    };
    let result = compress_plain_table_with(table, stream_offset, reuse_limit, input, output);
    if len > EPOCH_COMPRESSIBLE_THRESHOLD
        && let Ok(n) = result
    {
        *compressible = n + len / 32 < len;
    }
    result
}

/// [`compress_plain_table`] reusing the table for inputs up to `reuse_limit`.
#[inline]
fn compress_plain_table_with<const N: usize>(
    table: &mut HashTableU32<N>,
    stream_offset: &mut usize,
    reuse_limit: usize,
    input: &[u8],
    output: &mut [u8],
) -> Result<usize, CompressError> {
    let offset = prepare_plain_table(table, stream_offset, input.len(), reuse_limit);
    if offset > 0 {
        // Epoch reuse: inputs up to `reuse_limit`, and entries from
        // earlier calls fail the `input_pos < next_cur` test.
        compress_internal::<_, false, true, false, true, _>(
            input,
            0,
            &mut SliceSink::new(output, 0),
            table,
            b"",
            offset,
        )
    } else if input.len() <= MAX_DISTANCE + 1 {
        compress_internal::<_, false, false, false, true, _>(
            input,
            0,
            &mut SliceSink::new(output, 0),
            table,
            b"",
            0,
        )
    } else {
        compress_internal::<_, false, false, false, false, _>(
            input,
            0,
            &mut SliceSink::new(output, 0),
            table,
            b"",
            0,
        )
    }
}

#[inline]
fn prepare_plain_table<const N: usize>(
    table: &mut HashTableU32<N>,
    stream_offset: &mut usize,
    input_len: usize,
    reuse_limit: usize,
) -> usize {
    if input_len > reuse_limit {
        table.clear();
        *stream_offset = input_len + MAX_DISTANCE + 1;
        return 0;
    }
    let mut offset = *stream_offset;
    let next = offset
        .checked_add(input_len)
        .and_then(|v| v.checked_add(MAX_DISTANCE + 1));
    if let Some(next) = next.filter(|&n| n <= u32::MAX as usize) {
        *stream_offset = next;
    } else {
        table.clear();
        *stream_offset = input_len + MAX_DISTANCE + 1;
        offset = 0;
    }
    offset
}

impl<const N: usize> Default for CompressorRefN<N> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_match_checks_unclamped_positions_and_distance() {
        let input = vec![b'a'; MAX_DISTANCE + 8];
        let dict = b"zzzzaaaa";
        let prefix = rd32(&input, 0);
        let probe = |cur, candidate| {
            stream_match::<true>(&input, dict, cur + 1, cur, candidate, 100, prefix)
        };

        assert_eq!(probe(4, 101), Some((&input[..], 1, 3)));
        assert_eq!(probe(4, 96), Some((&dict[..], 4, 8)));
        // Both clamped reads find "aaaa", even for a stale entry or a prefix
        // that straddles the dictionary end.
        assert_eq!(probe(4, 91), None);
        assert_eq!(probe(4, 97), None);
        assert_eq!(probe(MAX_DISTANCE - 4, 96), Some((&dict[..], 4, u16::MAX)));
        assert_eq!(probe(MAX_DISTANCE - 3, 96), None);
        assert_eq!(
            stream_match::<true>(&input, b"aaa", 5, 4, 97, 100, prefix),
            None
        );
    }

    #[test]
    fn test_bug() {
        let input: &[u8] = &[
            10, 12, 14, 16, 18, 10, 12, 14, 16, 18, 10, 12, 14, 16, 18, 10, 12, 14, 16, 18,
        ];
        let mut output = [0u8; get_maximum_output_size(20)];
        let _ = compress_into(input, &mut output).unwrap();
    }

    /// Inputs above `EPOCH_COMPRESSIBLE_THRESHOLD` set the reuse mode; a
    /// compressible one makes the next such input clear the table.
    #[test]
    fn plain_reuse_follows_compressibility() {
        let text: Vec<u8> = b"key=value, ".iter().copied().cycle().take(800).collect();
        let mut x = 1u32;
        let noise: Vec<u8> = (0..800)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let mut out = [0u8; get_maximum_output_size(800)];
        let mut comp = CompressorRef::new();
        let cleared = MAX_DISTANCE + 1 + 800;

        comp.compress_into(&noise, &mut out).unwrap();
        assert!(!comp.compressible);
        // Incompressible: the next 800 B input reuses the table.
        comp.compress_into(&text, &mut out).unwrap();
        assert!(comp.stream_offset > cleared);
        assert!(comp.compressible);
        // Compressible: the next 800 B input clears it.
        comp.compress_into(&text, &mut out).unwrap();
        assert_eq!(comp.stream_offset, cleared);
        // Inputs up to the limit reuse it and keep the mode.
        comp.compress_into(&noise[..EPOCH_COMPRESSIBLE_THRESHOLD], &mut out)
            .unwrap();
        assert!(comp.stream_offset > cleared);
        assert!(comp.compressible);
        comp.compress_into(&noise, &mut out).unwrap();
        assert_eq!(comp.stream_offset, cleared);
        assert!(!comp.compressible);
    }

    #[test]
    fn test_conformant_last_block() {
        let aaas: &[u8] = b"aaaaaaaaaaaaaaa";

        let mut out = [0u8; get_maximum_output_size(15)];
        let n = compress_into(&aaas[..12], &mut out).unwrap();
        assert!(n > 12);
        let n = compress_into(&aaas[..13], &mut out).unwrap();
        assert!(n <= 13);
        let n = compress_into(&aaas[..14], &mut out).unwrap();
        assert!(n <= 14);
        let n = compress_into(&aaas[..15], &mut out).unwrap();
        assert!(n <= 15);
    }
}
