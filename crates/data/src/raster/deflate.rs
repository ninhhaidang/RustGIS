//! Deflate for the strips and tiles the raster writers make after a predictor (RFC 1950 zlib
//! around RFC 1951 Deflate), readable by any Deflate reader: older RustGIS, GDAL, QGIS, browsers.
//!
//! After the predictor, smooth values (differences of whole numbers, the floating-point
//! predictor's regrouped and differenced bytes) are mostly a few small bytes and runs of zeros,
//! with little else that repeats: a general match search costs most of the time and finds little
//! a code table and runs don't. So each block of up to 64 KiB is one dynamic Huffman block of
//! literals, with runs of a repeated byte as matches at distance 1; or stored, when it is noise
//! or that is no larger. Float32 rows wide enough split their blocks at the predictor's byte
//! planes (plane 0, plane 1, and planes 2 and 3 together), so planes 0 and 1 each get their own
//! code table and the noisy low planes go out stored. A strip of one byte value is one block of
//! the longest matches. Classes (predictor 1), whose codes repeat across rows and in patterns,
//! keep `miniz_oxide`'s match search at its default level.
//!
//! Code lengths are Huffman's, or, where one would pass 15 bits, limited by package-merge (Larmore
//! and Hirschberg, "A fast algorithm for optimal length-limited Huffman codes", JACM 37(3), 1990).
//! The output depends only on the bytes and their layout: not on the CPU, the thread count or the
//! run.

/// Code-length alphabet order (RFC 1951 §3.2.7).
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// `miniz_oxide`'s effort for classes: its default.
const CLASSES_LEVEL: u8 = 6;

/// Maximum uncompressed bytes per Deflate block (fits one RFC 1951 stored block).
const MAX_BLOCK: usize = 65_535;

/// Precomputed RFC 1951 §3.2.5 length codes for match lengths `3..=258`, indexed by `len - 3`:
/// `(litlen_symbol, extra_bits, extra_value)`.
const LEN_TABLE: [(u16, u8, u8); 256] = {
    let mut t = [(0u16, 0u8, 0u8); 256];
    let bases: [u16; 29] =
        [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
    let extras: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
    let mut i = 0usize;
    while i < 256 {
        let len = (i + 3) as u16;
        let mut c = 0usize;
        while c + 1 < 29 && bases[c + 1] <= len {
            c += 1;
        }
        t[i] = (257 + c as u16, extras[c], (len - bases[c]) as u8);
        i += 1;
    }
    t
};

/// How a raster strip or tile is laid out, so the encoder picks the matching Deflate strategy.
#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    /// Bytes in one uncompressed row of the strip or tile.
    pub line: usize,
    /// TIFF Predictor tag (`1` none/classes, `2` horizontal differencing, `3` floating-point).
    pub predictor: u16,
    /// Bytes per sample (`1`, `2`, `4`, or `8`).
    pub sample_bytes: usize,
}

/// Reusable per-thread scratch space so encoding many strips or tiles makes no repeated heap
/// allocations for run and code-length tables.
#[derive(Default)]
pub(super) struct Scratch {
    runs: Vec<(u32, u32)>,
    rle: Vec<(u8, u8)>,
}

/// Compresses `data` into a standard RFC 1950 zlib-wrapped Deflate stream using `scratch`,
/// returning an owned `Vec<u8>`.
pub(super) fn compress_zlib(data: &[u8], layout: Layout, scratch: &mut Scratch) -> Vec<u8> {
    if let Some(byte) = is_constant(data) {
        return compress_constant(byte, data, &mut scratch.rle);
    }
    if layout.predictor == 1 {
        return miniz_oxide::deflate::compress_to_vec_zlib(data, CLASSES_LEVEL);
    }
    if data.is_empty() {
        // Zlib header (0x78 0x01) + final fixed empty block (0x03 0x00) + Adler-32 of empty (1).
        return vec![0x78, 0x01, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01];
    }

    let plane_split = uses_plane_split(layout) && data.len().is_multiple_of(layout.line);

    // Every emitted block is <= MAX_BLOCK and falls back to stored whenever stored is smaller, so
    // each block writes at most `block.len() + 6` bytes. Adding generous slack guarantees
    // `SliceBitWriter` never runs out of room.
    let est_blocks = if plane_split {
        let rows = data.len() / layout.line;
        let q = layout.line / 4;
        rows.saturating_mul(2 * q.div_ceil(MAX_BLOCK) + (2 * q).div_ceil(MAX_BLOCK))
    } else {
        data.len().div_ceil(MAX_BLOCK)
    };
    let cap = data.len().saturating_add(est_blocks.saturating_mul(16)).saturating_add(128);
    let mut out = vec![0u8; cap];
    if let Some(head) = out.get_mut(..2) {
        head[0] = 0x78;
        head[1] = 0x01;
    }

    let mut bw = SliceBitWriter::new(&mut out, 2);
    let Scratch { runs, rle } = scratch;
    if plane_split {
        // Float32 rows after the floating-point predictor hold four planes, most significant byte
        // first: planes 0 and 1 each get their own segment and code table, and the noisy low
        // planes (2 and 3) share one segment so they go out stored together.
        let q = layout.line / 4;
        let mut row = 0usize;
        while row < data.len() {
            let ends = [row + q, row + 2 * q, row + layout.line];
            let mut from = row;
            for to in ends {
                emit_blocks(&mut bw, data, from, to, to == data.len(), runs, rle);
                from = to;
            }
            row += layout.line;
        }
    } else {
        emit_blocks(&mut bw, data, 0, data.len(), true, runs, rle);
    }

    bw.align_byte();
    bw.write_bytes(&adler32(data).to_be_bytes());
    let final_len = bw.pos;
    if final_len > out.len() {
        miniz_oxide::deflate::compress_to_vec_zlib(data, CLASSES_LEVEL)
    } else {
        out.truncate(final_len);
        out
    }
}

