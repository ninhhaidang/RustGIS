//! The line back from a moved label to its feature (#4825): it aims at the middle of the name and
//! ends [`LETTER_GAP`] from the letters as drawn, or goes to the nearest of them where that would
//! cross another label. Everything here is in screen points, y down.

use crate::{PlacedLabel, text};

/// The room between the line and the letters: half a millimetre, in points of 1/96 inch.
pub(crate) const LETTER_GAP: f32 = 0.5 / 25.4 * 96.0;

/// The radius of the dot where the line of a polygon's label starts (points).
pub const CALLOUT_DOT: f32 = 1.9;

/// The square a dot at a point takes, with `room` round it.
pub(crate) fn dot_box([x, y]: [f32; 2], room: f32) -> [f32; 4] {
    let r = CALLOUT_DOT + room;
    [x - r, y - r, x + r, y + r]
}

/// Where a line from a feature meets the bottom of a name's box, its underline: right over the
/// feature, or at the nearer end. None for a feature above the name, whose line would cross it:
/// told by the box its line sees ([`crate::name_edges`]) where it is drawn and where its room is
/// kept. (The steps of a repel go by one a little narrower: theirs is only where the line may go.)
pub(crate) fn meets_underline(b: &[f32; 4], [x, y]: [f32; 2]) -> Option<[f32; 2]> {
    (y > b[3] || x < b[0] || x > b[2]).then(|| [x.max(b[0]).min(b[2]), b[3]])
}

/// Boxes turned together about a point (radians, clockwise), from which they are offsets.
struct Turned {
    at: [f32; 2],
    angle: f32,
    boxes: Vec<[f32; 4]>,
}

impl Turned {
    /// A place as the boxes have it, turned back about their point.
    fn upright(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        let (s, c) = self.angle.sin_cos();
        let (dx, dy) = (x - self.at[0], y - self.at[1]);
        [dx * c + dy * s, dy * c - dx * s]
    }
}

/// A label's letters where they are drawn, for a line to end at.
pub(crate) struct Letters {
    middle: [f32; 2],
    parts: Vec<Turned>,
}

impl Letters {
    pub(crate) fn of(l: &PlacedLabel) -> Letters {
        let n = l.glyphs.len();
        let (Some(a), Some(b)) = (l.glyphs.get(n.saturating_sub(1) / 2), l.glyphs.get(n / 2)) else {
            let at = [l.center_x(), l.y];
            return Letters { middle: at, parts: vec![Turned { at, angle: l.angle.unwrap_or(0.0), boxes: text::letter_boxes(l) }] };
        };
        // Curved: each character turned in its place, the middle between the two middle ones.
        let base = PlacedLabel { text: String::new(), align: 0.0, angle: None, glyphs: Vec::new(), background: None, ..l.clone() };
        let parts = l.glyphs.iter().map(|g| {
            let one = PlacedLabel { text: g.text.clone(), ..base.clone() };
            Turned { at: [l.x + g.dx, l.y + g.dy], angle: g.angle, boxes: text::letter_boxes(&one) }
        });
        Letters { middle: [l.x + (a.dx + b.dx) / 2.0, l.y + (a.dy + b.dy) / 2.0], parts: parts.collect() }
    }

    /// The line from a label's feature to the underline of its name, and that underline: where the
    /// feature isn't above the name, the line passes none of its letters and is no longer than
    /// `most`, and both are known to be `clear` (told whether it starts at the feature). None too for
    /// a line its dot would hide.
    pub(crate) fn underlined(
        &self,
        l: &PlacedLabel,
        from: [f32; 2],
        most: Option<f32>,
        mut clear: impl FnMut(&[f32; 4], bool) -> bool,
    ) -> Option<[[f32; 4]; 2]> {
        let [left, right, down] = text::underline(l).filter(|_| l.collide.callout_underline)?;
        let (cx, y) = (l.center_x(), l.y + down);
        let under = [cx + left, y, cx + right, y];
        meets_underline(crate::name_edges(l).first()?, from)?;
        let to = meets_underline(&under, from)?;
        let line = [from[0], from[1], to[0], to[1]];
        let long = (line[2] - line[0]).hypot(line[3] - line[1]);
        let passes = |t: &Turned| {
            let by = |b: &[f32; 4]| crate::repel::grown(&crate::repel::moved(b, t.at), LETTER_GAP / 4.0);
            t.boxes.iter().any(|b| crate::repel::crosses(&line, &by(b)))
        };
        let drawn = long >= CALLOUT_DOT && most.is_none_or(|most| long <= most) && !self.parts.iter().any(passes);
        (drawn && clear(&line, true) && clear(&under, false)).then_some([line, under])
    }

