//! A line's label (Curved or Parallel) moved along it by hand (the Move Label tool): beside the line at the place
//! chosen, on the side chosen, drawn whatever the line does there.
use crate::{LabelGlyph, PlacedLabel, line_labels, text};
use rustgis_geom::{Coord, lonlat_to_merc_unclamped, merc_to_lonlat};
use rustgis_map::line_place::{LinePlace, LineSide, OnLine, apart, leg_there, nearest_on_line, share_on_line};
use rustgis_map::symbology::MovedLabel;
use unicode_segmentation::UnicodeSegmentation;

/// How far past the line (points) the pointer goes before the name changes sides.
const DEAD_ZONE: f64 = 6.0;
/// Where the line bends too much for its label's usual course, it is smoothed over this many times
/// the text's size instead; past the last, the name is straight.
const SMOOTHER: [f32; 4] = [1.0, 1.5, 2.0, 3.0];
/// The most an end's distance from the line may differ from the label's own (ems) to sit well.
const EVEN_END: f64 = 0.15;

/// A name slid along its line.
#[derive(Clone, Debug)]
pub struct SlidLabel {
    /// As the map draws it there.
    pub label: PlacedLabel,
    pub line: LinePlace,
    /// The place on the line it is beside, in the units its line was given in, and the way it runs there.
    pub point: (f64, f64),
    pub way: (f64, f64),
    /// Beside its first and its last letter: the place on the line, and whether that end is about
    /// as far from the line as it should be.
    pub ends: Vec<((f64, f64), bool)>,
}

/// A name beside its line: its centre, its angle when straight, and its characters when curved.
pub(crate) type Beside = ((f32, f32), Option<f32>, Vec<LabelGlyph>);

/// The stretch of a line within `reach` of the place `at` along it, and a vertex or two more at each end, so that
/// it ends there only where the line does; and how far along that stretch the place is.
fn stretch<'a>(line: impl Iterator<Item = &'a (f64, f64)>, at: f64, reach: f64) -> (Vec<(f32, f32)>, f32) {
    let (mut pts, mut starts, mut far) = (Vec::new(), (0.0, 0.0), 0.0);
    let (mut last, mut past): (Option<(f64, f64)>, bool) = (None, false);
    for p in line {
        if let Some(q) = last {
            far += apart(q, *p);
        }
        last = Some(*p);
        // Short of it, only the last two are kept.
        if far < at - reach && pts.len() == 2 {
            pts.remove(0);
            starts.0 = starts.1;
        }
        if pts.len() == 1 {
            starts.1 = far;
        }
        pts.push((p.0 as f32, p.1 as f32));
        if past {
            break;
        }
        past = far > at + reach;
    }
    (pts, (at - starts.0) as f32)
}

