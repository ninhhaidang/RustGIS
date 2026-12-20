//! GRIB2's CCSDS packing (data representation template 5.42, data template 7.42): the adaptive
//! entropy coding of CCSDS 121.0-B-3 (Lossless Data Compression), as libaec writes it (ECMWF's
//! open data packs every field so). Written from the standard and from the behaviour of libaec's
//! decoder (BSD-2-Clause, Mathis Rosenhauer et al.), not copied from it.
//!
//! The values are cut into blocks of `block` samples, `rsi` blocks to a reference sample interval.
//! Each block starts with an identifier of 3, 4 or 5 bits (by the bits a value has) naming its
//! code option: low entropy (0: zero blocks, or second extension), split with `k = id - 1` bits
//! (a fundamental sequence of the high part, then `k` plain bits), or the all-ones identifier,
//! uncompressed. With preprocessing (flag 8), the first block of an interval holds a reference
//! sample, as it is, and every other value is the mapped difference from the one before it.
//! Flags 2 and 4 only say how libaec lays its output out in bytes (the values are the same here),
//! flag 32 pads each interval to a whole octet of zero bits (between intervals: the skipped bits are
//! checked to be zero where the next interval's first block starts, never after the last one), flag 1
//! (signed values) and flag 16 (restricted code options) are not read.
//!
//! Bounds: exactly the `count` values the grid says are made, whatever the stream says; a stream
//! too short for them is refused before anything is decoded or allocated for them
//! ([`Ccsds::values`]), a stream that ends or is damaged is an error, never zero-filled, and Cancel
//! is looked at every 4,096 blocks and every 16 KiB of a long fundamental sequence (when the caller
//! installs a probe, [`crate::progress`]). libaec itself returns without an error when its input ends early
//! and leaves the rest of its output as it was; here a stream that ends before its values is damage.

use super::{MAX_BITS, Packing, Skip, be, bits};

/// The largest second-extension codeword (libaec's table: 13 rows, 91 entries).
const SE_MAX: u64 = 90;

/// A section 7 that ends before its values, or a stream that runs out.
const SHORT: &str = "a CCSDS data section shorter than its values";

/// Damage inside the stream: a codeword with no meaning, zero blocks past their interval, a
/// value past its bits.
const BROKEN: &str = "a damaged CCSDS data section";

/// A CCSDS packing, as the data representation section says it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ccsds {
    bits: u32,
    preprocess: bool,
    pad: bool,
    block: usize,
    rsi: usize,
}

impl Ccsds {
    /// The packing a data representation section of template 5.42 says (octet 20: bits a value;
    /// 22: libaec's flags; 23: the block size; 24 and 25: the reference sample interval). A field of
    /// no bits is a constant field (as ecCodes writes one), as simple packing in no bits.
    pub(super) fn of(s: &[u8]) -> Result<Packing, Skip> {
        if s.len() < 25 {
            return Err(Skip::Damaged("a damaged data representation section".to_string()));
        }
        let bits = be(s, 19, 1);
        if bits == 0 {
            return Ok(Packing::Simple(0));
        }
        let flags = be(s, 21, 1);
        let with = |what: &str| Skip::Other(format!("GRIB2 CCSDS packing with {what} (template 5.42)"));
        if flags & 1 != 0 {
            return Err(with("signed values"));
        }
        if flags & 16 != 0 {
            return Err(with("restricted code options"));
        }
        if bits > MAX_BITS {
            return Err(Skip::Other(format!("values of {bits} bits")));
        }
        let (block, rsi) = (be(s, 22, 1) as usize, be(s, 23, 2) as usize);
        // The block sizes libaec (and CCSDS 121.0) has: 8, 16, 32 or 64; an interval of 1 to 4,096 blocks.
        if !matches!(block, 8 | 16 | 32 | 64) {
            return Err(Skip::Damaged(format!("a CCSDS block size of {block}")));
        }
        if rsi == 0 || rsi > 4096 {
            return Err(Skip::Damaged(format!("a CCSDS reference sample interval of {rsi}")));
        }
        Ok(Packing::Ccsds(Ccsds { bits, preprocess: flags & 8 != 0, pad: flags & 32 != 0, block, rsi }))
    }

    /// The bits of a block's identifier.
    fn id_len(&self) -> u32 {
        match self.bits {
            17.. => 5,
            9.. => 4,
            _ => 3,
        }
    }

    /// The fewest bits an interval of `rsi` blocks takes, whatever its values: a reference sample
    /// (with preprocessing) and the cheapest way to code its blocks, which is as zero blocks (any
    /// other option takes more bits for the same blocks). A run of 1 to 4 blocks takes an
    /// identifier, a bit and a fundamental sequence of as many bits; the rest of a segment (of up to 64
    /// blocks) the sequence 00001; a longer run, one bit more than its blocks. So a long interval
    /// takes at least `id_len + 6` bits for each 64 of its blocks, and never fewer than two codes.
    fn interval_bits(&self) -> u64 {
        let (id, rsi) = (u64::from(self.id_len()), self.rsi as u64);
        let reference = if self.preprocess { u64::from(self.bits) } else { 0 };
        reference
            + match rsi {
                1..=4 => id + 1 + rsi,
                5..=64 => id + 6,
                _ => ((id + 6) * rsi).div_ceil(64).max(2 * (id + 2)),
            }
    }