    /// The nearest place on the letters' boxes to a point, and how far it is.
    fn nearest(&self, [x, y]: [f32; 2]) -> Option<(f32, [f32; 2])> {
        let turned = |t: &Turned| {
            let (s, c) = t.angle.sin_cos();
            let [u, v] = t.upright([x, y]);
            let near = t.boxes.iter().filter(|b| b[0] <= b[2] && b[1] <= b[3]).map(|b| (u.clamp(b[0], b[2]), v.clamp(b[1], b[3])));
            near.map(|(p, q)| ((p - u).hypot(q - v), [t.at[0] + p * c - q * s, t.at[1] + p * s + q * c])).min_by(|a, b| a.0.total_cmp(&b.0))
        };
        self.parts.iter().filter_map(turned).min_by(|a, b| a.0.total_cmp(&b.0)).filter(|n| n.0.is_finite())
    }

    /// Where the line from `from` towards the middle of the name ends: as soon as it is
    /// [`LETTER_GAP`] from a letter. It is found in at most 64 steps, which a line that passes
    /// along letters may spend (about one in 1,500 of those tried round names of 5 to 82 letters):
    /// it then ends where they got to, up to a point farther from the letters, never nearer.
    fn towards_middle(&self, from: [f32; 2]) -> [f32; 2] {
        let (dx, dy) = (self.middle[0] - from[0], self.middle[1] - from[1]);
        let len = dx.hypot(dy);
        let at = |t: f32| [from[0] + dx * t, from[1] + dy * t];
        // (Only the boxes the line comes that near to can end it.)
        let on_way = |t: &Turned| {
            let ([x0, y0], [x1, y1]) = (t.upright(from), t.upright(self.middle));
            let by = |b: &&[f32; 4]| crate::repel::crosses(&[x0, y0, x1, y1], &crate::repel::grown(b, LETTER_GAP + 0.1));
            Turned { boxes: t.boxes.iter().filter(by).copied().collect(), ..*t }
        };
        let way = Letters { middle: self.middle, parts: self.parts.iter().map(on_way).collect() };
        let mut gone = 0.0;
        // (No letter is nearer than the nearest, so each step may go as far.)
        for _ in 0..64 {
            let Some((off, _)) = way.nearest(at(gone / len)).filter(|_| gone < len) else {
                gone = len;
                break;
            };
            if off - LETTER_GAP < 0.02 {
                break;
            }
            gone += off - LETTER_GAP;
        }
        if len > 0.0 { at((gone / len).min(1.0)) } else { from }
    }

    /// The line from a label's feature to its letters, `placed` being the one it was placed with (to
    /// the nearest edge of its text's boxes): towards the middle of the name, else to the nearest
    /// letter, each where it is at most `most` long (if it has a limit) and known to be `clear`.
    /// Where neither is, `placed`, the one the label was accepted there with. None where the feature
    /// is as near the letters as a line ends: its dot would run into them.
    pub(crate) fn line(&self, placed: [f32; 4], most: Option<f32>, mut clear: impl FnMut(&[f32; 4]) -> bool) -> Option<[f32; 4]> {
        let from = [placed[0], placed[1]];
        let long = |l: &[f32; 4]| (l[2] - l[0]).hypot(l[3] - l[1]);
        let mut fits = |[x, y]: [f32; 2]| {
            let line = [from[0], from[1], x, y];
            (most.is_none_or(|most| long(&line) <= most) && clear(&line)).then_some(line)
        };
        let near = || {
            let (off, to) = self.nearest(from)?;
            let t = (off - LETTER_GAP).max(0.0) / off.max(f32::EPSILON);
            Some([from[0] + (to[0] - from[0]) * t, from[1] + (to[1] - from[1]) * t])
        };
        let line = fits(self.towards_middle(from)).or_else(|| near().and_then(&mut fits)).unwrap_or(placed);
        (long(&line) >= 0.5).then_some(line)
    }
}

/// The part of the line from `from` towards the middle of a box that is outside it.
pub(crate) fn to_box(b: &[f32; 4], from: [f32; 2]) -> [f32; 4] {
    let d = [(b[0] + b[2]) / 2.0 - from[0], (b[1] + b[3]) / 2.0 - from[1]];
    // Inside once within it along both axes.
    let enters = |k: usize| {
        let edge = from[k].clamp(b[k], b[k + 2]);
        if edge == from[k] { 0.0 } else { (edge - from[k]) / d[k] }
    };
    let t = enters(0).max(enters(1)).clamp(0.0, 1.0);
    [from[0], from[1], from[0] + d[0] * t, from[1] + d[1] * t]
}

