//! The Profile pane's Add to Layout (#5194): the line it has profiled put on a layout as a path
//! section of a map frame, with its profile as a free element, in one undo step.

use rustgis_engine::data::{Dataset, Geometry};
use rustgis_engine::geom::{Coord, METRES_PER_FOOT};
use rustgis_engine::map::Layer;
use rustgis_engine::map::layout::{ElementKind, Layout, MAX_SECTION_VERTICES, PROFILE_GAP, Section};
use serde_json::{Value, json};

use crate::RustGisApp;

/// What the Profile pane's profile was asked of: enough to find its line again.
#[derive(Clone)]
pub struct ProfileSource {
    /// The `profile.*` command and its parameters, a selected line noted by its row.
    command: &'static str,
    params: Value,
    /// The map it was profiled on.
    map: String,
    /// The project it was profiled in ([`rustgis_engine::Session::opened`]).
    opened: u64,
    /// The raster's and the line layer's ids: a name can be given to another layer since.
    layers: (Option<u32>, Option<u32>),
}

impl ProfileSource {
    /// Of `command` run with `params` now: a line layer's selected line is noted, as the selection
    /// can change before the profile is put on a layout.
    pub(crate) fn of(app: &RustGisApp, command: &'static str, params: &Value) -> ProfileSource {
        let map = app.session.map();
        let mut params = params.clone();
        let line = params.get("lines").and_then(Value::as_str).and_then(|n| map.layer_by_name(n));
        // All Selected shows the first of the selected lines it can profile, and reads no "row".
        let all = command == "profile.alongSelected";
        let row = line.and_then(|l| if all { first_profiled(l) } else { l.selection.first().copied() });
        if let (Some(row), Some(object)) = (row, params.as_object_mut())
            && (all || object.get("row").is_none_or(Value::is_null))
        {
            object.insert("row".into(), json!(row));
        }
        // A command run by id can name its raster by number: the element is given its name.
        let given =
            params.get("layer").and_then(|v| v.as_u64().or_else(|| v.as_str().filter(|s| map.layer_by_name(s).is_none())?.parse().ok()));
        let raster = given.and_then(|id| u32::try_from(id).ok()).and_then(|id| map.layer(id));
        if let (Some(raster), Some(object)) = (raster, params.as_object_mut()) {
            object.insert("layer".into(), json!(raster.name));
        }
        let id = |key: &str| params.get(key).and_then(Value::as_str).and_then(|n| map.layer_by_name(n)).map(|l| l.id);
        let layers = (id("layer"), id("lines"));
        ProfileSource { command, params, map: map.name.clone(), opened: app.session.opened, layers }
    }

    /// Whether the project it was profiled in is still the open one.
    pub(crate) fn of_project(&self, opened: u64) -> bool {
        self.opened == opened
    }
}

/// The row of the first selected line of `l` that `profile.alongSelected` profiles: a line of two
/// vertices or more that can be given in longitude/latitude.
fn first_profiled(l: &Layer) -> Option<usize> {
    let to = l.dataset.lonlat_conversion().ok()?;
    l.selection.iter().copied().find(|&row| {
        let feature = l.dataset.features.row(row);
        let geometry = feature.as_ref().and_then(|f| f.geometry());
        geometry.is_some_and(|g| {
            let Geometry::Line(parts) = &*g else { return false };
            let vertices: usize = parts.iter().map(Vec::len).sum();
            // Past a path section's most it isn't converted on the UI thread: it is noted, and
            // Add to Layout says it is too long.
            vertices > 1 && (vertices > MAX_SECTION_VERTICES || Dataset::converted_to_lonlat(&to, &g).is_some())
        })
    })
}

/// A profile's height on a layout page at most (mm), and at most this share of the page's.
const HIGH_MM: f64 = 40.0;
const HIGH_SHARE: f64 = 0.25;

