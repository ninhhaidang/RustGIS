//! The wizard's map step.
use super::*;
use crate::dialogs::MapOwner;
use rustgis_engine::cmd::layout::PUBLICATION_NAME;
use rustgis_engine::cmd::workspace::view_extent;
use rustgis_engine::geom::Coord;
use rustgis_engine::map::projection::Flat;
use rustgis_engine::map::{Layer, Projection};

/// Which area the map frame shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Area {
    /// The view, left to `layout.publication`.
    View,
    /// The features a layer shows (hidden or not), in the map it was picked in. The layer by its
    /// [`Layer::instance_id`](rustgis_engine::map::Layer::instance_id): Undo hands its map-local
    /// id to the next layer added.
    Layer { map: MapOwner, layer: u64 },
    /// The selected features of the map it was picked in.
    Selection { map: MapOwner },
    /// The coordinates typed ([`Draft::coords`]), whichever flat map is active: the map step
    /// converts them to its system. A map on the globe takes none.
    Coordinates,
}

/// An area as `layout.publication` takes it.
#[derive(Clone, Debug, PartialEq)]
pub struct Coords {
    /// West, south, east and north.
    pub sides: [f64; 4],
    /// The code of the map's system the sides are in; none for longitude and latitude.
    pub crs: Option<String>,
}

impl From<[f64; 4]> for Coords {
    /// Longitude and latitude.
    fn from(sides: [f64; 4]) -> Self {
        Coords { sides, crs: None }
    }
}

/// What a side with no length (a point, a straight line) is widened to, in degrees; on the ±180 or
/// ±90 edge half of it is cut off again.
const MIN_SIDE: f64 = 0.01;

/// The cells along each side of the grid of points that takes a rectangle from one system to
/// another, where its sides, and what lies inside it, may reach past its corners: the box around
/// those points is what the area becomes.
const GRID: u32 = 8;

/// The system a map's coordinates are typed in: its code and the metres in one of its units; none
/// where they are longitude and latitude. That is a map of the Earth in a system of its own with no
/// world edge ([`Flat::direct_system`]) whose axes point east, then north, as the pointer readout
/// asks of an easting and northing. On Web Mercator and the world projections the box in degrees is
/// the area framed, or no one has an area in their units.
fn typed_in(map: &rustgis_engine::map::Map) -> Option<(String, f64)> {
    if !map.body().is_earth() {
        return None;
    }
    let flat = map.flat();
    let crs = flat.direct_system()?;
    let Flat::Custom(p) = flat else { return None };
    (p.axis_directions() == [(1.0, 0.0), (0.0, 1.0)]).then(|| (crs.label(), p.to_meter()))
}

/// `sides` rounded outward to what a field starts on: five decimals of a degree, whole units of a
/// map's system.
fn outward([w, s, e, n]: [f64; 4], projected: bool) -> [f64; 4] {
    let per = if projected { 1.0 } else { 1e5 };
    let down = |v: f64| (v * per).floor() / per;
    let up = |v: f64| (v * per).ceil() / per;
    [down(w), down(s), up(e), up(n)]
}

/// What a pick names in the session now.
enum Held<'a> {
    View,
    Layer(&'a Layer),
    Selection,
    Coordinates(Coords),
}

/// What `area` names now, or why it no longer holds: the one check the step, the review and Create
/// share, so a stale pick reads the same in the three. It reads no places, as it runs every frame.
fn held<'a>(s: &'a Session, area: &Area, coords: Option<&Coords>) -> Result<Held<'a>, &'static str> {
    let map = s.map();
    match area {
        Area::View => Ok(Held::View),
        Area::Layer { map: owner, .. } | Area::Selection { map: owner } if !owner.holds(s) => {
            Err(tl!("The map was switched or renamed since the map extent was picked: pick it again."))
        }
        Area::Layer { layer, .. } => map
            .layers
            .iter()
            .find(|l| l.instance_id() == *layer)
            .map(Held::Layer)
            .ok_or_else(|| tl!("The layer picked is no longer in the map: pick the map extent again.")),
        Area::Selection { .. } if map.selection_count() == 0 => Err(tl!("Nothing is selected: pick the map extent again.")),
        Area::Selection { .. } => Ok(Held::Selection),
        Area::Coordinates if map.projection.is_globe() => Err(on_globe()),
        Area::Coordinates if coords.is_some_and(|c| c.crs != typed_in(map).map(|s| s.0)) => {
            Err(tl!("The map's coordinate system changed since the coordinates were typed: go back to the Map step"))
        }
        // What `layout.publication` asks of an `extent`.
        Area::Coordinates => coords
            .filter(|c| ordered(c.sides))
            .cloned()
            .map(Held::Coordinates)
            .ok_or_else(|| tl!("West must be less than East, and South less than North.")),
    }
}

/// Whether sides name an area: West less than East, and South less than North.
pub(super) fn ordered([w, s, e, n]: [f64; 4]) -> bool {
    w < e && s < n
}

fn on_globe() -> &'static str {
    tl!("A map on the globe takes no coordinates: pick another map extent.")
}

/// What the coordinate fields start on: the view, rounded outward. In a map's system, its
/// rectangle there; in degrees, the box around it, or the whole Earth where it has nothing to
/// frame.
fn from_view(s: &Session) -> Coords {
    if let Some((crs, _)) = typed_in(s.map()) {
        let (w, h) = s.view_size;
        let e = s.map().camera.extent(w, h);
        return Coords { sides: outward([e.min_x, e.min_y, e.max_x, e.max_y], true), crs: Some(crs) };
    }
    in_degrees(framed(view_extent(s)).unwrap_or([-180.0, -90.0, 180.0, 90.0])).into()
}

/// `sides` in degrees as the fields start on them, kept to the Earth.
pub(super) fn in_degrees(sides: [f64; 4]) -> [f64; 4] {
    let [w, s, e, n] = outward(sides, false);
    [w.max(-180.0), s.max(-90.0), e.min(180.0), n.min(90.0)]
}

/// `held` in the system the coordinates of `map` are typed in now: the box around the places of a
/// grid over it, and what of the area that box leaves out, to be said. None when none of them has
/// a place there.
fn converted(map: &rustgis_engine::map::Map, held: &Coords) -> Option<(Coords, Vec<&'static str>)> {
    let from = match &held.crs {
        Some(code) => Some(Flat::of(&Projection::from_code(code).ok()?)),
        None => None,
    };
    let crs = typed_in(map).map(|s| s.0);
    let to = crs.is_some().then(|| map.flat());
    let [w, s, e, n] = held.sides;
    let at = |min: f64, max: f64, i: u32| min + (max - min) * f64::from(i) / f64::from(GRID);
    // Into degrees, the places too as longitudes continuous around the rectangle's centre.
    let middle = from.as_ref().filter(|_| to.is_none()).and_then(|f| f.inverse(Coord::new((w + e) / 2.0, (s + n) / 2.0)));
    let (mut got, mut around) = (Extent::EMPTY, Extent::EMPTY);
    let mut left_out = false;
    for (i, j) in (0..=GRID).flat_map(|i| (0..=GRID).map(move |j| (i, j))) {
        let c = Coord::new(at(w, e, i), at(s, n, j));
        let place = match &from {
            Some(f) => f.inverse(c),
            None => Some(c),
        };
        let there = match &to {
            Some(f) => place.and_then(|c| f.forward_checked(c)),
            None => place,
        };
        left_out |= there.is_none();
        if let Some(c) = there {
            got.expand(c);
            if let Some(m) = middle {
                around.expand(Coord::new(m.x + (c.x - m.x + 180.0).rem_euclid(360.0) - 180.0, c.y));
            }
        }
    }
    // A pole the rectangle holds, as `layout.publication` tells it (the engine's `size_in_degrees`).
    let holds = |c: Coord| c.x >= w && c.x <= e && c.y >= s && c.y <= n;
    let pole = middle.and_then(|m| {
        [90.0, -90.0].into_iter().find(|lat| from.as_ref().and_then(|f| f.forward_checked(Coord::new(m.x, *lat))).is_some_and(holds))
    });
    match pole {
        // Around a pole it takes every longitude and the pole, whichever of them the grid lands on.
        Some(lat) => {
            got.expand(Coord::new(-180.0, lat));
            got.expand(Coord::new(180.0, lat));
        }
        // Else it is the box around its centre, cut at ±180° where it crosses, as a view over it is.
        None if !around.is_empty() => got = around,
        None => {}
    }
    let mut lost = Vec::new();
    if left_out {
        lost.push(tl!("Part of the area typed has no place in the map's new system: it is left out of the box."));
    }
    // Only a box built around the rectangle's centre reaches past ±180°.
    if to.is_none() && (got.min_x < -180.0 || got.max_x > 180.0) {
        lost.push(tl!("The area typed crosses ±180°: it is cut there."));
    }
    let sides = if to.is_none() {
        in_degrees(framed(got)?)
    } else if got.is_empty() {
        return None;
    } else {
        outward([got.min_x, got.min_y, got.max_x, got.max_y], true)
    };
    Some((Coords { sides, crs }, lost))
}

