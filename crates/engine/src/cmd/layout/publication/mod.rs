//! `layout.publication`: a sheet or a figure laid out around its map.

use super::*;

mod area;
use area::*;
mod arrangement;
pub use arrangement::*;
mod coverage;
pub(in crate::cmd::layout) use coverage::*;
mod language;
use language::sheet_language;
pub use language::{PUBLICATION_LANGUAGES, SheetLanguage};
mod mosaic;
use mosaic::*;
mod parts;
use parts::*;
mod placement;
pub(crate) use placement::*;
mod sheet;
pub use sheet::*;
mod texts;
pub(crate) use texts::*;

/// A `"decimal"` parameter: `","` for a decimal comma, `"."` for a point; `None` when not given.
pub(in crate::cmd::layout) fn decimal_mark(p: &Value) -> Result<Option<bool>, String> {
    match p.get("decimal").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => match v.as_str().map(str::trim) {
            Some(",") => Ok(Some(true)),
            Some(".") => Ok(Some(false)),
            _ => Err("decimal is \".\" or \",\"".into()),
        },
    }
}

/// What a publication layout locates its area on, in the order they nest.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::cmd::layout) enum Locator {
    Inset,
    Globe,
}

/// The scale at which `map` on the globe, centred on `center`, draws a globe `d_mm` across in a
/// frame: the globe's visible disc as the renderer lays it out for the frame's camera at a probe
/// scale, its size going as one over the scale.
pub(in crate::cmd::layout) fn globe_scale(map: &rustgis_map::Map, center: Coord, d_mm: f64) -> f64 {
    const PROBE: f64 = 1e8;
    let cam = rustgis_map::layout::frame_camera(map, center, PROBE, 0.0, 0.0);
    let side = d_mm.max(1.0) * rustgis_map::layout::PT_PER_MM;
    let radius = rustgis_map::globe::Globe::new(&cam, side, side).disc_radius();
    if radius.is_finite() && radius > 0.0 {
        (PROBE * 2.0 * radius / side).clamp(rustgis_map::layout::MIN_FRAME_SCALE, rustgis_map::layout::MAX_FRAME_SCALE)
    } else {
        PROBE
    }
}

/// Whether a sheet `short` × `long` mm suits an area `aspect` times as tall as it is wide better
/// turned to landscape: the map comes out clearly wider there (by more than 3 %, portrait winning
/// a near tie), as near as the sheet's texts can be told before they are laid out (a header and a
/// footer of about 70 mm on A4 between them, a panel's title in its panel; a style with a column
/// leaves the map two thirds of the width).
pub(in crate::cmd::layout) fn landscape_suits(aspect: f64, short: f64, long: f64, style: Style) -> bool {
    let k = short / 210.0;
    let map_w = |w: f64, h: f64| {
        let texts = if style == Style::Panel { 50.0 } else { 100.0 } * k;
        // An edge sheet's map takes the page's whole width.
        let sides = if style == Style::Edge { 0.0 } else { 30.0 * k };
        let (iw, ih) = (w - sides, h - texts);
        let fw = if style.has_column() { 0.68 * iw } else { iw };
        // A mosaic's map is its key map, which takes a share of the area's longer side.
        let (fw, ih) = match style {
            Style::Mosaic if fw >= ih => (KEY_MAP_SHARE * fw, ih),
            Style::Mosaic => (fw, KEY_MAP_SHARE * ih),
            _ => (fw, ih),
        };
        let (fw, fh) = (fw - 2.0 * LABEL_ROOM_SIDE * k, ih - 2.0 * LABEL_ROOM_END * k);
        fw.min(fh / aspect.max(1e-6))
    };
    map_w(long, short) > 1.03 * map_w(short, long)
}

enum PublicationOutcome {
    Done(Value),
    RetrySources(Vec<String>),
    RetryGrid(Option<MeasuredSaid>),
}

/// Default Sources for a publication sheet at `scales` (or all shown layers when `None`), capped at
/// [`MAX_PUBLICATION_LINES`] with a `dropped.copyright` notice when credits are left out.
fn collect_default_sources(
    map: &rustgis_map::Map,
    scales: Option<&[f64]>,
) -> (crate::render::MapCredits, Option<rustgis_data::loss::Note>) {
    let mut info = crate::render::map_credits(map, scales);
    let cut_loss = (info.credits.len() > MAX_PUBLICATION_LINES).then(|| {
        let total = info.credits.len();
        let dropped = total - MAX_PUBLICATION_LINES;
        info.credits.truncate(MAX_PUBLICATION_LINES);
        rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedCopyright,
            format!("{dropped} of {total} credits left out of Sources, which holds at most {MAX_PUBLICATION_LINES}"),
        )
    });
    (info, cut_loss)
}

/// Warnings for visible layers whose credits are missing, not yet read or unreadable when Sources
/// was filled by default (#5081).
fn push_credit_warnings(warnings: &mut Vec<String>, info: &crate::render::MapCredits) {
    if !info.uncredited_layers.is_empty() {
        let n = info.uncredited_layers.len();
        let names = crate::names_said(&info.uncredited_layers);
        let msg = if n == 1 {
            format!("1 visible layer has no credit ({names}): set one with layer.credit, or give \"sources\"")
        } else {
            format!("{n} visible layers have no credit ({names}): set credits with layer.credit, or give \"sources\"")
        };
        warnings.push(msg);
    }
    if !info.uncredited_tiles.is_empty() {
        let n = info.uncredited_tiles.len();
        let names = crate::names_said(&info.uncredited_tiles);
        let msg = if n == 1 {
            format!("1 visible tile layer has no credit ({names}): give \"sources\"")
        } else {
            format!("{n} visible tile layers have no credit ({names}): give \"sources\"")
        };
        warnings.push(msg);
    }
    if !info.pending_tiles.is_empty() {
        let n = info.pending_tiles.len();
        let names = crate::names_said(&info.pending_tiles);
        let msg = if n == 1 {
            format!("1 visible tile layer's credit isn't known yet ({names}): draw the map first, or give \"sources\"")
        } else {
            format!("{n} visible tile layers' credits aren't known yet ({names}): draw the map first, or give \"sources\"")
        };
        warnings.push(msg);
    }
    if !info.failed_tiles.is_empty() {
        let n = info.failed_tiles.len();
        let msg = if let [(name, err)] = info.failed_tiles.as_slice() {
            let name = crate::names_said(std::slice::from_ref(name));
            format!("1 visible tile layer's credit couldn't be read ({name}: {err}): give \"sources\"")
        } else {
            let names: Vec<String> = info.failed_tiles.iter().map(|(name, _)| name.clone()).collect();
            format!("{n} visible tile layers' credits couldn't be read ({}): give \"sources\"", crate::names_said(&names))
        };
        warnings.push(msg);
    }
}

/// `layout.publication`: a finished sheet or figure of the active map, its extent fitted at a
/// round scale, with a graticule, legend, scale bar and north arrow; a sheet adds a frame, title,
/// subtitle and a footer of two boxed columns (sources, cartographic reference) with a note and
/// authorship under them, each text wrapped to its box with the layout's own font.
///
/// It runs on the UI thread, with no Cancel, as it did before the veil: none of the background
/// paths (tools, exports, commands that make a raster, models and scripts on a copy) takes a
/// command that adds a layout, and a locator map, to the project yet. Its cost grows with the
/// map's features: placing the surrounds draws the frame once on a grid of 384 cells, and when no
/// shape of the legend fits, the search draws it at most four times more, once per scale it tries,
/// each time on a view wider than the frame that a streamed layer is read for, waited for here,
/// and where the projection stretches, up to four moved frames per scale on their own (in Web
/// Mercator, the two moved up and down)
/// (#1379; the whole command took about 0.7 s on a 14 MB geology map, 0.2 s before the search, and
/// 0.9 s with its layers read in place). When a sheet fills Sources from layer credits by default
/// (#5081), fitting reconciles credits before `sync_to_frame` or `frame_coverage` runs (pure
/// layout math); only if legend placement shifts scale across a layer's scale threshold (or a
/// cold local archive finishes reading during layout) does a second full render pass run (at most
/// two source retries; tile credit lookups themselves are non-blocking). A measured grid that the
/// fitted frame draws with another step or system than estimated takes up to two more passes, for
/// at most five passes total (#4530).
pub(in crate::cmd::layout) fn publication(s: &mut Session, p: &Value) -> CmdResult {
    let (mut settled, mut grid, mut retries) = (None, None, 0);
    for _ in 0..5 {
        match publication_inner(s, p, settled.clone(), grid.clone(), retries < 2)? {
            PublicationOutcome::Done(out) => return Ok(out),
            PublicationOutcome::RetrySources(credits) => {
                settled = Some(credits);
                retries += 1;
            }
            // (Comes twice at most: the second says to name no grid, which is then accepted.)
            PublicationOutcome::RetryGrid(said) => grid = Some(said),
        }
    }
    Err("layout.publication could not settle its layout".into())
}