/// Whether `layout` splits each Float32 row into three byte-plane segments.
fn uses_plane_split(layout: Layout) -> bool {
    layout.predictor == 3 && layout.sample_bytes == 4 && layout.line >= 4096 && layout.line.is_multiple_of(4)
}

/// Worst-case zlib framing overhead (headers, stored-block headers, and Adler-32) for `pieces`
/// strips or tiles totalling `raw_bytes` uncompressed bytes across `total_rows` rows, given
/// `layout`. Always at least `raw_bytes / 512` to cover `miniz_oxide`'s stored-block expansion.
pub(super) fn worst_overhead(pieces: u64, raw_bytes: u64, total_rows: u64, layout: Layout) -> u64 {
    let blocks = if uses_plane_split(layout) {
        let q = (layout.line / 4) as u64;
        let max_block = MAX_BLOCK as u64;
        let per_row = (2 * q.div_ceil(max_block)).saturating_add((2 * q).div_ceil(max_block));
        total_rows.saturating_mul(per_row)
    } else {
        (raw_bytes / (MAX_BLOCK as u64)).saturating_add(pieces)
    };
    // Each piece has 2-byte zlib header + 4-byte Adler-32; each stored block adds at most 6 bytes
    // (3-bit header + up to 7-bit byte alignment + 4-byte LEN/NLEN).
    pieces.saturating_mul(6).saturating_add(blocks.saturating_mul(6)).max(raw_bytes / 512)
}

/// Encodes `data[from..to]` in blocks of at most [`MAX_BLOCK`] bytes, the last one final when
/// `last`; a block that looks like noise goes out stored without counting it.
fn emit_blocks(
    bw: &mut SliceBitWriter<'_>,
    data: &[u8],
    from: usize,
    to: usize,
    last: bool,
    runs: &mut Vec<(u32, u32)>,
    rle: &mut Vec<(u8, u8)>,
) {
    let mut pos = from;
    while pos < to {
        let end = (pos + MAX_BLOCK).min(to);
        let is_last = last && end == to;
        let block = data.get(pos..end).unwrap_or_default();
        if likely_incompressible(block) {
            emit_stored(bw, block, is_last);
        } else {
            emit_block(bw, data, pos, end, is_last, runs, rle);
        }
        pos = end;
    }
}

/// Chunked Adler-32 (RFC 1950): processes 16 bytes at a time without loop-carried dependencies so
/// LLVM auto-vectorizes it cleanly in pure safe Rust.
#[inline]
fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    // 5552 is the largest chunk that keeps `s2` within `u32` before reducing mod 65521.
    for block in data.chunks(5552) {
        let (chunks, rem) = block.as_chunks::<16>();
        for c in chunks {
            s2 += s1 * 16;
            let mut sum = 0u32;
            let mut weighted = 0u32;
            for (i, &b) in c.iter().enumerate() {
                let v = u32::from(b);
                sum += v;
                weighted += v * (16 - i as u32);
            }
            s1 += sum;
            s2 += weighted;
        }
        for &b in rem {
            s1 += u32::from(b);
            s2 += s1;
        }
        s1 %= MOD;
        s2 %= MOD;
    }
    (s2 << 16) | s1
}

/// Exact Adler-32 of `len` copies of `byte`, in O(1) arithmetic.
#[inline]
fn adler32_const(byte: u8, len: usize) -> u32 {
    const MOD: u128 = 65_521;
    let n = len as u128;
    let b = u128::from(byte);
    let s1 = ((1 + n * b) % MOD) as u32;
    let tri = (n * (n + 1) / 2) % MOD;
    let s2 = ((n + b * tri) % MOD) as u32;
    (s2 << 16) | s1
}

/// Returns `Some(byte)` when `data` has at least 16 bytes and every byte equals `byte`.
fn is_constant(data: &[u8]) -> Option<u8> {
    let &first = data.first()?;
    if data.len() < 16 {
        return None;
    }
    let word = u64::from_ne_bytes([first; 8]);
    let (chunks, rem) = data.as_chunks::<8>();
    if chunks.iter().any(|&c| u64::from_ne_bytes(c) != word) {
        return None;
    }
    if rem.iter().any(|&b| b != first) {
        return None;
    }
    Some(first)
}

/// Slice-backed LSB-first Deflate bit writer writing into pre-allocated output space.
struct SliceBitWriter<'a> {
    dst: &'a mut [u8],
    pos: usize,
    buf: u64,
    nbits: u32,
}

impl<'a> SliceBitWriter<'a> {
    #[inline]
    fn new(dst: &'a mut [u8], start: usize) -> Self {
        Self { dst, pos: start, buf: 0, nbits: 0 }
    }

    #[inline(always)]
    fn put(&mut self, bits: u64, count: u32) {
        self.buf |= bits << self.nbits;
        self.nbits += count;
        if self.nbits >= 32 {
            let p = self.pos;
            if let Some(slot) = self.dst.get_mut(p..p + 4) {
                slot.copy_from_slice(&(self.buf as u32).to_le_bytes());
            }
            self.pos = p + 4;
            self.buf >>= 32;
            self.nbits -= 32;
        }
    }

    #[inline(always)]
    fn flush64(&mut self) {
        let p = self.pos;
        let bytes = (self.nbits >> 3) as usize;
        if let Some(slot) = self.dst.get_mut(p..p + 8) {
            slot.copy_from_slice(&self.buf.to_le_bytes());
        } else if let Some(slot) = self.dst.get_mut(p..p + bytes) {
            let le = self.buf.to_le_bytes();
            if let Some(src) = le.get(..bytes) {
                slot.copy_from_slice(src);
            }
        }
        self.pos = p + bytes;
        self.buf = self.buf.checked_shr((bytes * 8) as u32).unwrap_or(0);
        self.nbits &= 7;
    }

