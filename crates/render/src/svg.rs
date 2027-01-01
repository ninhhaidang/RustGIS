//! A layout as SVG: the page in millimetres, each element in a group of its own, named after it.
//! Text, rectangles, ellipses and lines are SVG text and shapes, placed and styled as
//! [`crate::layout::render`] draws them. Map frames and the surrounds are recorded as the PDF
//! records them ([`crate::layout::render_drawing`]) and written as SVG ([`vectors`]): paths,
//! glyph outlines, gradients and groups, with what is pixels by nature (rasters, tiles, a tilted
//! or globe frame) as pictures in them. A frame whose vectors would pass the budget is a picture
//! of that element alone, in its place.

mod vectors;

use std::fmt::Write as _;

use rustgis_data::capped::Limit;
use rustgis_map::layout::{ElementKind, FontFamily, Layout, LineHead, PT_PER_MM, TextAlign, TextFill, frame_camera};
use rustgis_map::{Map, Rgba};

use crate::layout::{Line, MAX_PIXELS, PageInfo, expand, page_geometry, record_element, render_element};

/// Writes `layout` as an SVG document, pictures drawn at `dpi`, and the elements (id and name)
/// drawn as pictures because their vectors would pass the budget. Refuses a source changed during drawing.
pub fn layout_svg(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo) -> Result<(String, Vec<(u32, String)>), String> {
    layout_svg_within(layout, maps, dpi, info, &Limit::none())
}

/// [`layout_svg`] for a document held to `limit`, such as a download: what is made of it is held
/// to that as it is made, element by element, and it is stopped as it passes it, which the limit
/// then says ([`Limit::passed`]).
pub fn layout_svg_within(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
    limit: &Limit,
) -> Result<(String, Vec<(u32, String)>), String> {
    let _budget = crate::layout::legend_budget();
    let placed = crate::layout::with_anchors(layout, maps);
    let layout = placed.as_ref().unwrap_or(layout);
    let revisions = crate::layout::archive_revisions(layout, maps);
    let mut source_error = None;
    let result = layout_svg_inner(layout, maps, dpi, info, limit, &mut source_error);
    crate::layout::finish_legends()?;
    // A document stopped by its limit fails for that, not for being a page that couldn't be drawn.
    if limit.passed() {
        return Err(format!("the file passes the {} bytes it may come to", limit.most()));
    }
    revisions.finish_revision(
        crate::layout::archive_revisions(layout, maps),
        result,
        source_error.as_deref().unwrap_or("could not draw the page; check its map sources and export size"),
    )
}

fn layout_svg_inner(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
    limit: &Limit,
    source_error: &mut Option<String>,
) -> Option<(String, Vec<(u32, String)>)> {
    let mut defs = vectors::Defs::default();
    defs.limit = Some(limit);
    let mut pictured = Vec::new();
    let mut body = elements(layout, maps, dpi, info, &mut defs, &mut pictured, source_error)?;
    let (pw, ph) = (layout.width, layout.height);
    // The head (with the defs the body refers to) goes in front of the body in place: a large
    // export's pictures are never held twice.
    let mut s = String::new();
    let _ = write!(
        s,
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?>"#,
            "\n",
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" "#,
            r#"xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" "#,
            r#"width="{w}mm" height="{h}mm" viewBox="0 0 {w} {h}">"#,
            "\n",
        ),
        w = num(pw),
        h = num(ph)
    );
    if !defs.text.is_empty() {
        let _ = write!(s, "<defs>\n{}</defs>\n", defs.text);
    }
    // The page's colour (#2855), white unless given; its channels alone, opaque as the PNG's.
    let paper = layout.paper.map_or_else(|| "#ffffff".to_string(), |c| format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()));
    let _ = writeln!(s, r##"<rect width="{}" height="{}" fill="{paper}"/>"##, num(pw), num(ph));
    let end = "</svg>\n";
    limit.fits(s.len().saturating_add(body.len()).saturating_add(end.len())).ok()?;
    body.insert_str(0, &s);
    body.push_str(end);
    Some((body, pictured))
}

