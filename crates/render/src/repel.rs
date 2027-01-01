//! Repel (#4528): a class's crowded labels moved apart together, as R's ggrepel moves a plot's.
//!
//! Each label starts where its class puts it and is moved in steps: one that overlaps another
//! label, a point or an obstacle is pushed off it, as far as they overlap (a pair of labels share
//! the push, the heavier moving less); one that overlaps nothing is pulled back towards where it
//! started. The line back to a label's feature takes room too: where it crosses another label's
//! text, the two are pushed apart, and two labels whose lines cross swap sides. A name may break
//! into lines where that puts it nearer its feature or clear of others. A last few steps
//! without the pull clear what overlaps still. Nothing is drawn at random and nothing depends on
//! the time taken: the steps are counted, the labels taken in a fixed order, so the same labels in
//! the same view always end in the same places.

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
    /// Its text's box where it starts as its line ends at it and as other labels' lines keep off
    /// it, without its class's clearance.
    pub(crate) edges: [f32; 4],
    /// Where its line starts: its feature.
    pub(crate) feature: [f32; 2],
    /// The longest line not drawn (points).
    pub(crate) short: f32,
    pub(crate) repel: LabelRepel,
    /// The forms it may take (#4528), as built first and then broken into more lines each: none
    /// for a text that isn't broken. Its `text` and `edges` are those of the one it has.
    pub(crate) shapes: Vec<Shape>,
    /// Its line starts at a dot, which the others keep off: its feature is a polygon (#4825).
    pub(crate) dot: bool,
    /// Its polygon on the screen: no line is drawn from a name mostly over it.
    pub(crate) ground: Option<std::sync::Arc<crate::label_line::Ground>>,
    /// Its name is underlined where its line doesn't come from above (#4825): how much farther down
    /// than its `edges` that underline reaches.
    pub(crate) under: Option<f32>,
}

/// A label's text in one of its forms, at the place that form takes where the label starts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    /// The lines it is broken into; 0 as built.
    pub(crate) lines: u8,
    /// Its boxes, as a mover's `text` and `edges`.
    pub(crate) text: [f32; 4],
    pub(crate) edges: [f32; 4],
}

/// Where a label ends: its offset from where it starts in the form it ends in, and that form's
/// lines (0 as built).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Spot {
    pub(crate) by: [f32; 2],
    pub(crate) lines: u8,
    /// The ways its line may go there, where one is drawn ([`Mover::lines`]): the first is clear of
    /// the texts, as is the second, the same one where only one is.
    pub(crate) routes: Option<[Line; 2]>,
}

impl Shape {
    /// The offsets that put it at each of the eight places round `feature`, as far from it as it is
    /// where it starts; along one axis alone, those it has at the height, or the side, it starts at.
    /// None is nearer it. (None of rounding alone: its own place is one of them.)
    fn around(&self, feature: [f32; 2], direction: RepelDirection) -> impl Iterator<Item = [f32; 2]> + use<> {
        let e = self.edges;
        let off = gap(&e, feature);
        let along = move |k: usize| {
            let half = (e[k + 2] - e[k]) / 2.0;
            [0.0, -off - half, off + half].map(|d| feature[k] + d - e[k] - half)
        };
        let ((xs, nx), (ys, ny)) = match direction {
            RepelDirection::Both => ((along(0), 3), (along(1), 3)),
            RepelDirection::X => ((along(0), 3), ([0.0; 3], 1)),
            RepelDirection::Y => (([0.0; 3], 1), (along(1), 3)),
        };
        ys.into_iter()
            .take(ny)
            .flat_map(move |y| xs.into_iter().take(nx).map(move |x| [x, y].map(|d: f32| if d.abs() < 0.01 { 0.0 } else { d })))
            // (The first of both axes' has its middle on the feature.)
            .skip(usize::from(direction == RepelDirection::Both))
            .filter(move |&by| gap(&moved(&e, by), feature) > off - 0.01)
    }
}

impl Mover {
    /// Puts it in the form with `lines` lines, if it has that one.
    pub(crate) fn take(&mut self, lines: u8) {
        if let Some(s) = self.shapes.iter().find(|s| s.lines == lines) {
            (self.text, self.edges) = (s.text, s.edges);
        }
    }

    /// Where its line meets its name's underline with its `edges` there, if it has one to meet.
    fn underline(&self, edges: &[f32; 4]) -> Option<[f32; 2]> {
        let pad = rustgis_map::symbology::DEFAULT_LABEL_CLEARANCE;
        crate::label_line::meets_underline(&[edges[0] + pad, edges[1], edges[2] - pad, edges[3] + self.under?], self.feature)
    }

    /// The room its box `b`, its `text` or its `edges`, takes once moved by `by`: down to its
    /// underline too where its line is drawn (`lined`) to it.
    pub(crate) fn taken(&self, b: &[f32; 4], by: [f32; 2], lined: bool) -> [f32; 4] {
        let mut out = moved(b, by);
        if let Some(under) = self.under.filter(|_| lined && self.underline(&moved(&self.edges, by)).is_some()) {
            out[3] = out[3].max(self.edges[3] + by[1] + under);
        }
        out
    }

    /// Where its line goes first with its `edges` there: to its name's underline, else towards the
    /// middle of its text.
    fn first_line(&self, edges: &[f32; 4]) -> Line {
        self.underline(edges)
            .map_or_else(|| crate::label_line::to_box(edges, self.feature), |[x, y]| [self.feature[0], self.feature[1], x, y])
    }

    /// Its line once moved by `by`, where one is drawn, from its feature towards the middle of its
    /// text (or to its underline) and, for where that crosses another's, to its text's nearest edge: not for a label where
    /// it starts, nor one no farther than [`short`](Self::short) or mostly over its own polygon.
    pub(crate) fn lines(&self, by: [f32; 2]) -> Option<[Line; 2]> {
        let edges = moved(&self.edges, by);
        let near = self.near_line(by)?;
        let needed = !self.ground.as_ref().is_some_and(|g| g.holds_half(&[edges]));
        needed.then(|| [self.first_line(&edges), near])
    }

    /// The first of its [`lines`](Self::lines) for a step, how much of it is over its polygon taken
    /// from `seen` (where that was last worked out, and whether it was half) until it has moved a
    /// point from there, or once the `looks` left for it are spent.
    fn step_line(&self, by: [f32; 2], seen: &mut Option<([f32; 2], bool)>, looks: &mut u64) -> Option<Line> {
        self.near_line(by)?;
        let edges = moved(&self.edges, by);
        if let Some(g) = &self.ground
            && *looks > 0
            && !seen.is_some_and(|(at, _)| (at[0] - by[0]).hypot(at[1] - by[1]) <= 1.0)
        {
            *looks = looks.saturating_sub(g.looks(&edges));
            *seen = Some((by, g.holds_half(&[edges])));
        }
        let over = seen.is_some_and(|(_, over)| over);
        (!over).then(|| self.first_line(&edges))
    }

