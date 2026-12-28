//! One geometry for the highest return and ground IDW.
use super::*;
use crate::{control, parallel, rasterops::MAX_IDW_WORK, warp::Grid};
use rustgis_data::raster::{ColorHint, Raster, geotiff};

#[derive(Clone, Copy, Default)]
struct Ground {
    nearest: f64,
    sum: f64,
    weight: f64,
}

impl Ground {
    // Scale weights by the nearest distance so close points cannot overflow.
    // Coincident returns share the estimate equally and override other points.
    fn add(&mut self, distance: f64, z: f64) {
        if self.weight == 0.0 {
            self.nearest = distance;
        } else if distance < self.nearest {
            let scale = (distance / self.nearest).powi(2);
            self.sum *= scale;
            self.weight *= scale;
            self.nearest = distance;
        }
        let w = if distance == self.nearest { 1.0 } else { (self.nearest / distance).powi(2) };
        self.sum += w * z;
        self.weight += w;
    }
}

struct Return {
    point: Coord,
    z: f64,
    cols: std::ops::Range<usize>,
    rows: std::ops::Range<usize>,
}

// Each band owns its cells and sees every batch in input order. Splitting the
// points between workers instead would change the order of floating-point sums.
fn accumulate(
    ground: &mut [Ground],
    g: Grid,
    radius: f64,
    batch: &[Return],
    inside: impl Fn(usize, usize) -> bool + Sync,
    threads: usize,
) -> Result<(), control::Cancelled> {
    let height = g.height.div_ceil(threads);
    let t = g.transform();
    control::uncounted(|| {
        parallel::for_each_row(
            ground.chunks_mut(height * g.width),
            threads,
            || (),
            |_, band, cells| {
                let first = band * height;
                let end = first + cells.len() / g.width;
                for p in batch {
                    for j in p.rows.start.max(first)..p.rows.end.min(end) {
                        if control::cancelled() {
                            return;
                        }
                        for k in p.cols.clone() {
                            if k % 1024 == 0 && control::cancelled() {
                                return;
                            }
                            let c = t.to_world(k as f64 + 0.5, j as f64 + 0.5);
                            let d = (p.point.x - c.x).hypot(p.point.y - c.y);
                            if d <= radius && inside(k, j) {
                                cells[(j - first) * g.width + k].add(d, p.z);
                            }
                        }
                    }
                }
            },
        )
    })
}

fn window(g: Grid, radius: f64, (col, row): (f64, f64)) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let range = |pos: f64, step: f64, end: usize| {
        let delta = radius / step;
        // Form the exclusive end before the cast saturates negative indices to zero.
        ((pos - delta).floor() as usize)..(((pos + delta).floor() + 1.0) as usize).min(end)
    };
    (range(col, g.cell_x, g.width), range(row, g.cell_y, g.height))
}

fn grid_len(width: usize, height: usize, limit: usize) -> Result<usize, String> {
    let len = width.checked_mul(height).ok_or(
        "The requested grid has too many cells to count. Use a larger cell size or a smaller extent.

Grid cell count overflow.",
    )?;
    if len == 0 {
        return Err("The grid is empty. Choose a reference raster with at least one row and column.".into());
    }
    if len > limit {
        return Err(crate::rasterops::grid_budget_error(width, height, limit));
    }
    Ok(len)
}