fn publication_inner(
    s: &mut Session,
    p: &Value,
    settled_sources: Option<Vec<String>>,
    // What the texts say of a measured grid, when a pass found the frame draws it otherwise than
    // estimated; `Some(None)` names no grid.
    settled_grid: Option<Option<MeasuredSaid>>,
    can_retry_sources: bool,
) -> Result<PublicationOutcome, String> {
    let (auto, profile) = publication_profile(p)?;
    let (sheet, page_w, page_h) = (profile.sheet, profile.width, profile.height);
    let slide = rustgis_map::layout::is_slide_page(profile.id);
    let whole_globe = shows_whole_globe(s.map(), p);
    // Its error is raised once the style is known: another style is told panels isn't for it.
    let panels = publication_panels(s, p);
    let globe = s.map().projection.is_globe();
    let around_panels = panels
        .as_ref()
        .ok()
        .and_then(|p| p.as_deref())
        .map(|p| panels_extent(&p.iter().map(|panel| panel.extent).collect::<Vec<_>>(), globe));
    // An extent in the map's own system (#3322): `plane` is that rectangle, framed as it is, and
    // `extent` only says how large it is in degrees.
    let in_own = match crate::cmd::imagery::crs_param(s, p, "crs")? {
        Some(crs) => Some(in_map_system(s, p.get("extent"), crs)?),
        None => None,
    };
    let extent = match (in_own, p.get("extent").filter(|v| !v.is_null()), around_panels) {
        (Some((size, _)), ..) => size,
        // A mosaic's key map: all its panels.
        (None, None, Some(around)) => around,
        // The view; on a globe the whole Earth, as geoprocessing takes it (the globe camera's flat
        // extent means nothing there).
        (None, None, None) if whole_globe => Extent::new(-180.0, -90.0, 180.0, 90.0),
        (None, None, None) => {
            let e = crate::cmd::workspace::view_extent(s);
            let e = Extent::new(e.min_x.max(-180.0), e.min_y.max(-90.0), e.max_x.min(180.0), e.max_y.min(90.0));
            if !(e.width() > 0.0 && e.height() > 0.0) {
                return Err("the map's extent isn't known; give extent".into());
            }
            e
        }
        (None, Some(v), _) => degrees_extent(v).ok_or("extent is [west, south, east, north] in degrees")?,
    };
    let rectangle = in_own.map(|(_, plane)| plane);
    // Where the area lies on the map's projection, which shapes the page and the veil: the rectangle
    // given, or the box around `extent` there. The frame is fitted to `rectangle` where there is
    // one, else to `extent`; the graticule and the north arrow always go by `extent`.
    let plane = rectangle.unwrap_or_else(|| projected_extent(s, &extent));
    let one = |k: &str| texts_of(p, k).map(|t| t.map(|t| t.join(" ")).filter(|t| !t.trim().is_empty()));
    let (title, subtitle, note) = (one("title")?, one("subtitle")?, one("note")?);
    let sources_given = texts_of(p, "sources")?;
    let reference = texts_of(p, "reference")?;
    // The language its own words are written in (#3740): what is given is written as given.
    let language = sheet_language(p)?.unwrap_or(SheetLanguage::ENGLISH);
    // An empty author leaves the line out; none given, the default.
    let author = match texts_of(p, "author")? {
        None => Some(language.credit.to_string()),
        Some(t) => Some(t.join(" ")).filter(|t| !t.trim().is_empty()),
    };
    let headings = texts_of(p, "headings")?.unwrap_or_default();
    let comma = decimal_mark(p)?.unwrap_or(language.comma);
    let locators = publication_locators(p, sheet, whole_globe)?;
    // A scale asked for (#3739): the frame is drawn at it, unrounded, wherever its fit would be.
    let fixed_scale = publication_scale(p)?;
    // Another map of the project for the inset locator (#3739), by its name as the project has it.
    let locator_map = publication_locator_map(s, p, &locators)?;
    let colorbar = publication_colorbar(p)?;
    let may_veil = publication_veil(p)?;
    // Whether every map frame of the sheet leaves out its map's own graticule (#3261).
    let hide = crate::cmd::layout::frame::map_graticule_off(p)?.unwrap_or(false);
    let context_in_legend = publication_flag(p, "contextInLegend")?.unwrap_or(false);
    let (north_arrow, mut arrow_kind) = publication_north_arrow(p)?;
    let legend = publication_legend(p, s.map())?;
    let legend_box_always = publication_legend_box(p)?;
    // A style or an accent that isn't text is refused, as an unknown one is, rather than left out.
    for k in ["style", "accent"] {
        if p.get(k).is_some_and(|v| !v.is_null() && !v.is_string()) {
            return Err(format!("{k} is text: {}", if k == "style" { "a style's name, such as \"panel\"" } else { "a colour as #RRGGBB" }));
        }
    }
    let style = match ps(p, "style") {
        None if slide => Style::Panel,
        None => Style::Classic,
        Some(raw) => Style::parse(raw).ok_or_else(|| {
            let x = raw.trim();
            format!(
                "style is \"classic\", \"banner\", \"panel\", \"editorial\", \"modular\", \"poster\", \"edge\" or \"mosaic\", not \"{x}\""
            )
        })?,
    };
    let accent = color(p, "accent", style.accent())?;
    let tries = arrangements_to_try(s, p.get("arrangement").unwrap_or(&Value::Null))?;
    // A translucent accent would leave a band, a poster's page or the headings faint or unseen.
    if accent.a() != 255 {
        return Err("accent is an opaque colour as #RRGGBB".into());
    }
    // Only some sheets draw these: given to another, they are refused rather than left out.
    let edge = sheet && style == Style::Edge;
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if let Some(k) = ["paper", "kicker"].into_iter().find(|k| !edge && given(k)) {
        return Err(format!("{k} is for a sheet with \"style\": \"edge\""));
    }
    if !(edge || sheet && style == Style::Panel) && given("figures") {
        return Err("figures is for a sheet with \"style\": \"edge\" or \"panel\"".into());
    }
    let mosaic = sheet && style == Style::Mosaic;
    if !mosaic && given("panels") {
        return Err(
            if sheet { "panels is for a sheet with \"style\": \"mosaic\"" } else { "panels is for a sheet: a figure takes none" }.into()
        );
    }
    let panels = match panels? {
        None if mosaic => return Err(panels_wanted()),
        panels => panels.unwrap_or_default(),
    };
    // White is the page's own colour, kept as none, as `layout.page` keeps it.
    let page_colour = crate::cmd::opaque_color(p, "paper")?.flatten().filter(|c| *c != Rgba::rgb(0xFF, 0xFF, 0xFF));
    let dark_paper = page_colour.filter(|c| 0.299 * f64::from(c.r()) + 0.587 * f64::from(c.g()) + 0.114 * f64::from(c.b()) < 140.0);
    let light_ink = Rgba::rgb(0xF2, 0xEE, 0xE6);
    let kicker = one("kicker")?;
    let headlines = headline_figures(p)?;
    // Where the coverage grid the placement searches is written as an image (#1379).
    let coverage_path = publication_coverage_path(p)?;
    if let Some(path) = coverage_path.filter(|_| s.downloads_files()) {
        return Err(format!("{path}: the web app can't write the coverage image to a path; leave out coverage, or use the desktop app"));
    }
    // No orientation asked: the one the area's map comes out larger on, from its extents east to
    // west and north to south on the map's projection and the room the style leaves the map.
    let profile = match &auto {
        Some(size) if aspect(&plane).is_some_and(|a| landscape_suits(a, page_w.min(page_h), page_w.max(page_h), style)) => {
            let id = format!("{size}-landscape");
            PUBLICATION_PROFILES.iter().find(|pr| pr.id == id).unwrap_or(profile)
        }
        _ => profile,
    };
    let (page_w, page_h) = (profile.width, profile.height);
    let heading = |i: usize, or: &str| headings.get(i).cloned().unwrap_or_else(|| or.to_string());
    let (projection, datum) = projection_and_datum(s);
    let projection = language.projection_name(&projection);
    // A sheet's sizes follow its short side (A4's 210 mm is 1); a figure keeps its texts at their
    // printed size, whatever its width.
    let k = if sheet { page_w.min(page_h) / 210.0 } else { 1.0 };
    // Slides keep the page geometry but use larger text, not larger margins or ornament.
    let text_k = if slide { 1.5 } else { k };
    // So do its legend's rows, its scale bar's and graticule's labels and the strips those take
    // inside the frame (#2581): A4's sizes times k, within the 4 to 100 points a text size takes
    // on every sheet size (k from 0.70 on A5 to 4.0 on A0).
    let (legend_pt, bar_pt, grid_pt) = (rustgis_map::layout::LEGEND_TEXT_PT * text_k, SCALE_BAR_TEXT_PT * text_k, GRID_LABEL_PT * text_k);
    // Labels along the left and bottom edges of a figure's frame, along all four of a sheet's,
    // unless "grid" says otherwise.
    let edges = GridEdges { top: sheet, bottom: true, left: true, right: sheet };
    let grid = publication_grid(p, Grid { step: grid_step(&extent), edges, label_size: grid_pt, ..Grid::default() })?;
    let mut scale_kind = publication_scale_bar(p, bar_pt)?;
    // A fit given alongside a division asked for by length isn't read (#3741): said below.
    let fit_unread = scale_kind.as_ref().is_some_and(ElementKind::scale_bar_uses_division_value)
        && p.get("scaleBar").and_then(|b| b.get("fit")).is_some_and(|v| !v.is_null());
    // The step of the frame's graticule: none without a grid, or with a measured one.
    let step = grid.as_ref().filter(|g| g.kind == GridKind::Graticule).map(|g| g.step);
    // With a step across of its own (#4019), both: the one up, then the one across.
    let step_y = grid.as_ref().filter(|g| g.kind == GridKind::Graticule).and_then(|g| g.step_y);
    // The edges that carry labels, and the strips they take inside the frame.
    let labelled =
        grid.as_ref().filter(|g| g.labels).map_or(GridEdges { top: false, bottom: false, left: false, right: false }, |g| g.edges);
    // Reserve space for the drawn labels, including the larger slide type, not just the margins.
    let strip_scale = grid.as_ref().map_or(k, |g| text_k * (g.label_size / grid_pt));
    let strip_side = if labelled.left || labelled.right { LABEL_ROOM_SIDE * strip_scale } else { 0.0 };
    let strip_end = if labelled.top || labelled.bottom { LABEL_ROOM_END * strip_scale } else { 0.0 };
    // Labels outside the frame (#3847) take their room from the page round it, not from the map
    // inside: the frame gives up a ring for them (wider at the sides for long flat labels) on the
    // edges they are on, and the extent fits the whole of what is left.
    let outside = grid.as_ref().is_some_and(Grid::labels_outside);
    if outside && edge {
        return Err("grid takes no \"labelPosition\": \"outside\" on an edge sheet, whose map runs to the page's edges".into());
    }
    let (room_side, room_end) = if outside { (0.0, 0.0) } else { (strip_side, strip_end) };
    // Long labels written flat: a measured grid's numbers, and a graticule's fractions of a degree.
    let fraction = |g: &Grid| g.step.fract() != 0.0 || g.step_y.is_some_and(|y| y.fract() != 0.0);
    let long = |g: &Grid| (g.kind == GridKind::Measured || fraction(g)) && g.label_orientation == Orientation::Horizontal;
    let widen = if grid.as_ref().is_some_and(long) { LABEL_ROOM_SIDE_MEASURED / LABEL_ROOM_SIDE } else { 1.0 };
    let (ring_side, ring_end) = if outside { (strip_side * widen, strip_end) } else { (0.0, 0.0) };
    let ring = |on: bool, room: f64| if on { room } else { 0.0 };
    let (ring_l, ring_r) = (ring(labelled.left, ring_side), ring(labelled.right, ring_side));
    let (ring_t, ring_b) = (ring(labelled.top, ring_end), ring(labelled.bottom, ring_end));
    // The frame as it is likely to come out (mirrors Classic/Panel/Edge margins below), for what
    // the texts say before it is fitted: its centre, scale and size.
    let estimated_frame = |map: &rustgis_map::Map| {
        let texts_h = if style == Style::Panel { 50.0 } else { 100.0 } * k;
        let sides_w = if style == Style::Edge { 0.0 } else { 30.0 * k };
        let est_w =
            (if style.has_column() { 0.68 * (page_w - sides_w) } else { page_w - sides_w } - ring_l - ring_r - 2.0 * room_side).max(1.0);
        let est_h = (page_h - texts_h - ring_t - ring_b - 2.0 * room_end).max(1.0);
        fit_frame(map, &extent, rectangle.as_ref(), whole_globe, (est_w, est_h))
            .map(|(c, fitted)| (c, fixed_scale.unwrap_or(fitted), (est_w + 2.0 * room_side, est_h + 2.0 * room_end)))
    };
    // A measured grid's step is the one the frame draws (#4530): estimated here, checked against
    // the frame once it is settled.
    let measured = settled_grid.clone().unwrap_or_else(|| {
        let g = grid.as_ref().filter(|g| g.kind == GridKind::Measured)?;
        let (center, scale, size) = estimated_frame(s.map())?;
        measured_drawn(s.map(), Some(g), center, scale, size).map(|drawn| drawn.said(s.map(), g, language, comma))
    });
    let reference_default = reference.is_none();
    let reference = reference.unwrap_or_else(|| match &measured {
        Some(m) => vec![language.projection.into(), format!("{} · {}: {{grid}}", language.datum, m.name)],
        None => language.reference(step.is_some()).map(Into::into).to_vec(),
    });
    // Without an explicit `sources` key, a sheet fills Sources from the visible layers' distinct
    // credits (tile basemap and overlay attributions last) and warns about visible layers without
    // a credit (#5081).
    let sources_auto = sources_given.is_none() && sheet;
    let sources_uses_grid = sources_given.as_ref().is_some_and(|lines| lines.iter().any(|l| l.contains("{grid}")));
    let sources = match sources_given {
        Some(given) => given,
        None if !sheet => Vec::new(),
        None => match settled_sources {
            Some(credits) => credits,
            None if mosaic => {
                // Start mosaics with empty provisional Sources so layers outside every frame's
                // scale range cannot overflow the footer before `fit_frame` and `panel_views`
                // settle the real per-frame scales below.
                Vec::new()
            }
            None => {
                // Initial frame estimate for the first page-layout pass; reconciled against the
                // fitted frame right after `fit_frame` and again after surround placement settles.
                let sources_scale =
                    estimated_frame(s.map()).map(|(c, scale, _)| crate::render::layout::frame_render_scale(s.map(), c, scale));
                collect_default_sources(s.map(), sources_scale.as_ref().map(std::slice::from_ref)).0.credits
            }
        },
    };
    let grid_in_text = reference_default
        || sources_uses_grid
        || [&kicker, &title, &subtitle, &note, &author].into_iter().filter_map(|t| t.as_deref()).any(|t| t.contains("{grid}"))
        || reference.iter().chain(&headings).any(|t| t.contains("{grid}"))
        || headlines.iter().flat_map(|(v, l)| [Some(v), l.as_ref()]).flatten().any(|t| t.contains("{grid}"))
        || panels.iter().filter_map(|panel| panel.label.as_deref()).any(|t| t.contains("{grid}"));
    let mut sources_cut_loss = None;
    let graticule_said = step.map(|x| match step_y {
        Some(y) => format!("{} × {}", step_text(x), step_text(y)),
        None => step_text(x),
    });
    let step_said = measured.as_ref().map(|m| m.step.clone()).or(graticule_said).unwrap_or_else(|| "—".to_string());
    let fill = |t: &str| t.replace("{projection}", &projection).replace("{datum}", &datum).replace("{grid}", &step_said);
    // Text is measured as it is drawn: bold as bold, and the tokens the layout fills only when it
    // draws (`{date}`, `{scale}`…) as wide as a typical value of theirs.
    let (map_name, crs) = (s.map().name.clone(), s.map().projection.label());
    // A layer statistic (#2853) by the figure it shows now, as `{map}` is by the map's name: the
    // layers are in the project, so the box is sized for what is drawn, not for the token written.
    let stats = {
        let texts: Vec<&str> = [&kicker, &title, &subtitle, &note, &author]
            .into_iter()
            .filter_map(|t| t.as_deref())
            .chain(sources.iter().filter(|_| !sources_auto).chain(&reference).chain(&headings).map(String::as_str))
            .chain(headlines.iter().flat_map(|(value, label)| [Some(value), label.as_ref()]).flatten().map(String::as_str))
            .chain(panels.iter().filter_map(|panel| panel.label.as_deref()))
            .collect();
        crate::render::layout::statistic_figures(s.map(), comma, &texts)
    };
    // A day-first sheet draws {date} as dd/mm/yyyy (#3740).
    let date_like = if language.day_first { "00/00/0000" } else { "0000-00-00" };
    // The slider's date format can make a time range much wider than its token.
    let window = rustgis_map::graphics::TokenValues::window_labels(s.map()).map(|(start, end)| {
        let extent = format!("{start} – {end}");
        (start, end, extent)
    });
    let drawn = move |t: &str| {
        // Most text has no token: measured as it is.
        if !t.contains('{') {
            return t.to_string();
        }
        let t = stats.iter().fold(t.to_string(), |t, (token, figure)| t.replace(token.as_str(), figure));
        let t = if let Some((start, end, extent)) = &window {
            t.replace("{timeStart}", start).replace("{timeEnd}", end).replace("{timeExtent}", extent)
        } else {
            t
        };
        [
            ("{date}", date_like),
            ("{time}", "00:00"),
            ("{scale}", "1:10,000,000"),
            ("{pages}", "00"),
            ("{page}", "00"),
            ("{layers}", "00"),
            ("{center}", "00.000°S, 000.000°W"),
            ("{map}", map_name.as_str()),
            ("{crs}", crs.as_str()),
        ]
        .iter()
        .fold(t, |t, (token, like)| t.replace(token, like))
    };
    // A text breaks at spaces, but `{map}` is one word as wide as the map's name. Where a line
    // holding it is wider than the box with the name in it, the text is stored as it is and its
    // element wraps to the box when drawn, so it still follows a rename of the map; its box is
    // sized by the lines the page draws it in, which measures a line's ink.
    let broken_inner = |t: &str, w: f64, pt: f64, bold: bool, align: TextAlign, font: FontFamily, expand_sheet: bool| {
        let (t, w) = (if expand_sheet { fill(t) } else { t.to_string() }, w.max(1.0));
        let width = |x: &str| {
            let x = if expand_sheet { drawn(x) } else { x.to_string() };
            match font {
                FontFamily::Serif => crate::render::report::serif_width_mm(&x, pt as f32, bold),
                FontFamily::Sans => crate::render::report::width_mm(&x, pt as f32, bold),
            }
        };
        // A credit is drawn as written (#5303): its braces are its own.
        if !expand_sheet {
            return Broken::from(crate::render::report::wrap_with(&t, w, width));
        }
        // A line with `{map}`, too wide for its box with the name in it, is kept whole and wrapped by
        // the page, so it still follows a rename of the map. So is any line with a layer statistic
        // (#2853): its figure is as wide as its data makes it, which is only known when the page is
        // drawn, and a token whose layer has a space in its name must not be broken at it.
        if rustgis_map::graphics::has_time_tokens(&t)
            || t.lines().any(|l| (l.contains("{map}") && width(l) > w) || !rustgis_map::layout::stat_tokens(l).is_empty())
        {
            let lines = crate::render::layout::wrapped_lines(&drawn(&t), w, pt, bold, font, align);
            Broken { text: t, lines, wrap: true }
        } else {
            Broken::from(crate::render::report::wrap_with(&t, w, width))
        }
    };
    let broken = |t: &str, w: f64, pt: f64, bold: bool, align: TextAlign, font: FontFamily| broken_inner(t, w, pt, bold, align, font, true);
    let wrap_as = |t: &str, w: f64, pt: f64, bold: bool| broken(t, w, pt, bold, TextAlign::Left, FontFamily::Sans);
    let wrap = |t: &str, w: f64, pt: f64| wrap_as(t, w, pt, false);
    // A layer's credit, not the author's text: drawn as written, whatever braces it holds (#5303).
    // Only a text with dynamic text in it needs saying so, so that other layouts open in an older
    // reader.
    let dynamic = |t: &String| {
        let tokens = rustgis_map::graphics::TOKENS.iter().chain(rustgis_map::layout::PAGE_TOKENS);
        tokens.into_iter().any(|(token, _)| t.contains(token)) || !rustgis_map::layout::stat_tokens(t).is_empty()
    };
    let literal_sources = sources_auto && sources.iter().any(dynamic);
    let section_text = |name: &str, lines: Broken, pt: f64, color: Rgba| {
        let mut kind = pub_text(lines, pt, color, false, TextAlign::Left);
        if let ElementKind::Text { literal, .. } = &mut kind {
            *literal = literal_sources && name == "Sources";
        }
        kind
    };
    let wrap_auto_source = |t: &str, w: f64, pt: f64| broken_inner(t, w, pt, false, TextAlign::Left, FontFamily::Sans, false);
    let pitch = crate::render::layout::line_pitch_mm;
    let ink = Rgba::rgb(0x2B, 0x26, 0x20);
    let soft = Rgba::rgb(0x5E, 0x55, 0x47);
    let clear = Rgba::new(0, 0, 0, 0);
    let mut warnings: Vec<String> = Vec::new();
    // A sheet's default locator would show the globe again, smaller; one asked for still comes,
    // and "none" asked for is no news.
    if sheet && whole_globe && p.get("locator").is_none_or(Value::is_null) {
        warnings.push("no locator: the map shows the whole globe; \"locator\": \"globe\" or \"inset\" adds one".into());
    }
    // Texts and boxes around the map, placed while its frame is worked out.
    let mut around: Vec<(String, (f64, f64, f64, f64), ElementKind)> = Vec::new();
    // What a style draws under the map and its surrounds: a page's colour, a card or a panel.
    let mut behind: Vec<(String, (f64, f64, f64, f64), ElementKind)> = Vec::new();
    // What spans the whole page (a sheet's neatline, a poster's colour), laid on the full page
    // whatever a pass below frees, so never moved: over the map (`true`) or under everything,
    // each before the rest of its side.
    let mut page_wide: Vec<(String, (f64, f64, f64, f64), ElementKind, bool)> = Vec::new();
    // The sources and the reference that have something in them, each its heading in `head_pt` and
    // lines in `body_pt`, `tw` wide. Each one's elements keep their names (`Sources`, `Reference`)
    // whatever its heading reads, the heading filled and wrapped like the rest.
    let sections = |tw: f64, head_pt: f64, body_pt: f64| -> Vec<(&'static str, Broken, Broken)> {
        [("Sources", heading(0, language.headings[0]), &sources), ("Reference", heading(1, language.headings[1]), &reference)]
            .into_iter()
            .filter(|(.., texts)| !texts.is_empty())
            .map(|(name, head, texts)| {
                // Filled first, so `{projection}` reads in capitals too; the live tokens left keep
                // their case (wrap_as fills again, which then finds nothing).
                let head = wrap_as(&capitals(&fill(&head)), tw, head_pt, true);
                let parts: Vec<Broken> = if sources_auto && name == "Sources" {
                    texts.iter().map(|t| wrap_auto_source(t, tw, body_pt)).filter(|b| !b.lines.is_empty()).collect()
                } else {
                    texts.iter().map(|t| wrap(t, tw, body_pt)).filter(|b| !b.lines.is_empty()).collect()
                };
                let text = parts.iter().map(|b| b.text.as_str()).collect::<Vec<_>>().join("\n");
                // One of them wrapping as drawn wraps their element, so all are measured so.
                let body = if parts.iter().any(|b| b.wrap) {
                    let (font, align) = (FontFamily::Sans, TextAlign::Left);
                    let lines = crate::render::layout::wrapped_lines(&drawn(&text), tw.max(1.0), body_pt, false, font, align);
                    Broken { text, lines, wrap: true }
                } else {
                    Broken { text, lines: parts.into_iter().flat_map(|b| b.lines).collect(), wrap: false }
                };
                (name, head, body)
            })
            .collect()
    };
    // A panel's or an editorial page's map is as wide as its column: where the area is less tall
    // than the frame the sheet leaves it, the sheet is laid out again with the frame the area's
    // height (and a little room), and the whole put in the middle of the page, rather than the map
    // showing more of its surroundings.
    let page_full = page_h;
    let mut freed = 0.0f64;
    let (mut target, mut passes): (Option<f64>, u32) = (None, 0);
    // A later pass failing where an earlier one held (its shorter page leaving the texts too
    // little room) settles on the last that held: only the first pass's failure is the request's.
    let (mut held, mut settled) = (0.0f64, false);
    // A panel's or an editorial column's height from the frame's top down to its locator, and what
    // a panel's sources and reference take from the map once under it.
    let mut panel_head = None;
    // Context around the data (neighbouring borders, the states around in one colour), which the
    // placement already sets aside, is left out of the legend too, unless "contextInLegend" (#1379).
    // It is judged again at each other scale the search below draws the map at, as the placement
    // judges it there, and the legend takes the one at the scale settled on.
    // Those "legend" already asks to leave out aren't among them, so the warning doesn't offer to
    // list them; without a legend there are none.
    let context_at = |map: &rustgis_map::Map, center: Coord, scale: f64, frame: (f64, f64)| {
        let Some(legend) = legend.as_ref().filter(|_| !context_in_legend) else { return Vec::new() };
        let mut context = legend_context(map, center, scale, frame);
        context.retain(|c| !legend.exclude.iter().any(|n| n.eq_ignore_ascii_case(c)));
        context
    };
    // The legend's sizes at a render scale: nothing without one.
    let legend_sizes = |map: &mut rustgis_map::Map, scale: f64, context: &[String]| match &legend {
        None => Some([(0.0, 0.0); PUBLICATION_LEGEND_COLUMNS]),
        Some(legend) => legend.sizes(map, scale, context, legend_pt),
    };
    // The room inside the legend's box, round its rows and colorbar.
    let legend_pad = 2.0;
    // What the legend of a frame `fw` × `fh` mm shows and the room it asks for, in `column` or over
    // the map, `map` read for that frame (`reading`: a read still running). The one measure of it:
    // the placement's, and the check of a sheet's cut.
    let legend_content =
        |map: &mut rustgis_map::Map, center: Coord, scale: f64, (fw, fh): (f64, f64), column: Option<Column>, reading: bool| {
            let mut said = Vec::new();
            let render_scale = crate::render::layout::frame_render_scale(map, center, scale);
            let context = context_at(map, center, scale, (fw, fh));
            let mut sizes = legend_sizes(map, render_scale, &context);
            let (mut cw, mut ch) = match sizes {
                Some(sizes) => sizes[0],
                None => {
                    // A complete source that can't be read: the export says why; the legend is sized by hand.
                    said.push("a layer's source couldn't be read through, so the legend has a fixed size; exporting says why".to_string());
                    (fw * 0.3, fh * 0.25)
                }
            };
            // Of the layers the legend lists, or may list once read (a raster still without its style):
            // whether one is still reading, and whether a raster's read failed, leaving it no classes to
            // measure. Those it leaves out, asked or as context, count for neither.
            let (listed_reading, listed_failed) = legend.as_ref().map_or((false, false), |legend| {
                let out = legend.left_out(&context);
                map.layers.iter().filter(|l| map.draws_at(l, render_scale) && !out.iter().any(|n| n.eq_ignore_ascii_case(&l.name))).fold(
                    (false, false),
                    |(reading, failed), l| {
                        let lists = crate::render::layout::legend_lists(l);
                        let raster = l.raster.as_ref();
                        (
                            reading
                                || raster.is_some_and(|r| r.is_reading() && (lists || r.awaits_style()))
                                || (lists && l.source.as_ref().is_some_and(|src| src.is_pending())),
                            failed || (lists && raster.is_some_and(|r| r.error.is_some() && r.data.is_none() && !r.is_reading())),
                        )
                    },
                )
            });
            let unread = if reading && listed_reading {
                Some("the legend's classes aren't known yet (a layer still reading): it has a fixed size to fit by hand")
            } else if listed_failed {
                Some("a layer the legend lists couldn't be read, so the legend has a fixed size to fit by hand")
            } else {
                None
            };
            if let Some(why) = unread {
                (cw, ch) = (cw.max(fw * 0.3), ch.max(fh * 0.25));
                sizes = None;
                said.push(why.into());
            } else if legend.as_ref().is_some_and(|l| crate::render::layout::tile_legends_pending(map, render_scale, &l.exclude)) {
                // Not waited for: a slow legend server would hold the command up.
                (cw, ch) = (cw.max(fw * 0.3), ch.max(fh * 0.25));
                sizes = None;
                said.push("a WMS or WMTS layer's legend picture is still loading: the legend has a fixed size to fit by hand".into());
            }
            let bar = colorbar_top(map, colorbar).filter(|l| has_color_scale(l)).map(|l| l.name.clone());
            // The colorbar's title is the raster's name, over the bar. The box is as wide as the title, up
            // to the legend's cap (in a side column, the column's width, a card's on a page of cards); a
            // longer title wraps there, each line past the first making the colorbar taller (#2493).
            let title_room = match column {
                Some(c) => c.w + if style == Style::Modular { 5.0 * k } else { 0.0 } - 2.0 * legend_pad,
                None => fw * 0.45 - 2.0 * legend_pad,
            };
            let base_w = if sheet { 50.0 * k } else { 40.0 };
            let bar_w = base_w.max(bar.as_deref().map_or(0.0, crate::render::layout::colorbar_title_width_mm).min(title_room));
            let bar_measured = bar.as_deref().map_or(COLORBAR_MM, |title| colorbar_mm(title, bar_w.min(title_room)));
            LegendContent { context, sizes, rows: (cw, ch), bar, base_w, bar_w, bar_measured, said }
        };
    let warned = warnings.len();
    let (w, h, (fx, fy, fw, fh), column) = loop {
        around.clear();
        behind.clear();
        page_wide.clear();
        warnings.truncate(warned);
        let page_h = page_full - freed;
        let attempt = (|| -> Result<_, String> {
            Ok(if sheet {
                let (m, pad) = (10.0 * k, 5.0 * k);
                let (x0, iw) = (m + pad, page_w - 2.0 * (m + pad));
                let (title_pt, sub_pt, head_pt, body_pt, small_pt) =
                    if slide { (30.0, 16.0, 13.0, 12.0, 12.0) } else { (18.0 * k, 10.5 * k, 7.5 * k, 7.0 * k, 6.5 * k) };
                // A neatline round the sheet, but on a poster's coloured page, a page of cards or a
                // sheet whose map runs to its edges.
                if !style.cards() && !edge {
                    page_wide.push(("Frame".into(), (m, m, page_w - 2.0 * m, page_full - 2.0 * m), pub_box(clear, ink, 0.8), true));
                }
                // The footer, from the bottom up across the sheet: authorship, the note (unless the style
                // sets it beside the map), then the sources and reference boxed side by side (unless it
                // stacks them in its panel), as tall as the longer column. Its top.
                type Around = Vec<(String, (f64, f64, f64, f64), ElementKind)>;
                let footer = |around: &mut Around, look: &Look, note_here: bool, boxes_here: bool| -> f64 {
                    let bottom = page_h - m - pad;
                    let author_lines =
                        author.as_deref().map(|t| broken(t, iw, small_pt, false, TextAlign::Right, FontFamily::Sans)).unwrap_or_default();
                    let author_h = author_lines.lines.len() as f64 * pitch(small_pt);
                    let author_y = bottom - author_h;
                    if !author_lines.lines.is_empty() {
                        around.push((
                            "Author".into(),
                            (x0, author_y, iw, author_h),
                            pub_text(author_lines, small_pt, look.small, false, TextAlign::Right),
                        ));
                    }
                    let mut foot = author_y;
                    let note_lines = note.as_deref().filter(|_| note_here).map(|t| wrap(t, iw, body_pt)).unwrap_or_default();
                    if !note_lines.lines.is_empty() {
                        let nh = note_lines.lines.len() as f64 * pitch(body_pt);
                        foot -= nh + 1.5 * k;
                        around.push(("Note".into(), (x0, foot, iw, nh), pub_text(note_lines, body_pt, look.small, false, TextAlign::Left)));
                    }
                    if !boxes_here {
                        return foot;
                    }
                    // The columns side by side (one alone takes the width). A look with neither fill
                    // nor outline has no box, which would only be in the way of clicks.
                    let boxed = look.fill.a() > 0 || look.outline.a() > 0;
                    let (gap, inner) = (4.0 * k, if boxed { 2.5 * k } else { 0.0 });
                    let n = [!sources.is_empty(), !reference.is_empty()].iter().filter(|x| **x).count().max(1) as f64;
                    let cw = (iw - gap * (n - 1.0)) / n;
                    let tw = cw - 2.0 * inner;
                    let columns = sections(tw, head_pt, body_pt);
                    let heads = columns.iter().map(|(_, h, _)| h.lines.len()).max().unwrap_or(1);
                    let rows = columns.iter().map(|(.., l)| l.lines.len()).max().unwrap_or(0);
                    if rows > 0 {
                        let head_h = heads as f64 * pitch(head_pt);
                        let bh = 2.0 * inner + head_h + rows as f64 * pitch(body_pt);
                        foot -= bh + 2.0 * k;
                        for (i, (name, head, lines)) in columns.into_iter().enumerate() {
                            let bx = x0 + i as f64 * (cw + gap);
                            if boxed {
                                around.push((
                                    format!("{name} Box"),
                                    (bx, foot, cw, bh),
                                    pub_card(look.fill, look.outline, look.width, look.radius),
                                ));
                            }
                            let tx = bx + inner;
                            around.push((
                                format!("{name} Heading"),
                                (tx, foot + inner, tw, head.lines.len() as f64 * pitch(head_pt)),
                                pub_text(head, head_pt, look.head, true, TextAlign::Left),
                            ));
                            if !lines.lines.is_empty() {
                                let body = (tx, foot + inner + head_h, tw, lines.lines.len() as f64 * pitch(body_pt));
                                around.push((name.to_string(), body, section_text(name, lines, body_pt, look.body)));
                            }
                        }
                    }
                    foot
                };
                // The map's frame between `top` and `bottom`, at least 40 mm tall (on A4).
                let room = |top: f64, bottom: f64| {
                    if bottom - top < 40.0 * k {
                        let texts = if headlines.is_empty() {
                            "the footer, the note or the subtitle"
                        } else {
                            "the footer, the note, the subtitle or the figures"
                        };
                        Err(format!("the texts leave the map no room: shorten {texts}"))
                    } else {
                        Ok(bottom - top)
                    }
                };
                let white = Rgba::rgb(0xFF, 0xFF, 0xFF);
                let plain = Look {
                    head: ink,
                    body: soft,
                    small: soft,
                    fill: clear,
                    outline: Rgba::new(0x2B, 0x26, 0x20, 140),
                    width: 0.5,
                    radius: 0.0,
                };
                let (card_r, card_pad) = (3.0 * k, 2.5 * k);
                let card_line = Rgba::new(0x2B, 0x26, 0x20, 60);
                match style {
                    // A mosaic is a classic sheet whose map area is split once it is laid out.
                    Style::Classic | Style::Mosaic => {
                        let mut top = m + pad;
                        if let Some(t) = &title {
                            let lines = broken(t, iw, title_pt, true, TextAlign::Center, FontFamily::Sans);
                            let th = lines.lines.len() as f64 * pitch(title_pt) + 1.5 * k;
                            around.push(("Title".into(), (x0, top, iw, th), pub_text(lines, title_pt, ink, true, TextAlign::Center)));
                            top += th;
                        }
                        if let Some(t) = &subtitle {
                            let lines = broken(t, iw, sub_pt, false, TextAlign::Center, FontFamily::Sans);
                            let sh = lines.lines.len() as f64 * pitch(sub_pt) + 1.0 * k;
                            around.push(("Subtitle".into(), (x0, top, iw, sh), pub_text(lines, sub_pt, soft, false, TextAlign::Center)));
                            top += sh;
                        }
                        let foot = footer(&mut around, &plain, true, true);
                        let (ft, fb) = (top + 3.0 * k, foot - 4.0 * k);
                        (page_w, page_h, (x0, ft, iw, room(ft, fb)?), None)
                    }
                    Style::Banner | Style::Poster => {
                        // A band in the accent colour across the top: the title at its left in white, the
                        // subtitle beside it past a thin rule. With neither, no band. A poster's whole page
                        // is that colour, its map in a light card and its footer in darker blocks.
                        let poster = style == Style::Poster;
                        if poster {
                            page_wide.push(("Background".into(), (0.0, 0.0, page_w, page_full), pub_box(accent, clear, 0.0), false));
                        }
                        let mut top = m + pad;
                        if title.is_some() || subtitle.is_some() {
                            let big = if slide { 30.0 } else { title_pt * 1.2 };
                            let t_max = if subtitle.is_some() { 0.42 * iw } else { iw };
                            let mut t_lines = title.as_deref().map(|t| wrap_as(t, t_max, big, true)).unwrap_or_default();
                            let t_w = t_lines
                                .lines
                                .iter()
                                .map(|x| crate::render::report::width_mm(&drawn(x), big as f32, true))
                                .fold(0.0, f64::max)
                                .min(t_max)
                                .ceil();
                            // A title that wraps as it is drawn is measured again at the box it got.
                            if let Some(t) = title.as_deref().filter(|_| t_lines.wrap) {
                                t_lines = wrap_as(t, t_w, big, true);
                            }
                            let rule = if t_lines.lines.is_empty() { 0.0 } else { 6.0 * k };
                            let s_x = x0 + t_w + rule;
                            let s_w = (x0 + iw - s_x).max(20.0 * k);
                            let s_lines = subtitle.as_deref().map(|t| wrap(t, s_w, sub_pt)).unwrap_or_default();
                            let (t_h, s_h) = (t_lines.lines.len() as f64 * pitch(big), s_lines.lines.len() as f64 * pitch(sub_pt));
                            let (titled, subtitled) = (!t_lines.lines.is_empty(), !s_lines.lines.is_empty());
                            let band_h = t_h.max(s_h) + 2.0 * pad;
                            let mid = m + band_h / 2.0;
                            if !poster {
                                around.push(("Banner".into(), (m, m, page_w - 2.0 * m, band_h), pub_box(accent, clear, 0.0)));
                            }
                            if titled {
                                around.push((
                                    "Title".into(),
                                    (x0, mid - t_h / 2.0, t_w, t_h),
                                    pub_text(t_lines, big, white, true, TextAlign::Left),
                                ));
                            }
                            if titled && subtitled {
                                around.push((
                                    "Banner Rule".into(),
                                    (x0 + t_w + rule / 2.0 - 0.5, mid - t_h.max(s_h) / 2.0, 1.0, t_h.max(s_h)),
                                    ElementKind::Line {
                                        color: Rgba::new(0xFF, 0xFF, 0xFF, 170),
                                        width: 0.75,
                                        dir: LineDir::Vertical,
                                        head: LineHead::None,
                                        dash: None,
                                        points: Vec::new(),
                                    },
                                ));
                            }
                            if subtitled {
                                around.push((
                                    "Subtitle".into(),
                                    (s_x, mid - s_h / 2.0, s_w, s_h),
                                    pub_text(s_lines, sub_pt, Rgba::rgb(0xF2, 0xEE, 0xE6), false, TextAlign::Left),
                                ));
                            }
                            top = m + band_h;
                        }
                        // A poster's footer: blocks a shade lighter than its page, amber headings, light text.
                        let shade = |c: u8| c.saturating_add(((255 - u16::from(c)) / 8) as u8);
                        let look = if poster {
                            Look {
                                head: Rgba::rgb(0xE8, 0xB0, 0x4B),
                                body: Rgba::rgb(0xED, 0xE6, 0xDA),
                                small: Rgba::rgb(0xCF, 0xC6, 0xB8),
                                fill: Rgba::rgb(shade(accent.r()), shade(accent.g()), shade(accent.b())),
                                outline: clear,
                                width: 0.0,
                                radius: card_r,
                            }
                        } else {
                            plain
                        };
                        let foot = footer(&mut around, &look, true, true);
                        let (ft, fb) = (top + 4.0 * k, foot - 4.0 * k);
                        let h = room(ft, fb)?;
                        if poster {
                            behind.push(("Map Card".into(), (x0, ft, iw, h), pub_card(Rgba::rgb(0xF6, 0xF1, 0xE7), clear, 0.0, card_r)));
                            (page_w, page_h, (x0 + card_pad, ft + card_pad, iw - 2.0 * card_pad, h - 2.0 * card_pad), None)
                        } else {
                            (page_w, page_h, (x0, ft, iw, h), None)
                        }
                    }
                    Style::Modular => {
                        // Cards on a light page: the title and subtitle at the top left over a short bar of
                        // the accent colour; the map in a card at the left; at the right the locator and
                        // the legend, each in a card; the sources and reference in tinted cards side by
                        // side under them, the note and authorship under all.
                        let mut y = m + pad;
                        let tw = 0.75 * iw;
                        if let Some(t) = &title {
                            let big = if slide { 30.0 } else { title_pt * 1.3 };
                            let lines = wrap_as(t, tw, big, true);
                            let th = lines.lines.len() as f64 * pitch(big);
                            around.push(("Title".into(), (x0, y, tw, th), pub_text(lines, big, ink, true, TextAlign::Left)));
                            y += th;
                        }
                        if let Some(t) = &subtitle {
                            let lines = wrap(t, tw, sub_pt);
                            let sh = lines.lines.len() as f64 * pitch(sub_pt);
                            around.push(("Subtitle".into(), (x0, y, tw, sh), pub_text(lines, sub_pt, soft, false, TextAlign::Left)));
                            y += sh;
                        }
                        if y > m + pad {
                            around.push(("Title Rule".into(), (x0, y + 1.5 * k, 14.0 * k, 1.2 * k), pub_box(accent, clear, 0.0)));
                            y += 5.0 * k;
                        }
                        let look = Look {
                            head: accent,
                            body: soft,
                            small: soft,
                            fill: Rgba::new(accent.r(), accent.g(), accent.b(), 0x1A),
                            outline: clear,
                            width: 0.0,
                            radius: card_r,
                        };
                        let foot = footer(&mut around, &look, true, true);
                        let bottom = foot - 4.0 * k;
                        let h = room(y, bottom)?;
                        let gap = 5.0 * k;
                        let cw = (0.3 * iw).max(48.0 * k).min(0.45 * iw);
                        let (mw, cx) = (iw - cw - gap, x0 + iw - cw);
                        behind.push(("Map Card".into(), (x0, y, mw, h), pub_card(white, card_line, 0.4, card_r)));
                        let frame = (x0 + card_pad, y + card_pad, mw - 2.0 * card_pad, h - 2.0 * card_pad);
                        let column = Column { x: cx + card_pad, y: y + card_pad, w: cw - 2.0 * card_pad, h: h - 2.0 * card_pad };
                        (page_w, page_h, frame, Some(column))
                    }
                    Style::Edge => {
                        // A kicker, the title and the subtitle at the top left; the map from one side
                        // of the page to the other; the headline figures; under a thin rule, the
                        // footer with no boxes. On a dark paper (the rule a presentation's blank
                        // page uses) the texts are light.
                        let (ink, soft) = if dark_paper.is_some() { (light_ink, Rgba::rgb(0xCF, 0xC6, 0xB8)) } else { (ink, soft) };
                        let mut y = m + pad;
                        if let Some(t) = &kicker {
                            let pt = 9.0 * text_k;
                            // Letter spacing in points, and the millimetres it adds to each character.
                            let spacing = 0.18 * pt;
                            // As the renderer spaces them: 1.33 points of the drawing per point of spacing.
                            let added = spacing * 1.33 / rustgis_map::layout::PT_PER_MM;
                            let t = capitals(&fill(t));
                            // Measured as drawn: what its tokens fill in is in capitals too.
                            let width = |x: &str| {
                                let x = drawn(x).to_uppercase();
                                crate::render::report::width_mm(&x, pt as f32, true) + x.chars().count() as f64 * added
                            };
                            // As `broken`: a text with the map's name or a layer statistic is kept
                            // whole and wraps as it is drawn.
                            let live = t.contains("{map}")
                                || rustgis_map::graphics::has_time_tokens(&t)
                                || !rustgis_map::layout::stat_tokens(&t).is_empty();
                            let lines = if live {
                                let lines = crate::render::report::wrap_with(&drawn(&t), iw, width);
                                Broken { text: t, lines, wrap: true }
                            } else {
                                Broken::from(crate::render::report::wrap_with(&t, iw, width))
                            };
                            let kh = lines.lines.len() as f64 * pitch(pt) + 1.0 * k;
                            let colour = accent_ink(accent, page_colour.unwrap_or(Rgba::rgb(0xFF, 0xFF, 0xFF)), ink);
                            let mut kind = pub_text(lines, pt, colour, true, TextAlign::Left);
                            // The stored text is in capitals but for its tokens, which the case
                            // covers (#3126). With nothing left to raise, no case: a saved project
                            // asks for none.
                            if let ElementKind::Text { text, letter_spacing, case, .. } = &mut kind {
                                *letter_spacing = spacing;
                                if *text != text.to_uppercase() {
                                    *case = TextCase::Upper;
                                }
                            }
                            around.push(("Kicker".into(), (x0, y, iw, kh), kind));
                            y += kh;
                        }
                        if let Some(t) = &title {
                            let big = if slide { 30.0 } else { title_pt * 1.3 };
                            let lines = wrap_as(t, iw, big, true);
                            let th = lines.lines.len() as f64 * pitch(big);
                            around.push(("Title".into(), (x0, y, iw, th), pub_text(lines, big, ink, true, TextAlign::Left)));
                            y += th;
                        }
                        if let Some(t) = &subtitle {
                            let lines = wrap(t, iw, sub_pt);
                            let sh = lines.lines.len() as f64 * pitch(sub_pt);
                            around.push(("Subtitle".into(), (x0, y, iw, sh), pub_text(lines, sub_pt, soft, false, TextAlign::Left)));
                            y += sh;
                        }
                        let ft = if y > m + pad { y + 4.0 * k } else { y };
                        let look = Look { head: ink, body: soft, small: soft, fill: clear, outline: clear, width: 0.0, radius: 0.0 };
                        let rule = footer(&mut around, &look, true, true) - 3.0 * k;
                        around.push((
                            "Footer Rule".into(),
                            (x0, rule, iw, 1.0),
                            ElementKind::Line {
                                color: soft,
                                width: 0.5,
                                dir: LineDir::Horizontal,
                                head: LineHead::None,
                                dash: None,
                                points: Vec::new(),
                            },
                        ));
                        // The headline figures, in columns of one width between the map and the rule,
                        // as tall as the tallest.
                        let mut bottom = rule - 3.0 * k;
                        if !headlines.is_empty() {
                            let (gap, value_pt) = (5.0 * k, if slide { 30.0 } else { 22.0 * k });
                            let n = headlines.len() as f64;
                            let cw = (iw - gap * (n - 1.0)) / n;
                            let columns: Vec<(Broken, Broken)> = headlines
                                .iter()
                                .map(|(value, label)| {
                                    let label = label.as_deref().map(|t| wrap(t, cw, body_pt)).unwrap_or_default();
                                    (wrap_as(value, cw, value_pt, true), label)
                                })
                                .collect();
                            let height = |b: &Broken, pt: f64| b.lines.len() as f64 * pitch(pt);
                            let band = columns.iter().map(|(v, l)| height(v, value_pt) + height(l, body_pt)).fold(0.0, f64::max);
                            let top = bottom - band;
                            for (i, (value, label)) in columns.into_iter().enumerate() {
                                let x = x0 + i as f64 * (cw + gap);
                                let (vh, lh) = (height(&value, value_pt), height(&label, body_pt));
                                around.push((
                                    format!("Figure {} Value", i + 1),
                                    (x, top, cw, vh),
                                    pub_text(value, value_pt, ink, true, TextAlign::Left),
                                ));
                                if !label.lines.is_empty() {
                                    around.push((
                                        format!("Figure {} Label", i + 1),
                                        (x, top + vh, cw, lh),
                                        pub_text(label, body_pt, soft, false, TextAlign::Left),
                                    ));
                                }
                            }
                            bottom = top - 3.0 * k;
                        }
                        (page_w, page_h, (0.0, ft, page_w, room(ft, bottom)?), None)
                    }
                    Style::Panel => {
                        // The map at the left, as tall as the sheet allows; a pale panel at the right with
                        // the title and subtitle, then the locator and the legend, and the sources and the
                        // reference at its foot; the note and authorship across the bottom.
                        let gap = 5.0 * k;
                        let pw = ((if slide { 0.36 } else { 0.3 }) * iw).max(48.0 * k).min(0.45 * iw);
                        let (mw, px) = (iw - pw - gap, x0 + iw - pw);
                        let top = m + pad;
                        // With its frame cut to the area, the sources and reference go under the map, in
                        // the room the frame left, and the panel holds the title, locator and legend.
                        let under = freed > 0.0;
                        let foot = footer(&mut around, &plain, true, under);
                        let panel_bottom = foot - 4.0 * k;
                        let tint = Rgba::new(accent.r(), accent.g(), accent.b(), 0x18);
                        behind.push(("Panel Box".into(), (px, top, pw, panel_bottom - top), pub_box(tint, clear, 0.0)));
                        let ip = 3.0 * k;
                        let (ix, tw) = (px + ip, pw - 2.0 * ip);
                        let mut y = top + ip;
                        if let Some(t) = &title {
                            let lines = wrap_as(t, tw, title_pt, true);
                            let th = lines.lines.len() as f64 * pitch(title_pt);
                            around.push(("Title".into(), (ix, y, tw, th), pub_text(lines, title_pt, ink, true, TextAlign::Left)));
                            y += th + 1.0 * k;
                        }
                        if let Some(t) = &subtitle {
                            let lines = wrap(t, tw, sub_pt);
                            let sh = lines.lines.len() as f64 * pitch(sub_pt);
                            around.push(("Subtitle".into(), (ix, y, tw, sh), pub_text(lines, sub_pt, soft, false, TextAlign::Left)));
                            y += sh;
                        }
                        if y > top + ip {
                            around.push((
                                "Panel Rule".into(),
                                (ix, y + 1.5 * k, tw, 1.0),
                                ElementKind::Line {
                                    color: accent,
                                    width: 1.0,
                                    dir: LineDir::Horizontal,
                                    head: LineHead::None,
                                    dash: None,
                                    points: Vec::new(),
                                },
                            ));
                            y += 4.0 * k;
                        }
                        // The headline figures, one under another, each value over its label.
                        for (i, (value, label)) in headlines.iter().enumerate() {
                            let value = wrap_as(value, tw, title_pt, true);
                            let vh = value.lines.len() as f64 * pitch(title_pt);
                            let name = format!("Figure {} Value", i + 1);
                            around.push((name, (ix, y, tw, vh), pub_text(value, title_pt, ink, true, TextAlign::Left)));
                            y += vh;
                            let label = label.as_deref().map(|t| wrap(t, tw, body_pt)).unwrap_or_default();
                            if !label.lines.is_empty() {
                                let lh = label.lines.len() as f64 * pitch(body_pt);
                                let name = format!("Figure {} Label", i + 1);
                                around.push((name, (ix, y, tw, lh), pub_text(label, body_pt, soft, false, TextAlign::Left)));
                                y += lh;
                            }
                            y += if i + 1 < headlines.len() { 2.0 * k } else { 3.0 * k };
                        }
                        if !under {
                            let moved = foot - footer(&mut Vec::new(), &plain, true, true);
                            panel_head = Some((y - top + ip, moved));
                        }
                        // The sources and the reference, stacked up from the panel's foot.
                        let mut yb = panel_bottom - ip;
                        for (name, head, lines) in sections(tw, head_pt, body_pt).into_iter().rev().filter(|_| !under) {
                            let (hh, bh) = (head.lines.len() as f64 * pitch(head_pt), lines.lines.len() as f64 * pitch(body_pt));
                            yb -= hh + bh;
                            around.push((
                                format!("{name} Heading"),
                                (ix, yb, tw, hh),
                                pub_text(head, head_pt, accent, true, TextAlign::Left),
                            ));
                            if !lines.lines.is_empty() {
                                around.push((name.to_string(), (ix, yb + hh, tw, bh), section_text(name, lines, body_pt, soft)));
                            }
                            yb -= 3.0 * k;
                        }
                        if yb - y < 30.0 * k {
                            let figures = if headlines.is_empty() { "" } else { " the figures," };
                            return Err(format!(
                                "the panel's texts leave no room for the locator and the legend: shorten the title,{figures} the sources or the reference"
                            ));
                        }
                        (page_w, page_h, (x0, top, mw, room(top, panel_bottom)?), Some(Column { x: ix, y, w: tw, h: yb - y }))
                    }
                    Style::Editorial => {
                        // A magazine's page: the title large in serif at the top left in the accent colour,
                        // the subtitle under it, the map below; a column at the right, under a rule, with
                        // its heading (the third of `headings`), the note (the map's story), the locator
                        // and the legend; the sources and reference boxed under both.
                        // Its title and subtitle are serif: with none installed, drawn in the sans, said.
                        if (title.is_some() || subtitle.is_some())
                            && let Some(w) = font_warning(FontFamily::Serif, None, false, (false, false))
                        {
                            warnings.push(format!("the editorial title and subtitle: {w}"));
                        }
                        let gap = 6.0 * k;
                        let cw = (0.3 * iw).max(45.0 * k).min(0.4 * iw);
                        let (mw, cx) = (iw - cw - gap, x0 + iw - cw);
                        let serif_wrap = |t: &str, w: f64, pt: f64, bold: bool| broken(t, w, pt, bold, TextAlign::Left, FontFamily::Serif);
                        let (big, sub) = if slide { (30.0, 16.0) } else { (30.0 * k, 13.0 * k) };
                        let mut y = m + pad;
                        if let Some(t) = &title {
                            let lines = serif_wrap(t, mw, big, true);
                            let th = lines.lines.len() as f64 * pitch(big);
                            around.push((
                                "Title".into(),
                                (x0, y, mw, th),
                                pub_text_in(lines, big, accent, true, TextAlign::Left, FontFamily::Serif),
                            ));
                            y += th + 1.0 * k;
                        }
                        if let Some(t) = &subtitle {
                            let lines = serif_wrap(t, mw, sub, false);
                            let sh = lines.lines.len() as f64 * pitch(sub);
                            around.push((
                                "Subtitle".into(),
                                (x0, y, mw, sh),
                                pub_text_in(lines, sub, soft, false, TextAlign::Left, FontFamily::Serif),
                            ));
                            y += sh;
                        }
                        let foot = footer(&mut around, &plain, false, true);
                        let fb = foot - 4.0 * k;
                        let mut cy = m + pad;
                        around.push((
                            "Column Rule".into(),
                            (cx, cy, cw, 1.0),
                            ElementKind::Line {
                                color: accent,
                                width: 1.5,
                                dir: LineDir::Horizontal,
                                head: LineHead::None,
                                dash: None,
                                points: Vec::new(),
                            },
                        ));
                        cy += 3.0 * k;
                        if let Some(hd) = headings.get(2).filter(|h| !h.trim().is_empty()) {
                            let pt = head_pt * 1.2;
                            let lines = wrap_as(&capitals(&fill(hd)), cw, pt, true);
                            let hh = lines.lines.len() as f64 * pitch(pt);
                            around.push(("Column Heading".into(), (cx, cy, cw, hh), pub_text(lines, pt, accent, true, TextAlign::Left)));
                            cy += hh + 2.0 * k;
                        }
                        if let Some(t) = &note {
                            let pt = body_pt * 1.15;
                            let lines = wrap(t, cw, pt);
                            let nh = lines.lines.len() as f64 * pitch(pt);
                            around.push(("Note".into(), (cx, cy, cw, nh), pub_text(lines, pt, soft, false, TextAlign::Left)));
                            cy += nh + 4.0 * k;
                        }
                        if fb - cy < 30.0 * k {
                            warnings
                                .push("the column's note leaves the locator and the legend little room under it: shorten the note".into());
                        }
                        let ft = y + 4.0 * k;
                        // The column over the locator, from the frame's top: none of it moves
                        // under a cut frame.
                        panel_head = Some((cy - ft, 0.0));
                        (page_w, page_h, (x0, ft, mw, room(ft, fb)?), Some(Column { x: cx, y: cy, w: cw, h: (fb - cy).max(0.0) }))
                    }
                }
            } else {
                if style != Style::Classic {
                    warnings.push(format!(
                        "style \"{}\" arranges a sheet's texts, which a figure leaves to its caption: left out",
                        style.code()
                    ));
                }
                // A figure: the map edge to edge, a line of the projection and datum under it.
                // Every text a figure leaves to its caption, given anyway, is said to be left out.
                let asked = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
                for (field, given) in [
                    ("title", title.is_some()),
                    ("subtitle", subtitle.is_some()),
                    ("sources", !sources.is_empty()),
                    ("note", note.is_some()),
                    // An empty author asks for none: nothing left out.
                    ("author", asked("author") && author.is_some()),
                    ("headings", !headings.is_empty()),
                ] {
                    if given {
                        warnings.push(format!("{field} goes in the figure's caption, not on it: left out"));
                    }
                }
                let line = reference.iter().map(|t| fill(t)).collect::<Vec<_>>().join(" · ");
                // A millimetre in from the paper's edges, which a journal may trim.
                let lines = wrap(&line, page_w - 2.0, FIGURE_PT);
                if lines.lines.len() > 1 {
                    warnings.push("the reference is wider than the figure: it wraps under the map".into());
                }
                let note_h = lines.lines.len() as f64 * pitch(FIGURE_PT) + 1.0;
                let fh = if page_h > 0.0 {
                    page_h - note_h
                } else {
                    let shape = aspect(&plane).unwrap_or_else(|| {
                        warnings.push("the extent's shape on the map's projection isn't known: the figure is 4 wide by 3 tall".into());
                        0.75
                    });
                    (page_w * shape).clamp(0.45 * page_w, 1.3 * page_w).round()
                };
                if fh < 40.0 {
                    return Err("the reference leaves the map no room: shorten it".into());
                }
                let h = if page_h > 0.0 { page_h } else { (fh + note_h).ceil() };
                around.push((
                    "Reference".into(),
                    (1.0, fh + 1.0, page_w - 2.0, note_h - 1.0),
                    pub_text(lines, FIGURE_PT, ink, false, TextAlign::Left),
                ));
                (page_w, h, (0.0, 0.0, page_w, fh), None)
            })
        })();
        let laid = match attempt {
            Ok(laid) => laid,
            Err(e) if passes == 0 || settled => return Err(e),
            Err(_) => {
                (freed, settled) = (held, true);
                continue;
            }
        };
        let (_, _, (_, _, lw, lh), _) = laid;
        // Worked out on the first pass (the width doesn't change), aimed at on the others, whose
        // footer can grow (a panel's sources move under the map) and so need a pass or two more.
        if passes == 0 {
            // The frame's height for the area at its width, with a seventh more of its surroundings.
            // Slides keep their fixed canvas even for a wide map; paper can shorten as before.
            let area = (sheet && !slide && matches!(style, Style::Panel | Style::Editorial))
                .then(|| aspect(&plane))
                .flatten()
                .map(|a| (((lw - 2.0 * room_side - ring_l - ring_r).max(1.0) * a + 2.0 * room_end + ring_t + ring_b) * 1.15).max(40.0 * k));
            // The least a sheet is cut to, with 1·k to spare (a pass may land 0.5 mm short): its
            // column's texts down to the locator and 30·k for it and the legend (which the panel's
            // check asks for), or the 40·k the map's frame needs. A shorter frame fails the next
            // pass and leaves the sheet uncut.
            let least = panel_head.map_or(0.0, |(head, _)| (head + 31.0 * k).max(41.0 * k));
            // And its outside labels' ring takes no more than half of it, or it is refused.
            let least = least.max(2.0 * (ring_t + ring_b) + k);
            // Only a frame clearly too tall is cut, and one the page can give up with what moves
            // under the map.
            target = area.map(|cut| cut.max(least)).filter(|n| *n < 0.97 * lh && *n + moved_under(panel_head) < lh);
        }
        passes += 1;
        let reached = target.is_none_or(|n| (lh - n).abs() <= 0.5);
        match target {
            Some(n) if !settled && !reached && passes < 5 => {
                // The first cut's frame also loses what moves under the map; the later ones have
                // given it back already.
                let moving = if freed > 0.0 { 0.0 } else { moved_under(panel_head) };
                (held, freed) = (freed, (freed + lh - n - moving).max(0.0));
            }
            // A cut is taken only with the legend whole in the column the frame leaves: else the
            // sheet is cut less, or, with no pass or no cut left for that, not at all.
            _ if freed > 0.0 => {
                // The height the frame must grow to for its legend: none when the column holds it.
                let short = laid.3.filter(|_| legend.is_some() || colorbar).and_then(|c| {
                    // The frame as it will be drawn: less the ring its outside labels take.
                    let framed = (lw - ring_l - ring_r, lh - ring_t - ring_b);
                    let inner = inner_frame(framed, (room_side, room_end));
                    let (center, scale) = fit_frame(s.map(), &extent, rectangle.as_ref(), whole_globe, inner)
                        .map(|(center, fitted)| (center, fixed_scale.unwrap_or(fitted)))?;
                    // Read on a copy: the session's map is only changed after the last refusal.
                    let mut map = s.map().clone();
                    let at = crate::render::layout::frame_render_scale(&map, center, scale);
                    let reading = sync_to_frame(&mut map, center, scale, framed, at);
                    let content = legend_content(&mut map, center, scale, framed, Some(c), reading);
                    // A legend of unknown size gets a fixed one, which no cut is raised for: said.
                    if !content.said.is_empty() {
                        return None;
                    }
                    let count = locators.len() as f64;
                    let under = if locators.is_empty() { 0.0 } else { column_side(c, count, k) + 3.0 * k };
                    if column_holds(&content, c.w, c.h - under, legend_pad) {
                        return None;
                    }
                    let need = (content.column_height() + 2.0 * legend_pad).max(MIN_LEGEND_MM);
                    // The locator shrinks to 0.45 of the column before the legend under it does.
                    let full = column_side(Column { h: f64::INFINITY, ..c }, count.max(1.0), k);
                    let tall = if locators.is_empty() { need } else { ((3.0 * k + need) / 0.55).min(full + 3.0 * k + need) };
                    Some(lh - c.h + tall + 1.0 * k)
                });
                let uncut = lh + freed + moved_under(panel_head);
                match short {
                    None => break laid,
                    Some(n) if !settled && passes < 5 && n < 0.97 * uncut && freed + lh > n => {
                        (target, held, freed) = (Some(n), freed, freed + lh - n);
                    }
                    Some(_) => (freed, settled) = (0.0, true),
                }
            }
            _ => break laid,
        }
    };
    // The content in the middle of the page: what the sheet laid out on its shorter page moves down
    // by half of what it freed (what spans the whole page was laid on it, and stays).
    for (_, r, _) in around.iter_mut().chain(behind.iter_mut()) {
        r.1 += freed / 2.0;
    }
    let (fy, column, h) = if freed > 0.0 && sheet {
        (fy + freed / 2.0, column.map(|c| Column { y: c.y + freed / 2.0, ..c }), page_full)
    } else {
        (fy, column, h)
    };
    // A mosaic's key map takes part of the map's area, and all that follows places the surrounds
    // on it; its panels take the rest.
    let ((fx, fy, fw, fh), cells) =
        if mosaic { mosaic_cells((fx, fy, fw, fh), panels.len(), 3.0 * k) } else { ((fx, fy, fw, fh), Vec::new()) };
    // The frame gives up the ring its outside labels are written in, on each edge they are on.
    // Like the strips inside, it takes no more than half of the box the frame and its rings fill.
    if outside && (ring_l + ring_r > fw / 2.0 || ring_t + ring_b > fh / 2.0) {
        return Err(
            "grid \"labelSize\" leaves no room for the map: labels this large outside the frame would take more than half of it".into()
        );
    }
    let (fx, fy, fw, fh) = (fx + ring_l, fy + ring_t, fw - ring_l - ring_r, fh - ring_t - ring_b);
    // The extent fits within the grid's label strips (drawn inside the frame along its labelled
    // edges), on both sides so it stays centred, and its labels cover none of it.
    let (strip_w, strip_h) = (2.0 * room_side, 2.0 * room_end);
    if fw - strip_w < fw / 2.0 || fh - strip_h < fh / 2.0 {
        warnings.push("the frame is too small to keep its grid's labels off the map's edges: they may cover them".into());
    }
    let (inner_w, inner_h) = inner_frame((fw, fh), (room_side, room_end));
    let (center, fitted) = fit_frame(s.map(), &extent, rectangle.as_ref(), whole_globe, (inner_w, inner_h))
        .ok_or("the extent can't be drawn on the map's projection")?;
    let scale = fixed_scale.unwrap_or(fitted);
    // A scale asked for that shows less than the extent (or the globe seen whole) is kept, and
    // said with the one that would show it whole (#3739): nothing is cut without a word.
    if let Some(asked) = fixed_scale {
        let needs = if whole_globe {
            // The globe edge to edge, unrounded: the room `fit_frame` leaves round it isn't cut.
            let view = s.map().center_lonlat();
            let edge_to_edge = globe_scale(s.map(), Coord::new(view.x, 0.0), inner_w.min(inner_h));
            (asked < edge_to_edge * (1.0 - 1e-9)).then(|| ("the globe", round_scale(edge_to_edge)))
        } else {
            let whole = match rectangle.as_ref() {
                Some(plane) => rustgis_map::layout::fit_scale_plane(s.map(), plane, inner_w, inner_h),
                None => fit_scale(s.map(), &extent, inner_w, inner_h),
            };
            // `fit_scale` keeps a tenth of spare: a scale that shows the extent edge to edge holds it.
            whole
                .map(|(_, fitted)| fitted / rustgis_map::layout::FIT_MARGIN)
                .filter(|edge_to_edge| asked < edge_to_edge * (1.0 - 1e-9))
                .map(|edge_to_edge| ("the extent", round_scale(edge_to_edge)))
        };
        if let Some((what, needed)) = needs {
            let ratio = |v: f64| crate::render::layout::scale_ratio_text(v, comma);
            warnings.push(format!("{what} needs {} to fit; drawn at {}, its edges left out", ratio(needed), ratio(asked)));
        }
    }
    let mut panel_views = Vec::with_capacity(panels.len());
    let mut too_small = Vec::new();
    for (i, (panel, &(.., w, h))) in panels.iter().zip(&cells).enumerate() {
        let (panel_center, fitted) = fit_frame(s.map(), &panel.extent, None, false, (w, h))
            .ok_or_else(|| format!("panels[{i}] can't be drawn on the map's projection"))?;
        // A scale given is kept, and said where it shows less than the panel's extent: nothing is
        // cut without a word (#3579).
        if let Some(scale) = panel.scale {
            // `fit_scale` keeps a tenth of spare: a scale that shows the extent edge to edge holds it.
            let holds = fit_scale(s.map(), &panel.extent, w, h)
                .is_none_or(|(_, whole)| scale >= whole / rustgis_map::layout::FIT_MARGIN * (1.0 - 1e-9));
            if !holds {
                too_small.push(format!("panels[{i}] at 1:{scale} (1:{fitted:.0} does)"));
            }
        }
        panel_views.push((panel_center, panel.scale.unwrap_or(fitted)));
    }
    let frame_render_scales = |map: &rustgis_map::Map, center: Coord, scale: f64| -> Vec<f64> {
        let mut scales = Vec::with_capacity(1 + panel_views.len());
        scales.push(crate::render::layout::frame_render_scale(map, center, scale));
        for &(panel_center, panel_scale) in &panel_views {
            scales.push(crate::render::layout::frame_render_scale(map, panel_center, panel_scale));
        }
        scales
    };
    if sources_auto {
        let scales = frame_render_scales(s.map(), center, scale);
        let (fitted_info, _) = collect_default_sources(s.map(), Some(&scales));
        if fitted_info.credits != sources {
            if !can_retry_sources {
                return Err("layout.publication could not settle its default Sources: give \"sources\"".into());
            }
            return Ok(PublicationOutcome::RetrySources(fitted_info.credits));
        }
    }
    warnings.extend(panels_warning(
        &too_small,
        "is at a scale that doesn't show its whole extent",
        "are at scales that don't show their whole extents",
    ));
    // A name given past the limit is refused, as layout.new refuses it, not cut (#2639).
    let given = crate::cmd::within("name", "a layout's name", ps(p, "name").unwrap_or(PUBLICATION_NAME).trim(), crate::cmd::MAX_NAME)?;
    let (name, name_cut) = unique_name(s, "New Publication Layout", "the name given", &given);
    let mut l = Layout::new(name.clone(), w, h);
    (l.decimal_comma, l.paper, l.day_first_date) = (comma, page_colour, language.day_first);
    let (over, under): (Vec<_>, Vec<_>) = page_wide.into_iter().partition(|e| e.3);
    for (n, r, kind, _) in under {
        l.add(&n, r, kind);
    }
    for (n, r, kind) in behind {
        l.add(&n, r, kind);
    }
    let frame = l.add(
        "Map Frame",
        (fx, fy, fw, fh),
        ElementKind::MapFrame {
            map: s.map().name.clone(),
            center,
            scale,
            shape: FrameShape::Rectangle,
            grid: grid.clone(),
            grids: Vec::new(),
            sections: Vec::new(),
            extent_of: None,
            extent_color: rustgis_map::layout::INDICATOR_COLOR,
            extent_width: rustgis_map::layout::INDICATOR_WIDTH,
            extent_fill: None,
            more_extents: Vec::new(),
            extent_numbers: false,
            hide_graticule: false,
            theme: None,
            border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
            // A map that runs to the page's edges has no border.
            border_width: if edge { 0.0 } else { rustgis_map::layout::FRAME_BORDER_WIDTH },
            bearing: 0.0,
            pitch: 0.0,
        },
    );
    if mosaic {
        let labels: Vec<Option<String>> = panels.iter().map(|panel| panel.label.clone()).collect();
        warnings.extend(add_panels(&mut l, &s.map().name, frame, &cells, &panel_views, &labels, &drawn, k, text_k, ink));
    }
    // Over the map, clear of the grid's labels (drawn inside the frame along its labelled
    // edges): the north arrow, the legend sized to what it lists, the scale bar with the numeric
    // scale under it, and the locator, each on a pale box. Each takes the corner where it covers
    // the least of what the map draws; by default (and when it makes no difference) the locator at
    // the top left, the arrow at the top right, the legend at the bottom left and the scale at the
    // bottom right.
    let paper = dark_paper.map_or(Rgba::new(0xFF, 0xFF, 0xFF, 225), |c| Rgba::new(c.r(), c.g(), c.b(), 225));
    let surround_ink = dark_paper.map(|_| light_ink);
    let (e, small_pt) = if sheet { (4.0 * k, if slide { 12.0 } else { 6.5 * k }) } else { (2.0, 6.0) };
    let room = |labelled: bool, side: bool| {
        e + if !labelled {
            0.0
        } else if side {
            room_side
        } else {
            room_end
        }
    };
    let (left, right, top, bottom) =
        (room(labelled.left, true), room(labelled.right, true), room(labelled.top, false), room(labelled.bottom, false));
    let (aw, ah) = if sheet { (8.0 * k, 12.0 * k) } else { (5.0, 7.5) };
    // The locator: a globe (a copy of the map's polygon layers on the globe, its diameter nearly
    // the frame's) or the surrounding region on the map itself, the area outlined on either by
    // the map frame's extent indicator.
    // Two locators sit side by side, each `side` square.
    let (locator_count, locator_gap) = (locators.len().max(1) as f64, 3.0 * k);
    let side = match column {
        Some(c) => column_side(c, locator_count, k),
        None if sheet => (0.24 * fw.min(fh)).clamp(25.0 * k, 70.0 * k),
        None => (0.3 * fw.min(fh)).clamp(18.0, 45.0),
    };
    let mut locator_cut = None;
    let mut locator_losses: Vec<rustgis_data::loss::Note> = Vec::new();
    let mut globe_map: Option<(Option<usize>, rustgis_map::Map)> = None;
    let globe_locator = match locators.contains(&Locator::Globe) {
        false => None,
        true => {
            let src = s.map();
            let base = format!("{} Locator", src.name);
            // A locator an earlier sheet made that no layout shows any more (its layout deleted)
            // is replaced, so sheets made again and again don't leave a trail of them; one still
            // shown is kept, and the new one numbered beside it. One the inset is asked to draw
            // (#3739) is that sheet's, never replaced.
            let orphan = locator_orphan(s).filter(|i| s.project.maps.get(*i).map(|m| m.name.as_str()) != locator_map.as_deref());
            let name = match orphan.and_then(|i| s.project.maps.get(i)) {
                Some(x) => x.name.clone(),
                None => {
                    let name = numbered(&base, |n| s.project.maps.iter().any(|x| x.name.eq_ignore_ascii_case(n)));
                    locator_cut = crate::cmd::name_cut("New Publication Layout", "the locator map's name", &base, &name);
                    name
                }
            };
            // A new map of what the globe draws, not a clone of the whole map (every layer's
            // features): its basemap (the land and borders around the area), graticule and body,
            // and the map's own polygon layers that show, unlabelled: the land at a glance, no
            // raster or streamed layer (read again) nor points and lines cluttering a small disc.
            // Not its web tiles (fetched and drawn over the basemap on the disc), swipe, time
            // slider, layer groups (their hidden layers left out here), bookmarks or animation.
            let mut m = rustgis_map::Map::new(name);
            (m.basemap, m.paper) = (src.basemap, src.paper);
            m.graticule = src.graticule;
            m.body = src.body.clone();
            m.set_projection(rustgis_map::Projection::Globe);
            let globe = globe_scale(&m, Coord::new(center.x, 0.0), side * 0.92);
            // Each polygon simplified to a tenth of a millimetre on the disc (its scale in metres),
            // so the project keeps a sketch of the layers for it, not a second full copy of them.
            let tolerance_m = globe * 1e-4;
            // What Simplify left alone or changed beyond simplifying in what the sketch keeps (a
            // latitude past a pole taken as the pole, a polygon left as it was, a valid polygon made
            // invalid, #4520): said in the warnings, one per kind (#1811).
            let notes = std::cell::Cell::new(rustgis_analysis::SimplifyNotes::default());
            // On the locator, sub-tolerance rings keep their outline rather than becoming triangles.
            let sketch = |g: &rustgis_data::Geometry| {
                let (mut simple, mut said) = rustgis_analysis::simplify_geometry(g, tolerance_m);
                let mut restored = false;
                if let (rustgis_data::Geometry::Polygon(original), rustgis_data::Geometry::Polygon(reduced)) = (g, &mut simple) {
                    for (original, reduced) in original.iter().flatten().zip(reduced.iter_mut().flatten()) {
                        let mut extent = Extent::EMPTY;
                        // Keep the extent continuous across the antimeridian.
                        let mut longitude = original.iter().find(|c| c.is_finite()).map_or(0.0, |c| c.x);
                        for &c in original.iter().filter(|c| c.is_finite()) {
                            longitude += (c.x - longitude + 180.0).rem_euclid(360.0) - 180.0;
                            extent.expand(Coord::new(longitude, c.y));
                        }
                        let projected = rustgis_geom::extent_to_merc(&extent);
                        let size_m =
                            projected.width().hypot(projected.height()) * extent.center().y.clamp(-85.0, 85.0).to_radians().cos().max(0.01);
                        if size_m < tolerance_m {
                            // The ring as it was: its vertices past a pole stay where they were.
                            said.past_pole = said.past_pole.saturating_sub(rustgis_analysis::past_pole(original.iter()));
                            *reduced = original.clone();
                            restored = true;
                        }
                    }
                }
                // What it keeps is counted again for validity (#4520): a ring put back may undo a
                // problem, or meet a simplified one.
                if restored {
                    said.recount_invalid(g, &simple);
                }
                match &simple {
                    rustgis_data::Geometry::Polygon(polys) if polys.iter().flatten().all(|ring| ring.len() >= 4) => {
                        let mut all = notes.get();
                        all.add(&said);
                        notes.set(all);
                        simple
                    }
                    // The polygon as it was: nothing Simplify did is kept, but one it left as it was
                    // (a missing coordinate) is still said.
                    _ => {
                        let mut all = notes.get();
                        all.add(&rustgis_analysis::SimplifyNotes { broken: said.broken, capped: said.capped, ..Default::default() });
                        notes.set(all);
                        g.clone()
                    }
                }
            };
            m.layers = src
                .layers
                .iter()
                .filter(|l| {
                    src.shows(l) && !l.is_raster() && l.source.is_none() && l.geometry_type() == rustgis_data::GeometryType::Polygon
                })
                .map(|l| {
                    // (Sharing the rows: `Features` is copy-on-write, replaced just below.)
                    let mut layer = l.clone();
                    layer.renew_instance_id();
                    // The joined values stay as fields: the joined side isn't in this map (#4161).
                    layer.joins.clear();
                    // Simplified sketches aren't the source's rows: saving them would overwrite it.
                    layer.gpkg = None;
                    layer.postgis = None;
                    layer.synced = None;
                    // Sketched in longitude/latitude, whatever system the layer holds its
                    // coordinates in. A feature with a place that can't be given there isn't
                    // drawn, which the map says of the layer it draws ([`Layer::unplaced`]).
                    let (lonlat, _) = l.dataset.in_lonlat_leaving_out()?;
                    layer.dataset.held_in = rustgis_data::raster::Crs::LonLat;
                    // Sized once: the layer keeps these rows, so no spare capacity is left behind.
                    let mut features = rustgis_data::Features::from(Vec::with_capacity(lonlat.features.len()));
                    for f in lonlat.features.rows() {
                        features.push_parts(f.id(), f.geometry().map(|g| sketch(&g)), f.values().map(|v| v.to_value()).collect());
                    }
                    layer.dataset.features = features;
                    layer.touch_geometry();
                    layer.selection.clear();
                    layer.labels.enabled = false;
                    Ok(layer)
                })
                .collect::<Result<_, String>>()?;
            // All but reaching beyond 85.05°, which any world map does (`without_polar`).
            // Route coded losses through `Session::say` alone (not `warnings` too) so `--strict`,
            // Python, MCP and desktop see each loss once with its code (#4520).
            for note in notes.get().without_polar().notes("the globe locator, simplifying its polygons") {
                if note.loss.is_some() {
                    locator_losses.push(note);
                } else {
                    warnings.push(note.text);
                }
            }
            let name = m.name.clone();
            if orphan.and_then(|i| s.project.maps.get(i)).is_some() {
                warnings.push(format!("the map '{name}', which no layout showed, is replaced by this sheet's globe"));
            }
            globe_map = Some((orphan, m));
            Some((name, globe, FrameShape::Circle, center))
        }
    };
    // The inset first: it outlines the area, and the globe after it outlines the inset.
    // The inset's centre and scale here are the frame's: its own are worked out as it is added.
    let inset_locator = locators
        .contains(&Locator::Inset)
        .then(|| (locator_map.clone().unwrap_or_else(|| s.map().name.clone()), scale, FrameShape::Rectangle, center));
    let locator_maps: Vec<_> = [(Locator::Inset, inset_locator), (Locator::Globe, globe_locator)]
        .into_iter()
        .filter_map(|(kind, frame)| frame.map(|frame| (kind, frame)))
        .collect();
    let locators_w = locator_count * side + (locator_count - 1.0) * locator_gap;
    // The legend lists what the frame draws: its map synced to the frame's view first, as an
    // export does, so a streamed layer has its features there. (This changes the session's map,
    // so it comes after the last refusal: nothing below fails.) While one is still reading, the
    // classes can't be known: the legend gets a fixed size, to fit by hand. Nothing drawn in the
    // frame, no legend.
    let render_scale = crate::render::layout::frame_render_scale(s.map(), center, scale);
    let reading = sync_to_frame(s.map_mut(), center, scale, (fw, fh), render_scale);
    // Whether a legend picture still loading keeps its size at a render scale unknown.
    let pictures_pending =
        |s: &Session, scale: f64| legend.as_ref().is_some_and(|l| crate::render::layout::tile_legends_pending(s.map(), scale, &l.exclude));
    let LegendContent { mut context, mut sizes, rows: (mut cw, mut ch), bar, base_w, bar_w, bar_measured, said } =
        legend_content(s.map_mut(), center, scale, (fw, fh), column, reading);
    warnings.extend(said);
    // A scale bar given a larger text than the sheet's gets the height for it.
    let text_growth = match &scale_kind {
        Some(ElementKind::ScaleBar { text_size, .. }) => (text_size / bar_pt).max(1.0),
        _ => 1.0,
    };
    let bar_h = if sheet { 8.0 * text_k } else { 6.0 };
    let (sh, nh) = (bar_h * text_growth, pitch(small_pt) + 0.5);
    // The scale bar's box at a scale: the size of its bar and labels and of the scale under them,
    // with the padding (#1379). The bar is the one a box 30 % of the frame's width (25 mm at least)
    // would draw, which sets its length and divisions. The box is the narrowest that draws that same
    // bar: the renderer gives a bar at most 85 % of its box, so the box is at least the bar's length
    // over 0.85.
    if let Some(ElementKind::ScaleBar { frame: of, .. }) = &mut scale_kind {
        *of = frame;
    }
    // Nothing, without a scale bar.
    let scale_box = |ground_per_pt: f64, scale: f64| {
        let Some(bar) = &scale_kind else { return (0.0, 0.0) };
        let ratio = crate::render::layout::scale_ratio_text(scale, comma);
        let text = scale_text_mm(&ratio, small_pt, false);
        (scale_box_width(ground_per_pt, fw, bar, comma, text), sh + nh)
    };
    let ground_per_pt = |s: &Session, center: Coord, scale: f64| {
        s.map().ground_res_at(&rustgis_map::layout::frame_camera(s.map(), center, scale, 0.0, 0.0))
    };
    let pad = legend_pad;
    // The surrounds to place: what each is and its size (the arrangement gives its corner).
    let mut surrounds: Vec<(Surround, f64, f64)> = Vec::new();
    if !locator_maps.is_empty() && column.is_none() {
        surrounds.push((Surround::Locator, locators_w, side));
    }
    // At a continental span the graticule's lines give north, and one arrow can't point north
    // across the whole frame: none, unless "northArrow": "always" (#1379). Left out so, it is said;
    // "northArrow": "none" asks for it, so isn't.
    let arrow = north_arrow.unwrap_or(extent_span_deg(&extent) < CONTINENTAL_DEG);
    if arrow {
        surrounds.push((Surround::Arrow, aw, ah));
    } else if north_arrow.is_none() {
        let north = if step.is_some() { "where the graticule gives north" } else { "where one arrow can't point north across the frame" };
        warnings
            .push(format!("no north arrow: the extent spans {CONTINENTAL_DEG:.0}° or more, {north}; \"northArrow\": \"always\" draws one"));
    }
    // The topmost visible raster with a colour scale that the legend doesn't list by its classes
    // gets a colorbar, under the legend in its box (a map whose theme is a raster on a ramp has its
    // key there, which the legend's rows don't give): an RGB composite over a DEM leaves it to the
    // DEM. A raster drawn by classes has them in the legend's rows instead (#1679). `"colorbar":
    // "none"` leaves it out, and its room in the box with it (#1680).
    // One on top whose pixels aren't read yet has no scale to show: no colorbar, rather than the
    // scale of a raster under it under its name.
    let top_raster = colorbar_top(s.map(), colorbar);
    if let Some(l) = top_raster.filter(|l| !has_color_scale(l)) {
        let why = if l.raster.as_ref().is_some_and(|r| r.error.is_some()) { "couldn't be read" } else { "is still reading" };
        warnings.push(format!(
            "{} {why}, so its colour scale isn't known and the layout has no colorbar for it; add one with layout.addElement once it has read",
            l.name
        ));
    }
    // A colour table whose values can't be known (too many to list) gives the legend no class, and
    // the sheet no key for it; classes from an overview may miss a rare one: said, not left out.
    // Of the rasters the legend keys: none without one.
    if let Some(legend) = &legend {
        warnings.extend(raster_key_notices(s.map(), &legend.exclude, false));
    }
    // A page of cards gives the locator in its column a card of the column's width, and the legend
    // under it one as wide.
    let card = style == Style::Modular && column.is_some();
    let (card_r, card_pad) = (3.0 * k, 2.5 * k);
    let bar_gap = if ch > 0.0 { 2.0 } else { 0.0 };
    // Over the map the box starts held to `LEGEND_MAX_FRAME` (60%) of the frame's height (one that
    // fits whole in the room the map leaves free may take more, below), except where a colorbar's
    // floor (`COLORBAR_MM`, 15 mm) needs more beside tall rows: the title's lines
    // count only up to that, less the rows of the legend beside them: the map isn't moved, veiled
    // or scaled for room the box can't have, and each candidate's rows keep their height (the fit
    // test and the placement below). What is past it, the floor's excess too, is said as cut off.
    let over_map = column.is_none();
    let cap = |rows_h: f64| (fh * LEGEND_MAX_FRAME - 2.0 * pad - rows_h - bar_gap).max(COLORBAR_MM);
    let bar_reserve = |rows_h: f64| if over_map { bar_measured.min(cap(rows_h)) } else { bar_measured };
    let bar_part = if bar.is_some() { bar_reserve(ch) + bar_gap } else { 0.0 };
    let (content_w, content_h) = (if bar.is_some() { cw.max(bar_w) } else { cw }, ch + bar_part);
    let legend_in_column = column.is_some();
    if content_h > 0.0 && !legend_in_column {
        surrounds.push((Surround::Legend, (content_w + 2.0 * pad).min(fw * 0.45), (content_h + 2.0 * pad).min(fh * LEGEND_MAX_FRAME)));
    }
    // Its width is set once the frame's centre and scale are settled, below; nothing reads it before.
    // A globe seen whole has none: its scale holds at its centre only, falling to nothing at its
    // rim, so a bar would read true nowhere else (#2337).
    if scale_kind.is_some() {
        if whole_globe {
            warnings.push("no scale bar: the map shows the whole globe, whose scale holds at its centre only".into());
        } else {
            surrounds.push((Surround::Scale, 0.0, sh + nh));
        }
    }
    // A corner's rectangle for a surround `w` × `h`.
    let at = |corner: usize, w: f64, h: f64| {
        let x = if corner.is_multiple_of(2) { fx + left } else { fx + fw - right - w };
        let y = if corner < 2 { fy + top } else { fy + fh - bottom - h };
        (x, y, w, h)
    };
    // What each surround is called in the answer and in warnings.
    let named = |kind: Surround| match kind {
        Surround::Locator => "locator",
        Surround::Arrow => "north arrow",
        Surround::Legend => "legend",
        Surround::Scale => "scale bar",
    };
    let area = (fx + left, fy + top, fx + fw - right, fy + fh - bottom);
    // What the map draws where, on a grid of the frame (its basemap left out). The map
    // itself is drawn for it, on purpose, as the screen draws it: a grid of 384 cells, a small part
    // of what exporting the sheet draws; a streamed layer draws what it holds and starts reading
    // the frame's area in the background (which the export reads anyway); web tiles aren't fetched.
    let coverage = crate::render::layout::frame_coverage(s.map_mut(), center, scale, fw, fh, 384);
    // The legend's whole box, around its rows and the colorbar under them.
    // A candidate's colorbar reservation follows its own rows, which its column count sets.
    let whole = |(w, h): (f64, f64)| {
        let part = if bar.is_some() { bar_reserve(h) + bar_gap } else { 0.0 };
        ((if bar.is_some() { w.max(bar_w) } else { w }) + 2.0 * pad, h + part + 2.0 * pad)
    };
    // The largest rectangle a coverage leaves free inside the graticule's margins, in mm.
    let free_room = |(gw, gh, cells): &(u32, u32, Vec<bool>)| {
        let (gw, gh) = (*gw as usize, *gh as usize);
        let col = |v: f64| ((v - fx) / fw * gw as f64).clamp(0.0, gw as f64) as usize;
        let row = |v: f64| ((v - fy) / fh * gh as f64).clamp(0.0, gh as f64) as usize;
        let (cw, ch) = largest_free_cells(gw, cells, (col(area.0), row(area.1), col(area.2), row(area.3)));
        (cw as f64 * fw / gw as f64, ch as f64 * fh / gh as f64)
    };
    // When no shape of the legend fits the room the map leaves, the map moves towards an edge, so
    // the room on both its sides joins, by part or all of the way the asked extent can go and stay
    // in the frame: of the moves that make room, the one keeping it nearest the page's visual
    // centre. Failing
    // that, on a continuous map (drawn over most of the extent and running on past it) with a long
    // legend (a short one sits over the map as well as ever), what is outside the extent is veiled,
    // and counts as room; and failing that, the map is drawn at up to half the scale, for a band of
    // it. Failing all those, it stays as it was (#1379).
    let (mut center, mut scale, mut coverage, mut map_shift) = (center, scale, coverage, (0.0, 0.0));
    let mut veiled: Option<Rect> = None;
    // The bands of the veil around an extent's place on the page, the widest first, short of the
    // extent by the gap the surrounds keep in a group.
    const GROUP_GAP: f64 = 3.0;
    let bands_around = |clip: Rect| {
        let (clip_right, clip_below) = (clip.0 + clip.2 + GROUP_GAP, clip.1 + clip.3 + GROUP_GAP);
        let mut bands = [
            (area.0, area.1, clip.0 - GROUP_GAP - area.0, area.3 - area.1),
            (clip_right, area.1, area.2 - clip_right, area.3 - area.1),
            (area.0, area.1, area.2 - area.0, clip.1 - GROUP_GAP - area.1),
            (area.0, clip_below, area.2 - area.0, area.3 - clip_below),
        ];
        bands.sort_by(|a, b| (b.2 * b.3).total_cmp(&(a.2 * a.3)));
        bands
    };
    let size_of = |kind: Surround| surrounds.iter().find(|x| x.0 == kind).map(|x| (x.1, x.2));
    let (locator_size, arrow_size) = (size_of(Surround::Locator), size_of(Surround::Arrow));
    // The fewest columns from `from` up in which the surrounds group in a band around `clip` that
    // hides none of the key map's `numbers`, with their places; the scale bar's box `scale_bar` is
    // the one at the scale tried.
    type Numbers = [(usize, Rect)];
    let grouped = |clip: Rect, from: usize, known: &[(f64, f64); PUBLICATION_LEGEND_COLUMNS], scale_bar: (f64, f64), numbers: &Numbers| {
        let hides = |place: Rect| numbers.iter().any(|n| overlap_area(&[n.1, place]) > 0.0);
        (from..known.len()).find_map(|i| {
            bands_around(clip)
                .iter()
                .find_map(|band| {
                    veil_panel(*band, whole(known[i]), locator_size, arrow_size, scale_bar, GROUP_GAP).filter(
                        |&(legend, locator, arrow, bar)| ![Some(legend), locator, arrow, Some(bar)].into_iter().flatten().any(hides),
                    )
                })
                .map(|places| (i, places))
        })
    };
    if let Some(known) = sizes.filter(|_| column.is_none() && content_h > 0.0) {
        let need = |room: (f64, f64)| known.iter().position(|size| whole(*size).0 <= room.0 && whole(*size).1 <= room.1);
        let flat = s.map().flat();
        let at = flat.forward_checked_unnoted(center).filter(|_| !plane.is_empty());
        if let Some(at) = at.filter(|_| coverage.as_ref().is_some_and(|c| need(free_room(c)).is_none())) {
            let (centred, asked_scale) = (center, scale);
            let ground_at = s.map().plane_ground_per_unit(at);
            let continuous = coverage.as_ref().is_some_and(|(gw, gh, cells)| {
                let mm = 1000.0 * s.map().plane_ground_per_unit(plane.center()) * s.map().body().ratio() / asked_scale;
                let (half_w, half_h) = (plane.width() * mm / 2.0, plane.height() * mm / 2.0);
                let (gw, gh) = (*gw as usize, *gh as usize);
                let (mut inside, mut inside_drawn, mut outside, mut outside_drawn) = (0usize, 0usize, 0usize, 0usize);
                for (i, drawn) in cells.iter().enumerate() {
                    let x = ((i % gw) as f64 + 0.5) / gw as f64 * fw - fw / 2.0;
                    let y = ((i / gw) as f64 + 0.5) / gh as f64 * fh - fh / 2.0;
                    if x.abs() <= half_w && y.abs() <= half_h {
                        inside += 1;
                        inside_drawn += usize::from(*drawn);
                    } else {
                        outside += 1;
                        outside_drawn += usize::from(*drawn);
                    }
                }
                whole(known[0]).1 > fh * 0.25
                    && inside > 0
                    && inside_drawn * 5 >= inside * 4
                    && (outside == 0 || outside_drawn * 10 >= outside * 3)
            });
            // `"veil": false` keeps the map unveiled, and so at its scale.
            let continuous = continuous && may_veil;
            let passes = [(1.0, false), (1.0, true), (1.25, true), (1.5, true), (2.0, true)];
            // Each scale's frame is drawn once, wide enough for every move, and each move's frame
            // cut from it: a move is a translation on the page. So the search draws the map once per
            // scale it tries (at most four times), not once per place. Its legend is measured at
            // that scale, once, and those sizes are the ones laid out.
            type Drawn = (f64, Option<(u32, u32, Vec<bool>)>, Option<[(f64, f64); PUBLICATION_LEGEND_COLUMNS]>, Vec<String>);
            let mut drawn: Option<Drawn> = None;
            let (mut chosen, mut chosen_context) = (known, context.clone());
            let mut unknown_at: Option<f64> = None;
            // Moved frames drawn on their own (below), by scale and move: a pass with the veil
            // tries the same moves as the one before it.
            // With the legend's context judged there, and its sizes with that context.
            type Own = ((f64, f64, f64), (u32, u32, Vec<bool>), Vec<String>, [(f64, f64); PUBLICATION_LEGEND_COLUMNS]);
            let mut own_drawn: Vec<Own> = Vec::new();
            // A figure keeps its scale: its size is fixed, and a smaller scale costs it the most.
            // A scale asked for (#3739) is kept: the map is moved or veiled for the legend, never
            // drawn smaller.
            let mut found = false;
            for (factor, veil) in
                passes.into_iter().filter(|(factor, veil)| (!*veil || continuous) && (*factor == 1.0 || (sheet && fixed_scale.is_none())))
            {
                let tried = if factor == 1.0 { asked_scale } else { round_scale(asked_scale * factor) };
                let mm = 1000.0 * s.map().plane_ground_per_unit(plane.center()) * s.map().body().ratio() / tried;
                // How far the extent, centred, can go each way and stay inside that side's margin
                // (a figure labels only its left and bottom edges, so they differ).
                let (half_w, half_h) = (plane.width() * mm / 2.0, plane.height() * mm / 2.0);
                let to = |margin: f64, half_frame: f64, half_extent: f64| (half_frame - margin - half_extent).max(0.0);
                let (to_left, to_right) = (to(left, fw / 2.0, half_w), to(right, fw / 2.0, half_w));
                let (to_top, to_bottom) = (to(top, fh / 2.0, half_h), to(bottom, fh / 2.0, half_h));
                // The wide drawing is centred as the frame is, so it reaches the farther way on both.
                let (slack_x, slack_y) = (to_left.max(to_right), to_top.max(to_bottom));
                let wide = (fw + 2.0 * slack_x, fh + 2.0 * slack_y);
                if drawn.as_ref().is_none_or(|d| d.0 != tried) {
                    // A streamed layer has its features read for the wide view, at the asked scale
                    // too (the frame's read reaches past the frame by half its size in degrees,
                    // which the wide view outgrows where the projection stretches, as Web Mercator
                    // does far from the equator), and a smaller scale can draw more classes. While
                    // one is still reading there, or a legend picture still loading, what the map
                    // draws there isn't known: that scale isn't tried, which is said.
                    let render_scale = crate::render::layout::frame_render_scale(s.map(), centred, tried);
                    let view = crate::render::View {
                        width: wide.0 * rustgis_map::layout::PT_PER_MM,
                        height: wide.1 * rustgis_map::layout::PT_PER_MM,
                        pixels_per_point: 1.0,
                        camera: rustgis_map::layout::frame_camera(s.map(), centred, tried, 0.0, 0.0),
                        sky: false,
                    };
                    let lonlat = crate::render::view_lonlat(s.map(), &view);
                    let own = crate::render::view_own(s.map(), &view);
                    // The distance the frame's draw reads label classes' `closest`/`farthest` against (#5507).
                    let distance = Some(crate::render::viewing_distance(s.map().ground_res_at(&view.camera), view.height));
                    let reading = s.map_mut().sync_sources_in(
                        &lonlat,
                        own.as_ref(),
                        render_scale,
                        distance,
                        true,
                        &rustgis_data::query::Env::default(),
                    );
                    let here_context = if tried == asked_scale { context.clone() } else { context_at(s.map(), centred, tried, (fw, fh)) };
                    let here = if reading || (tried != asked_scale && pictures_pending(s, render_scale)) {
                        unknown_at.get_or_insert(tried);
                        None
                    } else if tried == asked_scale {
                        Some(known)
                    } else {
                        // A legend that can't be measured there (a source that can't be read
                        // through) leaves that scale untried too, which is said.
                        let measured = legend_sizes(s.map_mut(), render_scale, &here_context);
                        if measured.is_none() {
                            unknown_at.get_or_insert(tried);
                        }
                        measured
                    };
                    let cells = (384.0 * wide.0.max(wide.1) / fw.max(fh)).round() as u32;
                    // What is context is judged on the frame asked for, not the wide drawing, so
                    // every move's cut leaves out the same layers.
                    let whole_frame = here
                        .and_then(|_| crate::render::layout::frame_coverage_judged_on(s.map_mut(), centred, tried, wide, (fw, fh), cells));
                    drawn = Some((tried, whole_frame, here, here_context));
                }
                let Some((_, Some(whole_frame), Some(here), here_context)) = &drawn else { continue };
                let need = |sizes: &[(f64, f64); PUBLICATION_LEGEND_COLUMNS], room: (f64, f64)| {
                    sizes.iter().position(|size| whole(*size).0 <= room.0 && whole(*size).1 <= room.1)
                };
                // Of the places with the fewest columns, the one leaving the extent nearest the
                // page's visual centre (a little above its middle) is kept, a move away from that
                // centre as short as makes room, one towards it as far as stays nearest it; within a
                // millimetre of the nearest, the one with the most room (#1379).
                // Each place that fits: its columns, its distance from that centre, its room, and the
                // map's centre, coverage, move, veil and legend there.
                type Fit = (
                    usize,
                    f64,
                    f64,
                    Coord,
                    (u32, u32, Vec<bool>),
                    (f64, f64),
                    Option<Rect>,
                    [(f64, f64); PUBLICATION_LEGEND_COLUMNS],
                    Vec<String>,
                );
                let mut fits: Vec<Fit> = Vec::new();
                // Each way a quarter, half, three quarters and all of the way the extent can go, so
                // a move can stop short of the edge. A way with no room to go is left out (its moves
                // are the centred place, tried first).
                let moves = [(to_right, 0.0), (-to_left, 0.0), (0.0, to_bottom), (0.0, -to_top)]
                    .into_iter()
                    .filter(|&(x, y)| x != 0.0 || y != 0.0)
                    .flat_map(|(x, y)| [0.25, 0.5, 0.75, 1.0].map(|f| (x * f, y * f)));
                for (dx, dy) in std::iter::once((0.0, 0.0)).chain(moves) {
                    // Centred with no veil at the asked scale is what has no room; a shift of nothing
                    // is centred.
                    let still = dx == 0.0 && dy == 0.0;
                    if (still && !veil) || (!still && dx.abs() + dy.abs() < 1.0) {
                        continue;
                    }
                    let (cx, cy) = (at.x - dx / mm, at.y + dy / mm);
                    let there = if still { Some(centred) } else { flat.inverse_unnoted(Coord::new(cx, cy)) };
                    let Some(there) = there else { continue };
                    // A frame is drawn at its own centre's ground scale, which a move changes where
                    // the projection stretches (Web Mercator's, with the latitude; a conic's, a
                    // little): the extent is placed on the page at the moved centre's scale, and a
                    // move that leaves it out of its margins there isn't made. The frame moved east
                    // by `dx` and south by `dy` is the wide one's part that far west and north of
                    // its middle while that scale moves a corner of it one cell of the coverage grid
                    // at most, which the cut is exact to anyway; past that, it is drawn on its own
                    // (what is context then judged on itself, for the legend too), once. A move that
                    // would draw the extent more than `MOVE_SIZE_CHANGE` larger or smaller isn't made
                    // either: a smaller extent fits any margins, so the margins check can't refuse it.
                    // A sheet then goes on to the scales tried after this one (zooming out, said); a
                    // figure keeps its scale, so with no move left the legend is laid out where the
                    // map is, as at any place no move makes room (#3514).
                    let ground_here = s.map().plane_ground_per_unit(Coord::new(cx, cy));
                    let here_mm = mm * ground_here / s.map().plane_ground_per_unit(plane.center());
                    let clip = (
                        fx + fw / 2.0 + (plane.min_x - cx) * here_mm,
                        fy + fh / 2.0 - (plane.max_y - cy) * here_mm,
                        plane.width() * here_mm,
                        plane.height() * here_mm,
                    );
                    let kept_whole = clip.0 >= fx + left - 0.5
                        && clip.1 >= fy + top - 0.5
                        && clip.0 + clip.2 <= fx + fw - right + 0.5
                        && clip.1 + clip.3 <= fy + fh - bottom + 0.5;
                    let size_change = (1.0 - ground_here / ground_at).abs();
                    if !still && (!kept_whole || size_change > MOVE_SIZE_CHANGE) {
                        continue;
                    }
                    let drift = size_change * fw.hypot(fh) / 2.0;
                    let (mut moved, legend_sizes, legend_context) = if drift <= fw.max(fh) / 384.0 {
                        (crop_cells(whole_frame, wide, (slack_x - dx, slack_y - dy), (fw, fh)), *here, here_context.clone())
                    } else if let Some((_, own, own_context, own_sizes)) = own_drawn.iter().find(|o| o.0 == (tried, dx, dy)) {
                        (own.clone(), *own_sizes, own_context.clone())
                    } else {
                        let Some(own) = crate::render::layout::frame_coverage(s.map_mut(), there, tried, fw, fh, 384) else { continue };
                        let own_context = context_at(s.map(), there, tried, (fw, fh));
                        let own_sizes = if own_context == *here_context {
                            *here
                        } else {
                            let at_there = crate::render::layout::frame_render_scale(s.map(), there, tried);
                            let measured = legend_sizes(s.map_mut(), at_there, &own_context);
                            // A legend that can't be measured there leaves that move untried, which is
                            // said, as at a scale.
                            let Some(measured) = measured else {
                                unknown_at.get_or_insert(tried);
                                continue;
                            };
                            measured
                        };
                        own_drawn.push(((tried, dx, dy), own.clone(), own_context.clone(), own_sizes));
                        (own, own_sizes, own_context)
                    };
                    if veil {
                        let (gw, gh) = (moved.0 as usize, moved.1 as usize);
                        for (i, cell) in moved.2.iter_mut().enumerate() {
                            let x = fx + ((i % gw) as f64 + 0.5) / gw as f64 * fw;
                            let y = fy + ((i / gw) as f64 + 0.5) / gh as f64 * fh;
                            *cell &= x >= clip.0 && x <= clip.0 + clip.2 && y >= clip.1 && y <= clip.1 + clip.3;
                        }
                    }
                    let room = free_room(&moved);
                    let Some(n) = need(&legend_sizes, room) else { continue };
                    // Under a veil the whole group has to fit, not the legend alone, the scale bar's box
                    // as drawn there.
                    let in_group = |s: &Session| {
                        let numbers = number_zones(s.map(), there, tried, (fx, fy, fw, fh), &cells, &panel_views);
                        grouped(clip, n, &legend_sizes, scale_box(ground_per_pt(s, there, tried), tried), &numbers)
                    };
                    let Some(n) = (if veil { in_group(s).map(|(i, _)| i) } else { Some(n) }) else { continue };
                    let off = visual_centre_offset((clip.0 + clip.2 / 2.0, clip.1 + clip.3 / 2.0), (w, h));
                    fits.push((n, off, room.0 * room.1, there, moved, (dx, dy), veil.then_some(clip), legend_sizes, legend_context));
                }
                // The fewest columns; of those, the nearest that centre, and within a millimetre of
                // the nearest, the most room (the first tried on a tie).
                let Some(fewest) = fits.iter().map(|f| f.0).min() else { continue };
                let nearest = fits.iter().filter(|f| f.0 == fewest).map(|f| f.1).fold(f64::INFINITY, f64::min);
                let best = fits
                    .into_iter()
                    .filter(|f| f.0 == fewest && f.1 <= nearest + 1.0)
                    .reduce(|kept, f| if f.2 > kept.2 { f } else { kept });
                if let Some((_, _, _, there, moved, shift, clip, legend_sizes, legend_context)) = best {
                    (center, scale, coverage, map_shift) = (there, tried, Some(moved), shift);
                    veiled = clip;
                    (chosen, chosen_context) = (legend_sizes, legend_context);
                    found = true;
                    break;
                }
            }
            if !found && unknown_at.is_none() && fixed_scale.is_some() {
                let ratio = crate::render::layout::scale_ratio_text(asked_scale, comma);
                warnings.push(format!(
                    "the legend has no room of its own on the map at the asked {ratio}: it is laid over the map; a smaller scale would make room"
                ));
            }
            if let Some(at_scale) = unknown_at {
                let or_veiled = if may_veil { " or veiled" } else { "" };
                warnings.push(format!(
                    "the map isn't moved{or_veiled} at 1:{at_scale:.0} for the legend's room: a layer there is still reading, a legend picture still loading, or a layer's source can't be read through (exporting says why)"
                ));
            }
            // A move changes what the frame shows past the extent, so it is said, as the veil and
            // the scale are.
            if map_shift != (0.0, 0.0) {
                let (dx, dy) = map_shift;
                let (by, way) =
                    if dx != 0.0 { (dx, if dx > 0.0 { "right" } else { "left" }) } else { (dy, if dy > 0.0 { "down" } else { "up" }) };
                warnings.push(format!(
                    "the map is moved {:.0} mm {way} in its frame (\"mapShift\"), the extent still whole, for the legend's room",
                    by.abs()
                ));
            }
            if scale != asked_scale {
                warnings.push(format!("the map is drawn at 1:{scale:.0}, not 1:{asked_scale:.0}, to leave the legend room"));
            }
            // The legend as measured where the map settled: at another scale, or moved to where
            // the context is judged apart.
            if scale != asked_scale || chosen_context != context {
                (sizes, context) = (Some(chosen), chosen_context);
                (cw, ch) = chosen[0];
                let (w, h) = whole(chosen[0]);
                if let Some(entry) = surrounds.iter_mut().find(|x| x.0 == Surround::Legend) {
                    (entry.1, entry.2) = (w.min(fw * 0.45), h.min(fh * LEGEND_MAX_FRAME));
                }
            }
        }
    }
    let grid_drawn = measured_drawn(s.map(), grid.as_ref(), center, scale, (fw, fh));
    if grid_in_text {
        if settled_grid != Some(None) {
            let actual = grid_drawn.as_ref().zip(grid.as_ref()).map(|(d, g)| d.said(s.map(), g, language, comma));
            let changed =
                if reference_default { actual != measured } else { actual.as_ref().map(|m| &m.step) != measured.as_ref().map(|m| &m.step) };
            if changed {
                // Once with what the frame draws; a layout that then draws otherwise names no grid.
                return Ok(PublicationOutcome::RetryGrid(if settled_grid.is_none() { actual } else { None }));
            }
        } else if grid_drawn.is_some() {
            warnings.push(
                "the reference names no grid: the measured grid's step changes with the length of its text; give it a \"step\"".into(),
            );
        }
    }
    if sources_auto {
        // Re-collect unconditionally at the settled frame scales so both legend-driven scale
        // changes and background local archive metadata reads that completed during layout are
        // reflected in Sources and warnings.
        let scales = frame_render_scales(s.map(), center, scale);
        let (final_info, final_cut_loss) = collect_default_sources(s.map(), Some(&scales));
        if final_info.credits != sources {
            if !can_retry_sources {
                return Err("layout.publication could not settle its default Sources: give \"sources\"".into());
            }
            return Ok(PublicationOutcome::RetrySources(final_info.credits));
        }
        sources_cut_loss = final_cut_loss;
        push_credit_warnings(&mut warnings, &final_info);
    }
    if !context.is_empty() {
        warnings.push(format!(
            "the legend leaves out {} context layer{} around the data ({}): \"contextInLegend\": true lists {}",
            context.len(),
            if context.len() == 1 { "" } else { "s" },
            context.join(", "),
            if context.len() == 1 { "it" } else { "them" }
        ));
    }
    // The scale bar's box as the frame is drawn, moved or at another scale or not.
    let bar_box = scale_box(ground_per_pt(s, center, scale), scale);
    if let Some(entry) = surrounds.iter_mut().find(|x| x.0 == Surround::Scale) {
        (entry.1, entry.2) = bar_box;
    }
    // Its cells summed from the top left (a summed-area table), so a rectangle's count is four
    // lookups, however large: the search off the corners tries thousands.
    let sums: Option<(usize, usize, Vec<u32>)> = coverage.as_ref().map(|(gw, gh, cells)| {
        let (gw, gh) = (*gw as usize, *gh as usize);
        let mut t = vec![0u32; (gw + 1) * (gh + 1)];
        for r in 0..gh {
            for c in 0..gw {
                let v = u32::from(cells.get(r * gw + c).copied().unwrap_or(false));
                t[(r + 1) * (gw + 1) + c + 1] = v + t[r * (gw + 1) + c + 1] + t[(r + 1) * (gw + 1) + c] - t[r * (gw + 1) + c];
            }
        }
        (gw, gh, t)
    });
    // The share of a rectangle (in page mm) over the frame's drawn cells.
    let covered = |(x, y, w, h): (f64, f64, f64, f64)| -> f64 {
        let Some((gw, gh, t)) = &sums else { return 0.0 };
        let (gw, gh) = (*gw, *gh);
        let col = |v: f64| ((v - fx) / fw * gw as f64).floor().clamp(0.0, gw as f64) as usize;
        let row = |v: f64| ((v - fy) / fh * gh as f64).floor().clamp(0.0, gh as f64) as usize;
        let (c0, r0) = (col(x).min(gw.saturating_sub(1)), row(y).min(gh.saturating_sub(1)));
        let (c1, r1) = (col(x + w).max(c0 + 1).min(gw), row(y + h).max(r0 + 1).min(gh));
        let n = (c1 - c0) * (r1 - r0);
        let at = |r: usize, c: usize| f64::from(t[r * (gw + 1) + c]);
        let drawn = at(r1, c1) - at(r0, c1) - at(r1, c0) + at(r0, c0);
        if n == 0 { 0.0 } else { drawn / n as f64 }
    };
    // An arrangement laid out (#1379), the legend's box `legend` at most: each surround over the map
    // in its own corner, the legend short of the surrounds beside and above or below it (`None` when
    // the locator leaves it too small, so it is left out); then, the largest first, each one covering
    // what the map draws there leaves it for the freest place in the frame, clear of those placed
    // before it ([`free_spot`]), when that covers less, and one whose corner a larger one took leaves
    // it in any case. Data everywhere alike leaves nowhere better: it stays. Gives the legend's corner
    // and size, each surround's place, the ones moved, and the area (mm²) of those moved and of what
    // still covers the drawing.
    type Laid = (Option<(usize, f64, f64)>, Vec<(Surround, Rect)>, Vec<&'static str>, (f64, f64));
    // Where a mosaic's key map numbers its panels: taken before any surround is placed.
    let numbers = number_zones(s.map(), center, scale, (fx, fy, fw, fh), &cells, &panel_views);
    let lay_out = |homes: Homes, legend: (f64, f64)| -> Laid {
        let corner_of = |what: Surround| {
            surrounds.iter().find(|(kind, ..)| *kind == what).map(|&(kind, w, h)| {
                let (w, h) = if kind == Surround::Legend { legend } else { (w, h) };
                (homes[home_slot(kind)], w, h)
            })
        };
        let legend_at = corner_of(Surround::Legend).and_then(|(corner, w, h)| {
            let other = |c: usize| surrounds.iter().find(|&&(kind, ..)| homes[home_slot(kind)] == c).copied();
            let beside = other(corner ^ 1).map(|(kind, ow, _)| (kind, ow));
            let over = other(corner ^ 2).map(|(kind, _, oh)| (kind, oh));
            legend_room(w, h, fw - left - right - 2.0, fh - top - bottom - e, beside, over).map(|(lw, lh)| (corner, lw, lh))
        });
        let mut spots: Vec<(Surround, Rect)> = [Surround::Locator, Surround::Arrow, Surround::Legend, Surround::Scale]
            .into_iter()
            .filter_map(|kind| match kind {
                Surround::Legend => legend_at.map(|(c, lw, lh)| (kind, at(c, lw, lh))),
                _ => corner_of(kind).map(|(c, w, h)| (kind, at(c, w, h))),
            })
            .collect();
        // The largest first, the legend as a rule: it has the most to lose, so it takes the freest
        // place, and a smaller surround whose corner it took moves out of its way.
        let mut order: Vec<usize> = (0..spots.len()).collect();
        order.sort_by(|&a, &b| (spots[b].1.2 * spots[b].1.3).total_cmp(&(spots[a].1.2 * spots[a].1.3)));
        let mut moved: Vec<&'static str> = Vec::new();
        let mut settled: Vec<Rect> = numbers.iter().map(|n| n.1).collect();
        for i in order {
            let (kind, home) = spots[i];
            let here = covered(home);
            let overlaps = |r: Rect| settled.iter().any(|o| r.0 < o.0 + o.2 && o.0 < r.0 + r.2 && r.1 < o.1 + o.3 && o.1 < r.1 + r.3);
            let taken = overlaps(home);
            if here > LEAK || taken {
                // Out of a corner taken by a larger one whatever it covers; off the data only when
                // that covers less.
                if let Some(r) = free_spot(home, area, &settled, covered).filter(|r| taken || covered(*r) < here - LEAK) {
                    spots[i].1 = r;
                    moved.push(named(kind));
                }
            }
            settled.push(spots[i].1);
        }
        // Named in the order the surrounds are listed, whatever order they were placed in.
        moved.sort_by_key(|m| spots.iter().position(|(kind, _)| named(*kind) == *m));
        let shifted: f64 = spots.iter().filter(|(kind, _)| moved.contains(&named(*kind))).map(|(_, r)| r.2 * r.3).sum();
        let over: f64 = spots.iter().map(|(_, r)| covered(*r) * r.2 * r.3).sum();
        // A legend left out costs the whole frame, more than any move, so an arrangement that keeps
        // it always wins over one that drops it.
        let dropped = if surrounds.iter().any(|x| x.0 == Surround::Legend) && legend_at.is_none() { fw * fh } else { 0.0 };
        // A legend cut short of its neighbours loses rows, which costs half the frame, more than any
        // move, and ten times what it loses, so an arrangement that keeps them wins, also by moving
        // the legend itself; a rounding error costs nothing.
        let lost = legend_at.map_or(0.0, |(_, lw, lh)| legend.0 * legend.1 - lw * lh);
        let cut = if lost > 1.0 { fw * fh / 2.0 + 10.0 * lost } else { 0.0 };
        // Surrounds left over each other (nowhere clear for one a larger one's corner took) cost ten
        // times their overlap, so an arrangement that keeps them apart wins.
        // A panel's number left under one costs the same.
        let hidden: f64 = numbers.iter().flat_map(|n| spots.iter().map(|(_, r)| overlap_area(&[n.1, *r]))).sum();
        let clash = 10.0 * (overlap_area(&spots.iter().map(|(_, r)| *r).collect::<Vec<_>>()) + hidden);
        (legend_at, spots, moved, (shifted + dropped + cut + clash, over))
    };
    // Each arrangement tried laid out, and one picked ([`pick_arrangement`]): the least area moved
    // off its corners (so a north arrow moved costs less than a legend), then the least left over
    // the drawing, the first tried (the favourite) on a tie. Every arrangement fills the same four
    // corners, so it is what goes where that differs. A single arrangement asked for is the one
    // laid out.
    let arranged = |legend: (f64, f64)| -> (Homes, Laid) {
        let mut laid: Vec<(Homes, Laid)> = tries.iter().map(|(_, h)| (*h, lay_out(*h, legend))).collect();
        let chosen = pick_arrangement(&laid.iter().map(|(_, l)| l.3).collect::<Vec<_>>()).map(|i| laid.swap_remove(i));
        chosen.unwrap_or_else(|| (ARRANGEMENTS[0].1, lay_out(ARRANGEMENTS[0].1, legend)))
    };
    let at_most_one = surrounds.iter().find(|x| x.0 == Surround::Legend).map_or((0.0, 0.0), |x| (x.1, x.2));
    let mut legend_cols = 1;
    let mut best = arranged(at_most_one);
    // The legend takes the fewest columns that fit the largest rectangle the map leaves free
    // (#1379). Past those, or when none fits, a long one is tried in more, up to the width beside
    // the north arrow, when in fewer it is cut or over what the map draws. One in a side column
    // stays in one: that column is about as wide as its rows.
    if let Some(sizes) = sizes.filter(|_| column.is_none() && content_h > 0.0) {
        let shown = |laid: &Laid, (w, h): (f64, f64)| laid.0.map_or(0.0, |(_, lw, lh)| (lw / w).min(1.0) * (lh / h).min(1.0));
        let long = whole(sizes[0]).1 > fh * 0.25;
        let mut score = (shown(&best.1, whole(sizes[0])), best.1.3.1);
        let wide = fw - left - right - 2.0 - arrow_size.map_or(0.0, |(w, _)| w);
        let free = coverage.as_ref().map(free_room);
        let fits = free.and_then(|(rw, rh)| sizes.iter().position(|size| whole(*size).0 <= rw && whole(*size).1 <= rh));
        // One column too, when the rectangle holds what the box a legend starts with cuts.
        if let Some(i) = fits.filter(|i| *i > 0 || whole(sizes[0]).0 > at_most_one.0 + 1e-6 || whole(sizes[0]).1 > at_most_one.1 + 1e-6) {
            let (w, h) = whole(sizes[i]);
            // Whole, however tall: the free rectangle holds it, over no drawn data (#1379).
            let more = arranged((w.min(wide), h));
            let new = (shown(&more.1, (w, h)), more.1.3.1);
            if more.1.0.is_some() && new.0 >= score.0 - 1e-6 {
                (legend_cols, best, score) = (i + 1, more, new);
            }
        }
        for (i, size) in sizes.iter().enumerate().skip(legend_cols) {
            if score.0 > 1.0 - 1e-6 && (!long || score.1 <= LEAK * fw * fh) {
                break;
            }
            let (w, h) = whole(*size);
            let more = arranged((w.min(wide), h.min(fh * LEGEND_MAX_FRAME)));
            let new = (shown(&more.1, (w, h)), more.1.3.1);
            if more.1.0.is_some() && more_columns_win(new, score) {
                (legend_cols, best, score) = (i + 1, more, new);
            }
        }
        (cw, ch) = sizes[legend_cols - 1];
    }
    let (homes, (_, mut spots, mut moved, _)) = best;
    // A veiled map has its surrounds grouped in the widest band of the veil that takes them, in the
    // fewest columns that do, rather than each in a corner of its own. The search found that group
    // with these very sizes, so it is found again; the legend goes there too when the corners left
    // it no room.
    let mut arrangement_used =
        tries.iter().find(|(_, h)| *h == homes).map_or_else(|| arrangement_name(homes).to_string(), |(n, _)| n.clone());
    let group = veiled.zip(sizes).and_then(|(clip, known)| {
        grouped(clip, 0, &known, scale_box(ground_per_pt(s, center, scale), scale), &numbers).map(|g| (g, known))
    });
    if let Some(((i, (legend_place, locator_place, arrow_place, scale_place)), known)) = group {
        legend_cols = i + 1;
        (cw, ch) = known[i];
        for (kind, place) in [
            (Surround::Legend, Some(legend_place)),
            (Surround::Locator, locator_place),
            (Surround::Arrow, arrow_place),
            (Surround::Scale, Some(scale_place)),
        ] {
            let Some(place) = place.filter(|_| surrounds.iter().any(|x| x.0 == kind)) else { continue };
            match spots.iter_mut().find(|(k, _)| *k == kind) {
                Some(spot) => spot.1 = place,
                None => spots.push((kind, place)),
            }
        }
        // "moved" names each surround off its corner, the group's places judged as any other.
        moved = spots
            .iter()
            .filter(|(kind, r)| {
                let home = at(homes[home_slot(*kind)], r.2, r.3);
                (home.0 - r.0).abs() > 0.5 || (home.1 - r.1).abs() > 0.5
            })
            .map(|(kind, _)| named(*kind))
            .collect();
        arrangement_used = "veil".into();
    }
    // A legend asked for some columns takes them, whichever of the equal sizes was picked.
    if let Some(columns) = legend.as_ref().and_then(|l| l.columns) {
        legend_cols = columns;
    }
    if let Some(ElementKind::MapFrame { center: at, scale: drawn_at, grid, .. }) = l.element_mut(frame).map(|e| &mut e.kind) {
        (*at, *drawn_at) = (center, scale);
        // A measured grid given no step keeps the one picked for the frame, which the texts say.
        // One wider than a layout keeps stays unset: stored, it would be cut and draw other lines.
        if let (Some(g), Some(d)) = (grid.as_mut().filter(|g| g.step <= 0.0), &grid_drawn)
            && d.step <= rustgis_map::layout::MAX_MEASURED_STEP
        {
            g.step = d.step;
        }
    }
    // The veil over the frame and under its surrounds, in four bands around the extent, and the
    // extent's outline: it covers what the map draws there, which is said. It stops at the
    // graticule's labels, drawn in the frame's own picture under it, so they stay as dark as on an
    // unveiled map; the map under them stays unveiled, which is said too.
    if let Some((x, y, w, h)) = veiled {
        warnings.push(
            "what the map draws outside the extent is veiled to make room for the legend (except any strips under the graticule's labels), and the surrounds are grouped there: \"veil\": false leaves it unveiled"
                .into(),
        );
        let (x0, y0) = (x.max(area.0), y.max(area.1));
        let (x1, y1) = ((x + w).min(area.2), (y + h).min(area.3));
        let veil = || pub_card(Rgba::new(255, 255, 255, 150), Rgba::new(0, 0, 0, 0), 0.0, 0.0);
        for (name, band) in [
            ("Veil Above", (area.0, area.1, area.2 - area.0, y0 - area.1)),
            ("Veil Below", (area.0, y1, area.2 - area.0, area.3 - y1)),
            ("Veil Left", (area.0, y0, x0 - area.0, y1 - y0)),
            ("Veil Right", (x1, y0, area.2 - x1, y1 - y0)),
        ] {
            // A band thinner than half a millimetre (a rounding) is left out.
            if band.2 > 0.5 && band.3 > 0.5 {
                l.add(name, band, veil());
            }
        }
        l.add("Extent Outline", (x0, y0, x1 - x0, y1 - y0), pub_card(Rgba::new(0, 0, 0, 0), Rgba::rgb(0x2B, 0x26, 0x20), 0.8, 0.0));
    }
    // A surround with nowhere else to go may still hide one: said.
    let covers: Vec<(&str, Rect)> = spots.iter().map(|(kind, r)| (named(*kind), *r)).collect();
    warnings.extend(covered_numbers_warning(&numbers, &covers));
    warnings.extend(unnumbered_panels_warning(&numbers, panels.len()));
    if surrounds.iter().any(|x| x.0 == Surround::Legend) && !spots.iter().any(|(kind, _)| *kind == Surround::Legend) {
        warnings.push(
            "the frame leaves the legend no room beside the locator, so it is left out: give the map more room, or set \"locator\": \"none\""
                .into(),
        );
    }
    if ch <= 0.0 && legend.as_ref().is_some_and(|l| !l.title.is_empty()) {
        warnings.push("the legend lists nothing, so it is left out, its title with it".into());
    }
    let mut placed: Vec<(&'static str, (f64, f64, f64, f64))> = Vec::new();
    let spot_of = |what: Surround| spots.iter().find(|(kind, _)| *kind == what).map(|(_, r)| *r);
    // In a column, at its top, centred across it; otherwise in its corner over the map.
    let locator_rect = match column {
        Some(c) => Some((c.x + (c.w - locators_w) / 2.0, c.y, locators_w, side)),
        None => spot_of(Surround::Locator).inspect(|&r| placed.push(("locator", r))),
    };
    let surround_box = |fill: Rgba| if style.cards() { pub_card(fill, clear, 0.0, 2.0 * k) } else { pub_box(fill, clear, 0.0) };
    let card_paper = if dark_paper.is_some() { paper } else { Rgba::rgb(0xFF, 0xFF, 0xFF) };
    if let Some(r) = locator_rect.filter(|_| !locator_maps.is_empty()) {
        if let (true, Some(c)) = (card, column) {
            l.add(
                "Locator Card",
                (c.x - card_pad, r.1 - card_pad, c.w + 2.0 * card_pad, r.3 + 2.0 * card_pad),
                pub_card(card_paper, Rgba::new(0x2B, 0x26, 0x20, 60), 0.4, card_r),
            );
        }
        // Inset first from the left. A pair over the map's right half is mirrored, so the inset
        // is the one against the frame's edge there too.
        let from_right = column.is_none() && r.0 + r.2 / 2.0 > fx + fw / 2.0;
        // What the next locator outlines: the map frame, then the locator before it.
        let mut target = frame;
        for (i, (kind, (map, locator_scale, shape, locator_center))) in locator_maps.iter().enumerate() {
            let slot = if from_right { locator_maps.len() - 1 - i } else { i };
            let name = match kind {
                _ if locator_maps.len() == 1 => "Locator",
                Locator::Inset => "Locator Inset",
                Locator::Globe => "Locator Globe",
            };
            // The inset follows the map frame as placed: the legend's room may have moved or
            // zoomed it out (#3362).
            // Another map's inset (#3739) shows that map's layers whole, the same on every sheet.
            let (locator_center, locator_scale) = match kind {
                Locator::Inset => match locator_map.as_deref().and_then(|name| s.project.maps.iter().find(|m| m.name == name)) {
                    Some(m) => {
                        let shown = m.shown_extent();
                        match fit_scale(m, &shown, side, r.3).filter(|_| !shown.is_empty()) {
                            Some(view) => view,
                            None => {
                                warnings.push(format!(
                                    "the locator map '{}' has no layers to show whole: its inset is centred on the area",
                                    m.name
                                ));
                                // The area's centre on that map's own projection: the main
                                // frame's `center` is in the main map's.
                                let there = fit_scale(m, &extent, side, r.3).map_or(center, |(c, _)| c);
                                (there, inset_scale(m, there, scale, (fw, fh), side))
                            }
                        }
                    }
                    None => (center, inset_scale(s.map(), center, scale, (fw, fh), side)),
                },
                Locator::Globe => (*locator_center, *locator_scale),
            };
            target = l.add(
                name,
                (r.0 + slot as f64 * (side + locator_gap), r.1, side, r.3),
                ElementKind::MapFrame {
                    map: map.clone(),
                    center: locator_center,
                    scale: locator_scale,
                    shape: shape.clone(),
                    grid: None,
                    grids: Vec::new(),
                    sections: Vec::new(),
                    extent_of: Some(target),
                    extent_color: rustgis_map::layout::INDICATOR_COLOR,
                    extent_width: rustgis_map::layout::INDICATOR_WIDTH,
                    extent_fill: None,
                    more_extents: Vec::new(),
                    extent_numbers: false,
                    hide_graticule: false,
                    theme: None,
                    border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
                    border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
                    bearing: 0.0,
                    pitch: 0.0,
                },
            );
        }
    }
    if let Some(r) = spot_of(Surround::Arrow) {
        placed.push(("north arrow", r));
        if let ElementKind::NorthArrow { frame: of, fill, outline, .. } = &mut arrow_kind {
            *of = frame;
            if let Some(ink) = surround_ink {
                if p.get("northArrow").and_then(|options| options.get("fill")).is_none_or(Value::is_null) {
                    *fill = ink;
                }
                if p.get("northArrow").and_then(|options| options.get("outline")).is_none_or(Value::is_null) {
                    *outline = ink;
                }
            }
        }
        let id = l.add("North Arrow", r, arrow_kind);
        if dark_paper.is_some()
            && let Some(arrow) = l.element_mut(id)
        {
            // The arrow can land over light water or imagery. The backing moves with the arrow.
            arrow.background = Some(rustgis_map::layout::Background {
                radius: if style.cards() { 2.0 * k } else { 0.0 },
                ..rustgis_map::layout::Background::filled(paper)
            });
        }
    }
    // In a panel, the legend under the locator, as tall as it needs within what is left.
    let legend_rect = match column {
        Some(c) if content_h > 0.0 => {
            let ly = c.y + if !locator_maps.is_empty() { side + 3.0 * k + if card { 2.0 * card_pad } else { 0.0 } } else { 0.0 };
            let room_h = c.y + c.h - ly;
            if room_h < MIN_LEGEND_MM {
                warnings.push("the side column leaves the legend no room under the locator, so it is left out: shorten its texts".into());
                None
            } else {
                // On a page of cards, a card as wide as the locator's.
                let (x, w) = if card { (c.x - card_pad, c.w + 2.0 * card_pad) } else { (c.x, c.w) };
                Some((x, ly, w, (content_h + 2.0 * pad).min(room_h)))
            }
        }
        Some(_) => None,
        None => spot_of(Surround::Legend).inspect(|&r| placed.push(("legend", r))),
    };
    // Over the map, where it shows nothing under the legend but its plain paper or water (no layer,
    // context, basemap shape or graticule line, and no veil), the legend needs no box to be read:
    // the box is kept, clear, unless "legendBox": "always" (#1379). A card is the style's look,
    // and stays.
    let legend_bare =
        legend_rect.filter(|_| column.is_none() && !style.cards() && veiled.is_none() && !legend_box_always).is_some_and(|r| {
            covered(r) == 0.0
                // A measured grid's lines aren't traced, so the box stays under one.
                && grid.as_ref().is_none_or(|_| {
                    step.is_some_and(|step| !graticule_crosses(s, center, scale, (fw, fh), (r.0 - fx, r.1 - fy, r.2, r.3), (step, step_y.unwrap_or(step))))
                })
                && crate::render::layout::without_graticule(s.map_mut(), hide, |map| {
                    crate::render::layout::frame_plain_under(map, center, scale, (fw, fh), (r.0 - fx, r.1 - fy, r.2, r.3), 384)
                })
        });
    // A bare legend was proved to lie over a light, plain map colour, so it uses dark ink.
    let legend_ink = if legend_bare { None } else { surround_ink };
    let mut legend_id = None;
    if let Some(r) = legend_rect {
        let (lw, lh) = (r.2, r.3);
        l.add(
            "Legend Box",
            r,
            if card {
                pub_card(card_paper, Rgba::new(0x2B, 0x26, 0x20, 60), 0.4, card_r)
            } else {
                surround_box(if legend_bare { clear } else { paper })
            },
        );
        // The colorbar at the bottom of the box, as tall as the box allows; the legend's rows in
        // what is left above it. Each says when it doesn't fit, rather than one blaming the other.
        // The colorbar's title wraps to the box as it is drawn (#2493), which may be wider than
        // the colorbar asked for (the rows in more columns): fewer lines leave the rows more room.
        let (ix, iy, iw, ih) = (r.0 + pad, r.1 + pad, lw - 2.0 * pad, lh - 2.0 * pad);
        let bar_need = bar.as_deref().map_or(0.0, |title| colorbar_mm(title, iw));
        let bar_fit = colorbar_fit(bar_need, ih, ch + bar_gap, over_map);
        let rows_h = (ih - bar_fit - if bar.is_some() { bar_gap } else { 0.0 }).max(0.0);
        // A title wraps to the box (#3129), and the lines it draws past its first take the rows'
        // room, which `ch` (one line of title) doesn't hold. A line the box has no height for is
        // left out, takes none, and is the text-loss notice's to say, not the rows'.
        let title = legend.as_ref().map(|l| l.title.as_str()).filter(|t| ch > 0.0 && !t.is_empty());
        let title_extra = title.map_or(0.0, |t| {
            let drawn = crate::render::layout::legend_title_block_mm(t, (iw, rows_h), legend_pt);
            (drawn - crate::render::layout::legend_title_mm(legend_pt)).max(0.0)
        });
        let (mut too_wide, too_tall) = overflows((cw, ch + title_extra), (iw, rows_h));
        // `cw` holds the title's width too: where the title is the widest, the rows are measured
        // on their own, so they are not blamed for it. Rows of unknown size aren't said to be wider.
        let title_w = title.map_or(0.0, |t| crate::render::layout::legend_title_width_mm(t, legend_pt));
        if title_w > iw + LEGEND_FIT_MM
            && let Some(legend) = legend.as_ref().filter(|_| cw <= title_w + LEGEND_FIT_MM)
        {
            let at = crate::render::layout::frame_render_scale(s.map(), center, scale);
            let rows = sizes.and_then(|_| legend.rows_sizes(s.map_mut(), at, &context, legend_pt));
            let column = legend_cols.min(PUBLICATION_LEGEND_COLUMNS) - 1;
            too_wide = rows.is_some_and(|rows| rows[column].0 > iw + LEGEND_FIT_MM);
        }
        warnings.extend(legend_fit_warnings(LegendFit::Manual, legend_cols, (too_wide, too_tall)));
        let short = bar_need > bar_fit + LEGEND_FIT_MM;
        // In a column the colorbar takes the column's width, as its rows do.
        if let Some(layer) = bar.as_deref().filter(|_| (base_w > iw + LEGEND_FIT_MM && !legend_in_column) || short) {
            // With no height left in the box the bar is not drawn at all, so the notice says so.
            if bar_fit > 0.0 {
                warnings.push(format!("the legend's box is smaller than the colorbar of '{layer}': it is drawn narrower or shorter"));
            } else {
                warnings.push(format!("the legend's box has no room for the colorbar of '{layer}': it is left out"));
            }
        }
        if let Some(legend) = legend.as_ref().filter(|_| ch > 0.0 && rows_h >= 1.0) {
            legend_id = Some(l.add(
                "Legend",
                (ix, iy, iw, rows_h),
                ElementKind::Legend {
                    frame,
                    title: legend.title.clone(),
                    all_classes: false,
                    hide_other: false,
                    show_no_data: false,
                    exclude: legend.left_out(&context),
                    layer_order: Vec::new(),
                    column_breaks: Vec::new(),
                    one_row: false,
                    columns: legend_cols,
                    labels: Default::default(),
                    color: legend_ink,
                    text_size: legend_pt,
                    fit: LegendFit::Manual,
                    show_layer_names: LayerNames::Shown,
                    class_labels: Default::default(),
                    hidden_classes: Default::default(),
                    headings: Default::default(),
                    class_details: Default::default(),
                    patches: Default::default(),
                    show_counts: Default::default(),
                    subtitle: Default::default(),
                    sizes: Default::default(),
                    patch_width: rustgis_map::layout::LEGEND_PATCH_WIDTH_PT,
                    patch_height: rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT,
                    patch_shape: Default::default(),
                    line_patch: Default::default(),
                    scaling: Default::default(),
                    wrap_width: None,
                    font: Default::default(),
                    font_name: None,
                    styles: Default::default(),
                    halo: Default::default(),
                },
            ));
        }
        if let Some(layer) = &bar {
            l.add(
                "Colorbar",
                (ix, iy + ih - bar_fit, iw, bar_fit),
                ElementKind::Colorbar {
                    frame,
                    layer: Some(layer.clone()),
                    title: layer.clone(),
                    orientation: Orientation::Horizontal,
                    ticks: 5,
                    tick_side: TickSide::End,
                    reverse: false,
                    color: legend_ink,
                    text_size: COLORBAR_TEXT_PT * if slide { text_k } else { 1.0 },
                    decimals: None,
                },
            );
        }
    }
    let mut bar_id = None;
    if let (Some((sx, sy, w, h)), Some(mut bar)) = (spot_of(Surround::Scale), scale_kind) {
        if let (Some(background), ElementKind::ScaleBar { color, fill, .. }) = (dark_paper, &mut bar) {
            if p.get("scaleBar").and_then(|options| options.get("color")).is_none_or(Value::is_null) {
                *color = light_ink;
            }
            if p.get("scaleBar").and_then(|options| options.get("fill")).is_none_or(Value::is_null) {
                *fill = background;
            }
        }
        placed.push(("scale bar", (sx, sy, w, h)));
        l.add("Scale Box", (sx, sy, w, sh + nh), surround_box(paper));
        bar_id = Some(l.add("Scale Bar", (sx, sy, w, sh), bar));
        l.add(
            "Scale",
            (sx, sy + sh, w, nh),
            pub_text(Broken::from(vec!["{scale}".to_string()]), small_pt, surround_ink.unwrap_or(ink), false, TextAlign::Center),
        );
    }
    // What placing couldn't avoid: a surround over the map's drawing while a clearly freer corner
    // went to another (more surrounds than free corners), or two overlapping (a frame too small
    // for them all). Data under every corner alike (a context layer filling the frame) leaves
    // nothing to move, so it isn't said. One warning names them all.
    let crowded: Vec<&str> = placed
        .iter()
        .filter(|(_, r)| {
            let share = covered(*r);
            let freest = (0..4).map(|c| covered(at(c, r.2, r.3))).fold(f64::INFINITY, f64::min);
            share > OVER_DATA && share - freest > OVER_DATA
        })
        .map(|(what, _)| *what)
        .collect();
    if let Some((last, rest)) = crowded.split_last() {
        let (names, verb) = match rest {
            [] => (format!("the {last}"), "sits"),
            _ => (format!("the {} and the {last}", rest.join(", the ")), "sit"),
        };
        warnings
            .push(format!("{names} {verb} on what the map shows, the freer places having gone to the others: move by hand what matters"));
    }
    for (i, (a, ra)) in placed.iter().enumerate() {
        for (b, rb) in placed.iter().skip(i + 1) {
            if ra.0 < rb.0 + rb.2 && rb.0 < ra.0 + ra.2 && ra.1 < rb.1 + rb.3 && rb.1 < ra.1 + ra.3 {
                warnings.push(format!("the {a} and the {b} overlap: the frame is too small for both"));
            }
        }
    }
    if let (None, Some(legend)) = (column, spot_of(Surround::Legend)) {
        align_footer(&mut around, legend, (fx, fw), &sections);
    }
    for (n, r, kind, _) in over {
        l.add(&n, r, kind);
    }
    for (n, r, kind) in around {
        l.add(&n, r, kind);
    }
    if s.project.layouts.len() >= crate::project::MAX_LAYOUTS {
        return Err(format!("a project holds at most {} layouts; remove one first", crate::project::MAX_LAYOUTS));
    }
    // The coverage grid as the placement searched it, with what was placed on it, for a look at
    // why a surround moved (#1379). The layout is made by then (nothing below refuses it): a file
    // that can't be written is said, and the layout kept.
    let mut coverage_written = Value::Null;
    if let Some(path) = coverage_path {
        let rects: Vec<Rect> = placed.iter().map(|(_, r)| *r).collect();
        let png = coverage
            .as_ref()
            .ok_or_else(|| "the map couldn't be drawn for it".to_string())
            .and_then(|grid| coverage_png(grid, (fx, fy, fw, fh), area, &rects));
        match png.and_then(|bytes| rustgis_data::io::write_atomic(Path::new(path), &bytes).map_err(|e| format!("{path}: {e}"))) {
            Ok(()) => coverage_written = json!(path),
            Err(why) => warnings.push(format!("the coverage image isn't written: {why}")),
        }
    }
    for e in &mut l.elements {
        if let ElementKind::MapFrame { hide_graticule, .. } = &mut e.kind {
            *hide_graticule = hide;
        }
    }
    // Every element by name and id, for `layout.update`.
    let elements = element_list(&l);
    if let Some((orphan, m)) = globe_map {
        match orphan.and_then(|idx| s.project.maps.get_mut(idx)) {
            Some(old) => *old = m,
            None => s.project.maps.push(m),
        }
    }
    s.project.layouts.push(l);
    let i = s.project.layouts.len() - 1;
    s.active_layout = Some(i);
    for cut in [name_cut, locator_cut].into_iter().flatten() {
        s.notify(cut, false);
    }
    for note in locator_losses {
        s.say(note);
    }
    if let Some(note) = sources_cut_loss {
        s.say(note);
    }
    if mosaic {
        for said in panel_ignored_keys(p) {
            s.warn(said);
        }
    }
    // An ignored parameter, said through the session in the words and at the level
    // layout.update says it.
    if fit_unread {
        s.notify(super::text::FIT_UNREAD.to_string(), false);
    }
    say_layout_text_statistics(s, i);
    // What a scale bar or a grid asked for in other than its default look loses or has to say.
    let asked = |key: &str| p.get(key).is_some_and(Value::is_object);
    if let Some(bar) = bar_id.filter(|_| asked("scaleBar")) {
        say_text_fit(s, i, bar, true);
    }
    // A legend title's lines its box has no height for (#3129), as `layout.add` says them.
    if let Some(id) = legend_id.filter(|_| legend.as_ref().is_some_and(|l| !l.title.is_empty())) {
        say_text_fit(s, i, id, true);
    }
    if let Some(crs) = p.get("grid").and_then(|g| g.get("crs")).and_then(Value::as_str) {
        crate::cmd::say_crs_note(s, crs);
    }
    // One locator's map by name; two, both names, the inset's first.
    let mut named_maps: Vec<String> = locator_maps.into_iter().map(|(_, (map, ..))| map).collect();
    let locator = if named_maps.len() > 1 { json!(named_maps) } else { json!(named_maps.pop()) };
    let grid_said = grid_drawn.map_or_else(|| json!(step), |d| d.answer());
    Ok(PublicationOutcome::Done(
        json!({"layout": i, "name": name, "profile": profile.id, "page": [w, h], "scale": scale, "grid": grid_said, "locator": locator, "style": style.code(), "arrangement": arrangement_used, "legendColumns": legend.as_ref().map(|_| legend_cols), "mapShift": [map_shift.0, map_shift.1], "veiled": veiled.is_some(), "legendBox": legend_rect.is_some() && !legend_bare, "elements": elements, "moved": moved, "coverage": coverage_written, "warnings": warnings}),
    ))
}

/// What a publication's legend shows on a frame, and the room it asks for.
struct LegendContent {
    context: Vec<String>,
    /// Its rows' sizes in one to the most columns; none where it takes a fixed size.
    sizes: Option<[(f64, f64); PUBLICATION_LEGEND_COLUMNS]>,
    rows: (f64, f64),
    /// The raster the colorbar under the rows is of.
    bar: Option<String>,
    base_w: f64,
    bar_w: f64,
    bar_measured: f64,
    /// Why its size is a fixed one rather than its rows'.
    said: Vec<String>,
}

impl LegendContent {
    /// The height of its rows and colorbar in a side column, which takes the colorbar's whole.
    fn column_height(&self) -> f64 {
        let gap = if self.rows.1 > 0.0 { 2.0 } else { 0.0 };
        self.rows.1 + if self.bar.is_some() { self.bar_measured + gap } else { 0.0 }
    }
}

/// The room of a frame `w` × `h` mm inside its grid's label strips, `side` and `end` mm along each
/// of its sides and ends, half the frame at the least.
fn inner_frame((w, h): (f64, f64), (side, end): (f64, f64)) -> (f64, f64) {
    ((w - 2.0 * side).max(w / 2.0), (h - 2.0 * end).max(h / 2.0))
}

/// What a panel's frame loses to the sources and reference once they move under the map.
fn moved_under(panel_head: Option<(f64, f64)>) -> f64 {
    panel_head.map_or(0.0, |(_, moved)| moved)
}

/// A side column's locator, `count` of them sharing its width up to an A4 portrait column's (a
/// landscape sheet's wider column doesn't make it larger), leaving the legend most of the height
/// under it.
fn column_side(c: Column, count: f64, k: f64) -> f64 {
    ((c.w - (count - 1.0) * 3.0 * k) / count).min(52.0 * k).min(0.45 * c.h).max(0.0)
}

/// Whether the legend's box in a side column `w` wide, `room` mm tall at most, holds `content`'s
/// rows and colorbar: what the placement then draws whole there.
fn column_holds(content: &LegendContent, w: f64, room: f64, pad: f64) -> bool {
    let height = content.column_height();
    if height <= 0.0 {
        return true;
    }
    let (cw, ch) = content.rows;
    let gap = if ch > 0.0 { 2.0 } else { 0.0 };
    let (iw, ih) = (w - 2.0 * pad, (height + 2.0 * pad).min(room) - 2.0 * pad);
    let need = content.bar.as_deref().map_or(0.0, |title| colorbar_mm(title, iw));
    let fit = colorbar_fit(need, ih, ch + gap, false);
    let rows = (ih - fit - if content.bar.is_some() { gap } else { 0.0 }).max(0.0);
    room >= MIN_LEGEND_MM && !overflows((cw, ch), (iw, rows)).1 && need <= fit + LEGEND_FIT_MM
}

/// The topmost visible raster a colorbar may be of, none where none is asked for.
fn colorbar_top(map: &rustgis_map::Map, colorbar: bool) -> Option<&rustgis_map::Layer> {
    colorbar.then(|| rustgis_map::layout::colorbar_layer(map, None)).flatten()
}

fn has_color_scale(l: &rustgis_map::Layer) -> bool {
    l.raster.as_ref().is_some_and(|r| rustgis_map::layout::color_scale(r).is_some())
}

/// The centre and scale of a frame of `map` with `inner` mm (width, height) inside its grid's label
/// strips: `rectangle` (in the map's coordinates) or else `extent` fitted in it, or the whole globe
/// filling it, centred where the view looks.
fn fit_frame(
    map: &rustgis_map::Map,
    extent: &Extent,
    rectangle: Option<&Extent>,
    whole_globe: bool,
    (w, h): (f64, f64),
) -> Option<(Coord, f64)> {
    if !whole_globe {
        let fitted = match rectangle {
            Some(plane) => rustgis_map::layout::fit_scale_plane(map, plane, w, h),
            None => fit_scale(map, extent, w, h),
        };
        return fitted.map(|(center, scale)| (center, round_scale(scale)));
    }
    // The globe seen whole fills the frame, centred where the view looks (#2337): fitting the
    // whole Earth's flat footprint instead drew it a fraction of the frame, around 0°, 0°.
    // Its size at a scale is the same at any latitude, so it is worked out on the equator.
    let view = map.center_lonlat();
    let scale = round_scale(globe_scale(map, Coord::new(view.x, 0.0), w.min(h) * WHOLE_GLOBE_FILL));
    Some((view, scale))
}

/// Reads `map`'s streamed layers as a frame `size` (mm) at 1:`scale` around `center` draws them,
/// waiting for them as an export does; whether a read is still running.
fn sync_to_frame(map: &mut rustgis_map::Map, center: Coord, scale: f64, (w, h): (f64, f64), render_scale: f64) -> bool {
    let view = crate::render::View {
        width: w * rustgis_map::layout::PT_PER_MM,
        height: h * rustgis_map::layout::PT_PER_MM,
        pixels_per_point: 1.0,
        camera: rustgis_map::layout::frame_camera(map, center, scale, 0.0, 0.0),
        sky: false,
    };
    let lonlat = crate::render::view_lonlat(map, &view);
    let own = crate::render::view_own(map, &view);
    // The distance the frame's draw reads label classes' `closest`/`farthest` against (#5507).
    let distance = Some(crate::render::viewing_distance(map.ground_res_at(&view.camera), view.height));
    map.sync_sources_in(&lonlat, own.as_ref(), render_scale, distance, true, &rustgis_data::query::Env::default())
}

/// Whether the publication gives the top shown raster with a colour scale a colorbar: `"auto"` (the
/// default) or `"none"`.
pub(in crate::cmd::layout) fn publication_colorbar(p: &Value) -> Result<bool, String> {
    match p.get("colorbar").filter(|v| !v.is_null()) {
        None => Ok(true),
        Some(v) => match v.as_str().map(str::trim) {
            Some("auto") => Ok(true),
            Some("none") => Ok(false),
            _ => Err("colorbar is \"auto\" or \"none\"".into()),
        },
    }
}

/// The names a publication's legend leaves out as context around the data: the layers the placement
/// takes as context in a frame `size` (mm) showing `map` at 1:`scale` around `center`
/// ([`crate::render::layout::context_layers`], #1379). The legend leaves layers out by name, so a
/// name is left out only when every layer it would list under that name is context, and no web
/// tile layer has it.
pub(in crate::cmd::layout) fn legend_context(map: &Map, center: Coord, scale: f64, size: (f64, f64)) -> Vec<String> {
    let ids = crate::render::layout::context_layers(map, center, scale, size);
    let shown: Vec<&rustgis_map::Layer> = map.layers.iter().filter(|l| map.shows(l) && crate::render::layout::legend_lists(l)).collect();
    let mut names: Vec<String> = Vec::new();
    for l in shown.iter().filter(|l| ids.contains(&l.id)) {
        let same = |name: &str| name.eq_ignore_ascii_case(&l.name);
        let all = shown.iter().filter(|o| same(&o.name)).all(|o| ids.contains(&o.id));
        if all && !map.tiles.iter().any(|t| same(&t.name)) && !names.iter().any(|n| same(n)) {
            names.push(l.name.clone());
        }
    }
    names
}

/// A publication's `key` given as `true` or `false`; `None` when it isn't given.
pub(in crate::cmd::layout) fn publication_flag(p: &Value, key: &str) -> Result<Option<bool>, String> {
    match p.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| format!("{key} is true or false")),
    }
}