    /// The second of its [`lines`](Self::lines), over its own polygon or not.
    fn near_line(&self, by: [f32; 2]) -> Option<Line> {
        if by == [0.0; 2] {
            return None;
        }
        crate::callout_line(&[moved(&self.edges, by)], self.feature).filter(|l| (l[2] - l[0]).hypot(l[3] - l[1]) > self.short)
    }

    /// The box this one keeps off round the dot another's line starts at, short of the room it
    /// keeps off points by `less`.
    fn off_dot(&self, dot: [f32; 2], less: f32) -> [f32; 4] {
        crate::label_line::dot_box(dot, (self.repel.point_padding - less).max(0.0))
    }
}

/// A line from a label's feature (x, y) to its text's edge (x, y).
pub(crate) type Line = [f32; 4];

/// What a mover keeps off besides the others moved: the caller's labels already placed, its
/// obstacles and the points other than the mover's own. Given a mover (by its place in the list),
/// a box of it, the room it keeps off points and the most boxes it may look at, it adds the boxes
/// that box meets to the list, and says how many boxes it looked at to find them (more than the
/// most when it stopped short, the boxes it adds then not all there are).
pub(crate) type Fixed<'a> = dyn Fn(usize, &[f32; 4], f32, u64, &mut Vec<[f32; 4]>) -> u64 + 'a;

/// The text of the labels already placed that a box meets, for the lines to keep off, told as
/// [`Fixed`] tells its boxes.
pub(crate) type Texts<'a> = dyn Fn(&[f32; 4], u64, &mut Vec<[f32; 4]>) -> u64 + 'a;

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
/// The most places of the labels' own polygons the steps go through to see which names are over them:
/// past it, each is taken to be as it was last found.
const MOST_OUTLINE: u64 = 10_000_000;
/// How many steps go between looks at whether the frame was asked to stop.
const STOP_EVERY: u32 = 32;
/// What a label may still overlap at the end and be kept (points): the room the steps leave
/// round the boxes, so a label resting against another isn't left out.
pub(crate) const TOLERANCE: f32 = 0.5;
/// How far into another text's box a line may still reach at the end (points): that box has the
/// room every label keeps round its letters, so the line is clear of them.
const LINE_TOLERANCE: f32 = 1.0;
/// How many steps go between looks for labels whose lines cross, to swap their sides.
const SWAP_EVERY: u32 = 10;
/// The least two labels must come nearer their features by, together, for the two to swap sides
/// (points), so a swap is never taken back by the next.
const SWAP_GAIN: f32 = 1.0;
/// How many times as many swaps as labels the steps make at the most, all together.
const SWAPS_EACH: usize = 4;
/// How many steps go between looks at whether a label is better in another of its forms.
const FORM_EVERY: u32 = 10;
/// How far from its feature a label would rather be than take one more line (points).
const LINE_COST: f32 = 2.0;
/// How far from its feature a label would rather be than overlap another by a point (points).
const OVERLAP_COST: f32 = 4.0;
/// The least another form must cost less than a label's own for it to be taken (points), so a
/// change is never taken back for what is as good: less than [`LINE_COST`], for a name to take one
/// line again where that is as near.
const FORM_GAIN: f32 = 1.5;
/// How many times a label changes its form at the most: into lines and back.
const FORMS_EACH: u8 = 2;
/// The bound on the work of choosing forms, apart from the steps' own: once spent, the labels keep
/// the forms they have and the steps go on.
const MOST_FORM_PAIRS: u64 = MOST_PAIRS / 4;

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

impl Cells {
    /// The labels in the cells `b` meets, each once, in their order; and how many entries were
    /// looked at for them.
    fn near(&self, b: &[f32; 4], out: &mut Vec<usize>) -> u64 {
        out.clear();
        let mut looked = 0;
        for row in self.at(b[1], self.rows)..=self.at(b[3], self.rows) {
            for col in self.at(b[0], self.cols)..=self.at(b[2], self.cols) {
                looked += 1;
                out.extend(self.cells.get(row * self.cols + col).into_iter().flatten());
            }
        }
        looked += out.len() as u64;
        out.sort_unstable();
        out.dedup();
        looked
    }

