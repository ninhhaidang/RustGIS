//! Where a label moved along its line sits ([`LinePlace`]), and finding that on the line as it is
//! now: by the nearest place on it, so a line edited elsewhere leaves its name where it was.
use serde::{Deserialize, Serialize};

/// The side of a line a label is on, as the line runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LineSide {
    Left,
    Right,
}

/// A label kept beside its line: its side, and how far along the line it is as a share (0 to 1),
/// which tells apart two legs that pass its point on the ground.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LinePlace {
    pub along: f64,
    pub side: LineSide,
}

impl LinePlace {
    /// The same place, kept at `at`, once its line, which `was`, is `now`: on the leg there that was its
    /// own, and on the other side as the line runs only if it was drawn the other way.
    pub fn followed(self, at: Point, was: &[Vec<Point>], now: &[Vec<Point>]) -> Option<LinePlace> {
        let old = nearest_on_line(was, at, Some(self.along), 1.0)?;
        let back = runs_back(was, &old, now);
        let way = if back { (-old.way.0, -old.way.1) } else { old.way };
        // (Turned round, a line is measured from its other end.)
        let along = if back { 1.0 - self.along } else { self.along };
        // (On its own segment, where that is there still: another part beside it may be nearer that share now.)
        let [a, b] = old.ends;
        let own = share_on_segment(now, if back { (b, a) } else { (a, b) }, old.point, along);
        let along = own.or_else(|| Some(leg_there(now, at, along, 1.0, || Some(way))?.share))?;
        let side = match self.side {
            _ if !back => self.side,
            LineSide::Left => LineSide::Right,
            LineSide::Right => LineSide::Left,
        };
        Some(LinePlace { along, side })
    }
}

/// The share of the line at `point`, a place on its segment `ends`: of several such, the one nearest that share
/// `along` it. None where it has no such segment.
fn share_on_segment(parts: &[Vec<Point>], ends: (Point, Point), point: Point, along: f64) -> Option<f64> {
    let total = length(parts)?;
    let own = segments(parts).filter(|s| (s.3, s.4) == ends);
    own.map(|s| ((s.2 + apart(s.3, point)) / total).min(1.0)).min_by(|a, b| (a - along).abs().total_cmp(&(b - along).abs()))
}

/// Whether the line `was` certainly runs the other way, where a label was `at`, in the line `now`: the very
/// segment it was on is there still, and runs only back. One it ran both ways before says nothing, as the other
/// way may be another part, left as it was. Nor does anything else: an edit can move, cut or bend a segment
/// into any likeness of its reverse, and redraw what is beside it the other way without turning it round.
fn runs_back(was: &[Vec<Point>], at: &OnLine, now: &[Vec<Point>]) -> bool {
    let [a, b] = &at.ends;
    let runs = |line: &[Vec<Point>], s| line.iter().any(|l| l.iter().zip(l.iter().skip(1)).any(|t| t == s));
    runs(now, (b, a)) && !runs(now, (a, b)) && !runs(was, (b, a))
}

/// A place on a line of one or more parts, in whatever plane its points are given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OnLine {
    pub part: usize,
    /// Its segment's ends, as the line runs.
    pub ends: [Point; 2],
    /// How far along that part.
    pub at: f64,
    /// How far along all the parts, as a share.
    pub share: f64,
    pub point: (f64, f64),
    /// How far the point looked for is to the line's left (y down, as on a screen).
    pub left: f64,
    /// The way the line runs there, of length 1.
    pub way: (f64, f64),
}

type Point = (f64, f64);

/// How far `b` is from `a`. (Not `hypot`, which is slower: a line may have millions of segments.)
pub fn apart(a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    (dx * dx + dy * dy).sqrt()
}

