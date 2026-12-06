#[cfg(feature = "alloc")]
use alloc::boxed::Box;

/// Count matching bytes between `input[*cur..]` and `source[candidate..]`,
/// stopping before `input[input.len() - end_offset]`, and advance `*cur`.
///
/// Most matches end within the next 8 bytes, so those are compared first,
/// straight from the two slices. Longer matches continue in
/// [`count_same_bytes_long`].
#[inline]
pub(crate) fn count_same_bytes(
    input: &[u8],
    cur: &mut usize,
    source: &[u8],
    candidate: usize,
    end_offset: usize,
) -> usize {
    let a = &input[*cur..input.len() - end_offset];
    let b = &source[candidate..];
    let num = if let (Some(x), Some(y)) = (a.first_chunk::<8>(), b.first_chunk::<8>()) {
        let diff = u64::from_ne_bytes(*x) ^ u64::from_ne_bytes(*y);
        if diff != 0 {
            // `to_le` makes `trailing_zeros` count from the lowest-address
            // mismatch.
            (diff.to_le().trailing_zeros() / 8) as usize
        } else {
            8 + count_same_bytes_long(&a[8..], &b[8..])
        }
    } else {
        count_same_bytes_long(a, b)
    };
    *cur += num;
    num
}

/// Count the common prefix of `a` and `b`: 8 bytes at a time, then 4/2/1.
/// Both sides are cut to one length up front, so the loop needs no bounds
/// checks.
#[inline(never)]
fn count_same_bytes_long(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let (a, b) = (&a[..n], &b[..n]);

    let mut num = 0;
    let ((ca, mut ra), (cb, mut rb)) = (a.as_chunks::<8>(), b.as_chunks::<8>());
    for (x, y) in ca.iter().zip(cb) {
        let diff = u64::from_ne_bytes(*x) ^ u64::from_ne_bytes(*y);
        if diff != 0 {
            return num + (diff.to_le().trailing_zeros() / 8) as usize;
        }
        num += 8;
    }

    if let (Some(x), Some(y)) = (ra.first_chunk::<4>(), rb.first_chunk::<4>()) {
        let diff = u32::from_ne_bytes(*x) ^ u32::from_ne_bytes(*y);
        if diff != 0 {
            return num + (diff.to_le().trailing_zeros() / 8) as usize;
        }
        num += 4;
        (ra, rb) = (&ra[4..], &rb[4..]);
    }
    if let (Some(x), Some(y)) = (ra.first_chunk::<2>(), rb.first_chunk::<2>())
        && x == y
    {
        num += 2;
        (ra, rb) = (&ra[2..], &rb[2..]);
    }
    if let (Some(x), Some(y)) = (ra.first(), rb.first())
        && x == y
    {
        num += 1;
    }
    num
}

/// Read 4 bytes at `pos` (native-endian).
#[inline(always)]
pub(crate) fn rd32(src: &[u8], pos: usize) -> u32 {
    u32::from_ne_bytes(*src[pos..].first_chunk::<4>().unwrap())
}

/// Read 8 bytes at `pos` (native-endian).
#[inline(always)]
pub(crate) fn rd64(src: &[u8], pos: usize) -> u64 {
    u64::from_ne_bytes(*src[pos..].first_chunk::<8>().unwrap())
}

/// `rd64(src, pos)` for a `pos` the caller knows is at most `limit`, where
/// the compiler sees `limit + 8 <= src.len()`. Reading at `pos.min(limit)`
/// turns both bounds checks into one conditional move.
#[inline(always)]
pub(crate) fn rd64_upto(src: &[u8], pos: usize, limit: usize) -> u64 {
    debug_assert!(pos <= limit);
    rd64(src, pos.min(limit))
}

/// The first four bytes in memory of eight bytes read with [`rd64`], as
/// [`rd32`] would read them.
#[inline(always)]
pub(crate) fn first4(v: u64) -> u32 {
    let b = v.to_ne_bytes();
    u32::from_ne_bytes([b[0], b[1], b[2], b[3]])
}