/// The span in degrees, on its longer side, from which a publication's extent is continental: its
/// graticule's meridians then turn too far across the frame for one north arrow to point north
/// everywhere, and they give north themselves (#1379).
pub(crate) const CONTINENTAL_DEG: f64 = 20.0;

/// How much a move of the map for the legend's room may change the size the extent is drawn at
/// (Web Mercator's ground scale changes with the latitude): 20 %, which is 1 - 1/1.25, the step the
/// scale search zooms out by. A move that would draw the extent this much larger or smaller isn't
/// made, since a smaller extent passes the margins check that would otherwise refuse it. Tighter
/// (10 %) refuses the moves of a high-latitude extent that #1379 keeps (#3514).
const MOVE_SIZE_CHANGE: f64 = 0.20;

/// An extent's span in degrees on its longer side, its width as long at its middle latitude.
pub(crate) fn extent_span_deg(e: &Extent) -> f64 {
    let mid = ((e.min_y + e.max_y) / 2.0).to_radians();
    e.height().max(e.width() * mid.cos())
}

/// Whether a publication's legend always has its box: `true` for "always", `false` for "auto"
/// (the default: none where the map shows nothing under it but its plain background, #1379).
pub(in crate::cmd::layout) fn publication_legend_box(p: &Value) -> Result<bool, String> {
    match p.get("legendBox").filter(|v| !v.is_null()) {
        None => Ok(false),
        Some(v) => match v.as_str().map(str::trim) {
            Some("auto") => Ok(false),
            Some("always") => Ok(true),
            _ => Err("legendBox is \"auto\" or \"always\"".into()),
        },
    }
}

