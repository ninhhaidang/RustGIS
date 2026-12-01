//! A mosaic sheet (#3513): its map area split into a key map and a grid of detail frames, each
//! numbered as the key map numbers its outline.

use super::*;
use rustgis_map::layout::ExtentIndicator;

/// The most panels a mosaic takes: past six, A4's cells are too small to read.
const MAX_PANELS: usize = 6;

/// The share of the map area's longer side the key map takes.
pub(super) const KEY_MAP_SHARE: f64 = 0.55;

/// What a mosaic sheet given no list of panels, or one of the wrong length, is told.
pub(super) const PANELS_WANTED: &str = "a mosaic sheet takes panels: a list of 1 to 6 extents, each [west, south, east, north] in degrees";

/// The `"panels"` of a mosaic sheet; `None` when not given.
pub(super) fn publication_panels(p: &Value) -> Result<Option<Vec<Extent>>, String> {
    let Some(v) = p.get("panels").filter(|v| !v.is_null()) else { return Ok(None) };
    let list = v.as_array().filter(|a| (1..=MAX_PANELS).contains(&a.len())).ok_or(PANELS_WANTED)?;
    list.iter()
        .enumerate()
        .map(|(i, v)| degrees_extent(v).ok_or_else(|| format!("panels[{i}] is [west, south, east, north] in degrees")))
        .collect::<Result<_, _>>()
        .map(Some)
}

/// The box around every panel with a tenth of it more on each side: the key map's extent when none
/// is given. On the globe, whose far side is hidden, its longitudes are the shortest run holding
/// every panel, which may go on past 180°.
pub(super) fn panels_extent(panels: &[Extent], globe: bool) -> Extent {
    let mut all = Extent::EMPTY;
    for e in panels {
        all.expand(Coord::new(e.min_x, e.min_y));
        all.expand(Coord::new(e.max_x, e.max_y));
    }
    // A run starting at a panel's west edge, those west of it taken a turn of the globe on.
    let run = |from: f64| {
        let east = panels.iter().map(|e| if e.min_x < from { e.max_x + 360.0 } else { e.max_x }).fold(from, f64::max);
        (from, east)
    };
    let across = panels.iter().map(|e| run(e.min_x)).min_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0)));
    let (west, east, limit) = match across {
        // Not cut: past 360° it still centres the run.
        Some((west, east)) if globe && east - west < all.width() => (west, east, f64::INFINITY),
        _ => (all.min_x, all.max_x, 180.0),
    };
    let (x, y) = ((east - west) / 10.0, all.height() / 10.0);
    Extent::new((west - x).max(-limit), (all.min_y - y).max(-90.0), (east + x).min(limit), (all.max_y + y).min(90.0))
}

/// A rectangle on the page: x, y, width and height in millimetres.
type Cell = (f64, f64, f64, f64);

/// The map area split for `n` panels, `gap` mm apart: the key map at its left on a wide area, at its
/// top on a tall one, and the panels in the rest, in rows. The grid is the one whose cells are the
/// nearest to square, weighed by the cells it would leave empty; a last row with fewer panels shares
/// its width among them, so none of the area is left blank.
pub(super) fn mosaic_cells((x, y, w, h): Cell, n: usize, gap: f64) -> (Cell, Vec<Cell>) {
    let (key, (rx, ry, rw, rh)) = if w >= h {
        let kw = KEY_MAP_SHARE * w;
        ((x, y, kw, h), (x + kw + gap, y, w - kw - gap, h))
    } else {
        let kh = KEY_MAP_SHARE * h;
        ((x, y, w, kh), (x, y + kh + gap, w, h - kh - gap))
    };
    let width = |cols: usize| (rw - gap * (cols - 1) as f64) / cols as f64;
    let height = |cols: usize| {
        let rows = n.div_ceil(cols);
        (rh - gap * (rows - 1) as f64) / rows as f64
    };
    // How far from square (the longer side over the shorter), by the grid's cells per panel.
    let cost = |cols: usize| {
        let (w, h) = (width(cols), height(cols));
        let oblong = if w > 0.0 && h > 0.0 { (w / h).max(h / w) } else { f64::INFINITY };
        oblong * (cols * n.div_ceil(cols)) as f64 / n as f64
    };
    let cols = (1..=n.max(1)).min_by(|&a, &b| cost(a).total_cmp(&cost(b))).unwrap_or(1);
    let ch = height(cols);
    let cells = (0..n)
        .map(|i| {
            let in_row = cols.min(n - i / cols * cols);
            let cw = width(in_row);
            (rx + (i % cols) as f64 * (cw + gap), ry + (i / cols) as f64 * (ch + gap), cw, ch)
        })
        .collect();
    (key, cells)
}

