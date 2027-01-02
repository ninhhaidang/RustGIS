//! A map frame's Format rows, its grid, extent indicator and border.

use super::*;
use crate::RustGisApp;
use crate::points::Unit;
use crate::widgets::Dragged;
use egui::{Ui, vec2};
use rustgis_engine::map::layout::{
    CoordFormat, Element, ElementKind, FrameShape, GRID_LABEL_INK, Grid, GridKind, GridStyle, LabelPosition, Layout, MAX_FRAME_SCALE,
    MAX_FRAME_SHAPE_BUFFER, MAX_GRID_WIDTH, MAX_GRIDS, MAX_SECTIONS, MAX_TICK_MM, MIN_FRAME_SCALE, Orientation, Section, SectionLine,
};
use serde_json::{Value, json};

/// A map frame's section lines (#2863), each with its name, direction, place and look, why it isn't
/// drawn when it isn't, and Remove; below them, the buttons that add one, whose direction is given
/// back when one is clicked. `update` sends a change.
fn section_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layout: &Layout,
    li: usize,
    id: u32,
    sections: &[Section],
    update: &dyn Fn(&mut RustGisApp, Value),
) -> Option<&'static str> {
    // On this thread: once per change (`LayoutView::section_gaps`), as the page itself is drawn, from
    // the same polygons as thinned for the frame and a bounded number of places for each name.
    let read = (rustgis_engine::map::source::generation(), rustgis_engine::render::fonts::font_generation());
    let of = (layout.instance_id(), app.session.revision, read);
    let gaps = match &app.layout.section_gaps {
        Some((was, gaps)) if *was == of => gaps.clone(),
        _ => {
            // Of the layout as it is now: a row above can have changed it since `layout` was taken.
            let layout = app.session.project.layouts.get(li).unwrap_or(layout);
            let gaps = std::rc::Rc::new(rustgis_engine::render::layout::sections_not_drawn(layout, &app.session.project.maps));
            app.layout.section_gaps = Some((of, gaps.clone()));
            gaps
        }
    };
    for s in sections {
        let set = |app: &mut RustGisApp, mut p: Value| {
            p["section"]["name"] = json!(s.name);
            update(app, p);
        };
        ui.push_id(("section", id, s.instance.id()), |ui| {
            egui::Grid::new("section_place").num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
                let label = ui.label(tl!("Name"));
                let key = (li, id, Field::Section(s.instance.id(), s.name.as_str().into()));
                let mut name = draft(app, &key, &s.name);
                // The box's own id, so the keys stay in this line's when an earlier one goes.
                let boxed =
                    egui::TextEdit::singleline(&mut name).id(egui::Id::unique(("section_name", layout.instance_id(), id, s.instance.id())));
                let r = ui.add(boxed.desired_width(60.0)).labelled_by(label.id);
                if r.lost_focus() {
                    if let Some(name) = send(app, &key, &s.name, name) {
                        set(app, json!({"section": {"newName": name}}));
                    }
                } else if r.has_focus() {
                    app.layout.typing.insert(key, name);
                }
                ui.end_row();
                let label = ui.label(tl!("Direction"));
                let shown = |line: &SectionLine| match line {
                    SectionLine::Horizontal(_) => tl!("Horizontal"),
                    SectionLine::Vertical(_) => tl!("Vertical"),
                    SectionLine::Line(_) => tl!("Line"),
                    SectionLine::Path(_) => tl!("Path"),
                };
                let at = s.line.at();
                let items = [SectionLine::Horizontal(at), SectionLine::Vertical(at)]
                    .map(|l| (shown(&l).to_string(), l == s.line, json!({"section": {"direction": l.code()}})));
                if let Some(p) = choice(ui, ("section_direction", id), label.id, shown(&s.line), &items) {
                    set(app, p);
                }
                ui.end_row();
                // A line over the ground keeps its own places: no one place to edit.
                let places = [("Longitude", 0, at.x, 180.0), ("Latitude", 1, at.y, 90.0)];
                for (text, axis, current, most) in places.into_iter().filter(|_| s.line.path().is_none()) {
                    let label = ui.label(tl!(text));
                    let mut v = current;
                    let drag = Dragged::lend(ui, egui::Id::unique(("section_drag", id, s.instance.id(), text)), &mut v);
                    let field = egui::DragValue::new(&mut v).update_while_editing(false).range(-most..=most).speed(0.01).max_decimals(5);
                    let r = ui.add(field.suffix("°")).labelled_by(label.id);
                    if drag.settled(ui, &r, &mut v) && (v - current).abs() > 1e-9 {
                        let mut to = [at.x, at.y];
                        to[axis] = v;
                        set(app, json!({"section": {"at": to}}));
                    }
                    ui.end_row();
                }
                let label = ui.label(tl!("Dash"));
                if let Some(dash) = dash_picked(ui, ("section_dash", id), s.dash, s.width, label.id) {
                    set(app, json!({"section": {"dash": dash}}));
                }
                ui.end_row();
            });
            let (least, most) = rustgis_engine::map::layout::SECTION_WIDTHS;
            let line = Outline {
                key: "section",
                drag: egui::Id::unique(("section_drag", id, s.instance.id(), "width")),
                color: s.color,
                width: s.width,
                range: least..=most,
            };
            outline_rows(app, ui, "section_look", line, None, &set);
            if let Some(gap) = gaps.iter().find(|g| g.frame == id && g.section == s.name && g.ticks.is_none()) {
                let why = if gap.names_only {
                    tl!("Its names aren't drawn: there is no room for them").to_string()
                } else {
                    crate::i18n::fmt("Not drawn: {why}", &[("why", tl_raw!(gap.why))])
                };
                ui.label(egui::RichText::new(why).size(11.5).color(ui.visuals().warn_fg_color));
            }
            if ui.button(tl!("Remove Section Line")).clicked() {
                set(app, json!({"section": {"remove": true}}));
            }
        });
        ui.separator();
    }
    let mut add = None;
    ui.add_enabled_ui(sections.len() < MAX_SECTIONS, |ui| {
        ui.horizontal_wrapped(|ui| {
            for (text, direction) in [("Add Horizontal", "horizontal"), ("Add Vertical", "vertical")] {
                let hint = tl!("A line across the frame through its centre's place, named at both ends.");
                if ui.button(tl!(text)).on_hover_text(hint).clicked() {
                    add = Some(direction);
                }
            }
        });
    });
    add
}