/// Whether a graticule line crosses `under` (mm from the top left of a
/// frame `size` mm wide and tall showing the active map at 1:`scale` around `center`): the
/// rectangle's longitudes or latitudes, read on a grid of points over it, run past a multiple of
/// their respective step. A point off the projection, or longitudes over half the globe apart, count as
/// crossed.
pub(in crate::cmd::layout) fn graticule_crosses(
    s: &Session,
    center: Coord,
    scale: f64,
    (fw, fh): (f64, f64),
    under: Rect,
    (step, step_y): (f64, f64),
) -> bool {
    const N: usize = 8;
    let flat = s.map().flat();
    let Some(at) = flat.forward_checked_unnoted(center) else { return true };
    let paper_mm_per_unit = 1000.0 * s.map().plane_ground_per_unit(at) * s.map().body().ratio() / scale;
    let (mut lon, mut lat) = ((f64::INFINITY, f64::NEG_INFINITY), (f64::INFINITY, f64::NEG_INFINITY));
    for i in 0..=N {
        for j in 0..=N {
            let x = under.0 + under.2 * i as f64 / N as f64 - fw / 2.0;
            let y = under.1 + under.3 * j as f64 / N as f64 - fh / 2.0;
            let Some(ll) = flat.inverse_unnoted(Coord::new(at.x + x / paper_mm_per_unit, at.y - y / paper_mm_per_unit)) else {
                return true;
            };
            (lon, lat) = ((lon.0.min(ll.x), lon.1.max(ll.x)), (lat.0.min(ll.y), lat.1.max(ll.y)));
        }
    }
    let crossed = |(lo, hi): (f64, f64), step: f64| {
        if !step.is_finite() || step <= 0.0 {
            return true;
        }
        // Match the minimum interval in graticule_lines on both axes.
        let step = step.max(0.001);
        (lo / step).floor() != (hi / step).floor() || (lo / step).fract() == 0.0
    };
    lon.1 - lon.0 > 180.0 || crossed(lon, step) || crossed(lat, step_y)
}