/// Adds each panel's frame in its cell at its view, numbers it in its top left corner on a white
/// plate, and has the key map `key` outline them all, numbered in the same order.
pub(super) fn add_panels(l: &mut Layout, map: &str, key: u32, cells: &[Cell], views: &[(Coord, f64)], k: f64, ink: Rgba) {
    let outlined: Vec<ExtentIndicator> = cells
        .iter()
        .zip(views)
        .enumerate()
        .map(|(i, (&cell, &(center, scale)))| {
            let of = l.add(
                format!("Panel {}", i + 1),
                cell,
                ElementKind::MapFrame {
                    map: map.to_string(),
                    center,
                    scale,
                    shape: FrameShape::Rectangle,
                    grid: None,
                    sections: Vec::new(),
                    extent_of: None,
                    extent_color: rustgis_map::layout::INDICATOR_COLOR,
                    extent_width: rustgis_map::layout::INDICATOR_WIDTH,
                    more_extents: Vec::new(),
                    extent_numbers: false,
                    border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
                    border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
                    bearing: 0.0,
                    pitch: 0.0,
                },
            );
            ExtentIndicator { of, color: rustgis_map::layout::INDICATOR_COLOR, width: rustgis_map::layout::INDICATOR_WIDTH }
        })
        .collect();
    let pt = 10.0 * k;
    let (white, clear) = (Rgba::rgb(0xFF, 0xFF, 0xFF), Rgba::new(0, 0, 0, 0));
    let line = crate::render::layout::line_pitch_mm(pt);
    let (w, h) = (6.0 * k, line + k);
    for (i, &(x, y, ..)) in cells.iter().enumerate() {
        let (x, y, n) = (x + 1.5 * k, y + 1.5 * k, i + 1);
        l.add(format!("Panel {n} Box"), (x, y, w, h), pub_box(white, clear, 0.0));
        let number = pub_text(Broken::from(vec![n.to_string()]), pt, ink, true, TextAlign::Center);
        l.add(format!("Panel {n} Number"), (x, y + 0.5 * k, w, line), number);
    }
    if let Some(e) = l.element_mut(key) {
        e.kind.set_extent_indicators(outlined);
        if let ElementKind::MapFrame { extent_numbers, .. } = &mut e.kind {
            *extent_numbers = true;
        }
    }
}

/// The side (mm) of the square a number on the key map takes: a mosaic's one digit, drawn bold at
/// about 13 points, with its halo.
const NUMBER_ZONE_MM: f64 = 6.0;

/// The square around each panel's number on the key map, in page millimetres, with the panel's
/// number: no surround goes there. The key map is at `center` and `scale`, in `key` on the page.
pub(super) fn number_zones(
    map: &rustgis_map::Map,
    center: Coord,
    scale: f64,
    (x, y, w, h): Cell,
    cells: &[Cell],
    views: &[(Coord, f64)],
) -> Vec<(usize, Cell)> {
    cells
        .iter()
        .zip(views)
        .enumerate()
        .filter_map(|(i, (&(.., cw, ch), &(at, of)))| {
            let (nx, ny) = crate::render::layout::extent_number_mm(map, center, scale, (w, h), (at, of, (cw, ch)))?;
            let half = NUMBER_ZONE_MM / 2.0;
            Some((i + 1, (x + nx - half, y + ny - half, NUMBER_ZONE_MM, NUMBER_ZONE_MM)))
        })
        .collect()
}