    #[inline]
    fn align_byte(&mut self) {
        let bytes = ((self.nbits + 7) >> 3) as usize;
        if bytes > 0 {
            let le = self.buf.to_le_bytes();
            let p = self.pos;
            if let (Some(slot), Some(src)) = (self.dst.get_mut(p..p + bytes), le.get(..bytes)) {
                slot.copy_from_slice(src);
            }
            self.pos = p + bytes;
            self.buf = 0;
            self.nbits = 0;
        }
    }

    #[inline]
    fn write_bytes(&mut self, data: &[u8]) {
        debug_assert_eq!(self.nbits, 0);
        let p = self.pos;
        if let Some(slot) = self.dst.get_mut(p..p + data.len()) {
            slot.copy_from_slice(data);
        }
        self.pos = p + data.len();
    }
}

/// The code lengths of Huffman's own tree for `active` (each symbol's count and number, least
/// first, three or more), into `lens`; `false`, with nothing written, when one would be longer than
/// `max_bits`. The two least of the counts left and the trees made so far join, a count before a
/// tree of the same weight: trees come in order of weight, so nothing is searched for, and the
/// lengths are those [`limited_lengths`] gives, in a fraction of its time.
fn plain_lengths<const N: usize>(active: &[(u64, u16)], max_bits: usize, lens: &mut [u8; N]) -> bool {
    let n = active.len();
    // Each tree's weight, and the tree each symbol and each tree was joined into.
    let (mut weight, mut leaf, mut tree) = ([0u64; N], [0u16; N], [0u16; N]);
    let (mut li, mut ti) = (0usize, 0usize);
    let joins = n.saturating_sub(1);
    for k in 0..joins {
        let mut sum = 0u64;
        for _ in 0..2 {
            let count = active.get(li).map(|a| a.0);
            let made = weight.get(ti).copied().filter(|_| ti < k);
            match (count, made) {
                (Some(c), made) if made.is_none_or(|m| c <= m) => {
                    sum = sum.saturating_add(c);
                    if let Some(l) = leaf.get_mut(li) {
                        *l = k as u16;
                    }
                    li += 1;
                }
                (_, Some(m)) => {
                    sum = sum.saturating_add(m);
                    if let Some(t) = tree.get_mut(ti) {
                        *t = k as u16;
                    }
                    ti += 1;
                }
                _ => return false,
            }
        }
        if let Some(w) = weight.get_mut(k) {
            *w = sum;
        }
    }
    // Depths from the root, the last tree, down; the least count is deepest.
    let mut depth = [0u16; N];
    let under = |depth: &[u16; N], at: u16| depth.get(usize::from(at)).map_or(u16::MAX, |d| d.saturating_add(1));
    for t in (0..joins.saturating_sub(1)).rev() {
        let d = tree.get(t).map_or(u16::MAX, |up| under(&depth, *up));
        if let Some(slot) = depth.get_mut(t) {
            *slot = d;
        }
    }
    if leaf.first().is_none_or(|l| usize::from(under(&depth, *l)) > max_bits) {
        return false;
    }
    for (&(_, sym), l) in active.iter().zip(&leaf) {
        if let Some(slot) = lens.get_mut(usize::from(sym)) {
            *slot = under(&depth, *l) as u8;
        }
    }
    true
}

/// The code lengths of at most `max_bits` for `active` (as [`plain_lengths`] takes it) with the
/// fewest bits in all, by package-merge (Larmore and Hirschberg 1990), into `lens`.
fn limited_lengths<const N: usize>(active: &[(u64, u16)], max_bits: usize, lens: &mut [u8; N]) {
    let n = active.len();
    let mut packages: Vec<(u32, u32)> = Vec::with_capacity(n.saturating_mul(max_bits));
    let mut cur: Vec<(u64, u32)> = active.iter().enumerate().map(|(i, &(w, _))| (w, i as u32)).collect();
    let mut next: Vec<(u64, u32)> = Vec::with_capacity(n.saturating_mul(2));

    for _ in 1..max_bits {
        next.clear();
        let num_pkgs = cur.len() / 2;
        let pkg_base = n + packages.len();
        for p in 0..num_pkgs {
            if let (Some(&(_, i0)), Some(&(_, i1))) = (cur.get(2 * p), cur.get(2 * p + 1)) {
                packages.push((i0, i1));
            }
        }
        let mut li = 0usize;
        let mut pi = 0usize;
        while li < n && pi < num_pkgs {
            let lw = active.get(li).map_or(u64::MAX, |a| a.0);
            let pw = cur.get(2 * pi).map_or(0, |a| a.0).saturating_add(cur.get(2 * pi + 1).map_or(0, |a| a.0));
            if lw <= pw {
                next.push((lw, li as u32));
                li += 1;
            } else {
                next.push((pw, (pkg_base + pi) as u32));
                pi += 1;
            }
        }
        while li < n {
            if let Some(&(lw, _)) = active.get(li) {
                next.push((lw, li as u32));
            }
            li += 1;
        }
        while pi < num_pkgs {
            let pw = cur.get(2 * pi).map_or(0, |a| a.0).saturating_add(cur.get(2 * pi + 1).map_or(0, |a| a.0));
            next.push((pw, (pkg_base + pi) as u32));
            pi += 1;
        }
        std::mem::swap(&mut cur, &mut next);
    }

    let mut counts = vec![0u32; n + packages.len()];
    for &(_, idx) in cur.iter().take(2 * n - 2) {
        if let Some(c) = counts.get_mut(idx as usize) {
            *c += 1;
        }
    }
    for p in (0..packages.len()).rev() {
        let c = counts.get(n + p).copied().unwrap_or(0);
        if c > 0
            && let Some(&(l, r)) = packages.get(p)
        {
            if let Some(lc) = counts.get_mut(l as usize) {
                *lc += c;
            }
            if let Some(rc) = counts.get_mut(r as usize) {
                *rc += c;
            }
        }
    }
    for (i, &(_, sym)) in active.iter().enumerate() {
        if let (Some(&cnt), Some(slot)) = (counts.get(i), lens.get_mut(usize::from(sym))) {
            *slot = cnt as u8;
        }
    }
}