const PRIME5: u64 = 889_523_592_379;

/// Hash table trait for LZ4 match finding.
pub(crate) trait HashTable {
    /// Look up a table entry by hash index.
    fn get_at(&self, idx: usize) -> usize;
    /// Store a position at the given hash index.
    fn put_at(&mut self, idx: usize, val: usize);
    /// Zero all entries.
    fn clear(&mut self);
    /// Hash the 8 bytes read with [`rd64`] at a position.
    fn hash(bytes: u64) -> usize;
    /// Hash `input[pos..]`. Reads 8 bytes.
    #[inline]
    fn get_hash_at(input: &[u8], pos: usize) -> usize {
        Self::hash(rd64(input, pos))
    }
}

/// Hash of the first five bytes in memory of `bytes` onto `N` buckets.
///
/// Computed in `u64` from a little-endian view on every target, so compressed
/// output does not depend on pointer width or endianness.
#[inline(always)]
fn hash_n<const N: usize>(bytes: u64) -> usize {
    ((bytes.to_le() << 24).wrapping_mul(PRIME5) >> (64 - N.ilog2())) as usize
}

/// Hash of the first four bytes in memory of `bytes` onto `N` buckets, as C
/// lz4 hashes inputs below 64 KiB (`LZ4_hash4`).
#[inline(always)]
fn hash4_n<const N: usize>(bytes: u64) -> usize {
    (u32::from_le(first4(bytes)).wrapping_mul(2_654_435_761) >> (32 - N.ilog2())) as usize
}

/// Default entry count for the no-dict (`u32`-valued) table: 2048 x 4 B = 8 KB.
pub const DEFAULT_NODICT_ENTRIES: usize = 2 * 1024;
/// Default entry count for the dict (`u16`-valued) tables: 4096 x 2 B = 8 KB.
pub const DEFAULT_DICT_ENTRIES: usize = 4 * 1024;
/// Smallest permitted hash-table entry count: 256 (an 8-bit index). Below this
/// the hash collapses 5 input bytes onto too few buckets to find matches, so the
/// compressor degrades to emitting literals. Matches C lz4's floor
/// (`LZ4_MEMORY_USAGE_MIN = 10` -> `1 << (10 - 2)` = 256-entry table).
pub const MIN_ENTRIES: usize = 256;

/// Compile-time validation of a hash-table entry count `N`.
///
/// `N` must be a power of two so the index shift `64 - N.ilog2()` maps the hash
/// onto exactly `[0, N)`, and at least [`MIN_ENTRIES`] so the shift is in range
/// and the table carries enough index bits to match.
const fn assert_valid_entries(n: usize) {
    assert!(
        n.is_power_of_two(),
        "hash table entry count must be a power of two"
    );
    assert!(
        n >= MIN_ENTRIES,
        "hash table entry count must be at least MIN_ENTRIES (256)"
    );
}

/// `N` entries starting on a cache line.
#[cfg(feature = "alloc")]
#[derive(Clone, Copy, Debug)]
#[repr(C, align(64))]
struct Lines<T, const N: usize>([T; N]);

/// A table's entries on the heap, starting on a cache line.
///
/// `malloc` aligns to 16 bytes. Zeroing an 8 KB table 16 bytes past a
/// 32-byte boundary filled the store buffer twice as often, and a one-shot
/// compression of 256 B took 12% longer than with the table on a boundary.
/// Which one a call got depended on what else the program had allocated.
#[cfg(feature = "alloc")]
#[derive(Debug)]
pub(crate) struct Heap<T, const N: usize>(Box<[Lines<T, N>; 1]>);

#[cfg(feature = "alloc")]
impl<T, const N: usize> core::ops::Deref for Heap<T, N> {
    type Target = [T; N];

    #[inline(always)]
    fn deref(&self) -> &[T; N] {
        &self.0[0].0
    }
}

#[cfg(feature = "alloc")]
impl<T, const N: usize> core::ops::DerefMut for Heap<T, N> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T; N] {
        &mut self.0[0].0
    }
}