/// The options of a map frame's grid; `set` sends the changed ones. A frame with one
/// grid or none (`alone`) turns it on and off here (`set` of `false` removes it).
fn grid_properties(
    app: &mut RustGisApp,
    ui: &mut Ui,
    grid: Option<&Grid>,
    (li, id, layout_id): (usize, u32, u64),
    alone: bool,
    set: &dyn Fn(&mut RustGisApp, Value),
) {
    let mut on = grid.is_some();
    if alone && ui.checkbox(&mut on, tl!("Show grid")).changed() {
        // What is being typed goes to the grid before it goes, as Remove Grid does.
        if let (false, Some(g)) = (on, grid) {
            crate::layoutview::save_fields(app, vec![(li, id, Field::Grid(g.instance.id()))]);
        }
        set(app, json!(on));
    }
    let Some(g) = grid else { return };
    // The grid's widgets are its own, not its place's (#4353).
    let uid = g.instance.id();
    // Nor its header's, which goes when one grid is left: a number being typed stays.
    let own = egui::UiBuilder::new().scope_id(egui::Id::unique(("grid_scope", layout_id, id, uid)));
    ui.scope_builder(own, |ui| grid_fields(app, ui, g, (li, id, layout_id), set));
}

/// The controls of a grid that is on, inside its own scope.
fn grid_fields(app: &mut RustGisApp, ui: &mut Ui, g: &Grid, (li, id, layout_id): (usize, u32, u64), set: &dyn Fn(&mut RustGisApp, Value)) {
    let uid = g.instance.id();
    // Each number kept across a drag until it is let go (#607).
    let key = |field: &str| egui::Id::unique(("grid_drag", id, uid, field));
    let measured = g.kind == GridKind::Measured;
    egui::Grid::new(("grid_props", id, uid)).num_columns(2).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
        // Latitudes and longitudes, or eastings and northings (ArcGIS Pro's measured grid).
        let input_label = ui.label(tl!("Type"));
        egui::ComboBox::from_id_salt(("grid_kind", id, uid))
            .selected_text(tl!(g.kind.label()))
            .show_ui(ui, |ui| {
                for v in GridKind::ALL {
                    if ui.selectable_label(g.kind == v, tl!(v.label())).clicked() && g.kind != v {
                        set(app, json!({"type": v.code()}));
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        if measured {
            crs_row(app, ui, g, (li, id, layout_id), set);
        }
        // The step between the lines up (longitudes, eastings), then the one across, which an MGRS
        // grid hasn't: 0 there takes the first's.
        let (most, speed) = if measured {
            (rustgis_engine::map::layout::MAX_MEASURED_STEP, 10.0)
        } else {
            (rustgis_engine::map::layout::MAX_GRATICULE_STEP, 0.05)
        };
        for (name, param, current) in [(tl!("Interval"), "step", g.step), (tl!("Interval across"), "stepY", g.step_y.unwrap_or(0.0))] {
            if param == "stepY" && g.mgrs {
                continue;
            }
            let input_label = ui.label(name);
            let mut step = current;
            let drag = Dragged::lend(ui, key(param), &mut step);
            let none = if param == "stepY" { tl!("Same") } else { tl!("Auto") };
            let r = ui
                .add(
                    egui::DragValue::new(&mut step)
                        .update_while_editing(false)
                        .range(0.0..=most)
                        .speed(speed)
                        .max_decimals(4)
                        .custom_formatter(|v, _| {
                            if v <= 0.0 {
                                none.to_string()
                            } else if measured {
                                // (The system's units: metres for UTM.)
                                format!("{v}")
                            } else {
                                format!("{v}°")
                            }
                        }),
                )
                .on_hover_text(if measured { tl!("In the coordinate system's units: metres for UTM.") } else { tl!("In degrees.") })
                .labelled_by(input_label.id);
            if drag.settled(ui, &r, &mut step) && (step - current).abs() > 1e-9 {
                set(app, json!({ param: step }));
            }
            ui.end_row();
        }
        let input_label = ui.label(tl!("Style"));
        egui::ComboBox::from_id_salt(("grid_style", id, uid))
            .selected_text(tl!(g.style.label()))
            .show_ui(ui, |ui| {
                for v in GridStyle::ALL {
                    if ui.selectable_label(g.style == v, tl!(v.label())).clicked() && g.style != v {
                        set(app, json!({"style": v.code()}));
                    }
                }
            })
            .response
            .labelled_by(input_label.id);
        ui.end_row();
        ui.label(tl!("Color"));
        let (resp, picked) = crate::widgets::rgba_button(ui, g.color);
        if let Some(c) = picked {
            crate::widgets::one_step_per_press(app, &resp);
            set(app, json!({"color": c.hex()}));
        }
        ui.end_row();
        let input_label = ui.label(tl!("Line width"));
        let mut w = g.width;
        let drag = Dragged::lend(ui, key("width"), &mut w);
        let r = ui
            .add(
                egui::DragValue::new(&mut w)
                    .update_while_editing(false)
                    .range(0.0..=MAX_GRID_WIDTH)
                    .speed(0.05)
                    .max_decimals(2)
                    .suffix(Unit::SymbolPt.suffix()),
            )
            .labelled_by(input_label.id);
        let r = Unit::SymbolPt.hint(r);
        if drag.settled(ui, &r, &mut w) && (w - g.width).abs() > 1e-9 {
            set(app, json!({"width": w}));
        }
        ui.end_row();
        if g.style.ticks() {
            let input_label = ui.label(tl!("Tick length"));
            let mut t = g.tick_length;
            let drag = Dragged::lend(ui, key("tickLength"), &mut t);
            let r = ui
                .add(
                    egui::DragValue::new(&mut t)
                        .update_while_editing(false)
                        .range(0.0..=MAX_TICK_MM)
                        .speed(0.1)
                        .max_decimals(1)
                        .suffix(" mm"),
                )
                .labelled_by(input_label.id);
            if drag.settled(ui, &r, &mut t) && (t - g.tick_length).abs() > 1e-9 {
                set(app, json!({"tickLength": t}));
            }
            ui.end_row();
        }
        let input_label = ui.label(tl!("Labels"));
        let mut labels = g.labels;
        if ui.checkbox(&mut labels, "").labelled_by(input_label.id).changed() {
            set(app, json!({"labels": labels}));
        }
        ui.end_row();
        if !g.labels {
            return;
        }
        // Its labels' points; their room from the edge and MGRS squares' names follow (#2581).
        if let Some(pt) = text_size_row(ui, tl!("Label size"), key("labelSize"), g.label_size) {
            set(app, json!({"labelSize": pt}));
        }
        // On unless turned off: left as it is, the labels' usual white border.
        crate::textform::halo_rows(app, ui, key("halo"), &g.halo, GRID_LABEL_INK, &|app, options| set(app, options));
        if measured {
            let input_label = ui.label(tl!("MGRS labels"));
            let mut mgrs = g.mgrs;
            if ui
                .checkbox(&mut mgrs, "")
                .labelled_by(input_label.id)
                .on_hover_text(tl!(
                    "Each 100 km square named with its grid zone designation (32T MT), and the lines by their kilometres' last two digits. The grid is in a WGS 84 UTM zone: the one given, else the map's, else the one at the frame's centre."
                ))
                .changed()
            {
                set(app, json!({"mgrs": mgrs}));
            }
            ui.end_row();
            // (MGRS labels are short already.)
            if !g.mgrs {
                let input_label = ui.label(tl!("Short labels"));
                let mut short = g.short;
                if ui
                    .checkbox(&mut short, "")
                    .labelled_by(input_label.id)
                    .on_hover_text(tl!("The kilometres' last two digits, as topographic maps print them: 43 for 543000."))
                    .changed()
                {
                    set(app, json!({"short": short}));
                }
                ui.end_row();
            }
        } else {
            // Degrees: decimal or degrees, minutes and seconds, with hemisphere letters or signs.
            ui.label(tl!("Format"));
            ui.horizontal(|ui| {
                for (label, v, code) in [("Decimal", CoordFormat::Decimal, "decimal"), ("DMS", CoordFormat::Dms, "dms")] {
                    if ui.selectable_label(g.format == v, tl!(label)).clicked() && g.format != v {
                        set(app, json!({"format": code}));
                    }
                }
            });
            ui.end_row();
            let input_label = ui.label(tl!("N/S/E/W"));
            let mut hemi = g.hemisphere;
            if ui
                .checkbox(&mut hemi, "")
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Off, west and south are negative: -112.5°."))
                .changed()
            {
                set(app, json!({"hemisphere": hemi}));
            }
            ui.end_row();
        }
        // Two rows, so the four edges fit the panel's width.
        let e = g.edges;
        let all = [("Top", "top", e.top), ("Bottom", "bottom", e.bottom), ("Left", "left", e.left), ("Right", "right", e.right)];
        for (row, label) in [(0, tl!("Edges")), (2, "")] {
            ui.label(label);
            ui.horizontal(|ui| {
                for (i, (label, _, shown)) in all.iter().enumerate().skip(row).take(2) {
                    if ui.selectable_label(*shown, tl!(label)).clicked() {
                        let names: Vec<&str> = all
                            .iter()
                            .enumerate()
                            .filter(|(j, (_, _, s))| if *j == i { !*s } else { *s })
                            .map(|(_, (_, n, _))| *n)
                            .collect();
                        set(app, json!({"edges": names}));
                    }
                }
            });
            ui.end_row();
        }
        let at_label = ui.label(tl!("Labels at"));
        let choices = ui.horizontal(|ui| {
            let outside = g.label_position == LabelPosition::Outside;
            for (label, v) in [(tl!("Inside"), false), (tl!("Outside"), true)] {
                if ui.selectable_label(outside == v, label).clicked() && outside != v {
                    set(app, json!({"labelPosition": if v { "outside" } else { "inside" }}));
                }
            }
        });
        choices.response.labelled_by(at_label.id);
        ui.end_row();
        ui.label(tl!("Side labels"));
        ui.horizontal(|ui| {
            let vertical = g.label_orientation == Orientation::Vertical;
            for (label, v) in [("Horizontal", false), ("Vertical", true)] {
                if ui.selectable_label(vertical == v, tl!(label)).clicked() && vertical != v {
                    set(app, json!({"labelOrientation": if v { "vertical" } else { "horizontal" }}));
                }
            }
        });
        ui.end_row();
    });
}

/// A measured grid's coordinate system, typed (EPSG:25832, WKT or a PROJ string) and set when the
/// field is left; empty is the map's when projected, else the UTM zone at the frame's centre.
fn crs_row(app: &mut RustGisApp, ui: &mut Ui, g: &Grid, (li, id, layout_id): (usize, u32, u64), set: &dyn Fn(&mut RustGisApp, Value)) {
    let input_label = ui.label(tl!("Coordinate system"));
    let key = (li, id, Field::Grid(g.instance.id()));
    let current = g.crs.clone().unwrap_or_default();
    let mut buf = draft(app, &key, &current);
    let (hint, help) = if g.mgrs {
        (
            tl!("The map's UTM zone, else the frame's"),
            tl!(
                "A WGS 84 UTM zone for MGRS labels, by its EPSG code (32632); empty: the map's when it is one, else the zone at the frame's centre."
            ),
        )
    } else {
        (
            tl!("The map's, else its UTM zone"),
            tl!("EPSG:25832, WKT or a PROJ string; empty: the map's when projected, else the UTM zone at the frame's centre."),
        )
    };
    // The box's own id, so the keys stay in this grid's when an earlier one goes.
    let boxed = egui::TextEdit::singleline(&mut buf).id(egui::Id::unique(("grid_crs", layout_id, id, g.instance.id())));
    let r = ui.add(boxed.hint_text(hint).desired_width(150.0)).labelled_by(input_label.id).on_hover_text(help);
    if r.lost_focus() {
        if let Some(crs) = send(app, &key, &current, buf.trim().to_string()) {
            set(app, json!({"crs": crs}));
        }
    } else if r.has_focus() {
        app.layout.typing.insert(key, buf);
    }
    ui.end_row();
}

/// A map frame's rows in the grid.
pub(super) fn frame_rows(app: &mut RustGisApp, ui: &mut Ui, li: usize, e: &Element, update: &dyn Fn(&mut RustGisApp, Value)) {
    let ElementKind::MapFrame { map, scale, bearing, pitch, shape, .. } = &e.kind else { return };
    let id = e.id;
    let drag_key = |field: &str| number_key(li, id, field);
    let input_label = ui.label(tl!("Map"));
    let maps: Vec<String> = app.session.project.maps.iter().map(|m| m.name.clone()).collect();
    egui::ComboBox::from_id_salt(("frame_map", id))
        .selected_text(crate::i18n::shaped(map))
        .show_ui(ui, |ui| {
            for m in maps {
                if ui.selectable_label(m == *map, crate::i18n::shaped(&m)).clicked() {
                    update(app, json!({"map": m}));
                }
            }
        })
        .response
        .labelled_by(input_label.id);
    ui.end_row();
    frame_theme_row(app, ui, id, (map, e.kind.theme()), update);
    frame_shape_rows(app, ui, (li, id), map, shape, update);
    let input_label = ui.label(tl!("Scale 1:"));
    let mut sc = *scale;
    let speed = sc * 0.01;
    // Below 1:10, tenths: 1:0.5 is a frame at 2:1 (#902).
    let decimals = if sc < 10.0 { 1 } else { 0 };
    let drag = Dragged::lend(ui, drag_key("scale"), &mut sc);
    let r = ui
        .add(
            egui::DragValue::new(&mut sc)
                .update_while_editing(false)
                .range(MIN_FRAME_SCALE..=MAX_FRAME_SCALE)
                .speed(speed)
                .max_decimals(decimals),
        )
        .labelled_by(input_label.id);
    if drag.settled(ui, &r, &mut sc) && (sc / scale - 1.0).abs() > 1e-3 {
        update(app, json!({"scale": sc}));
    }
    ui.end_row();
    // Turned and tilted as the map view is (Ctrl+drag there; Shift+arrows).
    for (label, key, current, range) in [("Bearing", "bearing", *bearing, -180.0..=180.0), ("Pitch", "pitch", *pitch, 0.0..=85.0)] {
        let input_label = ui.label(tl!(label));
        let mut v = current;
        let drag = Dragged::lend(ui, drag_key(key), &mut v);
        let r = ui
            .add(egui::DragValue::new(&mut v).update_while_editing(false).range(range).speed(0.5).max_decimals(1).suffix("°"))
            .labelled_by(input_label.id);
        if drag.settled(ui, &r, &mut v) && (v - current).abs() > 1e-6 {
            update(app, json!({key: v}));
        }
        ui.end_row();
    }
    ui.label("");
    let mut drawn = !e.kind.hides_graticule();
    let r = ui.checkbox(&mut drawn, tl!("Map graticule")).on_hover_text(tl!("The map's own graticule, where the map view has it on."));
    if r.changed() {
        update(app, json!({"mapGraticule": drawn}));
    }
    ui.end_row();
}

/// The map theme a map frame follows (#4887), where its map has one to pick or it follows one.
fn frame_theme_row(
    app: &mut RustGisApp,
    ui: &mut Ui,
    id: u32,
    (map, theme): (&str, Option<&str>),
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let map = app.session.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map));
    let themes: Vec<String> = map.map(|m| m.themes.iter().map(|t| t.name.clone()).collect()).unwrap_or_default();
    if themes.is_empty() && theme.is_none() {
        return;
    }
    let input_label = ui.label(tl!("Map theme"));
    egui::ComboBox::from_id_salt(("frame_theme", id))
        .selected_text(theme.map_or_else(|| tl!("None (as the map)").into(), crate::i18n::shaped))
        .show_ui(ui, |ui| {
            if ui.selectable_label(theme.is_none(), tl!("None (as the map)")).clicked() {
                update(app, json!({"theme": null}));
            }
            for t in &themes {
                if ui.selectable_label(theme == Some(t), crate::i18n::shaped(t)).clicked() {
                    update(app, json!({"theme": t}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("The frame shows the layers this theme records as shown, whatever the map view shows."));
    ui.end_row();
}

/// A map frame's shape (#3457): a rectangle, circle or ellipse, or the polygons of one of its map's
/// layers, those a filter picks when one is typed, grown or shrunk by a buffer. A polygon or lasso
/// is drawn with the layout's tools, so it is shown here but not offered. The layers offered are
/// those a frame can take its shape from, as a block diagram takes polygons (`walls_layer`):
/// polygons, held whole, and the only layer of their name.
fn frame_shape_rows(
    app: &mut RustGisApp,
    ui: &mut Ui,
    (li, id): (usize, u32),
    map: &str,
    shape: &FrameShape,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let input_label = ui.label(tl!("Shape"));
    let layers: Vec<String> = app
        .session
        .project
        .maps
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(map))
        .map(|m| {
            m.layers.iter().filter(|l| rustgis_engine::render::terrain::walls_layer(m, &l.name).is_some()).map(|l| l.name.clone()).collect()
        })
        .unwrap_or_default();
    let current = match shape {
        FrameShape::Rectangle => tl!("Rectangle").to_string(),
        FrameShape::Circle => tl!("Circle").to_string(),
        FrameShape::Ellipse => tl!("Ellipse").to_string(),
        FrameShape::Polygon(_) => tl!("Polygon").to_string(),
        FrameShape::Layer { layer, .. } => crate::i18n::fmt("Polygons of {layer}", &[("layer", layer.as_str())]),
    };
    egui::ComboBox::from_id_salt(("frame_shape", id))
        .selected_text(current)
        .show_ui(ui, |ui| {
            for (label, name, own) in [
                (tl!("Rectangle"), "rectangle", FrameShape::Rectangle),
                (tl!("Circle"), "circle", FrameShape::Circle),
                (tl!("Ellipse"), "ellipse", FrameShape::Ellipse),
            ] {
                if ui.selectable_label(*shape == own, label).clicked() {
                    update(app, json!({"shape": name}));
                }
            }
            // Another layer keeps the buffer.
            let buffer = match shape {
                FrameShape::Layer { buffer, .. } => *buffer,
                _ => 0.0,
            };
            for layer in &layers {
                let on = matches!(shape, FrameShape::Layer { layer: l, .. } if l.eq_ignore_ascii_case(layer));
                let label = crate::i18n::fmt("Polygons of {layer}", &[("layer", layer.as_str())]);
                // Its own layer picked again keeps its filter.
                if ui.selectable_label(on, label).clicked() && !on {
                    update(app, json!({"shape": {"layer": layer, "buffer": buffer}}));
                }
            }
        })
        .response
        .labelled_by(input_label.id)
        .on_hover_text(tl!("A polygon layer of the frame's map gives the frame its outline, following the map."));
    ui.end_row();
    // Which of its polygons, in the language of queries; empty: all of them.
    if let FrameShape::Layer { layer, filter, buffer, selected_only } = shape {
        // With the shape as it is now: a filter sent earlier in this same frame is kept.
        let now = |app: &RustGisApp| match app.session.project.layouts.get(li).and_then(|l| l.element(id)).map(|e| &e.kind) {
            Some(ElementKind::MapFrame { shape: FrameShape::Layer { layer, filter, buffer, selected_only }, .. }) => {
                Some(json!({"layer": layer, "where": filter, "buffer": buffer, "selectedOnly": selected_only}))
            }
            _ => None,
        };
        let input_label = ui.label(tl!("Filter"));
        let current = filter.clone().unwrap_or_default();
        let hint = tl!("All its polygons");
        if let Some(typed) = hinted_text_field(app, ui, (li, id, super::SHAPE_FILTER), &current, false, Some(hint), input_label.id) {
            update(app, json!({"shape": {"layer": layer, "where": typed, "buffer": buffer, "selectedOnly": selected_only}}));
        }
        ui.end_row();
        let input_label = ui.label(tl!("Selected only"));
        let mut only = *selected_only;
        let hover = tl!("Only the layer's selected features");
        if ui.checkbox(&mut only, "").labelled_by(input_label.id).on_hover_text(hover).changed()
            && let Some(mut shape) = now(app)
        {
            shape["selectedOnly"] = json!(only);
            update(app, json!({"shape": shape}));
        }
        ui.end_row();
        // How far the outline is widened on the page, or narrowed when negative.
        let input_label = ui.label(tl!("Buffer"));
        let mut b = *buffer;
        let drag = Dragged::lend(ui, number_key(li, id, "shapeBuffer"), &mut b);
        let most = MAX_FRAME_SHAPE_BUFFER;
        let r = ui
            .add(egui::DragValue::new(&mut b).update_while_editing(false).range(-most..=most).speed(0.1).max_decimals(1).suffix(" mm"))
            .labelled_by(input_label.id)
            .on_hover_text(tl!("Widens the outline by this much on the page, or narrows it when negative."));
        if drag.settled(ui, &r, &mut b)
            && (b - buffer).abs() > 1e-6
            && let Some(mut shape) = now(app)
        {
            shape["buffer"] = json!(b);
            update(app, json!({"shape": shape}));
        }
        ui.end_row();
    }
}

/// A map frame's grid, extent indicator and border, below the grid.
pub(super) fn frame_sections(
    app: &mut RustGisApp,
    ui: &mut Ui,
    layout: &Layout,
    li: usize,
    e: &Element,
    update: &dyn Fn(&mut RustGisApp, Value),
) {
    let id = e.id;
    let drag_key = |field: &str| number_key(li, id, field);
    if let ElementKind::MapFrame { .. } = &e.kind {
        ui.add_space(4.0);
        let grids: Vec<Grid> = e.kind.grid_list().take(MAX_GRIDS).cloned().collect();
        egui::CollapsingHeader::new(tl!("Grid")).id_salt(("frame_grid", id)).default_open(!grids.is_empty()).show(ui, |ui| {
            // The first grid's changes are sent as a frame's only grid's always were, without "index".
            let set = |app: &mut RustGisApp, n: usize, mut g: Value| {
                if n > 0 {
                    // A later grid is named: without a place the change would land on the first.
                    let Some(options) = g.as_object_mut() else { return };
                    options.insert("index".into(), n.into());
                }
                update(app, json!({"grid": g}));
            };
            if grids.len() < 2 {
                grid_properties(app, ui, grids.first(), (li, id, layout.instance_id()), true, &|app, g| set(app, 0, g));
            } else {
                let mut removed = false;
                for (n, g) in grids.iter().enumerate() {
                    if removed {
                        break;
                    }
                    let title = crate::i18n::fmt("Grid {n}", &[("n", &(n + 1).to_string())]);
                    egui::CollapsingHeader::new(title).id_salt(("frame_grid_n", id, g.instance.id())).default_open(true).show(ui, |ui| {
                        if ui.button(crate::i18n::fmt("Remove Grid {n}", &[("n", &(n + 1).to_string())])).clicked() {
                            // What is being typed goes to its grid first, while it is there.
                            let keys: Vec<_> = grids.iter().map(|g| (li, id, Field::Grid(g.instance.id()))).collect();
                            crate::layoutview::save_fields(app, keys.clone());
                            let off = json!({"layout": li, "kind": "grid", "frame": id, "index": n, "off": true});
                            // A later grid's refused text stays with it, to be corrected: its row
                            // isn't drawn again this frame, so it is kept by `save_drafts` all the same.
                            if app.run("layout.addElement", off).is_ok() {
                                for key in &keys {
                                    if let Some(sent) = app.layout.sent.get_mut(key) {
                                        sent.drawn = true;
                                    }
                                }
                            }
                            removed = true;
                        }
                        // The grids moved up: their rows are drawn again from the next frame.
                        if removed {
                            return;
                        }
                        grid_properties(app, ui, Some(g), (li, id, layout.instance_id()), false, &|app, g| set(app, n, g));
                    });
                }
            }
            if (1..MAX_GRIDS).contains(&grids.len()) && ui.button(tl!("Add Grid")).clicked() {
                set(app, grids.len(), json!({}));
            }
        });
    }
    if let ElementKind::MapFrame { sections, .. } = &e.kind {
        ui.add_space(4.0);
        egui::CollapsingHeader::new(tl!("Section Lines")).id_salt(("frame_sections", id)).default_open(!sections.is_empty()).show(
            ui,
            |ui| {
                if let Some(direction) = section_rows(app, ui, layout, li, id, sections, &update) {
                    let _ = app.run("layout.addElement", json!({"layout": li, "kind": "section", "frame": id, "direction": direction}));
                }
            },
        );
    }
    // The extent indicators this frame draws (other frames' extents): each one's colour and
    // width. Several are told apart by `of`; a frame's only one is changed without it.
    let indicators = e.kind.extent_indicators();
    if !indicators.is_empty() {
        let several = indicators.len() > 1;
        let title = if several { tl!("Extent Indicators") } else { tl!("Extent Indicator") };
        ui.add_space(4.0);
        egui::CollapsingHeader::new(title).id_salt(("frame_indicator", id)).default_open(true).show(ui, |ui| {
            for i in &indicators {
                let mut other = layout.element(i.of).map_or_else(|| i.of.to_string(), |o| o.name.clone());
                if several {
                    // Frames often share a name: the id tells the rows apart, as in the menu.
                    other = format!("{other} ({})", i.of);
                }
                ui.label(egui::RichText::new(crate::i18n::fmt("Outlines {frame}", &[("frame", &other)])).size(11.5));
                let of = i.of;
                let one = |app: &mut RustGisApp, mut change: Value| {
                    if several {
                        change["extentIndicator"]["of"] = json!(of);
                    }
                    update(app, change);
                };
                let range = rustgis_engine::map::layout::MIN_INDICATOR_WIDTH..=rustgis_engine::map::layout::MAX_INDICATOR_WIDTH;
                let drag = drag_key(&format!("extentWidth{of}"));
                let line = Outline { key: "extentIndicator", drag, color: i.color, width: i.width, range };
                outline_rows(app, ui, ("indicator_props", id, of), line, None, &one);
                // What the outline encloses, under it (#4019): off, or a colour (the outline's, a
                // quarter solid, to begin with).
                ui.horizontal_wrapped(|ui| {
                    let mut filled = i.fill.is_some();
                    let check = ui.checkbox(&mut filled, tl!("Fill"));
                    if check.changed() {
                        let start = rustgis_engine::map::Rgba([i.color.0[0], i.color.0[1], i.color.0[2], 0x40]);
                        one(app, json!({"extentIndicator": {"fill": filled.then(|| start.hex())}}));
                    }
                    if let Some(fill) = i.fill {
                        // The fill's colour; its alpha is the opacity, so a clear fill draws nothing.
                        let (resp, picked) = crate::widgets::rgba_button(ui, fill);
                        let resp = resp.labelled_by(check.id);
                        if let Some(c) = picked {
                            crate::widgets::one_step_per_press(app, &resp);
                            one(app, json!({"extentIndicator": {"fill": c.hex()}}));
                        }
                    }
                });
                ui.push_id(of, |ui| {
                    if ui.button(tl!("Remove Extent Indicator")).clicked() {
                        let remove = if several { json!({"of": of, "remove": true}) } else { json!(false) };
                        update(app, json!({"extentIndicator": remove}));
                    }
                });
            }
            let mut numbered = e.kind.numbers_extents();
            if ui.checkbox(&mut numbered, tl!("Number them")).changed() {
                update(app, json!({"extentNumbers": numbered}));
            }
        });
    }
    // Its border along its shape (#2557): its colour and width, 0 for none.
    if let ElementKind::MapFrame { border_color, border_width, .. } = &e.kind {
        ui.add_space(4.0);
        egui::CollapsingHeader::new(tl!("Border")).id_salt(("frame_border", id)).show(ui, |ui| {
            let range = 0.0..=rustgis_engine::map::layout::MAX_FRAME_BORDER_WIDTH;
            let line = Outline { key: "border", drag: drag_key("borderWidth"), color: *border_color, width: *border_width, range };
            outline_rows(app, ui, ("border_props", id), line, Some(tl!("0 draws no border")), &update);
            if e.kind.has_custom_border() && ui.button(tl!("Default Border")).clicked() {
                update(app, json!({"border": null}));
            }
        });
    }
}
