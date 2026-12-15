//! Repel (#4528): a class's crowded labels moved apart together, as R's ggrepel moves a plot's.
//!
//! Each label starts where its class puts it and is moved in steps: one that overlaps another
//! label, a point or an obstacle is pushed off it, as far as they overlap (a pair of labels share
//! the push, the heavier moving less); one that overlaps nothing is pulled back towards where it
//! started. A last few steps without the pull clear what overlaps still. Nothing is drawn at
//! random and nothing depends on the time taken: the steps are counted, the labels taken in a
//! fixed order, so the same labels in the same view always end in the same places.

use rustgis_map::symbology::{LabelRepel, RepelDirection};

/// A label the pass moves.
#[derive(Clone, Debug)]
pub(crate) struct Mover {
    /// Its text's box where it starts, with its clearance (`[x0, y0, x1, y1]`, points).
    pub(crate) text: [f32; 4],
    /// Its class's weight: the heavier of two moves less.
    pub(crate) weight: u8,
    /// Its own point's box, which it never covers (other points are the caller's, kept off with
    /// the class's point padding).
    pub(crate) own: Option<[f32; 4]>,
    pub(crate) repel: LabelRepel,
}

/// What a mover keeps off besides the others moved: the caller's labels already placed, its
/// obstacles and the points other than the mover's own. Given a mover (by its place in the list),
/// a box of it, the room it keeps off points and the most boxes it may look at, it adds the boxes
/// that box meets to the list, and says how many boxes it looked at to find them (more than the
/// most when it stopped short, the boxes it adds then not all there are).
pub(crate) type Fixed<'a> = dyn Fn(usize, &[f32; 4], f32, u64, &mut Vec<[f32; 4]>) -> u64 + 'a;

/// How much of a step's velocity carries over to the next.
const DECAY: f32 = 0.7;
/// How much of a push a step moves a label by.
const PUSH: f32 = 0.5;
/// How hard a label that overlaps nothing is pulled back, a share of how far it is from its start.
const PULL: f32 = 0.08;
/// The farthest a label moves in one step (points).
const MOST_STEP: f32 = 24.0;
/// Steps without the pull at the end, to clear what overlaps still.
const SETTLE: u32 = 60;
/// How many steps may go by without fewer labels overlapping than ever before, before the steps
/// without the pull start.
const STALL: u32 = 400;
/// The most pairs the steps look at, all told (two labels, or a label and something fixed that it
/// is checked against): past them, the steps stop where they are, the step under way left
/// unapplied (labels piled on one spot, each pair met every step, would take long to part).
const MOST_PAIRS: u64 = 2_000_000;
/// How many steps go between looks at whether the frame was asked to stop.
const STOP_EVERY: u32 = 32;
/// What a label may still overlap at the end and be kept (points): the room the steps leave
/// round the boxes, so a label resting against another isn't left out.
const TOLERANCE: f32 = 0.5;

/// The side of the cells the pass looks for overlapping labels in (points), unless a view too
/// large for [`MOST_CELLS`] a side asks for larger.
const CELL: f32 = 32.0;
/// The most cells a side of the view is cut into.
const MOST_CELLS: usize = 256;

/// The labels in each cell of the view, as one step finds them: a label lies in every cell its
/// box meets (one past the view in the cells at its edge).
struct Cells {
    side: f32,
    cols: usize,
    rows: usize,
    cells: Vec<Vec<usize>>,
    /// The cells with a label, in the order first filled.
    touched: Vec<usize>,
}

impl Cells {
    fn new(w: f32, h: f32) -> Cells {
        let side = CELL.max(w / MOST_CELLS as f32).max(h / MOST_CELLS as f32);
        let count = |v: f32| ((v / side).ceil() as usize).clamp(1, MOST_CELLS);
        let (cols, rows) = (count(w), count(h));
        Cells { side, cols, rows, cells: vec![Vec::new(); cols * rows], touched: Vec::new() }
    }