/// Each visible element of `layout` as an SVG group (see the module), what they refer to added to
/// `defs`; `None` when one can't be drawn.
fn elements(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
    defs: &mut vectors::Defs,
    pictured: &mut Vec<(u32, String)>,
    source_error: &mut Option<String>,
) -> Option<String> {
    let ppp = page_geometry(layout, dpi).2 / PT_PER_MM;
    let env = crate::layout::drawing_series_env(layout, maps, source_error)?;
    let mut s = String::new();
    // The elements drawn as pictures (past the budget): their places, filled in at the end at
    // the resolution they share.
    let mut as_pictures: Vec<u32> = Vec::new();
    // What the elements kept as vectors come to: held to one page's budget, as a PDF page is.
    let mut written = 0usize;
    for e in layout.elements.iter().filter(|e| e.visible) {
        // Stopped here, before the next element is drawn, once the document has passed its limit.
        defs.fits(s.len())?;
        let _ = writeln!(s, r#"<g id="element-{}" inkscape:label="{}" inkscape:groupmode="layer">"#, e.id, esc(&e.name));
        // Its soft shadow first (#3458), under its background and itself: a picture, worked out
        // at the page's resolution up to 300 dpi, as a PDF page keeps it.
        shadow(&mut s, (layout, &*maps), e, dpi, defs)?;
        // Its background next, as a shape of its own (#2257): the content drawn as a picture
        // below leaves it out (`draw_page` draws backgrounds only on the whole page).
        background(&mut s, (layout, &*maps), e, ppp * PT_PER_MM);
        let (x, y, w, h) = (e.x, e.y, e.w, e.h);
        // Turned about its box's centre: what is written below, or its picture, is upright. A
        // text writes its own turn.
        let turned = crate::layout::turn_of(e);
        if let Some(degrees) = turned {
            let _ = writeln!(s, r#"<g transform="rotate({} {} {})">"#, num(degrees), num(x + w / 2.0), num(y + h / 2.0));
        }
        match &e.kind {
            ElementKind::Text {
                text: t,
                size,
                color,
                bold,
                italic,
                align,
                justify,
                letter_spacing,
                font,
                font_name,
                rotation,
                wrap,
                valign,
                line_spacing,
                case,
                halo,
                outline,
                fill,
                markup,
                literal,
                flow_polygon,
            } => {
                let first = layout.first_frame().and_then(|id| layout.element(id)).and_then(|f| match &f.kind {
                    ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } => {
                        let m = maps.iter().find(|m| m.is_called(map))?;
                        Some((m, frame_camera(m, *center, *scale, *bearing, *pitch)))
                    }
                    _ => None,
                });
                let style = crate::layout::text_style(*bold, *italic, *font, font_name.as_deref(), *align, *letter_spacing)
                    .with_block(*valign, *line_spacing)
                    .justified(*justify);
                // Its marks read (#5198), its tokens filled in, then its case, then, wrapped, the
                // lines the page breaks it into (#2346), each its own line, and those it spreads
                // ([`crate::layout::drawn_text`]).
                let filled = |t: &str| if *literal { t.to_string() } else { expand(t, layout, info, first) };
                let drawn = crate::layout::drawn_text(t, *markup, filled, *case, *wrap && flow_polygon.is_none(), w, *size, style);
                let plan = crate::layout::polygon_flow::compose(drawn, e, *size, style);
                let style = plan.style;
                let centre = (x + w / 2., y + h / 2.);
                // Apply opacity once to the combined halo. Hold the foreground
                // until all the fragments behind it have been written.
                let mut foreground = String::new();
                let mut coat = None;
                for (index, piece) in plan.pieces.iter().enumerate() {
                    let (dx, dy, piece_width, piece_height) = piece.rect;
                    let (x, y) = (x + dx, y + dy);
                    let words = piece.drawn.words();
                    // As the page draws it: the size in points, the block at the top, middle or bottom
                    // of the box (from the top when taller than it), lines 1.25 em times the line
                    // spacing apart, the first line centred 0.6 of the size below the block's top, lines
                    // past the frame left out. A line's size is its largest part's, and its baseline is
                    // as far from the others' as on the page, where it is further under a larger line's
                    // middle. With a part in another size, each is where the page has it, so a line
                    // much smaller than its text isn't drawn over its box.
                    let em = size.clamp(2.0, 400.0) * 1.33 / PT_PER_MM;
                    let ls = f64::from(style.line_spacing);
                    let under = em * f64::from(crate::text::styled_base(1.0, style.face));
                    let top = y + crate::layout::text_shift(style.valign, piece_height, em, words, ls);
                    let (anchor, tx) = match style.align {
                        TextAlign::Left => ("start", x),
                        TextAlign::Center => ("middle", x + piece_width / 2.0),
                        TextAlign::Right => ("end", x + piece_width),
                    };
                    // A spread line (#5198) a word at a time, each where the page draws it, so it stays
                    // text with its spaces: `None` for a line drawn whole.
                    let lines: Vec<(f64, Line, Option<Vec<(Line, f64)>>)> = words
                        .lines()
                        .take(200)
                        .scan(0.0, |above, l| {
                            let tall = f64::from(l.0.scale());
                            let ly = top + em * (0.6 * tall + 1.25 * ls * *above);
                            *above += tall;
                            // Fit by the line's centre, as the page does; SVG's `y` is its
                            // baseline, so add the face's baseline offset once after that check.
                            (ly <= y + piece_height + em * tall).then_some((ly + under * tall, l))
                        })
                        .map(|(ly, (l, spread))| {
                            let pieces = spread.then(|| crate::layout::spread_pieces_mm(l, piece_width, *size, style)).flatten();
                            (ly, l, pieces)
                        })
                        .collect();
                    // A named family first (#762), quoted as CSS has it (its own backslashes and
                    // quotes escaped), then the generic one, for a viewer without it.
                    let generic = if *font == FontFamily::Serif { "serif" } else { "sans-serif" };
                    let family = match font_name {
                        Some(n) => format!("'{}', {generic}", n.replace('\\', "\\\\").replace('\'', "\\'")),
                        None => generic.to_string(),
                    };
                    // A line's text: each part a mark draws in a look of its own (#5198) in a
                    // `<tspan>`, its colour painted by `own`.
                    let marked = |line: Line, own: &dyn Fn(Rgba) -> String| {
                        let mut out = String::new();
                        for (part, look) in line.parts() {
                            let mut attrs = String::new();
                            if look.bold && !*bold {
                                attrs.push_str(r#" font-weight="bold""#);
                            }
                            if look.italic && !*italic {
                                attrs.push_str(r#" font-style="italic""#);
                            }
                            let scale = line.scale_of(look);
                            if scale != 1.0 {
                                let _ = write!(attrs, r#" font-size="{}""#, num(em * f64::from(scale)));
                            }
                            attrs.push_str(&look.color.map(own).unwrap_or_default());
                            let _ = match attrs.as_str() {
                                "" => write!(out, "{}", esc(part)),
                                attrs => write!(out, "<tspan{attrs}>{}</tspan>", esc(part)),
                            };
                        }
                        out
                    };
                    // The `<text>` painted by `paint_attrs`: itself, and under it the copy its halo is.
                    let element = |s: &mut String, paint_attrs: &str, own: &dyn Fn(Rgba) -> String| {
                        let _ = write!(
                            s,
                            r#"<text x="{}" y="{}" font-family="{}" font-size="{}" font-weight="{}" font-style="{}" text-anchor="{anchor}" letter-spacing="{}"{paint_attrs} xml:space="preserve""#,
                            num(tx),
                            num(lines.first().map_or(top + em * 0.6, |l| l.0)),
                            esc(&family),
                            num(em),
                            if *bold { "bold" } else { "normal" },
                            if *italic { "italic" } else { "normal" },
                            num(*letter_spacing * 1.33 / PT_PER_MM),
                        );
                        // Turned about the box's centre: clockwise, as SVG's `rotate` turns on a page
                        // whose y runs down.
                        if *rotation != 0.0 {
                            let _ = write!(s, r#" transform="rotate({} {} {})""#, num(*rotation), num(centre.0), num(centre.1));
                        }
                        s.push('>');
                        match lines.as_slice() {
                            [(_, only, None)] => s.push_str(&marked(*only, own)),
                            many => {
                                for (ly, l, pieces) in many {
                                    match pieces {
                                        Some(pieces) => {
                                            for (k, (piece, pen)) in pieces.iter().enumerate() {
                                                let down = if k == 0 { format!(r#" y="{}""#, num(*ly)) } else { String::new() };
                                                let _ = write!(s, r#"<tspan x="{}"{down}>{}</tspan>"#, num(x + pen), marked(*piece, own));
                                            }
                                        }
                                        None => {
                                            let _ = write!(s, r#"<tspan x="{}" y="{}">{}</tspan>"#, num(tx), num(*ly), marked(*l, own));
                                        }
                                    }
                                }
                            }
                        }
                        s.push_str("</text>\n");
                    };
                    // Its halo, as a PDF page keeps it (#1815): the text again under itself, filled and
                    // stroked in the halo's colour, in one coat at its alpha, and not read twice.
                    if index == 0 {
                        // A single box can have lines below it. Only drawn lines
                        // supply the automatic halo colour.
                        let ink = if plan.pieces.len() == 1 {
                            let owns = lines.iter().flat_map(|(_, line, _)| line.parts().map(|(_, look)| look.color));
                            crate::layout::halo_ink(*color, owns)
                        } else {
                            let owns = plan
                                .pieces
                                .iter()
                                .flat_map(|p| p.drawn.words().lines())
                                .flat_map(|(line, _)| line.parts().map(|(_, look)| look.color));
                            crate::layout::halo_ink(*color, owns)
                        };
                        coat = halo.drawn(ink);
                        if let Some((ink, _)) = coat {
                            let _ = writeln!(s, r#"<g aria-hidden="true" opacity="{}">"#, num(f64::from(ink.a()) / 255.0));
                        }
                    }
                    if let Some((behind, width)) = coat {
                        let opaque = behind.with_alpha(255);
                        let reach = f64::from(crate::text::halo_reach(width as f32)) * 1.33 / PT_PER_MM;
                        let haloed = format!("{}{}", paint("fill", opaque), paint("stroke", opaque));
                        // A part in a clear colour takes none, as a clear text doesn't.
                        let own = |c: Rgba| match c.a() {
                            0 => r#" fill="none" stroke="none""#.to_string(),
                            // Said where the text itself, clear, takes none.
                            _ if color.a() == 0 => haloed.clone(),
                            _ => String::new(),
                        };
                        let stroked = format!(
                            r#"{} stroke-width="{}" stroke-linejoin="round""#,
                            if color.a() == 0 { own(*color) } else { haloed.clone() },
                            num(2.0 * reach)
                        );
                        element(&mut s, &stroked, &own);
                    }
                    let front = if coat.is_some() { &mut foreground } else { &mut s };
                    // Its outline (#3459): the text's own stroke, over its fill or alone, as a PDF writes
                    // it, its width in points as the size is. Hatched letters are filled with a
                    // pattern of lines in the text's colour, at its angle, spacing and width.
                    // A pattern for each colour the letters are hatched in: the text's, then its marks'.
                    let mut inks = vec![*color];
                    for (_, line, _) in &lines {
                        for c in line.parts().filter_map(|(_, look)| look.color) {
                            if !inks.contains(&c) {
                                inks.push(c);
                            }
                        }
                    }
                    let key = if index == 0 { e.id.to_string() } else { format!("{}-flow-{index}", e.id) };
                    let pattern = |c: Rgba| match inks.iter().position(|i| *i == c) {
                        None | Some(0) => format!("hatch-{key}"),
                        Some(n) => format!("hatch-{key}-{n}"),
                    };
                    let mut painted = match fill.kept() {
                        TextFill::Hatch(hatch) => {
                            let (spacing, width) = hatch.drawn(*size);
                            let mm = |pt: f64| pt * 1.33 / PT_PER_MM;
                            let (spacing, width) = (mm(spacing), mm(width));
                            // A band `width` tall in each tile `spacing` tall, turned to the angle
                            // (counter-clockwise, as SVG's `rotate` turns clockwise on a page whose y runs
                            // down).
                            for ink in &inks {
                                let _ = writeln!(
                                    front,
                                    r#"<defs><pattern id="{}" patternUnits="userSpaceOnUse" width="{}" height="{}" patternTransform="rotate({})"><rect y="{}" width="{}" height="{}"{}/></pattern></defs>"#,
                                    pattern(*ink),
                                    num(spacing),
                                    num(spacing),
                                    num(-hatch.angle),
                                    num((spacing - width) / 2.0),
                                    num(spacing),
                                    num(width),
                                    paint("fill", *ink)
                                );
                            }
                            format!(r#" fill="url(#{})""#, pattern(*color))
                        }
                        TextFill::None if outline.is_some() => r#" fill="none""#.to_string(),
                        _ => paint("fill", *color),
                    };
                    if let Some(o) = outline.map(|o| o.in_range()) {
                        let _ = write!(
                            painted,
                            r#"{} stroke-width="{}" stroke-linejoin="round""#,
                            paint("stroke", o.color),
                            num(o.width * 1.33 / PT_PER_MM)
                        );
                    }
                    // A part's own colour fills it as the text's fills the rest.
                    element(front, &painted, &|c| match fill.kept() {
                        TextFill::Hatch(_) => format!(r#" fill="url(#{})""#, pattern(c)),
                        TextFill::None if outline.is_some() => String::new(),
                        // An opaque one says so in a see-through text, whose opacity it would take.
                        _ if c.a() == 255 && color.a() < 255 => format!(r#"{} fill-opacity="1""#, paint("fill", c)),
                        _ => paint("fill", c),
                    });
                }
                if coat.is_some() {
                    s.push_str("</g>\n");
                    s.push_str(&foreground);
                }
            }
            ElementKind::Rectangle { fill, outline, width, radius, dash } => {
                let rx = radius.min(w.min(h) / 2.0).max(0.0);
                let _ = writeln!(
                    s,
                    r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}"{}{}/>"#,
                    num(x),
                    num(y),
                    num(w),
                    num(h),
                    num(rx),
                    paint("fill", *fill),
                    stroke(*outline, *width, dash.as_ref())
                );
            }
            ElementKind::Ellipse { fill, outline, width, dash } => {
                let _ = writeln!(
                    s,
                    r#"<ellipse cx="{}" cy="{}" rx="{}" ry="{}"{}{}/>"#,
                    num(x + w / 2.0),
                    num(y + h / 2.0),
                    num(w / 2.0),
                    num(h / 2.0),
                    paint("fill", *fill),
                    stroke(*outline, *width, dash.as_ref())
                );
            }
            ElementKind::Line { color, width, head, dash, points, .. } if !points.is_empty() => {
                curve(&mut s, (points, (x, y, w, h)), (*color, *width, dash.as_ref()), *head, ppp)
            }
            ElementKind::Line { color, width, dir, head, dash, .. } => {
                line(&mut s, dir.ends((x, y, w, h)), (*color, *width, dash.as_ref()), *head, ppp)
            }
            _ => {
                // Recorded at the export's dpi and written as vectors, placed by its pixel
                // bounds; past the budget (its own, or the page's with the elements before it), a
                // picture of it at the pictures' resolution.
                let mut frames = Vec::new();
                if let Some((drawing, [ix, iy, ..], k)) = record_element(layout, e.id, maps, dpi, (info, &env), &mut frames, source_error)?
                {
                    let total = written.saturating_add(drawing.cost());
                    if !drawing.overflowed() && total <= crate::vector::max_cost() {
                        written = total;
                        pictured.append(&mut frames);
                        let _ =
                            writeln!(s, r#"<g transform="translate({} {}) scale({})">"#, num(ix), num(iy), vectors::fine((1.0 / k) as f32));
                        let (_, _, items) = drawing.finish();
                        vectors::items(&mut s, defs, &items)?;
                        s.push_str("</g>\n");
                        if turned.is_some() {
                            s.push_str("</g>\n");
                        }
                        background_over(&mut s, (layout, &*maps), e, ppp * PT_PER_MM);
                        s.push_str("</g>\n");
                        continue;
                    }
                    pictured.push((e.id, e.name.clone()));
                }
                let place = picture_place(e.id);
                defs.places += place.len();
                s.push_str(&place);
                as_pictures.push(e.id);
            }
        }
        if turned.is_some() {
            s.push_str("</g>\n");
        }
        background_over(&mut s, (layout, &*maps), e, ppp * PT_PER_MM);
        s.push_str("</g>\n");
    }
    defs.fits(s.len())?;
    // The pictures, at the resolution only they share (the elements kept as vectors take none).
    let picture_dpi = picture_dpi(layout, dpi, |e| as_pictures.contains(&e.id));
    for id in as_pictures {
        let mut image_tag = String::new();
        if let Some((image, [ix, iy, iw, ih])) = render_element(layout, id, maps, picture_dpi, (info, &env), source_error)? {
            let png = defs.picture_base64(&image, s.len())?;
            let _ = writeln!(
                image_tag,
                r#"<image x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none" xlink:href="data:image/png;base64,{}"/>"#,
                num(ix),
                num(iy),
                num(iw),
                num(ih),
                png
            );
        }
        let place = picture_place(id);
        if let Some(at) = s.find(&place) {
            s.replace_range(at..at + place.len(), &image_tag);
            defs.places = defs.places.saturating_sub(place.len());
        }
        defs.fits(s.len())?;
    }
    Some(s)
}

/// Where element `id`'s picture goes until it is drawn: a mark no SVG text holds (text is
/// escaped, which drops control characters).
fn picture_place(id: u32) -> String {
    format!("\u{0}picture-{id}\u{0}")
}

/// Whether an element is drawn as an SVG element of its own (text and shapes), not recorded.
#[cfg(test)]
fn written_as_svg(e: &rustgis_map::layout::Element) -> bool {
    matches!(e.kind, ElementKind::Text { .. } | ElementKind::Rectangle { .. } | ElementKind::Ellipse { .. } | ElementKind::Line { .. })
}

/// The resolution the pictures of the elements `drawn` (as pictures) are drawn at: `dpi`, unless
/// together they would take more than twice the pixels of the page (surrounds usually sit on a map
/// frame), in which case all of them are drawn at the resolution that fits, so many large frames
/// don't grow the SVG without bound.
pub(crate) fn picture_dpi(layout: &Layout, dpi: f64, drawn: impl Fn(&rustgis_map::layout::Element) -> bool) -> f64 {
    let on_page = |start: f64, len: f64, page: f64| ((start + len).min(page) - start.max(0.0)).max(0.0);
    let area: f64 = layout
        .elements
        .iter()
        .filter(|e| e.visible && drawn(e))
        .map(|e| match crate::layout::turn_of(e) {
            // A turned element on the page is drawn whole (`render_element`); one off it, not at all.
            Some(_) if crate::layout::inks_page(layout, e) => e.w * e.h,
            Some(_) => 0.0,
            None => on_page(e.x, e.w, layout.width) * on_page(e.y, e.h, layout.height),
        })
        .sum();
    let k = page_geometry(layout, dpi).2;
    let fit = (2.0 * MAX_PIXELS / (area * k * k)).sqrt();
    if fit < 1.0 { k * fit / PT_PER_MM * 96.0 } else { dpi }
}

/// A line element as the page draws it: a shaft and a filled triangle for each head, in millimetres.
fn line(
    s: &mut String,
    [(x0, y0), (x1, y1)]: [(f64, f64); 2],
    (color, width, dash): (rustgis_map::Rgba, f64, Option<&rustgis_map::symbology::Dash>),
    head: LineHead,
    ppp: f64,
) {
    let w = (width / PT_PER_MM).max(0.5 / (ppp * PT_PER_MM));
    let (at_start, at_end) = (matches!(head, LineHead::Start | LineHead::Both), matches!(head, LineHead::End | LineHead::Both));
    let len = (x1 - x0).hypot(y1 - y0);
    let heads = f64::from(u8::from(at_start) + u8::from(at_end));
    let head_len = if heads == 0.0 || len <= 0.0 { 0.0 } else { ((6.0 + 2.5 * width) / PT_PER_MM).min(len * 0.4 / heads) };
    let (ux, uy) = if len > 0.0 { ((x1 - x0) / len, (y1 - y0) / len) } else { (1.0, 0.0) };
    let inset = head_len * 0.8;
    let (sx, sy) = if at_start { (x0 + ux * inset, y0 + uy * inset) } else { (x0, y0) };
    let (ex, ey) = if at_end { (x1 - ux * inset, y1 - uy * inset) } else { (x1, y1) };
    let _ =
        writeln!(s, r#"<path d="M{} {}L{} {}" fill="none"{}/>"#, num(sx), num(sy), num(ex), num(ey), stroke(color, w * PT_PER_MM, dash));
    let half = (head_len * 0.45).max(w);
    for (tip, way) in [(at_start, (x0, y0), (-ux, -uy)), (at_end, (x1, y1), (ux, uy))].into_iter().filter(|h| h.0).map(|h| (h.1, h.2)) {
        arrow_head(s, tip, way, (head_len, half), color);
    }
}

/// A line element curved through points in its box (#5199), as the page draws it, in millimetres.
fn curve(
    s: &mut String,
    (points, r): (&[(f64, f64)], (f64, f64, f64, f64)),
    (color, width, dash): (rustgis_map::Rgba, f64, Option<&rustgis_map::symbology::Dash>),
    head: LineHead,
    ppp: f64,
) {
    let w = (width / PT_PER_MM).max(0.5 / (ppp * PT_PER_MM));
    let c = rustgis_map::layout::curve_drawn(points, r, 1.0, width, head);
    let along: Vec<String> = c.shaft.iter().map(|(x, y)| format!("{} {}", num(*x), num(*y))).collect();
    let stroke = stroke(color, w * PT_PER_MM, dash);
    let _ = writeln!(s, r#"<path d="M{}" fill="none" stroke-linejoin="round"{stroke}/>"#, along.join("L"));
    for (tip, way) in c.heads {
        arrow_head(s, tip, way, (c.head_len, (c.head_len * 0.45).max(w)), color);
    }
}

/// An arrow's head: a filled triangle, its tip at `(tx, ty)` and pointing along `(dx, dy)`, `length`
/// long and `half` wide on either side.
fn arrow_head(s: &mut String, (tx, ty): (f64, f64), (dx, dy): (f64, f64), (length, half): (f64, f64), color: rustgis_map::Rgba) {
    let (bx, by) = (tx - dx * length, ty - dy * length);
    let _ = writeln!(
        s,
        r#"<path d="M{} {}L{} {}L{} {}Z"{}/>"#,
        num(tx),
        num(ty),
        num(bx - dy * half),
        num(by + dx * half),
        num(bx + dy * half),
        num(by - dx * half),
        paint("fill", color)
    );
}

/// ` stroke="…" stroke-width="…"` for an outline `width` points wide, with its
/// `stroke-dasharray` when `dash` gives one, or `stroke="none"`.
fn stroke(color: rustgis_map::Rgba, width: f64, dash: Option<&rustgis_map::symbology::Dash>) -> String {
    if width > 0.0 {
        let mut out = format!(r#"{} stroke-width="{}""#, paint("stroke", color), num(width / PT_PER_MM));
        // The pattern in points, as the page's millimetres; SVG repeats an odd one as the page does.
        if let Some(d) = dash {
            let steps: Vec<String> = d.steps().iter().map(|v| num(f64::from(*v) / PT_PER_MM)).collect();
            let _ = write!(out, r#" stroke-dasharray="{}""#, steps.join(" "));
        }
        out
    } else {
        r#" stroke="none""#.into()
    }
}

/// An element's soft shadow (#3458) as an `<image>` on the page, in millimetres: the picture
/// [`crate::layout::element_shadow`] casts, turned with a turned element, worked out at the page's
/// resolution at `dpi`, up to [`crate::layout::SHADOW_RECORDED_K`]. Nothing when it has none; past
/// what memory allows it is left out, and that is said. `None` once the document passes its limit.
fn shadow(
    s: &mut String,
    (layout, maps): (&Layout, &[Map]),
    e: &rustgis_map::layout::Element,
    dpi: f64,
    defs: &vectors::Defs,
) -> Option<()> {
    if !e.shadow.is_some_and(|_| e.casts_shadow()) {
        return Some(());
    }
    let (w, h, k) = page_geometry(layout, dpi);
    let sk = k.min(crate::layout::SHADOW_RECORDED_K);
    let page = tiny_skia::IntRect::from_xywh(0, 0, w, h)?;
    match crate::layout::element_shadow((layout, maps), e, sk, (page, k)) {
        crate::shadow::Cast::Shadow { pixmap, x, y } => {
            let png = defs.picture_base64(&pixmap, s.len())?;
            let _ = writeln!(
                s,
                r#"<image x="{}" y="{}" width="{}" height="{}" preserveAspectRatio="none" xlink:href="data:image/png;base64,{}"/>"#,
                num(f64::from(x) / sk),
                num(f64::from(y) / sk),
                num(f64::from(pixmap.width()) / sk),
                num(f64::from(pixmap.height()) / sk),
                png
            );
        }
        crate::shadow::Cast::Nothing => {}
        crate::shadow::Cast::NoMemory => {
            let name = if e.name.trim().is_empty() { e.kind.code() } else { &e.name };
            crate::approximations::element_shadow_left_out(format!("layout {:?}, {name} ({})", layout.name, e.id));
        }
    }
    Some(())
}

/// An element's background (#2257) as a `<rect>`: its box grown by the padding, its corners
/// rounded as the page rounds them (at most half the shorter side), turned with a turned text.
/// A scale bar's follows what it draws, measured at `k` pixels a millimetre as the page draws it
/// ([`crate::layout::drawn_background_box`]).
/// A picture cut to a shape (#5200) has its background along its shape, as the page draws it
/// ([`crate::layout::picture_background_shape`]): its fill here, under the image, and its outline
/// over the image ([`background_over`]).
fn background(s: &mut String, (layout, maps): (&Layout, &[Map]), e: &rustgis_map::layout::Element, k: f64) {
    let Some(b) = e.background else { return };
    let (x, y, w, h) = crate::layout::drawn_background_box(layout, maps, e, k);
    if let Some(shape) = picture_background_tag(e, (x, y, w, h)) {
        let _ = write!(s, r#"{shape}{} stroke="none""#, paint("fill", b.fill));
        turned_shape(s, e);
        return;
    }
    let _ = write!(
        s,
        r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}"{}{}"#,
        num(x),
        num(y),
        num(w),
        num(h),
        num(b.radius.min(w.min(h) / 2.0).max(0.0)),
        paint("fill", b.fill),
        stroke(b.outline, b.width, None)
    );
    turned_shape(s, e);
}

/// The outline of the background of a picture cut to a shape (#5200), along its shape over the
/// image; nothing for any other element, or without an outline.
fn background_over(s: &mut String, (layout, maps): (&Layout, &[Map]), e: &rustgis_map::layout::Element, k: f64) {
    let Some(b) = e.background.filter(|b| b.width > 0.0) else { return };
    let (x, y, w, h) = crate::layout::drawn_background_box(layout, maps, e, k);
    if let Some(shape) = picture_background_tag(e, (x, y, w, h)) {
        let _ = write!(s, r#"{shape} fill="none"{}"#, stroke(b.outline, b.width, None));
        turned_shape(s, e);
    }
}

/// The start of the SVG shape a picture cut to a shape (#5200) gives its background, whose box
/// grown by its padding is (`x`, `y`, `w`, `h`), in millimetres: its clip grown by the padding;
/// none for any other element.
fn picture_background_tag(e: &rustgis_map::layout::Element, (x, y, w, h): (f64, f64, f64, f64)) -> Option<String> {
    use rustgis_map::layout::PictureClip;
    let (clip, radius) = e.kind.picture_clip()?;
    let (cx, cy) = (num(x + w / 2.0), num(y + h / 2.0));
    Some(match clip {
        PictureClip::Rectangle => return None,
        PictureClip::Circle => format!(r#"<ellipse cx="{cx}" cy="{cy}" rx="{0}" ry="{0}""#, num(w.min(h) / 2.0)),
        PictureClip::Ellipse => format!(r#"<ellipse cx="{cx}" cy="{cy}" rx="{}" ry="{}""#, num(w / 2.0), num(h / 2.0)),
        PictureClip::Rounded => {
            let rx = crate::layout::picture_background_corner(e, radius).min(w.min(h) / 2.0).max(0.0);
            format!(r#"<rect x="{}" y="{}" width="{}" height="{}" rx="{}""#, num(x), num(y), num(w), num(h), num(rx))
        }
    })
}

/// Ends a background's shape, turned with its element.
fn turned_shape(s: &mut String, e: &rustgis_map::layout::Element) {
    if e.rotation() != 0.0 {
        let _ = write!(s, r#" transform="rotate({} {} {})""#, num(e.rotation()), num(e.x + e.w / 2.0), num(e.y + e.h / 2.0));
    }
    s.push_str("/>\n");
}

/// ` fill="#rrggbb"` (or stroke), with its opacity when it isn't opaque.
fn paint(attr: &str, c: rustgis_map::Rgba) -> String {
    let [r, g, b, a] = c.0;
    let mut out = format!(r##" {attr}="#{r:02x}{g:02x}{b:02x}""##);
    if a < 255 {
        let _ = write!(out, r#" {attr}-opacity="{}""#, num(f64::from(a) / 255.0));
    }
    out
}

/// A number with at most three decimals and no trailing zeros.
pub(crate) fn num(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let t = format!("{v:.3}");
    let t = t.trim_end_matches('0').trim_end_matches('.');
    if t == "-0" { "0".into() } else { t.into() }
}

/// Text escaped for SVG content and attributes.
fn esc(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    for ch in t.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Keep text and attributes valid in XML 1.0, including hostile layout names.
            c if (c.is_control() && c != '\t') || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small page with a frame whose context is also used by surrounds.
    fn page() -> (Layout, Vec<Map>, u32) {
        let mut layout = Layout::new("SVG", 100.0, 80.0);
        let kind = serde_json::from_value(serde_json::json!({"MapFrame": {
            "map": "Map", "center": {"x": 0, "y": 0}, "scale": 100000000
        }}))
        .unwrap();
        let frame = layout.add("Map", (0.0, 0.0, 100.0, 80.0), kind);
        (layout, vec![Map::new("Map")], frame)
    }

    /// An A0 page with `n` map frames, each covering the whole page.
    fn stacked_frames(n: usize) -> Layout {
        let mut layout = Layout::new("A0", 841.0, 1189.0);
        for i in 0..n {
            let kind = serde_json::from_value(serde_json::json!({"MapFrame": {
                "map": "Map", "center": {"x": 0, "y": 0}, "scale": 100000000
            }}))
            .unwrap();
            layout.add(format!("Map {i}"), (0.0, 0.0, 841.0, 1189.0), kind);
        }
        layout
    }

    /// A dashed line, rectangle and ellipse are written with `stroke-dasharray`, in the page's
    /// millimetres; solid ones without it (#1763).
    #[test]
    fn dashes_are_written_as_a_dasharray() {
        use rustgis_map::layout::LineDir;
        use rustgis_map::symbology::Dash;
        let black = rustgis_map::Rgba::rgb(0, 0, 0);
        let svg = |dash: Option<Dash>| {
            let mut layout = Layout::new("SVG", 100.0, 80.0);
            layout.add(
                "Line",
                (10.0, 10.0, 60.0, 6.0),
                ElementKind::Line { color: black, width: 1.0, dir: LineDir::Horizontal, head: LineHead::End, dash, points: Vec::new() },
            );
            layout.add(
                "Box",
                (10.0, 30.0, 60.0, 30.0),
                ElementKind::Rectangle { fill: black, outline: black, width: 1.0, radius: 0.0, dash },
            );
            layout.add("Oval", (10.0, 65.0, 20.0, 10.0), ElementKind::Ellipse { fill: black, outline: black, width: 1.0, dash });
            layout_svg(&layout, &mut [], 96.0, &PageInfo::default()).unwrap().0
        };
        assert!(!svg(None).contains("stroke-dasharray"));
        // 4 and 2 points are 1.058 and 0.529 mm, as the width is ([`PT_PER_MM`]).
        let dashed = svg(Dash::new(&[4.0, 2.0]));
        assert_eq!(dashed.matches(r#"stroke-dasharray="1.058 0.529""#).count(), 3, "{dashed}");
        // The arrowhead is filled, not stroked: no dashes on it.
        assert!(dashed.lines().filter(|l| l.contains("Z\"")).all(|l| !l.contains("dasharray")));
    }

    /// A turned text is written with SVG's `rotate` about its box's centre (#1763); an upright one
    /// without it, as before.
    #[test]
    fn a_turned_text_is_written_rotated() {
        let svg = |turn: f64| {
            let mut layout = Layout::new("SVG", 100.0, 80.0);
            let mut kind = ElementKind::text("Fonte: IBGE", 10.0, rustgis_map::Rgba::rgb(0, 0, 0), false);
            if let ElementKind::Text { rotation, .. } = &mut kind {
                *rotation = turn;
            }
            layout.add("Source", (10.0, 30.0, 60.0, 10.0), kind);
            layout_svg(&layout, &mut [], 96.0, &PageInfo::default()).unwrap().0
        };
        assert!(!svg(0.0).contains("rotate("));
        assert!(svg(-90.0).contains(r#"transform="rotate(-90 40 35)">Fonte: IBGE</text>"#), "{}", svg(-90.0));
    }

    #[test]
    fn surrounds_on_a_frame_keep_the_picture_resolution() {
        let (mut layout, _, frame) = page();
        layout.add(
            "Legend",
            (10.0, 10.0, 40.0, 30.0),
            ElementKind::Legend {
                frame,
                title: "Map legend".into(),
                all_classes: true,
                hide_other: false,
                show_no_data: false,
                exclude: vec![],
                layer_order: Default::default(),
                column_breaks: Default::default(),
                one_row: false,
                columns: 1,
                labels: Default::default(),
                color: None,
                text_size: rustgis_map::layout::LEGEND_TEXT_PT,
                fit: rustgis_map::layout::LegendFit::Manual,
                show_layer_names: rustgis_map::layout::LayerNames::Shown,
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
        );
        assert_eq!(picture_dpi(&layout, 600.0, |e| !written_as_svg(e)), 600.0);
        // A frame and an inset filling an A0 page that is already drawn at its pixel limit.
        let layout = stacked_frames(2);
        assert_eq!(picture_dpi(&layout, 600.0, |e| !written_as_svg(e)), 600.0);
    }

    #[test]
    fn stacked_frames_share_the_picture_budget() {
        let layout = stacked_frames(8);
        let dpi = picture_dpi(&layout, 600.0, |e| !written_as_svg(e));
        assert!(dpi < 600.0);
        let k = page_geometry(&layout, dpi).2;
        let pixels = 8.0 * 841.0 * 1189.0 * k * k;
        assert!(pixels <= 2.0 * MAX_PIXELS * (1.0 + 1e-9), "{pixels} pixels");
        assert!(pixels >= 1.99 * MAX_PIXELS, "the pictures use the budget they have: {pixels} pixels");
        // Pictures off the page take nothing from it.
        let mut layout = stacked_frames(8);
        for e in layout.elements.iter_mut().skip(1) {
            e.x = 900.0;
        }
        assert_eq!(picture_dpi(&layout, 600.0, |e| !written_as_svg(e)), 600.0);
    }

    #[test]
    fn frames_and_surrounds_are_vectors_and_a_surrounds_picture_keeps_its_page_context() {
        let (mut layout, mut maps, frame) = page();
        let legend = layout.add(
            "Legend",
            (10.0, 10.0, 40.0, 30.0),
            ElementKind::Legend {
                frame,
                title: "Map legend".into(),
                all_classes: true,
                hide_other: false,
                show_no_data: false,
                exclude: vec![],
                layer_order: Default::default(),
                column_breaks: Default::default(),
                one_row: false,
                columns: 1,
                labels: Default::default(),
                color: None,
                text_size: rustgis_map::layout::LEGEND_TEXT_PT,
                fit: rustgis_map::layout::LegendFit::Manual,
                show_layer_names: rustgis_map::layout::LayerNames::Shown,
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
        );
        let info = PageInfo::default();
        let (svg, pictured) = layout_svg(&layout, &mut maps, 72.0, &info).unwrap();
        assert!(pictured.is_empty());
        // The frame: its land as paths, cut to the frame; the legend: its title as glyphs, no picture.
        let element =
            |id: u32| svg.split(&format!("<g id=\"element-{id}\"")).nth(1).unwrap().split("<g id=\"element-").next().unwrap().to_string();
        let (map, key) = (element(frame), element(legend));
        assert!(map.contains("clip-path=\"url(#clip") && map.matches("<path ").count() > 50, "{}", &map[..400.min(map.len())]);
        assert!(!map.contains("data:image") && !key.contains("data:image"));
        assert!(key.contains(r#"aria-label="Map legend""#) && key.contains("<use xlink:href=\"#glyph"));
        assert!(svg.contains("<defs>") && svg.find("<defs>") < svg.find("<g id=\"element-"));
        // A surround drawn as a picture (past the budget) keeps its page context and transparency.
        let (pm, _) = render_element(&layout, legend, &mut maps, 72.0, (&info, &Default::default()), &mut None).unwrap().unwrap();
        assert!(pm.pixels().iter().any(|p| p.alpha() == 0), "no opaque page behind the legend");
        assert!(pm.pixels().iter().any(|p| p.alpha() > 0), "the title still uses the frame context");
        let (mut base, mut maps, _) = page();
        let mut expected = crate::layout::render(&base, &mut maps, 72.0, &info).unwrap();
        assert!(pm.width() < expected.width() / 2 && pm.height() < expected.height() / 2, "the picture is cut to the surround's bounds");
        let (image, [x, y, ..]) =
            render_element(&layout, legend, &mut maps, 72.0, (&info, &Default::default()), &mut None).unwrap().unwrap();
        let k = PT_PER_MM * 72.0 / 96.0;
        expected.draw_pixmap(
            (x * k).round() as i32,
            (y * k).round() as i32,
            image.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            tiny_skia::Transform::identity(),
            None,
        );
        base.elements.push(layout.element(legend).unwrap().clone());
        let actual = crate::layout::render(&base, &mut maps, 72.0, &info).unwrap();
        // Drawing onto transparency and compositing rounds the antialias coverage twice.
        let difference = actual.data().iter().zip(expected.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        assert!(difference <= 2, "composited SVG pictures match the page within antialias rounding: {difference}");
    }

    #[test]
    fn an_element_too_large_for_vectors_is_a_picture_and_named() {
        use crate::vector::TEST_MAX_COST;
        let (layout, mut maps, frame) = page();
        TEST_MAX_COST.with(|l| l.set(Some(20_000)));
        let result = layout_svg(&layout, &mut maps, 72.0, &PageInfo::default());
        TEST_MAX_COST.with(|l| l.set(None));
        let (svg, pictured) = result.unwrap();
        assert_eq!(pictured, [(frame, "Map".to_string())]);
        let group = svg.split(&format!("<g id=\"element-{frame}\"")).nth(1).unwrap();
        assert!(group.contains("data:image/png;base64,"), "the frame as a picture");
    }

    /// An element drawn as a picture keeps what it draws outside its box (#3673): a north arrow
    /// turned with its map, a halo behind labels, a frame's border.
    #[test]
    fn an_element_picture_keeps_what_it_draws_outside_its_box() {
        let halo = serde_json::json!({"on": true, "width": 10, "color": [255, 0, 255, 255]});
        let arrow = |halo: &serde_json::Value| serde_json::json!({"NorthArrow": {"frame": 1, "halo": halo}});
        let bar = |halo: &serde_json::Value| serde_json::json!({"ScaleBar": {"frame": 1, "halo": halo}});
        let none = serde_json::json!({"on": false});
        let (tall, wide) = ((60.0, 30.0, 16.0, 24.0), (20.0, 40.0, 60.0, 12.0));
        let cases = [
            ("north arrow", 0.0, tall, arrow(&none)),
            ("north arrow, map at 90", 90.0, tall, arrow(&none)),
            ("north arrow, map at 45", 45.0, tall, arrow(&none)),
            ("north arrow, map at 225", 225.0, wide, arrow(&none)),
            ("north arrow with a halo", 0.0, tall, arrow(&halo)),
            ("north arrow with a halo, map at 135", 135.0, tall, arrow(&halo)),
            ("scale bar", 0.0, wide, bar(&none)),
            ("scale bar with a halo", 0.0, wide, bar(&halo)),
            ("north arrow at the page's corner", 90.0, (0.0, 0.0, 16.0, 24.0), arrow(&halo)),
            (
                "frame with a wide border",
                0.0,
                wide,
                serde_json::json!({"MapFrame": {
                    "map": "Map", "center": {"x": 0, "y": 0}, "scale": 100000000, "border_width": 4.0
                }}),
            ),
            (
                "frame with a sharp corner",
                0.0,
                (20.0, 30.0, 40.0, 24.0),
                serde_json::json!({"MapFrame": {
                    "map": "Map", "center": {"x": 0, "y": 0}, "scale": 100000000, "border_width": 4.0,
                    "shape": {"Polygon": [[0.0, 0.0], [1.0, 0.5], [0.0, 1.0]]}
                }}),
            ),
            (
                "scale bar, large letters in a low box",
                0.0,
                (20.0, 40.0, 60.0, 8.0),
                serde_json::json!({"ScaleBar": {"frame": 1, "text_size": 40.0}}),
            ),
            ("scale bar in a narrow box", 0.0, (40.0, 40.0, 12.0, 12.0), serde_json::json!({"ScaleBar": {"frame": 1, "text_size": 20.0}})),
            (
                "legend title wider than its box",
                0.0,
                (40.0, 20.0, 10.0, 30.0),
                serde_json::json!({"Legend": {"frame": 1, "title": "A very long legend title here", "text_size": 20.0}}),
            ),
            (
                "legend in a low box",
                0.0,
                (20.0, 40.0, 40.0, 3.0),
                serde_json::json!({"Legend": {"frame": 1, "title": "Legend", "text_size": 30.0}}),
            ),
            ("colorbar in a tiny box", 0.0, (40.0, 30.0, 4.0, 4.0), serde_json::json!({"Colorbar": {"frame": 1}})),
            ("legend", 0.0, tall, serde_json::json!({"Legend": {"frame": 1, "title": "Legend"}})),
            ("colorbar", 0.0, tall, serde_json::json!({"Colorbar": {"frame": 1}})),
            (
                "bivariate key in a tiny box",
                0.0,
                (40.0, 30.0, 4.0, 4.0),
                serde_json::json!({"Bivariate": {"frame": 1, "layer": "Two", "x_title": "Income", "y_title": "Forest"}}),
            ),
            (
                "bivariate key",
                0.0,
                tall,
                serde_json::json!({"Bivariate": {"frame": 1, "layer": "Two", "x_title": "Income of the households", "y_title": "Forest", "text_size": 20.0}}),
            ),
            ("picture", 0.0, tall, serde_json::json!({"Picture": {"image": ""}})),
        ];
        let info = PageInfo::default();
        let k = PT_PER_MM * 72.0 / 96.0;
        let mut leaks = Vec::new();
        for (what, turn, rect, kind) in cases {
            let (mut layout, mut maps, frame) = page();
            if what.starts_with("bivariate") {
                maps = vec![crate::layout::tests::bivariate::nine()];
                maps[0].name = "Map".into();
            }
            let map = layout.element_mut(frame).unwrap();
            map.visible = false;
            if let ElementKind::MapFrame { bearing, .. } = &mut map.kind {
                *bearing = turn;
            }
            let id = layout.add(what, rect, serde_json::from_value(kind).unwrap());
            let full = crate::layout::render(&layout, &mut maps, 72.0, &info).unwrap();
            let (pm, [x, y, ..]) = render_element(&layout, id, &mut maps, 72.0, (&info, &Default::default()), &mut None).unwrap().unwrap();
            assert!(x >= 0.0 && y >= 0.0, "{what}: placed on the page");
            let (x0, y0) = ((x * k).round() as u32, (y * k).round() as u32);
            assert!(x0 + pm.width() <= full.width() && y0 + pm.height() <= full.height(), "{what}: within the page");
            let lost = (0..full.height())
                .flat_map(|py| (0..full.width()).map(move |px| (px, py)))
                .filter(|&(px, py)| {
                    let p = full.pixel(px, py).unwrap();
                    let inked = p.red() < 250 || p.green() < 250 || p.blue() < 250;
                    inked && !((x0..x0 + pm.width()).contains(&px) && (y0..y0 + pm.height()).contains(&py))
                })
                .count();
            if lost > 0 {
                leaks.push((what, lost));
            }
        }
        assert!(leaks.is_empty(), "inked pixels outside the element's picture: {leaks:?}");
    }

    /// Ink further from its box than the margin a picture is first drawn with is kept too (#3673),
    /// also where nothing joins it to the rest: a compass's `N` over a tall box turned with its map
    /// stands clear of the rose.
    #[test]
    fn a_picture_keeps_ink_far_from_its_box() {
        use rustgis_map::layout::ArrowStyle;
        for (style, rect) in [(ArrowStyle::Classic, (149.0, 30.0, 2.0, 240.0)), (ArrowStyle::Compass, (140.0, 30.0, 20.0, 240.0))] {
            let (mut layout, mut maps, frame) = page();
            layout.width = 300.0;
            layout.height = 300.0;
            let map = layout.element_mut(frame).unwrap();
            map.visible = false;
            if let ElementKind::MapFrame { bearing, .. } = &mut map.kind {
                *bearing = 90.0;
            }
            let mut arrow = ElementKind::north_arrow(frame);
            if let ElementKind::NorthArrow { style: s, .. } = &mut arrow {
                *s = style;
            }
            // 240 mm tall, turned: it reaches some 110 mm either side of its box.
            let id = layout.add("N", rect, arrow);
            let info = PageInfo::default();
            let full = crate::layout::render(&layout, &mut maps, 36.0, &info).unwrap();
            let (pm, [x, ..]) = render_element(&layout, id, &mut maps, 36.0, (&info, &Default::default()), &mut None).unwrap().unwrap();
            let k = PT_PER_MM * 36.0 / 96.0;
            let x0 = (x * k).round() as u32;
            let inked: Vec<u32> = (0..full.height())
                .flat_map(|py| (0..full.width()).map(move |px| (px, py)))
                .filter(|&(px, py)| full.pixel(px, py).is_some_and(|p| p.red() < 250))
                .map(|(px, _)| px)
                .collect();
            let (first, last) = (*inked.iter().min().unwrap(), *inked.iter().max().unwrap());
            assert!(f64::from(first) / k < rect.0 - 50.0, "{style:?}: past the margin: {}", f64::from(first) / k);
            assert!(x0 <= first && last < x0 + pm.width(), "{style:?}: {x0}+{} holds {first}..={last}", pm.width());
        }
    }

    /// The margin a picture is drawn with doubles while ink reaches into its outer half, up to the
    /// page: ink a little past it never takes a canvas the size of the page (#3673).
    #[test]
    fn a_pictures_margin_grows_with_its_ink() {
        use tiny_skia::IntRect;
        let own = IntRect::from_xywh(1000, 1000, 10, 10).unwrap();
        // The widths of the areas drawn, and the ink's, for ink reaching `past` the box's right side.
        let drawn = |past: i32| {
            let mut widths = Vec::new();
            let ((), area, ink) = crate::layout::with_room(own, (10_000, 10_000), 100, |area| {
                widths.push(area.width());
                let right = (own.right() + past).min(area.right());
                Some(((), IntRect::from_ltrb(own.left(), own.top(), right, own.bottom())?))
            })
            .unwrap();
            assert!(area.left() <= ink.left() && ink.right() <= area.right(), "{area:?} {ink:?}");
            (widths, ink.width())
        };
        assert_eq!(drawn(0), (vec![210], 10));
        assert_eq!(drawn(150), (vec![210, 410, 810], 160));
        // To the page's edge, and no further.
        let (widths, ink) = drawn(20_000);
        assert_eq!((widths.last(), ink), (Some(&10_000), 9_000));
    }

    #[test]
    fn cropped_images_use_their_actual_pixel_bounds() {
        let (mut layout, mut maps, _) = page();
        let id = layout.add("Picture", (-5.3, 70.2, 20.7, 20.0), ElementKind::picture(String::new(), None));
        let info = PageInfo::default();
        let (pm, bounds) = render_element(&layout, id, &mut maps, 36.0, (&info, &Default::default()), &mut None).unwrap().unwrap();
        let [x, y, w, h] = bounds;
        let k = PT_PER_MM * 36.0 / 96.0;
        assert_eq!(x, 0.0);
        // From the pixel above its box's top one, which the placeholder's edge line reaches (#3673).
        let top = (70.2 * k).floor();
        assert!((y * k - (top - 1.0)).abs() < 1e-9, "{}", y * k);
        assert!((w * k - f64::from(pm.width())).abs() < 1e-9);
        assert!((h * k - f64::from(pm.height())).abs() < 1e-9);
        let (svg, _) = layout_svg(&layout, &mut maps, 36.0, &info).unwrap();
        // Kept as vectors, placed at its box's pixel bounds: a recording cuts nothing at them.
        assert!(svg.contains(&format!(r#"<g transform="translate({} {}) scale("#, num(x), num(top / k))), "{svg}");
        layout.element_mut(id).unwrap().x = 110.0;
        assert!(render_element(&layout, id, &mut maps, 36.0, (&info, &Default::default()), &mut None).unwrap().is_none());
        assert!(layout_svg(&layout, &mut maps, 36.0, &info).is_ok(), "an off-page image is harmless");
    }

    #[test]
    fn failed_required_map_render_fails_the_svg_export() {
        use rustgis_data::{Dataset, GeometryType};
        let (layout, mut maps, _) = page();
        maps[0].add_dataset(Dataset::new("Missing", GeometryType::Point, vec![]));
        let dir = tempfile::tempdir().unwrap();
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some(dir.path().join("missing.shp").display().to_string());
        maps[0].layers[0].source = Some(source);
        assert!(layout_svg(&layout, &mut maps, 72.0, &PageInfo::default()).is_err());
    }

    /// A document held to a limit is stopped as it passes it, before what follows is drawn: here
    /// a frame that can't be drawn, which an export that gets to it fails at.
    #[test]
    fn an_svg_past_its_limit_is_stopped_before_the_rest_is_drawn() {
        use rustgis_data::{Dataset, GeometryType};
        let (mut layout, mut maps, frame) = page();
        let words =
            serde_json::from_value(serde_json::json!({"Text": {"text": "word ".repeat(400), "size": 12.0, "color": [0, 0, 0, 255]}}))
                .unwrap();
        layout.add("Words", (0.0, 0.0, 100.0, 20.0), words);
        // The text goes first, then the frame.
        let at = layout.elements.iter().position(|e| e.id == frame).unwrap();
        let moved = layout.elements.remove(at);
        layout.elements.push(moved);
        maps[0].add_dataset(Dataset::new("Missing", GeometryType::Point, vec![]));
        let dir = tempfile::tempdir().unwrap();
        let mut source = rustgis_map::source::SourceLayer::default();
        source.path = Some(dir.path().join("missing.shp").display().to_string());
        maps[0].layers[0].source = Some(source);
        let info = PageInfo::default();
        let limit = Limit::new(1000);
        let refused = layout_svg_within(&layout, &mut maps, 72.0, &info, &limit);
        assert!(refused.is_err() && limit.passed(), "{refused:?}");
        let limit = Limit::new(1 << 20);
        assert!(layout_svg_within(&layout, &mut maps, 72.0, &info, &limit).is_err() && !limit.passed());
    }

    /// The places kept for pictures until they are drawn aren't the document's: elements off the
    /// page, which leave nothing there, don't count against its limit.
    #[test]
    fn an_svgs_places_for_pictures_dont_count_against_its_limit() {
        let (mut layout, mut maps, frame) = page();
        for _ in 0..1000 {
            let bar = serde_json::from_value(serde_json::json!({"ScaleBar": {"frame": frame}})).unwrap();
            layout.add("Off", (-500.0, -500.0, 60.0, 10.0), bar);
        }
        // After them, vectors on the page, checked against the limit item by item.
        let bar = serde_json::from_value(serde_json::json!({"ScaleBar": {"frame": frame}})).unwrap();
        layout.add("On", (5.0, 60.0, 60.0, 10.0), bar);
        let info = PageInfo::default();
        let whole = layout_svg(&layout, &mut maps, 72.0, &info).unwrap();
        assert_eq!(layout_svg_within(&layout, &mut maps, 72.0, &info, &Limit::new(whole.0.len())).unwrap(), whole);
    }

    /// A document held to a limit fits one of its own size and no less: text, a recorded
    /// element's vectors, and a frame drawn as a picture.
    #[test]
    fn an_svg_is_held_to_its_limit() {
        use crate::vector::TEST_MAX_COST;
        for cost in [None, Some(20_000)] {
            let (mut layout, mut maps, frame) = page();
            let words =
                serde_json::from_value(serde_json::json!({"Text": {"text": "Words", "size": 12.0, "color": [0, 0, 0, 255]}})).unwrap();
            layout.add("Words", (0.0, 0.0, 100.0, 20.0), words);
            let bar = serde_json::from_value(serde_json::json!({"ScaleBar": {"frame": frame}})).unwrap();
            layout.add("Scale", (5.0, 60.0, 60.0, 10.0), bar);
            let info = PageInfo::default();
            TEST_MAX_COST.with(|l| l.set(cost));
            let mut within = |limit: &Limit| layout_svg_within(&layout, &mut maps, 72.0, &info, limit);
            let whole = within(&Limit::new(1 << 24)).unwrap();
            let fits = within(&Limit::new(whole.0.len()));
            let limit = Limit::new(whole.0.len() - 1);
            let over = within(&limit);
            TEST_MAX_COST.with(|l| l.set(None));
            assert!(cost.is_none() || whole.0.contains("data:image/png;base64,"), "a frame as a picture");
            assert_eq!(fits.unwrap(), whole, "{cost:?}");
            assert!(over.is_err() && limit.passed(), "{cost:?}");
        }
    }

    #[test]
    fn line_heads_remain_vector_paths() {
        let mut layout = Layout::new("Arrows", 100.0, 80.0);
        layout.add(
            "Arrow",
            (10.0, 10.0, 30.0, 20.0),
            serde_json::from_value(serde_json::json!({"Line": {
                "color": [20, 40, 60, 255], "width": 2.0, "head": "Both"
            }}))
            .unwrap(),
        );
        let (svg, _) = layout_svg(&layout, &mut [], 72.0, &PageInfo::default()).unwrap();
        assert_eq!(svg.matches("<path ").count(), 3, "shaft and two arrowheads");
        assert!(!svg.contains("<image"));
    }

    #[test]
    fn thin_lines_use_the_page_renderers_device_pixel_minimum() {
        let mut layout = Layout::new("Thin lines", 100.0, 80.0);
        layout.add(
            "Line",
            (10.0, 10.0, 30.0, 20.0),
            serde_json::from_value(serde_json::json!({"Line": {
                "color": [20, 40, 60, 255], "width": 0.1, "head": "Both"
            }}))
            .unwrap(),
        );
        for (dpi, stroke_width) in [(36.0, "0.353"), (600.0, "0.026")] {
            let (svg, _) = layout_svg(&layout, &mut [], dpi, &PageInfo::default()).unwrap();
            assert!(svg.contains(&format!(r#"stroke-width="{stroke_width}""#)), "{dpi} DPI: {svg}");
        }
    }

    #[test]
    fn numbers_and_text_are_written_plainly() {
        assert_eq!((num(297.0), num(0.1234), num(-0.0001), num(f64::NAN)), ("297".into(), "0.123".into(), "0".into(), "0".into()));
        assert_eq!(esc("a & <b> \"c\" 'd'\u{1}"), "a &amp; &lt;b&gt; &quot;c&quot; &apos;d&apos;");
        assert_eq!(esc("valid\u{fffe}\u{ffff}\t🙂"), "valid\t🙂");
        assert_eq!(paint("fill", rustgis_map::Rgba::new(255, 0, 16, 128)), r##" fill="#ff0010" fill-opacity="0.502""##);
        assert_eq!(stroke(rustgis_map::Rgba::rgb(0, 0, 0), 0.0, None), r#" stroke="none""#);
    }

    /// A wrapped text (#2346) is written in the lines the page draws it in, one `<tspan>` each,
    /// placed as the page places them; unwrapped, it is written on its own line breaks.
    #[test]
    fn a_wrapped_text_is_written_in_its_drawn_lines() {
        use rustgis_map::layout::{ElementKind, TextAlign};
        let note = "Population counts from the 2020 census; boundaries simplified for print";
        let svg = |wrap: bool| {
            let mut layout = Layout::new("L", 100.0, 100.0);
            let mut kind = ElementKind::text(note, 12.0, rustgis_map::Rgba::rgb(0, 0, 0), false);
            if let ElementKind::Text { wrap: w, .. } = &mut kind {
                *w = wrap;
            }
            layout.add("Note", (10.0, 10.0, 40.0, 60.0), kind);
            layout_svg(&layout, &mut [], 96.0, &PageInfo::default()).unwrap().0
        };
        let plain = svg(false);
        assert!(!plain.contains("<tspan") && plain.contains(note), "one line: {plain}");
        let style = crate::layout::TextStyle {
            face: crate::text::Face::default(),
            align: TextAlign::Left,
            spacing: 0.0,
            valign: rustgis_map::layout::TextVAlign::Top,
            line_spacing: 1.0,
            justify: false,
        };
        let lines = crate::layout::wrapped(note, 40.0, 12.0, style);
        let wrapped = svg(true);
        assert!(lines.lines().count() > 3, "{lines}");
        assert_eq!(wrapped.matches("<tspan").count(), lines.lines().count(), "{wrapped}");
        for line in lines.lines() {
            assert!(wrapped.contains(&format!(">{}</tspan>", esc(line))), "{line}: {wrapped}");
        }
    }

    /// A text's block in SVG sits, is spaced and is cased as the page draws it, turned about the
    /// same centre, its cased words escaped; a block taller than its box keeps its first lines, as
    /// on the page; and a setting that is not a value writes the plain text, nothing not a number.
    #[test]
    fn a_text_block_is_written_where_the_page_draws_it() {
        use rustgis_map::layout::{TextAlign, TextCase, TextVAlign};
        let turned = |text: &str, h: f64, v: TextVAlign, ls: f64, c: TextCase, turn: f64| {
            let mut l = Layout::new("SVG", 100.0, 80.0);
            let mut kind = ElementKind::text(text, 10.0, rustgis_map::Rgba::rgb(0, 0, 0), false);
            if let ElementKind::Text { valign, line_spacing, case, rotation, .. } = &mut kind {
                (*valign, *line_spacing, *case, *rotation) = (v, ls, c, turn);
            }
            l.add("Text", (30.0, 10.0, 30.0, h), kind);
            layout_svg(&l, &mut [], 72.0, &PageInfo::default()).unwrap().0
        };
        let page = |text: &str, h: f64, v: TextVAlign, ls: f64, c: TextCase| turned(text, h, v, ls, c, 0.0);
        let spans = |svg: &str| -> Vec<(f64, String)> {
            svg.split("<tspan ")
                .skip(1)
                .filter_map(|t| {
                    let y = t.split("y=\"").nth(1)?.split('"').next()?.parse().ok()?;
                    Some((y, t.split('>').nth(1)?.split('<').next()?.to_string()))
                })
                .collect()
        };
        let got = spans(&page("one\ntwo\nthree", 60.0, TextVAlign::Bottom, 1.5, TextCase::Upper));
        assert_eq!(got.iter().map(|s| s.1.as_str()).collect::<Vec<_>>(), ["ONE", "TWO", "THREE"]);
        let em = 10.0 * 1.33 / PT_PER_MM;
        let under = em * f64::from(crate::text::styled_base(1.0, crate::text::Face::default()));
        assert!(((got[1].0 - got[0].0) - em * 1.25 * 1.5).abs() < 0.01, "{got:?}");
        assert!((got[2].0 - (70.0 - em * 1.25 + em * 0.6 + under)).abs() < 0.01, "the last on the bottom: {got:?}");
        let tall = "one\ntwo\nthree\nfour\nfive";
        // The second centre (1.85 em) fits the two-em cutoff, even though its baseline
        // falls below it. The third centre (3.1 em) is past the cutoff.
        let from_top = spans(&page(tall, em, TextVAlign::Top, 1.0, TextCase::None));
        assert_eq!(from_top.iter().map(|s| s.1.as_str()).collect::<Vec<_>>(), ["one", "two"], "only the lines whose centres fit");
        assert!((from_top[1].0 - (10.0 + em * (0.6 + 1.25) + under)).abs() < 0.01, "the last line that fits: {from_top:?}");
        assert_eq!(spans(&page(tall, em, TextVAlign::Bottom, 1.0, TextCase::None)), from_top, "taller than its box: from the top");
        // Middle: half the free height above the block, the first line 0.6 em below its top.
        let middle = spans(&page("one\ntwo\nthree", 60.0, TextVAlign::Middle, 1.5, TextCase::None));
        let block = em * 1.25 * (1.0 + 2.0 * 1.5);
        assert!((middle[0].0 - (10.0 + (60.0 - block) / 2.0 + em * 0.6 + under)).abs() < 0.01, "{middle:?}");
        // Horizontal alignment keeps each line on its box anchor while using the same page baseline.
        let aligned = |align: TextAlign| {
            let mut l = Layout::new("SVG", 100.0, 80.0);
            let mut kind = ElementKind::text("one\ntwo\nthree", 10.0, rustgis_map::Rgba::rgb(0, 0, 0), false);
            if let ElementKind::Text { align: a, .. } = &mut kind {
                *a = align;
            }
            l.add("Text", (30.0, 10.0, 30.0, 60.0), kind);
            layout_svg(&l, &mut [], 72.0, &PageInfo::default()).unwrap().0
        };
        for (align, anchor, x) in [(TextAlign::Left, "start", 30.0), (TextAlign::Center, "middle", 45.0), (TextAlign::Right, "end", 60.0)] {
            let svg = aligned(align);
            let lines = spans(&svg);
            assert_eq!(lines.len(), 3, "{align:?}: {svg}");
            assert!(svg.contains(&format!(r#"text-anchor="{anchor}""#)) && svg.contains(&format!(r#"x="{}""#, num(x))), "{align:?}: {svg}");
            assert!((lines[0].0 - (10.0 + em * 0.6 + under)).abs() < 0.01, "{align:?}: {lines:?}");
            assert!((lines[2].0 - (10.0 + em * (0.6 + 2.5) + under)).abs() < 0.01, "{align:?}: {lines:?}");
        }
        // Turned, the block moves down its box as upright, the turn about the box's centre.
        let bottom = page("one\ntwo\nthree", 60.0, TextVAlign::Bottom, 1.5, TextCase::None);
        let turned_top = turned("one\ntwo\nthree", 60.0, TextVAlign::Top, 1.5, TextCase::None, 90.0);
        let turned_bottom = turned("one\ntwo\nthree", 60.0, TextVAlign::Bottom, 1.5, TextCase::None, 90.0);
        for svg in [&turned_top, &turned_bottom] {
            assert!(svg.contains(r#"transform="rotate(90 45 40)""#), "{svg}");
        }
        assert_eq!(spans(&turned_bottom), spans(&bottom), "the same lines as upright");
        let (top_first, bottom_first) = (spans(&turned_top)[0].0, spans(&turned_bottom)[0].0);
        assert!((bottom_first - top_first - (60.0 - block)).abs() < 0.01, "down by the free height: {top_first} {bottom_first}");
        // Its cased words are escaped as any text's.
        let amp = page("a & b < c", 60.0, TextVAlign::Top, 1.0, TextCase::Upper);
        assert!(amp.contains(">A &amp; B &lt; C</text>"), "{amp}");
        // Not a value: the plain text, with nothing not a number written.
        let plain = page("one\ntwo\nthree", 60.0, TextVAlign::Top, 1.0, TextCase::None);
        for odd in [
            page("one\ntwo\nthree", 60.0, TextVAlign::Invalid, f64::NAN, TextCase::Invalid),
            page("one\ntwo\nthree", 60.0, TextVAlign::Top, f64::INFINITY, TextCase::None),
        ] {
            assert_eq!(odd, plain);
            assert!(!odd.contains("NaN") && !odd.contains("inf"), "{odd}");
        }
    }

    /// The vector PDF records the block as the page draws it: a block's PDF differs from the plain
    /// text's, an upper-case text's is the same as one typed in capitals, and the plain one is still
    /// main's (`plain_texts_export_as_before`).
    #[test]
    fn a_text_block_reaches_the_pdf() {
        use rustgis_map::layout::{TextCase, TextVAlign};
        let pdf_of = |text: &str, v: TextVAlign, ls: f64, c: TextCase| {
            let mut l = Layout::new("PDF", 100.0, 80.0);
            let mut kind = ElementKind::text(text, 10.0, rustgis_map::Rgba::rgb(0, 0, 0), false);
            if let ElementKind::Text { valign, line_spacing, case, .. } = &mut kind {
                (*valign, *line_spacing, *case) = (v, ls, c);
            }
            l.add("Text", (30.0, 10.0, 30.0, 60.0), kind);
            let (drawing, _) = crate::layout::render_drawing(&l, &mut [], 150.0, &PageInfo::default()).unwrap();
            crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "Block")
        };
        let pdf = |v: TextVAlign, ls: f64, c: TextCase| pdf_of("one\ntwo\nthree", v, ls, c);
        let plain = pdf(TextVAlign::Top, 1.0, TextCase::None);
        let block = pdf(TextVAlign::Bottom, 1.5, TextCase::Upper);
        assert!(plain.starts_with(b"%PDF") && block.starts_with(b"%PDF"), "both write");
        assert_ne!(plain, block, "the block's case, shift and spacing reach the PDF");
        // Each setting alone changes what is recorded.
        for (v, ls, c) in
            [(TextVAlign::Bottom, 1.0, TextCase::None), (TextVAlign::Top, 1.5, TextCase::None), (TextVAlign::Top, 1.0, TextCase::Upper)]
        {
            assert_ne!(pdf(v, ls, c), plain, "{v:?} {ls} {c:?}");
        }
        let typed = pdf_of("ONE\nTWO\nTHREE", TextVAlign::Top, 1.0, TextCase::None);
        assert!(pdf(TextVAlign::Top, 1.0, TextCase::Upper) == typed, "upper case records the capitals as typed");
    }

    /// An element's background (#2257) is a `<rect>` of its own under the element, its box grown
    /// by the padding, turned with a turned text; an element with none has none.
    #[test]
    fn a_background_is_its_own_rect_under_the_element() {
        use rustgis_map::layout::{Background, ElementKind};
        let svg = |turn: f64, background: Option<Background>| {
            let mut layout = Layout::new("L", 100.0, 100.0);
            let mut kind = ElementKind::text("Fonte", 12.0, rustgis_map::Rgba::rgb(0, 0, 0), false);
            if let ElementKind::Text { rotation, .. } = &mut kind {
                *rotation = turn;
            }
            let id = layout.add("T", (40.0, 40.0, 20.0, 10.0), kind);
            layout.element_mut(id).unwrap().background = background;
            layout_svg(&layout, &mut [], 96.0, &PageInfo::default()).unwrap().0
        };
        // The page's own paper is a rect too: the background is one more, and none by default.
        let plain = svg(0.0, None).matches("<rect").count();
        let b = Background {
            outline: rustgis_map::Rgba::rgb(0, 0, 0),
            width: 1.0,
            radius: 2.0,
            padding: 1.5,
            ..Background::filled(rustgis_map::Rgba::new(255, 255, 255, 204))
        };
        let s = svg(0.0, Some(b));
        let rect = r##"<rect x="38.5" y="38.5" width="23" height="13" rx="2" fill="#ffffff" fill-opacity="0.8""##;
        assert_eq!(s.matches("<rect").count(), plain + 1, "{s}");
        assert!(s.find(rect).is_some_and(|at| at < s.find("<text").unwrap_or(0)), "under the text: {s}");
        let turned = svg(90.0, Some(b));
        assert!(turned.contains(r#"stroke-width="0.265" transform="rotate(90 50 45)"/>"#), "turned about the box's centre: {turned}");
    }

    /// 64-bit FNV-1a over a byte slice.
    #[cfg(not(target_arch = "wasm32"))]
    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
    }

    /// Plain text in the built-in face. The SVG uses the page's baseline (#6435).
    /// The PDF still matches the output from before block alignment, line spacing and case.
    #[cfg(not(target_arch = "wasm32"))]
    const PINNED_TEXT_SVG: u64 = 0x4db2_416b_cfbd_1a94;
    #[cfg(not(target_arch = "wasm32"))]
    const PINNED_TEXT_PDF: u64 = 0xf770_433e_0662_5b2e;

    /// Compare plain SVG and vector PDF against their pinned outputs in a separate process
    /// that selects the built-in face before drawing any text.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn plain_texts_export_as_before() {
        if std::env::var_os("RUSTGIS_TEXT_EXPORT_PIN_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "svg::tests::plain_texts_export_as_before", "--nocapture"])
                .env("RUSTGIS_TEXT_EXPORT_PIN_CHILD", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the test didn't run in the child process");
            return;
        }
        let info = PageInfo { page: 2, pages: 3, page_name: String::new() };
        let (mut svg, mut pdf) = (Vec::new(), Vec::new());
        for l in crate::layout::plain_text_pages() {
            svg.extend(layout_svg(&l, &mut [], 72.0, &info).unwrap().0.into_bytes());
            let (drawing, _) = crate::layout::render_drawing(&l, &mut [], 150.0, &info).unwrap();
            pdf.extend(crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "Plain"));
        }
        let (s, p) = (fnv(&svg), fnv(&pdf));
        assert_eq!((s, p), (PINNED_TEXT_SVG, PINNED_TEXT_PDF), "{s:#x} {p:#x}");
    }

    /// How [`legends_export_as_before`]'s pages were written as SVG and as a vector PDF before
    /// legends had a fit, layer names to leave off or more than three columns, in the built-in
    /// face: each page of [`crate::layout::legend_pin_pages`] in turn.
    #[cfg(not(target_arch = "wasm32"))]
    const PINNED_LEGEND_SVG: [u64; 18] = [
        0xdde9_9bbd_fcfa_7b03, // 1: one column, roomy
        0x434f_548a_b50a_d07f, // 2: two columns, roomy
        0x71c1_fa20_bd53_8683, // 3: three columns, roomy
        0x81df_80de_1501_6f46, // 4: one column, short
        0xc8f1_9adc_aefe_782f, // 5: two columns, short
        0x7f24_8684_f29d_4892, // 6: three columns, short
        0xdde9_9bbd_fcfa_7b03, // 7: one column, narrow
        0xaa01_df65_0173_015e, // 8: two columns, narrow
        0x23a2_a454_7d20_f432, // 9: three columns, narrow
        0xdbab_b441_685c_fbc4, // 10: 14 pt, two columns
        0x621c_672e_2968_bf38, // 11: 5 pt, three columns, short
        0xd2c2_978b_14ce_f64c, // 12: no title, what the frame draws, other left out
        0x8546_8a86_082b_7af2, // 13: labelled, excluded, ink
        0x878e_7b18_1718_8c95, // 14: no-data rows, two columns
        0xaae8_b8f8_936e_ecff, // 15: across the right edge
        0x4546_c89f_1cf7_5dff, // 16: shorter than its title
        0x4546_c89f_1cf7_5dff, // 17: nothing to list
        0xa10a_680a_ac4d_2b58, // 18: what the frame draws, no-data asked
    ];
    #[cfg(not(target_arch = "wasm32"))]
    const PINNED_LEGEND_PDF: [u64; 18] = [
        0xe316_5ff2_9099_46df, // 1: one column, roomy
        0xdc6c_aa9d_bfa7_2264, // 2: two columns, roomy
        0x523d_fde1_8e25_b26b, // 3: three columns, roomy
        0x3c1d_85dd_54b4_cde8, // 4: one column, short
        0xa5ea_4672_820f_7bb1, // 5: two columns, short
        0x3ce3_aef6_103c_ea2c, // 6: three columns, short
        0xe316_5ff2_9099_46df, // 7: one column, narrow
        0x0853_87ac_de13_68de, // 8: two columns, narrow
        0xbc8b_12e8_b710_8539, // 9: three columns, narrow
        0x728a_470d_c6a9_dccf, // 10: 14 pt, two columns
        0xb7be_f398_0c8a_9815, // 11: 5 pt, three columns, short
        0x78ab_2e33_4226_39a9, // 12: no title, what the frame draws, other left out
        0x32f7_77da_1f52_9178, // 13: labelled, excluded, ink
        0x1c4b_2dcc_00bc_3477, // 14: no-data rows, two columns
        0x97fe_9568_01e8_cac8, // 15: across the right edge
        0x7e4f_2651_6981_e5bf, // 16: shorter than its title
        0x7e4f_2651_6981_e5bf, // 17: nothing to list
        0x26d6_182c_6b62_bbe2, // 18: what the frame draws, no-data asked
    ];

    /// The SVG and the vector PDF of a legend with none of the fitting settings are byte for byte
    /// main's, page by page: in a process of its own, told to use the built-in face before any
    /// text.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn legends_export_as_before() {
        if std::env::var_os("RUSTGIS_LEGEND_EXPORT_PIN_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "svg::tests::legends_export_as_before", "--nocapture"])
                .env("RUSTGIS_LEGEND_EXPORT_PIN_CHILD", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the test didn't run in the child process");
            return;
        }
        let info = PageInfo::default();
        let (mut svg, mut pdf) = (Vec::new(), Vec::new());
        for (i, (l, mut maps)) in crate::layout::legend_pin_pages().into_iter().enumerate() {
            let page = format!("page {}", i + 1);
            let written = layout_svg(&l, &mut maps, 72.0, &info).unwrap().0.into_bytes();
            svg.push((page.clone(), fnv(&written)));
            let (drawing, _) = crate::layout::render_drawing(&l, &mut maps, 150.0, &info).unwrap();
            let bytes = crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "Legends");
            pdf.push((page, fnv(&bytes)));
        }
        let mut wrong = crate::layout::pin_mismatches("SVG", &svg, &PINNED_LEGEND_SVG);
        wrong.extend(crate::layout::pin_mismatches("PDF", &pdf, &PINNED_LEGEND_PDF));
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// How [`pictures_export_as_before`]'s pages were written as SVG and as a vector PDF before
    /// pictures remembered their file, in the built-in face: each page of
    /// [`crate::layout::picture_pin_pages`] in turn.
    #[cfg(not(target_arch = "wasm32"))]
    const PINNED_PICTURE_SVG: [u64; 11] = [
        0x4942_1842_02a6_e13c, // 1: the PNG in a wider box
        0xa7c0_17e7_a596_aa3d, // 2: the PNG in a taller box
        0x41f7_fd60_cf87_2ee9, // 3: the JPEG
        0xfc56_9f71_2ee2_878b, // 4: an empty image, a grey box with its word
        0xfc56_9f71_2ee2_878b, // 5: not an image (page 4's: the same grey box in the same box)
        0xfc56_9f71_2ee2_878b, // 6: declared too large (page 4's, as page 5)
        0x472a_6b1c_6e32_0e7e, // 7: an empty image in a box smaller than its word
        0xc1f2_7486_0200_c97e, // 8: the PNG on a background
        0x067f_181a_d41a_c8ad, // 9: a hidden empty picture beside the PNG
        0xf235_0cfd_309c_1f51, // 10: the PNG across the page's right edge
        0x104a_db18_31a6_159a, // 11: the PNG in a box about two pixels by one
    ];
    #[cfg(not(target_arch = "wasm32"))]
    const PINNED_PICTURE_PDF: [u64; 11] = [
        0x200d_c9c7_cd54_9cbd, // 1: the PNG in a wider box
        0xe045_9691_934f_1fe9, // 2: the PNG in a taller box
        0xdcea_057d_62df_50cf, // 3: the JPEG
        0x0eb3_c651_f3e1_54ba, // 4: an empty image, a grey box with its word
        0x0eb3_c651_f3e1_54ba, // 5: not an image (page 4's: the same grey box in the same box)
        0x0eb3_c651_f3e1_54ba, // 6: declared too large (page 4's, as page 5)
        0xea75_a4d8_57fc_3e36, // 7: an empty image in a box smaller than its word
        0x1879_7c0e_152d_9db0, // 8: the PNG on a background
        0x043b_262a_8f1a_11a8, // 9: a hidden empty picture beside the PNG
        0xf03a_ae65_baa2_25d1, // 10: the PNG across the page's right edge
        0x31f9_97d3_9884_916c, // 11: the PNG in a box about two pixels by one
    ];

    /// A picture's SVG (at 72 dpi, its pictures drawn at that resolution) and vector PDF (at 150
    /// dpi) are byte for byte main's, page by page: eleven pages each. In a process of its own,
    /// told to use the built-in face before any text.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pictures_export_as_before() {
        if std::env::var_os("RUSTGIS_PICTURE_EXPORT_PIN_CHILD").is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "svg::tests::pictures_export_as_before", "--nocapture"])
                .env("RUSTGIS_PICTURE_EXPORT_PIN_CHILD", "1")
                .env("RUSTGIS_BUILTIN_FONTS", "1")
                .output()
                .unwrap();
            assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the test didn't run in the child process");
            return;
        }
        let info = PageInfo::default();
        let (mut svg, mut pdf) = (Vec::new(), Vec::new());
        for (i, (l, mut maps)) in crate::layout::picture_pin_pages().into_iter().enumerate() {
            let page = format!("page {}", i + 1);
            let written = layout_svg(&l, &mut maps, 72.0, &info).unwrap().0.into_bytes();
            svg.push((page.clone(), fnv(&written)));
            let (drawing, _) = crate::layout::render_drawing(&l, &mut maps, 150.0, &info).unwrap();
            let bytes = crate::pdf::write(&[crate::pdf::Page::drawing(drawing, l.width, l.height)], "Pictures");
            pdf.push((page, fnv(&bytes)));
        }
        let mut wrong = crate::layout::pin_mismatches("SVG", &svg, &PINNED_PICTURE_SVG);
        wrong.extend(crate::layout::pin_mismatches("PDF", &pdf, &PINNED_PICTURE_PDF));
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Two layouts drawn in one export (a report) say their SVG arrows are pictures in one notice
    /// that counts them and names each with its layout, though the arrows share an id.
    #[test]
    fn two_layouts_with_svg_arrows_of_one_id_say_they_are_pictures_in_one_notice() {
        let svg: std::sync::Arc<str> =
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><path d="M5 0 L10 9 L0 9 Z"/></svg>"#.into();
        let mut layouts = Vec::new();
        for name in ["First", "Second"] {
            let (mut layout, maps, frame) = page();
            layout.name = name.to_string();
            let mut arrow = ElementKind::north_arrow(frame);
            if let ElementKind::NorthArrow { svg: slot, .. } = &mut arrow {
                *slot = Some(svg.clone());
            }
            layout.add("N", (10.0, 10.0, 20.0, 30.0), arrow);
            layouts.push((layout, maps));
        }
        let ((), said) = crate::shadows_said(|| {
            for (layout, maps) in &mut layouts {
                layout_svg(layout, maps, 72.0, &PageInfo::default()).unwrap();
            }
        });
        let texts: Vec<&str> = said.notices.iter().map(|n| n.text.as_str()).filter(|t| t.contains("as a picture")).collect();
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(texts[0].starts_with("2 north-arrow SVG(s)"), "{texts:?}");
        assert!(texts[0].contains("in layout 'First'") && texts[0].contains("in layout 'Second'"), "{texts:?}");
    }
}