/// `name` beside its line at the place `on` it, `offset` points from it. `curved`, as unmoved labels
/// curve ([`line_labels::Line::curved`]) where they can, else on a smoother course, else straight,
/// as Parallel labels are; a name longer than its line at the line's middle. `size` and `spacing`
/// (letter spacing) are a [`PlacedLabel`]'s.
pub(crate) fn beside(
    parts: &[Vec<(f64, f64)>],
    on: &OnLine,
    side: LineSide,
    name: &str,
    (size, spacing, face): (f32, f32, text::Face),
    (offset, curved): (f32, bool),
) -> Option<Beside> {
    // (One too long to curve goes straight, as unmoved.)
    let chars: Vec<&str> = name.graphemes(true).take(line_labels::MAX_CURVED_CHARS + 1).collect();
    let curved = curved && chars.len() <= line_labels::MAX_CURVED_CHARS;
    let advances: Vec<f32> = chars.iter().map(|c| text::measure_in(c, size, face)).collect();
    let gap = spacing * 1.33;
    let len = if curved { line_labels::curved_len(&advances, gap) } else { text::spaced_block_width(name, size, face, spacing) };
    let part = parts.get(on.part)?;
    // Only as far along the line as the name, smoothed or moved to clear the line's end, is laid out by.
    let smoothest = SMOOTHER.iter().fold(0.0, |a: f32, b| a.max(*b)) * size;
    let reach = f64::from(len + 2.0 * smoothest.max(len + gap.abs()) + size);
    let (mut again, mut place) = (&[][..], on.at);
    let drawn = |p: Option<&(f64, f64)>| p.map(|p| (p.0 as f32, p.1 as f32));
    if drawn(part.first()) == drawn(part.last()) {
        let once: f64 = part.iter().zip(part.iter().skip(1)).map(|(a, b)| apart(*a, *b)).sum();
        if f64::from(len) < once {
            // A loop has no ends: twice round, a name can cross the place it is drawn from.
            again = part.get(1..)?;
            place += if place < once / 2.0 { once } else { 0.0 };
        }
    }
    let (pts, at) = stretch(part.iter().chain(again), place, reach);
    let line = line_labels::Line::new(&pts)?;
    let total = line.length();
    let at = if len < total { at.clamp(len / 2.0, total - len / 2.0) } else { total / 2.0 };
    let off = line_labels::off_line(offset.abs(), text::block_height(name, size));
    // Read back along the line, its left is below the text.
    let off = if (side == LineSide::Left) == line.flipped(len, len, Some(at))? { -off } else { off };
    let curve = |k: &f32| line_labels::curved_off(line.curved(&advances, gap, size * k, len, Some(at))?, off);
    if let Some((centre, turns)) = SMOOTHER.iter().filter(|_| curved).find_map(curve) {
        let glyph = |(c, (dx, dy, angle)): (&str, _)| LabelGlyph { text: c.into(), dx, dy, angle };
        return Some((centre, None, chars.into_iter().zip(turns).map(glyph).collect()));
    }
    let (x, y, angle) = line.beside(len, at, off)?;
    Some(((x, y), Some(angle), Vec::new()))
}

/// A line's parts in longitude and latitude, on the web map's plane, where a label's place is kept.
fn on_ground(parts: &[Vec<Coord>]) -> Vec<Vec<(f64, f64)>> {
    parts.iter().map(|part| part.iter().map(|c| lonlat_to_merc_unclamped(*c)).map(|m| (m.x, m.y)).collect()).collect()
}

/// The way its line (`parts`, in longitude and latitude) runs on the screen where label `m` was kept
/// on it: which leg it is on, where another passes ([`leg_there`]).
pub fn way_on_screen(parts: &[Vec<Coord>], m: &MovedLabel, screen: impl Fn(Coord) -> Option<(f64, f64)>) -> Option<(f64, f64)> {
    let at = lonlat_to_merc_unclamped(Coord::new(m.at[0], m.at[1]));
    let on = nearest_on_line(&on_ground(parts), (at.x, at.y), Some(m.line?.along), 1.0)?;
    let step = |d: f64| screen(merc_to_lonlat(Coord::new(on.point.0 + d * on.way.0, on.point.1 + d * on.way.1)));
    let (a, b) = (step(-1.0)?, step(1.0)?);
    let l = (b.0 - a.0).hypot(b.1 - a.1);
    (l.is_finite() && l > 0.0).then_some(((b.0 - a.0) / l, (b.1 - a.1) / l))
}

/// The runs a view shows of a part of a line in longitude and latitude, for one that hides part of a line or
/// shows some of it longer than the rest: the globe, a tilted view.
pub type Seen<'a> = &'a dyn Fn(&[Coord]) -> Vec<Vec<(f64, f64)>>;

/// The length of a line's runs.
fn long(runs: &[Vec<(f64, f64)>]) -> f64 {
    runs.iter().flat_map(|run| run.iter().zip(run.iter().skip(1))).map(|(a, b)| apart(*a, *b)).sum()
}

/// Whether more than one leg of the line passes `to`, by the places on it no more than `same` further off than
/// the nearest.
fn legs_meet(parts: &[Vec<(f64, f64)>], to: (f64, f64), same: f64) -> bool {
    let [first, last] = [0.0, 1.0].map(|k| nearest_on_line(parts, to, Some(k), same));
    first.zip(last).is_some_and(|(a, b)| a.part != b.part || b.at - a.at > 4.0 * same)
}

