//! The key of a layer drawn by two variables at once (#5197): its grid of class colours, with an
//! arrow and a title along each axis.

use super::*;
use rustgis_map::layout::{BivariateCell, BivariateGrid, BivariateKey, bivariate_grid, chart_ink_on, shares_unread};

/// A title's line height, and the room an arrow takes between the grid and the title, as multiples
/// of the text's size.
const TITLE_LINE: f32 = 1.2;
const ARROW_ROOM: f32 = 0.9;
/// The most lines an axis title is broken into.
const MAX_TITLE_LINES: usize = 3;
/// The widest share written ("100%" is narrower): what a cell must have room for.
const WIDEST_SHARE: &str = "88.8%";

/// A bivariate key laid out in its element ([`bivariate_plan`]): what [`bivariate`] draws, and what
/// the page's cut-off check ([`text_losses`]) says of it, from one layout.
pub(super) struct BivariatePlan {
    /// The titles' lines, along the x axis and up the y axis.
    x_title: Vec<String>,
    y_title: Vec<String>,
    /// The grid's bottom left corner, and a cell's side (pixels).
    corner: (f32, f32),
    cell: f32,
    /// The room of each axis' arrow; 0 in a box too small for the arrows and titles.
    arrow: f32,
    /// Whether the shares are written, when asked for: a cell has the room for one.
    shares: bool,
    /// Whether a title loses lines, or the shares are left out, for want of room.
    pub(super) cut: bool,
}

#[cfg(test)]
impl BivariatePlan {
    /// The grid's bottom left corner and a cell's side.
    pub(super) fn grid(&self) -> ((f32, f32), f32) {
        (self.corner, self.cell)
    }

    /// The room its arrows and titles, of `px` pixels, take left of the grid and under it.
    pub(super) fn beside(&self, px: f32) -> (f32, f32) {
        let room = |title: &[String]| self.arrow + title.len() as f32 * px * TITLE_LINE;
        (room(&self.y_title), room(&self.x_title))
    }
}

/// `key`'s `grid` in `r` at `ppp` pixels a point: the largest square cells that leave room for the
/// arrows and the titles, each title broken to its axis' length, the whole in the middle of `r`.
pub(super) fn bivariate_plan(r: Rect, key: &BivariateKey, grid: &BivariateGrid, ppp: f32) -> BivariatePlan {
    let px = label_px(key.text_size, ppp);
    let line = px * TITLE_LINE;
    let (nx, ny) = (grid.x.len().max(1) as f32, grid.y.len().max(1) as f32);
    // Half an outline's width on every side, so it isn't drawn past the box.
    let (w, h) = ((r.width() - ppp).max(0.0), (r.height() - ppp).max(0.0));
    let cell_with = |arrow: f32, x_lines: usize, y_lines: usize| {
        let (across, down) = (w - arrow - y_lines as f32 * line, h - arrow - x_lines as f32 * line);
        (across / nx).min(down / ny).max(0.0)
    };
    let broken = |title: &str, length: f32| {
        // One line of text: a break in a hand-edited file is a space.
        let title: String = title.trim().chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        if title.is_empty() {
            return Vec::new();
        }
        title_lines(&title, f64::from(length / ppp) / PT_PER_MM, key.text_size, text::Face::default())
    };
    let mut arrow = px * ARROW_ROOM;
    let titled = |title: &str| usize::from(!title.trim().is_empty());
    let (mut x_lines, mut y_lines) = (titled(&key.x_title), titled(&key.y_title));
    // Each line added to a title makes the grid, and so the room of both, smaller: a few steps.
    let (mut x_title, mut y_title, mut cell);
    loop {
        cell = cell_with(arrow, x_lines, y_lines);
        (x_title, y_title) = (broken(&key.x_title, cell * nx), broken(&key.y_title, cell * ny));
        let (more_x, more_y) = (x_title.len() > x_lines && x_lines < MAX_TITLE_LINES, y_title.len() > y_lines && y_lines < MAX_TITLE_LINES);
        if !more_x && !more_y {
            break;
        }
        x_lines += usize::from(more_x);
        y_lines += usize::from(more_y);
    }
    let mut cut = x_title.len() > x_lines || y_title.len() > y_lines;
    x_title.truncate(x_lines);
    y_title.truncate(y_lines);
    // A box too small for them: the grid alone, its titles left out.
    if cell < px * 0.5 {
        cut = !x_title.is_empty() || !y_title.is_empty();
        (arrow, x_title, y_title) = (0.0, Vec::new(), Vec::new());
        cell = cell_with(0.0, 0, 0);
    }
    // Whole pixels, so cells side by side show no seam.
    if cell >= 8.0 {
        cell = cell.floor();
    }
    // A broken title can end in fewer lines than it was given room for.
    let left = arrow + y_title.len() as f32 * line;
    let under = arrow + x_title.len() as f32 * line;
    let corner = (
        (r.x() + (r.width() - left - cell * nx) / 2.0 + left).round(),
        (r.y() + (r.height() - under - cell * ny) / 2.0 + cell * ny).round(),
    );
    let room = text::measure(WIDEST_SHARE, px / 1.33, false) + px * 0.2 <= cell && line <= cell;
    BivariatePlan { x_title, y_title, corner, cell, arrow, shares: key.shares && room, cut: cut || (key.shares && !room) }
}

