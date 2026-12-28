//! Runtime construction for boxes on ordinary polygon layers. No fields or saved metadata are
//! added to a dataset. Construction snapshots accompany undo/redo. Handles require the recorded
//! geometry to match the feature; foreign geometry is never fitted to a new box. Insert/delete
//! edits through `design::apply` forget records, while sync and restore paths can retain them
//! subject to that geometry-equality check.
use rustgis_data::raster::{Crs, ImageGrid, Transformer};
use rustgis_data::{Geometry, GeometryType};
use rustgis_geom::Coord;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::borrow::Cow;

use crate::construction::{Cache, Construction, Record};
use crate::{CmdResult, Session};

/// A frozen planar grid, with x right and y down. The default is Web Mercator grid metres,
/// not ground metres. A GeoTIFF's original grid can be supplied through [`Self::from_grid`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Frame {
    pub epsg: u32,
    pub width: u32,
    pub height: u32,
    pub affine: [f64; 6],
}
impl Default for Frame {
    fn default() -> Self {
        Self { epsg: 3857, width: 1, height: 1, affine: [0., 1., 0., 0., 0., -1.] }
    }
}
thread_local! {
    static PROJECTION: std::cell::RefCell<Option<(u32, std::rc::Rc<Transformer>)>> = const { std::cell::RefCell::new(None) };
}
impl Frame {
    pub fn from_grid(grid: &ImageGrid) -> Result<Self, String> {
        let epsg = u32::from(grid.crs().epsg());
        if epsg == 0 {
            return Err("construction grids currently require a recognised EPSG coordinate system".into());
        }
        let frame = Self { epsg, width: grid.width(), height: grid.height(), affine: grid.affine() };
        frame.grid()?;
        Ok(frame)
    }
    fn grid(&self) -> Result<ImageGrid, String> {
        let crs = Crs::from_epsg(self.epsg)
            .filter(|c| !c.lacks_datum_shift())
            .ok_or("construction grid needs a supported EPSG coordinate system")?;
        ImageGrid::new(self.width, self.height, crs, self.affine).map_err(|e| e.to_string())
    }
    fn projection(&self) -> Option<std::rc::Rc<Transformer>> {
        PROJECTION.with(|cache| {
            let mut cache = cache.borrow_mut();
            if let Some((_, t)) = cache.as_ref().filter(|(e, _)| *e == self.epsg) {
                return Some(std::rc::Rc::clone(t));
            }
            let t = std::rc::Rc::new(self.grid().ok()?.crs().transformer().ok()?);
            *cache = Some((self.epsg, std::rc::Rc::clone(&t)));
            Some(t)
        })
    }
    pub fn to_lonlat(&self, p: [f64; 2]) -> Option<Coord> {
        self.projection()?.to_lonlat(self.to_world(p)?)
    }
    /// A grid place in the frame's system.
    pub fn to_world(&self, p: [f64; 2]) -> Option<Coord> {
        self.grid().ok()?.to_world(p[0], p[1])
    }
    /// The frame's system, when it is one construction grids take.
    pub fn crs(&self) -> Option<Crs> {
        self.grid().ok().map(|g| g.crs())
    }
    /// Whether it is a projected system's own grid ([`Frame::for_crs`]) other than Web
    /// Mercator's: one grid unit per unit of the system, not an image's pixels.
    pub fn is_system_grid(&self) -> bool {
        let d = Self::default();
        self.epsg != d.epsg
            && self.width == d.width
            && self.height == d.height
            && self.affine == d.affine
            && self.crs().is_some_and(rustgis_analysis::works_in)
    }
    /// The construction grid of a layer held in `crs` (#2032 C2f-6): its own system, one grid
    /// unit per unit of it, y down (so a grid y is minus its northing), when it is a projected
    /// system with an EPSG code that construction grids take
    /// ([`rustgis_analysis::works_in`]); Web Mercator grid metres ([`Frame::default`]) otherwise.
    /// A shape built in it is written in the layer's own coordinates as built.
    pub fn for_crs(crs: Crs) -> Self {
        let own = Self { epsg: u32::from(crs.epsg()), ..Self::default() };
        if crs.epsg() != 0 && rustgis_analysis::works_in(crs) && own.crs() == Some(crs) { own } else { Self::default() }
    }
    pub fn to_local(&self, c: Coord) -> Option<[f64; 2]> {
        let (x, y) = self.grid().ok()?.to_pixel(self.projection()?.from_lonlat(c)?)?;
        Some([x, y])
    }
}