/// Canonical Huffman coding with lengths of at most `max_bits`.
/// Returns `(lens, codes)` where `codes[s]` is bit-reversed (LSB-first) for RFC 1951.
fn build_huffman<const N: usize>(freqs: &[u32; N], max_bits: usize) -> ([u8; N], [u16; N]) {
    let mut active = [(0u64, 0u16); N];
    let mut n = 0usize;
    for (s, &f) in freqs.iter().enumerate() {
        if f > 0
            && let Some(slot) = active.get_mut(n)
        {
            *slot = (u64::from(f), s as u16);
            n += 1;
        }
    }
    let mut lens = [0u8; N];
    let mut codes = [0u16; N];
    if n == 0 {
        return (lens, codes);
    }
    if n == 1 {
        if let Some(l) = lens.get_mut(usize::from(active[0].1)) {
            *l = 1;
        }
        return (lens, codes);
    }
    if n == 2 {
        let s0 = usize::from(active[0].1);
        let s1 = usize::from(active[1].1);
        let (lo, hi) = if s0 < s1 { (s0, s1) } else { (s1, s0) };
        if let Some(l) = lens.get_mut(lo) {
            *l = 1;
        }
        if let Some(l) = lens.get_mut(hi) {
            *l = 1;
        }
        if let Some(c) = codes.get_mut(lo) {
            *c = 0;
        }
        if let Some(c) = codes.get_mut(hi) {
            *c = 1;
        }
        return (lens, codes);
    }

    let active = active.get_mut(..n).unwrap_or(&mut []);
    active.sort_unstable();
    if !plain_lengths(active, max_bits, &mut lens) {
        limited_lengths(active, max_bits, &mut lens);
    }

    // Canonical bit-reversed codes (RFC 1951 §3.2.2).
    let mut bl_count = [0u16; 16];
    for &l in &lens {
        if l > 0
            && let Some(c) = bl_count.get_mut(usize::from(l))
        {
            *c += 1;
        }
    }
    let mut next_code = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..=max_bits.min(15) {
        code = (code + bl_count.get(bits - 1).copied().unwrap_or(0)) << 1;
        if let Some(nc) = next_code.get_mut(bits) {
            *nc = code;
        }
    }
    for s in 0..N {
        let l = lens.get(s).copied().unwrap_or(0);
        if l > 0
            && let Some(nc) = next_code.get_mut(usize::from(l))
        {
            let c = *nc;
            *nc += 1;
            if let Some(slot) = codes.get_mut(s) {
                *slot = c.reverse_bits() >> (16 - l);
            }
        }
    }
    (lens, codes)
}

/// Run-length encodes `lens` into RFC 1951 §3.2.7 code-length symbols (`0..=18`).
fn rle_code_lengths(lens: &[u8], out: &mut Vec<(u8, u8)>, cl_freqs: &mut [u32; 19]) {
    let mut i = 0;
    while let Some(&l) = lens.get(i) {
        let mut run = 1;
        while lens.get(i + run) == Some(&l) {
            run += 1;
        }
        if l == 0 {
            let mut rem = run;
            while rem >= 11 {
                let take = rem.min(138);
                out.push((18, (take - 11) as u8));
                cl_freqs[18] += 1;
                rem -= take;
            }
            if rem >= 3 {
                out.push((17, (rem - 3) as u8));
                cl_freqs[17] += 1;
                rem = 0;
            }
            while rem > 0 {
                out.push((0, 0));
                cl_freqs[0] += 1;
                rem -= 1;
            }
        } else {
            out.push((l, 0));
            if let Some(f) = cl_freqs.get_mut(usize::from(l)) {
                *f += 1;
            }
            let mut rem = run - 1;
            while rem >= 3 {
                let take = rem.min(6);
                out.push((16, (take - 3) as u8));
                cl_freqs[16] += 1;
                rem -= take;
            }
            while rem > 0 {
                out.push((l, 0));
                if let Some(f) = cl_freqs.get_mut(usize::from(l)) {
                    *f += 1;
                }
                rem -= 1;
            }
        }
        i += run;
    }
}

/// Writes the dynamic Huffman header (BFINAL, BTYPE=2, HLIT, HDIST, HCLEN, code-length trees).
fn emit_dynamic_header(
    bw: &mut SliceBitWriter<'_>,
    is_last: bool,
    hlit: usize,
    hdist: usize,
    hclen: usize,
    cl_lens: &[u8; 19],
    cl_codes: &[u16; 19],
    rle: &[(u8, u8)],
) {
    bw.put(u64::from(is_last), 1);
    bw.put(2, 2);
    bw.put((hlit - 257) as u64, 5);
    bw.put((hdist - 1) as u64, 5);
    bw.put((hclen - 4) as u64, 4);
    for &idx in CL_ORDER.iter().take(hclen) {
        bw.put(u64::from(cl_lens[idx]), 3);
    }
    for &(sym, extra) in rle {
        let idx = usize::from(sym);
        if let (Some(&c), Some(&l)) = (cl_codes.get(idx), cl_lens.get(idx)) {
            bw.put(u64::from(c), u32::from(l));
        }
        match sym {
            16 => bw.put(u64::from(extra), 2),
            17 => bw.put(u64::from(extra), 3),
            18 => bw.put(u64::from(extra), 7),
            _ => {}
        }
    }
}