pub(super) fn grid(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    let crs = ds.crs.filter(|c| crate::works_in(*c)).ok_or("Use points with a known local projected CRS")?;
    let project = ds.coord_crs().to(crs)?;
    let numeric_field = |name: &str| {
        let i = find_field_case_insensitive(ds, name)?;
        ds.fields[i].ty.is_numeric().then_some(i).ok_or_else(|| format!("Use a numeric '{name}' field"))
    };
    let elevation = numeric_field("z")?;
    let class = numeric_field("classification")?;
    let radius = num(p, "radius").filter(|r| r.is_finite() && *r > 0.0).ok_or("Set a positive ground search radius")?;
    let sel = selection_of(inp, p, "input");
    let rows = || selected_rows(sel, ds.features.len());
    let count = if sel.is_empty() { ds.features.len() } else { sel.len() };
    let point = |i: usize| -> Result<Coord, String> {
        let Some(shape) = ds.features.geometry(i) else {
            return Err(format!("Expected a single point at row {}", i + 1));
        };
        let Geometry::Point(c) = &*shape else {
            return Err(format!("Expected a single point at row {}", i + 1));
        };
        project.point(*c).filter(|q| q.x.is_finite() && q.y.is_finite()).ok_or_else(|| format!("Cannot project point at row {}", i + 1))
    };
    let reference = match p.get("grid") {
        None | Some(Json::Null) => "",
        Some(Json::String(name)) => name.as_str(),
        _ => return Err("Choose a reference raster by name".into()),
    };
    let mut mask = None;
    control::begin(count.saturating_mul(3));
    let g = if reference.is_empty() {
        let size =
            num(p, "cellSize").filter(|v| v.is_finite() && *v > 0.0).ok_or("Set a positive cell size or choose a reference raster")?;
        let (mut left, mut bottom, mut right, mut top) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (n, i) in rows().enumerate() {
            if n % 1024 == 0 {
                control::check()?;
                control::reached(n);
            }
            let q = point(i)?;
            left = left.min(q.x);
            right = right.max(q.x);
            bottom = bottom.min(q.y);
            top = top.max(q.y);
        }
        if !left.is_finite() {
            return Err("No points to define the grid".into());
        }
        // Use the same rounded origin as the binning pass. Adding half a cell
        // after division can lose the final row or column at a fractional edge.
        let min_x = left - size / 2.0;
        let max_y = top + size / 2.0;
        let span = |d: f64| ((d / size).floor() as usize).saturating_add(1);
        Grid { crs, min_x, max_y, cell_x: size, cell_y: size, width: span(right - min_x), height: span(max_y - bottom) }
    } else {
        if p.get("cellSize").is_some_and(|v| !v.is_null() && v.as_str() != Some("")) {
            return Err("Choose either a reference raster or a cell size".into());
        }
        let source = inp.raster(reference).ok_or("Reference raster not found")?;
        let r = source.raster;
        if r.overview.is_some() {
            return Err("Load the reference raster or a smaller crop at full resolution to match its grid".into());
        }
        if source.header_only || r.crs != crs || r.transform.pixel_width <= 0.0 || r.transform.pixel_height >= 0.0 {
            return Err("Use a loaded north-up raster in the points' projected CRS".into());
        }
        mask = Some(r);
        Grid::of(r)
    };
    let limit = rustgis_data::memory::planned(100_000, 32_000_000, 80);
    let len = grid_len(g.width, g.height, limit)?;
    let t = g.transform();
    if !t.is_valid() || g.min_x + g.cell_x == g.min_x || g.max_y - g.cell_y == g.max_y {
        return Err("Grid spacing is too small or invalid".into());
    }
    let inside = |x: usize, y: usize| mask.is_none_or(|r| r.value(0, x as i64, y as i64).is_some());
    let elevation_at = |i| ds.value(i, elevation).as_f64().filter(|v| (*v as f32).is_finite());
    let position = |q: Coord| ((q.x - g.min_x) / g.cell_x, (g.max_y - q.y) / g.cell_y);
    let mut surface = vec![f32::NAN; len];
    let mut ignored = 0usize;
    let mut work = 0usize;
    let (mut noise, mut outside, mut nodata) = (0usize, 0usize, 0usize);
    for (n, i) in rows().enumerate() {
        if n % 256 == 0 {
            control::check()?;
            control::reached(count + n);
        }
        let q = point(i)?;
        let Some(z) = elevation_at(i) else {
            ignored += 1;
            continue;
        };
        let code = ds
            .value(i, class)
            .as_f64()
            .filter(|v| (0.0..=255.0).contains(v) && v.fract() == 0.0)
            .ok_or_else(|| format!("Invalid classification at row {}", i + 1))?;
        let (col, row) = position(q);
        let (x, y) = (col as usize, row as usize);
        // Count each return once. The reference clips DSM bins, not the DTM neighbourhood.
        if code == 7.0 || code == 18.0 {
            noise += 1;
        } else if col < 0.0 || row < 0.0 || x >= g.width || y >= g.height {
            outside += 1;
        } else if !inside(x, y) {
            nodata += 1;
        } else {
            let cell = &mut surface[y * g.width + x];
            *cell = cell.max(z as f32);
        }
        // Price the clipped windows while binning the surface, before any IDW work.
        if code == 2.0 {
            let (cols, rows) = window(g, radius, (col, row));
            work += cols.len() * rows.len();
            if work > MAX_IDW_WORK {
                return Err(format!(
                    "Over {MAX_IDW_WORK} candidate cell-point pairs. Reduce the radius, use a coarser grid or clip the input."
                ));
            }
        }
    }
    const BATCH: usize = 4096;
    let mut ground = vec![Ground::default(); len];
    let mut batch = Vec::with_capacity(count.min(BATCH));
    let mut batch_work = 0usize;
    let flush = |ground: &mut [Ground], batch: &[Return], work| {
        accumulate(ground, g, radius, batch, inside, parallel::threads_for_rows(g.height, work, 0))
    };
    for (n, i) in rows().enumerate() {
        if n % 256 == 0 {
            control::check()?;
            control::reached(count * 2 + n);
        }
        if ds.value(i, class).as_f64() != Some(2.) {
            continue;
        }
        let Some(z) = elevation_at(i) else { continue };
        let q = point(i)?;
        let (cols, rows) = window(g, radius, position(q));
        if cols.is_empty() || rows.is_empty() {
            continue;
        }
        batch_work += cols.len() * rows.len();
        batch.push(Return { point: q, z, cols, rows });
        if batch.len() == BATCH {
            flush(&mut ground, &batch, batch_work)?;
            batch.clear();
            batch_work = 0;
        }
    }
    if !batch.is_empty() {
        flush(&mut ground, &batch, batch_work)?;
    }
    control::finish();
    let mut terrain = Vec::with_capacity(len);
    for (i, cell) in ground.into_iter().enumerate() {
        if i % 1024 == 0 {
            control::check()?;
        }
        terrain.push(if cell.weight == 0.0 { f32::NAN } else { (cell.sum / cell.weight) as f32 });
    }
    let mut layers = Vec::new();
    for (label, values) in [("DTM", terrain), ("DSM", surface)] {
        control::check()?;
        let name = format!("{}_{label}", ds.name);
        let raster = Raster::new(&name, g.width as u32, g.height as u32, vec![values], t, crs, Some(f64::NAN), ColorHint::Gray, "Float32")
            .map_err(|e| e.to_string())?;
        let bytes = geotiff::write(&raster, 0).map_err(|e| e.to_string())?;
        layers.push(OutputLayer::Raster { file_name: format!("{name}.tif"), name, bytes });
    }
    let mut losses = Vec::new();
    if ignored > 0 {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedValue,
            text: format!("{}: skipped {ignored} points with missing or invalid z values", ds.name),
        });
    }
    let skipped = noise + outside + nodata;
    if skipped > 0 {
        losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedFeature,
            text: format!(
                "{}: DSM skipped {skipped} points ({noise} noise, {outside} outside the grid, {nodata} on NoData). Nearby ground can still support the DTM.",
                ds.name
            ),
        });
    }
    Ok(ToolResult {
        findings: None,
        output: Output::Layers(layers),
        losses,
        messages: vec![format!("LiDAR grid {} x {}. Elevations in source z units (unspecified).", g.width, g.height)],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::GeoTransform;
    use serde_json::json;

    struct Cloud(Dataset, Option<Raster>);
    impl Inputs for Cloud {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            (layer == "points").then_some(&self.0)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<crate::RasterInput<'_>> {
            let raster = self.1.as_ref()?;
            (layer == "ref").then_some(crate::RasterInput { raster, path: None, embedded: None, header_only: false })
        }
    }

    fn empty_points() -> Dataset {
        let mut ds = Dataset::new(
            "points",
            GeometryType::Point,
            vec![Field::new("z", FieldType::Double), Field::new("classification", FieldType::Integer)],
        );
        ds.held_in = Crs::Epsg(32618);
        ds.crs = Some(ds.held_in);
        ds
    }

    fn cloud() -> Cloud {
        let mut ds = empty_points();
        for (x, z, code) in [(0., 10., 2), (1., 40., 6), (2., 12., 2), (4., 19., 5), (1., 35., 6)] {
            ds.push(Some(Geometry::Point(Coord::new(500000.25 + x, 4500000.25))), vec![Value::Float(z), Value::Int(code)]);
        }
        Cloud(ds, None)
    }

    fn run(input: &Cloud, p: Json) -> (Vec<Raster>, Vec<String>) {
        let result = crate::run("lidarGrid", input, &p).unwrap_or_else(|e| panic!("{e}"));
        let Output::Layers(layers) = result.output else { panic!("expected rasters") };
        let grids = layers
            .into_iter()
            .map(|layer| {
                let OutputLayer::Raster { name, bytes, .. } = layer else { panic!("expected raster") };
                geotiff::read(std::io::Cursor::new(bytes), &name).unwrap_or_else(|e| panic!("{e}"))
            })
            .collect();
        (grids, result.messages)
    }

    #[test]
    fn grid_budget_distinguishes_the_boundary_from_invalid_dimensions() {
        use rustgis_data::error::ErrorCode;

        assert_eq!(grid_len(3, 2, 6).unwrap(), 6);
        let error = grid_len(3, 2, 5).unwrap_err();
        assert_eq!(ErrorCode::from_message(&error), Some(ErrorCode::MemoryBudgetExceeded));
        assert!(error.contains("3 × 2 cells") && error.contains("5 cells"), "{error}");
        assert!(error.contains("larger cell size") && error.contains("smaller extent"), "{error}");
        for (width, height, detail) in [(0, 2, "empty"), (2, 0, "empty"), (usize::MAX, 2, "overflow")] {
            let error = grid_len(width, height, 5).unwrap_err();
            assert_eq!(ErrorCode::from_message(&error), None, "{error}");
            assert!(error.contains(detail), "{error}");
        }
    }

    #[test]
    fn roof_and_unobserved_edge_share_the_ground_grid() {
        let input = cloud();
        let params = json!({"input":"points","cellSize":1,"radius":1.1});
        let (r, _) = run(&input, params.clone());
        assert_eq!(r.len(), 2);
        for grid in &r {
            assert_eq!((grid.width, grid.height, grid.crs), (5, 1, Crs::Epsg(32618)));
            assert_eq!(grid.transform, r[0].transform);
        }
        assert_eq!(r[0].value(0, 1, 0), Some(11.0));
        assert_eq!(r[1].value(0, 1, 0), Some(40.0));
        assert_eq!(r[0].value(0, 4, 0), None);
        assert_eq!(r[1].value(0, 4, 0), Some(19.0));
        let codes = |grid: &Raster| (0..5).map(|x| grid.value(0, x, 0)).collect::<Vec<_>>();
        assert_eq!(codes(&r[0]), codes(&run(&input, params).0[0]));
        let (wide, _) = run(&input, json!({"input":"points","cellSize":1,"radius":3}));
        assert_eq!(wide[0].value(0, 4, 0), Some(12.));
        assert_eq!(wide[0].value(0, 0, 0), Some(10.0));
    }

    #[test]
    fn rejects_a_reduced_resolution_reference() {
        let mut input = cloud();
        let t = GeoTransform { origin_x: 499998.75, origin_y: 4500000.75, pixel_width: 2., pixel_height: -2. };
        let raster = Raster::new("ref", 4, 1, vec![vec![1.; 4]], t, Crs::Epsg(32618), None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        input.1 = Some(raster.read_at_step(2, (8, 2)));
        let result = crate::run("lidarGrid", &input, &json!({"input":"points","grid":"ref","radius":1}));
        assert!(matches!(result, Err(e) if e.contains("full resolution")));
    }

    #[test]
    fn shifted_reference_preserves_transform_and_nodata() {
        let mut input = cloud();
        let transform = GeoTransform { origin_x: 499998.75, origin_y: 4500000.75, pixel_width: 1., pixel_height: -1. };
        input.1 = Some(
            Raster::new(
                "ref",
                4,
                1,
                vec![vec![1., 1., f32::NAN, 1.]],
                transform,
                Crs::Epsg(32618),
                Some(f64::NAN),
                ColorHint::Gray,
                "Float32",
            )
            .unwrap_or_else(|e| panic!("{e}")),
        );
        let (r, _) = run(&input, json!({"input":"points","grid":"ref","radius":0.5}));
        for grid in &r {
            assert_eq!(grid.transform, transform);
            assert_eq!(grid.value(0, 2, 0), None);
        }
        assert_eq!(r[0].value(0, 0, 0), None);
        assert_eq!(r[0].value(0, 1, 0), Some(10.));
        assert_eq!(r[1].value(0, 3, 0), Some(12.));
        for size in [json!(1), json!(false), json!("invalid")] {
            let params = json!({"input":"points","grid":"ref","cellSize":size,"radius":1});
            assert!(matches!(crate::run("lidarGrid", &input, &params), Err(e) if e.contains("either")));
        }
        for grid in [json!(" ref"), json!(42)] {
            let params = json!({"input":"points","grid":grid,"radius":1});
            assert!(crate::run("lidarGrid", &input, &params).is_err());
        }
        assert!(crate::run("lidarGrid", &input, &json!({"input":"points","grid":42,"cellSize":1,"radius":1})).is_err());
    }

    #[test]
    fn rejects_boolean_elevations_and_classes() {
        for (index, name) in [(0, "z"), (1, "classification")] {
            let mut ds = empty_points();
            ds.fields[index].ty = FieldType::Boolean;
            let mut values = vec![Value::Float(8.), Value::Int(2)];
            values[index] = Value::Bool(true);
            ds.push(Some(Geometry::Point(Coord::new(500000., 4500000.))), values);
            let result = crate::run("lidarGrid", &Cloud(ds, None), &json!({"input":"points","cellSize":1,"radius":1}));
            assert!(matches!(result, Err(e) if e.contains(name) && e.contains("numeric")), "{name}");
        }
    }

    #[test]
    fn missing_elevations_are_counted_as_lost_values() {
        let mut input = cloud();
        let p = json!({"input":"points","cellSize":1,"radius":1});
        let losses = |input: &Cloud| crate::run("lidarGrid", input, &p).unwrap_or_else(|e| panic!("{e}")).losses;
        assert!(losses(&input).is_empty());
        for z in [Value::Null, Value::Float(f64::MAX)] {
            input.0.push(Some(Geometry::Point(Coord::new(500000.25, 4500000.25))), vec![z, Value::Int(2)]);
        }
        let lost = losses(&input);
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].code, rustgis_data::loss::LossCode::DroppedValue);
        assert_eq!(lost[0].text, "points: skipped 2 points with missing or invalid z values");
    }

    #[test]
    fn surface_exclusions_do_not_remove_ground_neighbours() {
        let mut input = cloud();
        for (x, code) in [(0., 18), (2., 7)] {
            input.0.push(Some(Geometry::Point(Coord::new(500000.25 + x, 4500000.25))), vec![Value::Float(999.), Value::Int(code)]);
        }
        let t = GeoTransform { origin_x: 500000.75, origin_y: 4500000.75, pixel_width: 1., pixel_height: -1. };
        input.1 = Some(
            Raster::new("ref", 2, 1, vec![vec![1., f32::NAN]], t, Crs::Epsg(32618), Some(f64::NAN), ColorHint::Gray, "Float32")
                .unwrap_or_else(|e| panic!("{e}")),
        );
        let p = json!({"input":"points","grid":"ref","radius":1});
        let (r, _) = run(&input, p.clone());
        // The two class 2 neighbours are outside and on NoData respectively.
        assert_eq!(r[0].value(0, 0, 0), Some(11.));
        assert_eq!(r[1].value(0, 0, 0), Some(40.));
        assert_eq!(r[1].value(0, 1, 0), None);
        let lost = crate::run("lidarGrid", &input, &p).unwrap_or_else(|e| panic!("{e}")).losses;
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].code, rustgis_data::loss::LossCode::DroppedFeature);
        assert_eq!(
            lost[0].text,
            "points: DSM skipped 5 points (2 noise, 2 outside the grid, 1 on NoData). Nearby ground can still support the DTM."
        );
    }

    #[test]
    fn noise_never_sets_the_surface_or_shrinks_the_grid() {
        let mut input = cloud();
        for (x, code) in [(1., 18), (2., 7), (5., 18)] {
            input.0.push(Some(Geometry::Point(Coord::new(500000.25 + x, 4500000.25))), vec![Value::Float(999.), Value::Int(code)]);
        }
        let p = json!({"input":"points","cellSize":1,"radius":1});
        let (r, _) = run(&input, p.clone());
        assert_eq!(r[1].width, 6);
        assert_eq!(r[1].value(0, 1, 0), Some(40.));
        assert_eq!(r[1].value(0, 2, 0), Some(12.));
        assert_eq!(r[1].value(0, 5, 0), None);
        let lost = crate::run("lidarGrid", &input, &p).unwrap_or_else(|e| panic!("{e}")).losses;
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].code, rustgis_data::loss::LossCode::DroppedFeature);
        assert_eq!(
            lost[0].text,
            "points: DSM skipped 3 points (3 noise, 0 outside the grid, 0 on NoData). Nearby ground can still support the DTM."
        );
    }

    #[test]
    fn row_bands_preserve_the_bits_of_every_accumulator() {
        let g = Grid { crs: Crs::Epsg(32618), min_x: 0., max_y: 5., cell_x: 1., cell_y: 1., width: 7, height: 5 };
        let batch: Vec<_> =
            (0..100).map(|i| Return { point: Coord::new(i as f64 / 19., 2.25), z: (i % 9) as f64, cols: 1..7, rows: 1..5 }).collect();
        let sums = |threads| {
            let mut cells = vec![Ground::default(); 35];
            assert!(accumulate(&mut cells, g, 4., &batch, |_, _| true, threads).is_ok());
            assert!(cells[34].weight > 0.);
            cells.iter().map(|c| (c.nearest.to_bits(), c.sum.to_bits(), c.weight.to_bits())).collect::<Vec<_>>()
        };
        assert_eq!(sums(1), sums(3));
    }

    #[test]
    fn windows_beyond_each_edge_cost_no_candidate_pairs() {
        let g = Grid { crs: Crs::Epsg(32618), min_x: 0., max_y: 3., cell_x: 1., cell_y: 1., width: 3, height: 3 };
        for pos in [(-1.25, 1.5), (4.25, 1.5), (1.5, -1.25), (1.5, 4.25)] {
            let (cols, rows) = window(g, 1., pos);
            assert_eq!(cols.len() * rows.len(), 0, "{pos:?}");
        }
        // A return exactly one radius from the first centre still reaches it.
        assert_eq!(window(g, 1., (-0.5, 1.5)), (0..1, 0..3));
        assert_eq!(window(g, 1., (1.5, -0.5)), (0..3, 0..1));
    }

    #[test]
    fn refuses_excessive_candidate_work_before_scanning_the_first_batch() {
        let mut ds = empty_points();
        for i in 0..4096 {
            let point = if i == 0 { Coord::new(329., 299.) } else { Coord::new(0., 0.) };
            ds.push(Some(Geometry::Point(point)), vec![Value::Float(10.), Value::Int(2)]);
        }
        let result = crate::run("lidarGrid", &Cloud(ds, None), &json!({"input":"points","cellSize":1,"radius":500}));
        assert!(matches!(result, Err(e) if e.contains("candidate cell-point pairs") && e.contains("Reduce the radius")));
    }

    #[test]
    fn planar_slope_interpolates_the_centre_and_preserves_exact_returns() {
        let mut input = cloud();
        for (x, z) in [(0., 14.), (2., 16.)] {
            input.0.push(Some(Geometry::Point(Coord::new(500000.25 + x, 4500002.25))), vec![Value::Float(z), Value::Int(2)]);
        }
        let (r, _) = run(&input, json!({"input":"points","cellSize":1,"radius":3}));
        assert_eq!(r[0].value(0, 1, 1), Some(13.));
        assert_eq!(r[1].value(0, 1, 1), None);
        assert_eq!(r[0].value(0, 2, 0), Some(16.));
    }

    #[test]
    fn fractional_cell_size_keeps_the_last_surface_return() {
        let mut ds = empty_points();
        for (x, z) in [(500000.25, 10.), (500001.3, 20.)] {
            ds.push(Some(Geometry::Point(Coord::new(x, 4500000.25))), vec![Value::Float(z), Value::Int(2)]);
        }
        let (r, _) = run(&Cloud(ds, None), json!({"input":"points","cellSize":0.3,"radius":0.3}));
        assert_eq!(r[1].value(0, 4, 0), Some(20.));
        assert_eq!(r[0].width, r[1].width);
    }

    #[test]
    fn radius_uses_the_centre_even_for_returns_inside_the_cell() {
        let mut ds = empty_points();
        // A neighbouring return is closer than the local one. Distinct elevations
        // distinguish which points actually contribute to the terrain.
        for (x, y, z) in [(0.0625, -0.0625, 10.), (1.0625, -0.5, 20.)] {
            ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![Value::Float(z), Value::Int(2)]);
        }
        let transform = GeoTransform { origin_x: 0., origin_y: 0., pixel_width: 1., pixel_height: -1. };
        let grid = Raster::new("ref", 2, 1, vec![vec![1., 1.]], transform, ds.held_in, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let input = Cloud(ds, Some(grid));
        // Squared distances are 98/256 (local) and 81/256 (neighbour).
        for (radius, expected) in [(0.25, None), (0.5625, Some(20.)), (0.75, Some(2770. / 179.))] {
            let (r, _) = run(&input, json!({"input":"points","grid":"ref","radius":radius}));
            assert_eq!(r[0].value(0, 0, 0), expected);
            assert_eq!(r[1].value(0, 0, 0), Some(10.));
        }
    }

    #[test]
    fn rejects_bad_spacing_and_honours_cancellation() {
        let input = cloud();
        for size in [0., -1., 1e-15] {
            assert!(crate::run("lidarGrid", &input, &json!({"input":"points","cellSize":size,"radius":1})).is_err());
        }
        let stop = control::Control::cancelled_once_started();
        assert!(crate::run_with("lidarGrid", &input, &json!({"input":"points","cellSize":1,"radius":1}), &stop).is_err());
    }
}
