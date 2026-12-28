//! Prospective pasted rows, independent of the destination's row storage. Surface reads prepare
//! these on their worker (in bounded host turns in the browser) and insert the admitted rows.
use super::{Session, ps};
use rustgis_data::{
    Dataset, Geometry, GeometryType, Value, ValueRef,
    io::PASTE_SCHEMA_BYTES_PER_FIELD,
    loss::Notes,
    raster::{Crs, Reprojection, heights::PlacedIn},
};
use rustgis_geom::Coord;
use serde_json::Value as Json;

/// Plans paste space for both the admitted input and converted output.
pub(super) fn preparation_budget() -> usize {
    rustgis_data::memory::planned(1 << 20, 64 << 20, 2)
}

pub(super) enum Input {
    /// The text, and whether its polygons lie on the left of their rings, as known when it was
    /// admitted: a later Copy doesn't change it.
    Text(String, bool),
    Copied(Dataset),
}
pub(super) struct Seed {
    input: Input,
    own: Crs,
    ellipsoidal: bool,
    want: GeometryType,
    name: String,
}
#[derive(Clone)]
pub(super) struct Pasted {
    pub src: Dataset,
    pub said: Notes,
    pub unplaced: usize,
    pub want: GeometryType,
}
pub(super) struct Preparing {
    pasted: Pasted,
    own: Crs,
    ellipsoidal: bool,
    heights: Option<PlacedIn>,
    name: String,
    budget: usize,
    bytes: usize,
    row: usize,
    sizing: bool,
    steps: Vec<Reprojection>,
    input: Option<Dataset>,
    points: Vec<Option<Coord>>,
    drops: rustgis_data::ZmDrops,
}
impl Seed {
    pub(super) fn capture(s: &Session, p: &Json) -> Result<(u32, Self), String> {
        let id = s.layer_id(p)?;
        let layer = s.map().layer(id).ok_or("no such layer")?;
        if layer.is_raster() {
            return Err("features can't be pasted into a raster layer".into());
        }
        let input = match ps(p, "text").map(str::trim).filter(|t| !t.is_empty()) {
            Some(text) => {
                // One text parse cannot yield or check Cancel. Use a smaller cap than ordinary
                // Paste, especially for the browser, leaving room for parsed rows and heights.
                let cap = preparation_budget() / 8;
                if text.len() > cap {
                    return Err(format!("the pasted text is too large for this read ({cap} bytes); paste fewer features at a time"));
                }
                Input::Text(text.to_string(), super::clipboard::text_on_left(s, text, layer.dataset.polygon_on_left))
            }
            None => {
                let src = &s.clipboard.as_ref().ok_or("nothing has been copied")?.data;
                {
                    super::surface::check_size(src.features.len())?;
                    let bytes = src
                        .fields
                        .iter()
                        .fold(src.fields.len().saturating_mul(PASTE_SCHEMA_BYTES_PER_FIELD), |n, f| n.saturating_add(f.name.len()));
                    if bytes > preparation_budget() {
                        return Err("the copied schema is too large; paste fewer fields at a time".into());
                    }
                }
                Input::Copied(src.clone())
            }
        };
        Ok((
            id,
            Self {
                input,
                own: layer.dataset.coord_crs(),
                ellipsoidal: ellipsoidal(&layer.dataset),
                want: layer.geometry_type(),
                name: layer.name.clone(),
            },
        ))
    }
    /// Parsing one bounded GeoJSON text and converting one geometry cannot be interrupted
    /// internally. Row sizing, conversion and label-point work check Cancel between rows.
    pub(super) fn start(self) -> Result<Preparing, String> {
        let (src, said) = match self.input {
            Input::Copied(src) => (src, Notes::default()),
            Input::Text(text, on_left) => {
                let (mut src, report) = rustgis_data::io::read_geojson_with_limit(&text, "Pasted", preparation_budget())
                    .map_err(|e| format!("the pasted text isn't GeoJSON features: {e}"))?;
                src.polygon_on_left = on_left;
                (src, report.messages.prefixed("Pasted text"))
            }
        };
        if src.features.is_empty() {
            return Err("the clipboard has no features".into());
        }
        super::surface::check_size(src.features.len())?;
        let bytes = src.fields.len().saturating_mul(PASTE_SCHEMA_BYTES_PER_FIELD);
        Ok(Preparing {
            pasted: Pasted { src, said, unplaced: 0, want: self.want },
            own: self.own,
            ellipsoidal: self.ellipsoidal,
            heights: None,
            name: self.name,
            budget: preparation_budget(),
            bytes,
            row: 0,
            sizing: true,
            steps: Vec::new(),
            input: None,
            points: Vec::new(),
            drops: rustgis_data::ZmDrops::default(),
        })
    }
    pub(super) fn read(self) -> Result<(Pasted, Vec<Option<Coord>>), String> {
        let mut state = self.start()?;
        rustgis_data::progress::begin(state.pasted.src.features.len().saturating_mul(2));
        while !state.step()? {}
        state.finish()
    }
}
pub(crate) fn operations(from: Crs, own: Crs) -> Result<Vec<Reprojection>, String> {
    // A local engineering drawing's features have no place on the globe, nor others in it (#1971).
    if let Some(e) = from.engineering_mismatch(own) {
        return Err(format!("Paste: {e}"));
    }
    if from == own {
        Ok(Vec::new())
    } else if own == Crs::WebMercator && from != Crs::LonLat {
        Ok(vec![from.to(Crs::LonLat)?, Crs::LonLat.to(own)?])
    } else {
        Ok(vec![from.to(own)?])
    }
}
pub(super) fn place(g: Geometry, steps: &[Reprojection]) -> Result<Geometry, String> {
    let none = rustgis_data::HeldPlaces::default();
    steps.iter().try_fold(g, |g, to| Dataset::edit_from_lonlat_by(to, g, &none))
}
/// Whether a layer's heights are above the ellipsoid of its own datum.
pub(super) fn ellipsoidal(ds: &Dataset) -> bool {
    ds.crs_block.as_ref().is_some_and(rustgis_data::crs_block::CrsBlock::is_ellipsoidal)
}
/// `shape` with its places by `steps`, at its heights where `heights` says what they are in.
pub(super) fn placed(
    shape: rustgis_data::Shape,
    steps: &[Reprojection],
    heights: &PlacedIn,
    drops: &mut rustgis_data::ZmDrops,
) -> Result<rustgis_data::Shape, String> {
    heights.place(shape, |g| place(g, steps), drops)
}
fn geometry_bytes(g: &Geometry) -> usize {
    let ring = |points: &Vec<Coord>| points.len().saturating_mul(std::mem::size_of::<Coord>());
    let header = std::mem::size_of::<Vec<Coord>>();
    match g {
        Geometry::Point(_) => std::mem::size_of::<Coord>(),
        Geometry::MultiPoint(points) => ring(points),
        Geometry::Line(parts) => parts.iter().fold(parts.len().saturating_mul(header), |n, r| n.saturating_add(ring(r))),
        Geometry::Polygon(parts) => parts.iter().fold(parts.len().saturating_mul(header), |n, p| {
            p.iter().fold(n.saturating_add(p.len().saturating_mul(header)), |n, r| n.saturating_add(ring(r)))
        }),
    }
}