/// Clockwise degrees from the grid's positive x axis. Every edit regenerates four corners from
/// these parameters, never repeatedly rotating the previous polygon's vertices.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoxSpec {
    #[serde(default)]
    pub frame: Frame,
    pub center: [f64; 2],
    pub width: f64,
    pub height: f64,
    pub angle: f64,
}
impl BoxSpec {
    pub fn axes(&self) -> ([f64; 2], [f64; 2]) {
        let (s, c) = self.angle.rem_euclid(360.).to_radians().sin_cos();
        ([c, s], [-s, c])
    }
    pub fn point(&self, x: f64, y: f64) -> [f64; 2] {
        let (u, v) = self.axes();
        [self.center[0] + u[0] * x + v[0] * y, self.center[1] + u[1] * x + v[1] * y]
    }
    pub fn corners(&self) -> [[f64; 2]; 4] {
        let (w, h) = (self.width / 2., self.height / 2.);
        [self.point(-w, -h), self.point(w, -h), self.point(w, h), self.point(-w, h)]
    }
    pub fn geometry(&self) -> Result<Geometry, String> {
        self.built().map(|b| b.lonlat)
    }
    /// The box in longitude/latitude, and its corners in its frame's system.
    pub(crate) fn built(&self) -> Result<crate::construction::Built, String> {
        self.frame.grid()?;
        if !self.center.iter().chain([&self.width, &self.height, &self.angle]).all(|v| v.is_finite() && v.abs() <= 1e12)
            || self.width < 1e-6
            || self.height < 1e-6
        {
            return Err("a box needs finite coordinates, angle and positive dimensions".into());
        }
        let (mut ring, mut world) = (Vec::with_capacity(5), Vec::with_capacity(5));
        for p in self.corners() {
            world.push(self.frame.to_world(p).ok_or("box corner is outside its construction grid")?);
            ring.push(
                self.frame
                    .to_lonlat(p)
                    .filter(|c| c.is_finite() && c.x.abs() <= 180. && c.y.abs() < 85.05)
                    .ok_or("box crosses an unsupported projection boundary or the polar editing limit")?,
            );
        }
        let span = ring.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max) - ring.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
        if span > 180. {
            return Err("boxes crossing the antimeridian are not supported".into());
        }
        let mut sign = 0.;
        for i in 0..4 {
            let (Some(a), Some(b), Some(c)) = (ring.get(i), ring.get((i + 1) % 4), ring.get((i + 2) % 4)) else {
                return Err("missing box corner".into());
            };
            let turn = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
            if !turn.is_finite() || turn == 0. || (sign != 0. && turn.signum() != sign) {
                return Err("box folds or collapses after transformation; use a smaller box".into());
            }
            sign = turn.signum();
        }
        Ok(crate::construction::Built::new(&self.frame, ring, world, sign < 0.))
    }
}

impl Session {
    /// Only unchanged boxes constructed in this session get constrained handles. Imported
    /// polygons and boxes whose vertices were independently edited are never silently refitted.
    pub fn box_spec(&self, layer: u32, row: usize) -> Option<BoxSpec> {
        let g = self.map().layer(layer)?.dataset.features.geometry(row)?;
        self.constructions.get(Cache::key(self, layer, row)?, &g).and_then(|r| r.spec.box_spec().cloned())
    }
}