/// A value typed or pasted in a map's `unit` into a field along `axis` (`E` or `N`): with the
/// unit and axis the pointer readout writes after it, where they are these ones, and a decimal
/// comma too, but for one with exactly three digits after it, which may part the thousands.
fn in_map_units(text: &str, unit: &str, axis: char) -> Option<f64> {
    let mut text = text.trim();
    // Each suffix with the unit and the axis it names, a longer one before its own ending.
    let suffixes = [
        ("ftUSE", "ftUS", Some('E')),
        ("ftUSN", "ftUS", Some('N')),
        ("ftUS", "ftUS", None),
        ("ftE", "ft", Some('E')),
        ("ftN", "ft", Some('N')),
        ("mE", "m", Some('E')),
        ("mN", "m", Some('N')),
        ("ft", "ft", None),
        ("m", "m", None),
        ("E", "", Some('E')),
        ("N", "", Some('N')),
    ];
    if let Some((rest, named, along)) = suffixes.iter().find_map(|(s, named, along)| Some((text.strip_suffix(s)?, *named, *along))) {
        // Another unit's or the other axis's number names another place.
        if (!named.is_empty() && named != unit) || along.is_some_and(|a| a != axis) {
            return None;
        }
        text = rest.trim_end();
    }
    if text.rsplit_once(',').is_some_and(|(_, after)| after.len() == 3 && after.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    number(text)
}

/// A finite number, with a decimal comma or point.
fn number(text: &str) -> Option<f64> {
    text.replace(',', ".").replace('\u{2212}', "-").parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The four fields of the coordinates, written to the draft as they change: no command runs, so a
/// value holds even when Next is pressed while it is being typed.
pub(super) fn coordinate_fields(ui: &mut egui::Ui, coords: &mut Coords, unit: &'static str, res: f64, owner: Option<&str>) {
    let projected = coords.crs.is_some();
    egui::Grid::new("publication_wizard_coordinates").num_columns(2).spacing(egui::vec2(8.0, 4.0)).show(ui, |ui| {
        for (text, at, most) in [(tl!("West"), 0, 180.0), (tl!("East"), 2, 180.0), (tl!("South"), 1, 90.0), (tl!("North"), 3, 90.0)] {
            let label = ui.label(text);
            // Fields of the same name in several places (a mosaic's panels) say whose they are.
            if let Some(owner) = owner {
                let name = i18n::fmt("{owner}: {field}", &[("owner", owner), ("field", text)]);
                label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
            }
            if let Some(v) = coords.sides.get_mut(at) {
                // A decimal comma too, which egui's own parser reads as no number. Finite numbers
                // only: the range would take NaN as a limit.
                let field = if projected {
                    // A drag moves by the view's pixels. Read once typed, not key by key: "512,34"
                    // on the way to the ambiguous "512,345" would otherwise stay.
                    let axis = if at % 2 == 0 { 'E' } else { 'N' };
                    egui::DragValue::new(v)
                        .speed(res)
                        .max_decimals(3)
                        .update_while_editing(false)
                        .custom_parser(move |t| in_map_units(t, unit, axis))
                } else {
                    // A degree sign pasted with the value too.
                    egui::DragValue::new(v)
                        .range(-most..=most)
                        .speed(0.01)
                        .max_decimals(5)
                        .custom_parser(|t| number(t.trim().trim_end_matches('°').trim_end()))
                };
                ui.add(field).labelled_by(label.id);
            }
            ui.end_row();
        }
    });
}

/// The map step: the area the map frame shows and the layout's name. Answers what a conversion of
/// the coordinates to the map's new system lost of the area, in the one frame it is made, for the
/// caller to say.
pub(super) fn map_step(ui: &mut egui::Ui, s: &Session, d: &mut Draft) -> Vec<&'static str> {
    let mut lost = Vec::new();
    // Taken once the step is drawn: a value being typed in its fields is read in the click's
    // frame, which a choice that hides them would skip.
    let mut picked_area = None;
    let map = s.map();
    // In the map's layer order, top first, by what costs nothing a frame: whether it has rows, a
    // raster or a source. Its places are read at Create ([`Layer::extent`] walks every
    // longitude/latitude row each time), where one with none to frame is refused.
    let framable = || map.layers.iter().filter(|l| !l.dataset.features.is_empty() || l.raster.is_some() || l.source.is_some());
    egui::Grid::new("publication_wizard_map").num_columns(2).spacing(egui::vec2(8.0, 8.0)).show(ui, |ui| {
        // A row for each choice, so the label sits beside the first one.
        ui.label(tl!("Map extent"));
        // A mosaic's key map holds its panels, unless an area is picked.
        let (name, about) = match d.mosaic() {
            true => (tl!("Around the panels"), tl!("The key map holds every panel.")),
            false => (tl!("View"), tl!("What the map view shows.")),
        };
        if ui.radio(d.area == Area::View, name).on_hover_text(about).clicked() {
            picked_area = Some(Area::View);
        }
        ui.end_row();
        ui.label("");
        // A pick that no longer holds marks nothing.
        let marked = held(s, &d.area, d.coords.as_ref());
        ui.horizontal(|ui| {
            let picked = match marked {
                Ok(Held::Layer(l)) => Some(l),
                _ => None,
            };
            let top = framable().next().map(Layer::instance_id);
            let radio = ui.add_enabled(top.is_some(), egui::RadioButton::new(picked.is_some(), tl!("Layer")));
            if radio.clicked()
                && let Some(layer) = picked.map(Layer::instance_id).or(top)
            {
                picked_area = Some(Area::Layer { map: MapOwner::of(s), layer });
            }
            if let Some(picked) = picked {
                egui::ComboBox::from_id_salt("publication_wizard_map_layer")
                    .selected_text(crate::i18n::shaped(&picked.name))
                    .width(ui.available_width().min(180.0))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for l in framable() {
                            if ui.selectable_label(l.instance_id() == picked.instance_id(), crate::i18n::shaped(&l.name)).clicked() {
                                picked_area = Some(Area::Layer { map: MapOwner::of(s), layer: l.instance_id() });
                            }
                        }
                    })
                    .response
                    .labelled_by(radio.id);
            }
        });
        ui.end_row();
        ui.label("");
        let selection = egui::RadioButton::new(matches!(marked, Ok(Held::Selection)), tl!("Selection"));
        if ui
            .add_enabled(map.selection_count() > 0, selection)
            .on_hover_text(tl!("The selected features."))
            .on_disabled_hover_text(tl!("Nothing is selected in the map."))
            .clicked()
        {
            picked_area = Some(Area::Selection { map: MapOwner::of(s) });
        }
        ui.end_row();
        ui.label("");
        let coordinates = egui::RadioButton::new(d.area == Area::Coordinates, tl!("Coordinates"));
        if ui
            .add_enabled(!map.projection.is_globe(), coordinates)
            .on_hover_text(match typed_in(map) {
                Some(_) => tl!("An area typed as easting and northing in the map's coordinate system."),
                None => tl!("An area typed as longitude and latitude (WGS 84), in decimal degrees."),
            })
            .on_disabled_hover_text(on_globe())
            .clicked()
        {
            picked_area = Some(Area::Coordinates);
        }
        ui.end_row();
        if d.area == Area::Coordinates {
            ui.label("");
            ui.vertical(|ui| {
                let coords = d.coords.get_or_insert_with(|| from_view(s));
                let system = typed_in(map);
                // Typed in another system: converted as the step shows. The globe takes none.
                if !map.projection.is_globe() && coords.crs.as_ref() != system.as_ref().map(|s| &s.0) {
                    // The box around the places of sides out of order would be an area nobody typed.
                    let new = if ordered(coords.sides) {
                        converted(map, coords).ok_or_else(|| {
                            tl!("No part of the area typed has a place in the map's new system: the coordinates start again on the view.")
                        })
                    } else {
                        Err(tl!("The coordinates typed were out of order and can't be converted: they start again on the view."))
                    };
                    *coords = match new {
                        Ok((new, said)) => {
                            lost = said;
                            new
                        }
                        Err(why) => {
                            lost.push(why);
                            from_view(s)
                        }
                    };
                }
                let unit = system.as_ref().map_or("", |s| crate::coordreadout::unit_of(s.1));
                coordinate_fields(ui, coords, unit, map.camera.res, None);
                if let Some((crs, _)) = &system {
                    let line = match unit {
                        "" => i18n::fmt("Easting and northing in {crs}", &[("crs", crs)]),
                        unit => i18n::fmt("Easting and northing in {crs} ({unit})", &[("crs", crs), ("unit", unit)]),
                    };
                    ui.set_max_width(field_width(ui));
                    ui.add(egui::Label::new(line).wrap());
                }
                // Read after the fields: this frame's values, not the ones it began with. The area is
                // the one drawn: a pick made this frame is taken once the step is.
                if let Err(why) = held(s, &d.area, d.coords.as_ref()) {
                    ui.set_max_width(field_width(ui));
                    ui.add(egui::Label::new(egui::RichText::new(why).color(ui.visuals().warn_fg_color)).wrap());
                }
            });
            ui.end_row();
        }
        let label = ui.label(tl!("Name"));
        ui.add(egui::TextEdit::singleline(&mut d.name).hint_text(PUBLICATION_NAME).desired_width(field_width(ui))).labelled_by(label.id);
        ui.end_row();
    });
    if let Some(area) = picked_area {
        d.area = area;
    }
    lost
}