impl Preparing {
    /// One row per step; all projection operations are made once after sizing, before conversion.
    pub(super) fn step(&mut self) -> Result<bool, String> {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if self.sizing {
            if let Some(row) = self.pasted.src.features.row(self.row) {
                let mut bytes = std::mem::size_of::<rustgis_data::Feature>();
                for value in row.values() {
                    bytes = bytes.saturating_add(std::mem::size_of::<Value>());
                    if let ValueRef::Text(t) = value {
                        bytes = bytes.saturating_add(t.len());
                    }
                }
                bytes = bytes.saturating_add(row.geometry().map_or(0, |g| geometry_bytes(&g)));
                if let Some(zm) = row.zm() {
                    let ordinates = zm.z().map_or(0, <[f64]>::len).saturating_add(zm.m().map_or(0, <[f64]>::len));
                    bytes = bytes.saturating_add(ordinates.saturating_mul(std::mem::size_of::<f64>()));
                }
                self.bytes = self.bytes.saturating_add(bytes);
                if self.bytes > self.budget {
                    return Err(format!(
                        "the copied features need more than {} bytes of paste preparation; paste fewer features at a time",
                        self.budget
                    ));
                }
                self.row += 1;
                rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
                return Ok(false);
            }
            self.steps = operations(self.pasted.src.coord_crs(), self.own)?;
            self.heights = Some(self.pasted.src.placed_in(self.own, self.ellipsoidal));
            let features = std::mem::take(&mut self.pasted.src.features);
            let output = self.pasted.src.clone();
            let mut input = std::mem::replace(&mut self.pasted.src, output);
            input.features = features;
            self.input = Some(input);
            self.sizing = false;
            self.row = 0;
        }
        let input = self.input.as_ref().ok_or("paste input disappeared")?;
        let Some(row) = input.features.row(self.row) else { return Ok(true) };
        self.row += 1;
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        let id = row.id();
        let mut shape = row.shape();
        let attrs = row.values().map(|v| v.to_value()).collect();
        let fits = shape.as_ref().is_none_or(|s| self.pasted.want == GeometryType::None || s.geometry().kind() == self.pasted.want);
        if fits
            && !self.steps.is_empty()
            && let Some(s) = shape.take()
        {
            let heights = self.heights.as_ref().ok_or("paste input disappeared")?;
            match placed(s, &self.steps, heights, &mut self.drops) {
                Ok(s) => shape = Some(s),
                Err(_) => {
                    self.pasted.unplaced += 1;
                    return Ok(false);
                }
            }
        }
        if fits {
            self.points.push(shape.as_ref().and_then(|s| s.geometry().label_point()));
        }
        self.pasted.src.features.push_row(rustgis_data::Feature::with_shape(id, shape, attrs));
        Ok(false)
    }
    pub(super) fn finish(mut self) -> Result<(Pasted, Vec<Option<Coord>>), String> {
        if self.sizing || self.input.as_ref().is_none_or(|input| self.row < input.features.len()) {
            return Err("paste preparation is incomplete".into());
        }
        // One slot per row insertion accepts, including rows without geometry.
        if self.points.is_empty() {
            return Err(format!("Paste: the copied feature(s) have a place that layer {} ({}) can't hold", self.name, self.own.label()));
        }
        self.pasted.said.extend(self.drops.note("Paste"));
        Ok((self.pasted, self.points))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aggregate_clipboard_without_admissible_rows_is_refused() {
        let mut src = Dataset::new("mixed", GeometryType::None, Vec::new());
        src.push(Some(Geometry::Point(Coord::new(1., 2.))), Vec::new());
        let seed =
            Seed { input: Input::Copied(src), own: Crs::LonLat, ellipsoidal: false, want: GeometryType::Polyline, name: "lines".into() };
        assert!(seed.read().is_err(), "an aggregate type must not hide that every row has the wrong shape");

        let mut src = Dataset::new("attributes", GeometryType::None, Vec::new());
        src.push(None, Vec::new());
        let seed =
            Seed { input: Input::Copied(src), own: Crs::LonLat, ellipsoidal: false, want: GeometryType::Polyline, name: "lines".into() };
        let (pasted, points) = seed.read().unwrap();
        assert_eq!(pasted.src.features.len(), 1);
        assert_eq!(points, vec![None], "geometry-less rows remain admissible, as in insertion");
    }

    #[test]
    fn sparse_paste_is_refused_before_dense_materialization() {
        let features: Vec<_> =
            (0..1800).map(|i| serde_json::json!({"type":"Feature","geometry":null,"properties":{format!("f{i}"):i}})).collect();
        let text = serde_json::json!({"type":"FeatureCollection","features":features}).to_string();
        let seed = Seed {
            input: Input::Text(text, false),
            own: Crs::LonLat,
            ellipsoidal: false,
            want: GeometryType::Point,
            name: "points".into(),
        };
        assert!(seed.start().is_err(), "refuse the expanded table before allocating its dense rows");
        let text =
            serde_json::json!({"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{"name":"small"}}).to_string();
        let seed = Seed {
            input: Input::Text(text, false),
            own: Crs::LonLat,
            ellipsoidal: false,
            want: GeometryType::Point,
            name: "points".into(),
        };
        let (pasted, points) = seed.read().unwrap();
        assert_eq!(pasted.src.features.len(), 1);
        assert_eq!(points, vec![Some(Coord::new(1., 2.))]);
    }

    /// A paste that waits for a read keeps the side Copy's text had when it was admitted.
    #[test]
    fn a_later_copy_does_not_change_the_side_of_an_admitted_paste() {
        let mut s = Session::new(crate::Project::default());
        let cap: Vec<_> = [-180., -90., 0., 90., 180.].map(|x| Coord::new(x, 60.)).into();
        let mut source = Dataset::new("source", GeometryType::Polygon, Vec::new());
        source.push(Some(Geometry::Polygon(vec![vec![cap]])), Vec::new());
        source.polygon_on_left = true;
        let source = s.map_mut().add_dataset(source);
        let target = s.map_mut().add_dataset(Dataset::new("target", GeometryType::Polygon, Vec::new()));
        let other = s.map_mut().add_dataset({
            let mut points = Dataset::new("other", GeometryType::Point, Vec::new());
            points.push(Some(Geometry::Point(Coord::new(1., 2.))), Vec::new());
            points
        });
        s.active_layer = Some(source);
        s.run("select.all", &serde_json::json!({"layer": source})).unwrap();
        let text = s.run("edit.copy", &Json::Null).unwrap()["text"].clone();
        let paste = serde_json::json!({"layer": target, "text": text});
        let (_, admitted) = Seed::capture(&s, &paste).unwrap();
        s.active_layer = Some(other);
        s.run("select.all", &serde_json::json!({"layer": other})).unwrap();
        s.run("edit.copy", &Json::Null).unwrap();
        assert!(admitted.read().unwrap().0.src.polygon_on_left);
        let (_, later) = Seed::capture(&s, &paste).unwrap();
        assert!(!later.read().unwrap().0.src.polygon_on_left, "text the last Copy didn't give is read as the layer reads its own");
    }

    #[test]
    fn prepared_paste_preserves_heights_and_measures() {
        for own in [Crs::LonLat, Crs::WebMercator] {
            let mut src = Dataset::new("lines", GeometryType::Polyline, Vec::new());
            let geom = Geometry::Line(vec![vec![Coord::new(10.0, 45.0), Coord::new(10.5, 45.5)]]);
            let zm = rustgis_data::Zm::new(Some(vec![100.0, 200.0]), Some(vec![1.0, 2.0])).unwrap();
            let shape = rustgis_data::Shape::with_zm(geom, zm).unwrap();
            src.features.push_row(rustgis_data::Feature::with_shape(1, Some(shape), Vec::new()));
            let seed = Seed { input: Input::Copied(src), own, ellipsoidal: false, want: GeometryType::Polyline, name: "lines".into() };
            let (pasted, points) = seed.read().unwrap();
            assert_eq!(pasted.src.features.len(), 1);
            assert_eq!(points.len(), 1);
            let stored = pasted.src.features.zm(0).expect("prepared paste keeps Z/M");
            assert_eq!(stored.z(), Some([100.0, 200.0].as_slice()));
            assert_eq!(stored.m(), Some([1.0, 2.0].as_slice()));
            assert!(pasted.said.is_empty(), "clean prepared paste emits no loss: {:?}", pasted.said);
        }
    }

    /// Heights above the ellipsoid follow a shape between datums: pasted in a layer of another, and
    /// given in longitude/latitude to a new feature or an edit. PROJ 9.9.1's: 600 m above WGS 84's at
    /// Bern are 550.377863 m above LV95's (`rustgis_data::raster::heights`).
    #[test]
    fn heights_above_the_ellipsoid_follow_a_paste_and_an_edit() {
        use rustgis_data::{Shape, Zm, ZmDrops, crs_block::CrsBlock};
        let (bern, lv95) = (Coord::new(7.438_632_495, 46.951_082_877), Crs::from_epsg(2056).unwrap());
        let mut gps = Dataset::new("gps", GeometryType::Point, Vec::new());
        gps.crs_block = Some(CrsBlock::ellipsoidal());
        gps.push(None, Vec::new());
        let shape = Shape::with_zm(Geometry::Point(bern), Zm::new(Some(vec![600.0]), None).unwrap()).unwrap();
        gps.features.set_shape(0, Some(shape), &mut ZmDrops::default());
        for (block, want) in [(Some(CrsBlock::ellipsoidal()), 550.377863), (CrsBlock::of_epsg(5728), 600.0), (None, 600.0)] {
            let mut own = Dataset::new("own", GeometryType::Point, Vec::new());
            (own.held_in, own.crs_block) = (lv95, block);
            let mut s = Session::new(Default::default());
            crate::cmd::layer::add_dataset(&mut s, gps.clone());
            let id = crate::cmd::layer::add_dataset(&mut s, own);
            s.map_mut().editing.settings.enabled = true;
            s.map_mut().layer_mut(1).unwrap().selection = vec![0];
            s.run("edit.copy", &serde_json::json!({"layer": "gps"})).unwrap();
            s.run("edit.paste", &serde_json::json!({"layer": "own"})).unwrap();
            let given = serde_json::json!({"type": "Point", "coordinates": [bern.x, bern.y, 600.0]});
            s.run("edit.addFeature", &serde_json::json!({"layer": "own", "geometry": given})).unwrap();
            let z = |s: &Session, row: usize| s.map().layer(id).unwrap().dataset.features.zm(row).unwrap().z().unwrap()[0];
            for row in [0, 1] {
                assert!((z(&s, row) - want).abs() < 1e-5, "row {row}: {}", z(&s, row));
            }
        }
    }
}