/// Each segment with a length: its part, how far along that and along all it starts, and its ends. Walked,
/// not listed: a line may have millions.
fn segments(parts: &[Vec<Point>]) -> impl Iterator<Item = (usize, f64, f64, Point, Point)> {
    let mut total = 0.0;
    parts
        .iter()
        .enumerate()
        .flat_map(|(i, part)| part.iter().zip(part.iter().skip(1)).enumerate().map(move |(k, s)| (i, k == 0, s)))
        .scan(0.0, move |before, (i, starts, (a, b))| {
            if starts {
                *before = total;
            }
            let (l, at) = (apart(*a, *b), total);
            let counts = l.is_finite() && l > 0.0;
            if counts {
                total += l;
            }
            Some(counts.then_some((i, at - *before, at, *a, *b)))
        })
        .flatten()
}

/// The length of all the parts; `None` for a line of no length.
fn length(parts: &[Vec<Point>]) -> Option<f64> {
    let total = segments(parts).last().map(|(_, _, before, a, b)| before + apart(a, b))?;
    (total.is_finite() && total > 0.0).then_some(total)
}

/// The nearest place to `to` on each of the line's segments, and how far off it is: of those no more than
/// `same` further off than the nearest of all.
fn places_near(parts: &[Vec<Point>], to: Point, same: f64) -> Option<Vec<(f64, OnLine)>> {
    let foot = |a: Point, b: Point| {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let t = (((to.0 - a.0) * dx + (to.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let point = (a.0 + t * dx, a.1 + t * dy);
        (t, point, apart(point, to))
    };
    let each = segments(parts).map(|(_, _, before, a, b)| (before + apart(a, b), foot(a, b).2));
    let (total, least) = each.fold((0.0, f64::INFINITY), |(_, least), (total, off)| (total, least.min(off)));
    if !(total.is_finite() && total > 0.0) {
        return None;
    }
    let near = segments(parts).filter_map(|(part, start, before, a, b)| {
        let (t, point, off) = foot(a, b);
        if !off.is_finite() || off > least + same {
            return None;
        }
        let l = apart(a, b);
        let way = ((b.0 - a.0) / l, (b.1 - a.1) / l);
        let left = (to.0 - a.0) * way.1 - (to.1 - a.1) * way.0;
        let share = ((before + t * l) / total).min(1.0);
        Some((off, OnLine { part, ends: [a, b], at: start + t * l, share, point, left, way }))
    });
    Some(near.collect())
}

/// The place on the line nearest `to`. With `along`, of its legs no more than `same` further off
/// than that, the one nearest that share of the line.
pub fn nearest_on_line(parts: &[Vec<Point>], to: Point, along: Option<f64>, same: f64) -> Option<OnLine> {
    match along {
        Some(along) => leg_there(parts, to, along, same, || None),
        None => places_near(parts, to, 0.0)?.into_iter().next().map(|n| n.1),
    }
}

/// The place on the line nearest `to`, where legs that run different ways may pass it (one crossing
/// itself, or going back beside itself): of those no more than `same` further off, the one that runs
/// most nearly `way`, which is asked for only then, and is nearest `to`. Where legs over one another do,
/// or with no way known, the one nearest that share `along` the line, which a view that hides or stretches
/// part of the line measures otherwise.
pub fn leg_there(parts: &[Vec<Point>], to: Point, along: f64, same: f64, way: impl FnOnce() -> Option<Point>) -> Option<OnLine> {
    let mut near = places_near(parts, to, same)?;
    let turn = |on: &OnLine, way: Point| on.way.0 * way.0 + on.way.1 * way.1;
    let first = near.first()?.1.way;
    if near.iter().any(|n| turn(&n.1, first) < 0.9)
        && let Some(way) = way()
    {
        let most = near.iter().map(|n| turn(&n.1, way)).fold(f64::NEG_INFINITY, f64::max);
        near.retain(|n| turn(&n.1, way) >= most - 0.1);
        let least = near.iter().map(|n| n.0).fold(f64::INFINITY, f64::min);
        near.retain(|n| n.0 <= least + 0.001);
    }
    near.into_iter().min_by(|a, b| (a.1.share - along).abs().total_cmp(&(b.1.share - along).abs())).map(|n| n.1)
}

/// The place a share `along` the line (0 its start, 1 its end).
pub fn share_on_line(parts: &[Vec<Point>], along: f64) -> Option<OnLine> {
    let total = length(parts)?;
    let share = along.clamp(0.0, 1.0);
    let (part, start, before, a, b) = segments(parts).take_while(|s| s.2 <= share * total).last()?;
    let l = apart(a, b);
    let t = ((share * total - before) / l).min(1.0);
    let way = ((b.0 - a.0) / l, (b.1 - a.1) / l);
    Some(OnLine { part, ends: [a, b], at: start + t * l, share, point: (a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1)), left: 0.0, way })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_and_the_nearest_place_agree() {
        let parts = vec![vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], vec![(50.0, 0.0), (50.0, 20.0)]];
        for share in [0.0, 0.1, 0.25, 0.5, 0.8, 1.0] {
            let on = share_on_line(&parts, share).unwrap();
            let near = nearest_on_line(&parts, on.point, Some(share), 0.0).unwrap();
            assert!((near.share - share).abs() < 1e-9, "{share}: {near:?}");
        }
        let on = share_on_line(&parts, 0.75).unwrap();
        assert_eq!((on.part, on.at, on.point), (1, 10.0, (50.0, 10.0)));
        assert_eq!(nearest_on_line(&parts, (4.0, -3.0), None, 0.0).unwrap().left, 3.0);
        assert!(share_on_line(&[], 0.5).is_none() && share_on_line(&parts, f64::NAN).is_none());
        assert!(nearest_on_line(&[vec![(1.0, 1.0); 3]], (0.0, 0.0), None, 0.0).is_none());
        assert!(nearest_on_line(&parts, (f64::NAN, 0.0), None, 0.0).is_none());
    }

    /// Its line edited or drawn the other way, a label stays on its side of it on the ground, a loop's too.
    #[test]
    fn a_place_follows_its_line_drawn_the_other_way() {
        let line = vec![vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)], vec![(50.0, 0.0), (50.0, 20.0)]];
        let ring =
            vec![(0..=12).map(|k| (f64::from(k) / 12.0 * std::f64::consts::TAU).sin_cos()).map(|(x, y)| (99.0 * x, 99.0 * y)).collect()];
        let back = |l: &[Vec<Point>]| l.iter().rev().map(|p| p.iter().rev().copied().collect()).collect::<Vec<Vec<_>>>();
        let kept = LinePlace { along: 0.2, side: LineSide::Left };
        for was in [&line, &ring] {
            let at = share_on_line(was, 0.2).unwrap().point;
            let mut edited = was.clone();
            *edited.last_mut().unwrap().last_mut().unwrap() = (53.0, 24.0);
            for (now, side) in [
                (was.clone(), LineSide::Left),
                (edited.clone(), LineSide::Left),
                (back(was), LineSide::Right),
                (back(&edited), LineSide::Right),
            ] {
                let f = kept.followed(at, was, &now).unwrap();
                assert_eq!(f.side, side, "{now:?}");
                let there = share_on_line(&now, f.along).unwrap().point;
                assert!((there.0 - at.0).hypot(there.1 - at.1) < 1e-6, "{there:?} {at:?}");
            }
        }
        assert!(kept.followed((1.0, 0.0), &line, &[]).is_none() && kept.followed((1.0, 0.0), &[], &line).is_none());
    }

    /// At a sharp corner, a loop's start or where it crosses itself, a line drawn the other way has another
    /// leg that runs more nearly as the label's own did: the label stays on its own.
    #[test]
    fn a_place_at_a_corner_keeps_its_leg_when_its_line_is_drawn_the_other_way() {
        let corner = vec![(0.0, 0.0), (10.0, 0.0), (0.0, 5.0)];
        let ring = vec![(0.0, 0.0), (10.0, 0.0), (0.0, 5.0), (0.0, 0.0)];
        let crossing = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 5.0), (5.0, 5.0), (5.0, -5.0)];
        for (line, along) in [(&corner, 10.0 / (10.0 + 125f64.sqrt())), (&ring, 0.0), (&crossing, 5.0 / 30.0), (&crossing, 25.0 / 30.0)] {
            let was = vec![line.clone()];
            let old = share_on_line(&was, along).unwrap();
            let mut edited = line.clone();
            edited.push(edited.last().map(|p| (p.0 - 0.5, p.1)).unwrap());
            for side in [LineSide::Left, LineSide::Right] {
                for line in [line, &edited] {
                    let back = vec![line.iter().rev().copied().collect::<Vec<_>>()];
                    let f = LinePlace { along, side }.followed(old.point, &was, &back).unwrap();
                    assert!(f.side != side, "{along} of {line:?}, {side:?}: {f:?}");
                    // (A loop's start is its end too.)
                    if along > 0.0 && line.len() == was[0].len() {
                        assert!((f.along - (1.0 - along)).abs() < 1e-9, "{along}: {f:?}");
                    }
                    let f = LinePlace { along, side }.followed(old.point, &was, std::slice::from_ref(line)).unwrap();
                    assert_eq!(f.side, side, "{along} of {line:?}");
                }
            }
        }
    }

    /// Where a line runs both ways over the same ground, one drawn the other way still has a leg that runs as
    /// its label's did: whichever leg and side it is given, it is on the same side on the ground.
    #[test]
    fn a_place_where_a_line_runs_both_ways_stays_on_its_side_of_the_ground() {
        let (a, b, c, d) = ((0.0, 0.0), (10.0, 0.0), (14.0, 6.0), (18.0, 0.0));
        for was in [vec![vec![a, b, c, b, (2.0, -3.0)]], vec![vec![a, b, c, d, b, a]], vec![vec![a, b, c], vec![b, a]]] {
            let now: Vec<Vec<Point>> = was.iter().rev().map(|p| p.iter().rev().copied().collect()).collect();
            for k in 0..40 {
                let along = (f64::from(k) + 0.5) / 40.0;
                let old = share_on_line(&was, along).unwrap();
                let place = LinePlace { along, side: LineSide::Left }.followed(old.point, &was, &now).unwrap();
                let new = share_on_line(&now, place.along).unwrap();
                assert!((new.point.0 - old.point.0).hypot(new.point.1 - old.point.1) < 1e-6, "{was:?} at {along}: {new:?}");
                let same_way = new.way.0 * old.way.0 + new.way.1 * old.way.1 > 0.0;
                assert_eq!(place.side == LineSide::Left, same_way, "{was:?} at {along}: {place:?}");
            }
        }
    }

    /// Only a line certainly drawn the other way changes a label's side, whatever else was done to it: one whose
    /// segment under the label is there still, and runs back.
    #[test]
    fn a_place_changes_side_only_when_its_line_is_turned_round() {
        type Line = Vec<Point>;
        let (a, b, c, d) = ((0.0, 0.0), (10.0, 0.0), (0.0, 5.0), (12.0, 9.0));
        let (bend, trail, ring): (Line, Line, Line) = (vec![a, b, c], vec![a, b, c, d, (3.0, 14.0)], vec![a, b, (10.0, 10.0), c, a]);
        let back = |l: &[Point]| -> Line { l.iter().rev().copied().collect() };
        let each = |l: &Line, f: &dyn Fn(Point) -> Point| -> Line { l.iter().map(|p| f(*p)).collect() };
        let moved = |l: &Line, i: usize, to: Point| -> Line { l.iter().enumerate().map(|(k, p)| if k == i { to } else { *p }).collect() };
        let (mut same, mut turned): (Vec<(&str, Vec<Line>, Vec<Line>)>, Vec<_>) = (Vec::new(), Vec::new());
        // Turned round in part, or edited in the same step: whether a label at each of these places changes sides.
        type Places = Vec<(Point, bool)>;
        let mut partly: Vec<(&str, Vec<Line>, Vec<Line>, Places)> = Vec::new();
        for line in [&bend, &trail, &ring] {
            let one = vec![line.clone()];
            same.push(("cut in its first segment", one.clone(), vec![vec![a, (4.0, 0.0)]]));
            same.push(("cut short", one.clone(), vec![line[..2].to_vec()]));
            same.push(("start cut off", one.clone(), vec![line[1..].to_vec()]));
            same.push(("moved whole", one.clone(), vec![each(line, &|p| (p.0 + 40.0, p.1 - 7.0))]));
            turned.push(("turned round", one.clone(), vec![back(line)]));
            for to in [(10.0, -4.0), (14.0, 0.0), (7.0, 3.0), (10.0, 9.0)] {
                let bent = moved(line, 1, to);
                same.push(("a corner moved", one.clone(), vec![bent.clone()]));
                let beside = vec![((5.0, 0.0), false), ((5.0, 2.5), false)];
                let past = if line == &trail { vec![((6.0, 7.0), true), ((7.5, 11.5), true)] } else { Vec::new() };
                if line != &ring {
                    partly.push(("a corner moved and turned round", one.clone(), vec![back(&bent)], [beside, past].concat()));
                }
            }
        }
        let of_ring = vec![((5.0, 0.0), false), ((10.0, 5.0), true), ((5.0, 7.5), true), ((0.0, 2.5), false)];
        partly.push(("a ring cut open and turned round", vec![ring.clone()], vec![back(&ring[1..4])], of_ring));
        // Parts that meet: a vertex they share says nothing of the way either runs.
        let (to_b, on) = (vec![a, (4.0, 0.0), b], vec![b, (20.0, 0.0)]);
        same.push(("its part taken out", vec![on.clone(), to_b.clone()], vec![to_b.clone()]));
        same.push(("the other part turned round", vec![to_b.clone(), on.clone()], vec![to_b.clone(), back(&on)]));
        same.push((
            "a middle vertex moved, beside its way back",
            vec![to_b.clone(), vec![b, a]],
            vec![moved(&to_b, 1, (5.0, 1.0)), vec![b, a]],
        ));
        turned.push(("this part turned round", vec![to_b.clone(), on.clone()], vec![back(&to_b), on.clone()]));
        // Another part that ran back over the same ground, or between the same ends, before the edit.
        let (out, home) = (vec![a, b], vec![b, (5.0, 8.0), a]);
        let (stem, stem_home) = (vec![a, (4.0, 0.0), (8.0, 0.0), (12.0, 6.0)], vec![(8.0, 0.0), (4.0, 0.0), a]);
        let moved_out = vec![moved(&out, 0, (-3.0, 2.0)), home.clone()];
        same.push(("an end moved, beside its way home", vec![out.clone(), home.clone()], moved_out));
        same.push(("split, beside its way out", vec![home.clone(), out.clone()], vec![vec![b, (8.75, 2.0)], out.clone()]));
        same.push(("exploded to its way out", vec![home.clone(), out.clone()], vec![out.clone()]));
        let moved_stem = vec![moved(&stem, 2, (8.0, 1.0)), stem_home.clone()];
        same.push(("a corner moved, beside its stem home", vec![stem.clone(), stem_home.clone()], moved_stem));
        same.push(("joined to its way back", vec![stem.clone()], vec![stem.clone(), back(&stem)]));
        turned.push(("out and home, turned round", vec![out.clone(), home.clone()], vec![back(&home), back(&out)]));
        // Split where the way home passes the start and goes on.
        let home_and_on = vec![b, (5.0, 8.0), a, (-6.0, 0.0)];
        same.push(("split at its start, beside its way home and on", vec![out.clone(), home_and_on], vec![home.clone()]));
        // A loop drawn the other way at the end of a stem that wasn't.
        let around = vec![b, (14.0, 6.0), (18.0, 0.0), b];
        let with_stem = |around: &[Point]| [vec![a], around.to_vec()].concat();
        same.push(("the loop past its stem turned round", vec![out.clone(), around.clone()], vec![with_stem(&back(&around))]));
        turned.push(("a loop turned round, not its stem", vec![around.clone(), out.clone()], vec![with_stem(&back(&around))]));
        // Drawn again from a place on the label's own segment, or beside it, with a loop past it the other way.
        let past_loop = [(10.0, -5.0), (10.0, -10.0)];
        let looped = [with_stem(&around), vec![past_loop[1]]].concat();
        let drawn = |stem: &[Point], around: &[Point]| vec![[stem, around, &past_loop].concat()];
        let (zigzag, straight) = (vec![vec![a, (20.0, 0.0), (10.0, 5.0)]], vec![vec![a, (10.0, 5.0), (20.0, 0.0)]]);
        partly.push(("two vertices put in order", zigzag, straight, vec![((5.0, 0.0), false), ((15.0, 2.5), true)]));
        let on_loop = [((16.0, 3.0), true), ((14.0, 0.0), true), ((10.0, -2.0), false), ((10.0, -8.0), false)];
        let cut = drawn(&[a, (8.0, 0.0)], &back(&around));
        let places = [vec![((4.0, 0.0), false), ((9.0, 0.0), false), ((12.0, 3.0), true)], on_loop.to_vec()].concat();
        partly.push(("its stem cut and the loop past it turned round", vec![looped.clone()], cut, places));
        let bent = [b, (18.0, 0.0), (14.0, 6.0), (12.0, 3.0), b];
        let places = [vec![((5.0, 0.0), false), ((12.0, 3.0), false)], on_loop.to_vec()].concat();
        partly.push(("a loop turned round, with a vertex more", vec![looped], drawn(&[a], &bent), places));
        // Out and back along itself.
        let out_and_back = vec![a, b, c, b, (2.0, -3.0)];
        same.push(("out and back, cut in the middle", vec![out_and_back.clone()], vec![out_and_back[..3].to_vec()]));
        same.push(("the same both ways", vec![vec![a, b, a]], vec![vec![a, b, a]]));

        let mut wrong = Vec::new();
        let mut check = |what: &str, was: &[Line], now: &[Line], along: f64, changes: bool| {
            let at = share_on_line(was, along).unwrap().point;
            for (side, other) in [(LineSide::Left, LineSide::Right), (LineSide::Right, LineSide::Left)] {
                let expected = if changes { other } else { side };
                if (LinePlace { along, side }).followed(at, was, now).map(|p| p.side) != Some(expected) {
                    wrong.push(format!("{what}: {side:?} at {at:?}"));
                }
            }
        };
        for (cases, changes) in [(&same, false), (&turned, true)] {
            for (what, was, now) in cases {
                let long =
                    |l: &[Line]| -> f64 { l.iter().flat_map(|l| l.windows(2)).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum() };
                for k in 0..=10 {
                    // Along the first part, short of where the next begins.
                    check(what, was, now, f64::from(k) / 10.0 * long(&was[..1]) / long(was) * 0.999, changes);
                }
            }
        }
        for (what, was, now, places) in &partly {
            for (at, changes) in places {
                check(what, was, now, nearest_on_line(was, *at, None, 0.0).unwrap().share, *changes);
            }
        }
        assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
    }

    /// Two legs that run one way over the same ground, beside one that runs back: a label keeps its own when its
    /// line changes elsewhere, and when it is drawn the other way.
    #[test]
    fn a_place_stays_on_its_segment_as_a_part_beside_it_grows() {
        let was = vec![vec![(0.0, 0.0), (10.0, 0.0)], vec![(0.0, 0.5), (10.0, 0.5)]];
        let mut now = was.clone();
        now[1][1] = (110.0, 0.5);
        let f = LinePlace { along: 0.25, side: LineSide::Right }.followed((5.0, 0.0), &was, &now).unwrap();
        assert_eq!(f, LinePlace { along: 5.0 / 120.0, side: LineSide::Right });
        // Turned round as well.
        now.iter_mut().for_each(|part| part.reverse());
        let f = LinePlace { along: 0.25, side: LineSide::Right }.followed((5.0, 0.0), &was, &now).unwrap();
        assert_eq!(f, LinePlace { along: 5.0 / 120.0, side: LineSide::Left });
    }

    #[test]
    fn a_place_keeps_its_leg_among_those_that_run_its_way() {
        let (a, b, c) = ((0.0, 0.0), (10.0, 0.0), (0.0, 7.0));
        let was = vec![vec![a, b, a], vec![b, a, (-10.0, 0.0)]];
        let mut now = was.clone();
        now[1][2] = (-20.0, 0.0);
        for (along, there) in [(5.0 / 40.0, 5.0 / 50.0), (15.0 / 40.0, 15.0 / 50.0), (25.0 / 40.0, 25.0 / 50.0)] {
            let f = LinePlace { along, side: LineSide::Left }.followed((5.0, 0.0), &was, &now).unwrap();
            assert!((f.along - there).abs() < 1e-9 && f.side == LineSide::Left, "{along}: {f:?}, not {there}");
        }
        let was = vec![vec![a, b], vec![a, b, c]];
        let now: Vec<Vec<Point>> = was.iter().rev().map(|p| p.iter().rev().copied().collect()).collect();
        let long = 20.0 + 149f64.sqrt();
        for along in [5.0 / long, 15.0 / long] {
            let f = LinePlace { along, side: LineSide::Left }.followed((5.0, 0.0), &was, &now).unwrap();
            assert!((f.along - (1.0 - along)).abs() < 1e-9 && f.side == LineSide::Right, "{along} turned round: {f:?}");
        }
    }

    /// Where a line passes one place both ways, the way it ran there says which leg, not a share that no
    /// longer fits: its start moved far off, or part of it out of sight.
    #[test]
    fn the_way_a_line_runs_tells_its_legs_apart() {
        let there_and_back = vec![vec![(-900.0, 0.0), (100.0, 0.0), (0.0, 0.0)]];
        let leg = |way| leg_there(&there_and_back, (50.0, 0.0), 0.9, 0.5, || way).unwrap();
        assert!((leg(Some((1.0, 0.0))).share - 950.0 / 1100.0).abs() < 1e-9);
        assert!((leg(Some((-1.0, 0.0))).share - 1050.0 / 1100.0).abs() < 1e-9);
        assert_eq!(leg(None), nearest_on_line(&there_and_back, (50.0, 0.0), Some(0.9), 0.5).unwrap());
        // (One leg there, or two that run one way: not asked for.)
        let asked = std::cell::Cell::new(false);
        let way = || {
            asked.set(true);
            None
        };
        assert!(leg_there(&there_and_back, (-50.0, 0.0), 0.9, 0.5, way).is_some() && !asked.get());
    }

    /// Two legs beside one another: the share says which. A start moved elsewhere leaves the place.
    #[test]
    fn legs_that_pass_the_same_place_are_told_apart() {
        let there_and_back = vec![vec![(0.0, 0.0), (100.0, 0.0), (100.0, 1.0), (0.0, 1.0)]];
        let at = |along| nearest_on_line(&there_and_back, (30.0, 0.4), along, 2.0).unwrap().point;
        assert_eq!((at(None), at(Some(0.1)), at(Some(0.9))), ((30.0, 0.0), (30.0, 0.0), (30.0, 1.0)));
        let longer = vec![vec![(-300.0, 50.0), (0.0, 0.0), (100.0, 0.0)]];
        assert_eq!(nearest_on_line(&longer, (30.0, 0.0), Some(0.3), 2.0).unwrap().point, (30.0, 0.0));
    }
}