/// Whether the publication may veil what lies outside the extent when nothing else leaves its
/// legend room: `true` (the default) or `false`.
pub(in crate::cmd::layout) fn publication_veil(p: &Value) -> Result<bool, String> {
    match p.get("veil").filter(|v| !v.is_null()) {
        None => Ok(true),
        Some(v) => v.as_bool().ok_or_else(|| "veil is true or false".into()),
    }
}

/// Whether a publication of `map` shows the whole globe: the map is on the globe and no extent is
/// given, so the sheet's map is the globe seen whole (#2337).
pub(in crate::cmd::layout) fn shows_whole_globe(map: &rustgis_map::Map, p: &Value) -> bool {
    // A mosaic's panels say what its key map shows, as an extent does.
    map.projection.is_globe() && ["extent", "panels"].iter().all(|k| p.get(k).is_none_or(Value::is_null))
}

/// How much of the frame, inside its graticule's label strips, a globe seen whole spans: a little
/// less than all of it, for the atmosphere's glow at its rim.
pub(in crate::cmd::layout) const WHOLE_GLOBE_FILL: f64 = 0.94;

/// The scale of a square inset locator `side` mm across, of a frame `(w, h)` mm at 1:`scale`
/// around `center`: four times the frame's width, but no farther out than the map view zooms, past
/// which a flat world is a small picture in an empty box (#3362); far enough out to hold all the
/// frame shows, up to [`rustgis_map::layout::MAX_FRAME_SCALE`], which only a locator a long note
/// has squeezed under about a centimetre reaches (the publication says the column has little room).
fn inset_scale(map: &Map, center: Coord, scale: f64, (w, h): (f64, f64), side: f64) -> f64 {
    let wide = round_scale(scale * w / side * 4.0);
    let res = rustgis_map::layout::frame_camera(map, center, wide, 0.0, 0.0).res;
    let holds = scale * w.max(h) / side;
    wide.min(wide * rustgis_map::camera::MAX_RES / res).max(holds).min(rustgis_map::layout::MAX_FRAME_SCALE)
}