/// A zeroed table on the heap, zeroed by writing. `calloc` leaves memory
/// fresh from the OS to its zero pages, and as the compressor reads each
/// entry before writing it, every page then faults twice: once to map the
/// shared zero page and once to copy it.
#[cfg(feature = "alloc")]
#[inline]
fn zeroed_table<T: Copy + Default, const N: usize>() -> Heap<T, N> {
    let mut table = alloc::vec::Vec::with_capacity(1);
    // Without it, LLVM folds the allocation and the fill into `calloc`.
    core::hint::black_box(&mut table);
    table.push(Lines([T::default(); N]));
    match table.into_boxed_slice().try_into() {
        Ok(table) => Heap(table),
        Err(_) => unreachable!("the table holds one entry array"),
    }
}

/// A hash table of `N` `u16` entries held inline, for one-shot calls below
/// 64 KiB. On the stack it needs no allocation and starts on a cache line;
/// otherwise as [`HashTableU32U16`].
#[repr(align(64))]
pub(crate) struct InlineTableU32U16<const N: usize = DEFAULT_DICT_ENTRIES, const H4: bool = false> {
    dict: [u16; N],
}

impl<const N: usize, const H4: bool> InlineTableU32U16<N, H4> {
    #[inline]
    pub(crate) fn new() -> Self {
        const { assert_valid_entries(N) };
        Self { dict: [0u16; N] }
    }
}

impl<const N: usize, const H4: bool> HashTable for InlineTableU32U16<N, H4> {
    #[inline]
    fn get_at(&self, idx: usize) -> usize {
        self.dict[idx] as usize
    }
    #[inline]
    fn put_at(&mut self, idx: usize, val: usize) {
        self.dict[idx] = val as u16;
    }
    #[inline]
    fn clear(&mut self) {
        self.dict.fill(0);
    }
    #[inline]
    fn hash(bytes: u64) -> usize {
        <HashTableU32U16<N, H4> as HashTable>::hash(bytes)
    }
}

/// A hash table with `N` entries using 16-bit values (`2 * N` bytes).
///
/// `N` must be a power of two (checked at compile time in [`new`](Self::new)).
/// Stored positions must fit in `u16`, so this is used only when dict + input
/// stays below 64 KB. `H4` hashes 4 bytes instead of 5.
///
/// With `alloc`, `Heap` aligns the entries and the struct needs only a
/// pointer's alignment, so a host can keep a compressor in 16-byte-aligned
/// memory, as pyo3 does in a Python object.
#[derive(Debug)]
#[cfg_attr(not(feature = "alloc"), repr(align(64)))]
pub(crate) struct HashTableU32U16<const N: usize = DEFAULT_DICT_ENTRIES, const H4: bool = false> {
    #[cfg(feature = "alloc")]
    dict: Heap<u16, N>,
    #[cfg(not(feature = "alloc"))]
    dict: [u16; N],
}
impl<const N: usize, const H4: bool> HashTableU32U16<N, H4> {
    /// Copies `other`'s entries: a working copy of a dict-seeded table.
    #[cfg(feature = "alloc")]
    #[inline]
    pub(crate) fn copy_from(&mut self, other: &Self) {
        self.dict.copy_from_slice(&other.dict[..]);
    }

    /// Bytes of the entries on the heap.
    #[cfg(feature = "alloc")]
    pub(crate) const fn heap_size(&self) -> usize {
        core::mem::size_of::<[u16; N]>()
    }
    #[cfg(feature = "alloc")]
    #[inline]
    pub(crate) fn new() -> Self {
        const { assert_valid_entries(N) };
        Self {
            dict: zeroed_table(),
        }
    }
    #[cfg(not(feature = "alloc"))]
    #[inline]
    pub(crate) fn new() -> Self {
        const { assert_valid_entries(N) };
        Self { dict: [0u16; N] }
    }
}
impl<const N: usize, const H4: bool> HashTable for HashTableU32U16<N, H4> {
    #[inline]
    fn get_at(&self, idx: usize) -> usize {
        self.dict[idx] as usize
    }
    #[inline]
    fn put_at(&mut self, idx: usize, val: usize) {
        self.dict[idx] = val as u16;
    }
    #[inline]
    fn clear(&mut self) {
        self.dict.fill(0);
    }
    #[inline]
    fn hash(bytes: u64) -> usize {
        if H4 {
            hash4_n::<N>(bytes)
        } else {
            hash_n::<N>(bytes)
        }
    }
}