/// The line `source` profiled, if it is still the one `profile` shows.
fn line(app: &RustGisApp, source: &ProfileSource, profile: &Value) -> Result<Vec<Coord>, String> {
    if !source.of_project(app.session.opened) {
        return Err(crate::i18n::fmt("the project has changed since this profile: profile the line again", &[]));
    }
    if !app.session.map().name.eq_ignore_ascii_case(&source.map) {
        return Err(crate::i18n::fmt("this profile is of map '{map}': show that map first", &[("map", &source.map)]));
    }
    let raster = source.params["layer"].as_str().unwrap_or_default();
    let same = |name: &str, id: Option<u32>| app.session.map().layer_by_name(name).filter(|l| Some(l.id) == id);
    if !same(raster, source.layers.0).is_some_and(|l| l.is_raster()) {
        return Err(crate::i18n::fmt("the raster '{raster}' is gone: profile the line again", &[("raster", raster)]));
    }
    // (A line layer that is gone altogether is said by `profiled_path`.)
    if let Some(name) = source.params.get("lines").and_then(Value::as_str)
        && app.session.map().layer_by_name(name).is_some()
        && same(name, source.layers.1).is_none()
    {
        return Err(crate::i18n::fmt("the line layer '{layer}' is another one now: profile the line again", &[("layer", name)]));
    }
    let path = rustgis_engine::cmd::workspace::profiled_path(&app.session, source.command, &source.params)?;
    // The samples run from the line's first vertex to its last: an edit since would part them.
    let samples = profile["samples"].as_array().map(Vec::as_slice).unwrap_or_default();
    for (sample, vertex) in [(samples.first(), path.first()), (samples.last(), path.last())] {
        let at = sample.and_then(|s| Option::zip(s["lon"].as_f64(), s["lat"].as_f64()));
        if let (Some((x, y)), Some(v)) = (at, vertex)
            && ((x - v.x + 180.0).rem_euclid(360.0) - 180.0).abs().max((y - v.y).abs()) > 1e-6
        {
            return Err(crate::i18n::fmt("the line has changed since it was profiled: profile it again", &[]));
        }
    }
    Ok(path)
}

/// The frame of `layout` showing map `map` that the section goes on: the first unlocked one, else
/// the first, whose lock the command then says.
fn frame<'a>(layout: &'a Layout, map: &str) -> Option<&'a rustgis_engine::map::layout::Element> {
    let shows =
        |e: &&rustgis_engine::map::layout::Element| matches!(&e.kind, ElementKind::MapFrame { map: m, .. } if m.eq_ignore_ascii_case(map));
    layout.elements.iter().filter(shows).find(|e| !e.locked).or_else(|| layout.elements.iter().find(shows))
}

/// Puts the profiled line and its profile on layout `li`, as one `script.run`; says what was done,
/// or why nothing was.
pub(crate) fn add(app: &mut RustGisApp, li: usize, source: &ProfileSource, profile: &Value) {
    let done = script(app, li, source, profile)
        .and_then(|(script, layout, over)| app.run("script.run", json!({"script": script})).map(|_| (layout, over)));
    app.ws.message = Some(match done {
        Ok((layout, false)) => (crate::i18n::fmt("Added to layout {layout}", &[("layout", &layout)]), false),
        Ok((layout, true)) => {
            (crate::i18n::fmt("Added to layout {layout}, over its map frame: there is no room under it", &[("layout", &layout)]), false)
        }
        Err(e) => (e, true),
    });
}

/// The two commands that add them to layout `li`, its name, and whether the profile goes over its
/// frame.
fn script(app: &RustGisApp, li: usize, source: &ProfileSource, profile: &Value) -> Result<(String, String, bool), String> {
    // On the window's thread: one line, of at most a path section's vertices once it is taken.
    let path = line(app, source, profile)?;
    let layout = app.session.project.layouts.get(li).ok_or_else(no_layout)?;
    let frame = frame(layout, &source.map).ok_or_else(|| {
        let args = [("layout", layout.name.as_str()), ("map", source.map.as_str())];
        crate::i18n::fmt("layout '{layout}' has no map frame of map '{map}': add one first", &args)
    })?;
    let ElementKind::MapFrame { sections, .. } = &frame.kind else { return Err(crate::i18n::fmt("that isn't a map frame", &[])) };
    let name = Section::free_name(sections).unwrap_or_default();
    let high = HIGH_MM.min(layout.height * HIGH_SHARE);
    let under = frame.y + frame.h + PROFILE_GAP;
    let over = under + high > layout.height;
    // Over a frame shorter than it, near the page's foot, it still ends on the page.
    let y = if over { (frame.y + frame.h - high - PROFILE_GAP).max(frame.y).min(layout.height - high) } else { under };
    let points: Vec<[f64; 2]> = path.iter().map(|c| [c.x, c.y]).collect();
    let mut section = json!({"layout": li, "kind": "section", "frame": frame.id, "direction": "path", "points": points});
    if let Some(object) = section.as_object_mut().filter(|_| !name.is_empty()) {
        object.insert("name".into(), json!(name));
    }
    let mut add = json!({"layout": li, "kind": "profile", "frame": frame.id, "section": name,
        "layer": source.params["layer"], "x": frame.x, "y": y, "w": frame.w, "h": high});
    // Over the map it needs paper of its own to be read.
    if let Some(object) = add.as_object_mut().filter(|_| over) {
        object.insert("background".into(), json!({}));
    }
    // With imperial measurements the page's distance axis reads as the pane's does.
    if let Some(object) = add.as_object_mut().filter(|_| app.ui.measurement_imperial) {
        let feet = (profile["length"].as_f64().unwrap_or_default() / METRES_PER_FOOT).round() < 5280.0;
        object.insert("units".into(), json!(if feet { "feet" } else { "miles" }));
    }
    Ok((format!("layout.addElement {section}\nlayout.addElement {add}"), layout.name.clone(), over))
}