/// A `"scale"` asked for the main frame (#3739): its denominator, from
/// [`MIN_FRAME_SCALE`](rustgis_map::layout::MIN_FRAME_SCALE) to
/// [`MAX_FRAME_SCALE`](rustgis_map::layout::MAX_FRAME_SCALE); `None` when not given (or null).
pub(in crate::cmd::layout) fn publication_scale(p: &Value) -> Result<Option<f64>, String> {
    let (low, high) = (rustgis_map::layout::MIN_FRAME_SCALE, rustgis_map::layout::MAX_FRAME_SCALE);
    match p.get("scale").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => {
            v.as_f64().filter(|x| (low..=high).contains(x)).map(Some).ok_or_else(|| format!("scale is a number from {low} to {high} (1:N)"))
        }
    }
}

/// The map of the project an inset locator draws (#3739), by `"locatorMap"`, as the project names
/// it; `None` when not given (or null): the active map's. Refused for an unknown map, naming the
/// project's, and without an inset locator.
pub(in crate::cmd::layout) fn publication_locator_map(s: &Session, p: &Value, locators: &[Locator]) -> Result<Option<String>, String> {
    let Some(v) = p.get("locatorMap").filter(|v| !v.is_null()) else { return Ok(None) };
    let names = || s.project.maps.iter().map(|m| format!("'{}'", m.name)).collect::<Vec<_>>().join(", ");
    let name = v.as_str().map(str::trim).ok_or_else(|| format!("locatorMap is a map's name: {}", names()))?;
    if !locators.contains(&Locator::Inset) {
        return Err("locatorMap is for an inset locator: give \"locator\": \"inset\"".into());
    }
    // A frame finds its map without case: two maps named alike in another case can't be told
    // apart there, so the inset would draw the first whichever was asked.
    let alike: Vec<String> = s.project.maps.iter().filter(|m| m.name.eq_ignore_ascii_case(name)).map(|m| format!("'{}'", m.name)).collect();
    if alike.len() > 1 {
        return Err(format!("the maps {} differ only in case, which a map frame doesn't tell apart: rename one", alike.join(" and ")));
    }
    let found = locator_map_named(s, name).ok_or_else(|| format!("no map named '{name}': the project has {}", names()))?;
    Ok(Some(found.name.clone()))
}

