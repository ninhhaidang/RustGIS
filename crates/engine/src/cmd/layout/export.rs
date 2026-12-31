//! Exporting a layout as PNG, PDF or SVG, and what the export says.

use super::*;

/// What an export of a layout whose texts, north arrows, scale bars or legends name installed families is told
/// while the app is still indexing the fonts (its first seconds; the app's exports don't wait for them): those texts
/// are drawn in their fallbacks. A script or the command line indexes them at once.
pub(in crate::cmd::layout) fn named_fonts_unread(layout: &Layout) -> Option<&'static str> {
    let named = layout.elements.iter().any(|e| e.kind.named_font().is_some());
    (named && rustgis_render::families::available().is_none()).then_some(
        "the installed fonts are still being read, so texts, north arrows, scale bars and legends in a named font family are drawn in their fallback: export again in a moment",
    )
}

/// Layout `li` as a PDF (kept as vectors; every map series page when `all`; its map frames
/// georeferenced) or a PNG of the current page, at `dpi`.
pub fn layout_bytes(s: &mut Session, li: usize, pdf: bool, dpi: f64, all: bool) -> Result<Vec<u8>, String> {
    layout_bytes_with(s, li, pdf, dpi, all, true, rustgis_render::pdf::Options::default())
}

/// [`layout_bytes`], a PDF's map frames georeferenced only when `georeference` (#1191), written
/// as `options` say (its layers and text, #1815). Returns an actionable error if a linked archive changes
/// while the pages are drawn.
pub fn layout_bytes_with(
    s: &mut Session,
    li: usize,
    pdf: bool,
    dpi: f64,
    all: bool,
    georeference: bool,
    options: rustgis_render::pdf::Options,
) -> Result<Vec<u8>, String> {
    layout_bytes_for(s, li, pdf, dpi, all, georeference, options, None)
}

/// [`layout_bytes_with`] for a file that may be downloaded to the path given: the file, and a
/// PDF's pages as they are drawn, are then held to that room, and stopped as they pass it.
#[expect(clippy::too_many_arguments, reason = "the export's own settings")]
fn layout_bytes_for(
    s: &mut Session,
    li: usize,
    pdf: bool,
    dpi: f64,
    all: bool,
    georeference: bool,
    options: rustgis_render::pdf::Options,
    download: Option<(crate::cmd::exports::Room, &str)>,
) -> Result<Vec<u8>, String> {
    s.on_pages(&[li], |s| layout_bytes_themed(s, li, pdf, dpi, all, georeference, options, download))
}

/// [`layout_bytes_for`], the layout's frames showing their map themes' layers.
#[expect(clippy::too_many_arguments, reason = "the export's own settings")]
fn layout_bytes_themed(
    s: &mut Session,
    li: usize,
    pdf: bool,
    dpi: f64,
    all: bool,
    georeference: bool,
    options: rustgis_render::pdf::Options,
    download: Option<(crate::cmd::exports::Room, &str)>,
) -> Result<Vec<u8>, String> {
    let layout = s.project.layouts.get(li).ok_or("no layout")?;
    let revisions = rustgis_render::layout::archive_revisions(layout, &s.project.maps);
    let result = layout_bytes_inner(s, li, pdf, dpi, all, georeference, options, download);
    let layout = s.project.layouts.get(li).ok_or("no layout")?;
    revisions.finish_revision(
        rustgis_render::layout::archive_revisions(layout, &s.project.maps),
        Some(result),
        "could not draw the page",
    )?
}

/// Layout `li`'s current page as a PNG at `dpi`, or only its part in `region` (`[x, y, w, h]` in
/// millimetres from the page's top left), drawn at that `dpi` rather than cut out of the whole
/// page: what the assistant's `view_map` shows of a layout. It says what exporting the page says
/// of it: texts cut off, named fonts still being read, frames drawn without their cast shadows,
/// pictures drawn as a grey box, charts' notices, and a whole page drawn at a lower dpi than asked.
pub fn layout_png(s: &mut Session, li: usize, dpi: f64, region: Option<[f64; 4]>) -> Result<Vec<u8>, String> {
    let img = layout_page(s, li, dpi, region, |layout, maps, info| match region {
        Some(r) => rustgis_render::layout::render_region(layout, maps, dpi, info, r),
        None => rustgis_render::layout::render(layout, maps, dpi, info),
    })?;
    rustgis_render::png::within(&img, &rustgis_data::capped::Limit::none())
}

/// Draws layout `li`'s current page with `draw`, which draws it at `dpi` (or its part in
/// `region`), and says in `s` what the drawing leaves out of it, for whoever the page is drawn
/// for: [`layout_png`] and a publication preview.
pub(super) fn layout_page(
    s: &mut Session,
    li: usize,
    dpi: f64,
    region: Option<[f64; 4]>,
    draw: impl FnOnce(&Layout, &mut [Map], &rustgis_render::layout::PageInfo) -> Result<tiny_skia::Pixmap, String>,
) -> Result<tiny_skia::Pixmap, String> {
    s.on_pages(&[li], |s| layout_page_themed(s, li, dpi, region, draw))
}