// Shared feature intake also supports standalone tables; a box always targets a layer.
fn reject_table(p: &Value) -> Result<(), String> {
    if p.get("table").is_some_and(|t| !t.is_null()) {
        return Err("rotated boxes require a polygon layer; the 'table' parameter is unsupported".into());
    }
    Ok(())
}
pub(crate) fn new_box_inputs(input: &crate::cmd::InputContext<'_>, p: &Value) -> Result<crate::cmd::Inputs, String> {
    reject_table(p)?;
    crate::cmd::design::new_feature_inputs(input, p)
}
pub fn check_layer(s: &Session, id: u32) -> Result<(), String> {
    if s.map().body != "earth" {
        return Err("rotated box grids currently require an Earth map".into());
    }
    if !s.map().editing.settings.enabled {
        return Err(rustgis_data::error::ErrorCode::EditingDisabled.message(crate::cmd::design::EDITING_DISABLED));
    }
    let l = s.map().layer(id).ok_or_else(|| rustgis_data::error::ErrorCode::LayerNotFound.message("select an editable polygon layer"))?;
    if l.is_streamed() || l.graphics || l.raster.is_some() || !matches!(l.geometry_type(), GeometryType::Polygon | GeometryType::None) {
        return Err("choose a loaded editable polygon layer".into());
    }
    Ok(())
}
/// Interactive activation additionally requires a view the pointer-based editor supports.
/// Geometry commands only check the layer: their frozen construction grid is view-independent.
pub fn check_tool(s: &Session, id: u32) -> Result<(), String> {
    check_layer(s, id)?;
    if s.map().projection.is_globe() || s.map().camera.pitch != 0. {
        return Err("the Rotated Box tool requires a flat Earth map with zero pitch".into());
    }
    Ok(())
}
fn parsed(p: &Value, previous_frame: Option<&Frame>) -> Result<BoxSpec, String> {
    let value = p.get("box").ok_or("box is required")?;
    let mut b: BoxSpec = BoxSpec::deserialize(value).map_err(|e| e.to_string())?;
    if value.get("frame").is_none()
        && let Some(frame) = previous_frame
    {
        b.frame = frame.clone();
    }
    if !b.angle.is_finite() || b.angle.abs() > 1e12 {
        return Err("box angle must be finite".into());
    }
    b.angle = b.angle.rem_euclid(360.);
    b.geometry()?;
    Ok(b)
}
fn row(p: &Value) -> Result<usize, String> {
    p.get("row").and_then(Value::as_u64).and_then(|r| usize::try_from(r).ok()).ok_or_else(|| "row is required".into())
}
pub(crate) fn prospective(s: &Session, p: &Value) -> Result<Geometry, String> {
    let id = s.layer_id(p)?;
    check_layer(s, id)?;
    parsed(p, None)?.built()?.stored(s, id)
}
pub(crate) fn add(s: &mut Session, p: &Value) -> CmdResult {
    reject_table(p)?;
    let id = s.layer_id(p)?;
    check_layer(s, id)?;
    s.constructions.room()?;
    let b = parsed(p, None)?;
    if let Some(attributes) = p.get("attributes") {
        let attributes = attributes.as_object().ok_or("attributes must be an object")?;
        let layer = s.map().layer(id).ok_or("no layer")?;
        for field in attributes.keys() {
            if !layer.dataset.fields.iter().any(|f| f.name == *field) {
                return Err(format!("no attribute field '{field}'; add it to the layer first"));
            }
        }
    }
    let result = b.built()?.add(s, id, p)?;
    let row = result.get("row").and_then(Value::as_u64).and_then(|r| usize::try_from(r).ok()).ok_or("box was not added")?;
    remember(s, id, row, b.clone())?;
    Ok(json!({"row":row,"box":b}))
}
pub(crate) fn remember(s: &mut Session, id: u32, row: usize, spec: BoxSpec) -> Result<(), String> {
    let key = Cache::key(s, id, row).ok_or("box source changed")?;
    if key.3 == u64::MAX {
        return Err("feature IDs have reached their limit; create a fresh layer for boxes".into());
    }
    let g = s.map().layer(id).and_then(|l| l.dataset.features.geometry(row)).map(Cow::into_owned).ok_or("box geometry is missing")?;
    if !spec.built()?.as_stored(s, id, &g)? {
        return Err("an edit rule changed the box geometry".into());
    }
    s.constructions.remember(key, Record { spec: Construction::Box(spec), geometry: g })
}
pub(crate) fn update(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    check_layer(s, id)?;
    if p.get("attributes").is_some() {
        return Err("edit.updateBox changes the shape only; set attributes with edit.setValue".into());
    }
    let row = row(p)?;
    let key = Cache::key(s, id, row).ok_or("no such feature")?;
    let g = s.map().layer(id).and_then(|l| l.dataset.features.geometry(row)).ok_or("missing box geometry")?;
    let before = s
        .constructions
        .get(key, &g)
        .and_then(|r| r.spec.box_spec().cloned())
        .ok_or("this feature has no unchanged box construction; use Edit Vertices")?;
    if p.get("featureId").is_some_and(|v| v.as_u64() != Some(key.3)) {
        return Err("the feature changed during this edit".into());
    }
    let b = parsed(p, Some(&before.frame))?;
    if b.frame != before.frame {
        return Err("a box's construction grid is frozen; start another box to change grids".into());
    }
    b.built()?.replace(s, id, row)?;
    remember(s, id, row, b.clone())?;
    Ok(json!({"row":row,"box":b}))
}
pub(crate) fn delete_box(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    check_layer(s, id)?;
    let row = row(p)?;
    let key = Cache::key(s, id, row).ok_or("no such feature")?;
    if s.box_spec(id, row).is_none() {
        return Err("this feature has no unchanged box construction".into());
    }
    if p.get("featureId").is_some_and(|v| v.as_u64() != Some(key.3)) {
        return Err("the feature changed during this edit".into());
    }
    let layer = s.map_mut().layer_mut(id).ok_or("no layer")?;
    let before = layer.dataset.features.remove_row(row).ok_or("no such feature")?;
    layer.selection = layer.selection.iter().copied().filter(|r| *r != row).map(|r| if r > row { r - 1 } else { r }).collect();
    layer.touch_geometry();
    crate::cmd::design::apply(s, id, vec![crate::cmd::design::Change { before: Some(before), row: None }])?;
    Ok(json!({"deleted":1,"featureId":key.3}))
}
pub(crate) fn info(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let row = row(p)?;
    let b = s.box_spec(id, row).ok_or("this feature has no unchanged box construction")?;
    Ok(json!({"row":row,"box":b}))
}