/// Where a label kept a share `along` its line (`parts`, in longitude and latitude) is on the `runs` of it a view
/// shows, its place drawn at `at`. Of legs that pass there, on the one that runs the `way` its own does, and of
/// those on its own by that share: with `seen`, read as a share of what is in sight, not of the ground.
pub fn leg_in_sight(
    parts: &[Vec<Coord>],
    runs: &[Vec<(f64, f64)>],
    at: (f64, f64),
    along: f64,
    seen: Option<Seen<'_>>,
    way: impl FnOnce() -> Option<(f64, f64)>,
) -> Option<OnLine> {
    let read = seen.filter(|_| legs_meet(runs, at, 0.5)).and_then(|seen| share_in_sight(seen, parts, along));
    leg_there(runs, at, read.unwrap_or(along), 0.5, way)
}

/// The share of what a view shows of a line (`parts`, in longitude and latitude) that is before the place a
/// share `along` the whole of it on the ground.
fn share_in_sight(seen: Seen<'_>, parts: &[Vec<Coord>], along: f64) -> Option<f64> {
    let ground = on_ground(parts);
    let on = share_on_line(&ground, along)?;
    let mut far = 0.0;
    let whole = ground.get(on.part)?.windows(2).take_while(|w| {
        // (One to a pole has no length on the ground's plane, and isn't counted there.)
        let l = w.first().zip(w.get(1)).map_or(0.0, |(a, b)| apart(*a, *b));
        far += if l.is_finite() { l } else { 0.0 };
        far < on.at
    });
    let mut to_there = parts.get(on.part)?.get(..=whole.count())?.to_vec();
    to_there.push(merc_to_lonlat(Coord::new(on.point.0, on.point.1)));
    let all: Vec<f64> = parts.iter().map(|part| long(&seen(part))).collect();
    let (before, total) = (all.iter().take(on.part).sum::<f64>() + long(&seen(&to_there)), all.iter().sum::<f64>());
    (total > 0.0).then_some(before / total)
}

/// The share of the whole line on the ground at `at`, a place found on it as a view draws it: on the leg
/// that runs on towards `ahead`. `along` is the share of the line in that view, which shows the line as `seen`
/// does ([`leg_in_sight`]).
pub fn share_on_ground(parts: &[Vec<Coord>], at: Coord, ahead: Coord, along: f64, seen: Option<Seen<'_>>) -> Option<f64> {
    let (a, b) = (lonlat_to_merc_unclamped(at), lonlat_to_merc_unclamped(ahead));
    let l = (b.x - a.x).hypot(b.y - a.y);
    let way = (l.is_finite() && l > 0.0).then_some(((b.x - a.x) / l, (b.y - a.y) / l));
    let (ground, at) = (on_ground(parts), (a.x, a.y));
    let read = seen.filter(|_| legs_meet(&ground, at, 1.0)).and_then(|seen| share_from_sight(seen, parts, &ground, at, along));
    leg_there(&ground, at, read.unwrap_or(along), 1.0, || way).map(|on| on.share)
}

/// How far (in degrees, whole turns) a line (`parts`, in longitude and latitude) that reaches 180 or -180 has
/// `at`, a place found on it as a view draws it, from where the globe gives it, within ±180. None for any other
/// line. (No further than a label can be moved to, [`rustgis_map::symbology::is_label_place`].)
pub fn turn_to_line(parts: &[Vec<Coord>], at: Coord) -> Option<f64> {
    if !parts.iter().flatten().any(|c| c.x.abs() >= 180.0) {
        return None;
    }
    let ground = on_ground(parts);
    let off = |turn: f64| {
        let p = lonlat_to_merc_unclamped(Coord::new(at.x + turn, at.y));
        Some((apart(nearest_on_line(&ground, (p.x, p.y), None, 0.0)?.point, (p.x, p.y)), turn))
    };
    [0.0, -360.0, 360.0].into_iter().filter_map(off).min_by(|a, b| a.0.total_cmp(&b.0)).map(|near| near.1)
}

