//! A raster layer's tone curve (#3148): points that map the drawn colours' input tones (0–255) to
//! output tones, joined by a monotone cubic, for the composite (every channel) and for red, green
//! and blue on their own. It acts on the layer's final colours, after the symbology and
//! brightness, contrast and gamma: each channel's own curve first, then the composite.
//!
//! The points are joined with Fritsch and Carlson's monotone piecewise cubic (F. N. Fritsch and
//! R. E. Carlson, *Monotone Piecewise Cubic Interpolation*, SIAM Journal on Numerical Analysis 17(2),
//! 1980): between two points the curve stays between their outputs, so it never overshoots or turns
//! a tone back. Before the first point and past the last the curve keeps their outputs.
//!
//! Curves are read from and written to Photoshop's curves files (`.acv`), as Adobe's *Photoshop File
//! Formats Specification* lays them out: a version, a count of curves, and for each a count of
//! points and the points, each an output then an input, as big-endian 16-bit numbers. An RGB file's
//! curves are the composite, red, green and blue.

use serde::{Deserialize, Serialize};

/// One point of a curve: `[input, output]`, both 0–255.
pub type Point = [u8; 2];

/// The channels a curve acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    /// The composite: every colour channel, after its own curve.
    All,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub const ALL: [Channel; 4] = [Channel::All, Channel::Red, Channel::Green, Channel::Blue];

    /// The name commands take.
    pub const fn code(self) -> &'static str {
        match self {
            Channel::All => "all",
            Channel::Red => "red",
            Channel::Green => "green",
            Channel::Blue => "blue",
        }
    }

    /// The channel a command names (any case), if it names one.
    pub fn from_code(s: &str) -> Option<Channel> {
        Channel::ALL.into_iter().find(|c| c.code().eq_ignore_ascii_case(s.trim()))
    }

    /// Its label in the interface.
    pub const fn label(self) -> &'static str {
        match self {
            Channel::All => "All",
            Channel::Red => "Red",
            Channel::Green => "Green",
            Channel::Blue => "Blue",
        }
    }
}

/// A layer's tone curves. A channel without points (or whose points leave every tone as it is) is
/// left as it is, and stored as none.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToneCurve {
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "points_read")]
    pub all: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "points_read")]
    pub red: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "points_read")]
    pub green: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty", deserialize_with = "points_read")]
    pub blue: Vec<Point>,
}

/// A curve's points as a project holds them, sorted by input; none when fewer than two (a curve
/// of one point changes nothing) or when they leave every tone as it is, which draws the same. A
/// curve of more than [`ToneCurve::MAX_POINTS`] points, or two with one input, is refused rather
/// than cut down: this version never saves one, and keeping part of it would lose points silently.
fn points_read<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Point>, D::Error> {
    let mut v: Vec<Point> = Vec::deserialize(d)?;
    if v.len() > ToneCurve::MAX_POINTS {
        return Err(serde::de::Error::custom(format!("a tone curve holds at most {} points", ToneCurve::MAX_POINTS)));
    }
    v.sort_by_key(|p| p[0]);
    if v.windows(2).any(|w| w.first().map(|p| p[0]) == w.get(1).map(|p| p[0])) {
        return Err(serde::de::Error::custom("a tone curve's points each need their own input"));
    }
    Ok(if v.len() < 2 || is_identity(&v) { Vec::new() } else { v })
}

/// Every tone from 0 to 255, unchanged.
const IDENTITY: [u8; 256] = {
    let mut lut = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        lut[i] = i as u8;
        i += 1;
    }
    lut
};

/// Whether `points` leave every tone as it is.
fn is_identity(points: &[Point]) -> bool {
    lut(points) == IDENTITY
}

/// A curve file that couldn't be read, or what reading one left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AcvRead {
    pub curve: ToneCurve,
    /// Curves past the composite, red, green and blue (a CMYK or Lab file's, or a fifth an RGB
    /// file keeps) that change tones, and so are lost.
    pub dropped: usize,
}