/// Draws `key`'s `grid` in `r`: its cells, x growing to the right and y upward, an empty outlined
/// cell where no class is drawn; an arrow along each axis, to the higher classes; the axis titles;
/// and `shares`, one per cell ([`BivariateGrid::shares`]; none, no numbers), in the ink that stands
/// out from each cell's colour over `paper`, with a decimal `comma` or not.
pub(super) fn bivariate(
    pm: &mut Canvas,
    r: Rect,
    (key, grid): (&BivariateKey, &BivariateGrid),
    (shares, comma): (&[Option<u32>], bool),
    paper: Rgba,
    ppp: f32,
) {
    let plan = bivariate_plan(r, key, grid, ppp);
    let ink = key.color.unwrap_or(INK);
    let px = label_px(key.text_size, ppp);
    let line = px * TITLE_LINE;
    let ((x0, y0), cell) = (plan.corner, plan.cell);
    let (across, up) = (cell * grid.x.len() as f32, cell * grid.y.len() as f32);
    let thin = Stroke { width: 0.6 * ppp, ..Stroke::default() };
    let outline = |pm: &mut Canvas, x: f32, y: f32, w: f32, h: f32| {
        if let Some(b) = Rect::from_xywh(x, y, w, h) {
            pm.stroke_path(&PathBuilder::from_rect(b), &paint(ink, 1.0), &thin, Transform::identity(), None);
        }
    };
    let columns = grid.x.len().max(1);
    let place = |i: usize| (x0 + (i % columns) as f32 * cell, y0 - ((i / columns) as f32 + 1.0) * cell);
    for (i, c) in grid.cells.iter().enumerate() {
        let (x, y) = place(i);
        if let (BivariateCell::Class(_, colour), Some(b)) = (c, Rect::from_xywh(x, y, cell, cell)) {
            pm.fill_rect(b, &paint(*colour, 1.0), Transform::identity(), None);
        }
    }
    for (i, c) in grid.cells.iter().enumerate() {
        let (x, y) = place(i);
        match c {
            BivariateCell::Class(_, colour) => {
                if let Some(share) = shares.get(i).copied().flatten().filter(|_| plan.shares) {
                    let ink = chart_ink_on(*colour, paper);
                    text::text_at(
                        pm,
                        &share_text(share, comma),
                        x + cell / 2.0,
                        y + cell / 2.0,
                        px,
                        ink,
                        false,
                        text::Align::Center,
                        false,
                    );
                }
            }
            BivariateCell::Off(_) | BivariateCell::Missing => outline(pm, x, y, cell, cell),
        }
    }
    outline(pm, x0, y0 - up, across, up);
    if plan.arrow > 0.0 {
        let middle = plan.arrow * 0.55;
        arrow(pm, (x0, y0 + middle), (x0 + across, y0 + middle), px, ink, ppp);
        arrow(pm, (x0 - middle, y0), (x0 - middle, y0 - up), px, ink, ppp);
    }
    for (i, s) in plan.x_title.iter().enumerate() {
        let y = y0 + plan.arrow + line * (i as f32 + 0.5);
        text::text_at(pm, s, x0 + across / 2.0, y, px, ink, false, text::Align::Center, false);
    }
    // Read from bottom to top: its first line is the furthest from the grid.
    for (i, s) in plan.y_title.iter().rev().enumerate() {
        let x = x0 - plan.arrow - line * (i as f32 + 0.5);
        text::text_turned_at(pm, s, x, y0 - up / 2.0, px, ink, -std::f32::consts::FRAC_PI_2);
    }
}

