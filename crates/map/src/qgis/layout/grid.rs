//! A QGIS map item's grids (the last part of piece 12b of #882): the first one shown becomes its
//! frame's grid, a graticule when its coordinate system is in degrees, else a measured grid in
//! it. What RustGIS's grid draws differently, and the grids past the first, are said.

use super::surround::{HAIRLINE_PT, symbol_color, symbol_not_plain, symbol_number, symbol_prop};
use super::*;
use crate::layout::{
    CoordFormat, GRID_LABEL_PT, Grid, GridEdges, GridKind, GridStyle, LAYOUT_TEXT_SIZE, LabelPosition, MAX_GRATICULE_STEP, MAX_GRID_CRS,
    MAX_GRID_WIDTH, MAX_MEASURED_STEP, MAX_TICK_MM, MIN_MEASURED_STEP, Orientation, PT_PER_MM,
};

/// What a map item's grids count in the layouts' notes, one count a grid.
#[derive(Default)]
pub(super) struct Counts {
    past: usize,
    marks: usize,
    frames: usize,
    ticks_out: usize,
    tick_sides: usize,
    frame_pens: usize,
    outside: usize,
    directions: usize,
    formats: usize,
    decimals: usize,
    fonts: usize,
    sizes: usize,
    steps: usize,
    offsets: usize,
    fitted: usize,
    symbols: usize,
    clamped: usize,
    blended: usize,
    turned: usize,
    datum: usize,
    unread_crs: usize,
    fine: usize,
    unchecked: usize,
    paper: usize,
    kinds: usize,
    askew: usize,
    odd: usize,
    /// What reading its labels' size noted.
    notes: Report,
}

impl Counts {
    pub(super) fn say(&self, report: &mut Report) {
        let skipped = [
            (self.past, "map grids past the first one shown on a map item, which a frame draws"),
            (self.frames, "map grids' zebra, line border and nautical frames"),
        ];
        for (n, what) in skipped {
            if n > 0 {
                report.skipped("", format!("its print layouts' {what} ({n})"));
            }
        }
        let approximated = [
            (self.marks, "map grids of crosses or markers, drawn as lines"),
            (self.ticks_out, "map grids' ticks outside their map or across its edge, drawn inside it"),
            (self.tick_sides, "map grids' ticks on some sides only, or showing some coordinates only, drawn on all four for all"),
            (self.frame_pens, "map grids' ticks in a colour or width of their own, drawn as their lines"),
            (self.outside, "map grids' annotations outside their map on some edges and inside it on others, all drawn inside"),
            (
                self.directions,
                "map grids' annotations upright along the top or bottom, over, on or under their ticks, descending, or turned differently left and right, as RustGIS turns them",
            ),
            (
                self.formats,
                "map grids' annotations by an expression, in plain decimals or in degrees and minutes (and seconds), which QGIS writes otherwise, or in degrees on a measured grid, in RustGIS's nearest format",
            ),
            (self.decimals, "map grids' annotations' decimals, as many as the step needs"),
            (self.fonts, "map grids' annotations in a font, colour or style of their own, in RustGIS's grid labels' font and colour"),
            (self.sizes, "map grids' annotation sizes outside 4 to 100 pt, drawn at the nearest"),
            (self.steps, "map grids with lines one way only, drawn at one step both ways"),
            (
                self.paper,
                "map grids spaced in millimetres or centimetres on the page, their lines at round map coordinates and labelled with them rather than from the map's corner on the page",
            ),
            (self.offsets, "map grids' offsets, their lines drawn from zero"),
            (
                self.fitted,
                "map grids fitted to the page, or spaced on it in a coordinate system other than their map's, given a step of RustGIS's to fit",
            ),
            (self.symbols, "map grids' lines dashed, of several layers or of another kind, drawn plain"),
            (
                self.clamped,
                "map grids' steps, line widths or tick lengths brought within RustGIS's (1 m to 10,000 km or up to 90°, 10 pt, 20 mm)",
            ),
            (self.blended, "map grids' blending modes, drawn normally"),
            (self.turned, "map grids' annotations or ticks set to turn with a turned map, drawn as RustGIS draws them"),
            (self.datum, "map grids of latitudes and longitudes in a system other than WGS 84, drawn as WGS 84's"),
            (self.unread_crs, "map grids in a coordinate system that doesn't read, drawn in their map's or by their extent"),
            (
                self.fine,
                "map grids finer than RustGIS draws (more than 100 lines across a measured grid, 200 latitudes or longitudes, or less than 0.001° apart), drawn wider or cut there",
            ),
            (self.unchecked, "map grids whose map's extent doesn't convert to their coordinate system, how fine they draw unchecked"),
            (self.kinds, "map grids' annotations on a turned map's sides set to latitudes or longitudes only, showing both"),
            (
                self.askew,
                "map grids' annotations on sides set to latitudes or longitudes only, on a map their lines cross askew, labelled as if straight: a side kept shows both kinds, one left off neither",
            ),
            (self.odd, "map grids' settings that don't read, drawn as RustGIS's"),
        ];
        for (n, what) in approximated {
            if n > 0 {
                report.approximated("", format!("its print layouts' {what} ({n})"));
            }
        }
        report.merge_as("print layouts", &self.notes);
    }
}