fn emit_stored(bw: &mut SliceBitWriter<'_>, block: &[u8], is_last: bool) {
    bw.put(u64::from(is_last), 1);
    bw.put(0, 2);
    bw.align_byte();
    let l16 = block.len() as u16;
    bw.write_bytes(&l16.to_le_bytes());
    bw.write_bytes(&(!l16).to_le_bytes());
    bw.write_bytes(block);
}

/// Encodes a constant strip of `data.len() >= 16` identical bytes in one minimal dynamic block.
fn compress_constant(byte: u8, data: &[u8], rle: &mut Vec<(u8, u8)>) -> Vec<u8> {
    let len = data.len();
    let cap = (len / 258) + 256;
    let mut out = vec![0u8; cap];
    if let Some(head) = out.get_mut(..2) {
        head[0] = 0x78;
        head[1] = 0x01;
    }
    let mut bw = SliceBitWriter::new(&mut out, 2);
    let rem_total = len - 1;
    let full_258 = rem_total / 258;
    let rem = rem_total % 258;

    let mut ll_freqs = [0u32; 286];
    ll_freqs[usize::from(byte)] = 1;
    ll_freqs[256] = 1;
    if full_258 > 0 {
        ll_freqs[285] = full_258 as u32;
    }
    if rem >= 3
        && let Some(&(sym, _, _)) = LEN_TABLE.get(rem - 3)
        && let Some(f) = ll_freqs.get_mut(usize::from(sym))
    {
        *f += 1;
    } else if rem > 0 {
        ll_freqs[usize::from(byte)] += rem as u32;
    }

    let (ll_lens, ll_codes) = build_huffman(&ll_freqs, 15);
    let mut hlit = 286usize;
    while hlit > 257 && ll_lens.get(hlit - 1) == Some(&0) {
        hlit -= 1;
    }
    let dist_lens = [1u8; 1];
    rle.clear();
    let mut cl_freqs = [0u32; 19];
    rle_code_lengths(ll_lens.get(..hlit).unwrap_or_default(), rle, &mut cl_freqs);
    rle_code_lengths(&dist_lens, rle, &mut cl_freqs);
    let (cl_lens, cl_codes) = build_huffman(&cl_freqs, 7);
    let mut hclen = 19usize;
    while hclen > 4 && CL_ORDER.get(hclen - 1).and_then(|&i| cl_lens.get(i)) == Some(&0) {
        hclen -= 1;
    }

    emit_dynamic_header(&mut bw, true, hlit, 1, hclen, &cl_lens, &cl_codes, rle);

    let b_idx = usize::from(byte);
    bw.put(u64::from(ll_codes[b_idx]), u32::from(ll_lens[b_idx]));
    // Length 258 (sym 285, 0 extra bits) followed by distance 1 (code 0, 1 bit = 0).
    let c285 = u64::from(ll_codes[285]);
    let l285 = u32::from(ll_lens[285]) + 1;
    for _ in 0..full_258 {
        bw.put(c285, l285);
    }
    if rem >= 3
        && let Some(&(sym, eb, ev)) = LEN_TABLE.get(rem - 3)
    {
        let si = usize::from(sym);
        if let (Some(&c), Some(&l)) = (ll_codes.get(si), ll_lens.get(si)) {
            bw.put(u64::from(c), u32::from(l));
        }
        if eb > 0 {
            bw.put(u64::from(ev), u32::from(eb));
        }
        bw.put(0, 1);
    } else {
        for _ in 0..rem {
            bw.put(u64::from(ll_codes[b_idx]), u32::from(ll_lens[b_idx]));
        }
    }
    bw.put(u64::from(ll_codes[256]), u32::from(ll_lens[256]));
    bw.align_byte();
    bw.write_bytes(&adler32_const(byte, len).to_be_bytes());
    let final_len = bw.pos;
    if final_len > out.len() {
        miniz_oxide::deflate::compress_to_vec_zlib(data, CLASSES_LEVEL)
    } else {
        out.truncate(final_len);
        out
    }
}

/// A run of one byte this long or longer, after the same byte, is sent as a match at distance 1.
const MIN_RUN: usize = 4;