    /// The `count` packed values of `data` (the data section's octets after its header), once
    /// `data` is found able to hold them.
    pub(super) fn values<'a>(&self, data: &'a [u8], count: usize) -> Result<Samples<'a>, Skip> {
        // The most values `data` can hold: every interval holds `rsi * block` of them and takes at
        // least [`Ccsds::interval_bits`], and the last may be cut short, so one more counts. A count
        // past it is refused, not allocated for or decoded.
        let total = data.len() as u64 * 8;
        let most = (total / self.interval_bits() + 1).saturating_mul(self.rsi as u64 * self.block as u64);
        if count as u64 > most {
            return Err(Skip::Damaged(SHORT.to_string()));
        }
        Ok(Samples {
            data,
            total,
            packing: *self,
            id_len: self.id_len(),
            pos: 0,
            count,
            given: 0,
            out: Vec::with_capacity(self.block),
            at: 0,
            repeat: 0,
            repeat_value: 0,
            tmp: Vec::with_capacity(self.block),
            block_in_rsi: 0,
            blocks: 0,
            last: 0,
            error: None,
        })
    }
}

/// A field's packed values, one at a time, a block at a time, so they are never held apart from
/// the field.
pub(super) struct Samples<'a> {
    data: &'a [u8],
    total: u64,
    packing: Ccsds,
    id_len: u32,
    /// The next bit.
    pos: u64,
    count: usize,
    given: usize,
    /// The values of the code being read, and which is next.
    out: Vec<u32>,
    at: usize,
    /// How many more of `repeat_value` (zero blocks) follow them.
    repeat: u64,
    repeat_value: u32,
    /// A block's fundamental sequences, kept until its plain bits are read.
    tmp: Vec<u64>,
    /// The blocks of the interval read so far, and of the field.
    block_in_rsi: usize,
    blocks: u64,
    /// The value made last, which the next is mapped from.
    last: u64,
    error: Option<Skip>,
}