/// A hash table with `N` entries using 32-bit values (`4 * N` bytes).
///
/// `N` must be a power of two (checked at compile time in [`new`](Self::new)).
#[derive(Debug)]
pub struct HashTableU32<const N: usize = DEFAULT_NODICT_ENTRIES> {
    #[cfg(feature = "alloc")]
    dict: Heap<u32, N>,
    #[cfg(not(feature = "alloc"))]
    dict: [u32; N],
}
impl<const N: usize> Default for HashTableU32<N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize> HashTableU32<N> {
    /// Copies `other`'s entries: a working copy of a dict-seeded table.
    #[cfg(feature = "alloc")]
    #[inline]
    pub(crate) fn copy_from(&mut self, other: &Self) {
        self.dict.copy_from_slice(&other.dict[..]);
    }

    /// Bytes of the entries on the heap.
    #[cfg(feature = "alloc")]
    pub(crate) const fn heap_size(&self) -> usize {
        core::mem::size_of::<[u32; N]>()
    }
    #[cfg(feature = "alloc")]
    #[inline]
    /// Create a new zeroed hash table.
    pub fn new() -> Self {
        const { assert_valid_entries(N) };
        Self {
            dict: zeroed_table(),
        }
    }
    #[cfg(not(feature = "alloc"))]
    #[inline]
    /// Create a new zeroed hash table.
    pub fn new() -> Self {
        const { assert_valid_entries(N) };
        Self { dict: [0u32; N] }
    }

    /// Zero all entries.
    #[inline]
    pub fn clear(&mut self) {
        self.dict.fill(0);
    }

    /// Subtract `offset` from all entries (saturating).
    #[cold]
    pub fn reposition(&mut self, offset: u32) {
        for i in self.dict.iter_mut() {
            *i = i.saturating_sub(offset);
        }
    }
}
impl<const N: usize> HashTable for HashTableU32<N> {
    #[inline]
    fn get_at(&self, idx: usize) -> usize {
        self.dict[idx] as usize
    }
    #[inline]
    fn put_at(&mut self, idx: usize, val: usize) {
        self.dict[idx] = val as u32;
    }
    #[inline]
    fn clear(&mut self) {
        self.dict.fill(0);
    }
    #[inline]
    fn hash(bytes: u64) -> usize {
        hash_n::<N>(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::count_same_bytes;

    fn naive(input: &[u8], cur: usize, source: &[u8], candidate: usize, end: usize) -> usize {
        input[cur..input.len() - end]
            .iter()
            .zip(&source[candidate..])
            .take_while(|(a, b)| a == b)
            .count()
    }

    #[test]
    fn count_same_bytes_matches_naive() {
        let mut input = [0u8; 64];
        for (i, b) in input.iter_mut().enumerate() {
            *b = (i * 7) as u8;
        }
        for src_len in [0, 3, 8, 13, 24, 48] {
            for mismatch in 0..=src_len {
                let mut source = [0u8; 48];
                source[..src_len].copy_from_slice(&input[16..16 + src_len]);
                if mismatch < src_len {
                    source[mismatch] ^= 0xff;
                }
                let source = &source[..src_len];
                for end in [0, 6] {
                    for cand in 0..=src_len {
                        let cur = 16 + cand;
                        if cur > input.len() - end {
                            continue;
                        }
                        let mut c = cur;
                        let n = count_same_bytes(&input, &mut c, source, cand, end);
                        assert_eq!(n, naive(&input, cur, source, cand, end));
                        assert_eq!(c, cur + n);
                    }
                }
            }
        }
    }
}