/// Writes `data[pos..end]` as one dynamic Huffman block of literals and, for runs of the byte
/// before them, matches at distance 1; or stored, when that is no larger. `runs` and `rle` are
/// scratch space.
fn emit_block(
    bw: &mut SliceBitWriter<'_>,
    data: &[u8],
    pos: usize,
    end: usize,
    is_last: bool,
    runs: &mut Vec<(u32, u32)>,
    rle: &mut Vec<(u8, u8)>,
) {
    let block = data.get(pos..end).unwrap_or_default();
    let len = block.len();

    // Every byte counted as a literal first; each run found takes its bytes back out.
    let mut h = [[0u32; 256]; 4];
    let (quads, rem) = block.as_chunks::<4>();
    for &[b0, b1, b2, b3] in quads {
        h[0][usize::from(b0)] += 1;
        h[1][usize::from(b1)] += 1;
        h[2][usize::from(b2)] += 1;
        h[3][usize::from(b3)] += 1;
    }
    for &b in rem {
        h[0][usize::from(b)] += 1;
    }
    let mut ll_freqs = [0u32; 286];
    for (i, f) in ll_freqs.iter_mut().take(256).enumerate() {
        *f = h[0][i] + h[1][i] + h[2][i] + h[3][i];
    }
    ll_freqs[256] = 1;

    // Runs: where `MIN_RUN` bytes in a row each equal the byte before it, that byte repeats from
    // there. The first byte of the stream has none before it.
    runs.clear();
    let mut dist_freqs = [0u32; 30];
    let mut extra_bits = 0u64;
    let mut i = usize::from(pos == 0);
    while i < len {
        let Some(start) = next_run(data, pos, i, len) else { break };
        let Some(&b) = data.get(pos + start - 1) else { break };
        let mut stop = start + MIN_RUN;
        while block.get(stop) == Some(&b) {
            stop += 1;
        }
        // Matches of at most 258 bytes; a last piece shorter than 3 stays literals.
        let mut at = start;
        while stop - at >= 3 {
            let n = (stop - at).min(258);
            runs.push((at as u32, n as u32));
            if let Some(&(sym, eb, _)) = LEN_TABLE.get(n - 3)
                && let Some(f) = ll_freqs.get_mut(usize::from(sym))
            {
                *f += 1;
                extra_bits += u64::from(eb);
            }
            ll_freqs[usize::from(b)] -= n as u32;
            dist_freqs[0] += 1;
            at += n;
        }
        i = stop;
    }

    let (ll_lens, ll_codes) = build_huffman(&ll_freqs, 15);
    let (dist_lens, dist_codes) = build_huffman(&dist_freqs, 15);
    let mut hlit = 286usize;
    while hlit > 257 && ll_lens.get(hlit - 1) == Some(&0) {
        hlit -= 1;
    }
    // One distance code at most (distance 1); none at all, sent as one zero length, when no run.
    let hdist = 1usize;

    rle.clear();
    let mut cl_freqs = [0u32; 19];
    rle_code_lengths(ll_lens.get(..hlit).unwrap_or_default(), rle, &mut cl_freqs);
    rle_code_lengths(dist_lens.get(..hdist).unwrap_or_default(), rle, &mut cl_freqs);
    let (cl_lens, cl_codes) = build_huffman(&cl_freqs, 7);
    let mut hclen = 19usize;
    while hclen > 4 && CL_ORDER.get(hclen - 1).and_then(|&i| cl_lens.get(i)) == Some(&0) {
        hclen -= 1;
    }

    let mut dyn_bits: u64 = 17 + (hclen as u64) * 3 + extra_bits;
    for &(sym, _) in rle.iter() {
        dyn_bits += u64::from(cl_lens.get(usize::from(sym)).copied().unwrap_or(0));
        dyn_bits += match sym {
            16 => 2,
            17 => 3,
            18 => 7,
            _ => 0,
        };
    }
    for (&f, &l) in ll_freqs.iter().zip(&ll_lens) {
        dyn_bits += u64::from(f) * u64::from(l);
    }
    dyn_bits += u64::from(dist_freqs[0]) * u64::from(dist_lens[0]);
    let pad_bits = (8 - ((bw.nbits + 3) % 8)) % 8;
    let stored_bits = 3 + u64::from(pad_bits) + 32 + (len as u64) * 8;
    if len <= MAX_BLOCK && stored_bits <= dyn_bits {
        emit_stored(bw, block, is_last);
        return;
    }

    emit_dynamic_header(bw, is_last, hlit, hdist, hclen, &cl_lens, &cl_codes, rle);

    // A match's length code, its extra bits and the distance code in one: at most 15 + 5 + 1 bits.
    let (d_code, d_len) = (u64::from(dist_codes[0]), u32::from(dist_lens[0]));
    let mut from = 0usize;
    for &(at, n) in runs.iter() {
        let (at, n) = (at as usize, n as usize);
        put_literals(bw, block.get(from..at).unwrap_or_default(), &ll_lens, &ll_codes);
        if let Some(&(sym, eb, ev)) = LEN_TABLE.get(n - 3) {
            let si = usize::from(sym);
            let sl = u32::from(ll_lens[si]);
            let bits = u64::from(ll_codes[si]) | (u64::from(ev) << sl) | (d_code << (sl + u32::from(eb)));
            bw.put(bits, sl + u32::from(eb) + d_len);
        }
        from = at + n;
    }
    put_literals(bw, block.get(from..).unwrap_or_default(), &ll_lens, &ll_codes);
    bw.put(u64::from(ll_codes[256]), u32::from(ll_lens[256]));
}

/// Where, from `i` in the block `data[pos..pos + len]` on, the next `MIN_RUN` bytes in a row each
/// equal the byte before them (`pos + i >= 1`); eight bytes compared at once, five ahead at a time.
#[inline]
fn next_run(data: &[u8], pos: usize, mut i: usize, len: usize) -> Option<usize> {
    const LOW: u64 = 0x7F7F_7F7F_7F7F_7F7F;
    while i + 8 <= len {
        let (Some(Ok(a)), Some(Ok(b))) =
            (data.get(pos + i..pos + i + 8).map(<[u8; 8]>::try_from), data.get(pos + i - 1..pos + i + 7).map(<[u8; 8]>::try_from))
        else {
            break;
        };
        let x = u64::from_le_bytes(a) ^ u64::from_le_bytes(b);
        // The top bit of each byte of `x` that is zero, exactly; then of each that starts four.
        let zero = !(((x & LOW) + LOW) | x | LOW);
        let four = zero & (zero >> 8) & (zero >> 16) & (zero >> 24);
        if four != 0 {
            return Some(i + (four.trailing_zeros() / 8) as usize);
        }
        // A run starting in the last three bytes isn't seen whole yet.
        i += 5;
    }
    let mut same = 0usize;
    while i < len {
        if data.get(pos + i) == data.get(pos + i - 1) {
            same += 1;
            if same == MIN_RUN {
                return Some(i + 1 - MIN_RUN);
            }
        } else {
            same = 0;
        }
        i += 1;
    }
    None
}