/// [`share_in_sight`] back again: the share of the whole line (`parts`, `ground` on the web map's plane) nearest
/// `at` on the segment that is a share `along` what the view shows.
fn share_from_sight(seen: Seen<'_>, parts: &[Vec<Coord>], ground: &[Vec<(f64, f64)>], at: (f64, f64), along: f64) -> Option<f64> {
    let far = along * parts.iter().map(|part| long(&seen(part))).sum::<f64>();
    let (mut shown, mut before, mut there) = (0.0, 0.0, None);
    for (s, g) in parts.iter().zip(ground).flat_map(|(part, ground)| part.windows(2).zip(ground.windows(2))) {
        let l = g.first().zip(g.get(1)).map_or(0.0, |(a, b)| apart(*a, *b));
        if there.is_none() {
            let more = long(&seen(s));
            shown += more;
            if more > 0.0 && shown >= far {
                there = nearest_on_line(&[g.to_vec()], at, None, 0.0).map(|on| before + on.at);
            }
        }
        before += if l.is_finite() { l } else { 0.0 };
    }
    there.filter(|_| before > 0.0).map(|there| there / before)
}

/// `label` slid along its line to the place nearest `to`, `offset` points off it. `parts` are the
/// line's, on the screen as `label` and `to` are; `curved`, bending along it. It keeps to the leg
/// and the side it `was` on (none: the side `label` is on now) until `to` is a little past the line.
pub fn slide_label(
    label: &PlacedLabel,
    parts: &[Vec<(f64, f64)>],
    (offset, curved): (f32, bool),
    was: Option<LinePlace>,
    to: (f64, f64),
) -> Option<SlidLabel> {
    let nearest = |x: f32, y: f32| nearest_on_line(parts, (f64::from(x), f64::from(y)), None, 0.0);
    // (Only legs drawn over one another: any more, and it would lag behind the pointer.)
    let on = nearest_on_line(parts, to, was.map(|w| w.along), 0.001)?;
    let left = match was {
        Some(was) => was.side == LineSide::Left,
        None => nearest(label.x, label.y)?.left >= 0.0,
    };
    let side = if on.left > if left { -DEAD_ZONE } else { DEAD_ZONE } { LineSide::Left } else { LineSide::Right };
    let face = text::label_face(label);
    let ((x, y), angle, glyphs) = beside(parts, &on, side, &label.text, (label.size, label.spacing, face), (offset, curved))?;
    let off = f64::from(line_labels::off_line(offset.abs(), text::block_height(&label.text, label.size)));
    // Its first and last letters' middles about its centre.
    let half = (text::spaced_block_width(&label.text, label.size, face, label.spacing) - label.size) / 2.0;
    let straight = angle.map(|a| (half * a.cos(), half * a.sin()));
    let letters = [glyphs.first(), glyphs.last()].map(|g| g.map(|g| (g.dx, g.dy)));
    let letters = straight.map_or(letters, |(dx, dy)| [Some((-dx, -dy)), Some((dx, dy))]);
    let end = |d: Option<(f32, f32)>| {
        let (x, y) = d.map(|d| (x + d.0, y + d.1))?;
        let p = nearest(x, y)?.point;
        let away = (p.0 - f64::from(x)).hypot(p.1 - f64::from(y));
        Some((p, (away - off).abs() <= EVEN_END * 1.33 * f64::from(label.size)))
    };
    let ends = letters.into_iter().filter_map(end).collect();
    let mut label = PlacedLabel { x, y, angle, glyphs, ..label.clone() };
    (label.collide.callout, label.collide.underline, label.collide.callout_anchor) = (None, None, None);
    Some(SlidLabel { label, line: LinePlace { along: on.share, side }, point: on.point, way: on.way, ends })
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFF: f32 = 3.0;

    fn label(text: &str, x: f32, y: f32) -> PlacedLabel {
        PlacedLabel { x, y, ..crate::tests::label(text, x, None, 0.0) }
    }

    fn slide(line: &[(f64, f64)], text: &str, side: LineSide, to: (f64, f64)) -> SlidLabel {
        slide_label(&label(text, 0.0, 0.0), &[line.to_vec()], (OFF, true), Some(LinePlace { along: 0.0, side }), to).unwrap()
    }

    /// It follows the pointer along its line and no further off it than its distance, changes
    /// sides past the dead zone and not before, and says how its ends sit.
    #[test]
    fn a_slid_name_follows_the_pointer_and_flips_past_the_line() {
        let line = [(0.0, 100.0), (400.0, 100.0), (400.0, 400.0)];
        let first = slide_label(&label("Newton", 200.0, 90.0), &[line.to_vec()], (OFF, true), None, (100.0, 40.0)).unwrap();
        assert_eq!((first.point, first.line.side), ((100.0, 100.0), LineSide::Left));
        assert!((first.label.x - 100.0).abs() < 1.0 && first.label.y > 75.0 && first.label.y < 97.0, "{first:?}");
        assert!(first.ends.len() == 2 && first.ends.iter().all(|(p, even)| *even && p.1 == 100.0), "{:?}", first.ends);
        for (side, y, now) in [
            (LineSide::Left, 105.0, LineSide::Left),
            (LineSide::Left, 107.0, LineSide::Right),
            (LineSide::Right, 95.0, LineSide::Right),
            (LineSide::Right, 93.0, LineSide::Left),
        ] {
            let s = slide(&line, "Newton", side, (100.0, y));
            assert_eq!(s.line.side, now, "{side:?} {y}");
            assert_eq!(s.label.y < 100.0, now == LineSide::Left);
        }
        // Drawn from right to left, above it is its right.
        let back = [(400.0, 100.0), (0.0, 100.0)];
        assert!(slide(&back, "Newton", LineSide::Right, (100.0, 100.0)).label.y < 100.0);
        // Past the line's end it stays beside it, its ends no longer even round a corner.
        let end = slide(&line, "Newton", LineSide::Left, (420.0, 900.0));
        assert!(end.label.y < 400.0 && end.point == (400.0, 400.0), "{:?}", end.label);
        assert!(slide(&line, "Newton", LineSide::Right, (400.0, 100.0)).ends.iter().any(|(_, even)| !even));
    }

    /// Wherever it is put it is drawn: upright, its letters apart, whatever the line does there;
    /// a name longer than its line at the line's middle.
    #[test]
    fn a_slid_name_is_never_refused() {
        let corner = [(0.0, 0.0), (200.0, 0.0), (200.0, 200.0)];
        let hairpin = [(0.0, 0.0), (200.0, 0.0), (200.0, 8.0), (0.0, 8.0)];
        let spike = [(0.0, 0.0), (200.0, 0.0), (120.0, 40.0)];
        let short = [(0.0, 0.0), (20.0, 4.0)];
        let zigzag: Vec<_> = (0..40).map(|k| (f64::from(k) * 6.0, f64::from(k % 2) * 14.0)).collect();
        for line in [&corner[..], &hairpin, &spike, &short, &zigzag] {
            for k in 0..=40 {
                for side in [LineSide::Left, LineSide::Right] {
                    let on = rustgis_map::line_place::share_on_line(&[line.to_vec()], f64::from(k) / 40.0).unwrap();
                    let s = slide(line, "Newton", side, on.point);
                    assert_eq!(s.line.side, side);
                    assert!(s.label.glyphs.len() == 6 || s.label.angle.is_some(), "{:?}", s.label);
                    let upright = std::f32::consts::FRAC_PI_2 + line_labels::MAX_TURN;
                    assert!(s.label.glyphs.iter().all(|g| g.angle.abs() <= upright), "{line:?} {k}: {:?}", s.label);
                    let apart = |w: &[LabelGlyph]| (w[1].dx - w[0].dx).hypot(w[1].dy - w[0].dy);
                    assert!(s.label.glyphs.windows(2).all(|w| apart(w) > 2.0), "{line:?} {k} {side:?}: {:?}", s.label);
                }
            }
        }
        let s = slide(&short, "Newton", LineSide::Left, (0.0, 0.0));
        assert!((s.label.x - 10.0).abs() < 4.0, "{:?}", s.label);
    }

    /// Not curved it stays straight, turned to the line there and as far from it, on either side.
    #[test]
    fn a_straight_name_slides_too() {
        let line = [(0.0, 0.0), (200.0, 0.0), (200.0, 200.0)];
        let at = |side, to| {
            slide_label(&label("Newton", 0.0, 0.0), &[line.to_vec()], (OFF, false), Some(LinePlace { along: 0.0, side }), to).unwrap()
        };
        let (above, right) = (at(LineSide::Left, (100.0, 0.0)), at(LineSide::Left, (200.0, 100.0)));
        assert!(above.label.angle == Some(0.0) && above.label.glyphs.is_empty() && above.label.y < -OFF, "{:?}", above.label);
        assert!((right.label.angle.unwrap().abs() - std::f32::consts::FRAC_PI_2).abs() < 1e-3 && right.label.x > 200.0 + OFF);
        assert!(at(LineSide::Right, (100.0, 0.0)).label.y > OFF);
        assert!(above.ends.iter().chain(&right.ends).all(|(_, even)| *even), "{:?} {:?}", above.ends, right.ends);
    }

    /// A straight name outside a bend sharper than it is long is beside the bend, not back along its legs.
    #[test]
    fn a_straight_name_clears_a_sharp_bend() {
        let bend = [(0.0, 0.0), (200.0, 0.0), (200.0, 8.0), (0.0, 8.0)];
        let s = slide_label(&label("Newton", 260.0, 4.0), &[bend.to_vec()], (OFF, false), None, (260.0, 4.0)).unwrap();
        assert!(s.label.x > 203.0 && s.label.x < 225.0 && (s.label.y - 4.0).abs() < 1.0, "{:?}", s.label);
    }

    /// On a line of very many vertices a name is where it was put, laid out as on the part of the line beside it.
    #[test]
    fn a_slid_name_is_at_its_place_on_a_line_of_many_vertices() {
        let winding = |k: i32| (f64::from(k) * 0.37, 100.0 + 20.0 * (f64::from(k) * 0.0037).sin());
        let (long, near): (Vec<_>, Vec<_>) = ((-300_000..=300_000).map(winding).collect(), (-1500..=1500).map(winding).collect());
        for curved in [true, false] {
            for (x, side) in [(-100.0, LineSide::Left), (0.0, LineSide::Right), (170.0, LineSide::Left)] {
                let on = |line: &[(f64, f64)]| {
                    let was = Some(LinePlace { along: 0.5, side });
                    slide_label(&label("Newton", 0.0, 0.0), &[line.to_vec()], (OFF, curved), was, (x, 100.0)).unwrap().label
                };
                let (a, b) = (on(&long), on(&near));
                assert!((a.x - b.x).hypot(a.y - b.y) < 0.05, "{x} {curved}: {} {}, not {} {}", a.x, a.y, b.x, b.y);
                assert!(a.glyphs.len() == b.glyphs.len() && a.glyphs.iter().zip(&b.glyphs).all(|(a, b)| (a.angle - b.angle).abs() < 0.01));
            }
        }
    }

    /// A loop has no ends: a name slides across the place it was drawn from as anywhere else.
    #[test]
    fn a_slid_name_crosses_a_loops_start() {
        let ring = |from: i32| -> Vec<(f64, f64)> {
            let mut ring: Vec<_> = (from..from + 72).map(|k| (f64::from(k) / 72.0 * std::f64::consts::TAU).sin_cos()).collect();
            ring.push(ring[0]);
            ring.into_iter().map(|(s, c)| (90.0 * s, -90.0 * c)).collect()
        };
        let (here, elsewhere) = (ring(0), ring(36));
        for to in [(-1.0, -95.0), (0.0, -95.0), (1.0, -95.0)] {
            let [a, b] = [&here, &elsewhere].map(|line| slide(line, "Winter Loop", LineSide::Left, to).label);
            assert!((a.x - b.x).hypot(a.y - b.y) < 0.3, "{to:?}: {} {} {} {}", a.x, a.y, b.x, b.y);
        }
    }
}