    fn at(&self, v: f32, n: usize) -> usize {
        ((v / self.side).floor().max(0.0) as usize).min(n - 1)
    }

    /// The cell a point lies in.
    fn index(&self, x: f32, y: f32) -> usize {
        self.at(y, self.rows) * self.cols + self.at(x, self.cols)
    }

    /// Puts each of `labels` in the cells its box meets, the step before's taken out.
    fn fill(&mut self, labels: &[usize], boxes: &[[f32; 4]]) {
        for c in self.touched.drain(..) {
            if let Some(cell) = self.cells.get_mut(c) {
                cell.clear();
            }
        }
        for &i in labels {
            let Some(b) = boxes.get(i) else { continue };
            let (x0, x1) = (self.at(b[0], self.cols), self.at(b[2], self.cols));
            for y in self.at(b[1], self.rows)..=self.at(b[3], self.rows) {
                for x in x0..=x1 {
                    let c = y * self.cols + x;
                    if let Some(cell) = self.cells.get_mut(c) {
                        if cell.is_empty() {
                            self.touched.push(c);
                        }
                        cell.push(i);
                    }
                }
            }
        }
    }
}

pub(crate) fn grown(b: &[f32; 4], by: f32) -> [f32; 4] {
    [b[0] - by, b[1] - by, b[2] + by, b[3] + by]
}

pub(crate) fn moved(b: &[f32; 4], [dx, dy]: [f32; 2]) -> [f32; 4] {
    [b[0] + dx, b[1] + dy, b[2] + dx, b[3] + dy]
}

fn overlaps(a: &[f32; 4], b: &[f32; 4]) -> bool {
    a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]
}

/// The step that moves `a` off `b`: as far as they overlap on the axis they overlap least on,
/// along the line between their centres, measured by their sizes (so two wide labels in a row move
/// across, one above another up and down, and a label caught between two points slides past them
/// rather than resting where their pushes cancel); along the one axis `direction` allows, if it
/// allows one. `after` says which way to go when their centres are on top of each other.
fn push(a: &[f32; 4], b: &[f32; 4], direction: RepelDirection, after: bool) -> [f32; 2] {
    let ox = a[2].min(b[2]) - a[0].max(b[0]);
    let oy = a[3].min(b[3]) - a[1].max(b[1]);
    let (dx, dy) = ((a[0] + a[2]) - (b[0] + b[2]), (a[1] + a[3]) - (b[1] + b[3]));
    let side = |d: f32| if d > 0.0 || (d == 0.0 && after) { 1.0 } else { -1.0 };
    match direction {
        RepelDirection::X => [side(dx) * ox, 0.0],
        RepelDirection::Y => [0.0, side(dy) * oy],
        RepelDirection::Both => {
            // (Both halves added: the sums of their sizes.)
            let (nx, ny) = (dx / (a[2] - a[0] + b[2] - b[0]).max(1e-3), dy / (a[3] - a[1] + b[3] - b[1]).max(1e-3));
            let len = (nx * nx + ny * ny).sqrt();
            if len < 1e-6 || !len.is_finite() {
                return [0.0, side(0.0) * oy];
            }
            let depth = ox.min(oy);
            [nx / len * depth, ny / len * depth]
        }
    }
}

/// How the steps of [`repel`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// They ran: the labels stopped moving, or their classes' steps were all taken.
    Ran,
    /// Their bound on work ([`MOST_PAIRS`]) was spent: the steps stopped where they were, or a
    /// look before or after them that couldn't finish kept none moved. For each label, whether
    /// the bound may have kept it from being moved apart: all but those left out where they
    /// started, crowded by more than their `max_overlaps` (all of them, where a look before the
    /// steps couldn't finish).
    Bound(Vec<bool>),
    /// The frame was asked to stop: none moved.
    Asked,
}