/// Writes `bytes` as literals, three to a 64-bit flush.
#[inline]
fn put_literals(bw: &mut SliceBitWriter<'_>, bytes: &[u8], lens: &[u8; 286], codes: &[u16; 286]) {
    // Down to at most 7 bits waiting, so three codes (7 + 3 * 15 = 52 bits) fit the buffer.
    bw.flush64();
    let (triples, rem) = bytes.as_chunks::<3>();
    for &[b0, b1, b2] in triples {
        let (s0, s1, s2) = (usize::from(b0), usize::from(b1), usize::from(b2));
        let mut buf = bw.buf;
        let mut nbits = bw.nbits;
        buf |= u64::from(codes[s0]) << nbits;
        nbits += u32::from(lens[s0]);
        buf |= u64::from(codes[s1]) << nbits;
        nbits += u32::from(lens[s1]);
        buf |= u64::from(codes[s2]) << nbits;
        nbits += u32::from(lens[s2]);
        bw.buf = buf;
        bw.nbits = nbits;
        bw.flush64();
    }
    for &b in rem {
        let s = usize::from(b);
        bw.put(u64::from(codes[s]), u32::from(lens[s]));
    }
}

/// Samples 256 bytes across `block`; a near-uniform byte spread predicts incompressible noise.
#[inline]
fn likely_incompressible(block: &[u8]) -> bool {
    if block.len() < 1024 {
        return false;
    }
    let step = block.len() / 256;
    let mut seen = [0u64; 4];
    let mut distinct = 0u32;
    let mut i = 0;
    for _ in 0..256 {
        if let Some(&b) = block.get(i) {
            let idx = usize::from(b);
            let bit = 1u64 << (idx & 63);
            let slot = &mut seen[idx >> 6];
            if (*slot & bit) == 0 {
                *slot |= bit;
                distinct += 1;
            }
        }
        i += step;
    }
    distinct >= 152
}

#[cfg(test)]
mod tests {

    use super::*;

    /// `compressed` inflated by `miniz_oxide` and by `zlib-rs`, which must agree.
    fn decode_both(compressed: &[u8]) -> Vec<u8> {
        let a = miniz_oxide::inflate::decompress_to_vec_zlib(compressed).expect("miniz_oxide inflate");
        // One byte of room more than `a`, so output past it would show.
        let mut room = vec![0u8; a.len() + 1];
        let (b, code) = zlib_rs::decompress_slice(&mut room, compressed, zlib_rs::InflateConfig::default());
        assert_eq!(code, zlib_rs::ReturnCode::Ok, "zlib-rs inflate");
        assert_eq!(a, b);
        a
    }

    #[test]
    fn runs_at_every_length_and_boundary_round_trip() {
        // Runs of each length around the shortest taken (4), a match's longest (258) and its
        // multiples, at the start of the stream, after a block boundary and across one.
        let mut scratch = Scratch::default();
        let layout = Layout { line: 1000, predictor: 2, sample_bytes: 1 };
        let mut data = Vec::new();
        for n in [1usize, 2, 3, 4, 5, 257, 258, 259, 260, 261, 262, 516, 517, 518, 519, 70_000] {
            data.extend(std::iter::repeat_n((n % 251) as u8, n));
            data.extend([0xF0, 0x0F, 0x55]);
        }
        let starts = [0usize, 1, 3, 4, MAX_BLOCK - 2, MAX_BLOCK, MAX_BLOCK + 1];
        for skip in starts {
            let mut d = vec![9u8; 6];
            d.extend(std::iter::repeat_n(1u8, skip));
            d.extend(&data);
            d.extend(std::iter::repeat_n(7u8, 300));
            let z = compress_zlib(&d, layout, &mut scratch);
            assert_eq!(decode_both(&z), d, "after {skip}");
            assert!(z.len() < d.len() / 20, "runs make it small: {} of {}", z.len(), d.len());
        }
    }

    #[test]
    fn adler32_matches_reference_and_const() {
        let ref_adler = |data: &[u8]| -> u32 {
            let (mut s1, mut s2) = (1u32, 0u32);
            for &b in data {
                s1 = (s1 + u32::from(b)) % 65_521;
                s2 = (s2 + s1) % 65_521;
            }
            (s2 << 16) | s1
        };
        for len in [0usize, 1, 15, 16, 17, 31, 5551, 5552, 5553, 12_345] {
            let data: Vec<u8> = (0..len).map(|i| ((i * 131 + 17) & 0xFF) as u8).collect();
            assert_eq!(adler32(&data), ref_adler(&data), "len {len}");
            let constant = vec![0xB5u8; len];
            assert_eq!(adler32(&constant), ref_adler(&constant), "const len {len}");
            assert_eq!(adler32_const(0xB5, len), ref_adler(&constant), "const O(1) len {len}");
        }
    }

    #[test]
    fn package_merge_respects_max_bits_and_kraft_sum_on_skewed_weights() {
        // Fibonacci-like weights that force a plain Huffman tree past 15 bits (24 symbols -> depth 23).
        let mut freqs = [0u32; 286];
        let (mut a, mut b) = (1u32, 1u32);
        for f in freqs.iter_mut().take(24) {
            *f = a;
            let next = a.saturating_add(b);
            a = b;
            b = next;
        }
        let (lens, _) = build_huffman(&freqs, 15);
        let mut kraft = 0u64;
        for (i, &l) in lens.iter().enumerate() {
            if freqs[i] > 0 {
                assert!((1..=15).contains(&l), "sym {i} length {l}");
                kraft += 1u64 << (15 - l);
            } else {
                assert_eq!(l, 0);
            }
        }
        assert_eq!(kraft, 1u64 << 15);
    }