/// How the review names the layout: as typed, or as the command names one given no name, saying
/// when it numbers it because a layout has that name.
pub(super) fn name_label(s: &Session, name: &str) -> String {
    let name = Some(name.trim()).filter(|n| !n.is_empty()).unwrap_or(PUBLICATION_NAME);
    if s.project.layouts.iter().any(|l| l.name.eq_ignore_ascii_case(name)) {
        i18n::fmt("{name} (numbered: a layout has that name)", &[("name", name)])
    } else {
        name.to_string()
    }
}

/// How the review names the area.
pub(super) fn area_label(s: &Session, area: &Area, coords: Option<&Coords>) -> String {
    match held(s, area, coords) {
        Ok(Held::View) => tl!("The view").to_string(),
        Ok(Held::Layer(l)) => i18n::fmt("Layer: {layer}", &[("layer", &l.name)]),
        Ok(Held::Selection) => tl!("Selected features").to_string(),
        Ok(Held::Coordinates(c)) => {
            let [w, so, e, n] = c.sides.map(|v| v.to_string());
            let sides = [("west", w.as_str()), ("south", &so), ("east", &e), ("north", &n)];
            match &c.crs {
                None => i18n::fmt("West {west}, South {south}, East {east}, North {north}", &sides),
                Some(crs) => {
                    let [w, so, e, n] = sides;
                    i18n::fmt("West {west}, South {south}, East {east}, North {north} ({crs})", &[w, so, e, n, ("crs", crs)])
                }
            }
        }
        Err(_) => tl!("(none)").to_string(),
    }
}

/// `e` as `layout.publication` takes it: cut to ±180 and ±90, a side of no length widened to
/// [`MIN_SIDE`]; none when nothing is left to frame.
pub(super) fn framed(e: Extent) -> Option<[f64; 4]> {
    if e.is_empty() {
        return None;
    }
    let side = |min: f64, max: f64, limit: f64| {
        let pad = if max > min { 0.0 } else { MIN_SIDE / 2.0 };
        let (min, max) = ((min - pad).max(-limit), (max + pad).min(limit));
        (min < max).then_some((min, max))
    };
    let ((west, east), (south, north)) = (side(e.min_x, e.max_x, 180.0)?, side(e.min_y, e.max_y, 90.0)?);
    Some([west, south, east, north])
}

/// The `extent` to send for `area`, none for the view; a pick that no longer holds is an error
/// rather than another area framed. Read once, at Create, on the UI thread where
/// `layout.publication` runs next: it may walk the whole layer, or the whole selection.
pub(super) fn area_extent(s: &Session, area: &Area, coords: Option<&Coords>) -> Result<Option<Coords>, String> {
    let extent = match held(s, area, coords)? {
        Held::View => return Ok(None),
        // As typed: checked by `held`, so neither widened nor cut.
        Held::Coordinates(typed) => return Ok(Some(typed)),
        Held::Layer(l) => l.shown_extent(),
        Held::Selection => s.map().selection_extent(),
    };
    framed(extent)
        .map(|sides| Some(sides.into()))
        .ok_or_else(|| tl!("There is nothing to frame there: pick another map extent.").to_string())
}