/// A label's own polygon on the screen, near the view: its rings, the holes wound the other way,
/// each with the box round it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ground(Vec<([f32; 4], Vec<(f32, f32)>)>);

/// The box round a ring.
fn round(ring: &[(f32, f32)]) -> [f32; 4] {
    let none = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    ring.iter().fold(none, |b, &(x, y)| [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)])
}

impl Ground {
    /// Of a polygon's parts, each its outer ring and then its holes. Places nearer than a point to
    /// the one before are dropped. None for no ring with an inside.
    pub(crate) fn of(parts: impl Iterator<Item = Vec<Vec<(f64, f64)>>>) -> Option<Ground> {
        let mut out = Vec::new();
        for (i, ring) in parts.flat_map(|rings| rings.into_iter().enumerate()) {
            let mut kept: Vec<(f32, f32)> = Vec::new();
            for (x, y) in ring.into_iter().map(|(x, y)| (x as f32, y as f32)) {
                if kept.last().is_none_or(|l| (l.0 - x).hypot(l.1 - y) >= 1.0) {
                    kept.push((x, y));
                }
            }
            if kept.len() < 3 {
                continue;
            }
            let area = area_in(&kept, &[-1e6, -1e6, 1e6, 1e6]);
            if (area > 0.0) == (i > 0) {
                kept.reverse();
            }
            out.push((round(&kept), kept));
        }
        (!out.is_empty()).then_some(Ground(out))
    }

    /// Moved into another view by `at`. None where `at` doesn't reach all of it (a place behind the
    /// camera): what is left would be another shape.
    pub(crate) fn turned(&self, at: impl Fn(f32, f32) -> Option<(f32, f32)>) -> Option<Ground> {
        let ring = |ring: &[(f32, f32)]| ring.iter().map(|&(x, y)| at(x, y)).collect::<Option<Vec<_>>>();
        self.0.iter().map(|(_, r)| ring(r).map(|r| (round(&r), r))).collect::<Option<_>>().map(Ground)
    }

    pub(crate) fn bytes(&self) -> usize {
        self.0.iter().map(|(b, r)| size_of_val(b) + size_of_val(r) + r.len() * size_of::<(f32, f32)>()).sum()
    }

    /// How many places [`holds_half`](Self::holds_half) goes through for one box.
    pub(crate) fn looks(&self, b: &[f32; 4]) -> u64 {
        self.0.iter().filter(|(round, _)| crate::repel::overlaps(round, b)).map(|(_, r)| r.len() as u64).sum()
    }

    /// Whether at least half of a name is over the polygon: of its boxes as its line sees them
    /// ([`crate::text_edges`], a halo's or a background's room with them), short of their clearance.
    pub(crate) fn holds_half(&self, edges: &[[f32; 4]]) -> bool {
        let pad = -rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE;
        let (mut all, mut over) = (0.0, 0.0);
        for b in edges.iter().map(|b| crate::repel::grown(b, pad)).filter(|b| b[0] < b[2] && b[1] < b[3]) {
            all += f64::from(b[2] - b[0]) * f64::from(b[3] - b[1]);
            let near = self.0.iter().filter(|(round, _)| crate::repel::overlaps(round, &b));
            over += near.map(|(_, ring)| area_in(ring, &b)).sum::<f64>().abs();
        }
        all > 0.0 && over >= all / 2.0
    }
}

/// The area of a ring inside a box, below 0 for a ring wound the other way: summed edge by edge, as
/// how far each is from the box's left side, held to the box, over the height it spans in it.
fn area_in(ring: &[(f32, f32)], b: &[f32; 4]) -> f64 {
    let [x0, y0, x1, y1] = b.map(f64::from);
    // How far `x` held to the box is from its left side, summed from there to `x`.
    let sum = |x: f64| {
        let within = x.clamp(x0, x1) - x0;
        within * within / 2.0 + (x - x1).max(0.0) * (x1 - x0)
    };
    let edge = |p: (f32, f32), q: (f32, f32)| {
        let [px, py, qx, qy] = [p.0, p.1, q.0, q.1].map(f64::from);
        let (from, to) = (py.clamp(y0, y1), qy.clamp(y0, y1));
        if from == to || !(px.is_finite() && qx.is_finite()) {
            return 0.0;
        }
        let at = |y: f64| px + (qx - px) * (y - py) / (qy - py);
        let (a, z) = (at(from), at(to));
        let mean = if (z - a).abs() < 1e-6 { a.clamp(x0, x1) - x0 } else { (sum(z) - sum(a)) / (z - a) };
        mean * (to - from)
    };
    let next = ring.iter().skip(1).chain(ring.first());
    ring.iter().zip(next).map(|(&p, &q)| edge(p, q)).sum()
}