/// An axis' arrow from `from` to `to`, its head in proportion to text of `px` pixels.
fn arrow(pm: &mut Canvas, from: (f32, f32), to: (f32, f32), px: f32, ink: Rgba, ppp: f32) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let length = dx.hypot(dy);
    if length <= 0.0 {
        return;
    }
    let (ux, uy) = (dx / length, dy / length);
    let head = (px * 0.55).min(length);
    let neck = (to.0 - ux * head, to.1 - uy * head);
    let mut shaft = PathBuilder::new();
    shaft.move_to(from.0, from.1);
    shaft.line_to(neck.0, neck.1);
    if let Some(p) = shaft.finish() {
        pm.stroke_path(&p, &paint(ink, 1.0), &Stroke { width: 0.8 * ppp, ..Stroke::default() }, Transform::identity(), None);
    }
    arrow_head(pm, to, (ux, uy), (head, head * 0.4), ink);
}

/// A share of `tenths` of a percent as a cell shows it: "11.1%", all of it "100%".
fn share_text(tenths: u32, comma: bool) -> String {
    if tenths >= 1000 {
        return "100%".into();
    }
    format!("{}{}{}%", tenths / 10, if comma { ',' } else { '.' }, tenths % 10)
}

/// The grid `key` draws of its layer in `map`, its frame's; `None` where it draws a placeholder:
/// its layer gone, one it can't show, or with every class switched off.
pub(super) fn bivariate_shown(map: &Map, key: &BivariateKey) -> Option<BivariateGrid> {
    bivariate_grid(map.layer_by_name(&key.layer)?, &key.x_classes, &key.y_classes).ok().filter(|g| !g.all_off())
}

/// The map `key`'s frame shows; `None` when either is gone.
pub(super) fn bivariate_map<'a>(layout: &Layout, maps: &'a [Map], key: &BivariateKey) -> Option<&'a Map> {
    let ElementKind::MapFrame { map, .. } = &layout.element(key.frame)?.kind else { return None };
    maps.get(map_index(maps, map)?)
}

/// Whether key `key`, drawn in `r`, leaves out lines of its titles or its shares
/// ([`bivariate_plan`]). One drawn as its placeholder says nothing of them, nor of its titles one
/// without ink, whose shares are written in an ink of their own.
pub(super) fn bivariate_cut(layout: &Layout, maps: &[Map], key: &BivariateKey, r: Rect, ppp: f32) -> bool {
    let Some(map) = bivariate_map(layout, maps, key) else { return false };
    let Some(grid) = bivariate_shown(map, key) else { return false };
    // Shares that can't be counted are said as such: no size would write them.
    let shares = key.shares && map.layer_by_name(&key.layer).is_some_and(|l| shares_unread(l).is_none());
    let plan = bivariate_plan(r, &BivariateKey { shares, ..key.clone() }, &grid, ppp);
    if key.color.is_some_and(|c| c.a() == 0) { shares && !plan.shares } else { plan.cut }
}