fn no_layout() -> String {
    crate::i18n::fmt("there is no layout: make one with a map frame first", &[])
}

/// The button, under the pane's chart: on the layout open, or the only one, and a menu of them
/// when there are several and none is open.
pub(crate) fn button(app: &mut RustGisApp, ui: &mut egui::Ui) {
    if app.ws.profile_source.is_none() || app.ws.profile.is_none() {
        return;
    }
    let layouts = &app.session.project.layouts;
    let open = app.session.active_layout.filter(|li| *li < layouts.len()).or((layouts.len() == 1).then_some(0));
    let mut chosen = None;
    let hover = tl!("Puts the line and its profile on a layout");
    if open.is_none() && layouts.len() > 1 {
        let names: Vec<String> = layouts.iter().map(|l| l.name.clone()).collect();
        crate::widgets::menu_button(ui, tl!("Add to Layout"), egui::PopupCloseBehavior::CloseOnClick, |ui| {
            for (li, name) in names.iter().enumerate() {
                if ui.button(crate::i18n::shaped(name)).clicked() {
                    chosen = Some(li);
                    ui.close();
                }
            }
        })
        .on_hover_text(hover);
    } else if ui.button(tl!("Add to Layout")).on_hover_text(hover).clicked() {
        match open {
            Some(li) => chosen = Some(li),
            None => app.ws.message = Some((no_layout(), true)),
        }
    }
    // Copied for the click only: a profile holds up to 10000 samples.
    if let Some(li) = chosen
        && let (Some(source), Some(profile)) = (app.ws.profile_source.clone(), app.ws.profile.clone())
    {
        add(app, li, &source, &profile);
    }
}

#[cfg(test)]
mod tests {
    use rustgis_engine::data::{self, raster};
    use rustgis_engine::map::layout::SectionLine;

    use super::*;
    use rustgis_engine::map::layout::ScaleUnits;