/// The map item's frame's grid: its first grid shown (`show` other than 0). Those switched off,
/// and those past the first, are counted. `map_crs` is the system the map item shows its extent
/// in (its own, else the project's), `per_mm` its map units a millimetre across the page, `turn`
/// the map's rotation in degrees (QGIS's `mapRotation`).
pub(super) fn map_grid(
    item: Node,
    map_crs: Option<&str>,
    extent: [f64; 4],
    per_mm: Option<f64>,
    turn: f64,
    tally: &mut Tally,
) -> Option<Grid> {
    let mut grid = None;
    for g in item.children().filter(|c| c.has_tag_name("ComposerMapGrid")) {
        // A grid switched off is said as one, as an overview switched off is.
        let step = |k: &str| num(g, k).is_some_and(|i| i > 0.0);
        if g.attribute("show") == Some("0") {
            tally.overviews_off += 1;
        } else if int(g, "unit") != Some(3) && !step("intervalX") && !step("intervalY") {
            // A step of none either way (a new grid's) draws no lines in QGIS: nothing to carry
            // over. (A step one way only draws that way's lines.) Its zebra or line border frame
            // is still drawn, a band along the map's edge: said as left out.
            tally.grid.frames += usize::from(matches!(int(g, "gridFrameStyle"), Some(1 | 5..=7)));
            continue;
        } else if grid.is_some() {
            tally.grid.past += 1;
        } else {
            grid = Some(read_grid(g, map_crs, extent, per_mm, turn, &mut tally.grid));
        }
    }
    grid
}

/// An attribute as a whole number (QGIS's enums and flags).
fn int(n: Node, k: &str) -> Option<i64> {
    num(n, k).filter(|v| v.fract() == 0.0 && v.abs() < 1e9).map(|v| v as i64)
}