#[cfg(test)]
mod tests {
    #[test]
    fn construction_tool_checks_code_absence_but_not_wrong_geometry() {
        use rustgis_data::error::ErrorCode;
        let mut s = crate::Session::new(crate::Project::default());
        s.run("edit.enable", &serde_json::json!({"on": true})).unwrap();
        for check in [super::check_tool, crate::circle_edit::check_tool] {
            let error = check(&s, u32::MAX).unwrap_err();
            assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::LayerNotFound));
            assert!(error.contains("select an editable polygon layer"));
        }
        let id = s.map_mut().add_dataset(rustgis_data::Dataset::new("Points", rustgis_data::GeometryType::Point, vec![]));
        for check in [super::check_tool, crate::circle_edit::check_tool] {
            let error = check(&s, id).unwrap_err();
            assert_eq!(error, "choose a loaded editable polygon layer");
            assert_eq!(ErrorCode::from_message(&error), None);
        }
    }
    use super::*;
    use rustgis_data::{Dataset, Field, FieldType};
    fn session() -> (Session, u32) {
        let mut s = Session::new(crate::Project::default());
        let id = s.map_mut().add_dataset(Dataset::new(
            "Boxes",
            GeometryType::Polygon,
            vec![Field::new("class", FieldType::Text), Field::new("_rustgis_box", FieldType::Text)],
        ));
        s.active_layer = Some(id);
        s.run("edit.enable", &json!({"on":true})).unwrap();
        (s, id)
    }
    fn spec() -> BoxSpec {
        BoxSpec { frame: Frame::default(), center: [1000., 1000.], width: 200., height: 100., angle: 30. }
    }
    #[test]
    fn annotation_grid_frame_refuses_unsupported_crs_before_drawing() {
        let affine = [500_000., 0.8, 0.2, 1000., 0.1, -0.8];
        assert!(Crs::from_epsg(65535).is_none());
        let grid = ImageGrid::new(400, 300, Crs::Epsg(65535), affine).unwrap();
        assert_eq!(Frame::from_grid(&grid).unwrap_err(), "construction grid needs a supported EPSG coordinate system");
    }
    #[test]
    fn annotation_grid_frame_rejects_custom_datum_and_retains_supported_pixel_round_trips() {
        let affine = [500_000., 0.8, 0.2, 1000., 0.1, -0.8];
        let custom = Crs::parse("+proj=aea +lat_1=20 +lat_2=60 +lat_0=40 +lon_0=-100 +ellps=clrk66 +units=m +no_defs").unwrap();
        assert!(custom.lacks_datum_shift());
        let grid = ImageGrid::new(400, 300, custom, affine).unwrap();
        assert_eq!(Frame::from_grid(&grid).unwrap_err(), "construction grids currently require a recognised EPSG coordinate system");
        for code in [3857, 32633] {
            let grid = ImageGrid::new(400, 300, Crs::from_epsg(code).unwrap(), affine).unwrap();
            let frame = Frame::from_grid(&grid).unwrap();
            let point = [200., 150.];
            let actual = frame.to_local(frame.to_lonlat(point).unwrap()).unwrap();
            assert!((actual[0] - point[0]).abs() < 1e-6 && (actual[1] - point[1]).abs() < 1e-6);
        }
    }
    fn add(s: &mut Session, b: &BoxSpec) -> usize {
        s.run("edit.addBox", &json!({"box":b,"attributes":{"class":"vehicle","_rustgis_box":"user-owned"}})).unwrap()["row"]
            .as_u64()
            .unwrap() as usize
    }
    #[test]
    fn box_edit_preserves_attributes_identity_and_construction_through_history() {
        let (mut s, id) = session();
        let b = spec();
        let row = add(&mut s, &b);
        let original = s.map().layer(id).unwrap().dataset.features[row].clone();
        let fields = s.map().layer(id).unwrap().dataset.fields.clone();
        let mut next = b.clone();
        next.angle = 112.;
        next.width = 310.;
        s.run("edit.updateBox", &json!({"row":row,"featureId":original.id,"box":next})).unwrap();
        let after = &s.map().layer(id).unwrap().dataset.features[row];
        assert_eq!(after.id, original.id);
        assert_eq!(after.attrs, original.attrs);
        assert_eq!(s.map().layer(id).unwrap().dataset.fields, fields);
        assert_eq!(s.box_spec(id, row), Some(next.clone()));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.box_spec(id, row), Some(b.clone()));
        assert_eq!(s.map().layer(id).unwrap().dataset.features[row].geometry, original.geometry);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.box_spec(id, row), Some(next));
        s.run("edit.delete", &json!({})).unwrap();
        assert!(s.box_spec(id, row).is_none());
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.box_spec(id, row).is_some());
    }
    #[test]
    fn box_edit_history_branch_does_not_lose_an_unchanged_boxes_construction() {
        let (mut s, id) = session();
        let b = spec();
        let first = add(&mut s, &b);
        let second = add(&mut s, &b);
        let mut next = b.clone();
        next.angle = 80.;
        s.run("edit.updateBox", &json!({"row":first,"box":next})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        for n in 0..45 {
            next.angle = f64::from(n);
            s.run("edit.updateBox", &json!({"row":second,"box":next})).unwrap();
        }
        assert_eq!(s.box_spec(id, first), Some(b));
        for _ in 0..40 {
            s.run("edit.undo", &json!({})).unwrap();
        }
        assert!(s.box_spec(id, first).is_some());
        assert!(s.box_spec(id, second).is_some());
    }
    #[test]
    fn box_edit_foreign_geometry_changes_disable_handles_and_undo_restores_them() {
        let (mut s, id) = session();
        let b = spec();
        let row = add(&mut s, &b);
        let changed = Geometry::Polygon(vec![vec![vec![Coord::new(0., 0.), Coord::new(1., 0.), Coord::new(0., 1.), Coord::new(0., 0.)]]]);
        s.run("edit.setGeometry", &json!({"row":row,"geometry":rustgis_data::io::geometry_to_geojson(&changed)})).unwrap();
        assert!(s.box_spec(id, row).is_none());
        assert!(s.run("edit.updateBox", &json!({"row":row,"box":b})).is_err());
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.box_spec(id, row), Some(b));
    }
    #[test]
    fn box_edit_uses_the_original_affine_grid_without_accumulating_rotation_error() {
        let grid = ImageGrid::new(400, 300, Crs::from_epsg(32633).unwrap(), [500_000., 0.8, 0.2, 1000., 0.1, -0.8]).unwrap();
        let mut b = BoxSpec { frame: Frame::from_grid(&grid).unwrap(), center: [200., 150.], width: 60., height: 30., angle: 0. };
        for angle in [0., 17., 90., 181., 359., 17.] {
            b.angle = angle;
            let Geometry::Polygon(polygons) = b.geometry().unwrap() else { panic!("polygon") };
            let ring = &polygons[0][0];
            assert_eq!(ring.len(), 5);
            assert_eq!(ring.first(), ring.last());
            for corner in b.corners() {
                assert!(ring.iter().take(4).any(|c| {
                    let q = b.frame.to_local(*c).unwrap();
                    (q[0] - corner[0]).abs() < 1e-5 && (q[1] - corner[1]).abs() < 1e-5
                }));
            }
            let c = b.corners();
            let a = [c[1][0] - c[0][0], c[1][1] - c[0][1]];
            let d = [c[2][0] - c[1][0], c[2][1] - c[1][1]];
            assert!((a[0] * d[0] + a[1] * d[1]).abs() < 1e-9);
            assert!((a[0].hypot(a[1]) - 60.).abs() < 1e-10);
            assert!((d[0].hypot(d[1]) - 30.).abs() < 1e-10);
        }
    }
    #[test]
    fn box_edit_refuses_bad_parameters_and_stale_identities_without_partial_edits() {
        let (mut s, id) = session();
        let b = spec();
        let row = add(&mut s, &b);
        let before = s.map().layer(id).unwrap().dataset.features[row].clone();
        let depth = s.undo_depth();
        for patch in [
            json!({"width":0}),
            json!({"height":-1}),
            json!({"angle":"NaN"}),
            json!({"center":[1e99,0]}),
            json!({"frame":{"epsg":0}}),
            json!({"frame":{"affine":[0,0,0,0,0,0]}}),
        ] {
            let mut bad = serde_json::to_value(&b).unwrap();
            for (k, v) in patch.as_object().unwrap() {
                bad[k] = v.clone();
            }
            assert!(s.run("edit.updateBox", &json!({"row":row,"box":bad})).is_err());
            assert_eq!(s.box_spec(id, row), Some(b.clone()));
            assert_eq!(s.undo_depth(), depth);
        }
        assert!(s.run("edit.updateBox", &json!({"row":row,"featureId":before.id+1,"box":b})).is_err());
        let after = &s.map().layer(id).unwrap().dataset.features[row];
        assert_eq!(after.id, before.id);
        assert_eq!(after.geometry, before.geometry);
        assert_eq!(after.attrs, before.attrs);
    }
    #[test]
    fn box_edit_snapshots_make_export_notices_stable_during_later_edits() {
        let (mut s, id) = session();
        let b = spec();
        let row = add(&mut s, &b);
        let cache = s.constructions.clone();
        let layer = s.map().layer(id).unwrap().clone();
        let map = s.map().instance_id();
        for n in 0..45 {
            let mut b = b.clone();
            b.angle = f64::from(n);
            s.run("edit.updateBox", &json!({"row":row,"box":b})).unwrap();
        }
        assert!(cache.export_notes(map, &layer).unwrap()[0].starts_with("1 rotated box"));
        assert!(s.constructions.export_notes(map, &layer).unwrap().is_empty());
    }
    #[test]
    fn box_edit_geojson_is_plain_geometry_with_counted_export_notes() {
        let (mut s, id) = session();
        let b = spec();
        add(&mut s, &b);
        add(&mut s, &b);
        let path = std::env::temp_dir().join(format!("rustgis-box-edit-{}.geojson", std::process::id()));
        s.notices.clear();
        s.run("share.exportLayer", &json!({"layer":id,"path":path})).unwrap();
        assert_eq!(s.notices.iter().filter(|n| n.text.starts_with("2 rotated box")).count(), 1);
        let text = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(path);
        let (ds, report) = rustgis_data::io::read_geojson(&text, "shared").unwrap();
        assert_eq!(ds.features.len(), 2);
        assert_eq!(report.skipped, 0);
        assert_eq!(ds.features[0].attrs[ds.field_index("class").unwrap()], rustgis_data::Value::Text("vehicle".into()));
        let json: Value = serde_json::from_str(&text).unwrap();
        assert!(json.get("rustgis_annotation").is_none());
        assert_eq!(json["features"][0]["properties"]["_rustgis_box"], "user-owned");
        assert!(json["features"][0]["properties"].as_object().unwrap().get("frame").is_none());
        let mut reopened = Session::new(crate::Project::default());
        let other = reopened.map_mut().add_dataset(ds);
        reopened.active_layer = Some(other);
        assert!(reopened.box_spec(other, 0).is_none());
        let ordinary = Dataset::new("ordinary", GeometryType::Polygon, vec![]);
        let ordinary = rustgis_map::Layer::new(99, ordinary);
        assert!(s.constructions.export_notes(s.map().instance_id(), &ordinary).unwrap().is_empty());
    }
    #[test]
    fn box_edit_non_polygon_formats_keep_their_geometry_loss_notices() {
        let (mut s, id) = session();
        add(&mut s, &spec());
        for ext in ["csv", "gpx"] {
            let path = std::env::temp_dir().join(format!("rustgis-box-format-{}.{ext}", std::process::id()));
            s.notices.clear();
            s.run("share.exportLayer", &json!({"layer":id,"path":path})).unwrap();
            let notes: Vec<_> = s.notices.iter().map(|n| n.text.as_str()).collect();
            let construction = notes.iter().find(|n| n.starts_with("1 rotated box")).unwrap();
            assert!(construction.contains("construction is not included"));
            assert!(!construction.contains("exported as ordinary polygons"));
            assert!(notes.iter().any(|n| if ext == "gpx" { n.contains("GPX has no areas") } else { n.contains("point") }));
            let _ = std::fs::remove_file(path);
        }
    }

    #[test]
    fn box_edit_delete_targets_one_object_and_row_id_reuse_never_adopts_a_polygon() {
        let (mut s, id) = session();
        let b = spec();
        let first = add(&mut s, &b);
        let second = add(&mut s, &b);
        s.map_mut().layer_mut(id).unwrap().selection = vec![first, second];
        let depth = s.undo_depth();
        s.run("edit.deleteBox", &json!({"row":first})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 1);
        assert!(s.box_spec(id, 0).is_some());
        assert_eq!(s.undo_depth(), depth + 1);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 2);
        assert!(s.box_spec(id, first).is_some() && s.box_spec(id, second).is_some());
        s.run("edit.delete", &json!({})).unwrap();
        s.run("edit.addFeature", &json!({"geometry":rustgis_data::io::geometry_to_geojson(&b.geometry().unwrap())})).unwrap();
        assert!(s.box_spec(id, 0).is_none());
    }

    #[test]
    fn box_edit_cut_paste_reused_ids_stay_ordinary_and_history_restores_only_originals() {
        let (mut s, id) = session();
        let b = spec();
        let kept = add(&mut s, &b);
        let cut = add(&mut s, &b);
        let original = s.map().layer(id).unwrap().dataset.features[cut].clone();
        s.run("edit.cut", &json!({})).unwrap();
        assert_eq!(s.constructions.len, 1);
        assert_eq!(s.box_spec(id, kept), Some(b.clone()));
        s.run("edit.paste", &json!({"layer":id})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features[cut], original);
        assert!(s.box_spec(id, cut).is_none());
        assert_eq!(s.box_spec(id, kept), Some(b.clone()));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 1);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.box_spec(id, cut), Some(b.clone()));
        s.run("edit.redo", &json!({})).unwrap();
        s.run("edit.redo", &json!({})).unwrap();
        assert!(s.box_spec(id, cut).is_none());
        assert_eq!(s.box_spec(id, kept), Some(b));
    }

    #[test]
    fn box_edit_update_inherits_omitted_image_grid_before_geometry_validation() {
        let (mut s, id) = session();
        let grid = ImageGrid::new(400, 300, Crs::from_epsg(32633).unwrap(), [500_000., 0.8, 0.2, 1000., 0.1, -0.8]).unwrap();
        let b = BoxSpec { frame: Frame::from_grid(&grid).unwrap(), center: [200., 150.], width: 60., height: 30., angle: 17. };
        let row = add(&mut s, &b);
        let mut next = b.clone();
        next.width = 80.;
        next.angle = 43.;
        let mut value = serde_json::to_value(&next).unwrap();
        value.as_object_mut().unwrap().remove("frame");
        s.run("edit.updateBox", &json!({"row":row,"box":value})).unwrap();
        assert_eq!(s.box_spec(id, row), Some(next.clone()));
        assert_eq!(s.map().layer(id).unwrap().dataset.features[row].geometry, Some(next.geometry().unwrap()));
        let depth = s.undo_depth();
        for bad in [json!(Frame::default()), Value::Null, json!({"epsg":0})] {
            value["frame"] = bad;
            assert!(s.run("edit.updateBox", &json!({"row":row,"box":value})).is_err());
            assert_eq!(s.box_spec(id, row), Some(next.clone()));
            assert_eq!(s.undo_depth(), depth);
        }
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.box_spec(id, row), Some(b));
    }

    #[test]
    fn box_edit_interactive_activation_requires_a_flat_view_but_geometry_does_not() {
        let (mut s, id) = session();
        let flat = s.map().projection.clone();
        let b = spec();
        for (projection, pitch) in [(rustgis_map::Projection::Globe, 0.), (flat.clone(), 30.)] {
            s.map_mut().projection = projection;
            s.map_mut().camera.pitch = pitch;
            let error = s.run("tool.set", &json!({"tool":"rotatedBox"})).unwrap_err();
            assert!(error.contains("zero pitch"));
            assert_eq!(s.tool, crate::Tool::Explore);
            let row = add(&mut s, &b);
            assert_eq!(s.map().layer(id).unwrap().dataset.features[row].geometry, Some(b.geometry().unwrap()));
            let mut changed = b.clone();
            changed.angle = 70.;
            s.run("edit.updateBox", &json!({"row":row,"box":changed})).unwrap();
            assert_eq!(s.box_spec(id, row), Some(changed));
            s.run("edit.deleteBox", &json!({"row":row})).unwrap();
            assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
        }
        s.map_mut().projection = flat;
        s.map_mut().camera.pitch = 0.;
        s.run("tool.set", &json!({"tool":"rotatedBox"})).unwrap();
        assert_eq!(s.tool, crate::Tool::RotatedBox);
    }

    #[test]
    fn box_edit_update_refuses_attributes_without_mutation_and_points_to_set_value() {
        let (mut s, id) = session();
        let b = spec();
        let row = add(&mut s, &b);
        let before = s.map().layer(id).unwrap().dataset.features[row].clone();
        let depth = s.undo_depth();
        let mut changed = b.clone();
        changed.angle = 70.;
        for attributes in [json!({"class":"other"}), json!({}), Value::Null] {
            let error = s.run("edit.updateBox", &json!({"row":row,"box":changed,"attributes":attributes})).unwrap_err();
            assert!(error.contains("edit.setValue"));
            assert_eq!(s.map().layer(id).unwrap().dataset.features[row], before);
            assert_eq!(s.box_spec(id, row), Some(b.clone()));
            assert_eq!(s.undo_depth(), depth);
        }
        s.run("edit.setValue", &json!({"row":row,"field":"class","value":"other"})).unwrap();
        assert_eq!(s.map().layer(id).unwrap().dataset.value(row, 0), &rustgis_data::Value::Text("other".into()));
        assert_eq!(s.box_spec(id, row), Some(b));
    }

    #[test]
    fn box_edit_add_refuses_standalone_table_targets_before_intake_or_mutation() {
        let (mut s, id) = session();
        let depth = s.undo_depth();
        for mut p in [json!({"table":"Rows"}), json!({"layer":id,"table":"Rows"})] {
            p["box"] = json!(spec());
            let error = s.run("edit.addBox", &p).unwrap_err();
            assert!(error.contains("polygon layer"), "{error}");
            assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
            assert_eq!(s.undo_depth(), depth);
            assert_eq!(s.constructions.len, 0);
        }
    }

    #[test]
    fn box_edit_rejects_unknown_attributes_and_exhausted_feature_ids() {
        let (mut s, id) = session();
        let b = spec();
        assert!(s.run("edit.addBox", &json!({"box":b,"attributes":{"missing":"lost"}})).is_err());
        assert!(s.map().layer(id).unwrap().dataset.features.is_empty());
        s.map_mut().layer_mut(id).unwrap().dataset.features.push_row(rustgis_data::Feature::new(
            u64::MAX,
            Some(b.geometry().unwrap()),
            vec![],
        ));
        assert!(s.run("edit.addBox", &json!({"box":b})).is_err());
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), 1);
        assert!(s.box_spec(id, 0).is_none());
    }

    #[test]
    fn box_edit_replacement_sources_and_reopened_projects_do_not_inherit_construction() {
        let (mut s, id) = session();
        let b = spec();
        let row = add(&mut s, &b);
        let reopened = Session::new(s.project.clone());
        assert!(reopened.box_spec(id, row).is_none());
        let l = s.map_mut().layer_mut(id).unwrap();
        l.touch_replacement();
        assert!(s.box_spec(id, row).is_none());
    }

    /// A session with a polygon layer "Lots" held in UTM 32N, editing on, active.
    fn held_session() -> (Session, u32) {
        let mut ds = Dataset::new("Lots", GeometryType::Polygon, vec![Field::new("class", FieldType::Text)]);
        ds.hold_in(Crs::Epsg(32632)).unwrap();
        let mut s = Session::new(crate::Project::default());
        let id = s.map_mut().add_dataset(ds);
        s.active_layer = Some(id);
        s.run("edit.enable", &json!({"on":true})).unwrap();
        (s, id)
    }
    fn stored(s: &Session, id: u32, row: usize) -> Vec<Coord> {
        let mut out = Vec::new();
        s.map().layer(id).unwrap().dataset.features[row].geometry.as_ref().unwrap().for_each_coord(|c| out.push(c));
        out
    }
    /// A layer held in a projected EPSG system has its own grid; others keep Web Mercator's.
    #[test]
    fn a_projected_layer_has_its_own_construction_grid() {
        let utm = Frame::for_crs(Crs::Epsg(32632));
        assert_eq!(utm.epsg, 32632);
        assert!(utm.is_system_grid());
        assert_eq!(utm.to_world([500_000., -5_400_000.]), Some(Coord::new(500_000., 5_400_000.)), "y down: minus the northing");
        let robinson = Crs::parse("+proj=robin +lon_0=0 +x_0=0 +y_0=0 +datum=WGS84 +units=m +no_defs").unwrap();
        for crs in [Crs::LonLat, Crs::WebMercator, Crs::Epsg(4258), robinson] {
            assert_eq!(Frame::for_crs(crs), Frame::default(), "{crs:?}");
        }
        assert!(!Frame::default().is_system_grid());
    }
    /// A box built in its layer's own grid is written as built: each stored corner is the grid
    /// corner in the layer's coordinates, exactly; an update rewrites them so, and its handles stay.
    #[test]
    fn a_box_in_the_layers_own_grid_is_written_as_built() {
        let (mut s, id) = held_session();
        let mut b =
            BoxSpec { frame: Frame::for_crs(Crs::Epsg(32632)), center: [684_000., -5_397_000.], width: 120., height: 40., angle: 30. };
        let row = s.run("edit.addBox", &json!({"box":b})).unwrap()["row"].as_u64().unwrap() as usize;
        let corners = |b: &BoxSpec| b.corners().iter().map(|p| b.frame.to_world(*p).unwrap()).collect::<Vec<_>>();
        let got = stored(&s, id, row);
        assert_eq!(got.len(), 5);
        for c in corners(&b) {
            assert!(got.contains(&c), "{c:?} in {got:?}");
        }
        assert_eq!(s.box_spec(id, row), Some(b.clone()), "its handles stay");
        b.angle = 75.;
        s.run("edit.updateBox", &json!({"row":row,"box":b})).unwrap();
        let got = stored(&s, id, row);
        for c in corners(&b) {
            assert!(got.contains(&c), "{c:?} in {got:?}");
        }
        assert_eq!(s.box_spec(id, row), Some(b));
    }
    /// A box in Web Mercator grid metres on the same layer is converted, as before.
    #[test]
    fn a_box_in_web_mercator_on_a_projected_layer_is_converted() {
        let (mut s, id) = held_session();
        let b = BoxSpec { frame: Frame::default(), center: [1_280_000., -6_220_000.], width: 120., height: 40., angle: 30. };
        let row = s.run("edit.addBox", &json!({"box":b})).unwrap()["row"].as_u64().unwrap() as usize;
        let lonlat = s.map().layer(id).unwrap().dataset.lonlat_conversion().unwrap();
        let got = stored(&s, id, row);
        let Geometry::Polygon(want) = b.geometry().unwrap() else { panic!("a polygon") };
        for (g, w) in got.iter().zip(&want[0][0]) {
            let g = lonlat.point(*g).unwrap();
            assert!((g.x - w.x).abs() < 1e-9 && (g.y - w.y).abs() < 1e-9, "{g:?} vs {w:?}");
        }
        assert!(s.box_spec(id, row).is_some());
    }
}