/// The map `"locatorMap"` names, found as a map frame finds its map (without case): the
/// command, the inputs a series reads ahead and the frame drawn all name the same map.
pub(in crate::cmd::layout) fn locator_map_named<'a>(s: &'a Session, name: &str) -> Option<&'a rustgis_map::Map> {
    crate::render::layout::map_index(&s.project.maps, name.trim()).and_then(|i| s.project.maps.get(i))
}

/// Parses the publication's locator choice, a name or a list of "inset" and "globe", with its
/// default: a globe on a sheet, none on a figure or where the map is itself the globe seen whole (it
/// would only show it again, smaller). A list is a set: whatever its order, the inset comes first.
pub(in crate::cmd::layout) fn publication_locators(p: &Value, sheet: bool, whole_globe: bool) -> Result<Vec<Locator>, String> {
    let one = |v: &Value| match v.as_str().map(str::trim) {
        Some("globe") => Ok(Some(Locator::Globe)),
        Some("inset") => Ok(Some(Locator::Inset)),
        Some("none") => Ok(None),
        _ => Err("locator is \"globe\", \"inset\", \"none\" or a list of \"inset\" and \"globe\"".to_string()),
    };
    Ok(match p.get("locator").filter(|v| !v.is_null()) {
        None => (sheet && !whole_globe).then_some(Locator::Globe).into_iter().collect(),
        Some(Value::Array(list)) => {
            let mut chosen = Vec::new();
            for v in list {
                let locator = one(v)?.ok_or("locator: \"none\" goes alone, not in a list")?;
                if chosen.contains(&locator) {
                    return Err(format!("locator: {v} is given twice"));
                }
                chosen.push(locator);
            }
            chosen.sort_by_key(|&l| l == Locator::Globe);
            chosen
        }
        Some(v) => one(v)?.into_iter().collect(),
    })
}