impl ToneCurve {
    /// Most points a curve holds: 19, the most a Photoshop curves file holds for a curve, so every
    /// curve made here can be saved as one without losing a point.
    pub const MAX_POINTS: usize = 19;

    /// Whether every channel is left as it is.
    pub fn is_identity(&self) -> bool {
        Channel::ALL.into_iter().all(|c| self.points(c).is_empty())
    }

    /// A channel's points, none when it is left as it is.
    pub fn points(&self, c: Channel) -> &[Point] {
        match c {
            Channel::All => &self.all,
            Channel::Red => &self.red,
            Channel::Green => &self.green,
            Channel::Blue => &self.blue,
        }
    }

    /// Sets a channel's points, already checked ([`checked_points`]); points that leave every tone
    /// as they are, or none, clear the channel's curve (a straight line).
    pub fn set(&mut self, c: Channel, points: Vec<Point>) {
        let points = if points.len() < 2 || is_identity(&points) { Vec::new() } else { points };
        match c {
            Channel::All => self.all = points,
            Channel::Red => self.red = points,
            Channel::Green => self.green = points,
            Channel::Blue => self.blue = points,
        }
    }

    /// The points a channel is drawn with: its own, or the straight line when it has none.
    pub fn shown(&self, c: Channel) -> Vec<Point> {
        let p = self.points(c);
        if p.len() < 2 { vec![[0, 0], [255, 255]] } else { p.to_vec() }
    }

    /// The table of each output channel (red, green, blue): its own curve, then the composite.
    pub fn luts(&self) -> [[u8; 256]; 3] {
        let all = lut(&self.all);
        [&self.red, &self.green, &self.blue].map(|own| {
            let own = lut(own);
            std::array::from_fn(|i| own.get(i).and_then(|&x| all.get(x as usize)).copied().unwrap_or(0))
        })
    }
}

/// Checks a curve's points as a command gives them: at least 2 and at most
/// [`ToneCurve::MAX_POINTS`], each a pair of whole or fractional numbers from 0 to 255 (rounded to
/// the nearest tone), no two with the same input. They come back sorted by input.
pub fn checked_points(raw: &[[f64; 2]]) -> Result<Vec<Point>, String> {
    if raw.len() < 2 || raw.len() > ToneCurve::MAX_POINTS {
        return Err(format!("a curve takes 2 to {} points, [input, output]; {} given", ToneCurve::MAX_POINTS, raw.len()));
    }
    let mut points = Vec::with_capacity(raw.len());
    for [x, y] in raw.iter().copied() {
        if !(0.0..=255.0).contains(&x) || !(0.0..=255.0).contains(&y) {
            return Err(format!("the point [{x}, {y}] is outside 0 to 255"));
        }
        points.push([x.round() as u8, y.round() as u8]);
    }
    points.sort_by_key(|p| p[0]);
    if let Some(w) = points.windows(2).find(|w| w.first().map(|p| p[0]) == w.get(1).map(|p| p[0])) {
        let x = w.first().map_or(0, |p| p[0]);
        return Err(format!("two points have the input {x}; each point needs its own input"));
    }
    Ok(points)
}