fn read_grid(g: Node, map_crs: Option<&str>, extent: [f64; 4], per_mm: Option<f64>, turn: f64, counts: &mut Counts) -> Grid {
    use rustgis_data::raster::Crs;
    // Its coordinate system: its own, else its map's (each read by its code, else its PROJ
    // string, as a custom system's code doesn't read). One that doesn't read, or longer than a
    // grid keeps, is said, its map's taken (or its extent's, below).
    let parse = |c: &str| (c.chars().count() <= MAX_GRID_CRS).then(|| Crs::parse(c).ok()).flatten();
    let own = g.children().find(|c| c.has_tag_name("spatialrefsys")).and_then(readable_crs);
    let own_read = own.as_deref().and_then(parse);
    let map_read = map_crs.and_then(parse);
    counts.unread_crs +=
        usize::from((own.is_some() && own_read.is_none()) || (own_read.is_none() && map_crs.is_some() && map_read.is_none()));
    let (code, crs) = match own_read {
        Some(c) => (own.clone(), Some(c)),
        None => (map_crs.map(str::to_string), map_read),
    };
    // Its map's own when it names none, or the same system however each spells it (one putting
    // the map's extent where the other does): a step on the page converts to its units.
    let same_system =
        own_read.is_none() || own_read == map_read || matches!((own_read, map_read), (Some(o), Some(m)) if same_at(extent, m, o));
    // A system that doesn't read (or none at all) is taken from the extent: degrees when it fits
    // the Earth's.
    let in_degrees = match crs {
        Some(c) => c.is_geographic(),
        None => extent[0] >= -180.0 && extent[2] <= 180.0 && extent[1] >= -90.0 && extent[3] <= 90.0,
    };
    let kind = if in_degrees { GridKind::Graticule } else { GridKind::Measured };
    // (A custom system's code is 0: its PROJ string names its datum, WGS 84's itself rather than
    // shifted to it.)
    let wgs84 = |c: Crs| {
        c.epsg() == 4326
            || c.custom_def().is_some_and(|d| {
                let def = d.proj4.to_ascii_lowercase();
                !def.contains("+towgs84") && (def.contains("+datum=wgs84") || def.contains("+ellps=wgs84"))
            })
    };
    counts.datum += usize::from(crs.is_some_and(|c| c.is_geographic() && !wgs84(c)));
    // A measured grid names its system, so it draws in it whatever the map's is; a graticule is
    // WGS 84's latitudes and longitudes.
    let grid_crs = code.filter(|_| kind == GridKind::Measured && crs.is_some());
    // Its lines run askew across the frame when the map's edges aren't its lines (a graticule on
    // a conic map, a measured grid in a system turned from its map's): parallels and meridians,
    // or northings and eastings, may then cross any side. Neither can be told when its map's
    // system doesn't read, nor is converted.
    let askew = match (kind, map_read) {
        (GridKind::Graticule, Some(m)) => !m.is_geographic() && !aligned(extent, m, None),
        (GridKind::Measured, Some(m)) => !same_system && !aligned(extent, m, crs),
        (_, None) => false,
    };

    // Its step: in its system's units (0), or in millimetres (1) or centimetres (2) on the page,
    // converted when its system is its map's; fitted to the page (3), RustGIS's own.
    let (ix, iy) = (num(g, "intervalX").unwrap_or(0.0), num(g, "intervalY").unwrap_or(0.0));
    let unit = int(g, "unit").unwrap_or(0);
    let page_mm = match unit {
        1 => Some(1.0),
        2 => Some(10.0),
        _ => None,
    };
    // (A grid of no step either way in map units or on the page draws nothing, and isn't read;
    // one of a step one way only draws that way's lines, here at that step both ways.)
    let given = if ix > 0.0 { ix } else { iy };
    // Map units per unit of its interval, as two factors: its page's millimetres or centimetres
    // and the map's scale, or as it is. (Multiplied one at a time: their product rounds otherwise.)
    let scale = match (unit, page_mm, per_mm) {
        (0, ..) => Some((1.0, 1.0)),
        (_, Some(mm), Some(per_mm)) if same_system => Some((mm, per_mm)),
        _ => None,
    };
    let converted = scale.filter(|_| given > 0.0);
    let step = match converted {
        Some((mm, per_mm)) => {
            // QGIS draws a page's grid from the map's lower left corner on the page, labelled with the
            // page's distance from there: RustGIS's lines are at round map coordinates.
            counts.paper += usize::from(unit != 0);
            given * mm * per_mm
        }
        None => {
            counts.fitted += 1;
            0.0
        }
    };
    // Its step across (`intervalY`, between the lines that run across) when it differs from `intervalX`'s.
    let differ = ix > 0.0 && iy > 0.0 && (ix - iy).abs() > 1e-9 * ix.max(iy);
    let step_y = converted.filter(|_| differ).map(|(mm, per_mm)| iy * mm * per_mm);
    // Lines one way only: drawn at one step both ways. (Two steps that don't convert are said as
    // a fitted step.)
    counts.steps += usize::from(unit != 3 && (ix <= 0.0 || iy <= 0.0));
    counts.offsets += usize::from(num(g, "offsetX").is_some_and(|v| v != 0.0) || num(g, "offsetY").is_some_and(|v| v != 0.0));
    let within = |step: f64, positive: bool| match kind {
        GridKind::Graticule if positive && step == 0.0 => f64::MIN_POSITIVE,
        GridKind::Graticule => step.min(MAX_GRATICULE_STEP),
        GridKind::Measured if positive => step.clamp(MIN_MEASURED_STEP, MAX_MEASURED_STEP),
        GridKind::Measured => 0.0,
    };
    let mut clamped = within(step, converted.is_some()) != step || step_y.is_some_and(|y| within(y, true) != y);
    let step = within(step, converted.is_some());
    // (Two brought to one limit are one step.)
    let step_y = step_y.map(|y| within(y, true)).filter(|y| *y != step);
    // Finer than RustGIS draws, over its map's extent in its own system: a measured grid widened
    // past 100 lines across, a graticule drawn from 0.001° apart and cut at 200 longitudes, and 400
    // lines in all (its latitudes alone, with a step across of their own).
    // (Neither system reading, the grid is drawn by its extent as it is.)
    let span = match (kind, map_read, own_read) {
        (_, None, None) => Some(extent),
        (GridKind::Measured, ..) => extent_in(extent, map_read, crs),
        (GridKind::Graticule, ..) => extent_in(extent, map_read, None),
    };
    let fine = step > 0.0
        && match kind {
            // (A measured grid's step each way is widened by the longer side of its map.)
            GridKind::Measured => span.is_some_and(|e| (e[2] - e[0]).max(e[3] - e[1]) / step_y.map_or(step, |y| y.min(step)) > 100.0),
            GridKind::Graticule => {
                let across = step_y.unwrap_or(step);
                let lines = |a: f64, b: f64, step: f64| {
                    let s = step.max(0.001);
                    ((b + s * 1e-9) / s).floor() - (a / s).floor() + 1.0
                };
                // The latitudes have a budget of their own when their step is (#4019).
                step.min(across) < 0.001
                    || span.is_some_and(|e| {
                        let (longitudes, latitudes) = (lines(e[0], e[2], step), lines(e[1], e[3], across));
                        longitudes > 200.0 || latitudes + (if step_y.is_some() { 0.0 } else { longitudes }) > 400.0
                    })
            }
        };
    counts.fine += usize::from(fine);
    // Its map's extent not converting to its system, how fine it draws can't be told: said.
    counts.unchecked += usize::from(step > 0.0 && !fine && span.is_none());

    // Its frame: ticks inside (2), outside (3) or across (4) the map's edge, which RustGIS draws
    // inside; a zebra, a line border or nautical (1, 5 to 7), left out.
    let frame = int(g, "gridFrameStyle").unwrap_or(0);
    let ticks = matches!(frame, 2..=4);
    // (A margin moves its frame off the map's edge.)
    counts.ticks_out += usize::from(matches!(frame, 3 | 4) || (ticks && num(g, "gridFrameMargin").is_some_and(|m| m != 0.0)));
    counts.frames += usize::from(matches!(frame, 1 | 5..=7));
    // Ticks on some sides only, or a side's showing latitudes or longitudes only (its divisions).
    let divisions = ["left", "right", "top", "bottom"].iter().any(|s| int(g, &format!("{s}FrameDivisions")).is_some_and(|d| d != 0));
    counts.tick_sides += usize::from(ticks && (divisions || int(g, "gridFrameSideFlags").is_some_and(|f| f & 15 != 15)));
    // Lines (0), crosses (1), markers (2), or its frame and annotations only (3).
    let shape = int(g, "gridStyle").unwrap_or(0);
    counts.marks += usize::from(matches!(shape, 1 | 2));
    let mut odd = !(0..=3).contains(&shape) || !(0..=7).contains(&frame);
    let style = match (shape, ticks) {
        (3, _) => GridStyle::Ticks,
        (_, true) => GridStyle::LinesAndTicks,
        (_, false) => GridStyle::Lines,
    };
    let tick_length = if ticks {
        let w = num(g, "gridFrameWidth").unwrap_or(2.0);
        clamped |= !(0.0..=MAX_TICK_MM).contains(&w);
        w.clamp(0.0, MAX_TICK_MM)
    } else if style == GridStyle::Ticks {
        // Its annotations alone: no ticks.
        0.0
    } else {
        crate::layout::Grid::default().tick_length
    };

    // Its lines' colour and width, in layout points; a width in map units can't be compared, and
    // is said with the line's other differences.
    let line_color = symbol_color(g, "lineStyle").unwrap_or(Rgba::rgb(0, 0, 0));
    let line_mm = match symbol_number(g, "lineStyle", "line_width") {
        Some(w) => match symbol_prop(g, "lineStyle", "line_width_unit").unwrap_or_default().to_ascii_lowercase().as_str() {
            "mm" | "" => Some(w),
            "point" => Some(w * 25.4 / 72.0),
            "pixel" => Some(w * 25.4 / 96.0),
            "inch" => Some(w * 25.4),
            _ => None,
        },
        None => Some(0.3),
    };
    // (Its frame and annotations alone draw no lines.)
    counts.symbols += usize::from(style != GridStyle::Ticks && (line_mm.is_none() || symbol_not_plain(g, "lineStyle")));
    let line_mm = line_mm.unwrap_or(0.3);
    // Its frame's pen, which draws its ticks: the grid's ticks alone take it, ticks with lines
    // the lines', a pen of its own said.
    let pen_color = g.attribute("gridFramePenColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
    let pen_mm = num(g, "gridFramePenThickness").unwrap_or(0.3);
    clamped |= pen_mm < 0.0 || line_mm < 0.0;
    let (pen_mm, line_mm) = (pen_mm.max(0.0), line_mm.max(0.0));
    let (color, mm) = if style == GridStyle::Ticks { (pen_color, pen_mm) } else { (line_color, line_mm) };
    counts.frame_pens += usize::from(style == GridStyle::LinesAndTicks && (pen_color != line_color || (pen_mm - line_mm).abs() > 1e-9));
    // A hairline (width 0) is drawn a pixel wide, as QGIS draws one.
    let width = if mm > 0.0 { mm * PT_PER_MM } else { HAIRLINE_PT };
    clamped |= width > MAX_GRID_WIDTH;
    let width = width.min(MAX_GRID_WIDTH);
    counts.clamped += usize::from(clamped);
    for s in ["left", "right", "top", "bottom"].into_iter().filter(|_| g.attribute("showAnnotation") == Some("1")) {
        let at = |k: &str| int(g, &format!("{s}Annotation{k}"));
        odd |= at("Display").is_some_and(|d| !(0..=3).contains(&d))
            || at("Position").is_some_and(|d| !(0..=1).contains(&d))
            || at("Direction").is_some_and(|d| !(0..=6).contains(&d));
    }
    counts.odd += usize::from(odd);

    counts.blended += usize::from(int(g, "blendMode").is_some_and(|b| b != 0));
    counts.turned += usize::from(g.attribute("rotatedAnnotationsEnabled") == Some("1") || g.attribute("rotatedTicksEnabled") == Some("1"));

    let mut grid = Grid {
        step,
        step_y,
        color,
        labels: g.attribute("showAnnotation") == Some("1"),
        style,
        tick_length,
        width,
        kind,
        crs: grid_crs,
        ..Grid::default()
    };
    if grid.labels {
        annotations(g, &mut grid, turn, askew, counts);
    }
    grid
}

/// A grid's annotations: the sides showing them, their direction, format and size.
fn annotations(g: Node, grid: &mut Grid, turn: f64, askew: bool, counts: &mut Counts) {
    // Each side's display: all (0), latitudes only (1), longitudes only (2) or none (3). RustGIS
    // labels the lines crossing each side of the frame: longitudes (eastings) the top and bottom,
    // latitudes (northings) the left and right on a map facing north or south, the other way
    // round on one turned a quarter. On a map turned otherwise both cross every side, so a side of
    // one kind only shows both, said. Lines askew may cross a side of the other kind too: a side
    // of one kind only is said there, labelled as its lines are straight.
    let side = |s: &str, k: &str| int(g, &format!("{s}Annotation{k}"));
    let display = |s: &str| side(s, "Display").unwrap_or(0);
    let across = |s: &str| matches!(display(s), 0 | 2);
    let along = |s: &str| matches!(display(s), 0 | 1);
    let quarter = turn.rem_euclid(180.0);
    let one_kind = ["top", "bottom", "left", "right"].iter().any(|s| matches!(display(s), 1 | 2));
    let straight = quarter < 1e-6 || 180.0 - quarter < 1e-6 || (quarter - 90.0).abs() < 1e-6;
    counts.askew += usize::from(askew && straight && one_kind);
    grid.edges = if quarter < 1e-6 || 180.0 - quarter < 1e-6 {
        GridEdges { top: across("top"), bottom: across("bottom"), left: along("left"), right: along("right") }
    } else if (quarter - 90.0).abs() < 1e-6 {
        GridEdges { top: along("top"), bottom: along("bottom"), left: across("left"), right: across("right") }
    } else {
        let any = |s: &str| matches!(display(s), 0..=2);
        counts.kinds += usize::from(one_kind);
        GridEdges { top: any("top"), bottom: any("bottom"), left: any("left"), right: any("right") }
    };
    let shown: Vec<&str> = [("left", grid.edges.left), ("right", grid.edges.right), ("bottom", grid.edges.bottom), ("top", grid.edges.top)]
        .into_iter()
        .filter_map(|(s, on)| on.then_some(s))
        .collect();
    // Inside the map (0) or outside it (1, QGIS's default). RustGIS writes a grid's labels all
    // inside or all outside (#3847): outside when every edge shown has them there, else inside.
    let outside = shown.iter().filter(|s| side(s, "Position").unwrap_or(1) == 1).count();
    if outside == shown.len() && !shown.is_empty() {
        grid.label_position = LabelPosition::Outside;
    } else {
        counts.outside += usize::from(outside > 0);
    }
    // Their direction: across (0), up (1), down (2), along their side (3), or over, on or under
    // their ticks (4 to 6). RustGIS writes the top and bottom's across, and the left and right's
    // across or up, both alike.
    let mut odd = false;
    let mut sides = Vec::new();
    for s in &shown {
        let d = side(s, "Direction").unwrap_or(0);
        match *s {
            // (One past QGIS's is said as a setting that doesn't read.)
            "top" | "bottom" => odd |= matches!(d, 1 | 2 | 4..=6),
            _ => {
                odd |= matches!(d, 2 | 4..=6);
                sides.push(matches!(d, 1..=3));
            }
        }
    }
    odd |= sides.windows(2).any(|w| w.first() != w.get(1));
    counts.directions += usize::from(odd);
    grid.label_orientation = if sides.first() == Some(&true) { Orientation::Vertical } else { Orientation::Horizontal };

    // Their format: decimal (0), with a suffix (3); degrees and minutes (1, 4, 5) or with seconds
    // (2, 6, 7), with a suffix, without (4, 6) or padded (5, 7); an expression (8).
    let format = int(g, "annotationFormat").unwrap_or(0);
    match grid.kind {
        GridKind::Graticule => {
            (grid.format, grid.hemisphere) = match format {
                0 => (CoordFormat::Decimal, false),
                3 => (CoordFormat::Decimal, true),
                4 | 6 => (CoordFormat::Dms, false),
                1..=7 => (CoordFormat::Dms, true),
                _ => (CoordFormat::Decimal, false),
            };
            // QGIS writes plain decimals without a degree sign, and minutes and seconds unpadded
            // and always, which RustGIS pads and leaves out where the step doesn't need them:
            // only decimals with a suffix are written alike.
            counts.formats += usize::from(format != 3);
            // Decimal degrees show as many decimals as the step needs, seconds none.
            let precision = int(g, "annotationPrecision").unwrap_or(3);
            let steps = [Some(grid.step), grid.step_y];
            counts.decimals += usize::from(match format {
                0 | 3 => steps.into_iter().flatten().any(|s| s > 0.0 && precision != decimals(s)),
                2 | 6 | 7 => precision != 0,
                _ => false,
            });
        }
        GridKind::Measured => {
            // A measured grid's labels show as many decimals as the step needs (a fitted step's
            // none): QGIS's decimal format at that many.
            counts.formats += usize::from(format != 0);
            let precision = int(g, "annotationPrecision").unwrap_or(3);
            let steps = [Some(grid.step), grid.step_y];
            let differs = steps.into_iter().flatten().any(|s| precision != if s > 0.0 { decimals(s) } else { 0 });
            counts.decimals += usize::from(format == 0 && differs);
        }
    }

    // Their text: its size, and a font, colour or style other than RustGIS's grid labels'.
    let Some(s) = child(g, "text-style") else {
        older_font(g, grid, counts);
        return;
    };
    let unit = s.attribute("fontSizeUnit").unwrap_or("Point");
    let size = labels::points(num(s, "fontSize").unwrap_or(10.0), unit, "map grid annotation sizes", "", &mut counts.notes);
    let kept = size.clamp(*LAYOUT_TEXT_SIZE.start(), *LAYOUT_TEXT_SIZE.end());
    counts.sizes += usize::from(kept != size);
    grid.label_size = if (kept - GRID_LABEL_PT).abs() < 1e-9 { GRID_LABEL_PT } else { kept };
    let (bold, italic) = labels::bold_italic(s);
    let c = s.attribute("textColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
    let dark = c.r() <= 0x40 && c.g() <= 0x40 && c.b() <= 0x40 && c.a() == 255 && num(s, "textOpacity").is_none_or(|o| o >= 1.0);
    let font = s.attribute("fontFamily").map(str::trim).is_some_and(|f| !f.is_empty() && !annotation::generic(f));
    let styled = bold
        || italic
        || s.attribute("fontUnderline") == Some("1")
        || s.attribute("fontStrikeout") == Some("1")
        || child(s, "text-buffer").is_some_and(|n| n.attribute("bufferDraw") == Some("1"))
        || child(s, "shadow").is_some_and(|n| n.attribute("shadowDraw") == Some("1"))
        || child(s, "background").is_some_and(|n| n.attribute("shapeDraw") == Some("1"));
    counts.fonts += usize::from(!dark || font || styled);
}

/// The decimals a graticule's decimal labels show on lines `step` degrees apart, as RustGIS
/// writes them: the fewest (0 to 3) that write a multiple of it exactly, else 4.
fn decimals(step: f64) -> i64 {
    (0..4i64)
        .find(|&n| {
            let k = step * 10f64.powi(n as i32);
            (k - k.round()).abs() < 1e-6
        })
        .unwrap_or(4)
}

/// QGIS 3's older grids' annotation font (`annotationFont`, Qt's `family,points,pixels,hint,
/// weight,italic,underline,strikeout,…`) and colour (`annotationFontColor`), before their text style.
fn older_font(g: Node, grid: &mut Grid, counts: &mut Counts) {
    let font = g.attribute("annotationFont").unwrap_or_default();
    let parts: Vec<&str> = font.split(',').map(str::trim).take(8).collect();
    let field = |i: usize| parts.get(i).and_then(|p| p.parse::<f64>().ok()).filter(|p| p.is_finite());
    let family = parts.first().copied().unwrap_or_default();
    if let Some(size) = field(1).filter(|p| *p > 0.0).or(field(2).filter(|p| *p > 0.0).map(|p| p * 0.75)) {
        let kept = size.clamp(*LAYOUT_TEXT_SIZE.start(), *LAYOUT_TEXT_SIZE.end());
        counts.sizes += usize::from(kept != size);
        grid.label_size = if (kept - GRID_LABEL_PT).abs() < 1e-9 { GRID_LABEL_PT } else { kept };
    }
    // Its weight bold (Qt 5's 75, Qt 6's 700), italic, underlined or struck through.
    let weight = field(4).unwrap_or(50.0);
    let styled = (weight > 50.0 && weight < 100.0) || weight > 500.0 || [5, 6, 7].iter().any(|&i| field(i).is_some_and(|v| v != 0.0));
    let c = g.attribute("annotationFontColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
    let dark = c.r() <= 0x40 && c.g() <= 0x40 && c.b() <= 0x40 && c.a() == 255;
    counts.fonts += usize::from(!dark || styled || (!family.is_empty() && !annotation::generic(family)));
}

/// A coordinate system element's (`<spatialrefsys>`, or one holding it) system as a grid reads
/// it: its code when that reads, else its WKT or PROJ string when that does (a custom system's
/// code, `USER:…`, doesn't), else its code as written, to be said as unread.
pub(super) fn readable_crs(node: Node) -> Option<String> {
    use rustgis_data::raster::Crs;
    let srs = if node.has_tag_name("spatialrefsys") { Some(node) } else { node.descendants().find(|d| d.has_tag_name("spatialrefsys")) }?;
    let text = |tag: &str| child(srs, tag).and_then(|n| n.text()).map(str::trim).filter(|t| !t.is_empty());
    let named: Vec<&str> = [text("authid").filter(|a| a.contains(':')), text("wkt"), text("proj4")].into_iter().flatten().collect();
    named.iter().find(|c| c.chars().count() <= MAX_GRID_CRS && Crs::parse(c).is_ok()).or(named.first()).map(|c| c.to_string())
}

/// Whether `extent`'s edges (in `from`'s system) run along `to`'s lines (longitude/latitude when
/// none): its left and right edges each at one x, its top and bottom each at one y, within a
/// millionth of its size there. One that doesn't convert is taken as aligned, not to say a loss
/// that can't be told.
fn aligned(extent: [f64; 4], from: rustgis_data::raster::Crs, to: Option<rustgis_data::raster::Crs>) -> bool {
    let Ok(from) = from.transformer() else { return true };
    let to = match to.map(|c| c.transformer()) {
        Some(Ok(t)) => Some(t),
        Some(Err(_)) => return true,
        None => None,
    };
    let [x0, y0, x1, y1] = extent;
    let (xm, ym) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let at = |x: f64, y: f64| {
        from.to_lonlat(rustgis_geom::Coord::new(x, y)).and_then(|ll| match &to {
            Some(t) => t.from_lonlat(ll),
            None => Some(ll),
        })
    };
    let points: Option<Vec<_>> = [(x0, y0), (x0, ym), (x0, y1), (x1, y0), (x1, ym), (x1, y1), (xm, y0), (xm, y1)]
        .into_iter()
        .map(|(x, y)| at(x, y).filter(|c| c.x.is_finite() && c.y.is_finite()))
        .collect();
    let Some([l0, lm, l1, r0, rm, r1, b, t]) = points.as_deref().and_then(|p| <[_; 8]>::try_from(p).ok()) else { return true };
    let size = (r0.x - l0.x).abs().max((l1.y - l0.y).abs());
    let near = |a: f64, b: f64| (a - b).abs() <= size * 1e-6;
    near(l0.x, lm.x)
        && near(l0.x, l1.x)
        && near(r0.x, rm.x)
        && near(r0.x, r1.x)
        && near(l0.y, b.y)
        && near(l0.y, r0.y)
        && near(l1.y, t.y)
        && near(l1.y, r1.y)
}

/// Whether `a` and `b` put `extent` (in `a`'s system) in the same place: its corners and centre
/// converted from `a` to `b` land within a millionth of its size of where they are.
fn same_at(extent: [f64; 4], a: rustgis_data::raster::Crs, b: rustgis_data::raster::Crs) -> bool {
    let (Ok(a), Ok(b)) = (a.transformer(), b.transformer()) else { return false };
    let [x0, y0, x1, y1] = extent;
    let tolerance = (x1 - x0).abs().max((y1 - y0).abs()) * 1e-6;
    [(x0, y0), (x1, y0), (x0, y1), (x1, y1), ((x0 + x1) / 2.0, (y0 + y1) / 2.0)].into_iter().all(|(x, y)| {
        a.to_lonlat(rustgis_geom::Coord::new(x, y))
            .and_then(|ll| b.from_lonlat(ll))
            .is_some_and(|c| (c.x - x).abs() <= tolerance && (c.y - y).abs() <= tolerance)
    })
}

/// `extent` in `from`'s system as an extent in `to`'s (longitude/latitude when none), through
/// points along its edges; none when either doesn't convert.
fn extent_in(extent: [f64; 4], from: Option<rustgis_data::raster::Crs>, to: Option<rustgis_data::raster::Crs>) -> Option<[f64; 4]> {
    let from = from?.transformer().ok()?;
    let to = match to {
        Some(c) => Some(c.transformer().ok()?),
        None => None,
    };
    let [x0, y0, x1, y1] = extent;
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for i in 0..=8 {
        let t = f64::from(i) / 8.0;
        let (x, y) = (x0 + (x1 - x0) * t, y0 + (y1 - y0) * t);
        for (px, py) in [(x, y0), (x, y1), (x0, y), (x1, y)] {
            let Some(ll) = from.to_lonlat(rustgis_geom::Coord::new(px, py)) else { continue };
            let Some(c) = (match &to {
                Some(tr) => tr.from_lonlat(ll),
                None => Some(ll),
            }) else {
                continue;
            };
            if c.x.is_finite() && c.y.is_finite() {
                out = [out[0].min(c.x), out[1].min(c.y), out[2].max(c.x), out[3].max(c.y)];
            }
        }
    }
    (out[0] <= out[2] && out[1] <= out[3]).then_some(out)
}