/// Moves `movers` apart in a `w` × `h` view, keeping off what `fixed` says. Each one's offset from
/// where it started, in their order, or none for one left out: crowded by more than its
/// `max_overlaps` others where it started, or still overlapping another (one before it in the
/// list wins), something fixed or its own point once the steps are done; none at all in a frame
/// asked to stop or where a look before or after the steps couldn't finish. With it, how the
/// steps ended.
pub(crate) fn repel(movers: &[Mover], fixed: &Fixed<'_>, w: f32, h: f32) -> (Vec<Option<[f32; 2]>>, Ended) {
    let n = movers.len();
    let padded: Vec<[f32; 4]> = movers.iter().map(|m| grown(&m.text, m.repel.box_padding / 2.0)).collect();
    let mut hits = Vec::new();
    let mut pairs_left = MOST_PAIRS;
    // Crowded by too many where it starts: left out, its point still kept off by the others (the
    // caller's points hold it). (Its looks count against the steps' bound: one past it keeps none
    // moved.)
    let mut dropped = vec![false; n];
    for i in 0..n {
        let Some(most) = movers[i].repel.max_overlaps else { continue };
        hits.clear();
        let looked = fixed(i, &padded[i], movers[i].repel.point_padding, pairs_left, &mut hits);
        if looked > pairs_left {
            return (vec![None; n], Ended::Bound(vec![true; n]));
        }
        pairs_left -= looked;
        let others = (0..n).filter(|&j| j != i && overlaps(&padded[i], &padded[j])).count();
        dropped[i] = others + hits.len() > most as usize;
    }
    let mut at = vec![[0.0f32; 2]; n];
    let mut velocity = vec![[0.0f32; 2]; n];
    // (Each moves in no more steps than its class's most, those without the pull among them.)
    let steps = movers.iter().map(|m| m.repel.max_iterations).max().unwrap_or(0);
    let mut forces = vec![[0.0f32; 2]; n];
    let active: Vec<usize> = (0..n).filter(|&i| !dropped[i]).collect();
    let mut cells = Cells::new(w, h);
    let mut boxes = padded.clone();
    let mut over = vec![false; n];
    // Where the steps without the pull start: the last [`SETTLE`] of the counted ones, or as soon
    // as the labels stop moving while some still overlap (pushed and pulled as hard, they would
    // stay so), or [`STALL`] steps go by without fewer of them overlapping than ever before.
    let mut settle_from = steps.saturating_sub(SETTLE);
    let (mut fewest, mut fewest_at) = (usize::MAX, 0u32);
    for step in 0u32.. {
        if step >= steps || step >= settle_from.saturating_add(SETTLE) {
            break;
        }
        // A frame asked to stop (gone out of date on screen, or an export cancelled) keeps none
        // moved: its caller keeps them where they were placed one at a time.
        if step % STOP_EVERY == 0 && (rustgis_data::progress::check().is_err() || crate::cancel::requested()) {
            return (vec![None; n], Ended::Asked);
        }
        let settling = step >= settle_from;
        for &i in &active {
            boxes[i] = moved(&padded[i], at[i]);
            forces[i] = [0.0; 2];
            over[i] = false;
        }
        // The pairs that overlap, met in the cells they share (in a fixed order: the cells as
        // first filled, then the labels' places in the list), each once: in the cell where they
        // start to overlap.
        cells.fill(&active, &boxes);
        'pairs: for c in &cells.touched {
            let Some(cell) = cells.cells.get(*c) else { continue };
            for (k, &i) in cell.iter().enumerate() {
                for &j in &cell[k + 1..] {
                    if pairs_left == 0 {
                        break 'pairs;
                    }
                    pairs_left -= 1;
                    if !overlaps(&boxes[i], &boxes[j]) || cells.index(boxes[i][0].max(boxes[j][0]), boxes[i][1].max(boxes[j][1])) != *c {
                        continue;
                    }
                    // The heavier moves less: each takes the other's share of the push.
                    let (wi, wj) = (f32::from(movers[i].weight) + 1.0, f32::from(movers[j].weight) + 1.0);
                    let (pi, pj) = (
                        push(&boxes[i], &boxes[j], movers[i].repel.direction, i > j),
                        push(&boxes[j], &boxes[i], movers[j].repel.direction, j > i),
                    );
                    forces[i] = [forces[i][0] + pi[0] * wj / (wi + wj), forces[i][1] + pi[1] * wj / (wi + wj)];
                    forces[j] = [forces[j][0] + pj[0] * wi / (wi + wj), forces[j][1] + pj[1] * wi / (wi + wj)];
                    (over[i], over[j]) = (true, true);
                }
            }
        }
        let mut crowded = 0usize;
        for &i in &active {
            if pairs_left == 0 {
                break;
            }
            let m = &movers[i];
            let b = boxes[i];
            let mut f = forces[i];
            let mut over = over[i];
            let mut add = |p: [f32; 2], share: f32| {
                f[0] += p[0] * share;
                f[1] += p[1] * share;
            };
            hits.clear();
            let looked = fixed(i, &b, m.repel.point_padding, pairs_left, &mut hits);
            pairs_left = pairs_left.saturating_sub(looked);
            for o in &hits {
                over = true;
                add(push(&b, o, m.repel.direction, true), 1.0);
            }
            if let Some(own) = m.own {
                let t = moved(&m.text, at[i]);
                if overlaps(&t, &own) {
                    over = true;
                    add(push(&t, &own, m.repel.direction, true), 1.0);
                }
            }
            // Inside the view, where it fits.
            let mut inside = |lo: f32, hi: f32, size: f32, k: usize| {
                if hi - lo <= size {
                    if lo < 0.0 {
                        f[k] -= lo;
                    } else if hi > size {
                        f[k] -= hi - size;
                    }
                }
            };
            inside(b[0], b[2], w, 0);
            inside(b[1], b[3], h, 1);
            crowded += usize::from(over);
            // (Pulled but in the last [`SETTLE`] of its own class's steps.)
            if !over && !settling && step.saturating_add(SETTLE) < m.repel.max_iterations {
                f[0] -= at[i][0] * PULL;
                f[1] -= at[i][1] * PULL;
            }
            forces[i] = f;
        }
        let still = velocity.iter().all(|v| v[0].abs() + v[1].abs() < 0.01);
        if (crowded == 0 && (settling || still)) || pairs_left == 0 {
            break;
        }
        if crowded < fewest {
            (fewest, fewest_at) = (crowded, step);
        }
        if crowded > 0 && !settling && ((still && step > 0) || step - fewest_at >= STALL) {
            settle_from = step + 1;
        } else if crowded > 0 && settling && still && step > 0 {
            break;
        }
        for &i in &active {
            if step >= movers[i].repel.max_iterations {
                velocity[i] = [0.0; 2];
                continue;
            }
            let f = forces[i];
            let mut v = [velocity[i][0] * DECAY + f[0] * PUSH, velocity[i][1] * DECAY + f[1] * PUSH];
            match movers[i].repel.direction {
                RepelDirection::X => v[1] = 0.0,
                RepelDirection::Y => v[0] = 0.0,
                RepelDirection::Both => {}
            }
            let speed = (v[0] * v[0] + v[1] * v[1]).sqrt();
            if speed > MOST_STEP {
                v = [v[0] / speed * MOST_STEP, v[1] / speed * MOST_STEP];
            }
            if !(v[0].is_finite() && v[1].is_finite()) {
                v = [0.0; 2];
            }
            velocity[i] = v;
            at[i] = [at[i][0] + v[0], at[i][1] + v[1]];
        }
    }
    // Kept in order: each where some of it is in the view and it meets none kept before it,
    // nothing fixed and not its own point (the room round the boxes a little short, as the steps
    // leave it). (Its looks have a bound of their own, as many as the steps': one past it keeps
    // none moved, as a check not finished can't say one is clear.)
    let mut kept: Vec<[f32; 4]> = Vec::new();
    let mut looks_left = MOST_PAIRS;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if dropped[i] {
            out.push(None);
            continue;
        }
        let m = &movers[i];
        let slack = m.repel.box_padding / 2.0 - TOLERANCE;
        let b = moved(&grown(&m.text, slack), at[i]);
        hits.clear();
        let looked = fixed(i, &b, (m.repel.point_padding - TOLERANCE).max(0.0), looks_left, &mut hits);
        if looked > looks_left {
            return (vec![None; n], Ended::Bound(dropped.iter().map(|d| !d).collect()));
        }
        looks_left -= looked;
        let text = moved(&m.text, at[i]);
        let own = m.own.is_some_and(|own| overlaps(&grown(&text, -TOLERANCE), &own));
        let out_of_view = !overlaps(&text, &[0.0, 0.0, w, h]);
        if out_of_view || !hits.is_empty() || own || kept.iter().any(|k| overlaps(&b, k)) {
            out.push(None);
            continue;
        }
        kept.push(b);
        out.push(Some(at[i]));
    }
    // (The steps stop as soon as their bound is spent, the step under way left unapplied.)
    let ended = if pairs_left == 0 { Ended::Bound(dropped.iter().map(|d| !d).collect()) } else { Ended::Ran };
    (out, ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mover(text: [f32; 4]) -> Mover {
        Mover { text, weight: 5, own: None, repel: LabelRepel::default() }
    }

    fn none(_: usize, _: &[f32; 4], _: f32, _: u64, _: &mut Vec<[f32; 4]>) -> u64 {
        0
    }

    /// Two labels on top of each other move apart, each a little, both kept.
    #[test]
    fn two_labels_on_top_of_each_other_move_apart() {
        let movers = [mover([100.0, 100.0, 160.0, 112.0]), mover([110.0, 104.0, 170.0, 116.0])];
        let out = repel(&movers, &none, 400.0, 300.0).0;
        let [Some(a), Some(b)] = out[..] else { panic!("both kept: {out:?}") };
        let (ta, tb) = (moved(&movers[0].text, a), moved(&movers[1].text, b));
        assert!(!overlaps(&ta, &tb), "{ta:?} {tb:?}");
        // Pushed up and down, the way they overlap least.
        assert!(a[1] < 0.0 && b[1] > 0.0, "{a:?} {b:?}");
        assert!(a[1].abs() < 12.0 && b[1].abs() < 12.0, "a few points each: {a:?} {b:?}");
    }

    /// A label clear of everything stays where it starts.
    #[test]
    fn a_free_label_stays() {
        let out = repel(&[mover([10.0, 10.0, 50.0, 20.0]), mover([200.0, 10.0, 240.0, 20.0])], &none, 400.0, 300.0).0;
        assert_eq!(out, [Some([0.0, 0.0]), Some([0.0, 0.0])]);
    }

    /// The heavier of two moves less.
    #[test]
    fn the_heavier_moves_less() {
        let heavy = Mover { weight: 9, ..mover([100.0, 100.0, 160.0, 112.0]) };
        let out = repel(&[heavy, mover([100.0, 106.0, 160.0, 118.0])], &none, 400.0, 300.0).0;
        let [Some(a), Some(b)] = out[..] else { panic!("{out:?}") };
        assert!(a[1].abs() < b[1].abs(), "{a:?} {b:?}");
    }

    /// Across only: labels move along x, never up or down.
    #[test]
    fn a_direction_holds_labels_to_one_axis() {
        let x = LabelRepel { direction: RepelDirection::X, ..LabelRepel::default() };
        let movers = [Mover { repel: x, ..mover([100.0, 100.0, 160.0, 112.0]) }, Mover { repel: x, ..mover([110.0, 100.0, 170.0, 112.0]) }];
        let out = repel(&movers, &none, 400.0, 300.0).0;
        assert!(out.iter().all(|o| o.is_some_and(|[_, dy]| dy == 0.0)), "{out:?}");
        let [Some(a), Some(b)] = out[..] else { panic!("{out:?}") };
        assert!(!overlaps(&moved(&movers[0].text, a), &moved(&movers[1].text, b)));
    }

    /// Something fixed takes no share: the label moves off it all the way, and a label it
    /// covers where it can't move off is left out.
    #[test]
    fn a_fixed_box_pushes_and_never_moves() {
        let wall = [0.0, 0.0, 400.0, 100.0];
        let fixed = move |_: usize, b: &[f32; 4], _: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            if overlaps(b, &wall) {
                out.push(wall);
            }
            1
        };
        let out = repel(&[mover([100.0, 90.0, 160.0, 102.0])], &fixed, 400.0, 300.0).0;
        let [Some(a)] = out[..] else { panic!("{out:?}") };
        assert!(90.0 + a[1] >= 100.0, "below the wall: {a:?}");
        // Held across, it can't get off.
        let y = LabelRepel { direction: RepelDirection::X, ..LabelRepel::default() };
        let out = repel(&[Mover { repel: y, ..mover([100.0, 90.0, 160.0, 102.0]) }], &fixed, 400.0, 300.0).0;
        assert_eq!(out, [None]);
    }

    /// A class's most steps holds its labels, the steps without the pull among them: one step
    /// isn't enough to get off a wall, so the label is left out, where the default's are.
    #[test]
    fn a_label_moves_no_more_steps_than_its_class_takes() {
        let wall = [0.0, 0.0, 400.0, 100.0];
        let fixed = move |_: usize, b: &[f32; 4], _: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            if overlaps(b, &wall) {
                out.push(wall);
            }
            1
        };
        let one = LabelRepel { max_iterations: 1, ..LabelRepel::default() };
        assert_eq!(repel(&[Mover { repel: one, ..mover([100.0, 88.0, 160.0, 100.0]) }], &fixed, 400.0, 300.0).0, [None]);
        assert!(repel(&[mover([100.0, 88.0, 160.0, 100.0])], &fixed, 400.0, 300.0).0[0].is_some());
    }

    /// A class of few steps, all of them without the pull, still moves its labels apart: the
    /// first step isn't taken for one where they have stopped.
    #[test]
    fn a_class_of_few_steps_still_moves_its_labels() {
        let few = LabelRepel { max_iterations: 60, ..LabelRepel::default() };
        let movers =
            [Mover { repel: few, ..mover([100.0, 100.0, 160.0, 112.0]) }, Mover { repel: few, ..mover([110.0, 104.0, 170.0, 116.0]) }];
        let (out, ended) = repel(&movers, &none, 400.0, 300.0);
        assert_eq!(ended, Ended::Ran);
        let [Some(a), Some(b)] = out[..] else { panic!("{out:?}") };
        assert!(!overlaps(&moved(&movers[0].text, a), &moved(&movers[1].text, b)));
    }

    /// The boxes the steps look at count against their bound: told it may look at no more than
    /// what's left, a look past it stops the steps before they move anything.
    #[test]
    fn looking_past_the_bound_stops_the_steps() {
        // (Only the steps' looks go past it: those before and after them have the whole bound.)
        let most_given = std::cell::Cell::new(u64::MAX);
        let fixed = |_: usize, _: &[f32; 4], _: f32, most: u64, _: &mut Vec<[f32; 4]>| {
            most_given.set(most_given.get().min(most));
            if most < MOST_PAIRS { most.saturating_add(1) } else { 0 }
        };
        let movers = [mover([100.0, 100.0, 160.0, 112.0]), mover([110.0, 104.0, 170.0, 116.0])];
        assert_eq!(repel(&movers, &fixed, 400.0, 300.0), (vec![Some([0.0, 0.0]), None], Ended::Bound(vec![true; 2])));
        assert!(most_given.get() < MOST_PAIRS, "{}", most_given.get());
    }

    /// The labels the spent bound may have kept from moving apart leave out one crowded by more
    /// than its `max_overlaps` where it started: it was never moved.
    #[test]
    fn the_bound_spent_leaves_out_those_crowded_where_they_start() {
        let fixed = |_: usize, _: &[f32; 4], _: f32, most: u64, _: &mut Vec<[f32; 4]>| {
            if most < MOST_PAIRS { most.saturating_add(1) } else { 0 }
        };
        let alone = LabelRepel { max_overlaps: Some(0), ..LabelRepel::default() };
        let movers = [
            mover([100.0, 100.0, 160.0, 112.0]),
            mover([110.0, 104.0, 170.0, 116.0]),
            Mover { repel: alone, ..mover([90.0, 96.0, 150.0, 108.0]) },
        ];
        let (_, ended) = repel(&movers, &fixed, 400.0, 300.0);
        assert_eq!(ended, Ended::Bound(vec![true, true, false]));
    }

    /// A look that can't finish within its bound, before the steps or after them, keeps none
    /// moved: those placed one at a time stay.
    #[test]
    fn a_look_that_cant_finish_keeps_none_moved() {
        let movers = |max_overlaps| {
            let r = LabelRepel { max_overlaps, ..LabelRepel::default() };
            [Mover { repel: r, ..mover([100.0, 100.0, 160.0, 112.0]) }, Mover { repel: r, ..mover([300.0, 100.0, 360.0, 112.0]) }]
        };
        // One look past its bound: the first before the steps, or (with no most overlaps) the
        // first after them, the two apart taking one step of a look each.
        for (max_overlaps, past) in [(Some(10), 1), (None, 3)] {
            let looks = std::cell::Cell::new(0);
            let fixed = |_: usize, _: &[f32; 4], _: f32, most: u64, _: &mut Vec<[f32; 4]>| {
                looks.set(looks.get() + 1);
                if looks.get() == past { most.saturating_add(1) } else { 0 }
            };
            assert_eq!(
                repel(&movers(max_overlaps), &fixed, 400.0, 300.0),
                (vec![None, None], Ended::Bound(vec![true; 2])),
                "{max_overlaps:?}"
            );
        }
        // A look that ends at its bound has finished.
        let fixed = |_: usize, _: &[f32; 4], _: f32, most: u64, _: &mut Vec<[f32; 4]>| most;
        assert_eq!(repel(&movers(None), &fixed, 400.0, 300.0).0[0], Some([0.0, 0.0]));
    }

    /// A label of a class of few steps moved with others of more takes the last of its own steps
    /// without the pull: off a wall, it stays off.
    #[test]
    fn a_label_settles_in_its_own_class_steps() {
        let wall = [0.0, 0.0, 400.0, 100.0];
        let fixed = move |_: usize, b: &[f32; 4], _: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            if overlaps(b, &wall) {
                out.push(wall);
            }
            1
        };
        let few = LabelRepel { max_iterations: 20, ..LabelRepel::default() };
        let many = LabelRepel { max_iterations: 2000, ..LabelRepel::default() };
        let movers =
            [Mover { repel: few, ..mover([100.0, 88.0, 160.0, 100.0]) }, Mover { repel: many, ..mover([100.0, 250.0, 160.0, 262.0]) }];
        let out = repel(&movers, &fixed, 400.0, 300.0).0;
        assert!(out[0].is_some_and(|[_, dy]| 88.0 + dy >= 100.0), "{out:?}");
    }

    /// A label that ends with none of it in the view is left out, for its caller to keep where
    /// it was placed.
    #[test]
    fn a_label_out_of_the_view_is_left_out() {
        let y = LabelRepel { direction: RepelDirection::Y, ..LabelRepel::default() };
        let out = repel(&[Mover { repel: y, ..mover([450.0, 100.0, 510.0, 112.0]) }], &none, 400.0, 300.0).0;
        assert_eq!(out, [None]);
        assert!(repel(&[Mover { repel: y, ..mover([350.0, 100.0, 410.0, 112.0]) }], &none, 400.0, 300.0).0[0].is_some());
    }

    /// A label crowded by more than its most overlaps where it starts is left out, and takes no
    /// room: the others are placed as if it weren't there.
    #[test]
    fn a_label_crowded_by_too_many_is_left_out() {
        let few = LabelRepel { max_overlaps: Some(1), ..LabelRepel::default() };
        let movers: Vec<Mover> =
            (0..3).map(|i| Mover { repel: few, ..mover([100.0 + i as f32 * 4.0, 100.0, 160.0 + i as f32 * 4.0, 112.0]) }).collect();
        let out = repel(&movers, &none, 400.0, 300.0).0;
        assert_eq!(out.iter().filter(|o| o.is_none()).count(), 3, "each overlaps two: {out:?}");
        let all = LabelRepel { max_overlaps: None, ..few };
        let movers: Vec<Mover> = movers.into_iter().map(|m| Mover { repel: all, ..m }).collect();
        assert!(repel(&movers, &none, 400.0, 300.0).0.iter().all(Option::is_some));
    }

    /// A frame asked to stop moves none: they stay where they were placed one at a time.
    #[test]
    fn a_frame_asked_to_stop_moves_none() {
        let movers = [mover([100.0, 100.0, 160.0, 112.0]), mover([110.0, 104.0, 170.0, 116.0])];
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let _stop = crate::cancel::install(flag);
        assert_eq!(repel(&movers, &none, 400.0, 300.0).0, [None, None]);
    }

    /// Labels piled on one spot with no most overlaps end: some kept, none over another, the same
    /// every time, however many steps they may take.
    #[test]
    fn a_pile_on_one_spot_ends_apart() {
        let repel = LabelRepel { max_overlaps: None, max_iterations: 10_000, ..LabelRepel::default() };
        let movers: Vec<Mover> = (0..120).map(|_| Mover { repel, ..mover([200.0, 150.0, 260.0, 162.0]) }).collect();
        let out = repel_all(&movers);
        let kept: Vec<[f32; 4]> = movers.iter().zip(&out).filter_map(|(m, by)| by.map(|by| moved(&m.text, by))).collect();
        assert!(kept.len() > 1, "{}", kept.len());
        for (i, a) in kept.iter().enumerate() {
            assert!(kept.iter().skip(i + 1).all(|b| !overlaps(a, b)));
        }
        assert_eq!(out, repel_all(&movers));
    }

    fn repel_all(movers: &[Mover]) -> Vec<Option<[f32; 2]>> {
        repel(movers, &none, 400.0, 300.0).0
    }

    /// The same labels always end in the same places.
    #[test]
    fn the_same_labels_end_in_the_same_places() {
        let all = LabelRepel { max_overlaps: None, ..LabelRepel::default() };
        let movers: Vec<Mover> = (0..12)
            .map(|i| Mover {
                repel: all,
                ..mover([
                    100.0 + (i % 4) as f32 * 9.0,
                    100.0 + (i / 4) as f32 * 5.0,
                    170.0 + (i % 4) as f32 * 9.0,
                    112.0 + (i / 4) as f32 * 5.0,
                ])
            })
            .collect();
        let a = repel(&movers, &none, 400.0, 300.0).0;
        assert!(a.iter().all(Option::is_some), "{a:?}");
        assert_eq!(a, repel(&movers, &none, 400.0, 300.0).0);
    }
}