impl Samples<'_> {
    /// The next value; `None` after the `count`th, or once the stream is found damaged (the error
    /// is [`Samples::check`]'s).
    pub(super) fn next(&mut self) -> Option<f64> {
        if self.given >= self.count || self.error.is_some() {
            return None;
        }
        loop {
            if let Some(v) = self.out.get(self.at) {
                self.at += 1;
                self.given += 1;
                return Some(f64::from(*v));
            }
            if self.repeat > 0 {
                self.repeat -= 1;
                self.given += 1;
                return Some(f64::from(self.repeat_value));
            }
            if let Err(e) = self.block() {
                self.error = Some(e);
                return None;
            }
        }
    }

    /// Whether the stream was read whole without damage.
    pub(super) fn check(&mut self) -> Result<(), Skip> {
        self.error.take().map_or(Ok(()), Err)
    }

    fn short() -> Skip {
        Skip::Damaged(SHORT.to_string())
    }

    fn broken() -> Skip {
        Skip::Damaged(BROKEN.to_string())
    }

    /// The next `n` (at most 32) bits.
    fn read(&mut self, n: u32) -> Result<u64, Skip> {
        let end = self.pos.saturating_add(u64::from(n));
        if end > self.total {
            return Err(Self::short());
        }
        let v = bits(self.data, self.pos, n);
        self.pos = end;
        Ok(v)
    }

    /// A fundamental sequence: the zeros before the next one bit.
    fn fs(&mut self) -> Result<u64, Skip> {
        let mut zeros = 0u64;
        let mut words = 0u32;
        loop {
            let word = bits(self.data, self.pos, 32) as u32;
            if word == 0 {
                // A run of zeros as long as the section looks at Cancel as it goes.
                words += 1;
                if words & 0xfff == 0 && crate::progress::check().is_err() {
                    return Err(Skip::Cancelled);
                }
                zeros += 32;
                self.pos += 32;
                if self.pos > self.total {
                    return Err(Self::short());
                }
            } else {
                let z = u64::from(word.leading_zeros());
                self.pos += z + 1;
                if self.pos > self.total {
                    return Err(Self::short());
                }
                zeros += z;
                break;
            }
        }
        if zeros > u64::from(u32::MAX) { Err(Self::broken()) } else { Ok(zeros) }
    }

    /// Puts the value made from the mapped difference `d` to the one before it, or, without
    /// preprocessing, the value `d` itself.
    fn residual(&mut self, d: u64) -> Result<(), Skip> {
        let xmax = (1u64 << self.packing.bits) - 1;
        if d > xmax {
            return Err(Self::broken());
        }
        let v = if self.packing.preprocess {
            let p = self.last;
            let med = 1u64 << (self.packing.bits - 1);
            let half = (d >> 1) + (d & 1);
            let mask = if p & med != 0 { xmax } else { 0 };
            if half <= mask ^ p { if d & 1 == 0 { p + (d >> 1) } else { p.saturating_sub(half) } } else { mask ^ d }
        } else {
            d
        };
        let v = v & xmax;
        self.last = v;
        self.out.push(u32::try_from(v).map_err(|_| Self::broken())?);
        Ok(())
    }

    /// Puts a reference sample.
    fn reference(&mut self, v: u64) -> Result<(), Skip> {
        self.last = v;
        self.out.push(u32::try_from(v).map_err(|_| Self::broken())?);
        Ok(())
    }

    /// Reads the next block, or run of zero blocks, into `out` (or `repeat`).
    fn block(&mut self) -> Result<(), Skip> {
        if self.blocks & 0xfff == 0 && crate::progress::check().is_err() {
            return Err(Skip::Cancelled);
        }
        let p = self.packing;
        if self.block_in_rsi >= p.rsi {
            self.block_in_rsi = 0;
            if p.pad {
                let skip = ((8 - (self.pos % 8)) % 8) as u32;
                if skip != 0 && self.read(skip)? != 0 {
                    return Err(Self::broken());
                }
            }
        }
        self.blocks += 1;
        self.out.clear();
        self.at = 0;
        let first = p.preprocess && self.block_in_rsi == 0;
        let body = p.block - usize::from(first);
        let id = self.read(self.id_len)?;
        let ones = (1u64 << self.id_len) - 1;
        if id == 0 {
            // Low entropy: second extension (1) or zero blocks (0).
            let extension = self.read(1)? == 1;
            if first {
                let r = self.read(p.bits)?;
                self.reference(r)?;
            }
            if extension {
                self.extension(first)?;
            } else {
                self.zero_blocks(first)?;
                return Ok(());
            }
        } else if id == ones {
            // Uncompressed: the block's values as they are (the first is the reference sample).
            for i in 0..p.block {
                let v = self.read(p.bits)?;
                if first && i == 0 {
                    self.reference(v)?;
                } else {
                    self.residual(v)?;
                }
            }
        } else {
            let k = (id - 1) as u32;
            if first {
                let r = self.read(p.bits)?;
                self.reference(r)?;
            }
            self.tmp.clear();
            for _ in 0..body {
                let f = self.fs()?;
                self.tmp.push(f);
            }
            for i in 0..self.tmp.len() {
                let low = self.read(k)?;
                let high = self.tmp.get(i).copied().unwrap_or(0) << k;
                self.residual(high + low)?;
            }
        }
        self.block_in_rsi += 1;
        Ok(())
    }

    /// The second extension option: a fundamental sequence for each pair of the block's values.
    fn extension(&mut self, first: bool) -> Result<(), Skip> {
        // A block's first pair is the values 0 and 1; with a reference sample in the place of
        // value 0 only the second of the pair is a value.
        let mut i = usize::from(first);
        while i < self.packing.block {
            let m = self.fs()?;
            if m > SE_MAX {
                return Err(Self::broken());
            }
            // The row of the triangle `m` is in, and where the row starts: the pair's sum and the
            // first of it.
            let (mut row, mut start) = (0u64, 0u64);
            while start + row < m {
                start += row + 1;
                row += 1;
            }
            let second = m - start;
            if i % 2 == 0 {
                self.residual(row - second)?;
                i += 1;
            } else if row != second {
                // The reference sample's place has no value, so its half of the pair is zero (as
                // the standard has it and every libaec stream does): else the stream is damaged.
                return Err(Self::broken());
            }
            self.residual(second)?;
            i += 1;
        }
        Ok(())
    }

    /// The zero blocks option: a fundamental sequence gives how many blocks of mapped zeros, the
    /// rest of the 64-block segment (or of the interval) for 4.
    fn zero_blocks(&mut self, first: bool) -> Result<(), Skip> {
        // Code 4 (`fs() + 1` is 5): the rest of the 64-block segment, or of the interval.
        const REST: u64 = 5;
        let p = self.packing;
        let left = (p.rsi - self.block_in_rsi) as u64;
        let mut blocks = self.fs()? + 1;
        if blocks == REST {
            blocks = left.min(64 - (self.block_in_rsi % 64) as u64);
        } else if blocks > REST {
            blocks -= 1;
        }
        if blocks > left {
            return Err(Self::broken());
        }
        self.repeat = blocks * p.block as u64 - u64::from(first);
        // A mapped zero is the value before it; without preprocessing it is a zero.
        self.repeat_value = if p.preprocess { u32::try_from(self.last).map_err(|_| Self::broken())? } else { 0 };
        self.block_in_rsi += blocks as usize;
        Ok(())
    }
}