#[cfg(test)]
mod tests {
    use super::harness::*;
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};
    use rustgis_engine::data::{Dataset, GeometryType};
    use rustgis_engine::geom::{Coord, lonlat_to_merc};

    fn close(got: Option<[f64; 4]>, want: [f64; 4]) {
        let got = got.expect("an extent");
        assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 1e-9), "{got:?} is not {want:?}");
    }

    /// A side of no length (a point, a straight line) is widened to 0.01°, the rest is left as it
    /// is; what lies past ±180 and ±90 is cut; nothing left to frame is none.
    #[test]
    fn an_extent_is_widened_and_cut_to_what_the_command_takes() {
        close(framed(Extent::new(10.0, 20.0, 10.0, 20.0)), [9.995, 19.995, 10.005, 20.005]);
        close(framed(Extent::new(10.0, 20.0, 12.0, 20.0)), [10.0, 19.995, 12.0, 20.005]);
        close(framed(Extent::new(10.0, 20.0, 10.0, 22.0)), [9.995, 20.0, 10.005, 22.0]);
        close(framed(Extent::new(180.0, 90.0, 180.0, 90.0)), [179.995, 89.995, 180.0, 90.0]);
        close(framed(Extent::new(-190.0, -95.0, 200.0, 91.0)), [-180.0, -90.0, 180.0, 90.0]);
        assert_eq!(framed(Extent::EMPTY), None);
        assert_eq!(framed(Extent::new(190.0, 0.0, 200.0, 1.0)), None);
    }

    /// The view sends no extent; a layer sends the extent of the features it shows; the
    /// selection, that of the selected features.
    #[test]
    fn each_area_sends_its_own_extent() {
        let mut app = app();
        let map = MapOwner::of(&app.session);
        assert_eq!(area_extent(&app.session, &Area::View, None), Ok(None));
        app.run("layer.definitionQuery", json!({"layer": "Cities", "where": "pop_max > 10000000"})).unwrap();
        let (id, shown, all) = {
            let l = app.session.map().layers.iter().find(|l| l.name == "Cities").unwrap();
            (l.instance_id(), l.shown_extent(), l.extent())
        };
        assert_ne!(shown, all, "the query narrows it");
        assert_eq!(area_extent(&app.session, &Area::Layer { map: map.clone(), layer: id }, None), Ok(framed(shown).map(Coords::from)));
        app.run("select.byAttributes", json!({"layer": "Cities", "where": "name = 'Tokyo'"})).unwrap();
        let selected = app.session.map().selection_extent();
        let got = area_extent(&app.session, &Area::Selection { map }, None).unwrap();
        assert_eq!(got, framed(selected).map(Coords::from));
        assert!(got.as_ref().is_some_and(|c| c.sides[0] < c.sides[2] && c.sides[1] < c.sides[3]), "one point, framed: {got:?}");
    }

    /// The step starts on the view; Layer picks one from the list; Selection is off with nothing
    /// selected.
    #[test]
    fn the_step_picks_the_view_a_layer_or_the_selection() {
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Map;
        let mut h = harness(app);
        let area = |h: &egui_kittest::Harness<'static, RustGisApp>| h.state().dialogs.publication.as_ref().unwrap().area.clone();
        assert_eq!(area(&h), Area::View);
        assert!(h.get_by_role_and_label(Role::RadioButton, "Selection").accesskit_node().is_disabled());
        h.get_by_role_and_label(Role::RadioButton, "Layer").click();
        h.run_steps(4);
        let top = h.state().session.map().layers.first().unwrap().instance_id();
        assert_eq!(h.state().session.map().layers[0].name, "Cities", "the layer drawn on top");
        assert!(matches!(area(&h), Area::Layer { layer, .. } if layer == top), "{:?}", area(&h));
        h.state_mut().run("select.byAttributes", json!({"layer": "Cities", "where": "name = 'Tokyo'"})).unwrap();
        h.run_steps(2);
        h.get_by_role_and_label(Role::RadioButton, "Selection").click();
        h.run_steps(4);
        assert!(matches!(area(&h), Area::Selection { .. }), "{:?}", area(&h));
    }

    /// A long layer name is cut to the list's width, inside the window at its smallest.
    #[test]
    fn the_layer_list_stays_in_the_window() {
        let mut app = app();
        open(&mut app);
        let long = "A layer with a very long name ".repeat(6);
        app.run("layer.rename", json!({"layer": "Cities", "name": long})).unwrap();
        let map = MapOwner::of(&app.session);
        let instance = app.session.map().layers[0].instance_id();
        let d = app.dialogs.publication.as_mut().unwrap();
        (d.area, d.step) = (Area::Layer { map, layer: instance }, Step::Map);
        let h = harness_sized(app, egui::vec2(420.0, 600.0));
        let list = h.get_by_role(Role::ComboBox).rect();
        assert!(list.right() <= 420.0, "the list runs to {}", list.right());
    }

    /// The review names what Create will make: a selection cleared since reads as none, and a name
    /// another layout has (the default's too, case aside) is said to be numbered.
    #[test]
    fn the_review_says_a_cleared_selection_and_a_taken_name() {
        let mut app = app();
        open(&mut app);
        app.run("select.byAttributes", json!({"layer": "Cities", "where": "name = 'Tokyo'"})).unwrap();
        let d = app.dialogs.publication.as_mut().unwrap();
        (d.area, d.step) = (Area::Selection { map: MapOwner::of(&app.session) }, Step::Review);
        let mut h = harness(app);
        assert!(h.query_by_label("Selected features").is_some());
        assert!(h.query_by_label("Publication").is_some());
        h.state_mut().run("select.clear", Value::Null).unwrap();
        h.state_mut().run("layout.new", json!({"name": "publication"})).unwrap();
        h.state_mut().dialogs.open = Some("publicationWizard");
        h.run_steps(4);
        assert!(h.query_by_label("Selected features").is_none());
        assert!(h.query_by_label("Publication (numbered: a layout has that name)").is_some());
        h.state_mut().dialogs.publication.as_mut().unwrap().name = " Publication ".into();
        h.run_steps(4);
        assert!(h.query_by_label("Publication (numbered: a layout has that name)").is_some());
    }

    /// A layer is offered for having rows, its places left unread until Create: one with none to
    /// frame is refused there; a layer with no rows isn't offered.
    #[test]
    fn a_layer_is_offered_by_its_rows_and_its_places_read_at_create() {
        let mut app = app();
        open(&mut app);
        let mut unplaced = Dataset::new("No places", GeometryType::Point, vec![]);
        unplaced.push(None, vec![]);
        app.session.map_mut().add_dataset(unplaced);
        app.session.map_mut().add_dataset(Dataset::new("No rows", GeometryType::Point, vec![]));
        app.dialogs.publication.as_mut().unwrap().step = Step::Map;
        let mut h = harness(app);
        h.get_by_role_and_label(Role::RadioButton, "Layer").click();
        h.run_steps(4);
        let state = h.state();
        let area = state.dialogs.publication.as_ref().unwrap().area.clone();
        assert_eq!(area_label(&state.session, &area, None), "Layer: No places");
        assert_eq!(area_extent(&state.session, &area, None), Err("There is nothing to frame there: pick another map extent.".to_string()));
    }

    /// A pick that no longer holds reads the same everywhere: no choice marked on the step,
    /// "(none)" in the review, and Create says why instead of framing something else.
    #[test]
    fn a_pick_that_no_longer_holds_reads_the_same_everywhere() {
        const SWITCHED: &str = "The map was switched or renamed since the map extent was picked: pick it again.";
        const GONE: &str = "The layer picked is no longer in the map: pick the map extent again.";
        const CLEARED: &str = "Nothing is selected: pick the map extent again.";
        type Change = fn(&mut RustGisApp);
        fn run(app: &mut RustGisApp, id: &str, p: Value) {
            app.run(id, p).unwrap();
        }
        let cases: [(&str, bool, Change, &str); 9] = [
            ("another map, layer", true, |a| run(a, "map.new", json!({})), SWITCHED),
            ("another map, selection", false, |a| run(a, "map.new", json!({})), SWITCHED),
            ("map renamed, layer", true, |a| run(a, "map.rename", json!({"name": "Renamed"})), SWITCHED),
            ("map renamed, selection", false, |a| run(a, "map.rename", json!({"name": "Renamed"})), SWITCHED),
            ("project replaced, layer", true, |a| replace_project(a), SWITCHED),
            ("project replaced, selection", false, |a| replace_project(a), SWITCHED),
            ("layer removed", true, |a| run(a, "layer.remove", json!({"layer": "Rivers copy"})), GONE),
            (
                "paste undone, its id reused",
                true,
                |a| {
                    run(a, "edit.undo", Value::Null);
                    run(a, "layer.copy", json!({"layer": "Lakes"}));
                    run(a, "layer.paste", json!({}));
                },
                GONE,
            ),
            ("selection cleared", false, |a| run(a, "select.clear", Value::Null), CLEARED),
        ];
        for (case, layer, change, why) in cases {
            let mut app = app();
            run(&mut app, "select.byAttributes", json!({"layer": "Cities", "where": "name = 'Tokyo'"}));
            run(&mut app, "layer.copy", json!({"layer": "Rivers"}));
            run(&mut app, "layer.paste", json!({}));
            let map = MapOwner::of(&app.session);
            let area = if layer { Area::Layer { map, layer: app.session.map().layers[0].instance_id() } } else { Area::Selection { map } };
            change(&mut app);
            assert_eq!(area_label(&app.session, &area, None), "(none)", "{case}");
            assert_eq!(area_extent(&app.session, &area, None), Err(why.to_string()), "{case}");
            open(&mut app);
            let d = app.dialogs.publication.as_mut().unwrap();
            (d.area, d.step) = (area, Step::Map);
            let h = harness(app);
            for name in ["View", "Layer", "Selection"] {
                let radio = h.get_by_role_and_label(Role::RadioButton, name);
                assert_ne!(radio.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "{case}: {name}");
            }
            assert!(h.query_by_role(Role::ComboBox).is_none(), "{case}: no layer list");
        }
    }

    /// A project opened over this one, its map named as the old one was.
    fn replace_project(app: &mut RustGisApp) {
        let name = app.session.map().name.clone();
        app.run("project.new", json!({})).unwrap();
        app.run("map.rename", json!({"name": name})).unwrap();
    }

    /// Create frames the layer picked and names the layout as typed; a figure takes both too.
    #[test]
    fn create_frames_the_area_and_names_the_layout() {
        for size in ["a4", "figure-1col"] {
            let mut app = app();
            open(&mut app);
            let map = MapOwner::of(&app.session);
            app.run("select.byAttributes", json!({"layer": "Cities", "where": "name = 'Tokyo'"})).unwrap();
            let [w, s, e, n] = framed(app.session.map().selection_extent()).unwrap();
            {
                let d = app.dialogs.publication.as_mut().unwrap();
                d.size = size.into();
                d.area = Area::Selection { map };
                d.name = "  Tokyo sheet ".into();
                d.step = Step::Review;
            }
            let mut h = harness(app);
            click(&mut h, "Create");
            let l = h.state().session.project.layouts.last().unwrap();
            assert_eq!(l.name, "Tokyo sheet", "{size}");
            let center = l.elements.iter().find_map(|el| match &el.kind {
                rustgis_engine::map::layout::ElementKind::MapFrame { center, .. } if el.name == "Map Frame" => Some(*center),
                _ => None,
            });
            let c = center.expect("the map frame");
            assert!(c.x > w - 0.01 && c.x < e + 0.01 && c.y > s - 0.01 && c.y < n + 0.01, "{size}: {c:?}");
        }
    }

    /// An area gone at Create is said, and the wizard stays with nothing made.
    #[test]
    fn create_with_the_area_gone_is_said_and_makes_nothing() {
        let mut app = app();
        open(&mut app);
        let map = MapOwner::of(&app.session);
        {
            let d = app.dialogs.publication.as_mut().unwrap();
            d.area = Area::Selection { map };
            d.step = Step::Review;
        }
        let before = app.session.project.layouts.len();
        let mut h = harness(app);
        let said = h.state().session.notice_mark();
        click(&mut h, "Create");
        let app = h.state();
        assert_eq!(app.session.project.layouts.len(), before);
        assert_eq!(app.session.notice_mark(), said + 1);
        assert_eq!(app.dialogs.open, Some("publicationWizard"));
    }

    /// The name goes only when typed, for a sheet and for a figure.
    #[test]
    fn the_name_is_sent_only_when_typed() {
        let app = app();
        let mut d = Draft::new(&app.session);
        d.name = "   ".into();
        assert!(d.params().get("name").is_none());
        d.name = "Rivers".into();
        assert_eq!(d.params()["name"], "Rivers");
        d.size = "figure-1col".into();
        assert_eq!(d.params(), json!({"profile": "figure-1col", "name": "Rivers"}));
    }

    type Wizard = egui_kittest::Harness<'static, RustGisApp>;

    const ORDER: &str = "West must be less than East, and South less than North.";
    const ON_GLOBE: &str = "A map on the globe takes no coordinates: pick another map extent.";

    /// The map step, drawn at `size`.
    fn map_wizard(prepare: impl FnOnce(&mut RustGisApp), size: egui::Vec2) -> Wizard {
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Map;
        prepare(&mut app);
        harness_sized(app, size)
    }

    fn step_harness() -> Wizard {
        map_wizard(|_| {}, egui::vec2(1400.0, 1000.0))
    }

    fn pick(h: &mut Wizard, radio: &str) {
        h.get_by_role_and_label(Role::RadioButton, radio).click();
        h.run_steps(4);
    }

    fn draft(h: &Wizard) -> &Draft {
        h.state().dialogs.publication.as_ref().expect("the wizard is open")
    }

    fn sides(h: &Wizard) -> Option<[f64; 4]> {
        draft(h).coords.as_ref().map(|c| c.sides)
    }

    fn sent(h: &Wizard) -> Result<Option<Coords>, String> {
        area_extent(&h.state().session, &draft(h).area, draft(h).coords.as_ref())
    }

    fn type_into(h: &mut Wizard, field: &str, text: &str) {
        h.get_by_role_and_label(Role::SpinButton, field).click();
        h.run_steps(4);
        h.event(egui::Event::Text(text.into()));
        h.run_steps(4);
    }

    /// Coordinates picked the first time holds the view, rounded outward to five decimals; what
    /// it holds then stays as the view moves and as another choice is tried.
    #[test]
    fn coordinates_start_on_the_view_and_keep_what_they_hold() {
        let mut h = step_harness();
        assert!(h.query_by_role(Role::SpinButton).is_none() && draft(&h).coords.is_none());
        let view = framed(view_extent(&h.state().session)).unwrap();
        pick(&mut h, "Coordinates");
        assert_eq!(draft(&h).area, Area::Coordinates);
        let held = sides(&h).expect("filled from the view");
        assert!(held[0] <= view[0] && held[1] <= view[1] && held[2] >= view[2] && held[3] >= view[3], "{held:?} {view:?}");
        assert!(held.iter().zip(view).all(|(a, b)| (a - b).abs() <= 1e-5), "{held:?} {view:?}");
        assert!(held.iter().all(|v| ((v * 1e5).round() - v * 1e5).abs() < 1e-6), "five decimals: {held:?}");
        for field in ["West", "East", "South", "North"] {
            h.get_by_role_and_label(Role::SpinButton, field);
        }
        assert_eq!(sent(&h), Ok(Some(held.into())));
        h.state_mut().session.map_mut().camera.center.x += 1_000_000.0;
        h.run_steps(4);
        assert_eq!(sides(&h), Some(held), "the view moved");
        pick(&mut h, "View");
        assert!(h.query_by_role(Role::SpinButton).is_none());
        assert_eq!(sent(&h), Ok(None));
        pick(&mut h, "Coordinates");
        assert_eq!(sides(&h), Some(held));
    }

    /// A view over ±180° is cut there, as `layout.publication` cuts the view.
    #[test]
    fn a_view_over_the_antimeridian_is_cut_at_180() {
        let mut h = map_wizard(
            |a| {
                let m = a.session.map_mut();
                m.camera.center = lonlat_to_merc(Coord::new(180.0, 0.0));
            },
            egui::vec2(1400.0, 1000.0),
        );
        let view = framed(view_extent(&h.state().session)).unwrap();
        pick(&mut h, "Coordinates");
        let [w, _, e, _] = sides(&h).unwrap();
        assert_eq!(e, 180.0);
        assert!(w > 0.0 && (w - view[0]).abs() <= 1e-5, "{w} {view:?}");
    }

    /// A value typed, with a decimal comma too, holds without Enter, cut to ±180 and ±90.
    #[test]
    fn a_typed_value_holds_without_enter_and_is_cut_to_the_earth() {
        for (field, at, text, want) in
            [("West", 0, "-40,5°", -40.5), ("East", 2, "200", 180.0), ("South", 1, "-95", -90.0), ("North", 3, "12.25", 12.25)]
        {
            let mut h = step_harness();
            pick(&mut h, "Coordinates");
            type_into(&mut h, field, text);
            click(&mut h, "Next");
            assert_eq!(sides(&h).unwrap()[at], want, "{field}: {text}");
        }
    }

    /// What reads as no finite number leaves the field as it was.
    #[test]
    fn a_value_that_is_no_finite_number_leaves_the_field() {
        for text in ["NaN", "inf", "-infinity"] {
            let mut h = step_harness();
            pick(&mut h, "Coordinates");
            let before = draft(&h).coords.clone();
            type_into(&mut h, "West", text);
            click(&mut h, "Next");
            assert_eq!(draft(&h).coords, before, "{text}");
        }
    }

    /// A short drag over a field moves it by hundredths, not degrees.
    #[test]
    fn a_short_drag_moves_a_field_by_hundredths() {
        let mut h = step_harness();
        pick(&mut h, "Coordinates");
        let before = sides(&h).unwrap()[0];
        let at = h.get_by_role_and_label(Role::SpinButton, "West").rect().center();
        let to = at + egui::vec2(10.0, 0.0);
        h.drag_at(at);
        h.run_steps(2);
        h.hover_at(to);
        h.run_steps(2);
        h.drop_at(to);
        h.run_steps(4);
        let moved = (sides(&h).unwrap()[0] - before).abs();
        assert!(moved > 0.0 && moved <= 0.1 + 1e-9, "moved {moved}°");
    }

    /// Coordinates out of order are said on the step, read "(none)" in the review, and Create says
    /// why and makes nothing; the choice stays marked, its fields shown.
    #[test]
    fn coordinates_out_of_order_are_said_and_make_nothing() {
        for bad in [[10.0, 0.0, 10.0, 5.0], [11.0, 0.0, 10.0, 5.0], [0.0, 5.0, 10.0, 5.0], [0.0, 6.0, 10.0, 5.0]] {
            let mut h = map_wizard(
                |a| {
                    let d = a.dialogs.publication.as_mut().unwrap();
                    (d.area, d.coords) = (Area::Coordinates, Some(bad.into()));
                },
                egui::vec2(1400.0, 1000.0),
            );
            assert!(h.query_by_label(ORDER).is_some(), "{bad:?}");
            assert_eq!(h.query_all_by_role(Role::SpinButton).count(), 4, "{bad:?}");
            let marked = h.get_by_role_and_label(Role::RadioButton, "Coordinates").accesskit_node().toggled();
            assert_eq!(marked, Some(egui::accesskit::Toggled::True), "{bad:?}");
            assert_eq!(area_label(&h.state().session, &draft(&h).area, draft(&h).coords.as_ref()), "(none)");
            assert_eq!(sent(&h), Err(ORDER.to_string()));
            h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Review;
            h.run_steps(4);
            let before = h.state().session.project.layouts.len();
            click(&mut h, "Create");
            assert_eq!(h.state().session.project.layouts.len(), before, "{bad:?}");
            assert_eq!(h.state().dialogs.open, Some("publicationWizard"));
        }
    }

    /// Coordinates picked over a pick that no longer holds never shows that pick's reason under
    /// the fields, not even in the frame of the click.
    #[test]
    fn picking_coordinates_shows_no_reason_of_the_pick_before() {
        let mut h = step_harness();
        // Shown once before, so no first-show pass hides the frame of the click.
        pick(&mut h, "Coordinates");
        let map = MapOwner::of(&h.state().session);
        h.state_mut().dialogs.publication.as_mut().unwrap().area = Area::Layer { map, layer: u64::MAX };
        h.run_steps(4);
        h.get_by_role_and_label(Role::RadioButton, "Coordinates").click();
        h.step();
        assert_eq!(draft(&h).area, Area::Coordinates);
        assert!(h.query_by_label("The layer picked is no longer in the map: pick the map extent again.").is_none());
    }

    /// Typed coordinates name no map or layer: they hold through another map, a rename, a layer
    /// removed and a selection cleared, and the review shows them.
    #[test]
    fn coordinates_hold_whatever_changes_in_the_session() {
        let mut app = app();
        let coords = Some(Coords::from([-10.5, -20.0, 30.0, 40.25]));
        for (command, params) in [
            ("map.rename", json!({"name": "Renamed"})),
            ("select.byAttributes", json!({"layer": "Cities", "where": "name = 'Tokyo'"})),
            ("select.clear", Value::Null),
            ("layer.remove", json!({"layer": "Cities"})),
            ("map.new", json!({})),
        ] {
            app.run(command, params).unwrap();
            assert_eq!(area_extent(&app.session, &Area::Coordinates, coords.as_ref()), Ok(coords.clone()), "{command}");
        }
        assert_eq!(area_label(&app.session, &Area::Coordinates, coords.as_ref()), "West -10.5, South -20, East 30, North 40.25");
    }

    /// On the globe the choice is off; one picked before no longer holds, and is said.
    #[test]
    fn a_map_on_the_globe_takes_no_coordinates() {
        let globe = |a: &mut RustGisApp| a.session.map_mut().projection = rustgis_engine::map::Projection::Globe;
        let h = map_wizard(globe, egui::vec2(1400.0, 1000.0));
        assert!(h.get_by_role_and_label(Role::RadioButton, "Coordinates").accesskit_node().is_disabled());
        let h = map_wizard(
            |a| {
                globe(a);
                let d = a.dialogs.publication.as_mut().unwrap();
                (d.area, d.coords) = (Area::Coordinates, Some([0.0, 0.0, 1.0, 1.0].into()));
            },
            egui::vec2(1400.0, 1000.0),
        );
        assert!(h.query_by_label(ON_GLOBE).is_some());
        assert_eq!(sent(&h), Err(ON_GLOBE.to_string()));
        assert_eq!(area_label(&h.state().session, &draft(&h).area, draft(&h).coords.as_ref()), "(none)");
    }

    /// Create frames the typed area, for a sheet and a figure, the whole world on Mercator too.
    #[test]
    fn create_frames_the_typed_area() {
        for (size, coords) in
            [("a4", [100.0, 10.0, 120.0, 30.0]), ("figure-1col", [100.0, 10.0, 120.0, 30.0]), ("a4", [-180.0, -90.0, 180.0, 90.0])]
        {
            let mut app = app();
            open(&mut app);
            let d = app.dialogs.publication.as_mut().unwrap();
            d.size = size.into();
            (d.area, d.coords, d.step) = (Area::Coordinates, Some(coords.into()), Step::Review);
            let before = app.session.project.layouts.len();
            let mut h = harness(app);
            click(&mut h, "Create");
            let layouts = &h.state().session.project.layouts;
            assert_eq!(layouts.len(), before + 1, "{size} {coords:?}");
            let center = layouts.last().unwrap().elements.iter().find_map(|el| match &el.kind {
                rustgis_engine::map::layout::ElementKind::MapFrame { center, .. } if el.name == "Map Frame" => Some(*center),
                _ => None,
            });
            let c = center.expect("the map frame");
            let [w, s, e, n] = coords;
            assert!(c.x >= w && c.x <= e && c.y >= s && c.y <= n, "{size}: {c:?}");
        }
    }

    /// The fields stay inside the window at its smallest.
    #[test]
    fn the_coordinate_fields_stay_in_the_window() {
        let mut h = map_wizard(|_| {}, egui::vec2(420.0, 600.0));
        pick(&mut h, "Coordinates");
        for field in ["West", "East", "South", "North"] {
            let right = h.get_by_role_and_label(Role::SpinButton, field).rect().right();
            assert!(right <= 420.0, "{field} runs to {right}");
        }
    }

    /// Opened again after Cancel, the wizard is back on the view with no coordinates.
    #[test]
    fn cancel_forgets_the_coordinates() {
        let mut h = step_harness();
        pick(&mut h, "Coordinates");
        click(&mut h, "Cancel");
        open(h.state_mut());
        let d = draft(&h);
        assert!(d.area == Area::View && d.coords.is_none());
    }

    const UTM: &str = "EPSG:32633";
    const UTM_LINE: &str = "Easting and northing in EPSG:32633 (m)";
    const SYSTEM_CHANGED: &str = "The map's coordinate system changed since the coordinates were typed: go back to the Map step";
    const AREA: [f64; 4] = [500_000.0, 5_000_000.0, 600_000.0, 5_100_000.0];

    /// The map in `code`, its view 200 m a pixel around 550 km east, 5 050 km north.
    fn in_system(a: &mut RustGisApp, code: &str) {
        a.run("map.projection", json!({"type": code})).unwrap();
        let camera = &mut a.session.map_mut().camera;
        camera.center = Coord::new(550_000.25, 5_050_000.75);
        camera.res = 200.0;
    }

    fn utm_harness() -> Wizard {
        map_wizard(|a| in_system(a, UTM), egui::vec2(1400.0, 1000.0))
    }

    fn typed(sides: [f64; 4], crs: &str) -> Coords {
        Coords { sides, crs: Some(crs.to_string()) }
    }

    /// The wizard on the map step in the map's `code`, holding `coords`.
    fn holding(code: &str, coords: Coords) -> Wizard {
        map_wizard(
            |a| {
                in_system(a, code);
                let d = a.dialogs.publication.as_mut().unwrap();
                (d.area, d.coords) = (Area::Coordinates, Some(coords));
            },
            egui::vec2(1400.0, 1000.0),
        )
    }

    fn change(h: &mut Wizard, code: &str) {
        h.state_mut().run("map.projection", json!({"type": code})).unwrap();
        h.run_steps(4);
    }

    /// `got` holds the longitude/latitude places of the rectangle `old`, given in `from`, in the
    /// system `to`.
    fn holds_places(got: [f64; 4], old: [f64; 4], from: &str, to: &str) {
        let flat = |code: &str| Flat::of(&Projection::from_code(code).unwrap());
        let (from, to) = (flat(from), flat(to));
        let [w, s, e, n] = old;
        for c in [Coord::new(w, s), Coord::new(w, n), Coord::new(e, s), Coord::new(e, n)] {
            let at = to.forward(from.inverse(c).unwrap()).unwrap();
            assert!(got[0] <= at.x && at.x <= got[2] && got[1] <= at.y && at.y <= got[3], "{at:?} outside {got:?}");
        }
    }

    /// Web Mercator, a world preset, its ESRI code and a local view keep longitude and latitude.
    #[test]
    fn a_map_with_no_projected_system_of_its_own_keeps_degrees() {
        for code in ["mercator", "robinson", "ESRI:54030", "local:7.4386,46.9511"] {
            let mut h = map_wizard(|a| drop(a.run("map.projection", json!({"type": code})).unwrap()), egui::vec2(1400.0, 1000.0));
            pick(&mut h, "Coordinates");
            let c = draft(&h).coords.clone().unwrap();
            assert_eq!(c.crs, None, "{code}");
            assert!(c.sides.iter().all(|v| v.abs() <= 180.0), "{code}: {c:?}");
            assert!(h.query_by_label_contains("Easting and northing").is_none(), "{code}");
        }
    }

    /// A system whose axes don't point east, then north, keeps degrees, as the pointer readout
    /// refuses it an easting and northing.
    #[test]
    fn a_system_with_other_axes_keeps_degrees() {
        for code in ["EPSG:5513", "EPSG:22285"] {
            let mut h = map_wizard(|a| drop(a.run("map.projection", json!({"type": code})).unwrap()), egui::vec2(1400.0, 1000.0));
            pick(&mut h, "Coordinates");
            assert_eq!(draft(&h).coords.as_ref().unwrap().crs, None, "{code}");
        }
    }

    /// On a map in a projected system the fields start on the view's rectangle there, rounded
    /// outward to whole units, and the step names the system and its unit.
    #[test]
    fn a_projected_map_starts_on_the_view_in_its_units() {
        let mut h = utm_harness();
        pick(&mut h, "Coordinates");
        let c = draft(&h).coords.clone().unwrap();
        assert_eq!(c.crs.as_deref(), Some(UTM));
        let (w, height) = h.state().session.view_size;
        let view = h.state().session.map().camera.extent(w, height);
        let want = [view.min_x.floor(), view.min_y.floor(), view.max_x.ceil(), view.max_y.ceil()];
        assert_eq!(c.sides, want);
        assert!(h.query_by_label(UTM_LINE).is_some());
        let feet = holding("EPSG:2263", typed([900_000.0, 100_000.0, 1_000_000.0, 200_000.0], "EPSG:2263"));
        assert!(feet.query_by_label("Easting and northing in EPSG:2263 (ftUS)").is_some());
    }

    /// Typed in the map's units: a decimal comma or point, no cut at ±180, and the unit and axis
    /// the pointer readout writes pasted with it, each in its own system and field.
    #[test]
    fn a_value_in_map_units_is_read_whole() {
        const FEET: &str = "EPSG:2263";
        for (code, field, at, text, want) in [
            (UTM, "West", 0, "512345,5", 512_345.5),
            (UTM, "West", 0, "512345.5", 512_345.5),
            (UTM, "West", 0, "-512345", -512_345.0),
            (UTM, "West", 0, "512345 m", 512_345.0),
            ("EPSG:2222", "North", 3, "512345 ft", 512_345.0),
            (UTM, "West", 0, "2600000 mE", 2_600_000.0),
            (UTM, "South", 1, "1200000 mN", 1_200_000.0),
            (UTM, "East", 2, "512345 E", 512_345.0),
            (UTM, "North", 3, "512345 N", 512_345.0),
            (FEET, "West", 0, "512345 ftUS", 512_345.0),
            (FEET, "West", 0, "512345 ftUSE", 512_345.0),
            (FEET, "North", 3, "512345 ftUSN", 512_345.0),
            ("EPSG:2222", "West", 0, "512345 ftE", 512_345.0),
            ("EPSG:2222", "South", 1, "512345 ftN", 512_345.0),
        ] {
            let mut h = map_wizard(|a| in_system(a, code), egui::vec2(1400.0, 1000.0));
            pick(&mut h, "Coordinates");
            type_into(&mut h, field, text);
            click(&mut h, "Next");
            assert_eq!(sides(&h).unwrap()[at], want, "{code} {field}: {text}");
        }
    }

    /// A value typed in a field in map units, read once typed, holds when the click that ends it
    /// takes the field away: a step of the list, or another map extent.
    #[test]
    fn a_value_typed_in_map_units_holds_when_the_click_takes_the_field_away() {
        for (role, away) in [(Role::Button, "Review"), (Role::RadioButton, "View"), (Role::RadioButton, "Layer")] {
            let mut h = utm_harness();
            pick(&mut h, "Coordinates");
            type_into(&mut h, "West", "512345");
            h.get_by_role_and_label(role, away).click();
            h.run_steps(4);
            assert!(h.query_by_role(Role::SpinButton).is_none(), "{away}");
            assert_eq!(sides(&h).unwrap()[0], 512_345.0, "{away}");
        }
    }

    /// A value in another unit than the map's, or of the other axis than the field's, would name
    /// another place: it leaves the field as it was.
    #[test]
    fn a_value_of_another_unit_or_axis_leaves_the_field() {
        for (field, text) in [
            ("West", "512345 ftUS"),
            ("West", "512345 ftE"),
            ("West", "512345 ft"),
            ("South", "512345 ftUSN"),
            ("West", "1200000 mN"),
            ("East", "1200000 N"),
            ("South", "512345 mE"),
            ("North", "512345 E"),
        ] {
            let mut h = utm_harness();
            pick(&mut h, "Coordinates");
            let before = sides(&h);
            type_into(&mut h, field, text);
            click(&mut h, "Next");
            assert_eq!(sides(&h), before, "{field}: {text}");
        }
    }

    /// A comma with exactly three digits after it may part the thousands, and what is no finite
    /// number names no place: both leave the field as it was, typed key by key too.
    #[test]
    fn an_ambiguous_or_unreadable_value_leaves_a_field_in_map_units() {
        for text in ["512,345", "1,234,567", "512,345 mE", "NaN", "inf"] {
            for key_by_key in [false, true] {
                let mut h = utm_harness();
                pick(&mut h, "Coordinates");
                let before = sides(&h);
                h.get_by_role_and_label(Role::SpinButton, "West").click();
                h.run_steps(4);
                let parts: Vec<String> = if key_by_key { text.chars().map(String::from).collect() } else { vec![text.to_string()] };
                for part in parts {
                    h.event(egui::Event::Text(part));
                    h.run_steps(2);
                }
                click(&mut h, "Next");
                assert_eq!(sides(&h), before, "{text}, key by key: {key_by_key}");
            }
        }
        // In degrees the comma is the decimal one, whatever follows it.
        let mut h = step_harness();
        pick(&mut h, "Coordinates");
        type_into(&mut h, "West", "40,125");
        click(&mut h, "Next");
        assert_eq!(sides(&h).unwrap()[0], 40.125);
    }

    /// Create sends the rectangle in the map's system, so the frame is centred inside it; the
    /// review names the system.
    #[test]
    fn create_frames_the_rectangle_in_the_maps_system() {
        let mut h = holding(UTM, typed(AREA, UTM));
        assert_eq!(sent(&h), Ok(Some(typed(AREA, UTM))));
        h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Review;
        h.run_steps(4);
        assert!(h.query_by_label("West 500000, South 5000000, East 600000, North 5100000 (EPSG:32633)").is_some());
        let before = h.state().session.project.layouts.len();
        click(&mut h, "Create");
        let layouts = &h.state().session.project.layouts;
        assert_eq!(layouts.len(), before + 1);
        let center = layouts.last().unwrap().elements.iter().find_map(|el| match &el.kind {
            rustgis_engine::map::layout::ElementKind::MapFrame { center, .. } if el.name == "Map Frame" => Some(*center),
            _ => None,
        });
        let at = h.state().session.map().flat().forward(center.expect("the map frame")).unwrap();
        assert!((at.x - 550_000.0).abs() < 1_000.0 && (at.y - 5_050_000.0).abs() < 1_000.0, "{at:?}");
    }

    /// Sides out of order are said in map units as they are in degrees.
    #[test]
    fn sides_out_of_order_in_map_units_are_said() {
        let h = holding(UTM, typed([600_000.0, 5_000_000.0, 500_000.0, 5_100_000.0], UTM));
        assert!(h.query_by_label(ORDER).is_some());
        assert_eq!(sent(&h), Err(ORDER.to_string()));
    }

    /// The step converts the coordinates held to the map's system as it is now: to another zone,
    /// to degrees and back.
    #[test]
    fn the_step_converts_the_coordinates_to_the_maps_new_system() {
        let mut h = holding(UTM, typed(AREA, UTM));
        change(&mut h, "EPSG:32634");
        let zone = draft(&h).coords.clone().unwrap();
        assert_eq!(zone.crs.as_deref(), Some("EPSG:32634"));
        assert!(zone.sides.iter().all(|v| v.fract() == 0.0), "{zone:?}");
        holds_places(zone.sides, AREA, UTM, "EPSG:32634");
        change(&mut h, "mercator");
        let degrees = draft(&h).coords.clone().unwrap();
        assert_eq!(degrees.crs, None);
        let [w, s, e, n] = degrees.sides;
        assert!(w > 10.0 && e < 22.0 && s > 44.0 && n < 47.0 && w < e && s < n, "{degrees:?}");
        change(&mut h, UTM);
        let back = draft(&h).coords.clone().unwrap();
        assert_eq!(back.crs.as_deref(), Some(UTM));
        holds_places(back.sides, AREA, UTM, UTM);
    }

    /// An area over ±180° is cut there in degrees, as a view over it is, not widened to the other
    /// way round the world.
    #[test]
    fn an_area_over_the_antimeridian_is_cut_at_180_in_degrees() {
        const ZONE: &str = "EPSG:32660";
        for (sides, side) in
            [([600_000.0, 5_500_000.0, 800_000.0, 5_600_000.0], 2), ([650_000.0, 5_500_000.0, 1_200_000.0, 5_600_000.0], 0)]
        {
            let mut h = holding(ZONE, typed(sides, ZONE));
            change(&mut h, "mercator");
            let [w, s, e, n] = draft(&h).coords.as_ref().unwrap().sides;
            assert!(e - w < 20.0 && w < e && s < n, "{w} {e}");
            assert_eq!([w, s, e, n][side].abs(), 180.0, "{w} {e}");
        }
    }

    /// Where nothing of the area held has a place in the new system, the fields start on the view.
    #[test]
    fn an_area_with_no_place_in_the_new_system_starts_again_on_the_view() {
        let mut h = map_wizard(
            |a| {
                let d = a.dialogs.publication.as_mut().unwrap();
                (d.area, d.coords) = (Area::Coordinates, Some([170.0, -45.0, 175.0, -40.0].into()));
            },
            egui::vec2(1400.0, 1000.0),
        );
        change(&mut h, "EPSG:2056");
        let got = draft(&h).coords.clone().unwrap();
        assert_eq!(got.crs.as_deref(), Some("EPSG:2056"));
        let (w, height) = h.state().session.view_size;
        let view = h.state().session.map().camera.extent(w, height);
        assert_eq!(got.sides, [view.min_x.floor(), view.min_y.floor(), view.max_x.ceil(), view.max_y.ceil()]);
    }

    /// An area around a pole keeps every longitude and the pole itself in degrees, whether the
    /// grid over it lands on them or not, and loses nothing to be said.
    #[test]
    fn an_area_around_a_pole_keeps_the_pole_in_degrees() {
        const SOUTH: &str = "EPSG:3031";
        for sides in [[-1_000_000.0, -1_000_000.0, 1_000_000.0, 1_000_000.0], [-300_000.0, -310_000.0, 1_700_000.0, 1_690_000.0]] {
            let mut h = holding(SOUTH, typed(sides, SOUTH));
            let before = h.state().session.notice_mark();
            change(&mut h, "mercator");
            let [w, s, e, n] = draft(&h).coords.as_ref().unwrap().sides;
            assert_eq!([w, s, e], [-180.0, -90.0, 180.0], "{sides:?}");
            assert!(n > -90.0 && n < -60.0, "{sides:?}: {n}");
            assert_eq!(h.state().session.notice_mark(), before, "{sides:?}");
        }
    }

    /// What a conversion loses of the area typed is said, once: all of it, where no place of it is
    /// in the new system, part of it, and what lies past ±180° in degrees. A conversion that keeps
    /// the area says nothing.
    #[test]
    fn what_a_conversion_loses_of_the_area_is_said_once() {
        const ZONE: &str = "EPSG:32660";
        for (code, held, to, said) in [
            (
                "mercator",
                Coords::from([170.0, -45.0, 175.0, -40.0]),
                "EPSG:2056",
                Some("No part of the area typed has a place in the map's new system: the coordinates start again on the view."),
            ),
            (
                ZONE,
                typed([600_000.0, 5_500_000.0, 800_000.0, 5_600_000.0], ZONE),
                "mercator",
                Some("The area typed crosses ±180°: it is cut there."),
            ),
            (
                "mercator",
                Coords::from([0.0, 30.0, 100.0, 50.0]),
                "EPSG:2056",
                Some("Part of the area typed has no place in the map's new system: it is left out of the box."),
            ),
            (UTM, typed(AREA, UTM), "mercator", None),
        ] {
            let mut h = holding(code, held);
            let before = h.state().session.notice_mark();
            change(&mut h, to);
            h.run_steps(8);
            let session = &h.state().session;
            match said {
                Some(said) => {
                    assert_eq!(session.notice_mark(), before + 1, "{to}");
                    assert!(h.query_by_label(said).is_none(), "a notice, not a line of the step");
                    assert_eq!(session.notices_since(before).first().map(|n| n.text.as_str()), Some(said), "{to}");
                }
                None => assert_eq!(session.notice_mark(), before, "{to}"),
            }
        }
    }

    /// Sides out of order name no area to convert: after a change of system the fields start on the
    /// view again, which is said, instead of becoming an ordered box nobody typed.
    #[test]
    fn sides_out_of_order_are_not_converted_into_an_area_nobody_typed() {
        for sides in [[600_000.0, 5_000_000.0, 500_000.0, 5_100_000.0], [500_000.0, 5_100_000.0, 600_000.0, 5_100_000.0]] {
            let mut h = holding(UTM, typed(sides, UTM));
            let before = h.state().session.notice_mark();
            change(&mut h, "EPSG:32634");
            let got = draft(&h).coords.clone().unwrap();
            assert_eq!(got.crs.as_deref(), Some("EPSG:32634"));
            let (w, height) = h.state().session.view_size;
            let view = h.state().session.map().camera.extent(w, height);
            assert_eq!(got.sides, [view.min_x.floor(), view.min_y.floor(), view.max_x.ceil(), view.max_y.ceil()], "{sides:?}");
            let said = h.state().session.notices_since(before);
            assert_eq!(
                said.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
                ["The coordinates typed were out of order and can't be converted: they start again on the view."],
                "{sides:?}"
            );
        }
    }

    /// Changed while on the review, the coordinates read "(none)", and Create says to go back to
    /// the Map step and makes nothing.
    #[test]
    fn a_system_changed_on_the_review_makes_nothing() {
        let mut h = holding(UTM, typed(AREA, UTM));
        h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Review;
        h.run_steps(4);
        change(&mut h, "EPSG:32634");
        assert_eq!(draft(&h).coords, Some(typed(AREA, UTM)), "converted only as the step shows");
        assert_eq!(area_label(&h.state().session, &draft(&h).area, draft(&h).coords.as_ref()), "(none)");
        assert_eq!(sent(&h), Err(SYSTEM_CHANGED.to_string()));
        let before = h.state().session.project.layouts.len();
        click(&mut h, "Create");
        assert_eq!(h.state().session.project.layouts.len(), before);
        assert_eq!(h.state().dialogs.open, Some("publicationWizard"));
    }

    /// Another map in the same system, and a rename, leave the coordinates as they are.
    #[test]
    fn coordinates_hold_across_maps_of_the_same_system() {
        let mut h = holding(UTM, typed(AREA, UTM));
        h.state_mut().run("map.rename", json!({"name": "Renamed"})).unwrap();
        h.run_steps(2);
        h.state_mut().run("map.new", json!({})).unwrap();
        change(&mut h, UTM);
        assert_eq!(draft(&h).coords, Some(typed(AREA, UTM)));
        assert_eq!(sent(&h), Ok(Some(typed(AREA, UTM))));
    }

    /// Undoing the change of system converts them back by the same rule.
    #[test]
    fn undoing_a_change_of_system_converts_them_again() {
        let mut h = holding(UTM, typed(AREA, UTM));
        change(&mut h, "EPSG:32634");
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(4);
        let back = draft(&h).coords.clone().unwrap();
        assert_eq!(back.crs.as_deref(), Some(UTM));
        holds_places(back.sides, AREA, UTM, UTM);
    }

    /// A short drag moves a field in map units by about the view's pixels.
    #[test]
    fn a_short_drag_moves_a_field_in_map_units_by_pixels() {
        let mut h = holding(UTM, typed(AREA, UTM));
        let at = h.get_by_role_and_label(Role::SpinButton, "West").rect().center();
        let to = at + egui::vec2(10.0, 0.0);
        h.drag_at(at);
        h.run_steps(2);
        h.hover_at(to);
        h.run_steps(2);
        h.drop_at(to);
        h.run_steps(4);
        let moved = sides(&h).unwrap()[0] - AREA[0];
        assert!((200.0..=10.0 * 200.0 + 1.0).contains(&moved), "moved {moved} m");
    }

    /// Fields holding seven digits stay inside the window at its smallest.
    #[test]
    fn the_fields_in_map_units_stay_in_the_window() {
        let h = map_wizard(
            |a| {
                in_system(a, UTM);
                let d = a.dialogs.publication.as_mut().unwrap();
                (d.area, d.coords) = (Area::Coordinates, Some(typed([-9_999_999.125, 1_000_000.0, 9_999_999.125, 9_999_999.0], UTM)));
            },
            egui::vec2(420.0, 600.0),
        );
        for field in ["West", "East", "South", "North"] {
            let right = h.get_by_role_and_label(Role::SpinButton, field).rect().right();
            assert!(right <= 420.0, "{field} runs to {right}");
        }
        assert!(h.get_by_label(UTM_LINE).rect().right() <= 420.0);
    }
}