/// The warning for the numbers a surround still covers, having found no other place: one, naming
/// their panels and what covers them. `covers` are the surrounds, by name and place.
pub(super) fn covered_numbers_warning(numbers: &[(usize, Cell)], covers: &[(&str, Cell)]) -> Option<String> {
    let over = |zone: Cell| covers.iter().filter(move |(_, r)| overlap_area(&[zone, *r]) > 0.0);
    let hidden: Vec<String> = numbers.iter().filter(|n| over(n.1).next().is_some()).map(|n| n.0.to_string()).collect();
    let by: Vec<&str> =
        covers.iter().filter(|(_, r)| numbers.iter().any(|n| overlap_area(&[n.1, *r]) > 0.0)).map(|(name, _)| *name).collect();
    let (by, named) = (by.join(" and the "), hidden.join(", "));
    match hidden.len() {
        0 => None,
        1 => Some(format!("1 panel number on the key map is covered by the {by}, which found no other place: panel {named}")),
        n => Some(format!("{n} panel numbers on the key map are covered by the {by}, which found no other place: panels {named}")),
    }
}

/// The warning naming the panels the key map draws no number for, their middle off what it shows
/// (past its edges, or on the globe's far side). `numbers` are the ones it draws.
pub(super) fn unnumbered_panels_warning(numbers: &[(usize, Cell)], panels: usize) -> Option<String> {
    let out: Vec<String> = (1..=panels).filter(|n| numbers.iter().all(|drawn| drawn.0 != *n)).map(|n| n.to_string()).collect();
    let named = out.join(", ");
    match out.len() {
        0 => None,
        1 => Some(format!("1 panel isn't numbered on the key map, its middle outside what the key map shows: panel {named}")),
        n => Some(format!("{n} panels aren't numbered on the key map, their middles outside what the key map shows: panels {named}")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Style, landscape_suits};
    use super::{Extent, covered_numbers_warning, panels_extent};

    #[test]
    fn the_globes_run_of_longitudes_past_180_is_kept_whole() {
        // The shortest run holding both starts at 170 and ends at 460, a tenth more on each side.
        let panels = [Extent::new(-170.0, 70.0, 100.0, 80.0), Extent::new(170.0, 70.0, 179.0, 80.0)];
        let around = panels_extent(&panels, true);
        assert_eq!((around.min_x, around.max_x), (141.0, 489.0));
    }

    #[test]
    fn a_page_turns_to_suit_a_mosaics_key_map() {
        // A wide row of panels: a classic sheet gains from landscape, a mosaic's key map doesn't.
        assert!(landscape_suits(0.1, 210.0, 297.0, Style::Classic));
        assert!(!landscape_suits(0.1, 210.0, 297.0, Style::Mosaic));
    }

    #[test]
    fn the_covered_numbers_share_one_counted_warning() {
        let numbers = [(1, (0.0, 0.0, 6.0, 6.0)), (2, (20.0, 0.0, 6.0, 6.0)), (3, (60.0, 0.0, 6.0, 6.0))];
        let said = |covers: &[(&str, (f64, f64, f64, f64))]| covered_numbers_warning(&numbers, covers);
        assert_eq!(said(&[("legend", (40.0, 0.0, 10.0, 10.0))]), None);
        assert_eq!(
            said(&[("legend", (22.0, 2.0, 10.0, 10.0))]).as_deref(),
            Some("1 panel number on the key map is covered by the legend, which found no other place: panel 2")
        );
        // Two surrounds, one of them over two numbers, the other over one of those again.
        assert_eq!(
            said(&[("legend", (0.0, 0.0, 30.0, 10.0)), ("scale bar", (1.0, 1.0, 2.0, 2.0))]).as_deref(),
            Some("2 panel numbers on the key map are covered by the legend and the scale bar, which found no other place: panels 1, 2")
        );
    }
}