/// [`layout_page`], the layout's frames showing their map themes' layers.
fn layout_page_themed(
    s: &mut Session,
    li: usize,
    dpi: f64,
    region: Option<[f64; 4]>,
    draw: impl FnOnce(&Layout, &mut [Map], &rustgis_render::layout::PageInfo) -> Result<tiny_skia::Pixmap, String>,
) -> Result<tiny_skia::Pixmap, String> {
    let layout = s.project.layouts.get(li).ok_or("no layout")?.clone();
    if let Some(note) = named_fonts_unread(&layout) {
        s.warn(note);
    }
    let page = layout.series.as_ref().map_or(0, |sr| sr.page);
    let series = series_info(s, li, page)?;
    let info = rustgis_render::layout::PageInfo {
        page: page + 1,
        pages: series.as_ref().map_or(1, |i| i.0),
        page_name: series.map(|i| i.1).unwrap_or_default(),
    };
    // A region says what is cut in it where the page draws each element: an anchored one is where
    // its frame shows its place (#3925), not at its stored box.
    let placed = region.and_then(|_| rustgis_render::layout::with_anchors(&layout, &s.project.maps));
    let shown = placed.as_ref().unwrap_or(&layout);
    let mut clipped = rustgis_render::layout::clipped_text(&layout, &s.project.maps, dpi, &info);
    // A region says the texts cut off in it, not those elsewhere on the page it doesn't show.
    if let Some(r) = region {
        clipped.retain(|(id, _)| shown.element(*id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    let mut gaps: SectionGaps = rustgis_render::layout::sections_not_drawn(&layout, &s.project.maps).into_iter().map(|g| (g, 1)).collect();
    if let Some(r) = region {
        gaps.retain(|g, _| shown.element(g.frame).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    let mut grey = rustgis_render::layout::pictures_not_drawn(&layout, &s.project.maps);
    if let Some(r) = region {
        grey.retain(|g| shown.element(g.id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    let mut profiles: ProfileNotes =
        rustgis_render::layout::profiles_not_drawn(&layout, &s.project.maps).into_iter().map(|n| (n, 1)).collect();
    if let Some(r) = region {
        profiles.retain(|n, _| shown.element(n.element).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    // Colorbars of a vector layer drawn empty, or leaving bounds unwritten (#5197): those in the
    // region.
    let mut colorbars = rustgis_render::layout::colorbars_said(&layout, &s.project.maps);
    if let Some(r) = region {
        colorbars.retain(|(id, _)| shown.element(*id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    let (((img, mut unfitted), mut charts), mut credits) = rustgis_render::layout::cut_credits(|| {
        rustgis_render::layout::drawn_charts(|| {
            rustgis_render::layout::unfitted_legends(|| {
                crate::cmd::share::saying_shadows(s, "The layout", |s| draw(&layout, &mut s.project.maps, &info))
            })
        })
    });
    let img = img?;
    // After drawing: a layer read in place holds the rows its frame just read.
    let mut cut = rustgis_render::layout::tables_cut(&layout, &s.project.maps, dpi);
    if let Some(r) = region {
        cut.retain(|t| shown.element(t.id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
        unfitted.retain(|l| shown.element(l.id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
        charts.retain(|(id, _)| shown.element(*id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
        credits.retain(|c| shown.element(c.id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    if let Some(note) = rustgis_render::layout::clipped_text_notice(&layout, &clipped) {
        s.warn(note);
    }
    let mut off = rustgis_render::layout::elements_off_page_placed(&layout, &s.project.maps);
    if let Some(r) = region {
        off.retain(|o| shown.element(o.id).is_some_and(|e| rustgis_render::layout::meets(e, r, 0.0)));
    }
    say_off_page_elements(s, &off);
    // Not filtered by the region, unlike the notices above: an element the frame doesn't show has no
    // place on the page, so no region holds it, and it is left out of every one.
    say_anchored_hidden(s, &rustgis_render::layout::anchored_hidden(&layout, &s.project.maps));
    say_unfitted_legends(s, &unfitted);
    for note in rustgis_render::layout::table_notices(&cut) {
        s.say_warning(note);
    }
    for note in chart_notice_lines(&layout, &charts) {
        say_chart_note(s, note);
    }
    if let Some(note) = rustgis_render::layout::credit_notice(&credits, false) {
        s.warn(note);
    }
    if let Some(note) = rustgis_render::layout::sections_notice(&gaps, 1) {
        s.say_warning(note);
    }
    say_pictures_not_drawn(s, &grey, "");
    for note in rustgis_render::layout::profiles_notice(&profiles, 1) {
        s.say_warning(note);
    }
    for (_, note) in colorbars {
        s.say_warning(note);
    }
    // A region has a budget of its own: of it, only the turned elements and map frames drawn below it.
    let drawn_page = rustgis_render::layout::anchored_page(&layout, &s.project.maps);
    say_page_scale(
        s,
        match region {
            None => rustgis_render::layout::page_scale_notice(&drawn_page, dpi, "PNG"),
            Some(at) => rustgis_render::layout::region_scale_notice(&drawn_page, dpi, at, "PNG"),
        },
    );
    Ok(img)
}

/// [`chart_notices`] of the charts of `layout` a drawing of it drew, as [`chart_notice_lines_in`]
/// words them.
fn chart_notice_lines(layout: &Layout, drawn: &[rustgis_render::layout::DrawnChart]) -> Vec<ChartNote> {
    chart_notice_lines_in(drawn.iter().map(|chart| (None, layout, chart)))
}

/// [`chart_notices`] of each chart of `drawn` in its layout, one notice for each text, in the
/// order first met, naming the charts it is true of by name and id, each once whatever the pages:
/// the first ten, and how many more. A chart given its layout's index, as a report's pages give
/// it, is named with that layout, and is another chart than one of the same id in another layout.
/// Each keeps the code of the loss it says ([`ChartNote`]); those of one code are joined in one,
/// each chart named with its own counts, so an export says each kind of loss once.
pub(in crate::cmd) fn chart_notice_lines_in<'a>(
    drawn: impl IntoIterator<Item = (Option<usize>, &'a Layout, &'a rustgis_render::layout::DrawnChart)>,
) -> Vec<ChartNote> {
    let mut said: Vec<(ChartNote, Vec<((Option<usize>, u32), String)>)> = Vec::new();
    for (li, layout, (id, data)) in drawn {
        let Some(e) = layout.element(*id) else { continue };
        let mut named = format!("\"{}\" ({id})", crate::project::short_name(&e.name));
        if li.is_some() {
            named.push_str(&format!(" in \"{}\"", crate::project::short_name(&layout.name)));
        }
        let chart = (li, *id);
        for note in chart_notices(e, data, false) {
            match said.iter_mut().find(|(n, _)| *n == note) {
                Some((_, charts)) if charts.iter().any(|(at, _)| *at == chart) => {}
                Some((_, charts)) => charts.push((chart, named.clone())),
                None => said.push((note, vec![(chart, named.clone())])),
            }
        }
    }
    one_per_code(
        said.into_iter()
            .map(|(note, charts)| {
                let n = charts.len();
                let mut names = charts.into_iter().take(10).map(|(_, named)| named).collect::<Vec<_>>().join(", ");
                if n > 10 {
                    names.push_str(&format!(" and {} more", n - 10));
                }
                let (note, code) = note;
                (if n == 1 { format!("Chart {names}: {note}") } else { format!("{n} charts ({names}): {note}") }, code)
            })
            .collect(),
    )
}

/// The section lines an export doesn't draw, each with the pages it is missing from.
type SectionGaps = BTreeMap<rustgis_render::layout::SectionGap, usize>;
/// What an export's profiles say ([`rustgis_render::layout::profiles_not_drawn`]), each with the
/// pages it is said on.
type ProfileNotes = BTreeMap<rustgis_render::layout::ProfileNote, usize>;

/// What `view_map` draws when it is given a `layout`: the layout's frames' maps and their tiles,
/// as exporting it reads them, rather than the active map's. `None` without a `layout`.
pub(crate) fn view_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Option<Result<crate::cmd::Inputs, String>> {
    p.get("layout").filter(|v| !v.is_null()).map(|_| layout_inputs(input, p))
}

/// The layout `p` names (`layout`, a name or an index), as Export Layout finds it.
pub fn named(s: &Session, p: &Value) -> Result<usize, String> {
    index(s, p)
}

pub(in crate::cmd::layout) fn layout_bytes_inner(
    s: &mut Session,
    li: usize,
    pdf: bool,
    dpi: f64,
    all: bool,
    georeference: bool,
    options: rustgis_render::pdf::Options,
    download: Option<(crate::cmd::exports::Room, &str)>,
) -> Result<Vec<u8>, String> {
    let saved = s.project.layouts.get(li).ok_or("no layout")?.clone();
    if let Some(note) = named_fonts_unread(&saved) {
        s.warn(note);
    }
    let dpi = if dpi.is_finite() { dpi.clamp(36.0, 600.0) } else { 150.0 };
    let current = saved.series.as_ref().map_or(0, |sr| sr.page);
    // Only a whole-series PDF names every page.
    let info = series_info(s, li, current)?;
    let names = if all && pdf { series_pages(s, li)? } else { None };
    // A series whose index layer is gone has no pages to step through (#3075).
    if all
        && pdf
        && info.is_none()
        && let Some(series) = &saved.series
    {
        s.warn(format!("The map series' index layer '{}' isn't in its frame's map: the PDF holds the current page only", series.layer));
    }
    let total = info.as_ref().map_or(1, |i| i.0);
    // Every page of a map series (PDF), or just the layout as it is now.
    let pages: Vec<usize> = match (&names, all && pdf) {
        (Some(n), true) => {
            if n.is_empty() {
                return Err(
                    "the map series index layer has no features; add or restore features, or export the current page with allPages: false"
                        .into(),
                );
            }
            if n.len() > 500 {
                s.warn(format!("The map series has {} pages; the PDF holds the first 500", n.len()));
            }
            (0..n.len().min(500)).collect()
        }
        _ => vec![current],
    };
    let stepping = names.is_some() && pages.len() > 1;
    // What the PDF draws as pictures because its vectors would grow too large: frames, and
    // whole pages (their surrounds).
    let (mut frames_pictured, mut pages_pictured) = (Vec::new(), Vec::new());
    // The map frames a PDF can't georeference, and those it georeferences by their corners only,
    // each with the page (from 1) it is on.
    let (mut left_out, mut by_corners): (Vec<(usize, u32, String, &'static str)>, Vec<(usize, u32, String)>) = (Vec::new(), Vec::new());
    let mut clipped = BTreeMap::new();
    // The anchored elements a page leaves out, each once, whichever pages.
    let mut anchored_out = Vec::<String>::new();
    // What each page says of the resolution it is drawn at, each once: a turned element anchored to
    // the frame is on the pages whose frame shows its place.
    let mut scale_notes = Vec::<String>::new();
    // And the pictures that don't draw, each once, whichever pages (an anchored one is on the pages
    // whose frame shows its place).
    let mut grey_pages = Vec::<rustgis_render::layout::PictureGap>::new();
    // And those it draws past the page's edge, as each page's frame places them.
    let mut anchored_off = Vec::<rustgis_render::layout::OffPage>::new();
    let mut gaps = SectionGaps::new();
    let mut profiles = ProfileNotes::new();
    // A series' pages move its frame only: its colorbars say the same on every page (#5197).
    let colorbars = rustgis_render::layout::colorbars_said(&saved, &s.project.maps);
    // Each table cut on a page, as its first such page cut it.
    let mut cut = BTreeMap::<u32, rustgis_render::layout::TableCut>::new();
    // The pages whose frame stayed where it was, and those fitted by their feature's box, said
    // once each with their counts and the pages.
    let mut fits = SeriesFits::default();
    let render_pages = || -> Result<(Vec<rustgis_render::pdf::Page>, Option<Vec<u8>>), String> {
        let mut out = Vec::new();
        let mut png = None;
        let mut held = 0usize;
        // How far a series' pages have come, when the export runs with progress.
        if pages.len() > 1 {
            rustgis_data::progress::begin(pages.len());
        }
        for page in &pages {
            if stepping {
                let fit = series_step(s, &json!({"layout": li, "page": page}))?.1;
                fits.add(*page, fit);
            }
            let layout = s.project.layouts.get(li).ok_or("no layout")?;
            let info = rustgis_render::layout::PageInfo {
                page: page + 1,
                pages: total,
                page_name: match &names {
                    Some(n) => n.get(*page).cloned().unwrap_or_default(),
                    None => info.as_ref().map(|i| i.1.clone()).unwrap_or_default(),
                },
            };
            clipped.extend(rustgis_render::layout::export_clipping(layout, &s.project.maps, dpi, &info)?);
            for off in rustgis_render::layout::elements_off_page_placed(layout, &s.project.maps) {
                if !anchored_off.iter().any(|o| o.id == off.id) && layout.element(off.id).is_some_and(|e| e.anchor.is_some()) {
                    anchored_off.push(off);
                }
            }
            let drawn_page = rustgis_render::layout::anchored_page(layout, &s.project.maps);
            if let Some(note) = rustgis_render::layout::page_scale_notice(&drawn_page, dpi, if pdf { "PDF" } else { "PNG" })
                && !scale_notes.contains(&note)
            {
                scale_notes.push(note);
            }
            for gap in rustgis_render::layout::pictures_not_drawn(layout, &s.project.maps) {
                if !grey_pages.iter().any(|g| g.id == gap.id) {
                    grey_pages.push(gap);
                }
            }
            for named in rustgis_render::layout::anchored_hidden(layout, &s.project.maps) {
                if !anchored_out.contains(&named) {
                    anchored_out.push(named);
                }
            }
            for gap in rustgis_render::layout::sections_not_drawn(layout, &s.project.maps) {
                *gaps.entry(gap).or_default() += 1;
            }
            for note in rustgis_render::layout::profiles_not_drawn(layout, &s.project.maps) {
                *profiles.entry(note).or_default() += 1;
            }
            // Each page is kept as vectors (its pictures compressed) as soon as it's drawn, within
            // a memory budget.
            if pdf {
                let (w, h) = (layout.width, layout.height);
                // Where its map frames show, for readers to locate and measure in: a GeoPDF (#1191).
                let geo = if georeference {
                    rustgis_render::layout::frame_viewports(layout, &s.project.maps, dpi)
                } else {
                    rustgis_render::layout::Georeferenced::default()
                };
                left_out.extend(geo.left_out.into_iter().map(|(id, n, why)| (page + 1, id, n, why)));
                by_corners.extend(geo.by_corners.into_iter().map(|(id, n)| (page + 1, id, n)));
                let (drawing, pictured) = rustgis_render::layout::render_drawing(layout, &mut s.project.maps, dpi, &info)?;
                if drawing.overflowed() {
                    pages_pictured.push(page + 1);
                    let layout = s.project.layouts.get(li).ok_or("no layout")?;
                    let img = rustgis_render::layout::render(layout, &mut s.project.maps, dpi, &info)?;
                    out.push(rustgis_render::pdf::Page::new(&img, w, h).with_viewports(geo.viewports));
                } else {
                    frames_pictured.extend(pictured);
                    out.push(rustgis_render::pdf::Page::drawing(drawing, w, h).with_viewports(geo.viewports));
                }
                held += out.last().map_or(0, rustgis_render::pdf::Page::len);
                if let Some((room, path)) = download
                    && held > room.bytes
                {
                    return Err(room.refusal(path));
                }
                if held > PDF_BUDGET {
                    return Err(format!(
                        "the PDF passed {} MB at page {}; export at a lower dpi, or fewer pages",
                        PDF_BUDGET >> 20,
                        page + 1
                    ));
                }
            } else {
                let img = rustgis_render::layout::render(layout, &mut s.project.maps, dpi, &info)?;
                png = Some(crate::cmd::exports::held_to(download, |limit| rustgis_render::png::within(&img, limit))?);
            }
            // Counted once the page is drawn: a layer read in place holds that page's rows.
            if let Some(layout) = s.project.layouts.get(li) {
                for table in rustgis_render::layout::tables_cut(layout, &s.project.maps, dpi) {
                    // As the first page that cuts it counts it; a lost sort field is every page's, and
                    // a layer read in place on any page is said.
                    match cut.get_mut(&table.id) {
                        Some(kept) => kept.merge(table),
                        None => {
                            cut.insert(table.id, table);
                        }
                    }
                }
            }
            // A cancelled export stops here, its layout put back below.
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        }
        Ok((out, png))
    };
    // Layers its frames drew without their cast shadows (read in place, too large for the
    // browser, no memory, still being worked out on the interface's thread): said, as the map's
    // export says them.
    // And the legends a fit drew that still don't fit, each once, whatever the page.
    // And what each chart drew, for its notices.
    let ((((result, said), unfitted), charts), credits) = rustgis_render::layout::cut_credits(|| {
        rustgis_render::layout::drawn_charts(|| rustgis_render::layout::unfitted_legends(|| rustgis_render::shadows_said(render_pages)))
    });
    if result.is_ok() {
        for w in crate::cmd::share::shadow_warnings("The layout", said) {
            s.say_warning(w);
        }
    }
    // Stepping through the series moved the frame; put the layout back however that went.
    if stepping && let Some(cur) = s.project.layouts.get_mut(li) {
        *cur = saved.clone();
    }
    let (pages, png) = result?;
    say_series_fits(s, &fits);
    if let Some(note) = rustgis_render::layout::clipped_text_notice(&saved, &clipped.into_iter().collect::<Vec<_>>()) {
        s.warn(note);
    }
    // A series' pages move its frame only: its elements' boxes are the same on every page, and
    // an anchored element is left out of the pages whose frame doesn't show its place.
    let mut off = rustgis_render::layout::elements_off_page(&saved);
    off.extend(anchored_off);
    say_off_page_elements(s, &off);
    say_anchored_hidden(s, &anchored_out);
    if let Some(note) = rustgis_render::layout::sections_notice(&gaps, pages.len()) {
        s.say_warning(note);
    }
    // A series' pages move its frame only: its pictures are the same on every page.
    say_pictures_not_drawn(s, &grey_pages, "");
    for note in rustgis_render::layout::profiles_notice(&profiles, pages.len()) {
        s.say_warning(note);
    }
    for (_, note) in colorbars {
        s.say_warning(note);
    }
    say_unfitted_legends(s, &unfitted);
    for note in rustgis_render::layout::table_notices(&cut.into_values().collect::<Vec<_>>()) {
        s.say_warning(note);
    }
    for note in chart_notice_lines(&saved, &charts) {
        say_chart_note(s, note);
    }
    if let Some(note) = rustgis_render::layout::credit_notice(&credits, false) {
        s.warn(note);
    }
    pictured_notices(s, &frames_pictured, &pages_pictured);
    for note in scale_notes {
        say_page_scale(s, Some(note));
    }
    georeference_notices(s, &left_out, &by_corners, pages.len());
    if !pdf {
        return png.ok_or_else(|| "nothing to draw".to_string());
    }
    // What the writer itself draws otherwise (a hatch too close to draw, filled): said as the
    // pages' drawing says it.
    let (written, said) = rustgis_render::shadows_said(|| {
        crate::cmd::exports::held_to(download, |limit| rustgis_render::pdf::write_with_within(&pages, &saved.name, options, limit))
    });
    let (bytes, outlined) = written?;
    for w in crate::cmd::share::shadow_warnings("The layout", said) {
        s.say_warning(w);
    }
    outlined_notice(s, &outlined);
    Ok(bytes)
}

/// Says the elements an export cuts at the page's edge or leaves out (#3389), in one counted
/// notice with `dropped.off-page`.
fn say_off_page_elements(s: &mut Session, off: &[rustgis_render::layout::OffPage]) {
    if let Some(note) = rustgis_render::layout::elements_off_page_notice(off) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedOffPage, note.into());
    }
}

/// Says the anchored elements an export leaves out because the place they follow is outside their
/// frame (#3925).
fn say_anchored_hidden(s: &mut Session, hidden: &[String]) {
    if let Some(note) = rustgis_render::layout::anchored_hidden_notice(hidden) {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedAnchored, note.into());
    }
}

/// Says that a page past the renderer's budget is drawn at a lower dpi than asked (#3463), as the
/// approximation it is: once, whatever the pages of a series.
fn say_page_scale(s: &mut Session, note: Option<String>) {
    if let Some(note) = note {
        s.notify_loss(rustgis_data::loss::LossCode::ApproximatedResolution, note.into());
    }
}

/// Says which faces a PDF set in outlines though its text was to be in fonts (#1815), with why:
/// their text is drawings, not text, in a vector editor. One notice, the faces counted.
pub(crate) fn outlined_notice(s: &mut Session, outlined: &[rustgis_render::pdf::Outlined]) {
    let n = outlined.len();
    if n == 0 {
        return;
    }
    let mut each: Vec<String> = outlined.iter().take(10).map(|o| format!("{} ({})", o.face, o.why)).collect();
    if n > 10 {
        each.push(format!("and {} more", n - 10));
    }
    s.warn(format!(
        "The PDF sets the text of {n} face{} as outlines, not as text a vector editor can edit: {}",
        if n == 1 { "" } else { "s" },
        each.join(", ")
    ));
}

/// Says which map frames a PDF doesn't georeference, with why, and which it georeferences by their
/// corners only (#1191): one notice for each, with a count. Each entry has the page (from 1) it
/// is on, of the `pages` exported. A frame is counted once however many pages of a series it is
/// on (by its id: two frames sharing a name are two), with the first page's reason, and named with
/// its pages when it is so on some of them only: a series moves each frame, which may cross the
/// 180° meridian on one page and not the next. Information, not warnings: nothing wrong is
/// written (a frame left out carries no coordinates, and one placed by its corners is checked to
/// within half a millimetre).
pub(crate) fn georeference_notices(
    s: &mut Session,
    left_out: &[(usize, u32, String, &'static str)],
    by_corners: &[(usize, u32, String)],
    pages: usize,
) {
    let listed = |items: Vec<String>| {
        let more = items.len().saturating_sub(10);
        let mut text = items.into_iter().take(10).collect::<Vec<_>>().join(", ");
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
        text
    };
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    // Each frame once, in the order first met: its name, the first page's reason and its pages.
    let frames = |entries: Vec<(usize, u32, &str, &'static str)>| {
        let mut frames: Vec<(u32, String, &'static str, Vec<usize>)> = Vec::new();
        for (page, id, name, why) in entries {
            match frames.iter_mut().find(|f| f.0 == id) {
                Some(f) if !f.3.contains(&page) => f.3.push(page),
                Some(_) => {}
                None => frames.push((id, name.to_string(), why, vec![page])),
            }
        }
        frames
    };
    // A frame's name, with its pages when it is so on some of the pages only.
    let named = |name: &str, on: &[usize]| {
        if pages < 2 || on.len() >= pages {
            return name.to_string();
        }
        let mut shown: Vec<String> = on.iter().map(usize::to_string).collect();
        let more = shown.len().saturating_sub(10);
        shown.truncate(10);
        let listed = match (shown.split_last(), more) {
            (Some((last, rest)), 0) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            (_, 0) => shown.join(", "),
            (_, more) => format!("{} and {more} more", shown.join(", ")),
        };
        format!("{name} on page{} {listed}", plural(on.len()))
    };
    let out: Vec<String> = frames(left_out.iter().map(|(p, id, n, why)| (*p, *id, n.as_str(), *why)).collect())
        .into_iter()
        .map(|(_, n, why, on)| format!("{}: {why}", named(&n, &on)))
        .collect();
    if !out.is_empty() {
        let n = out.len();
        s.notify(format!("The PDF doesn't georeference {n} map frame{} ({})", plural(n), listed(out)), false);
    }
    let corners: Vec<String> = frames(by_corners.iter().map(|(p, id, n)| (*p, *id, n.as_str(), "")).collect())
        .into_iter()
        .map(|(_, n, _, on)| named(&n, &on))
        .collect();
    if !corners.is_empty() {
        let n = corners.len();
        s.notify(
            format!(
                "The PDF georeferences {n} map frame{} by {} corners in longitude/latitude, as {} can't be written as WKT: on a 9 × 9 grid over each, it puts places within 0.5 mm of where they are drawn, not proven between them ({})",
                plural(n),
                if n == 1 { "its" } else { "their" },
                if n == 1 { "its coordinate system" } else { "their coordinate systems" },
                listed(corners)
            ),
            false,
        );
    }
}

/// Says which layout elements, map frames and surrounds (by name), and pages (by number) an export
/// draws as pictures because their
/// vectors would pass the size a page's content may come to: one notice for each, with a count.
pub(crate) fn pictured_notices(s: &mut Session, frames: &[(u32, String)], pages: &[usize]) {
    let mb = rustgis_render::vector::MAX_COST >> 20;
    // The first of a list, and how many more there are.
    let listed = |items: Vec<String>, most: usize| {
        let more = items.len().saturating_sub(most);
        let mut text = items.into_iter().take(most).collect::<Vec<_>>().join(", ");
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
        text
    };
    // Each element once (a frame on every page of a series is one frame), by its id and name: two
    // elements sharing a name are two.
    let mut elements: Vec<(u32, String)> = frames.to_vec();
    elements.sort_unstable();
    elements.dedup();
    let names: Vec<String> = elements.into_iter().map(|(_, name)| name).collect();
    if !names.is_empty() {
        let n = names.len();
        s.notify_loss(
            rustgis_data::loss::LossCode::ApproximatedPictured,
            format!(
                "The export draws {n} layout element{} as pictures, not vectors: their vectors would pass {mb} MB ({})",
                if n == 1 { "" } else { "s" },
                listed(names, 10)
            )
            .into(),
        );
    }
    if !pages.is_empty() {
        let n = pages.len();
        s.notify_loss(
            rustgis_data::loss::LossCode::ApproximatedPictured,
            format!(
                "The export draws {n} page{} as pictures, not vectors: their vectors would pass {mb} MB (page {})",
                if n == 1 { "" } else { "s" },
                listed(pages.iter().map(usize::to_string).collect(), 20)
            )
            .into(),
        );
    }
}

/// The keys `layout.export`'s `"pdf"` takes.
pub(in crate::cmd::layout) const PDF_KEYS: &[&str] = &["layers", "text"];

/// How `layout.export`'s `"pdf": {…}` asks a PDF to be written (#1815): with its layers unless
/// `"layers": false`, its text in its fonts unless `"text": "outlines"`. It is checked whatever
/// the export writes, a PNG or SVG too, so a script's mistake shows on its first run; a key it
/// doesn't know is refused, with the keys it takes.
pub(in crate::cmd::layout) fn pdf_options(p: &Value) -> Result<rustgis_render::pdf::Options, String> {
    use rustgis_render::pdf::Text;
    let mut options = rustgis_render::pdf::Options::default();
    let Some(pdf) = p.get("pdf").filter(|v| !v.is_null()) else { return Ok(options) };
    let Some(pdf) = pdf.as_object() else { return Err(r#"pdf is an object: {"layers": true|false, "text": "fonts"|"outlines"}"#.into()) };
    if let Some(key) = pdf.keys().find(|k| !PDF_KEYS.contains(&k.as_str())) {
        return Err(format!("pdf has no key \"{key}\": its keys are {}", PDF_KEYS.join(", ")));
    }
    match pdf.get("layers") {
        None | Some(Value::Null) => {}
        Some(Value::Bool(on)) => options.layers = *on,
        Some(_) => return Err("pdf.layers is true or false".into()),
    }
    options.text = match pdf.get("text") {
        None | Some(Value::Null) => Text::Fonts,
        Some(v) if v == "fonts" => Text::Fonts,
        Some(v) if v == "outlines" => Text::Outlines,
        Some(_) => return Err(r#"pdf.text is "fonts" or "outlines""#.into()),
    };
    Ok(options)
}

/// `layout.export`: a layout to a PNG, PDF or SVG. It draws a copy of the project, so the project
/// can change meanwhile (a map series steps through its pages on the copy); a cancelled export
/// stops at the next page, or its map's wait for tiles, and writes nothing.
pub(crate) fn export_work(s: &Session, p: &Value) -> Result<crate::cmd::exports::Work, String> {
    let path = ps(p, "path").ok_or("path is required")?.to_string();
    let li = index(s, p)?;
    let lower = path.to_ascii_lowercase();
    let (pdf, svg) = (lower.ends_with(".pdf"), lower.ends_with(".svg"));
    if !pdf && !svg && !lower.ends_with(".png") {
        return Err("export to a .png, .pdf or .svg file".into());
    }
    let (dpi, all, georeference) = (f(p, "dpi").unwrap_or(150.0), b(p, "allPages").unwrap_or(true), b(p, "georeference").unwrap_or(true));
    let options = pdf_options(p)?;
    series_layer(s, li)?;
    let mut project = s.project.clone();
    for m in &mut project.maps {
        m.detach_output();
    }
    let download = s.download_room()?;
    Ok(Box::new(move || {
        let mut copy = Session::new(project);
        let mut held = None;
        let written = (|| {
            let to = download.map(|room| (room, path.as_str()));
            let bytes = if svg {
                copy.on_pages(&[li], |copy| layout_svg(copy, li, dpi, to))?.into_bytes()
            } else {
                layout_bytes_for(&mut copy, li, pdf, dpi, all, georeference, options, to)?
            };
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let len = bytes.len();
            held = crate::cmd::exports::place(download.is_some(), &path, bytes)?;
            Ok(json!({"path": path, "bytes": len}))
        })();
        // What drawing it said (frames drawn as pictures, fonts it lacks), as the command says it
        // here.
        let wrote = crate::cmd::exports::drawn_on(&mut copy, written, path)?;
        Ok(crate::cmd::exports::Wrote { download: held, ..wrote })
    }))
}

/// The layout `li` as it is now (a map series at its current page) as SVG, kept as vectors with
/// pictures at `dpi`; a frame too large for vectors is a picture, and the export says so. Where
/// it is downloaded (`download`: its room and name), it is stopped as it passes the room. Its frames
/// show their map themes' layers when `s` is that of [`Session::on_pages`].
fn layout_svg(s: &mut Session, li: usize, dpi: f64, download: Option<(crate::cmd::exports::Room, &str)>) -> Result<String, String> {
    let dpi = if dpi.is_finite() { dpi.clamp(36.0, 600.0) } else { 150.0 };
    let current = s.project.layouts.get(li).ok_or("no layout")?.series.as_ref().map_or(0, |sr| sr.page);
    let series = series_info(s, li, current)?;
    let info = rustgis_render::layout::PageInfo {
        page: current + 1,
        pages: series.as_ref().map_or(1, |i| i.0),
        page_name: series.map(|i| i.1).unwrap_or_default(),
    };
    // Rendering borrows the current layout; it does not step or modify the series page.
    let layout = s.project.layouts.get(li).ok_or("no layout")?;
    let clipped = rustgis_render::layout::export_clipping(layout, &s.project.maps, dpi, &info)?;
    let note = rustgis_render::layout::clipped_text_notice(layout, &clipped);
    let off = rustgis_render::layout::elements_off_page_placed(layout, &s.project.maps);
    let hidden = rustgis_render::layout::anchored_hidden(layout, &s.project.maps);
    let scale = rustgis_render::layout::page_scale_notice(&rustgis_render::layout::anchored_page(layout, &s.project.maps), dpi, "SVG");
    let gaps = rustgis_render::layout::sections_not_drawn(layout, &s.project.maps).into_iter().map(|g| (g, 1)).collect();
    let grey = rustgis_render::layout::pictures_not_drawn(layout, &s.project.maps);
    let profiles: ProfileNotes = rustgis_render::layout::profiles_not_drawn(layout, &s.project.maps).into_iter().map(|n| (n, 1)).collect();
    let colorbars = rustgis_render::layout::colorbars_said(layout, &s.project.maps);
    let ((((drawn, said), unfitted), charts), credits) = rustgis_render::layout::cut_credits(|| {
        rustgis_render::layout::drawn_charts(|| {
            rustgis_render::layout::unfitted_legends(|| {
                rustgis_render::shadows_said(|| {
                    crate::cmd::exports::held_to(download, |limit| {
                        rustgis_render::svg::layout_svg_within(layout, &mut s.project.maps, dpi, &info, limit)
                    })
                })
            })
        })
    });
    let (text, pictured) = drawn?;
    let chart_notes = chart_notice_lines(layout, &charts);
    // After drawing, as the other exports count.
    let cut = rustgis_render::layout::tables_cut(layout, &s.project.maps, dpi);
    for note in crate::cmd::share::shadow_warnings("The layout", said) {
        s.say_warning(note);
    }
    for note in [note.map(Into::into), rustgis_render::layout::sections_notice(&gaps, 1)].into_iter().flatten() {
        s.say_warning(note);
    }
    say_off_page_elements(s, &off);
    say_anchored_hidden(s, &hidden);
    say_pictures_not_drawn(s, &grey, "");
    for note in rustgis_render::layout::profiles_notice(&profiles, 1) {
        s.say_warning(note);
    }
    for (_, note) in colorbars {
        s.say_warning(note);
    }
    say_unfitted_legends(s, &unfitted);
    for note in rustgis_render::layout::table_notices(&cut) {
        s.say_warning(note);
    }
    for note in chart_notes {
        say_chart_note(s, note);
    }
    if let Some(note) = rustgis_render::layout::credit_notice(&credits, false) {
        s.warn(note);
    }
    pictured_notices(s, &pictured, &[]);
    say_page_scale(s, scale);
    Ok(text)
}