    /// The cells a line passes through, row by row (the parts past the view in the cells at its
    /// edge, as labels past it are): at most a row and a column more than the view has, together.
    fn along(&self, line: &Line, out: &mut Vec<usize>) {
        out.clear();
        let (y0, y1) = (line[1].min(line[3]), line[1].max(line[3]));
        let (first, last) = (self.at(y0, self.rows), self.at(y1, self.rows));
        // Where the line is at a height.
        let x_at = |y: f32| {
            let t = if y1 - y0 < 1e-6 { 0.0 } else { ((y - line[1]) / (line[3] - line[1])).clamp(0.0, 1.0) };
            line[0] + (line[2] - line[0]) * t
        };
        for row in first..=last {
            let (a, b) = if first == last {
                (line[0], line[2])
            } else {
                let from = if row == first { y0 } else { row as f32 * self.side };
                let to = if row == last { y1 } else { (row + 1) as f32 * self.side };
                (x_at(from), x_at(to))
            };
            for col in self.at(a.min(b), self.cols)..=self.at(a.max(b), self.cols) {
                out.push(row * self.cols + col);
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

pub(crate) fn overlaps(a: &[f32; 4], b: &[f32; 4]) -> bool {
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

/// Whether a line passes through a box (one that only touches its edge doesn't).
pub(crate) fn crosses(line: &Line, b: &[f32; 4]) -> bool {
    let d = [line[2] - line[0], line[3] - line[1]];
    let (mut from, mut to) = (0.0f32, 1.0f32);
    for k in 0..2 {
        if d[k].abs() < 1e-6 {
            if line[k] <= b[k] || line[k] >= b[k + 2] {
                return false;
            }
            continue;
        }
        let (a, z) = ((b[k] - line[k]) / d[k], (b[k + 2] - line[k]) / d[k]);
        from = from.max(a.min(z));
        to = to.min(a.max(z));
    }
    from < to
}

/// Whether a line is drawn through a text it could keep off, past the room round its letters
/// ([`LINE_TOLERANCE`]): a text over its own feature, where it starts, it always passes under.
pub(crate) fn runs_through(line: &Line, text: &[f32; 4]) -> bool {
    !holds(&grown(text, -LINE_TOLERANCE), line[0], line[1]) && runs_over(line, text)
}

/// [`runs_through`] for a line that starts at no feature, as an underline: also one that starts in
/// the text.
pub(crate) fn runs_over(line: &Line, text: &[f32; 4]) -> bool {
    crosses(line, &grown(text, -LINE_TOLERANCE))
}

/// Whether the steps push a line off a text: one it runs through, or through whose room it passes
/// (but for a line that starts in it).
fn pushes_line(line: &Line, text: &[f32; 4]) -> bool {
    runs_through(line, text) || (!holds(text, line[0], line[1]) && crosses(line, text))
}

fn holds(b: &[f32; 4], x: f32, y: f32) -> bool {
    b[0] < x && x < b[2] && b[1] < y && y < b[3]
}

/// Whether two lines cross (not ones that only touch, as two from the same feature do).
pub(crate) fn lines_cross(a: &Line, b: &Line) -> bool {
    let side = |l: &Line, x: f32, y: f32| (l[2] - l[0]) * (y - l[1]) - (l[3] - l[1]) * (x - l[0]);
    side(a, b[0], b[1]) * side(a, b[2], b[3]) < 0.0 && side(b, a[0], a[1]) * side(b, a[2], a[3]) < 0.0
}

/// The step that moves a text's box off a line through it: square to the line, the way its
/// centre lies (`after`: which way when the line passes through its centre), as far as it takes
/// to clear it; along the one axis `direction` allows, if it allows one (none where the line runs
/// along that axis).
fn push_off_line(b: &[f32; 4], line: &Line, direction: RepelDirection, after: bool) -> [f32; 2] {
    let (dx, dy) = (line[2] - line[0], line[3] - line[1]);
    let len = dx.hypot(dy);
    if len < 1e-3 || !len.is_finite() {
        return [0.0; 2];
    }
    let (nx, ny) = (-dy / len, dx / len);
    let (hw, hh) = ((b[2] - b[0]) / 2.0, (b[3] - b[1]) / 2.0);
    let off = (b[0] + hw - line[0]) * nx + (b[1] + hh - line[1]) * ny;
    let depth = (hw * nx.abs() + hh * ny.abs() - off.abs()).max(0.0);
    let side = if off > 0.0 || (off == 0.0 && after) { depth } else { -depth };
    match direction {
        RepelDirection::X if nx.abs() > 0.1 => [side / nx, 0.0],
        RepelDirection::Y if ny.abs() > 0.1 => [0.0, side / ny],
        RepelDirection::X | RepelDirection::Y => [0.0; 2],
        RepelDirection::Both => [side * nx, side * ny],
    }
}

/// The box a line's ends are corners of.
pub(crate) fn extent(l: &Line) -> [f32; 4] {
    [l[0].min(l[2]), l[1].min(l[3]), l[0].max(l[2]), l[1].max(l[3])]
}

/// The swaps of labels whose lines cross: how many are left, and the cells the lines are met in.
struct Swaps {
    left: usize,
    cells: Cells,
}

impl Swaps {
    /// Swaps the places of each two of `active` whose lines cross, where that brings them nearer
    /// their features, together (as it does but along one axis): the first such pair of each label,
    /// in order. Whether any were.
    fn swap(
        &mut self,
        movers: &[Mover],
        active: &[usize],
        lines: &[Option<Line>],
        step: u32,
        at: &mut [[f32; 2]],
        pairs_left: &mut u64,
    ) -> bool {
        for c in self.cells.touched.drain(..) {
            if let Some(cell) = self.cells.cells.get_mut(c) {
                cell.clear();
            }
        }
        // (Made together at the end, or none where the bound on the work comes first.)
        let mut trades = Vec::new();
        let mut done = vec![false; movers.len()];
        let mut path = Vec::new();
        // A label near the end of its own class's steps stays: it could no longer clear what it
        // would overlap in its new place.
        let late = |k: usize| step.saturating_add(SETTLE / 2) >= movers[k].repel.max_iterations;
        for &i in active {
            let Some(a) = &lines[i] else { continue };
            if late(i) {
                continue;
            }
            self.cells.along(a, &mut path);
            for &c in &path {
                let Some(cell) = self.cells.cells.get_mut(c) else { continue };
                *pairs_left = pairs_left.saturating_sub(1 + cell.len() as u64);
                if *pairs_left == 0 {
                    return false;
                }
                for &j in cell.iter() {
                    if self.left == 0 || done[i] || done[j] || !lines[j].as_ref().is_some_and(|b| lines_cross(a, b)) {
                        continue;
                    }
                    let centre = |k: usize| {
                        let b = moved(&movers[k].text, at[k]);
                        [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0]
                    };
                    let (ci, cj) = (centre(i), centre(j));
                    let far = |k: usize, [x, y]: [f32; 2]| (x - movers[k].feature[0]).hypot(y - movers[k].feature[1]);
                    let to = |k: usize, [dx, dy]: [f32; 2]| match movers[k].repel.direction {
                        RepelDirection::X => [at[k][0] + dx, at[k][1]],
                        RepelDirection::Y => [at[k][0], at[k][1] + dy],
                        RepelDirection::Both => [at[k][0] + dx, at[k][1] + dy],
                    };
                    let (ni, nj) = (to(i, [cj[0] - ci[0], cj[1] - ci[1]]), to(j, [ci[0] - cj[0], ci[1] - cj[1]]));
                    // (Where each ends: the other's place, or as near it as its axis allows.)
                    let end = |k: usize, c: [f32; 2], n: [f32; 2]| [c[0] + n[0] - at[k][0], c[1] + n[1] - at[k][1]];
                    let then = far(i, end(i, ci, ni)) + far(j, end(j, cj, nj));
                    if then + SWAP_GAIN < far(i, ci) + far(j, cj) {
                        trades.extend([(i, ni), (j, nj)]);
                        (done[i], done[j]) = (true, true);
                        self.left -= 1;
                    }
                }
                if cell.is_empty() {
                    self.cells.touched.push(c);
                }
                cell.push(i);
            }
        }
        for &(k, by) in &trades {
            at[k] = by;
        }
        !trades.is_empty()
    }
}

/// How far a text's box ends from its feature.
fn gap(edges: &[f32; 4], [x, y]: [f32; 2]) -> f32 {
    (x - x.clamp(edges[0], edges[2])).hypot(y - y.clamp(edges[1], edges[3]))
}

/// How far two boxes must move to part, the shorter way: 0 where they don't overlap.
fn depth(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    (a[2].min(b[2]) - a[0].max(b[0])).min(a[3].min(b[3]) - a[1].max(b[1])).max(0.0)
}

/// The changes of form of labels that break into lines (#4528): how many each has made.
struct Breaks {
    made: Vec<u8>,
    /// What is left of [`MOST_FORM_PAIRS`].
    left: u64,
    /// The view's width and height.
    view: [f32; 2],
    near: Vec<usize>,
    hits: Vec<[f32; 4]>,
}

impl Breaks {
    /// The changes of form to make now: for each of `active`, in order, the form that costs least
    /// where the label is, at its own place or round its feature, if that is better than the one it
    /// has (in `lined`) where it is: by how far its text is from its feature, what it overlaps there
    /// (the others as `boxes` and `cells` have them, or where they go now), how far it is past the
    /// view's edge and its lines. None of them where the bound on this work comes first.
    fn choose(
        &mut self,
        movers: &[Mover],
        active: &[usize],
        (cells, boxes): (&Cells, &[[f32; 4]]),
        fixed: &Fixed<'_>,
        step: u32,
        (at, lined): (&[[f32; 2]], &[u8]),
    ) -> Vec<(usize, Spot)> {
        let mut out: Vec<(usize, Spot)> = Vec::new();
        // Where those that change now go.
        let mut gone: Vec<(usize, [f32; 4])> = Vec::new();
        for &i in active {
            let m = &movers[i];
            // (One near the end of its class's steps could no longer clear what it would overlap.)
            if self.made[i] >= FORMS_EACH || step.saturating_add(SETTLE / 2) >= m.repel.max_iterations {
                continue;
            }
            let Some(has) = m.shapes.iter().find(|s| s.lines == lined[i]) else { continue };
            let room = |s: &Shape, by| moved(&grown(&s.text, m.repel.box_padding / 2.0), by);
            // (No closer look at one that costs `most` before what it overlaps is counted.)
            let mut cost = |s: &Shape, by: [f32; 2], most: f32| -> Option<f32> {
                let b = room(s, by);
                let more = f32::from(s.lines.max(1) - 1);
                let past: f32 = (0..2).map(|k| (-b[k]).max(0.0) + (b[k + 2] - self.view[k]).max(0.0)).sum();
                let least = gap(&moved(&s.edges, by), m.feature) + past * OVERLAP_COST + more * LINE_COST;
                if least >= most {
                    return Some(least);
                }
                self.hits.clear();
                let looked = cells.near(&b, &mut self.near) + gone.len() as u64;
                self.left = self.left.saturating_sub(looked);
                self.left = self.left.saturating_sub(fixed(i, &b, m.repel.point_padding, self.left, &mut self.hits));
                if self.left == 0 {
                    return None;
                }
                let others = self.near.iter().filter(|&&j| j != i && !gone.iter().any(|g| g.0 == j)).map(|&j| &boxes[j]);
                let over: f32 = others.chain(gone.iter().map(|g| &g.1)).chain(&self.hits).map(|o| depth(&b, o)).sum();
                let own = m.own.map_or(0.0, |own| depth(&moved(&s.text, by), &own));
                Some(least + (over + own) * OVERLAP_COST)
            };
            let Some(now) = cost(has, at[i], f32::INFINITY) else { return Vec::new() };
            let mut best = (now - FORM_GAIN, None);
            for s in m.shapes.iter().filter(|s| s.lines != has.lines) {
                for by in [at[i], [0.0; 2]].into_iter().chain(s.around(m.feature, m.repel.direction)) {
                    let Some(c) = cost(s, by, best.0) else { return Vec::new() };
                    if c < best.0 {
                        best = (c, Some((Spot { by, lines: s.lines, routes: None }, room(s, by))));
                    }
                }
            }
            if let Some((spot, b)) = best.1 {
                out.push((i, spot));
                gone.push((i, b));
            }
        }
        for (i, _) in &out {
            self.made[*i] += 1;
        }
        out
    }
}

/// How the steps of [`repel`] ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// They ran: the labels stopped moving, or their classes' steps were all taken. For each
    /// label, whether the bound on choosing its form ([`MOST_FORM_PAIRS`]) was spent while it could
    /// still change; none where it wasn't spent.
    Ran(Vec<bool>),
    /// Their bound on work ([`MOST_PAIRS`]) was spent: the steps stopped where they were, or a
    /// look before or after them that couldn't finish kept none moved. For each label, whether
    /// the bound may have kept it from being moved apart: all but those left out where they
    /// started, crowded by more than their `max_overlaps` (all of them, where a look before the
    /// steps couldn't finish).
    Bound(Vec<bool>),
    /// The frame was asked to stop: none moved.
    Asked,
}

/// Moves `movers` apart in a `w` × `h` view, keeping off what `fixed` says. Where each one ends and
/// in which of its forms, in their order, or none for one left out: crowded by more than its
/// `max_overlaps` others where it started, or still overlapping another (one before it in the
/// list wins), something fixed or its own point, over the dot of another's line or under that one
/// with its own, or with its line through the text of another (one of `texts`, or one before it) or
/// that one's through its own, once the steps are done; none at
/// all in a frame asked to stop or where a look before or after the steps couldn't finish. With
/// it, how the steps ended.
pub(crate) fn repel(movers: &[Mover], fixed: &Fixed<'_>, texts: &Texts<'_>, w: f32, h: f32) -> (Vec<Option<Spot>>, Ended) {
    let n = movers.len();
    // (Each in the form it has as the steps go, and that form's lines.)
    let mut movers = movers.to_vec();
    let mut lined = vec![0u8; n];
    let mut padded: Vec<[f32; 4]> = movers.iter().map(|m| grown(&m.text, m.repel.box_padding / 2.0)).collect();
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
    // The room each takes as it starts, as it collides and as lines keep off it.
    let room = |m: &Mover, b: &[f32; 4]| crate::boxes_extent(&[*b, m.edges]).unwrap_or(*b);
    let mut rooms: Vec<[f32; 4]> = movers.iter().zip(&padded).map(|(m, b)| room(m, b)).collect();
    let mut reach = rooms.clone();
    let mut lines: Vec<Option<Line>> = vec![None; n];
    // Where each was last looked for over its own polygon, and whether it was: looked for again
    // once it has moved a point from there.
    let mut over_own: Vec<Option<([f32; 2], bool)>> = vec![None; n];
    let mut outline_left = MOST_OUTLINE;
    let most_padding = movers.iter().map(|m| m.repel.point_padding).fold(0.0, f32::max);
    let (mut path, mut met, mut near) = (Vec::new(), vec![usize::MAX; n], Vec::new());
    let mut swaps = Swaps { left: SWAPS_EACH * n, cells: Cells::new(w, h) };
    let mut breaks = Breaks { made: vec![0; n], left: MOST_FORM_PAIRS, view: [w, h], near: Vec::new(), hits: Vec::new() };
    let mut swapped = false;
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
            let m = &movers[i];
            lines[i] = m.step_line(at[i], &mut over_own[i], &mut outline_left);
            // (Its underline's room where it has one now, the room round its box under that too.)
            let down = m.taken(&m.text, at[i], lines[i].is_some())[3] - (m.text[3] + at[i][1]);
            boxes[i] = moved(&padded[i], at[i]);
            boxes[i][3] += down;
            reach[i] = m.taken(&rooms[i], at[i], lines[i].is_some());
            reach[i][3] = reach[i][3].max(boxes[i][3]);
            forces[i] = [0.0; 2];
            over[i] = false;
        }
        // The pairs that overlap, met in the cells they share (in a fixed order: the cells as
        // first filled, then the labels' places in the list), each once: in the cell where they
        // start to overlap.
        cells.fill(&active, &reach);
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
        // Each line and the texts it passes through, met in the cells it crosses: the two labels
        // pushed apart, or the line's alone off a text already placed.
        met.fill(usize::MAX);
        for &i in &active {
            let Some(line) = &lines[i] else { continue };
            cells.along(line, &mut path);
            let wi = f32::from(movers[i].weight) + 1.0;
            for &c in &path {
                pairs_left = pairs_left.saturating_sub(1);
                for &j in cells.cells.get(c).into_iter().flatten() {
                    if pairs_left == 0 {
                        break;
                    }
                    pairs_left -= 1;
                    if j == i || met[j] == i {
                        continue;
                    }
                    met[j] = i;
                    let text = movers[j].taken(&movers[j].edges, at[j], lines[j].is_some());
                    if !pushes_line(line, &text) {
                        continue;
                    }
                    let wj = f32::from(movers[j].weight) + 1.0;
                    let pj = push_off_line(&text, line, movers[j].repel.direction, j > i);
                    let pi = push_off_line(&text, line, movers[i].repel.direction, j > i);
                    forces[j] = [forces[j][0] + pj[0] * wi / (wi + wj), forces[j][1] + pj[1] * wi / (wi + wj)];
                    forces[i] = [forces[i][0] - pi[0] * wj / (wi + wj), forces[i][1] - pi[1] * wj / (wi + wj)];
                    (over[i], over[j]) = (true, true);
                }
            }
            hits.clear();
            pairs_left = pairs_left.saturating_sub(texts(&extent(line), pairs_left, &mut hits));
            for o in hits.iter().filter(|o| pushes_line(line, o)) {
                let p = push_off_line(o, line, movers[i].repel.direction, true);
                forces[i] = [forces[i][0] - p[0], forces[i][1] - p[1]];
                over[i] = true;
            }
        }
        // The dot each line of a polygon's label starts at, kept off as a point is (#4825).
        for &i in active.iter().filter(|&&i| movers[i].dot && lines[i].is_some()) {
            let dot = movers[i].feature;
            pairs_left = pairs_left.saturating_sub(cells.near(&crate::label_line::dot_box(dot, most_padding), &mut near));
            for &j in near.iter().filter(|&&j| j != i) {
                let off = movers[j].off_dot(dot, 0.0);
                if overlaps(&boxes[j], &off) {
                    let p = push(&boxes[j], &off, movers[j].repel.direction, true);
                    forces[j] = [forces[j][0] + p[0], forces[j][1] + p[1]];
                    over[j] = true;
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
        let still = !swapped && velocity.iter().all(|v| v[0].abs() + v[1].abs() < 0.01);
        let done = crowded == 0 && (settling || still);
        // Labels whose lines cross swap sides, and clear what they then overlap (the steps without
        // the pull started over).
        swapped = (done || (step > 0 && step % SWAP_EVERY == 0)) && swaps.swap(&movers, &active, &lines, step, &mut at, &mut pairs_left);
        // Or else a label breaks into lines, or takes them back, where that is better (not once the
        // steps' own bound is spent, the step under way unfinished).
        if !swapped && pairs_left > 0 && (done || step % FORM_EVERY == FORM_EVERY / 2) {
            for (i, spot) in breaks.choose(&movers, &active, (&cells, &boxes), fixed, step, (&at, &lined)) {
                movers[i].take(spot.lines);
                (at[i], lined[i]) = (spot.by, spot.lines);
                padded[i] = grown(&movers[i].text, movers[i].repel.box_padding / 2.0);
                over_own[i] = None;
                rooms[i] = room(&movers[i], &padded[i]);
                swapped = true;
            }
        }
        if swapped {
            velocity.fill([0.0; 2]);
            if settling {
                settle_from = step + 1;
            }
            continue;
        }
        if done || pairs_left == 0 {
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
    let mut kept: Vec<(usize, [f32; 4])> = Vec::new();
    // (A line is the first of its label's that is clear of the texts kept.)
    let (mut kept_texts, mut kept_lines): (Vec<[f32; 4]>, Vec<(usize, [Line; 2])>) = (Vec::new(), Vec::new());
    let mut kept_dots: Vec<[f32; 2]> = Vec::new();
    let mut looks_left = MOST_PAIRS;
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        if dropped[i] {
            out.push(None);
            continue;
        }
        let m = &movers[i];
        let slack = m.repel.box_padding / 2.0 - TOLERANCE;
        let mut lines = m.lines(at[i]);
        let text = m.taken(&m.text, at[i], lines.is_some());
        let b = grown(&text, slack);
        hits.clear();
        let looked = fixed(i, &b, (m.repel.point_padding - TOLERANCE).max(0.0), looks_left, &mut hits);
        if looked > looks_left {
            return (vec![None; n], Ended::Bound(dropped.iter().map(|d| !d).collect()));
        }
        looks_left -= looked;
        let own = m.own.is_some_and(|own| overlaps(&grown(&text, -TOLERANCE), &own));
        let out_of_view = !overlaps(&text, &[0.0, 0.0, w, h]);
        if out_of_view || !hits.is_empty() || own || kept.iter().any(|(_, k)| overlaps(&b, k)) {
            out.push(None);
            continue;
        }
        let edges = m.taken(&m.edges, at[i], lines.is_some());
        let dot = lines.filter(|_| m.dot).map(|_| m.feature);
        let mut through = kept_lines.iter().any(|(_, l)| l.iter().all(|l| runs_through(l, &edges)))
            || kept_dots.iter().any(|&d| overlaps(&b, &m.off_dot(d, TOLERANCE)))
            || dot.is_some_and(|d| kept.iter().any(|(k, b)| overlaps(b, &movers[*k].off_dot(d, TOLERANCE))));
        if let Some(both) = &mut lines {
            let mut clear = [true; 2];
            for (line, clear) in both.iter().zip(&mut clear) {
                hits.clear();
                let looked = texts(&extent(line), looks_left, &mut hits);
                if looked > looks_left {
                    return (vec![None; n], Ended::Bound(dropped.iter().map(|d| !d).collect()));
                }
                looks_left -= looked;
                *clear = !hits.iter().chain(&kept_texts).any(|t| runs_through(line, t));
            }
            through |= clear == [false; 2];
            // (One that isn't clear is not a way out for a later text either.)
            *both = [both[usize::from(!clear[0])], both[usize::from(clear[1])]];
        }
        if through {
            out.push(None);
            continue;
        }
        // Those already kept whose line passes through this text take their other one.
        for (_, l) in &mut kept_lines {
            let clear = l.map(|l| !runs_through(&l, &edges));
            *l = [l[usize::from(!clear[0])], l[usize::from(clear[1])]];
        }
        kept.push((i, b));
        kept_texts.push(edges);
        kept_lines.extend(lines.map(|l| (i, l)));
        kept_dots.extend(dot);
        out.push(Some(Spot { by: at[i], lines: lined[i], routes: None }));
    }
    for (i, l) in kept_lines {
        if let Some(Some(spot)) = out.get_mut(i) {
            spot.routes = Some(l);
        }
    }
    // (The steps stop as soon as their bound is spent, the step under way left unapplied.)
    let ended = if pairs_left == 0 {
        Ended::Bound(dropped.iter().map(|d| !d).collect())
    } else if breaks.left == 0 {
        Ended::Ran((0..n).map(|i| !dropped[i] && !movers[i].shapes.is_empty() && breaks.made[i] < FORMS_EACH).collect())
    } else {
        Ended::Ran(Vec::new())
    };
    (out, ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mover(text: [f32; 4]) -> Mover {
        // (Its feature in its middle: no line back to it until it ends some way off.)
        let feature = [(text[0] + text[2]) / 2.0, (text[1] + text[3]) / 2.0];
        Mover {
            text,
            weight: 5,
            own: None,
            edges: text,
            feature,
            short: 4.0,
            repel: LabelRepel::default(),
            shapes: Vec::new(),
            dot: false,
            ground: None,
            under: None,
        }
    }

    impl Mover {
        /// The line it is moved by, if one is drawn.
        fn line(&self, by: [f32; 2]) -> Option<Line> {
            self.lines(by).map(|l| l[0])
        }
    }

    /// A text keeps off the dot of a polygon's label by its own class's room, whichever of the two
    /// comes first.
    #[test]
    fn a_text_by_a_dot_is_kept_by_its_own_room_in_either_order() {
        let direction = RepelDirection::Y;
        let repel = |point_padding| LabelRepel { point_padding, direction, max_overlaps: None, ..LabelRepel::default() };
        let text = Mover { weight: 255, repel: repel(0.0), ..mover([107.0, 95.0, 117.0, 105.0]) };
        let polygon = Mover { weight: 0, dot: true, repel: repel(20.0), ..mover([70.0, 94.0, 130.0, 106.0]) };
        for movers in [[text.clone(), polygon.clone()], [polygon, text]] {
            let (spots, _) = super::repel(&movers, &none, &|_, _, _| 0, 400.0, 300.0);
            for (m, spot) in movers.iter().zip(&spots) {
                let spot = spot.unwrap_or_else(|| panic!("left out, dot {}: {spots:?}", m.dot));
                assert!(!m.dot || m.line(spot.by).is_some(), "moved off, with a line from its dot: {spot:?}");
                assert!(m.dot || spot.by[0].hypot(spot.by[1]) < 4.0, "by the dot still: {spot:?}");
            }
        }
    }

    /// A name of 120 × 12 points above its feature at (200, 120), or on two lines of 60.
    fn long(repel: LabelRepel) -> Mover {
        let m = Mover { repel, ..lined([140.0, 100.0, 260.0, 112.0], [200.0, 120.0]) };
        let two = [170.0, 88.0, 230.0, 112.0];
        let shapes = vec![Shape { lines: 0, text: m.text, edges: m.edges }, Shape { lines: 2, text: two, edges: two }];
        Mover { shapes, ..m }
    }

    /// A name keeps one line where there is room, takes two where those fit by its feature, and
    /// along one axis only as it is moved along it.
    #[test]
    fn a_name_breaks_only_where_that_is_better() {
        let go = |m: &Mover, fixed: &Fixed<'_>| super::repel(std::slice::from_ref(m), fixed, &|_, _, _| 0, 400.0, 300.0).0[0];
        let m = long(LabelRepel::default());
        assert_eq!(go(&m, &none), Some(Spot { by: [0.0, 0.0], lines: 0, routes: None }), "room for one line");
        // Two posts leave room above the feature for the narrow form only.
        let posts = |gap: f32| {
            move |_: usize, b: &[f32; 4], pad: f32, _: u64, out: &mut Vec<[f32; 4]>| {
                for p in [[0.0, 0.0, 200.0 - gap, 300.0], [200.0 + gap, 0.0, 400.0, 300.0]] {
                    let p = grown(&p, pad);
                    if overlaps(&p, b) {
                        out.push(p);
                    }
                }
                2
            }
        };
        assert_eq!(go(&m, &posts(40.0)), Some(Spot { by: [0.0, 0.0], lines: 2, routes: None }));
        let whole = Mover { shapes: Vec::new(), ..m.clone() };
        assert_eq!(go(&whole, &posts(40.0)), None, "no room on one line");
        // Something right above the feature: the two lines go beside it, or below along y.
        let above = |_: usize, b: &[f32; 4], pad: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            out.extend([grown(&[0.0, 0.0, 400.0, 116.0], pad)].into_iter().filter(|p| overlaps(p, b)));
            1
        };
        for direction in [RepelDirection::Both, RepelDirection::X, RepelDirection::Y] {
            let m = long(LabelRepel { direction, ..LabelRepel::default() });
            let spot = go(&m, &above);
            let Some(Spot { by: [x, y], lines: 2, .. }) = spot else {
                assert_eq!((direction, spot), (RepelDirection::X, None), "no room along x alone");
                continue;
            };
            assert!(y > 0.0 && (direction == RepelDirection::Both || x == 0.0), "{direction:?}: {spot:?}");
        }
    }

    /// A name set at a corner of its feature finds the place on the feature's other side along its
    /// one axis too, and stays where it is when nothing is in its way.
    #[test]
    fn a_corner_name_breaks_along_its_axis() {
        let shape = |lines: u8, w: f32, h: f32| {
            let b = [206.0, 142.0 - h, 206.0 + w, 142.0];
            Shape { lines, text: b, edges: b }
        };
        let shapes = vec![shape(0, 120.0, 12.0), shape(2, 62.0, 24.0)];
        for direction in [RepelDirection::X, RepelDirection::Y] {
            let repel = LabelRepel { direction, ..LabelRepel::default() };
            let m = Mover { shapes: shapes.clone(), feature: [200.0, 150.0], repel, ..mover(shapes[0].text) };
            let go = |fixed: &Fixed<'_>| super::repel(std::slice::from_ref(&m), fixed, &|_, _, _| 0, 400.0, 300.0).0[0];
            assert_eq!(go(&none), Some(Spot { by: [0.0; 2], lines: 0, routes: None }), "{direction:?}");
            // Two posts 120 points apart: one line doesn't fit between them with the room it keeps.
            let spot = go(&|_, b, pad, _, out| {
                out.extend(
                    [[0.0, 0.0, 110.0, 300.0], [230.0, 0.0, 400.0, 300.0]].map(|p| grown(&p, pad)).into_iter().filter(|p| overlaps(p, b)),
                );
                2
            });
            match direction {
                RepelDirection::X => assert!(spot.is_some_and(|s| s.lines == 2 && s.by[0] < -30.0 && s.by[1] == 0.0), "{spot:?}"),
                _ => assert_eq!(spot, None, "no room along y alone"),
            }
        }
    }

    /// The places round a feature are as far from it as the label's own.
    #[test]
    fn the_places_round_a_feature_keep_its_distance() {
        let m = long(LabelRepel::default());
        for s in &m.shapes {
            let round: Vec<_> = s.around(m.feature, RepelDirection::Both).collect();
            assert_eq!(round.len(), 8);
            assert!(round.contains(&[0.0; 2]), "its own among them: {round:?}");
            for by in round {
                let e = moved(&s.edges, by);
                let off = |k: usize| (m.feature[k] - m.feature[k].clamp(e[k], e[k + 2])).abs();
                assert!((off(0).max(off(1)) - 8.0).abs() < 0.01, "{by:?}: {e:?}");
            }
        }
    }

    /// Two names that change together don't take the same place, and none changes once the bound on
    /// the work is spent.
    #[test]
    fn names_that_break_together_keep_apart() {
        let m = long(LabelRepel::default());
        let movers = [m.clone(), m.clone()];
        let boxes = [grown(&m.text, 1.0), grown(&m.text, 1.0)];
        let mut cells = Cells::new(400.0, 300.0);
        cells.fill(&[0, 1], &boxes);
        let go = |left: u64| {
            let mut breaks = Breaks { made: vec![0; 2], left, view: [400.0, 300.0], near: Vec::new(), hits: Vec::new() };
            let out = breaks.choose(&movers, &[0, 1], (&cells, &boxes), &none, 5, (&[[0.0; 2]; 2], &[0; 2]));
            assert_eq!(breaks.made.iter().map(|n| usize::from(*n)).sum::<usize>(), out.len());
            out
        };
        let out = go(MOST_FORM_PAIRS);
        assert_eq!(out.len(), 1, "one that breaks leaves the other its place: {out:?}");
        let end = |i: usize| {
            let spot = out.iter().find(|o| o.0 == i).map_or(Spot::default(), |o| o.1);
            moved(&grown(&m.shapes.iter().find(|s| s.lines == spot.lines).unwrap().text, 1.0), spot.by)
        };
        assert!(!overlaps(&end(0), &end(1)), "{out:?}");
        assert!((1..40).all(|left| go(left).is_empty() || go(left) == out), "all of them or none");
        assert!(go(1).is_empty());
        // So too once all the steps are done: two names side by side that overlap by 18 points, in a
        // room with only 5 to spare at each end and one line above.
        let beside = Mover {
            text: moved(&m.text, [102.0, 0.0]),
            edges: moved(&m.edges, [102.0, 0.0]),
            feature: [302.0, 120.0],
            shapes: m
                .shapes
                .iter()
                .map(|s| Shape { text: moved(&s.text, [102.0, 0.0]), edges: moved(&s.edges, [102.0, 0.0]), ..*s })
                .collect(),
            ..m.clone()
        };
        let room = [[0.0, 0.0, 500.0, 84.0], [0.0, 116.0, 500.0, 300.0], [0.0, 0.0, 135.0, 300.0], [367.0, 0.0, 500.0, 300.0]];
        let walls = |_: usize, b: &[f32; 4], _: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            out.extend(room.iter().filter(|o| overlaps(o, b)));
            4
        };
        let (done, _) = super::repel(&[m.clone(), beside], &walls, &|_, _, _| 0, 500.0, 300.0);
        let mut lines: Vec<_> = done.iter().flatten().map(|s| s.lines).collect();
        lines.sort_unstable();
        assert_eq!(lines, [0, 2], "{done:?}");
    }

    /// [`super::repel`] with no text already placed for the lines to keep off.
    fn repel(movers: &[Mover], fixed: &Fixed<'_>, w: f32, h: f32) -> (Vec<Option<[f32; 2]>>, Ended) {
        let (out, ended) = super::repel(movers, fixed, &|_, _, _| 0, w, h);
        (out.into_iter().map(|s| s.map(|s| s.by)).collect(), ended)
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
        assert_eq!(ended, Ended::Ran(Vec::new()));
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

    /// Where a label's text starts and the feature its line goes back to, its line drawn however
    /// short.
    fn lined(text: [f32; 4], feature: [f32; 2]) -> Mover {
        Mover { feature, short: 0.0, ..mover(text) }
    }

    /// A line passes through a box it enters, not one it only touches or ends before.
    #[test]
    fn a_line_passes_through_the_boxes_it_enters() {
        let b = [10.0, 10.0, 30.0, 20.0];
        assert!(crosses(&[0.0, 15.0, 40.0, 15.0], &b) && crosses(&[20.0, 0.0, 20.0, 40.0], &b));
        assert!(crosses(&[0.0, 0.0, 40.0, 30.0], &b) && crosses(&[0.0, 15.0, 12.0, 15.0], &b));
        assert!(!crosses(&[0.0, 10.0, 40.0, 10.0], &b) && !crosses(&[0.0, 15.0, 9.0, 15.0], &b));
        assert!(!crosses(&[0.0, 25.0, 40.0, 18.0 + 4.0], &b));
        // A text over the line's own feature isn't one it could keep off.
        assert!(runs_through(&[0.0, 15.0, 40.0, 15.0], &b) && !runs_through(&[20.0, 15.0, 60.0, 15.0], &b));
        // Through its room alone, 1 point deep: pushed, but not through the letters.
        assert!(pushes_line(&[0.0, 10.5, 40.0, 10.5], &b) && !runs_through(&[0.0, 10.5, 40.0, 10.5], &b));
    }

    #[test]
    fn lines_that_only_touch_dont_cross() {
        let a = [0.0, 0.0, 10.0, 10.0];
        assert!(lines_cross(&a, &[0.0, 10.0, 10.0, 0.0]));
        assert!(!lines_cross(&a, &[0.0, 0.0, 10.0, 0.0]), "from the same feature");
        assert!(!lines_cross(&a, &[20.0, 0.0, 30.0, 10.0]));
    }

    /// A text is pushed off a line square to it, just far enough to clear it; held to one axis,
    /// along that axis, or not at all where the line runs along it.
    #[test]
    fn a_text_is_pushed_off_a_line() {
        let (b, line) = ([10.0, 10.0, 30.0, 20.0], [0.0, 13.0, 40.0, 13.0]);
        let [dx, dy] = push_off_line(&b, &line, RepelDirection::Both, false);
        assert!(dx.abs() < 1e-4 && (dy - 3.0).abs() < 1e-4, "{dx} {dy}");
        assert!(!crosses(&line, &moved(&b, [dx, dy])));
        assert_eq!(push_off_line(&b, &line, RepelDirection::X, false), [0.0; 2]);
        let slant = [0.0, 0.0, 40.0, 30.0];
        for direction in [RepelDirection::X, RepelDirection::Y, RepelDirection::Both] {
            let [dx, dy] = push_off_line(&b, &slant, direction, false);
            assert!(!crosses(&slant, &grown(&moved(&b, [dx, dy]), -1e-3)), "{direction:?}: {dx} {dy}");
        }
    }

    /// A line's cells are those it passes through, a few for a long one, each told once, and the
    /// ones at the view's edge for what is past it.
    #[test]
    fn a_line_is_met_in_the_cells_it_passes() {
        let cells = Cells::new(640.0, 320.0);
        let mut out = Vec::new();
        for line in [[10.0, 10.0, 600.0, 300.0], [600.0, 10.0, 10.0, 300.0], [40.0, 300.0, 40.0, 5.0], [5.0, 50.0, 630.0, 50.0]] {
            cells.along(&line, &mut out);
            for k in 0..=1000 {
                let t = k as f32 / 1000.0;
                let (x, y) = (line[0] + (line[2] - line[0]) * t, line[1] + (line[3] - line[1]) * t);
                assert!(out.contains(&cells.index(x, y)), "{line:?} at {t}");
            }
            let told: std::collections::HashSet<_> = out.iter().collect();
            assert!(told.len() == out.len() && out.len() <= cells.cols + cells.rows, "{line:?}: {}", out.len());
        }
        cells.along(&[-1e6, -1e6, 1e6, 1e6], &mut out);
        assert!(out.len() <= cells.cols + cells.rows && out.contains(&0) && out.contains(&(cells.cells.len() - 1)));
    }

    /// Two labels set across from their features, their lines crossing, end each on its own side,
    /// the lines clear of each other and of the names.
    #[test]
    fn labels_whose_lines_cross_swap_sides() {
        // Held across by a wall between them, they don't slide past one another.
        let wall = [98.0, 0.0, 102.0, 400.0];
        let fixed = move |_: usize, b: &[f32; 4], _: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            if overlaps(b, &wall) {
                out.push(wall);
            }
            1
        };
        let movers = [lined([92.0, 100.0, 132.0, 110.0], [70.0, 150.0]), lined([68.0, 100.0, 108.0, 110.0], [130.0, 150.0])];
        let (out, ended) = repel(&movers, &fixed, 400.0, 300.0);
        assert_eq!(ended, Ended::Ran(Vec::new()));
        let [Some(a), Some(b)] = out[..] else { panic!("{out:?}") };
        let (la, lb) = (movers[0].line(a).unwrap(), movers[1].line(b).unwrap());
        assert!(!lines_cross(&la, &lb), "{la:?} {lb:?}");
        assert!(moved(&movers[0].text, a)[2] <= 98.5 && moved(&movers[1].text, b)[0] >= 101.5, "{a:?} {b:?}");
    }

    /// Swapped, the two come nearer their features by at least a point, so swaps end: none is
    /// made that doesn't, nor once their count is spent.
    #[test]
    fn a_swap_brings_labels_nearer_their_features() {
        let movers = [lined([100.0, 0.0, 120.0, 10.0], [0.0, 100.0]), lined([0.0, 0.0, 20.0, 10.0], [110.0, 100.0])];
        let at = [[0.1, 0.0], [0.1, 0.0]];
        let lines: Vec<_> = movers.iter().zip(at).map(|(m, by)| m.line(by)).collect();
        let run = |left: usize, movers: &[Mover], step: u32, mut work: u64| {
            let mut at = at;
            let mut swaps = Swaps { left, cells: Cells::new(400.0, 300.0) };
            (swaps.swap(movers, &[0, 1], &lines, step, &mut at, &mut work), at, work)
        };
        let swapped = |left: usize, movers: &[Mover]| {
            let (did, at, _) = run(left, movers, 0, 1_000);
            (did, at)
        };
        let (did, after) = swapped(1, &movers);
        assert!(did && (after[0][0] + 99.9).abs() < 1e-3 && (after[1][0] - 100.1).abs() < 1e-3, "{after:?}");
        assert_eq!(swapped(0, &movers), (false, at));
        let held = movers.clone().map(|m| Mover { repel: LabelRepel { direction: RepelDirection::Y, ..m.repel }, ..m });
        assert_eq!(swapped(1, &held), (false, at), "along y alone they come no nearer");
        // None is made where the work runs out before the look is done, also once it was found.
        for work in 0..40 {
            let (did, after, left) = run(1, &movers, 0, work);
            assert_eq!((did, after != at), (left > 0, left > 0), "{work}");
        }
        // Nor is one made with too few steps left, of either's class, to clear the new places.
        let mut short = movers.clone();
        short[1].repel.max_iterations = 40;
        assert!(run(1, &short, 0, 1_000).0 && !run(1, &short, 39, 1_000).0 && run(1, &movers, 39, 1_000).0);
        // Whichever of the two comes first in the list.
        let mut short = movers.clone();
        short[0].repel.max_iterations = 40;
        assert!(run(1, &short, 0, 1_000).0 && !run(1, &short, 39, 1_000).0);
    }

    /// Three labels each set across from its feature, every two lines crossing, don't trade places
    /// for ever: the steps end by themselves, the same way every time, the lines clear of each
    /// other and of the names.
    #[test]
    fn three_labels_whose_lines_cross_come_to_rest() {
        let (centre, r) = ([200.0f32, 150.0f32], 60.0f32);
        let movers: Vec<Mover> = (0..3)
            .map(|k| {
                let a = k as f32 * std::f32::consts::TAU / 3.0 + 0.2;
                let (dx, dy) = (r * a.cos(), r * a.sin());
                // (A little off the centre, so the three lines don't meet at one point.)
                let [x, y] = [centre[0] - dx + 6.0 * a.sin(), centre[1] - dy - 6.0 * a.cos()];
                lined([x - 15.0, y - 5.0, x + 15.0, y + 5.0], [centre[0] + dx, centre[1] + dy])
            })
            .collect();
        // (As they start: each a hair off its place, so its line is drawn.)
        let first: Vec<Line> = movers.iter().map(|m| m.line([0.01, 0.0]).unwrap()).collect();
        assert!((0..3).all(|k| lines_cross(&first[k], &first[(k + 1) % 3])), "{first:?}");
        let run = || repel(&movers, &|_, _, _, _, _| 0, 400.0, 300.0);
        let (out, ended) = run();
        assert_eq!(ended, Ended::Ran(Vec::new()));
        let by: Vec<[f32; 2]> = out.iter().map(|by| by.expect("shown")).collect();
        let lines: Vec<Option<Line>> = movers.iter().zip(&by).map(|(m, by)| m.line(*by)).collect();
        for (i, a) in lines.iter().enumerate() {
            let Some(a) = a else { continue };
            for j in (0..3).filter(|&j| j != i) {
                assert!(!lines[j].as_ref().is_some_and(|b| lines_cross(a, b)), "{i} and {j}: {lines:?}");
                assert!(!runs_through(a, &moved(&movers[j].edges, by[j])), "{i} through {j}");
            }
        }
        assert_eq!(run().0, out, "the same every time");
    }

    /// A label whose line would pass through a text already placed goes round it, or is left out
    /// where it can't.
    #[test]
    fn a_line_keeps_off_a_text_already_placed() {
        // Pushed left of its feature by a wall, a short text between the two.
        let wall = [150.0, 0.0, 400.0, 300.0];
        let fixed = move |_: usize, b: &[f32; 4], _: f32, _: u64, out: &mut Vec<[f32; 4]>| {
            if overlaps(b, &wall) {
                out.push(wall);
            }
            1
        };
        let text = [160.0, 100.0, 180.0, 112.0];
        let texts = move |b: &[f32; 4], _: u64, out: &mut Vec<[f32; 4]>| {
            if overlaps(b, &text) {
                out.push(text);
            }
            1
        };
        let go = |direction| {
            let m = lined([145.0, 100.0, 185.0, 112.0], [220.0, 106.0]);
            let m = Mover { repel: LabelRepel { direction, ..m.repel }, ..m };
            (super::repel(std::slice::from_ref(&m), &fixed, &texts, 400.0, 300.0).0[0].map(|s| s.by), m)
        };
        let (Some(by), m) = go(RepelDirection::Both) else { panic!("goes round it") };
        assert!(!runs_through(&m.line(by).unwrap(), &text), "{by:?}");
        assert_eq!(go(RepelDirection::X).0, None, "held to its row, its line can't");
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