    /// A session of the sample's map with a raster "DEM" and a selected two-leg line "Ridge".
    fn app() -> RustGisApp {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::sample::world_project()));
        let (w, h) = (200_u32, 200_u32);
        let gt = raster::GeoTransform { origin_x: 0.0, origin_y: 60.0, pixel_width: 0.1, pixel_height: -0.1 };
        let z = (0..w * h).map(|i| (i % w) as f32).collect();
        let dem = raster::Raster::new("dem", w, h, vec![z], gt, raster::Crs::LonLat, None, raster::ColorHint::Gray, "Float32").unwrap();
        app.session.map_mut().add_raster("DEM", rustgis_engine::map::RasterLayer::from_path(dem, "dem.tif"));
        let c = Coord::new;
        let mut ds = data::Dataset::new("Ridge", data::GeometryType::Polyline, Vec::new());
        ds.push(Some(data::Geometry::Line(vec![vec![c(8.0, 49.0), c(10.0, 50.5), c(12.0, 49.5)]])), Vec::new());
        app.session.map_mut().add_dataset(ds);
        app.session.run("select.byAttributes", &json!({"layer": "Ridge", "where": "1 = 1"})).unwrap();
        app
    }

    /// The pane's profile of the selected line, and what Add to Layout keeps of it.
    fn profiled(app: &mut RustGisApp) -> (ProfileSource, Value) {
        let p = json!({"layer": "DEM", "lines": "Ridge"});
        let source = ProfileSource::of(app, "profile.alongLine", &p);
        let profile = app.run("profile.alongLine", p).unwrap();
        (source, profile)
    }

    fn said(app: &RustGisApp) -> (&str, bool) {
        app.ws.message.as_ref().map_or(("", false), |(m, e)| (m.as_str(), *e))
    }

    #[test]
    fn add_to_layout_puts_the_line_and_its_profile_on_the_page_in_one_undo_step() {
        let mut app = app();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let (source, profile) = profiled(&mut app);
        // The selection changed since: the line noted is the one profiled.
        app.run("select.clear", Value::Null).unwrap();
        let (steps, before) = (app.session.undo_depth(), app.session.project.layouts[0].elements.len());
        // A raster named by its number is noted by name.
        let id = app.session.map().layer_by_name("DEM").unwrap().id;
        let by_id = ProfileSource::of(&app, "profile.alongLine", &json!({"layer": id, "lines": "Ridge", "row": 0}));
        assert_eq!(by_id.params["layer"], "DEM");
        add(&mut app, 0, &source, &profile);
        assert!(!said(&app).1, "{:?}", said(&app));
        assert_eq!(app.session.undo_depth(), steps + 1);
        let l = &app.session.project.layouts[0];
        assert_eq!(l.elements.len(), before + 1);
        let sections = l.elements.iter().find_map(|e| match &e.kind {
            ElementKind::MapFrame { sections, .. } => Some(sections.clone()),
            _ => None,
        });
        let line = &sections.unwrap()[0].line;
        assert!(matches!(line, SectionLine::Path(p) if p.len() == 3), "{line:?}");
        assert!(matches!(l.elements.last().map(|e| &e.kind), Some(ElementKind::Profile(p)) if p.layer == "DEM" && p.section == "A"));
        app.run("edit.undo", Value::Null).unwrap();
        assert_eq!(app.session.project.layouts[0].elements.len(), before);
    }

    #[test]
    fn add_to_layout_says_why_it_cant_and_changes_nothing() {
        let mut app = app();
        let (source, profile) = profiled(&mut app);
        add(&mut app, 0, &source, &profile);
        assert!(said(&app).1 && said(&app).0.contains("no layout"), "{:?}", said(&app));
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let steps = app.session.undo_depth();
        let cant = |app: &mut RustGisApp, want: &str| {
            add(app, 0, &source, &profile);
            assert!(said(app).1 && said(app).0.contains(want), "{want}: {:?}", said(app));
        };
        let frame = app.session.project.layouts[0].first_frame().unwrap();
        app.run("layout.update", json!({"element": frame, "locked": true})).unwrap();
        cant(&mut app, "locked");
        app.run("layout.update", json!({"element": frame, "locked": false})).unwrap();
        let ridge = app.session.map().layer_by_name("Ridge").unwrap().clone();
        app.session.map_mut().layers.retain(|l| l.name != "Ridge");
        cant(&mut app, "no line layer");
        app.session.map_mut().layers.push(ridge);
        app.session.map_mut().layers.retain(|l| l.name != "DEM");
        cant(&mut app, "raster 'DEM' is gone");
        assert_eq!(app.session.undo_depth(), steps + 2, "only the lock and unlock");
        assert!(app.session.project.layouts[0].elements.iter().all(|e| !e.kind.is_profile()));
    }

    #[test]
    fn with_imperial_measurements_the_pages_distance_axis_is_in_feet_or_miles() {
        let mut app = app();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let (source, mut profile) = profiled(&mut app);
        app.ui.measurement_imperial = true;
        // As the pane: feet under a mile, miles from there.
        for (length, want) in [(None, ScaleUnits::Miles), (Some(1000.0), ScaleUnits::Feet)] {
            if let Some(length) = length {
                profile["length"] = json!(length);
            }
            add(&mut app, 0, &source, &profile);
            assert!(!said(&app).1, "{:?}", said(&app));
            let last = app.session.project.layouts[0].elements.last().map(|e| &e.kind);
            assert!(matches!(last, Some(ElementKind::Profile(p)) if p.units == want), "{last:?}");
        }
    }

    /// `"row": null` is the first selected line to the command, so it is the one noted.
    #[test]
    fn a_null_row_notes_the_selected_line() {
        let mut app = app();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let p = json!({"layer": "DEM", "lines": "Ridge", "row": null});
        let source = ProfileSource::of(&app, "profile.alongLine", &p);
        let profile = app.run("profile.alongLine", p).unwrap();
        add(&mut app, 0, &source, &profile);
        assert!(!said(&app).1, "{:?}", said(&app));
    }

    #[test]
    fn a_page_with_no_room_under_the_frame_takes_the_profile_over_it() {
        let mut app = app();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let frame = app.session.project.layouts[0].first_frame().unwrap();
        let height = app.session.project.layouts[0].height;
        app.run("layout.update", json!({"element": frame, "y": 10, "h": height - 15.0})).unwrap();
        let (source, profile) = profiled(&mut app);
        add(&mut app, 0, &source, &profile);
        assert!(!said(&app).1 && said(&app).0.contains("over its map frame"), "{:?}", said(&app));
        let l = &app.session.project.layouts[0];
        let (f, p) = (l.element(frame).unwrap(), l.elements.last().unwrap());
        assert!(p.kind.is_profile() && p.background.is_some());
        assert!(p.y >= f.y && p.y + p.h <= f.y + f.h, "{} {} in {} {}", p.y, p.h, f.y, f.h);
        // A frame shorter than the profile, near the page's foot: the profile stays on the page.
        app.run("edit.undo", Value::Null).unwrap();
        app.run("layout.update", json!({"element": frame, "y": height - 30.0, "h": 5})).unwrap();
        add(&mut app, 0, &source, &profile);
        assert!(!said(&app).1, "{:?}", said(&app));
        let p = app.session.project.layouts[0].elements.last().unwrap();
        assert!(p.kind.is_profile() && p.y + p.h <= height, "{} {} on {height}", p.y, p.h);
    }

    #[test]
    fn a_profile_of_a_replaced_project_or_layer_is_not_put_on_a_layout() {
        let mut app = app();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let (source, profile) = profiled(&mut app);
        (app.ws.profile_source, app.ws.profile) = (Some(source.clone()), Some(profile.clone()));
        // Another raster under the same name.
        let mut dem = app.session.map().layer_by_name("DEM").unwrap().clone();
        dem.id += 100;
        let map = app.session.map_mut();
        let old = std::mem::replace(map.layers.iter_mut().find(|l| l.name == "DEM").unwrap(), dem);
        add(&mut app, 0, &source, &profile);
        assert!(said(&app).1 && said(&app).0.contains("is gone"), "{:?}", said(&app));
        *app.session.map_mut().layers.iter_mut().find(|l| l.name == "DEM").unwrap() = old;
        app.session.opened += 1;
        add(&mut app, 0, &source, &profile);
        assert!(said(&app).1 && said(&app).0.contains("project has changed"), "{:?}", said(&app));
        app.follow_project_replacement();
        assert!(app.ws.profile.is_none() && app.ws.profile_source.is_none());
    }

    #[test]
    fn a_selected_line_past_a_sections_most_is_noted_and_refused() {
        let mut app = app();
        let line = (0..=MAX_SECTION_VERTICES).map(|i| Coord::new(8.0 + i as f64 * 1e-4, 49.0)).collect();
        let mut ds = data::Dataset::new("Long", data::GeometryType::Polyline, Vec::new());
        ds.push(Some(data::Geometry::Line(vec![line])), Vec::new());
        app.session.map_mut().add_dataset(ds);
        app.session.run("select.byAttributes", &json!({"layer": "Long", "where": "1 = 1"})).unwrap();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let source = ProfileSource::of(&app, "profile.alongSelected", &json!({"layer": "DEM", "lines": "Long"}));
        assert_eq!(source.params["row"], 0);
        add(&mut app, 0, &source, &json!({}));
        assert!(said(&app).1 && said(&app).0.contains("vertices, more than"), "{:?}", said(&app));
    }

    #[test]
    fn all_selected_puts_the_line_it_shows_on_the_layout() {
        let mut app = app();
        let c = Coord::new;
        let mut ds = data::Dataset::new("Gappy", data::GeometryType::Polyline, Vec::new());
        ds.push(None, Vec::new());
        ds.push(Some(data::Geometry::Line(vec![vec![c(8.0, 49.0), c(10.0, 50.0)]])), Vec::new());
        app.session.map_mut().add_dataset(ds);
        app.session.run("select.byAttributes", &json!({"layer": "Gappy", "where": "1 = 1"})).unwrap();
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        // The first selected row has no geometry: the profile shown is the second's.
        let p = json!({"layer": "DEM", "lines": "Gappy"});
        let source = ProfileSource::of(&app, "profile.alongSelected", &p);
        let shown = app.run("profile.alongSelected", p).unwrap()[0].clone();
        add(&mut app, 0, &source, &shown);
        assert!(!said(&app).1, "{:?}", said(&app));
    }

    #[test]
    fn a_line_in_parts_that_dont_join_is_not_put_on_a_layout() {
        let mut app = app();
        let c = Coord::new;
        let mut ds = data::Dataset::new("Apart", data::GeometryType::Polyline, Vec::new());
        ds.push(Some(data::Geometry::Line(vec![vec![c(8.0, 49.0), c(9.0, 49.0)], vec![c(10.0, 49.0), c(11.0, 49.0)]])), Vec::new());
        app.session.map_mut().add_dataset(ds);
        app.run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        let p = json!({"layer": "DEM", "lines": "Apart", "row": 0});
        let source = ProfileSource::of(&app, "profile.alongLine", &p);
        add(&mut app, 0, &source, &json!({}));
        assert!(said(&app).1 && said(&app).0.contains("don't join"), "{:?}", said(&app));
    }
}