/// Resolves the profile and automatic sheet orientation without laying out or rendering.
pub(in crate::cmd::layout) fn publication_profile(p: &Value) -> Result<(Option<String>, &'static PublicationProfile), String> {
    let id = match p.get("profile").filter(|v| !v.is_null()) {
        None => "a4".to_string(),
        Some(v) => v.as_str().map(|t| t.trim().to_ascii_lowercase()).ok_or("profile is a profile's name, such as \"a4-portrait\"")?,
    };
    // A sheet's size alone ("a4", the default, or any page size `layout.new` takes): its
    // orientation chosen below, from the area's shape, portrait until then.
    let auto = PAGES.iter().any(|(size, ..)| *size == id && !rustgis_map::layout::is_slide_page(size)).then(|| id.clone());
    let id = match &auto {
        Some(size) => format!("{size}-portrait"),
        None => id,
    };
    let profile = PUBLICATION_PROFILES.iter().find(|pr| pr.id == id).ok_or_else(|| {
        let sizes: Vec<&str> =
            PAGES.iter().filter(|(size, ..)| !rustgis_map::layout::is_slide_page(size)).map(|(size, ..)| *size).collect();
        let names: Vec<&str> = PUBLICATION_PROFILES.iter().map(|pr| pr.id).collect();
        format!("unknown profile '{id}': {} (turned to the area's shape), {}", sizes.join(", "), names.join(", "))
    })?;
    Ok((auto, profile))
}