/// The output tone of each input tone 0–255 along `points` (sorted by input, inputs distinct),
/// joined by Fritsch and Carlson's monotone cubic. Fewer than two points leave every tone as it is.
pub fn lut(points: &[Point]) -> [u8; 256] {
    if points.len() < 2 {
        return IDENTITY;
    }
    let x: Vec<f64> = points.iter().map(|p| f64::from(p[0])).collect();
    let y: Vec<f64> = points.iter().map(|p| f64::from(p[1])).collect();
    let m = tangents(&x, &y);
    let (first, last) = (points.first().copied().unwrap_or([0, 0]), points.last().copied().unwrap_or([255, 255]));
    let mut out = [0u8; 256];
    let mut k = 0usize;
    for (i, o) in out.iter_mut().enumerate() {
        let t = i as f64;
        let v = if i as u8 <= first[0] {
            f64::from(first[1])
        } else if i as u8 >= last[0] {
            f64::from(last[1])
        } else {
            // The interval holding t: inputs only grow, so it only moves on.
            while x.get(k + 1).is_some_and(|&next| next < t) {
                k += 1;
            }
            hermite(&x, &y, &m, k, t)
        };
        *o = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

/// The tangent at each point (Fritsch and Carlson): the mean of the secants either side, zero at a
/// peak, a trough or a flat step, then scaled down on any interval where it would overshoot.
fn tangents(x: &[f64], y: &[f64]) -> Vec<f64> {
    let n = x.len();
    let secant = |k: usize| {
        let (x0, x1, y0, y1) = (x.get(k), x.get(k + 1), y.get(k), y.get(k + 1));
        match (x0, x1, y0, y1) {
            (Some(x0), Some(x1), Some(y0), Some(y1)) if x1 > x0 => (y1 - y0) / (x1 - x0),
            _ => 0.0,
        }
    };
    let d: Vec<f64> = (0..n.saturating_sub(1)).map(secant).collect();
    let mut m = vec![0.0; n];
    for (k, mk) in m.iter_mut().enumerate() {
        let before = k.checked_sub(1).and_then(|j| d.get(j)).copied();
        let after = d.get(k).copied();
        *mk = match (before, after) {
            (None, Some(a)) => a,
            (Some(b), None) => b,
            (Some(b), Some(a)) if b * a > 0.0 => (b + a) / 2.0,
            _ => 0.0,
        };
    }
    for (k, &dk) in d.iter().enumerate() {
        if dk == 0.0 {
            if let Some(v) = m.get_mut(k) {
                *v = 0.0;
            }
            if let Some(v) = m.get_mut(k + 1) {
                *v = 0.0;
            }
            continue;
        }
        let (a, b) = (m.get(k).copied().unwrap_or(0.0) / dk, m.get(k + 1).copied().unwrap_or(0.0) / dk);
        let s = a * a + b * b;
        if s > 9.0 {
            let tau = 3.0 / s.sqrt();
            if let Some(v) = m.get_mut(k) {
                *v = tau * a * dk;
            }
            if let Some(v) = m.get_mut(k + 1) {
                *v = tau * b * dk;
            }
        }
    }
    m
}

/// The cubic Hermite curve on interval `k` at `t`.
fn hermite(x: &[f64], y: &[f64], m: &[f64], k: usize, t: f64) -> f64 {
    let g = |v: &[f64], i: usize| v.get(i).copied().unwrap_or(0.0);
    let (x0, x1) = (g(x, k), g(x, k + 1));
    let h = x1 - x0;
    if h <= 0.0 {
        return g(y, k);
    }
    let s = (t - x0) / h;
    let (s2, s3) = (s * s, s * s * s);
    let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
    let h10 = s3 - 2.0 * s2 + s;
    let h01 = -2.0 * s3 + 3.0 * s2;
    let h11 = s3 - s2;
    h00 * g(y, k) + h10 * h * g(m, k) + h01 * g(y, k + 1) + h11 * h * g(m, k + 1)
}

/// Largest curves file read: a file of many curves of many points is still a few kilobytes.
pub const ACV_MAX_BYTES: u64 = 64 * 1024;

/// Most curves a file is read for: Photoshop's colour modes have at most 5 channels and a composite.
const ACV_MAX_CURVES: usize = 64;

/// Reads a Photoshop curves file (`.acv`): its first four curves as the composite, red, green and
/// blue (a version 1 file whose header is a bitmap of channels sends each curve to the channel its
/// bit names); the rest, when they change tones, are counted as dropped. A `Crv ` extension after
/// the curves sets each channel it names ([`with_extension`]). Other bytes after the curves refuse
/// the file.
pub fn read_acv(bytes: &[u8]) -> Result<AcvRead, String> {
    let not = || "not a Photoshop curves file (.acv)".to_string();
    let word = |at: usize| -> Result<u16, String> {
        let b = bytes.get(at..at + 2).ok_or_else(not)?;
        Ok(u16::from_be_bytes([b.first().copied().unwrap_or(0), b.get(1).copied().unwrap_or(0)]))
    };
    let version = word(0)?;
    if version != 1 && version != 4 {
        return Err(format!("{}: version {version}, where 1 or 4 is read", not()));
    }
    let second = word(2)?;
    // The word after the version is the count of curves. Version 1's has also been read as a bitmap
    // of the channels whose curves follow (composite first): a header that doesn't read as a count
    // is read so, the curves then going to the channels its bits name.
    let by_count = if second > 0 && usize::from(second) <= ACV_MAX_CURVES {
        curves_from(bytes, (0..usize::from(second)).collect()).and_then(|(mut read, end)| {
            // A `Crv ` extension after the curves names each curve's channel: where it holds
            // other curves for the composite, red, green or blue, it is the one read. Anything
            // else after the curves (stray bytes, an extension cut short) refuses the file.
            if end != bytes.len() {
                let Some(ext) = extension(bytes, end) else {
                    return Err(format!("{}: {} bytes after its curves aren't a curves extension", not(), bytes.len() - end));
                };
                with_extension(&mut read, ext);
            }
            Ok(read)
        })
    } else {
        Err(format!("{}: it says it holds {second} curves", not()))
    };
    match by_count {
        Err(e) if version == 1 && second != 0 => {
            // Only a bitmap reading that uses the whole file: a count read that failed on a bad
            // curve isn't re-read with its curves going to the wrong channels.
            let slots: Vec<usize> = (0..16).filter(|b| second & (1 << b) != 0).collect();
            match curves_from(bytes, slots) {
                // The whole file, or its curves then a whole, valid `Crv ` extension after them,
                // read as after curves listed in order.
                Ok((read, end)) if end == bytes.len() => Ok(read),
                Ok((mut read, end)) => match extension(bytes, end) {
                    Some(ext) => {
                        with_extension(&mut read, ext);
                        Ok(read)
                    }
                    None => Err(e),
                },
                Err(_) => Err(e),
            }
        }
        read => read,
    }
}

/// Reads a `Crv ` extension over the curves before it: each curve it names for the composite, red,
/// green or blue takes that channel, and a channel it doesn't name keeps the curve it had. A curve
/// the channel held that it replaces with another (a straight line too, which clears it) is counted
/// as dropped. Curves for a slot past blue that change tones are counted as dropped too: the larger
/// of its count and the curves' own, so a fifth curve the extension repeats isn't counted twice.
fn with_extension(read: &mut AcvRead, ext: Vec<(usize, Vec<Point>)>) {
    let (mut past_blue, mut replaced) = (0, 0);
    for (slot, points) in ext {
        match Channel::ALL.get(slot) {
            Some(&c) => {
                let before = read.curve.points(c).to_vec();
                read.curve.set(c, points);
                if !before.is_empty() && read.curve.points(c) != before.as_slice() {
                    replaced += 1;
                }
            }
            None if !is_identity(&points) => past_blue += 1,
            None => {}
        }
    }
    read.dropped = read.dropped.max(past_blue) + replaced;
}

/// A `Crv ` extension block at `at` running exactly to the end of `bytes`: the signature, a version
/// word (4), a count, then for each curve its channel index (0 the composite, then the channels) and
/// its points, as a curve is stored above. Each curve with its channel; none for anything else, so a
/// tail that only starts like one is not taken for it. (The layout is as Adobe's Photoshop file
/// format describes the extension; not checked here against the published page.)
fn extension(bytes: &[u8], at: usize) -> Option<Vec<(usize, Vec<Point>)>> {
    let rest = bytes.get(at..)?;
    if !rest.starts_with(b"Crv ") {
        return None;
    }
    let mut pos = at + 4;
    let mut word = || -> Option<u16> {
        let b = bytes.get(pos..pos + 2)?;
        pos += 2;
        Some(u16::from_be_bytes([b.first().copied()?, b.get(1).copied()?]))
    };
    if word()? != 4 {
        return None;
    }
    let count = usize::from(word()?);
    if count == 0 || count > ACV_MAX_CURVES {
        return None;
    }
    let mut curves = Vec::with_capacity(count);
    for _ in 0..count {
        let slot = usize::from(word()?);
        let n = usize::from(word()?);
        if !(2..=ToneCurve::MAX_POINTS).contains(&n) {
            return None;
        }
        let mut raw = Vec::with_capacity(n);
        for _ in 0..n {
            let (output, input) = (word()?, word()?);
            raw.push([f64::from(input), f64::from(output)]);
        }
        curves.push((slot, checked_points(&raw).ok()?));
    }
    (pos == bytes.len()).then_some(curves)
}

/// The curves of a curves file from its fifth byte, the `i`-th going to the channel of slot
/// `slots[i]` (composite, red, green, blue; a slot past them is counted as dropped when it changes
/// tones). Bytes after the curves are left to the caller, a `Crv ` extension ([`extension`]).
/// With the curves, where they end.
fn curves_from(bytes: &[u8], slots: Vec<usize>) -> Result<(AcvRead, usize), String> {
    let not = || "not a Photoshop curves file (.acv)".to_string();
    let mut at = 4usize;
    let mut word = || -> Result<u16, String> {
        let b = bytes.get(at..at + 2).ok_or_else(not)?;
        at += 2;
        Ok(u16::from_be_bytes([b.first().copied().unwrap_or(0), b.get(1).copied().unwrap_or(0)]))
    };
    let mut read = AcvRead::default();
    for (i, slot) in slots.into_iter().enumerate() {
        let n = usize::from(word()?);
        if !(2..=ToneCurve::MAX_POINTS).contains(&n) {
            return Err(format!("{}: curve {} has {n} points, where 2 to {} are read", not(), i + 1, ToneCurve::MAX_POINTS));
        }
        let mut raw = Vec::with_capacity(n);
        for _ in 0..n {
            let (output, input) = (word()?, word()?);
            raw.push([f64::from(input), f64::from(output)]);
        }
        let points = checked_points(&raw).map_err(|e| format!("{}: curve {}: {e}", not(), i + 1))?;
        match Channel::ALL.get(slot) {
            Some(&c) => read.curve.set(c, points),
            None if !is_identity(&points) => read.dropped += 1,
            None => {}
        }
    }
    Ok((read, at))
}

/// Writes a Photoshop curves file of the composite, red, green and blue; a channel left as it is is
/// the straight line. Version 4, whose second word is the count of curves however version 1's is
/// read (see [`read_acv`]); the per-channel block a version 4 file may add after them is left out.
pub fn write_acv(curve: &ToneCurve) -> Vec<u8> {
    let mut out = Vec::new();
    let mut word = |v: u16| out.extend_from_slice(&v.to_be_bytes());
    word(4);
    word(4);
    for c in Channel::ALL {
        let points = curve.shown(c);
        word(points.len() as u16);
        for [input, output] in points {
            word(u16::from(output));
            word(u16::from(input));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_points_are_a_straight_line_and_the_ends_are_kept_flat() {
        assert_eq!(lut(&[[0, 0], [255, 255]]), IDENTITY);
        let l = lut(&[[64, 32], [192, 224]]);
        assert_eq!(l[0], 32, "flat before the first point");
        assert_eq!(l[255], 224, "flat past the last");
        assert_eq!(l[128], 128);
        let inverted = lut(&[[0, 255], [255, 0]]);
        assert_eq!((inverted[0], inverted[255], inverted[100]), (255, 0, 155));
    }

    /// The curve passes through its points and never leaves the range of the two points either side
    /// of a tone, even between close points where a plain spline overshoots.
    #[test]
    fn the_curve_is_monotone_between_points() {
        let cases: [&[Point]; 4] = [
            &[[0, 30], [64, 70], [192, 200], [255, 255]],
            &[[0, 0], [100, 10], [110, 240], [255, 255]],
            &[[0, 0], [60, 200], [70, 200], [255, 40]],
            &[[10, 250], [20, 5], [30, 250], [240, 0]],
        ];
        for points in cases {
            let l = lut(points);
            for p in points {
                assert_eq!(l[p[0] as usize], p[1], "{points:?}: through {p:?}");
            }
            for w in points.windows(2) {
                let ([x0, y0], [x1, y1]) = (w[0], w[1]);
                let (lo, hi) = (y0.min(y1), y0.max(y1));
                let mut last = l[x0 as usize];
                for x in x0..=x1 {
                    let v = l[x as usize];
                    assert!((lo..=hi).contains(&v), "{points:?}: {x} → {v} outside {lo}–{hi}");
                    // Rising or falling with its two points, never turning back.
                    if y1 >= y0 {
                        assert!(v >= last, "{points:?} at {x}")
                    } else {
                        assert!(v <= last, "{points:?} at {x}")
                    }
                    last = v;
                }
            }
        }
    }

    #[test]
    fn points_are_checked_and_sorted() {
        assert_eq!(checked_points(&[[255.0, 250.0], [0.0, 10.4]]), Ok(vec![[0, 10], [255, 250]]));
        assert!(checked_points(&[[0.0, 0.0]]).is_err(), "one point");
        assert!(checked_points(&[[0.0, 0.0], [0.4, 9.0]]).unwrap_err().contains("input 0"), "the same input once rounded");
        assert!(checked_points(&[[0.0, 0.0], [256.0, 9.0]]).is_err());
        assert!(checked_points(&[[0.0, f64::NAN], [255.0, 9.0]]).is_err());
        assert!(checked_points(&vec![[0.0, 0.0]; 20]).is_err());
    }

    /// Each channel's own curve, then the composite.
    #[test]
    fn channels_then_composite() {
        let mut c = ToneCurve::default();
        assert!(c.is_identity());
        assert_eq!(c.luts(), [IDENTITY; 3]);
        c.set(Channel::Red, vec![[0, 0], [255, 128]]);
        c.set(Channel::All, vec![[0, 255], [255, 0]]);
        let [r, g, b] = c.luts();
        assert_eq!((r[255], g[255], b[0]), (127, 0, 255), "red halved, then all inverted");
        c.set(Channel::Red, vec![[0, 0], [255, 255]]);
        assert!(c.red.is_empty(), "a straight line is none");
    }

    #[test]
    fn acv_round_trips_and_reads_hostile_files_without_panicking() {
        let mut c = ToneCurve::default();
        c.set(Channel::All, vec![[0, 30], [64, 70], [192, 200], [255, 255]]);
        c.set(Channel::Blue, vec![[0, 10], [255, 240]]);
        let bytes = write_acv(&c);
        assert_eq!(&bytes[..4], &[0, 4, 0, 4]);
        let back = read_acv(&bytes).unwrap();
        assert_eq!((back.curve, back.dropped), (c.clone(), 0));
        // Version 1 whose count is good but whose fourth curve is bad: refused, not re-read as a
        // bitmap that would send the first curve to green and drop the rest unsaid.
        let mut bad = vec![0, 1, 0, 4];
        for _ in 0..3 {
            bad.extend_from_slice(&[0, 2, 0, 0, 0, 0, 0, 255, 0, 255]);
        }
        bad.extend_from_slice(&[0, 25]);
        bad.extend((0..25u16).flat_map(|i| [0, i as u8, 0, i as u8]));
        let e = read_acv(&bad).unwrap_err();
        assert!(e.contains("curve 4") && e.contains("25 points"), "{e}");
        // A fifth curve that changes tones is dropped and counted; one that doesn't isn't.
        let mut five = bytes.clone();
        five[3] = 5;
        five.extend_from_slice(&[0, 2, 0, 0, 0, 0, 0, 255, 0, 255]);
        assert_eq!(read_acv(&five).unwrap().dropped, 0);
        let mut changed = bytes;
        changed[3] = 5;
        changed.extend_from_slice(&[0, 2, 0, 9, 0, 0, 0, 255, 0, 255]);
        assert_eq!(read_acv(&changed).unwrap().dropped, 1);
        // A version 1 header read as a bitmap of channels: 0b1010 is red and blue.
        let mut bitmap = vec![0, 1, 0, 0b1010];
        bitmap.extend_from_slice(&[0, 2, 0, 20, 0, 0, 0, 255, 0, 255]);
        bitmap.extend_from_slice(&[0, 2, 0, 0, 0, 0, 0, 200, 0, 255]);
        let read = read_acv(&bitmap).unwrap();
        assert_eq!((read.curve.red.clone(), read.curve.blue.clone()), (vec![[0, 20], [255, 255]], vec![[0, 0], [255, 200]]));
        assert!(read.curve.all.is_empty() && read.curve.green.is_empty());
        // A whole `Crv ` extension after a version 1 bitmap file's curves is accepted; a tail that
        // only starts like one isn't (a count file short of its curves stays refused, not re-read
        // as a bitmap that sends its curve to green).
        let ext = |curves: &[(u16, &[[u16; 2]])]| {
            let mut e = b"Crv ".to_vec();
            e.extend_from_slice(&4u16.to_be_bytes());
            e.extend_from_slice(&(curves.len() as u16).to_be_bytes());
            for (slot, pts) in curves {
                e.extend_from_slice(&slot.to_be_bytes());
                e.extend_from_slice(&(pts.len() as u16).to_be_bytes());
                for [input, output] in pts.iter() {
                    e.extend_from_slice(&output.to_be_bytes());
                    e.extend_from_slice(&input.to_be_bytes());
                }
            }
            e
        };
        let mut extended = bitmap.clone();
        extended.extend(ext(&[(1, &[[0, 20], [255, 255]]), (3, &[[0, 0], [255, 200]])]));
        assert_eq!(read_acv(&extended).map(|r| r.curve), read_acv(&bitmap).map(|r| r.curve));
        // After a bitmap header's curves, an extension is read as after curves listed in order: a
        // red it names other points for is the one read (the red it replaces counted), blue is
        // kept, and a curve past blue that changes tones is counted.
        let mut other_red = bitmap.clone();
        other_red.extend(ext(&[(1, &[[0, 60], [255, 255]]), (5, &[[0, 9], [255, 255]])]));
        let read = read_acv(&other_red).unwrap();
        assert_eq!(
            (read.curve.red.clone(), read.curve.blue.clone(), read.dropped),
            (vec![[0, 60], [255, 255]], vec![[0, 0], [255, 200]], 2)
        );
        let mut short = vec![0, 1, 0, 4, 0, 2, 0, 0, 0, 0, 0, 255, 0, 255];
        short.extend_from_slice(b"Crv ");
        assert!(read_acv(&short).is_err(), "a tail that only starts like an extension");
        // A version 4 file whose extension names another curve for a channel: that one is read,
        // and a channel it doesn't name keeps the curve before it.
        let mut c4 = ToneCurve::default();
        c4.set(Channel::Red, vec![[0, 10], [255, 240]]);
        let mut v4 = write_acv(&c4);
        v4.extend(ext(&[(2, &[[0, 30], [255, 220]])]));
        let read4 = read_acv(&v4).unwrap();
        assert!(read4.curve.red == vec![[0, 10], [255, 240]] && read4.curve.green == vec![[0, 30], [255, 220]], "{:?}", read4.curve);
        // A channel both blocks name: the extension's curve is read, and the one it replaces is
        // counted, a straight line too (it clears the channel); the same curve again is no loss.
        for (named, read_back, dropped) in [
            (&[[0, 60], [255, 255]][..], vec![[0, 60], [255, 255]], 1),
            (&[[0, 0], [255, 255]][..], vec![], 1),
            (&[[0, 10], [255, 240]][..], vec![[0, 10], [255, 240]], 0),
        ] {
            let mut both = write_acv(&c4);
            both.extend(ext(&[(1, named)]));
            let read = read_acv(&both).unwrap();
            assert_eq!((read.curve.red.clone(), read.dropped), (read_back, dropped), "{named:?}");
        }
        // An extension naming only green over a composite curve keeps the composite.
        let mut composite = ToneCurve::default();
        composite.set(Channel::All, vec![[0, 40], [255, 255]]);
        let mut only_green = write_acv(&composite);
        only_green.extend(ext(&[(2, &[[0, 30], [255, 220]])]));
        let read = read_acv(&only_green).unwrap();
        assert_eq!((read.curve.all.clone(), read.curve.green.clone()), (vec![[0, 40], [255, 255]], vec![[0, 30], [255, 220]]));
        // An extension repeating the four curves with a fifth that changes tones, in a slot past
        // blue: the fifth is counted, though the four curves match.
        let mut matching = write_acv(&composite);
        matching.extend(ext(&[(0, &[[0, 40], [255, 255]]), (4, &[[0, 9], [255, 255]])]));
        let read = read_acv(&matching).unwrap();
        assert_eq!((read.curve.all.clone(), read.dropped), (vec![[0, 40], [255, 255]], 1));
        // On the count path too, bytes after the curves are a whole extension or the file is
        // refused: stray bytes, or an extension cut short.
        for tail in [&b"Crv "[..], &b"Crv \x00\x04"[..], &[0, 0, 0][..]] {
            let mut cut = write_acv(&c4);
            cut.extend_from_slice(tail);
            let e = read_acv(&cut).unwrap_err();
            assert!(e.contains("after its curves"), "{tail:?}: {e}");
        }
        // An extension that differs from the ordered block keeps the block's count of curves
        // with no channel: a fifth curve that changes tones is still said.
        let mut fifth = write_acv(&c4);
        fifth[3] = 5;
        fifth.extend_from_slice(&[0, 2, 0, 9, 0, 0, 0, 255, 0, 255]);
        assert_eq!(read_acv(&fifth).unwrap().dropped, 1);
        fifth.extend(ext(&[(2, &[[0, 30], [255, 220]])]));
        let read5 = read_acv(&fifth).unwrap();
        assert_eq!((read5.curve.green.clone(), read5.dropped), (vec![[0, 30], [255, 220]], 1));
        // One the extension repeats, with its slot past blue, is counted once.
        let mut repeated = write_acv(&c4);
        repeated[3] = 5;
        repeated.extend_from_slice(&[0, 2, 0, 9, 0, 0, 0, 255, 0, 255]);
        repeated.extend(ext(&[(2, &[[0, 30], [255, 220]]), (4, &[[0, 9], [255, 255]])]));
        assert_eq!(read_acv(&repeated).unwrap().dropped, 1);
        // A bitmap of slots 1 and 4: the second curve has no channel, so it is counted as dropped.
        let mut slot4 = vec![0, 1, 0, 0x12];
        slot4.extend_from_slice(&[0, 2, 0, 20, 0, 0, 0, 255, 0, 255]);
        slot4.extend_from_slice(&[0, 2, 0, 0, 0, 0, 0, 200, 0, 255]);
        let read = read_acv(&slot4).unwrap();
        assert_eq!((read.curve.red.clone(), read.dropped), (vec![[0, 20], [255, 255]], 1));
        for junk in
            [&b""[..], &[0, 1], &[0, 2, 0, 1], &[0, 1, 0, 1, 0, 2, 0, 0], &[0, 1, 0, 1, 0, 2, 1, 0, 0, 0, 0, 0, 0, 0], &[0, 1, 255, 255]]
        {
            assert!(read_acv(junk).is_err(), "{junk:?}");
        }
    }

    #[test]
    fn a_project_reads_a_curve_it_can_draw() {
        let c: ToneCurve =
            serde_json::from_str(r#"{"all": [[255, 200], [0, 10]], "red": [[0, 0], [255, 255]], "green": [[3, 4]]}"#).unwrap();
        assert_eq!(c.all, vec![[0, 10], [255, 200]], "sorted");
        // Points that can't all be kept are refused, not cut down.
        assert!(serde_json::from_str::<ToneCurve>(r#"{"all": [[0, 10], [0, 20], [255, 255]]}"#).is_err());
        let many: Vec<[u8; 2]> = (0..20u8).map(|i| [i * 7, i]).collect();
        assert!(serde_json::from_str::<ToneCurve>(&serde_json::json!({ "all": many }).to_string()).is_err());
        assert!(c.red.is_empty() && c.green.is_empty(), "a straight line or one point is none");
        assert_eq!(serde_json::to_string(&ToneCurve::default()).unwrap(), "{}");
    }
}