    /// Huffman's tree gives package-merge's lengths wherever none passes the limit, so the files
    /// are the same bytes; where one does, it says so.
    #[test]
    fn plain_lengths_are_the_limited_ones() {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let (mut plain, mut past) = (0, 0);
        for round in 0..30_000 {
            let n = 3 + (next() % 284) as usize;
            // Flat, tied, skewed by different amounts, and noise's counts.
            let mut active: Vec<(u64, u16)> = (0..n)
                .map(|s| {
                    let f = match round % 5 {
                        0 => 1 + next() % 4,
                        1 => 1 + next() % 65_535,
                        2 => 1 + (65_535 >> (next() % 16)),
                        3 => 1 + (next() % 65_535) / (1 + s as u64 * s as u64),
                        _ => 200 + next() % 50,
                    };
                    (f, s as u16)
                })
                .collect();
            active.sort_unstable();
            for bits in [15, 7] {
                if 1 << bits < n {
                    continue;
                }
                let (mut a, mut b) = ([0u8; 286], [0u8; 286]);
                limited_lengths(&active, bits, &mut b);
                if plain_lengths(&active, bits, &mut a) {
                    assert_eq!(a, b, "{bits} bits, {active:?}");
                    plain += 1;
                } else {
                    assert_eq!(a, [0; 286]);
                    assert_eq!(b.iter().max(), Some(&(bits as u8)));
                    past += 1;
                }
            }
        }
        assert!(plain > 1000 && past > 100, "{plain} {past}");
    }

    #[test]
    fn round_trips_every_layout_edge_case_and_is_deterministic() {
        let mut scratch = Scratch::default();
        let mut rng = 0x517c_c1b7_2722_0a95u64;
        let mut next_byte = || -> u8 {
            rng = rng.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (rng >> 56) as u8
        };

        // 1. Empty, 1 byte, 15 bytes, 16 bytes constant, 100 KiB constant
        let cases: Vec<(Vec<u8>, Layout)> = vec![
            (Vec::new(), Layout { line: 0, predictor: 2, sample_bytes: 1 }),
            (vec![42], Layout { line: 1, predictor: 2, sample_bytes: 1 }),
            (vec![7; 15], Layout { line: 15, predictor: 2, sample_bytes: 1 }),
            (vec![0xA5; 16], Layout { line: 16, predictor: 2, sample_bytes: 1 }),
            (vec![0; 100_000], Layout { line: 1000, predictor: 2, sample_bytes: 1 }),
            // 2. Smooth deltas (HuffOnly path)
            ((0..150_000).map(|_| (next_byte() & 7).wrapping_sub(3)).collect(), Layout { line: 1000, predictor: 2, sample_bytes: 1 }),
            // 3. Pure incompressible random (Stored path, spanning multiple 64 KiB blocks)
            ((0..200_000).map(|_| next_byte()).collect(), Layout { line: 1000, predictor: 2, sample_bytes: 1 }),
            // 4. Wide Float32 Predictor 3 (plane-split path: P0 zeros, P1 deltas, P2+P3 noise)
            (
                {
                    let line = 8000usize;
                    let q = line / 4;
                    let mut buf = Vec::with_capacity(line * 5);
                    for _ in 0..5 {
                        buf.extend(std::iter::repeat_n(0u8, q));
                        buf.extend((0..q).map(|_| (next_byte() & 3).wrapping_sub(1)));
                        buf.extend((0..2 * q).map(|_| next_byte()));
                    }
                    buf
                },
                Layout { line: 8000, predictor: 3, sample_bytes: 4 },
            ),
            // 5. Float32 classes (stride = 4 + row-above repeats)
            (
                {
                    let w = 200usize;
                    let mut buf = Vec::with_capacity(w * 20 * 4);
                    for y in 0..20 {
                        for x in 0..w {
                            let c = ((x / 17 + y / 5) % 6 + 1) as f32;
                            buf.extend_from_slice(&c.to_le_bytes());
                        }
                    }
                    buf
                },
                Layout { line: 800, predictor: 1, sample_bytes: 4 },
            ),
            // 6. UInt8 classes (stride = 1 + row-above repeats)
            (
                {
                    let w = 200usize;
                    let mut buf = Vec::with_capacity(w * 40);
                    for y in 0..40 {
                        for x in 0..w {
                            buf.push(((x / 9 + y / 7) % 12 + 1) as u8);
                        }
                    }
                    buf
                },
                Layout { line: 200, predictor: 1, sample_bytes: 1 },
            ),
            // 7. Wide multi-band float tile with long Huffman codes (exercises header->flush64
            //    and multi-byte distance packing with extra distance bits)
            (
                (0..120_000).map(|i| if i % 997 == 0 { next_byte() } else { ((i * 37) % 19) as u8 }).collect(),
                Layout { line: 8192, predictor: 2, sample_bytes: 4 },
            ),
            (
                {
                    let px = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
                    let mut buf = Vec::with_capacity(16 * 5000);
                    for i in 0..5000 {
                        if i % 37 == 0 {
                            buf.extend((0..16).map(|_| next_byte()));
                        } else {
                            buf.extend_from_slice(&px);
                        }
                    }
                    buf
                },
                Layout { line: 1600, predictor: 1, sample_bytes: 4 },
            ),
        ];

        for (i, (raw, layout)) in cases.iter().enumerate() {
            let z1 = compress_zlib(raw, *layout, &mut scratch);
            let z2 = compress_zlib(raw, *layout, &mut Scratch::default());
            assert_eq!(z1, z2, "case {i} not deterministic across scratch reuse");
            assert_eq!(decode_both(&z1), *raw, "case {i} round-trip failed");
        }
    }

    #[test]
    fn worst_overhead_bounds_noisy_plane_split_rows() {
        // 1,024-column Float32 row (4,096 bytes) splits into three stored blocks when noisy.
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut raw = Vec::with_capacity(4096 * 16);
        for _ in 0..4096 * 16 {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            raw.push((rng >> 56) as u8);
        }
        let layout = Layout { line: 4096, predictor: 3, sample_bytes: 4 };
        let z = compress_zlib(&raw, layout, &mut Scratch::default());
        let actual_overhead = (z.len() - raw.len()) as u64;
        let bound = worst_overhead(1, raw.len() as u64, 16, layout);
        assert!(actual_overhead <= bound, "actual overhead {actual_overhead} exceeded bound {bound}");
        assert!(bound > (raw.len() as u64) / 512, "plane-split overhead bound must exceed raw/512");
    }
}
