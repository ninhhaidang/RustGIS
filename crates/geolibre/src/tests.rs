use super::*;
use rustgis_analysis::RasterInput;
use rustgis_data::raster::{ColorHint, GeoTransform, Raster};
use rustgis_data::{Feature, Field, FieldType, Geometry};

/// A vector input is staged with its properties in the layer's order, so a tool's output keeps
/// them and adds its own after them (#4196); in a projected working system, with the legacy `crs`
/// member first, which the file is still read back by.
#[test]
fn a_vector_input_is_staged_with_its_fields_in_the_layers_order() {
    let names = ["name", "zeta", "Beta", "alpha"];
    let mut ds = Dataset::new("fields", rustgis_data::GeometryType::Point, names.map(|n| Field::new(n, FieldType::Integer)).to_vec());
    ds.push(Some(Geometry::Point(Coord::new(-81.0, 42.0))), (1..=4).map(rustgis_data::Value::Int).collect());
    let properties = r#""properties":{"name":1,"zeta":2,"Beta":3,"alpha":4}"#;
    let (bytes, lost) = vector_bytes(&ds, &[], Crs::LonLat, &Crs::LonLat.transformer().unwrap(), &mut Default::default()).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(lost, 0);
    assert!(text.starts_with(r#"{"type":"FeatureCollection","#) && text.contains(properties), "{text}");
    let utm = Crs::from_epsg(32617).unwrap();
    let (bytes, lost) = vector_bytes(&ds, &[], utm, &utm.transformer().unwrap(), &mut Default::default()).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert_eq!(lost, 0);
    let declared = r#"{"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::32617"}},"type":"FeatureCollection","#;
    assert!(text.starts_with(declared) && text.contains(properties), "{text}");
    let (back, _) = rustgis_data::io::read_geojson(&text, "back").unwrap();
    assert_eq!(back.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), names);
    assert_eq!(back.crs, Some(utm));
}

/// A 40 × 40 DEM rising to the east (UTM 17N, 30 m pixels) and a point inside it.
struct Fixture {
    dem: Raster,
    /// The DEM as a scan: its pixels, with no coordinates.
    scan: Raster,
    points: Dataset,
    /// The DEM as an embedded GeoTIFF, as a browser upload or a tool's output is kept.
    tiff: Vec<u8>,
}

impl Fixture {
    fn new() -> Fixture {
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_650_000.0, pixel_width: 30.0, pixel_height: -30.0 };
        let band: Vec<f32> = (0..40 * 40).map(|i| (i % 40) as f32 * 3.0 + (i / 40) as f32).collect();
        let dem = Raster::new("dem", 40, 40, vec![band], gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        // The DEM's centre, in longitude/latitude.
        let centre = Crs::from_epsg(32617).unwrap().transformer().unwrap().to_lonlat(Coord::new(500_600.0, 4_649_400.0)).unwrap();
        let mut points = Dataset::new("pts", rustgis_data::GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        points.features.push_row(Feature::new(1, Some(Geometry::Point(centre)), vec![rustgis_data::Value::Int(1)]));
        let tiff = rustgis_data::raster::geotiff::write(&dem, 0).unwrap();
        let scan = dem.clone().into_scan().unwrap();
        Fixture { dem, scan, points, tiff }
    }
}

impl Inputs for Fixture {
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        (layer == "pts").then_some(&self.points)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        match layer {
            "dem" => Some(RasterInput { raster: &self.dem, path: None, embedded: None, header_only: false }),
            "scan" => Some(RasterInput { raster: &self.scan, path: None, embedded: None, header_only: false }),
            "embedded" => Some(RasterInput { raster: &self.dem, path: None, embedded: Some(("dem.tif", &self.tiff)), header_only: false }),
            _ => None,
        }
    }
}

/// The fixture, plus layers of these names that hold nothing a tool reads.
struct TakenNames<'a>(&'a Fixture, &'a [&'a str]);

impl Inputs for TakenNames<'_> {
    fn table_names(&self) -> Vec<String> {
        self.1.iter().map(|n| n.to_string()).collect()
    }
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        self.0.dataset(layer).or_else(|| self.1.contains(&layer).then_some(&self.0.points))
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        self.0.raster(layer)
    }
}

/// The fixture with one standalone table that isn't given as a dataset.
struct TableOnly<'a>(&'a Fixture, &'a str);

impl Inputs for TableOnly<'_> {
    fn table_names(&self) -> Vec<String> {
        vec![self.1.to_string()]
    }
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        self.0.dataset(layer)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        self.0.raster(layer)
    }
}

/// The fixture, or `None` (the test is skipped) when no runner is installed: set
/// `RUSTGIS_GEOLIBRE` to a `geolibre` executable, or put one on PATH, to run these.
fn setup() -> Option<Fixture> {
    register();
    if runner::find().is_none() {
        eprintln!("skipped: no GeoLibre runner (set {})", runner::ENV);
        return None;
    }
    Some(Fixture::new())
}

#[test]
fn runner_values_and_choices() {
    assert_eq!(arg_text(&json!("a b")), "a b");
    assert_eq!(arg_text(&json!(true)), "true");
    assert_eq!(arg_text(&json!(2.5)), "2.5");
    // Not a runner: refused, and the choice stays as it was.
    let before = runner::find();
    let me = std::env::current_exe().unwrap();
    assert!(runner::version_of(&me).is_none());
    assert!(set_runner(Some(me)).is_err());
    assert!(set_runner(Some(std::path::PathBuf::from("/no/such/geolibre"))).is_err());
    assert_eq!(runner::find(), before);
    assert_eq!(label_of("z_factor"), "Z factor");
    // Reloading the tools reuses the strings it made rather than leaking new copies.
    assert!(std::ptr::eq(leak("Slope"), leak(String::from("Slope"))));
    // A point that can't be converted drops the geometry instead of writing nulls.
    let line = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]);
    assert!(convert(&line, |c| Some(Coord::new(c.x * 2.0, c.y))).is_some());
    assert!(convert(&line, |c| (c.x < 0.5).then_some(c)).is_none());
    assert!(convert(&line, |_| Some(Coord::new(f64::NAN, 0.0))).is_none());
    assert_eq!(safe("a b/c.tif"), "a_b_c_tif");
    // Only the runner Install put in place can be uninstalled, not one of the user's own.
    if let Some(dir) = install::install_dir() {
        assert!(install::is_installed(&dir.join(runner::exe_name())));
        assert!(!install::is_installed(&dir.join("mine").join(runner::exe_name())));
        assert!(!install::is_installed(&dir.join("other-program")));
    }
}

#[test]
fn manifests_become_tool_forms() {
    let Some(_) = setup() else { return };
    let tools = rustgis_analysis::external_tools_of(crate::SOURCE);
    assert!(tools.len() > 1000, "{}", tools.len());
    let slope = rustgis_analysis::tool("geolibre:slope").unwrap();
    assert!(rustgis_analysis::is_external(slope));
    // Grouped by the runner's taxonomy; a runner from before it, by the coarse category.
    assert!(matches!(slope.toolbox, "GeoLibre › Terrain › Derivatives" | "GeoLibre › Raster"), "{}", slope.toolbox);
    assert_eq!(slope.params.first().map(|p| p.kind), Some(ParamKind::RasterLayer));
    // Outputs have no field of their own: one optional field names the new layer (#2224).
    let outputs: Vec<&ParamSpec> = slope.params.iter().filter(|p| p.name == OUTPUT).collect();
    assert!(matches!(outputs[..], [p] if is_output_name(p) && !p.required && p.default.is_empty()), "{outputs:?}");
    let units = slope.params.iter().find(|p| p.name == "units").unwrap();
    assert!(matches!(units.kind, ParamKind::Choice(c) if c.contains(&"percent")));
    // Defaults are JSON text (as for the built-in tools): the form and the runner parse it.
    assert_eq!(units.default, "\"degrees\"");
    assert_eq!(serde_json::from_str::<Value>(units.default).unwrap(), json!("degrees"));
    // The built-in Buffer still wins by name.
    assert_eq!(rustgis_analysis::tool("Buffer").map(|t| t.id), Some("buffer"));
    // GeoLibre's choices aren't enforced by RustGIS (#406 covers the built-in tools): some take
    // a comma-separated list of options, which its runner checks.
    let glcm = tools.iter().find(|t| t.id == "geolibre:glcm_texture").unwrap();
    let list = json!({"input": "dem", "features": "contrast,energy"});
    assert_eq!(rustgis_analysis::resolve_params(glcm, &list).unwrap()["features"], "contrast,energy");
}

#[test]
fn inputs_of_several_layers_are_layer_lists() {
    // A composite takes several rasters: the form picks layers, not a bare text box (#270).
    let manifest = json!({"id": "composite", "params": [
        {"name": "inputs", "io_role": "input", "data_kind": "raster", "schema": {"cardinality": "many"}},
        {"name": "vectors", "io_role": "input", "data_kind": "vector", "schema": {"cardinality": "many"}},
        {"name": "files", "io_role": "input", "data_kind": "lidar", "schema": {"cardinality": "many"}},
        {"name": "dem", "io_role": "input", "data_kind": "raster"},
        {"name": "output", "io_role": "output", "data_kind": "raster"}
    ]});
    let (spec, _) = spec_of(&manifest).unwrap();
    let kinds: Vec<(&str, ParamKind)> = spec.params.iter().map(|p| (p.name, p.kind)).collect();
    assert_eq!(
        kinds,
        [
            ("inputs", ParamKind::RasterLayers),
            ("vectors", ParamKind::VectorLayers),
            ("files", ParamKind::Text),
            ("dem", ParamKind::RasterLayer),
            ("output", ParamKind::Text)
        ]
    );
}

/// The layers a run adds are named by `output`, as for the built-in tools, else by the tool;
/// a name in use gets a number (#2224).
#[test]
fn outputs_are_named_by_the_output_field() {
    let f = Fixture::new();
    let one = json!({
        "id": "contours", "display_name": "Contours From Raster", "category": "Raster", "summary": "",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&one).unwrap();
    let field = spec.params.iter().find(|p| p.name == OUTPUT).unwrap();
    assert!(is_output_name(field) && field.label == "Output Name", "{field:?}");
    let job = |params: Value| {
        let params = rustgis_analysis::resolve_params(&spec, &params)?;
        prepare_with(&spec, &meta, &f, &params)
    };
    let named = |params: Value| job(params).map(|j| j.outputs.iter().map(|(_, n)| n.clone()).collect::<Vec<_>>());
    // Empty (the form's start), blank or left out: the tool's name, as before.
    for p in [json!({"input": "dem"}), json!({"input": "dem", "output": ""}), json!({"input": "dem", "output": "  "})] {
        assert_eq!(named(p.clone()).unwrap(), ["Contours From Raster"], "{p}");
    }
    let given = job(json!({"input": "dem", "output": " Contours 10 m "})).unwrap();
    assert_eq!(given.outputs, [("output.parquet".to_string(), "Contours 10 m".to_string())]);
    // The file the runner writes doesn't change: the name is only the layer's.
    assert_eq!(given.argv("/work"), ["--input=/work/in0-dem.tif", "--output=/work/output.parquet"]);
    assert!(given.notes.is_empty(), "{:?}", given.notes);
    // A layer has the name already: numbered, and said.
    let taken = job(json!({"input": "dem", "output": "pts"})).unwrap();
    assert_eq!(taken.outputs[0].1, "pts 2");
    assert!(taken.notes.iter().any(|n| n.contains("1 output name(s)") && n.contains("'pts' is now 'pts 2'")), "{:?}", taken.notes);
    // Too long: cut, and said.
    let long = job(json!({"input": "dem", "output": "x".repeat(300)})).unwrap();
    assert_eq!(long.outputs[0].1.chars().count(), MAX_OUTPUT_NAME);
    assert!(long.notes.iter().any(|n| n.contains("cut from 300 to 200")), "{:?}", long.notes);
    // Not text: an error, not a guess.
    let e = job(json!({"input": "dem", "output": 5})).unwrap_err();
    assert!(e.contains("must be text"), "{e}");

    // Several outputs: each adds its label to the name, and two can't take one name.
    let two = json!({
        "id": "flow", "display_name": "Flow", "category": "Hydrology", "summary": "",
        "params": [
            {"name": "dem", "io_role": "input", "data_kind": "raster", "required": true},
            {"name": "streams", "io_role": "output", "data_kind": "raster"},
            {"name": "basins", "io_role": "output", "data_kind": "raster"}
        ]
    });
    let (spec2, meta2) = spec_of(&two).unwrap();
    let names = |params: Value| {
        let params = rustgis_analysis::resolve_params(&spec2, &params).unwrap();
        prepare_with(&spec2, &meta2, &f, &params).unwrap().outputs.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
    };
    assert_eq!(names(json!({"dem": "dem"})), ["Flow streams", "Flow basins"]);
    assert_eq!(names(json!({"dem": "dem", "output": "Rio Doce"})), ["Rio Doce streams", "Rio Doce basins"]);
    // A long name leaves room for each output's own: every name within the limit, still apart (review).
    let params = rustgis_analysis::resolve_params(&spec2, &json!({"dem": "dem", "output": "x".repeat(200)})).unwrap();
    let long = prepare_with(&spec2, &meta2, &f, &params).unwrap();
    let long_names: Vec<&str> = long.outputs.iter().map(|(_, n)| n.as_str()).collect();
    assert!(long_names.iter().all(|n| n.chars().count() == MAX_OUTPUT_NAME), "{long_names:?}");
    assert!(long_names[0].ends_with("x streams") && long_names[1].ends_with("x basins"), "{long_names:?}");
    assert_eq!(long.notes.iter().filter(|n| n.contains("cut to fit")).count(), 1, "{:?}", long.notes);
    // Both names in use: one notice with the count, not one per output (review).
    let fg = TakenNames(&f, &["Taken streams", "Taken basins"]);
    let params = rustgis_analysis::resolve_params(&spec2, &json!({"dem": "dem", "output": "Taken"})).unwrap();
    let both = prepare_with(&spec2, &meta2, &fg, &params).unwrap();
    assert_eq!(both.tables, ["Taken streams", "Taken basins"], "the job keeps the tables' names for its report");
    assert_eq!(both.outputs.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(), ["Taken streams 2", "Taken basins 2"]);
    let numbered_notes: Vec<&Note> = both.notes.iter().filter(|n| n.contains("numbered")).collect();
    assert!(matches!(numbered_notes[..], [n] if n.contains("2 output name(s)")), "{:?}", both.notes);
    // A long name whose output name is taken: the number goes after the output's name, which is
    // kept whole (review).
    let long_streams = format!("{} streams", "x".repeat(192));
    let fl = TakenNames(&f, &[long_streams.as_str()]);
    let params = rustgis_analysis::resolve_params(&spec2, &json!({"dem": "dem", "output": "x".repeat(200)})).unwrap();
    let near = prepare_with(&spec2, &meta2, &fl, &params).unwrap();
    let first = &near.outputs[0].1;
    assert!(first.ends_with("x streams 2") && first.chars().count() == MAX_OUTPUT_NAME, "{first}");
    // A table the run can't read as an input (its geometry in another system) is no less taken (#5183).
    let other = TableOnly(&f, "Kept streams");
    let params = rustgis_analysis::resolve_params(&spec2, &json!({"dem": "dem", "output": "Kept"})).unwrap();
    let kept = prepare_with(&spec2, &meta2, &other, &params).unwrap();
    assert_eq!(kept.outputs.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>(), ["Kept streams 2", "Kept basins"]);
    assert_eq!(numbered("a", "", |n| ["a", "a 2"].contains(&n)), "a 3");
    assert_eq!(numbered(&"y".repeat(200), "", |n| n.chars().all(|c| c == 'y')).chars().count(), MAX_OUTPUT_NAME);

    // A tool whose own option is called `output` keeps it; its outputs keep the tool's name.
    let own = json!({
        "id": "own", "display_name": "Own", "category": "Raster", "summary": "",
        "params": [
            {"name": "output", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "result", "io_role": "output", "data_kind": "raster"}
        ]
    });
    let (spec3, meta3) = spec_of(&own).unwrap();
    assert!(!meta3.names_outputs && spec3.params.iter().filter(|p| p.name == OUTPUT).all(|p| !is_output_name(p)));
    let params = rustgis_analysis::resolve_params(&spec3, &json!({"output": "fast"})).unwrap();
    let j = prepare_with(&spec3, &meta3, &f, &params).unwrap();
    assert_eq!(j.outputs[0].1, "Own");
    assert!(j.argv("/work").contains(&"--output=fast".to_string()), "{:?}", j.argv("/work"));
}

#[test]
fn composite_bands_legacy_manifest_selects_and_stages_rasters_in_order() {
    // The input/output subset of `geolibre manifests` in 1.8.0 and 1.8.1 (#1684).
    // Unlike the generic list fixture above, the real input has no role or cardinality.
    let manifest = json!({"id": "composite_bands", "params": [
        {"name": "inputs", "data_kind": "string", "required": true, "schema": {"kind": "string"}},
        {"name": "output", "io_role": "output", "data_kind": "raster", "schema": {"kind": "output"}}
    ]});
    let (spec, meta) = spec_of(&manifest).unwrap();
    assert_eq!(spec.params[0].kind, ParamKind::RasterLayers);
    let mut f = Fixture::new();
    f.dem.bands[0].data.fill(14.3);
    // An in-memory layer and an embedded file must both be staged, in the selected order.
    for (names, values) in [
        (json!("dem;embedded"), [14.3, 0.0]),
        (json!("embedded;dem"), [0.0, 14.3]),
        (json!(["dem", "embedded"]), [14.3, 0.0]),
        (json!(["embedded", "dem"]), [0.0, 14.3]),
    ] {
        let params = rustgis_analysis::resolve_params(&spec, &json!({"inputs": names})).unwrap();
        let job = prepare_with(&spec, &meta, &f, &params).unwrap();
        assert_eq!(job.crs, f.dem.crs);
        assert_eq!(job.files.len(), 2);
        for ((name, bytes), value) in job.files.iter().zip(values) {
            let raster = rustgis_data::raster::read_bytes(name, bytes).unwrap();
            assert_eq!(raster.bands[0].data[0], value);
        }
        let staged = job.files.iter().map(|(name, _)| format!("/work/{name}")).collect::<Vec<_>>().join(";");
        assert_eq!(job.argv("/work"), [format!("--inputs={staged}"), "--output=/work/output.tif".into()]);
    }
    // Refuse malformed arrays rather than silently dropping an entry or the entire input.
    for invalid in [json!(["dem", 7]), json!([])] {
        let error = prepare_with(&spec, &meta, &f, &json!({"inputs": invalid})).unwrap_err();
        assert!(error.contains("input layer"), "{error}");
    }
    // Other tools' string options must not become raster inputs just because of their name.
    let mut unrelated = manifest.clone();
    unrelated["id"] = json!("other_tool");
    assert_eq!(spec_of(&unrelated).unwrap().0.params[0].kind, ParamKind::Text);
    // A newer runner's explicit metadata keeps its usual meaning.
    let mut explicit = manifest;
    explicit["params"][0] = json!({"name":"inputs", "io_role":"input", "data_kind":"vector", "schema":{"cardinality":"many"}});
    assert_eq!(spec_of(&explicit).unwrap().0.params[0].kind, ParamKind::VectorLayers);
}

/// The runner's guessed types for three parameters are corrected (#4063), and only while the
/// manifest still gives the guess.
#[test]
fn misread_parameters_get_their_types() {
    let f = Fixture::new();
    // The parameters #4063 reports, as `geolibre manifests` 1.8.1 gives them.
    let pan = json!({"id": "panchromatic_sharpening", "display_name": "Panchromatic Sharpening", "category": "Raster",
    "defaults": {"output_mode": "packed"},
    "params": [
        {"name": "composite", "data_kind": "string", "required": false, "description": "Packed RGB multispectral composite.",
         "schema": {"kind": "string"}},
        {"name": "pan", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
        {"name": "output_mode", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}},
        {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
    ]});
    let kinds = |m: &Value| spec_of(m).unwrap().0.params.iter().map(|p| (p.name, p.kind)).collect::<Vec<_>>();
    assert_eq!(
        kinds(&pan),
        [
            ("composite", ParamKind::RasterLayer),
            ("pan", ParamKind::RasterLayer),
            ("output_mode", ParamKind::Choice(&["packed", "bands"])),
            ("output", ParamKind::Text)
        ]
    );
    let (spec, meta) = spec_of(&pan).unwrap();
    assert_eq!(spec.params.iter().find(|p| p.name == "output_mode").map(|p| p.default), Some("\"packed\""));
    // Straight to `prepare_with`, as a run of a registered GeoLibre tool goes: `resolve_params` only
    // fills its defaults, but checks the choices and checkboxes of a tool it doesn't know.
    let argv = |params: Value| prepare_with(&spec, &meta, &f, &params).unwrap().argv("/work");
    // The composite is staged as a layer, and `bands` reaches the runner; one output comes back.
    let j = prepare_with(&spec, &meta, &f, &json!({"composite": "dem", "pan": "embedded", "output_mode": "bands"})).unwrap();
    assert_eq!(
        j.argv("/work"),
        ["--composite=/work/in0-dem.tif", "--pan=/work/in1-embedded.tif", "--output_mode=bands", "--output=/work/output.tif"]
    );
    assert_eq!(j.outputs, [("output.tif".to_string(), "Panchromatic Sharpening".to_string())]);
    // The default is left to the runner, as for any option.
    assert_eq!(argv(json!({"pan": "dem", "output_mode": "packed"})), ["--pan=/work/in0-dem.tif", "--output=/work/output.tif"]);

    let clip = json!({"id": "clip_raster_to_polygon", "display_name": "Clip Raster To Polygon", "category": "Raster",
    "defaults": {"maintain_dimensions": false},
    "params": [
        {"name": "input", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
        {"name": "maintain_dimensions", "io_role": "input", "data_kind": "raster", "required": false,
         "description": "Preserve original raster dimensions.", "schema": {"kind": "input", "cardinality": "single"}},
        {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
    ]});
    let (spec, meta) = spec_of(&clip).unwrap();
    let field = spec.params.iter().find(|p| p.name == "maintain_dimensions").unwrap();
    assert_eq!((field.kind, field.default), (ParamKind::Bool, "false"));
    let flag = |v: Value| {
        let j = prepare_with(&spec, &meta, &f, &json!({"input": "dem", "maintain_dimensions": v})).unwrap();
        j.argv("/work").into_iter().filter(|a| a.starts_with("--maintain_dimensions")).collect::<Vec<_>>()
    };
    // `true` was refused as a list of layer names; the form sends it as text.
    assert_eq!(flag(json!(true)), ["--maintain_dimensions=true"]);
    assert_eq!(flag(json!(" true ")), ["--maintain_dimensions=true"]);
    // False is the default and null is none: the runner's own default, as for other checkboxes.
    assert!(flag(json!(false)).is_empty() && flag(json!("false")).is_empty() && flag(Value::Null).is_empty());
    // Not a boolean: RustGIS passes it as given, as it does every GeoLibre option's value (#406).
    assert_eq!(flag(json!("yes")), ["--maintain_dimensions=yes"]);

    // A runner that declares a type other than the guess is read as it says.
    let mut declared = pan.clone();
    declared["params"][0] = json!({"name": "composite", "io_role": "input", "data_kind": "vector", "schema": {"kind": "input"}});
    declared["params"][2] = json!({"name": "output_mode", "data_kind": "string", "schema": {"kind": "string"}});
    assert_eq!(
        kinds(&declared),
        [
            ("composite", ParamKind::VectorLayer),
            ("pan", ParamKind::RasterLayer),
            ("output_mode", ParamKind::Text),
            ("output", ParamKind::Text)
        ]
    );
    let mut declared = clip.clone();
    declared["params"][1] = json!({"name": "maintain_dimensions", "data_kind": "string", "schema": {"kind": "string"}});
    assert_eq!(
        kinds(&declared),
        [("input", ParamKind::RasterLayer), ("maintain_dimensions", ParamKind::Text), ("output", ParamKind::Text)]
    );
    // Another tool's parameters of these names keep the runner's reading.
    let mut other = pan;
    other["id"] = json!("other_tool");
    assert_eq!(kinds(&other), [("composite", ParamKind::Text), ("pan", ParamKind::RasterLayer), ("output", ParamKind::Text)]);
    assert_eq!(spec_of(&other).unwrap().1.params.iter().filter(|p| p.role == Role::Output).count(), 2);
    let mut other = clip;
    other["id"] = json!("other_tool");
    assert_eq!(
        kinds(&other),
        [("input", ParamKind::RasterLayer), ("maintain_dimensions", ParamKind::RasterLayer), ("output", ParamKind::Text)]
    );
}

#[test]
fn output_named_parameters_get_their_types() {
    let f = Fixture::new();
    // The parameters #4244 reports. Their names (`out…`, `output…`, `destination`) or descriptions
    // make the runner (1.8.3) guess an output file, with a data kind from the description.
    // Each: tool, parameter, the guessed data kind, its real field, a value and the argument it gives.
    let nodes: &[&str] = &["nodes", "edges", "polygons"];
    let points: &[&str] = &["lowest", "highest", "both"];
    let units: &[&str] = &["celsius", "kelvin"];
    let cases = [
        ("network_service_area", "output_mode", "vector", ParamKind::Choice(nodes), json!("edges"), "--output_mode=edges"),
        ("cost_pathway", "destination", "raster", ParamKind::RasterLayer, json!("embedded"), "--destination=/work/in0-embedded.tif"),
        ("rescale_value_range", "out_min", "file", ParamKind::Number, json!(0), "--out_min=0"),
        ("rescale_value_range", "out_max", "file", ParamKind::Number, json!(" 1.5 "), "--out_max=1.5"),
        ("find_lowest_or_highest_points", "out_type", "vector", ParamKind::Choice(points), json!("highest"), "--out_type=highest"),
        (
            "land_surface_temperature_single_channel",
            "output_units",
            "file",
            ParamKind::Choice(units),
            json!("kelvin"),
            "--output_units=kelvin",
        ),
        (
            "land_surface_temperature_split_window",
            "output_units",
            "file",
            ParamKind::Choice(units),
            json!("kelvin"),
            "--output_units=kelvin",
        ),
        ("orthorectification", "output_epsg", "raster", ParamKind::Number, json!("32617"), "--output_epsg=32617"),
        ("orthorectification", "output_resolution", "raster", ParamKind::Number, json!(2.5), "--output_resolution=2.5"),
        ("new_raster_from_base_raster", "out_val", "raster", ParamKind::Number, json!(-9999), "--out_val=-9999"),
        ("new_raster_from_base_vector", "out_val", "raster", ParamKind::Number, json!("-32768"), "--out_val=-32768"),
        ("lidar_elevation_slice", "out_class_value", "lidar", ParamKind::Number, json!(2), "--out_class_value=2"),
        ("split_lidar", "min_pts", "lidar", ParamKind::Number, json!("5"), "--min_pts=5"),
        ("lidar_kappa", "output_class_accuracy", "file", ParamKind::Bool, json!(true), "--output_class_accuracy=true"),
    ];
    let manifest = |id: &str, param: Value| {
        json!({"id": id, "display_name": label_of(id), "category": "Raster", "params": [
            param,
            {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
        ]})
    };
    let field = |m: &Value, name: &str| spec_of(m).unwrap().0.params.iter().find(|p| p.name == name).map(|p| p.kind);
    let outputs = |m: &Value| spec_of(m).unwrap().1.params.iter().filter(|p| p.role == Role::Output).count();
    for (id, name, data, kind, value, arg) in cases {
        // The issue reports these three as required: the field keeps the manifest's flag.
        let required = matches!(name, "out_min" | "out_max" | "destination");
        let param = json!({"name": name, "io_role": "output", "data_kind": data, "required": required, "schema": {"kind": "output"}});
        let guessed = manifest(id, param.clone());
        // A field of its real kind, and one output (the tool's own) instead of two.
        assert_eq!(field(&guessed, name), Some(kind), "{id}.{name}");
        assert_eq!(outputs(&guessed), 1, "{id}.{name}");
        let (spec, meta) = spec_of(&guessed).unwrap();
        assert_eq!(spec.params.iter().find(|p| p.name == name).map(|p| p.required), Some(required), "{id}.{name}");
        // The value reaches the runner, in place of a scratch file's path.
        let j = prepare_with(&spec, &meta, &f, &json!({ name: value })).unwrap();
        let given = j.argv("/work").into_iter().filter(|a| a.starts_with(&format!("--{name}="))).collect::<Vec<_>>();
        assert_eq!(given, [arg], "{id}.{name}");
        // The one layer takes the tool's name, with no " output" suffix for a second output.
        let names = j.outputs.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>();
        assert_eq!(names, [label_of(id)], "{id}.{name}");

        // A runner that declares the parameter as text is read as it says.
        let declared = manifest(id, json!({"name": name, "data_kind": "string", "schema": {"kind": "string"}}));
        assert_eq!(field(&declared, name), Some(ParamKind::Text), "{id}.{name}");
        // Another tool's parameter of this name keeps the runner's reading: an output, no field.
        let other = manifest("other_tool", param);
        assert_eq!((field(&other, name), outputs(&other)), (None, 2), "{id}.{name}");
    }

    // A choice left at the manifest's default isn't passed, as for any option.
    let mut service = manifest(
        "network_service_area",
        json!({"name": "output_mode", "io_role": "output", "data_kind": "vector", "required": false, "schema": {"kind": "output"}}),
    );
    service["defaults"] = json!({"output_mode": "nodes"});
    let (spec, meta) = spec_of(&service).unwrap();
    assert_eq!(spec.params.iter().find(|p| p.name == "output_mode").map(|p| p.default), Some("\"nodes\""));
    assert_eq!(prepare_with(&spec, &meta, &f, &json!({"output_mode": "nodes"})).unwrap().argv("/work"), ["--output=/work/output.tif"]);
}

/// Numeric parameters guessed as input rasters in 1.8.3's manifests become optional numbers, and
/// only while the manifest still gives that guess (#4499).
#[test]
fn input_raster_guessed_numbers_get_their_types() {
    let f = Fixture::new();
    let guessed_raster = |name: &str| {
        json!({
            "name": name,
            "io_role": "input",
            "data_kind": "raster",
            "required": false,
            "schema": {"kind": "input", "dataset": {"kind": "raster"}}
        })
    };
    let field_of = |m: &Value, name: &str| spec_of(m).unwrap().0.params.iter().find(|p| p.name == name);

    // All 11 tools whose `cell_size` is guessed as an input raster in 1.8.3.
    let cell_size_tools = [
        "ordinary_kriging",
        "simple_kriging",
        "universal_kriging",
        "local_kriging",
        "spacetime_kriging",
        "getis_ord_gi_star_raster",
        "local_morans_i_lisa_raster",
        "geographically_weighted_regression_raster",
        "inhomogeneous_intensity_raster",
        "spatial_error_regression_raster",
        "spatial_lag_regression_raster",
    ];
    for id in cell_size_tools {
        let manifest = json!({
            "id": id,
            "display_name": label_of(id),
            "category": "Raster",
            "params": [
                {"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
                {"name": "base_raster", "io_role": "input", "data_kind": "raster", "required": false, "schema": {"kind": "input"}},
                guessed_raster("cell_size"),
                {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
            ]
        });
        let field = field_of(&manifest, "cell_size").unwrap();
        assert_eq!((field.kind, field.required), (ParamKind::Number, false), "{id}");
        let (spec, meta) = spec_of(&manifest).unwrap();
        // Both JSON numbers and form text reach the runner as `--cell_size=1000`, with no `base_raster`.
        for value in [json!(1000), json!("1000"), json!(" 1000 ")] {
            let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "pts", "cell_size": value})).unwrap();
            let job = prepare_with(&spec, &meta, &f, &params).unwrap();
            let argv = job.argv("/work");
            assert!(argv.contains(&"--cell_size=1000".to_string()), "{id} {value}: {argv:?}");
            assert_eq!(job.files.len(), 1, "{id}: only the vector input is staged");
        }
    }

    // `piecewise_contrast_stretch`'s `greytones` is also guessed as an input raster.
    let stretch = json!({
        "id": "piecewise_contrast_stretch",
        "display_name": "Piecewise Contrast Stretch",
        "category": "Raster",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
            guessed_raster("greytones"),
            {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let field = field_of(&stretch, "greytones").unwrap();
    assert_eq!((field.kind, field.required), (ParamKind::Number, false));
    let (spec, meta) = spec_of(&stretch).unwrap();
    for value in [json!(256), json!("256"), json!(" 256 ")] {
        let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "dem", "greytones": value})).unwrap();
        let job = prepare_with(&spec, &meta, &f, &params).unwrap();
        let argv = job.argv("/work");
        assert!(argv.contains(&"--greytones=256".to_string()), "{value}: {argv:?}");
        assert_eq!(job.files.len(), 1, "only the raster input is staged");
    }

    // Guard: a manifest already declaring `cell_size` or `greytones` as a number is unaffected,
    // and one declaring another type (such as string) keeps that type rather than being overridden.
    let declared_number = json!({
        "id": "ordinary_kriging",
        "display_name": "Ordinary Kriging",
        "category": "Raster",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "cell_size", "data_kind": "number", "required": false, "schema": {"kind": "number"}},
            {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
        ]
    });
    assert!(misread("ordinary_kriging", "cell_size", Some("input"), Some("number")).is_none());
    let (spec, meta) = spec_of(&declared_number).unwrap();
    assert_eq!(spec.params.iter().find(|p| p.name == "cell_size").map(|p| (p.kind, p.required)), Some((ParamKind::Number, false)));
    let job = prepare_with(&spec, &meta, &f, &json!({"input": "pts", "cell_size": 1000})).unwrap();
    assert!(job.argv("/work").contains(&"--cell_size=1000".to_string()));

    let mut declared_string = declared_number;
    declared_string["params"][1] = json!({"name": "cell_size", "data_kind": "string", "required": false, "schema": {"kind": "string"}});
    assert_eq!(field_of(&declared_string, "cell_size").map(|p| p.kind), Some(ParamKind::Text));

    let mut stretch_declared = stretch.clone();
    stretch_declared["params"][1] = json!({"name": "greytones", "data_kind": "number", "required": false, "schema": {"kind": "number"}});
    assert!(misread("piecewise_contrast_stretch", "greytones", Some("input"), Some("number")).is_none());
    assert_eq!(field_of(&stretch_declared, "greytones").map(|p| p.kind), Some(ParamKind::Number));
    stretch_declared["params"][1] = json!({"name": "greytones", "data_kind": "string", "required": false, "schema": {"kind": "string"}});
    assert_eq!(field_of(&stretch_declared, "greytones").map(|p| p.kind), Some(ParamKind::Text));

    // Another tool's input-raster parameter of these names keeps the runner's reading.
    let other = json!({
        "id": "other_tool",
        "params": [guessed_raster("cell_size"), guessed_raster("greytones")]
    });
    assert_eq!(field_of(&other, "cell_size").map(|p| p.kind), Some(ParamKind::RasterLayer));
    assert_eq!(field_of(&other, "greytones").map(|p| p.kind), Some(ParamKind::RasterLayer));
}

#[test]
fn composite_bands_runner_preserves_selected_band_order() {
    let Some(mut f) = setup() else { return };
    f.dem.bands[0].data.fill(14.3);
    for (names, values) in [
        (json!("dem;embedded"), [14.3, 0.0]),
        (json!("embedded;dem"), [0.0, 14.3]),
        (json!(["dem", "embedded"]), [14.3, 0.0]),
        (json!(["embedded", "dem"]), [0.0, 14.3]),
    ] {
        let result = rustgis_analysis::run("geolibre:composite_bands", &f, &json!({"inputs": names})).unwrap();
        let Output::Layers(layers) = result.output else { panic!("layers") };
        let Some(OutputLayer::Raster { bytes, file_name, .. }) = layers.first() else { panic!("a raster: {layers:?}") };
        let raster = rustgis_data::raster::read_bytes(file_name, bytes).unwrap();
        assert_eq!(raster.bands.len(), 2);
        assert_eq!(raster.crs, f.dem.crs);
        for (band, value) in raster.bands.iter().zip(values) {
            assert!((band.data[0] - value).abs() < 1e-5, "{} != {value}", band.data[0]);
        }
    }
}

/// Two rasters on the DEM's grid, `A` holding 1 and `B` holding 2 in every cell.
struct TwoLayers {
    a: Raster,
    b: Raster,
}

impl TwoLayers {
    fn new() -> TwoLayers {
        let f = Fixture::new();
        let (mut a, mut b) = (f.dem.clone(), f.dem);
        a.bands[0].data.fill(1.0);
        b.bands[0].data.fill(2.0);
        TwoLayers { a, b }
    }
}

impl Inputs for TwoLayers {
    fn dataset(&self, _: &str) -> Option<&Dataset> {
        None
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        match layer {
            "A" => Some(RasterInput { raster: &self.a, path: None, embedded: None, header_only: false }),
            "B" => Some(RasterInput { raster: &self.b, path: None, embedded: None, header_only: false }),
            _ => None,
        }
    }
}

/// The value in the first cell of each staged input, in the order the runner gets them.
fn staged_values(job: &Job) -> Vec<f32> {
    job.files.iter().map(|(name, bytes)| rustgis_data::raster::read_bytes(name, bytes).unwrap().bands[0].data[0]).collect()
}

/// A preview grid whose source file vanished before staging is refused rather than serialized as
/// a 1×1 NaN placeholder TIFF.
#[test]
fn staging_refuses_a_missing_preview_source_instead_of_writing_its_placeholder() {
    struct VanishedPreview {
        grid: Raster,
    }
    impl Inputs for VanishedPreview {
        fn dataset(&self, _: &str) -> Option<&Dataset> {
            None
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
            (layer == "preview").then_some(RasterInput {
                raster: &self.grid,
                path: Some("/no/such/vanished-preview.tif"),
                embedded: None,
                header_only: true,
            })
        }
    }
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grid = Raster::new("grid", 1, 1, vec![vec![f32::NAN]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let inputs = VanishedPreview { grid };
    let tf = Crs::LonLat.transformer().unwrap();
    let mut job = Job {
        tool: "slope".into(),
        name: "Slope".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: Vec::new(),
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let error = stage(&inputs, "preview", Data::Raster, Crs::LonLat, &tf, &mut job, &mut Default::default()).unwrap_err();
    assert!(error.contains("no longer there"), "{error}");
    assert!(job.files.is_empty(), "placeholder must not be staged as a TIFF");
}

/// A raster mosaic's source is its JSON tile list, not a raster the runner can read. Even after
/// that list is deleted, its held pixels may be a coarse overview and must not be staged instead.
#[test]
fn staging_refuses_a_raster_mosaic_after_its_list_is_gone() {
    struct Mosaic {
        grid: Raster,
        path: String,
    }
    impl Inputs for Mosaic {
        fn dataset(&self, _: &str) -> Option<&Dataset> {
            None
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
            (layer == "mosaic").then_some(RasterInput { raster: &self.grid, path: Some(&self.path), embedded: None, header_only: false })
        }
    }
    let dir = Scratch::new("mosaic-stage");
    let path = dir.file("mosaic.GeoJSON");
    std::fs::write(&path, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    std::fs::remove_file(&path).unwrap();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grid = Raster::new("mosaic", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let inputs = Mosaic { grid, path };
    let tf = Crs::LonLat.transformer().unwrap();
    let mut job = Job {
        tool: "slope".into(),
        name: "Slope".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: Vec::new(),
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let error = stage(&inputs, "mosaic", Data::Raster, Crs::LonLat, &tf, &mut job, &mut Default::default()).unwrap_err();
    assert_eq!(
        error,
        "mosaic: a raster mosaic's path is its tile list, not a raster file: join its downloaded tile GeoTIFFs with Analyze › Workflows › Mosaic Rasters (raster.mosaic), or run the tool on one tile; Export Raster writes the held overview when the layer is one"
    );
    assert!(job.files.is_empty(), "the tile list or overview must not be staged");
}

/// A raster layer given for vector data or a table is refused, its pixels read or not, rather
/// than staged as an image or an empty table; one given for raster data with no pixels to give
/// (still being read, or its read failed) is refused too, and one with pixels is staged as before
/// (#4242).
#[test]
fn staging_refuses_a_raster_where_features_are_taken_or_its_pixels_are_missing() {
    struct Rasters {
        grid: Raster,
        empty: Dataset,
    }
    impl Inputs for Rasters {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            // As the map holds a raster's layer: no rows, no geometry.
            matches!(layer, "dem" | "unread").then_some(&self.empty)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
            (layer == "dem").then_some(RasterInput { raster: &self.grid, path: None, embedded: None, header_only: false })
        }
        fn is_raster(&self, layer: &str) -> bool {
            matches!(layer, "dem" | "unread")
        }
    }
    let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let grid = Raster::new("grid", 1, 1, vec![vec![1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let inputs = Rasters { grid, empty: Dataset::new("dem", rustgis_data::GeometryType::None, vec![]) };
    let tf = Crs::LonLat.transformer().unwrap();
    let unread =
        "unread: its pixels aren't loaded (still being read, or the read failed): wait, or Reload Data or Repair Data Source first";
    let cases = [
        ("dem", Data::Vector, Err("'dem' is a raster layer, and this input takes vector data")),
        ("dem", Data::Table, Err("'dem' is a raster layer, and this input takes a table")),
        ("dem", Data::Lidar, Err("'dem' is a raster layer, and this input takes a point cloud")),
        ("dem", Data::Text, Err("'dem' is a raster layer, and this input takes a text file")),
        ("dem", Data::Json, Err("'dem' is a raster layer, and this input takes JSON")),
        // A manifest may name a scalar kind for an input (`io_role` "input"): a raster is refused for it too.
        ("dem", Data::Number, Err("'dem' is a raster layer, and this input takes a number")),
        ("dem", Data::Bool, Err("'dem' is a raster layer, and this input takes true or false")),
        ("dem", Data::Raster, Ok("in0-dem.tif")),
        // An input whose kind the manifest doesn't name (or gives as any file) may take one.
        ("dem", Data::Other, Ok("in0-dem.tif")),
        ("dem", Data::File, Ok("in0-dem.tif")),
        ("unread", Data::Vector, Err("'unread' is a raster layer, and this input takes vector data")),
        ("unread", Data::Table, Err("'unread' is a raster layer, and this input takes a table")),
        ("unread", Data::Lidar, Err("'unread' is a raster layer, and this input takes a point cloud")),
        ("unread", Data::Text, Err("'unread' is a raster layer, and this input takes a text file")),
        ("unread", Data::Json, Err("'unread' is a raster layer, and this input takes JSON")),
        ("unread", Data::Number, Err("'unread' is a raster layer, and this input takes a number")),
        ("unread", Data::Bool, Err("'unread' is a raster layer, and this input takes true or false")),
        ("unread", Data::Raster, Err(unread)),
        ("unread", Data::File, Err(unread)),
    ];
    for (layer, data, expected) in cases {
        let mut job = Job {
            tool: "slope".into(),
            name: "Slope".into(),
            files: Vec::new(),
            args: Vec::new(),
            outputs: Vec::new(),
            crs: Crs::LonLat,
            own: None,
            first: None,
            notes: Vec::new(),
            tables: Vec::new(),
            staging: None,
        };
        let staged = stage(&inputs, layer, data, Crs::LonLat, &tf, &mut job, &mut Default::default());
        let names: Vec<&str> = job.files.iter().map(|(name, _)| name.as_str()).collect();
        match expected {
            Ok(file) => {
                assert!(matches!(staged, Ok(FileRef::Work(ref f)) if f == file), "{layer} {data:?}: {staged:?}");
                assert_eq!(names, [file], "{layer} {data:?}");
            }
            Err(message) => {
                assert_eq!(staged.unwrap_err(), message, "{layer} {data:?}");
                assert!(names.is_empty(), "{layer} {data:?}: nothing is staged");
            }
        }
    }
}

#[test]
fn raster_calculator_binds_quoted_names_to_their_layers() {
    // The input/output subset of `geolibre manifests` in 1.8.1, which calls the list single.
    let manifest = json!({"id": "raster_calculator", "display_name": "Raster Calculator", "category": "Raster", "params": [
        {"name": "expression", "data_kind": "string", "required": true, "schema": {"kind": "string"}},
        {"name": "inputs", "io_role": "input", "data_kind": "raster", "required": true, "description": "Ordered input raster paths.",
         "schema": {"cardinality": "single", "kind": "input"}},
        {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
    ]});
    let (spec, meta) = spec_of(&manifest).unwrap();
    // The form picks several layers, and says how they meet the expression.
    let field = spec.params.iter().find(|p| p.name == "inputs").unwrap();
    assert_eq!(field.kind, ParamKind::RasterLayers);
    assert!(field.help.contains(CALCULATOR_INPUTS_HELP), "{}", field.help);
    let f = TwoLayers::new();
    let job = |params: Value| {
        let params = rustgis_analysis::resolve_params(&spec, &params)?;
        prepare_with(&spec, &meta, &f, &params)
    };
    // `"B" + 0 * "A"` is B, in whichever order the layers are listed.
    for inputs in [json!("A;B"), json!("B;A"), json!(["A", "B"])] {
        let j = job(json!({"expression": "\"B\" + 0 * \"A\"", "inputs": inputs})).unwrap();
        assert_eq!(staged_values(&j), [2.0, 1.0], "{inputs}");
        assert_eq!(
            j.argv("/work"),
            ["--expression=\"B\" + 0 * \"A\"", "--inputs=/work/in0-B.tif;/work/in1-A.tif", "--output=/work/output.tif"]
        );
    }
    // Single quotes and a name quoted twice, as the runner reads them: by first appearance.
    let j = job(json!({"expression": "if('A' > 0, 'B', 'A')", "inputs": "B;A"})).unwrap();
    assert_eq!(staged_values(&j), [1.0, 2.0]);
    // A name that isn't an input, and an input the expression doesn't use: refused, not guessed.
    let e = job(json!({"expression": "\"B\" + \"C\"", "inputs": "A;B"})).unwrap_err();
    assert!(e.starts_with("Raster Calculator: ") && e.contains("\"C\"") && e.contains("A; B"), "{e}");
    let e = job(json!({"expression": "\"B\" * 2", "inputs": "A;B"})).unwrap_err();
    assert!(e.contains("doesn't quote the input(s) A"), "{e}");
    // Layers are found by name whatever the ASCII case, so the expression may quote them so too.
    let j = job(json!({"expression": "\"b\" + 0 * \"a\"", "inputs": "A;B"})).unwrap();
    assert_eq!(staged_values(&j), [2.0, 1.0]);
    assert!(j.notes.is_empty(), "{:?}", j.notes);
    let j = job(json!({"expression": "'a' * 2", "inputs": "A"})).unwrap();
    assert_eq!(staged_values(&j), [1.0]);
    // Files only: matched by path, file name or name without extension (any case), else by
    // position (the runner's own contract), so typed paths keep working; that is said.
    let none = Fixture::new();
    let order = |expression: &str, list: &[&'static str]| calculator_order(expression, list.to_vec(), &none);
    let files = ["/d/red.tif", "/d/nir.tif"];
    assert_eq!(order("'nir' - 'red'", &files).unwrap(), (vec!["/d/nir.tif", "/d/red.tif"], None));
    assert_eq!(order("\"/d/nir.tif\" - \"red.tif\"", &files).unwrap(), (vec!["/d/nir.tif", "/d/red.tif"], None));
    assert_eq!(order("\"B04\" - \"SCL\"", &["/d/scl.tif", "/d/b04.tif"]).unwrap(), (vec!["/d/b04.tif", "/d/scl.tif"], None));
    let (kept, note) = order("'x' - 'y'", &files).unwrap();
    assert_eq!(kept, files);
    let note = note.unwrap();
    assert!(note.contains("\"x\" from /d/red.tif, \"y\" from /d/nir.tif"), "{note}");
    // By position, one file per name: a file left over, or a name without a file, is refused.
    let e = order("'x' - 'y'", &["/d/a.tif", "/d/b.tif", "/d/c.tif"]).unwrap_err();
    assert!(e.contains("2 name(s) but 3 file(s)"), "{e}");
    assert!(order("'x' - 'y' - 'z'", &files).unwrap_err().contains("3 name(s) but 2 file(s)"));
    // Every exact match before any in another case, whichever name comes first.
    assert_eq!(order("'NIR' - 'nir'", &["/d/nir.tif", "/d/Nir.tif"]).unwrap(), (vec!["/d/Nir.tif", "/d/nir.tif"], None));
    assert_eq!(order("'nIr' - 'nir'", &["/a/nir.tif", "/b/NIR.tif"]).unwrap(), (vec!["/b/NIR.tif", "/a/nir.tif"], None));
    // Every whole path before any file name, whichever name comes first.
    assert_eq!(order("'red' - '/a/red.tif'", &["/a/red.tif", "/b/red.tif"]).unwrap(), (vec!["/b/red.tif", "/a/red.tif"], None));
    // A layer's whole name before a file's stem, whichever is listed first.
    assert_eq!(order("'dem' + 0 * 'dem.tif'", &["/x/dem.tif", "dem"]).unwrap(), (vec!["dem", "/x/dem.tif"], None));
    // One name matched and one not: refused, never the matched one read from another file.
    let e = order("'nir' - 'x'", &files).unwrap_err();
    assert!(e.contains("\"x\"") && e.contains("/d/red.tif; /d/nir.tif"), "{e}");
    // A layer listed with a file it doesn't name: refused, as a layer's name is the rule then.
    assert!(order("'dem' - 'x'", &["/d/red.tif", "dem"]).is_err());
    assert_eq!(order("'dem' - 'red'", &["/d/red.tif", "dem"]).unwrap(), (vec!["dem", "/d/red.tif"], None));
    // An exact match comes before one of another case.
    assert_eq!(order("'nir' - 'NIR'", &["/d/NIR.tif", "/d/nir.tif"]).unwrap(), (vec!["/d/nir.tif", "/d/NIR.tif"], None));
    // Other tools' inputs keep the order they are listed in.
    let mut other = manifest;
    other["id"] = json!("other_calculator");
    let (spec2, meta2) = spec_of(&other).unwrap();
    assert_eq!(spec2.params.iter().find(|p| p.name == "inputs").unwrap().kind, ParamKind::RasterLayer);
    let params = rustgis_analysis::resolve_params(&spec2, &json!({"expression": "\"B\" + 0 * \"A\"", "inputs": "A;B"})).unwrap();
    assert_eq!(staged_values(&prepare_with(&spec2, &meta2, &f, &params).unwrap()), [1.0, 2.0]);
}

#[test]
fn raster_calculator_runner_reads_the_quoted_layer() {
    let Some(_) = setup() else { return };
    let f = TwoLayers::new();
    for inputs in ["A;B", "B;A"] {
        let params = json!({"expression": "\"B\" + 0 * \"A\"", "inputs": inputs});
        let result = rustgis_analysis::run("geolibre:raster_calculator", &f, &params).unwrap();
        let Output::Layers(layers) = result.output else { panic!("layers") };
        let Some(OutputLayer::Raster { bytes, file_name, .. }) = layers.first() else { panic!("a raster: {layers:?}") };
        let raster = rustgis_data::raster::read_bytes(file_name, bytes).unwrap();
        assert!((raster.bands[0].data[0] - 2.0).abs() < 1e-6, "{inputs}: {}", raster.bands[0].data[0]);
    }
}

#[test]
fn field_suggestions_keep_categorical_values_and_plural_lists() {
    let manifest = json!({"id": "field_forms", "params": [
        {"name": "input", "io_role": "input", "data_kind": "vector"},
        {"name": "value_field", "data_kind": "string"},
        {"name": "denominator_weight_field", "data_kind": "string"},
        {"name": "fields", "data_kind": "string"},
        {"name": "predictor_fields", "data_kind": "string"},
        {"name": "output_field", "data_kind": "string"},
        {"name": "field", "data_kind": "string", "schema": {"kind": "enum", "options": [{"value": "all"}]}},
        {"name": "number_field", "data_kind": "number"},
        {"name": "drop_fields", "data_kind": "bool"}
    ]});
    let (spec, _) = spec_of(&manifest).unwrap();
    let kind = |name| spec.params.iter().find(|p| p.name == name).unwrap().kind;
    assert_eq!(kind("value_field"), ParamKind::Field, "categorical values must remain selectable");
    assert_eq!(kind("denominator_weight_field"), ParamKind::NumericField);
    assert_eq!(kind("fields"), ParamKind::FieldNames);
    assert_eq!(kind("predictor_fields"), ParamKind::FieldNames);
    assert_eq!(kind("output_field"), ParamKind::Field, "the form must allow a new column name");
    assert_eq!(kind("field"), ParamKind::Choice(&["all"]), "explicit schema wins over naming");
    assert_eq!(kind("number_field"), ParamKind::Number);
    assert_eq!(kind("drop_fields"), ParamKind::Bool);
}

#[test]
fn slope_runs_on_a_raster_layer() {
    let Some(f) = setup() else { return };
    let r = rustgis_analysis::run("geolibre:slope", &f, &json!({"input": "dem", "units": "degrees"})).unwrap();
    // An embedded raster is staged as a file with its extension.
    assert!(rustgis_analysis::run("geolibre:slope", &f, &json!({"input": "embedded"})).is_ok());
    let Output::Layers(layers) = r.output else { panic!("layers") };
    let Some(OutputLayer::Raster { name, bytes, file_name }) = layers.first() else { panic!("a raster: {layers:?}") };
    assert_eq!(name, "Slope");
    let out = rustgis_data::raster::read_bytes(file_name, bytes).unwrap();
    assert_eq!((out.width, out.height), (40, 40));
    assert_eq!(out.crs, Crs::from_epsg(32617).unwrap(), "keeps the DEM's coordinate system");
    // A 3 m rise per 30 m pixel is about 5.7°.
    let mid = out.bands[0].data[20 * 40 + 20];
    assert!((mid - 5.8).abs() < 0.5, "{mid}");
}

#[test]
#[expect(clippy::disallowed_methods, reason = "a rough check of a buffer's area, to within 5%")]
fn vector_tools_work_in_metres_and_return_lonlat() {
    let Some(f) = setup() else { return };
    let r = rustgis_analysis::run("geolibre:buffer_vector", &f, &json!({"input": "pts", "distance": "1000"})).unwrap();
    let Output::Layers(layers) = r.output else { panic!("layers") };
    let Some(OutputLayer::Vector(ds)) = layers.first() else { panic!("a vector layer: {layers:?}") };
    let ds = ds.in_lonlat().unwrap();
    let Some(Some(Geometry::Polygon(polys))) = ds.features.first().map(|f| f.geometry.clone()) else { panic!("a polygon") };
    let area = rustgis_geom::geodesic_ring_area_m2(&polys[0][0]).abs();
    let circle = std::f64::consts::PI * 1000.0 * 1000.0;
    assert!((area / circle - 1.0).abs() < 0.05, "a 1 km buffer, not 1000 degrees: {area}");
}

#[test]
fn rasters_and_points_meet_in_one_coordinate_system() {
    let Some(f) = setup() else { return };
    let r = rustgis_analysis::run("geolibre:extract_raster_values_at_points", &f, &json!({"rasters": "dem", "points": "pts"})).unwrap();
    let Output::Layers(layers) = r.output else { panic!("layers") };
    let Some(OutputLayer::Vector(ds)) = layers.first() else { panic!("points: {layers:?}") };
    let ds = ds.in_lonlat().unwrap();
    let p: Option<Coord> = ds.features.first().and_then(|f| f.geometry.as_ref()).map(|g| g.extent().center());
    let centre = f.points.extent().center();
    assert!(p.is_some_and(|c| (c.x - centre.x).abs() < 1e-6 && (c.y - centre.y).abs() < 1e-6), "back in lon/lat: {p:?}");
    // The sampled value is the DEM's at its centre (column 20, row 20).
    let value = ds.fields.iter().position(|fl| fl.name != "id" && fl.name != "FID").and_then(|i| ds.features[0].attrs.get(i).cloned());
    let v = value.and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
    assert!((v - (20.0 * 3.0 + 20.0)).abs() < 3.5, "{v}");
}

#[test]
fn bad_inputs_are_errors_not_crashes() {
    let Some(f) = setup() else { return };
    assert!(rustgis_analysis::run("geolibre:slope", &f, &json!({})).unwrap_err().contains("required"));
    assert!(rustgis_analysis::run("geolibre:slope", &f, &json!({"input": "nope"})).unwrap_err().contains("no layer or file"));
    assert!(rustgis_analysis::run("geolibre:slope", &f, &json!({"input": "pts"})).is_err(), "a vector where a raster belongs");
    // Every tool with junk in every field fails cleanly: inputs that don't exist stop it before
    // it runs.
    for t in rustgis_analysis::external_tools_of(crate::SOURCE) {
        if !t.params.iter().any(|p| matches!(p.kind, ParamKind::RasterLayer | ParamKind::VectorLayer | ParamKind::Layer | ParamKind::Path))
        {
            continue;
        }
        let junk: serde_json::Map<String, Value> = t.params.iter().map(|p| (p.name.to_string(), json!("nope;(("))).collect();
        assert!(rustgis_analysis::run(t.id, &f, &Value::Object(junk)).is_err(), "{}", t.id);
    }
}

/// A repeated layer contributes its changed field names once, even when staged twice.
#[test]
fn geojson_input_renames_reach_the_geolibre_result() {
    let manifest = json!({
        "id":"test_inputs", "display_name":"Test inputs", "category":"Vector", "summary":"",
        "params":[{"name":"input","io_role":"input","data_kind":"vector","required":true,
                   "schema":{"kind":"input","cardinality":"multiple"}}]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    let mut f = Fixture::new();
    for second in ["v_2", "v"] {
        let fields = ["v", second, "v_1"].map(|n| Field::new(n, FieldType::Integer)).to_vec();
        f.points = Dataset::new("pts", rustgis_data::GeometryType::Point, fields);
        f.points.push(Some(Geometry::Point(Coord::new(-81., 42.))), (3..=5).map(rustgis_data::Value::Int).collect());
        let job = prepare_with(&spec, &meta, &TakenNames(&f, &["PTS"]), &json!({"input":"pts;PTS"})).unwrap();
        assert_eq!(job.files.len(), 2);
        let fc: Value = serde_json::from_slice(&job.files[0].1).unwrap();
        assert_eq!(fc["features"][0]["properties"], json!({"v":3,"v_2":4,"v_1":5}));
        let result = finish(&job, &mut [], &[], None);
        let changed: Vec<_> = result.losses.iter().filter(|m| m.code == LossCode::ChangedFieldName).collect();
        assert_eq!(changed.len(), usize::from(second == "v"));
        if second == "v" {
            assert!(changed[0].text.contains("1 field name was") && changed[0].text.contains("'v' → 'v_2'"));
        }
    }
}

/// Polygons said to lie on the left of their rings reach a tool as GeoJSON, which can't say so: a
/// ring around a pole is said, once though the layer is given under two names (#5280).
#[test]
fn a_geolibre_input_says_which_side_of_its_rings_is_lost() {
    let manifest = json!({
        "id":"test_inputs", "display_name":"Test inputs", "category":"Vector", "summary":"",
        "params":[{"name":"input","io_role":"input","data_kind":"vector","required":true,
                   "schema":{"kind":"input","cardinality":"multiple"}}]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    let mut f = Fixture::new();
    // Westward, the left of an 80° N ring is the far side; eastward it is the cap, the smaller side
    // whichever way it is read, so nothing is lost. A layer held in a polar projection is staged on
    // that plane, where the inside of the westward ring is the cap around the pole, not the far side
    // the source meant: it loses the side too.
    let (west, east) = ([0.0, -90.0, 180.0, 90.0, 0.0], [0.0, 90.0, 180.0, -90.0, 0.0]);
    let cases = [(false, west, None, 0), (true, west, None, 1), (true, east, None, 0), (true, west, Some(Crs::Epsg(3413)), 1)];
    for (left, lons, held, said) in cases {
        f.points = Dataset::new("pts", rustgis_data::GeometryType::Polygon, vec![]);
        let ring = lons.iter().map(|x| Coord::new(*x, 80.0)).collect();
        f.points.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        f.points.polygon_on_left = left;
        if let Some(crs) = held {
            f.points.hold_in(crs).unwrap();
        }
        let job = prepare_with(&spec, &meta, &TakenNames(&f, &["PTS"]), &json!({"input":"pts;PTS"})).unwrap();
        let result = finish(&job, &mut [], &[], None);
        let sides: Vec<_> = result.losses.iter().filter(|m| m.code == LossCode::DroppedRingSide).collect();
        assert_eq!(sides.len(), said, "{lons:?} {held:?}: {sides:?}");
        assert!(sides.iter().all(|m| m.text.contains("of pts says") && m.text.contains("1 ring(s)")), "{sides:?}");
    }
}

/// The look for rings that lose their side stops at Cancel (#5280).
#[test]
fn counting_left_rings_stops_at_cancel() {
    struct Cancelled;
    impl rustgis_data::progress::Probe for Cancelled {
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
        fn cancelled(&self) -> bool {
            true
        }
    }
    let mut ds = Dataset::new("pts", rustgis_data::GeometryType::Polygon, vec![]);
    let ring = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    ds.polygon_on_left = true;
    let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(Cancelled)));
    let mut fields = InputFields::default();
    assert_eq!(fields.count_left_rings("pts", &ds, &[]), Err("pts: cancelled".into()));
    assert!(fields.left_rings.is_empty());
}

/// The look for rings that lose their side refuses a layer whose system can't be converted, and
/// counts apart a ring it can't check (#5990).
#[test]
fn counting_left_rings_names_a_system_it_cant_convert_and_unchecked_rings() {
    let cap: Vec<Coord> = [0.0, -90.0, 180.0, 90.0, 0.0].iter().map(|x| Coord::new(*x, 80.0)).collect();
    let mut odd = Dataset::new("odd", rustgis_data::GeometryType::Polygon, vec![]);
    odd.push(Some(Geometry::Polygon(vec![vec![cap.clone()]])), vec![]);
    odd.polygon_on_left = true;
    odd.held_in = Crs::Epsg(65535);
    let mut fields = InputFields::default();
    let err = fields.count_left_rings("odd", &odd, &[]).unwrap_err();
    assert!(err.contains("its system (EPSG:65535) can't be converted"), "{err}");
    assert!(fields.left_rings.is_empty() && fields.unchecked_rings.is_empty());
    // A place past 90° in a geographic system can't be given in longitude/latitude: the ring is
    // counted apart, and the note says the figure is at least what could be checked.
    let bad: Vec<Coord> = [(10.0, 10.0), (1000.0, 10.0), (1000.0, 1000.0), (10.0, 10.0)].iter().map(|(x, y)| Coord::new(*x, *y)).collect();
    let mut ds = Dataset::new("caps", rustgis_data::GeometryType::Polygon, vec![]);
    ds.push(Some(Geometry::Polygon(vec![vec![cap, bad.clone()]])), vec![]);
    ds.polygon_on_left = true;
    ds.held_in = Crs::Epsg(4269);
    fields.count_left_rings("caps", &ds, &[]).unwrap();
    assert_eq!(fields.left_rings, vec![("caps".to_string(), 1)]);
    assert_eq!(fields.unchecked_rings, vec![("caps".to_string(), 1)]);
    let note = fields.ring_side_note("Buffer").unwrap();
    assert!(note.loss == Some(LossCode::DroppedRingSide), "{note:?}");
    assert!(note.text.contains("at least 1 ring(s)") && note.text.contains("1 ring(s) of caps couldn't be checked"), "{}", note.text);
    // No ring of a layer could be checked: the note says the side is unknown and carries the code
    // too.
    let mut only = Dataset::new("loose", rustgis_data::GeometryType::Polygon, vec![]);
    only.push(Some(Geometry::Polygon(vec![vec![bad]])), vec![]);
    only.polygon_on_left = true;
    only.held_in = Crs::Epsg(4269);
    let mut fields = InputFields::default();
    fields.count_left_rings("loose", &only, &[]).unwrap();
    assert!(fields.left_rings.is_empty());
    assert_eq!(fields.unchecked_rings, vec![("loose".to_string(), 1)]);
    let note = fields.ring_side_note("Buffer").unwrap();
    assert!(note.loss == Some(LossCode::DroppedRingSide), "{note:?}");
    assert!(note.text.contains("the rings of loose couldn't be checked") && note.text.contains("unknown"), "{}", note.text);
    // A layer with no rings in an unconvertible system has nothing to check and does not fail.
    let mut empty = Dataset::new("empty", rustgis_data::GeometryType::Polygon, vec![]);
    empty.push(None, vec![]);
    empty.push(Some(Geometry::Polygon(vec![])), vec![]);
    empty.polygon_on_left = true;
    empty.held_in = Crs::Epsg(65535);
    let mut fields = InputFields::default();
    fields.count_left_rings("empty", &empty, &[]).unwrap();
    assert!(fields.ring_side_note("Buffer").is_none());
}

/// The browser's path, with no runner: prepare a run, then finish it from files a runner
/// would have written.
#[test]
fn prepare_and_finish_without_a_runner() {
    let f = Fixture::new();
    let manifest = json!({
        "id": "test_buffer", "display_name": "Test Buffer", "category": "Vector", "summary": "",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input", "cardinality": "single"}},
            {"name": "others", "io_role": "input", "data_kind": "raster", "required": false, "schema": {"kind": "input", "cardinality": "multiple"}},
            {"name": "distance", "data_kind": "number", "required": true, "schema": {"kind": "scalar"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    // No `taxonomy` (an older runner): the coarse category. With one: category › subcategory.
    assert_eq!(spec.toolbox, "GeoLibre › Vector");
    let placed = json!({"id": "slope", "taxonomy": {"category": "Terrain", "subcategory": "Derivatives"}});
    assert_eq!(toolbox_of(&placed, "Raster"), "GeoLibre › Terrain › Derivatives");
    assert_eq!(toolbox_of(&json!({"taxonomy": {"category": " ", "subcategory": 3}}), "Raster"), "GeoLibre › Raster");
    let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "pts", "others": "dem;dem", "distance": "250"})).unwrap();
    let job = prepare_with(&spec, &meta, &f, &params).unwrap();
    // Inputs are staged as numbered files, even the same layer twice.
    let names: Vec<&str> = job.files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["in0-pts.geojson", "in1-dem.tif", "in2-dem.tif"]);
    // The working CRS is the raster's (UTM 17N): the GeoJSON says so.
    assert!(String::from_utf8_lossy(&job.files[0].1).contains("EPSG::32617"));
    assert_eq!(
        job.argv("/work"),
        [
            "--input=/work/in0-pts.geojson",
            "--others=/work/in1-dem.tif;/work/in2-dem.tif",
            "--distance=250",
            "--output=/work/output.parquet"
        ]
    );
    // Whole numbers go as integers (the form sends numbers as floats).
    assert_eq!(option_value(&json!(3.0), Data::Number), json!(3));
    assert_eq!(option_value(&json!("2.5"), Data::Number), json!(2.5));
    assert!(job.argv("C:\\scratch").iter().any(|a| a == "--output=C:\\scratch\\output.parquet"), "Windows folders");
    // A scan has no coordinates to hand a tool: refused before anything is staged.
    let scan = rustgis_analysis::resolve_params(&spec, &json!({"input": "pts", "others": "scan", "distance": "250"})).unwrap();
    let e = prepare_with(&spec, &meta, &f, &scan).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MissingGeoreferencing));
    assert!(e.contains("The raster 'dem' has no map location."), "{e}");
    assert!(e.contains("scan: dem has no coordinates"), "{e}");
    assert!(e.contains("no coordinates"), "{e}");

    // Finish from what a runner returns: the output in UTM (GeoJSON text, which a `.parquet` output
    // is read as too), and a JSON results line.
    let utm = Crs::from_epsg(32617).unwrap().transformer().unwrap();
    let c = utm.from_lonlat(f.points.extent().center()).unwrap();
    let out = format!(
        r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"id":1}},"geometry":{{"type":"Point","coordinates":[{},{}]}}}}]}}"#,
        c.x, c.y
    );
    let lines = vec!["working…".to_string(), r#"{"output":"/work/output.parquet","log":"/work/my_output.geojson","count":1}"#.to_string()];
    let r = finish(&job, &mut [("output.parquet".into(), out.clone().into_bytes())], &lines, None);
    let Output::Layers(layers) = r.output else { panic!("layers") };
    let Some(OutputLayer::Vector(ds)) = layers.first() else { panic!("a vector: {layers:?}") };
    assert_eq!(ds.name, "Test Buffer");
    // Held in the working system, its numbers as the runner wrote them.
    assert_eq!(ds.coord_crs(), Crs::Epsg(32617));
    assert_eq!(ds.features[0].geometry, Some(Geometry::Point(c)));
    let p = ds.in_lonlat().unwrap().extent().center();
    let want = f.points.extent().center();
    assert!((p.x - want.x).abs() < 1e-6 && (p.y - want.y).abs() < 1e-6, "at the input's place: {p:?}");
    // An output that names its system (the legacy GeoJSON `crs` member) is held in it as read,
    // not converted a second time.
    let named = out.replacen(
        r#"{"type":"FeatureCollection","#,
        r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::32617"}},"#,
        1,
    );
    let again = finish(&job, &mut [("output.parquet".into(), named.into_bytes())], &[], None);
    let Output::Layers(layers) = again.output else { panic!("layers") };
    let Some(OutputLayer::Vector(ds)) = layers.first() else { panic!("a vector: {layers:?}") };
    assert_eq!(ds.coord_crs(), Crs::Epsg(32617));
    assert_eq!(ds.features[0].geometry, Some(Geometry::Point(c)));
    assert!(r.messages.contains(&"working…".to_string()));
    assert!(r.messages.iter().any(|m| m == "Count: 1"), "results, without the output path: {:?}", r.messages);
    assert!(!r.messages.iter().any(|m| m.contains("/work/output.parquet")), "the output came back as a layer");
    assert!(r.messages.iter().any(|m| m.contains("my_output.geojson")), "another file isn't mistaken for it");
    // No files back: a message, not a crash.
    let empty = finish(&job, &mut [], &[], None);
    assert!(matches!(empty.output, Output::Layers(ref l) if l.is_empty()) && !empty.messages.is_empty());
}

/// A 2 × 2 GeoTIFF of one `UInt32` band (UTM 23S, 2 m pixels) holding `px`, as GeoLibre's colour
/// tools write a packed composite: with GDAL's no-data tag when `nodata` is given, and turned by a
/// transformation matrix when `rotated`.
fn u32_tiff(px: [u32; 4], nodata: Option<&str>, rotated: bool) -> Vec<u8> {
    use tiff::encoder::{TiffEncoder, colortype};
    use tiff::tags::Tag;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut enc = TiffEncoder::new(&mut out).unwrap();
    let mut img = enc.new_image::<colortype::Gray32>(2, 2).unwrap();
    if rotated {
        let m = [2.0, 0.5, 0.0, 700_000.0, 0.5, -2.0, 0.0, 7_700_000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        img.encoder().write_tag(Tag::Unknown(34264), &m[..]).unwrap();
    } else {
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[2.0, 2.0, 0.0][..]).unwrap();
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0, 0.0, 0.0, 700_000.0, 7_700_000.0, 0.0][..]).unwrap();
    }
    img.encoder().write_tag(Tag::GeoKeyDirectoryTag, &[1u16, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, 32723][..]).unwrap();
    if let Some(d) = nodata {
        img.encoder().write_tag(Tag::Unknown(42113), d).unwrap();
    }
    img.write_data(&px).unwrap();
    out.into_inner()
}

/// PCA and Inverse PCA write numbered rasters beside the output path they are given. Every one
/// comes back as a distinctly named layer, in numeric rather than directory order (#5339).
#[test]
fn pca_numbered_rasters_all_come_back_in_numeric_order() {
    let run = |tool: &str, kind: &str, returned: &[(u32, u32)]| {
        let job = Job {
            tool: tool.into(),
            name: "PCA".into(),
            files: Vec::new(),
            args: Vec::new(),
            outputs: vec![("output.tif".into(), "Reduced".into())],
            crs: Crs::from_epsg(32723).unwrap(),
            own: None,
            first: None,
            notes: Vec::new(),
            tables: Vec::new(),
            staging: None,
        };
        let mut files = returned
            .iter()
            .map(|(number, value)| (format!("output_{kind}{number}.tif"), u32_tiff([*value; 4], None, false)))
            .collect::<Vec<_>>();
        let result = finish(&job, &mut files, &[], None);
        let Output::Layers(layers) = result.output else { panic!("layers") };
        let values = layers
            .iter()
            .map(|layer| {
                let OutputLayer::Raster { name, file_name, bytes } = layer else { panic!("a raster: {layer:?}") };
                let raster = rustgis_data::raster::read_bytes(file_name, bytes).unwrap();
                (name.clone(), raster.bands[0].data[0])
            })
            .collect::<Vec<_>>();
        assert!(result.messages.is_empty() && result.losses.is_empty(), "{:?} {:?}", result.messages, result.losses);
        values
    };

    assert_eq!(
        run("principal_component_analysis", "comp", &[(10, 110), (2, 102), (1, 101)]),
        [("Reduced comp1".into(), 101.0), ("Reduced comp2".into(), 102.0), ("Reduced comp10".into(), 110.0)]
    );
    assert_eq!(run("inverse_pca", "img", &[(2, 202), (1, 201)]), [("Reduced img1".into(), 201.0), ("Reduced img2".into(), 202.0)]);

    let long_base = "x".repeat(MAX_OUTPUT_NAME);
    let mut files = vec![("output_comp10.tif".into(), u32_tiff([110; 4], None, false))];
    let job = Job {
        tool: "principal_component_analysis".into(),
        name: "PCA".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.tif".into(), long_base)],
        crs: Crs::from_epsg(32723).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let result = finish(&job, &mut files, &[], None);
    let Output::Layers(layers) = result.output else { panic!("layers") };
    let OutputLayer::Raster { name, .. } = &layers[0] else { panic!("a raster") };
    assert_eq!(name.chars().count(), MAX_OUTPUT_NAME);
    assert!(name.ends_with(" comp10"));
    assert!(result.losses.is_empty(), "{:?}", result.losses);
    assert!(
        result.messages.iter().any(|m| m.contains("1 numbered output name was cut to fit within 200 characters")),
        "{:?}",
        result.messages
    );

    let huge_digits_1 = format!("{}1", "9".repeat(MAX_OUTPUT_NAME));
    let huge_digits_2 = format!("{}2", "9".repeat(MAX_OUTPUT_NAME));
    let mut files = vec![
        (format!("output_comp{huge_digits_1}.tif"), u32_tiff([110; 4], None, false)),
        (format!("output_comp{huge_digits_2}.tif"), u32_tiff([111; 4], None, false)),
    ];
    let result = finish(&job, &mut files, &[], None);
    let Output::Layers(layers) = result.output else { panic!("layers") };
    assert_eq!(layers.len(), 2);
    let OutputLayer::Raster { name: name1, .. } = &layers[0] else { panic!("a raster") };
    let OutputLayer::Raster { name: name2, .. } = &layers[1] else { panic!("a raster") };
    assert_eq!(name1.chars().count(), MAX_OUTPUT_NAME);
    assert_eq!(name2.chars().count(), MAX_OUTPUT_NAME);
    assert_ne!(name1, name2);
    assert!(
        result.messages.iter().any(|m| m.contains("2 numbered output names were cut to fit within 200 characters")),
        "{:?}",
        result.messages
    );

    // Oversized numbers that differ only in their discarded leading digit still get distinct names.
    let shared_tail_1 = format!("1{}", "0".repeat(MAX_OUTPUT_NAME));
    let shared_tail_2 = format!("2{}", "0".repeat(MAX_OUTPUT_NAME));
    let mut files = vec![
        (format!("output_comp{shared_tail_1}.tif"), u32_tiff([112; 4], None, false)),
        (format!("output_comp{shared_tail_2}.tif"), u32_tiff([113; 4], None, false)),
    ];
    let result = finish(&job, &mut files, &[], None);
    let Output::Layers(layers) = result.output else { panic!("layers") };
    assert_eq!(layers.len(), 2);
    let OutputLayer::Raster { name: name1, .. } = &layers[0] else { panic!("a raster") };
    let OutputLayer::Raster { name: name2, .. } = &layers[1] else { panic!("a raster") };
    assert_eq!(name1.chars().count(), MAX_OUTPUT_NAME);
    assert_eq!(name2.chars().count(), MAX_OUTPUT_NAME);
    assert_ne!(name1, name2);
    assert!(name2.ends_with(" 2"), "{name2}");
    assert!(
        result.messages.iter().any(|m| m.contains("2 numbered output names were cut to fit within 200 characters")),
        "{:?}",
        result.messages
    );
}

/// Principal Component Analysis or its inverse, as the runner's manifest declares them: wbcore
/// guesses `pca_report` a JSON file input from the word "JSON" in its description.
fn pca_manifest(id: &str) -> Value {
    let mut params = vec![
        json!({"name": "inputs", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"cardinality": "multiple"}}),
        json!({"name": "output", "io_role": "output", "data_kind": "raster", "schema": {"kind": "output"}}),
    ];
    if id == "inverse_pca" {
        params.push(json!({"name": "pca_report", "io_role": "input", "data_kind": "json", "required": true,
            "description": "JSON report string from PCA.",
            "schema": {"kind": "input", "mode": "existing", "dataset": {"kind": "json"}, "cardinality": "single"}}));
    }
    let name = if id == "inverse_pca" { "Inverse PCA" } else { "Principal Component Analysis" };
    json!({"id": id, "display_name": name, "category": "Raster", "params": params})
}

/// A three-band report whose matrices are not symmetric, so a transposed table shows.
fn three_band_report() -> Value {
    json!({
        "num_images": 3, "num_components": 2, "standardized": false,
        "eigenvalues": [3.0, 2.0, 1.0],
        "explained_variances": [50.0, 33.25, 16.75],
        "cumulative_variances": [50.0, 83.25, 100.0],
        "eigenvectors": [[0.6, 0.8, 0.0], [-0.8, 0.6, 0.0], [0.0, 0.0, 1.0]],
        "factor_loadings": [[1.0, 2.0, 3.0], [4.0, 5.0, 6.0], [7.0, 8.0, 9.0]],
    })
}

/// A finished PCA run named `PC` whose runner printed `report`.
fn finish_pca(inputs: &dyn Inputs, report: &str) -> ToolResult {
    let (spec, meta) = spec_of(&pca_manifest("principal_component_analysis")).unwrap();
    let job = prepare_with(&spec, &meta, inputs, &json!({"inputs": "dem;dem;dem", "output": "PC"})).unwrap();
    let line = json!({"report": report}).to_string();
    finish(&job, &mut [], &[line], None)
}

fn tables(result: &ToolResult) -> Vec<&Dataset> {
    let Output::Layers(layers) = &result.output else { panic!("layers") };
    layers.iter().filter_map(|l| if let OutputLayer::Table(t) = l { Some(t) } else { None }).collect()
}

/// The fixture's rasters and one standalone table, its first row selected.
struct WithTable<'a>(&'a Fixture, &'a Dataset);

impl Inputs for WithTable<'_> {
    fn dataset(&self, layer: &str) -> Option<&Dataset> {
        (layer == self.1.name).then_some(self.1)
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[0]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        self.0.raster(layer)
    }
}

/// PCA's report comes back as a table, which Inverse PCA's `pca_report` takes by name (#5394):
/// as a message it was replaced by diagnostics redaction, so nothing could be given to it.
#[test]
fn pca_report_comes_back_as_a_table_inverse_pca_reads() {
    let f = Fixture::new();
    let result = finish_pca(&f, &three_band_report().to_string());
    let made = tables(&result);
    assert_eq!(made.len(), 1, "one table: {:?}", result.messages);
    let table = made[0];
    assert_eq!(table.name, "PC report");
    assert_eq!(
        table.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
        [
            "component",
            "eigenvalue",
            "explained_variance_percent",
            "cumulative_variance_percent",
            "eigenvector_band1",
            "eigenvector_band2",
            "eigenvector_band3",
            "loading_band1",
            "loading_band2",
            "loading_band3",
        ]
    );
    let rows: Vec<Vec<f64>> =
        (0..table.features.len()).map(|r| (0..table.fields.len()).map(|c| table.value(r, c).as_f64().unwrap()).collect()).collect();
    assert_eq!(
        rows,
        [
            [1.0, 3.0, 50.0, 50.0, 0.6, 0.8, 0.0, 1.0, 4.0, 7.0],
            [2.0, 2.0, 33.25, 83.25, -0.8, 0.6, 0.0, 2.0, 5.0, 8.0],
            [3.0, 1.0, 16.75, 100.0, 0.0, 0.0, 1.0, 3.0, 6.0, 9.0],
        ]
    );
    let said = "Principal Component Analysis: the report is in the table 'PC report'. To reverse the components, give Inverse PCA that name in 'pca_report'";
    assert_eq!(result.messages, [said]);
    assert_eq!(rustgis_data::diagnostics::redact(said), said);
    assert!(result.losses.is_empty(), "{:?}", result.losses);

    // A second run doesn't take the first report's place.
    let again = finish_pca(&WithTable(&f, table), &three_band_report().to_string());
    assert_eq!(tables(&again)[0].name, "PC report 2");
    assert!(again.messages.iter().any(|m| m.contains("'PC report' is now 'PC report 2'")), "{:?}", again.messages);

    let (spec, meta) = spec_of(&pca_manifest("inverse_pca")).unwrap();
    let param = spec.params.iter().find(|p| p.name == "pca_report").unwrap();
    assert_eq!(param.kind, ParamKind::Text, "text the runner parses, not a file or layer to stage");
    let help = param.help;
    assert_eq!(help, "JSON report string from PCA. Or the name of the report table Principal Component Analysis added.");
    let inverse = |table: &Dataset, report: &str| {
        prepare_with(&spec, &meta, &WithTable(&f, table), &json!({"inputs": "dem;dem;dem", "pca_report": report}))
    };
    let passed = |report: &str| {
        let args = inverse(table, report).unwrap().argv("/work");
        args.iter().find_map(|a| a.strip_prefix("--pca_report=")).unwrap().to_string()
    };
    // Every row is read, whatever is selected.
    let from_table: Value = serde_json::from_str(&passed("PC report")).unwrap();
    assert_eq!(from_table, json!({"eigenvectors": three_band_report()["eigenvectors"]}));
    let text = r#" {"eigenvectors": [[1, 0], [0, 1]]}"#;
    assert_eq!(passed(text), text);

    assert_eq!(
        inverse(table, "PC repot").unwrap_err(),
        "Inverse PCA: there is no table named 'PC repot': give the report table Principal Component Analysis added, or its JSON report"
    );
    assert_eq!(inverse(&f.points, "pts").unwrap_err(), "Inverse PCA: 'pts' isn't a PCA report table: it has no 'eigenvector_band1' column");
    let edited = |order: &[usize]| {
        let mut edited = Dataset::new("edited", rustgis_data::GeometryType::None, table.fields.clone());
        for &r in order {
            edited.push(None, rows[r].iter().map(|&v| rustgis_data::Value::Float(v)).collect());
        }
        inverse(&edited, "edited").unwrap_err()
    };
    assert_eq!(
        edited(&[0, 1]),
        "Inverse PCA: 'edited' isn't a whole PCA report table: it needs one row for each of its 3 eigenvector columns"
    );
    assert_eq!(
        edited(&[0, 2, 1]),
        "Inverse PCA: 'edited' isn't a whole PCA report table: row 2 needs component 2 and a number in every eigenvector column"
    );
}

/// A report that can't be made into a table is said as a loss and kept as the message it was, and
/// a value the tool wrote as NaN (null in the report) is counted.
#[test]
fn a_pca_report_that_makes_no_table_or_loses_values_is_said() {
    let f = Fixture::new();
    let mut ragged = three_band_report();
    ragged["eigenvectors"] = json!([[0.6, 0.8, 0.0], [-0.8, 0.6], [0.0, 0.0, 1.0]]);
    let mut short = three_band_report();
    short["cumulative_variances"] = json!([50.0]);
    let too_wide = json!({"eigenvalues": vec![1.0; 513]});
    let mut unlisted = three_band_report();
    unlisted["eigenvalues"] = json!("3, 2, 1");
    for (report, why) in [
        (ragged.to_string(), "the report's 'eigenvectors' doesn't match its 3 bands"),
        (short.to_string(), "the report's 'cumulative_variances' doesn't match its 3 bands"),
        (too_wide.to_string(), "the report has 513 bands, and a table is made for 1 to 512"),
        ("not a report".to_string(), "the report isn't a JSON object"),
        (json!({"eigenvectors": []}).to_string(), "the report has no 'eigenvalues' list"),
        (unlisted.to_string(), "the report has no 'eigenvalues' list"),
    ] {
        let result = finish_pca(&f, &report);
        assert!(tables(&result).is_empty(), "{why}");
        let losses: Vec<_> = result.losses.iter().map(|l| (l.code, l.text.as_str())).collect();
        let said = format!("Principal Component Analysis: no report table was made for Inverse PCA: {why}");
        assert_eq!(losses, [(LossCode::DroppedValue, said.as_str())]);
        assert!(result.messages.iter().any(|m| m.starts_with("Report: ")), "{:?}", result.messages);
    }

    let mut nan = three_band_report();
    nan["eigenvalues"] = json!([3.0, null, 1.0]);
    let result = finish_pca(&f, &nan.to_string());
    assert!(tables(&result)[0].value(1, 1).is_null());
    let losses: Vec<_> = result.losses.iter().map(|l| (l.code, l.text.as_str())).collect();
    assert_eq!(
        losses,
        [(LossCode::DroppedValue, "PC report: 1 value the tool wrote as NaN or infinite in a column of numbers, read as empty")]
    );
}

/// A report table is found under a name that starts like JSON, one with a gap in its eigenvector
/// columns is refused, and a report Inverse PCA can't take is not offered to it (#5394).
#[test]
fn a_pca_report_table_is_read_whole_or_not_offered() {
    let f = Fixture::new();
    let result = finish_pca(&f, &three_band_report().to_string());
    let table = tables(&result)[0];
    let (spec, meta) = spec_of(&pca_manifest("inverse_pca")).unwrap();
    let inverse =
        |table: &Dataset| prepare_with(&spec, &meta, &WithTable(&f, table), &json!({"inputs": "dem;dem;dem", "pca_report": table.name}));

    let mut braced = table.clone();
    braced.name = "{PC} report".into();
    let args = inverse(&braced).unwrap().argv("/work");
    let passed = args.iter().find_map(|a| a.strip_prefix("--pca_report=")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(passed).unwrap(), json!({"eigenvectors": three_band_report()["eigenvectors"]}));

    // A report's JSON is never looked up, even where a table is named the same.
    let text = r#"{"eigenvectors": [[1]]}"#;
    let mut named_as_json = table.clone();
    named_as_json.name = text.into();
    let args = inverse(&named_as_json).unwrap().argv("/work");
    assert_eq!(args.iter().find_map(|a| a.strip_prefix("--pca_report=")), Some(text));

    // Without `eigenvector_band2`, one row would read as a whole report of one band.
    let kept: Vec<usize> = (0..table.fields.len()).filter(|&c| table.fields[c].name != "eigenvector_band2").collect();
    let mut gapped = Dataset::new("gapped", rustgis_data::GeometryType::None, kept.iter().map(|&c| table.fields[c].clone()).collect());
    gapped.push(None, kept.iter().map(|&c| rustgis_data::Value::Float(table.value(0, c).as_f64().unwrap())).collect());
    assert_eq!(inverse(&gapped).unwrap_err(), "Inverse PCA: 'gapped' isn't a whole PCA report table: its eigenvector columns skip a band");

    let mut nan = three_band_report();
    nan["eigenvectors"][1][2] = Value::Null;
    let result = finish_pca(&f, &nan.to_string());
    assert_eq!(tables(&result).len(), 1);
    assert_eq!(
        result.messages,
        [
            "Principal Component Analysis: the report is in the table 'PC report'. Inverse PCA can't use it: some of its eigenvector values are empty"
        ]
    );

    // A report already structured as a JSON object (not a JSON-encoded string) is also made into a table.
    let (pca_spec, pca_meta) = spec_of(&pca_manifest("principal_component_analysis")).unwrap();
    let pca_job = prepare_with(&pca_spec, &pca_meta, &f, &json!({"inputs": "dem;dem;dem", "output": "PC"})).unwrap();
    let object_line = json!({"report": three_band_report()}).to_string();
    let object_result = finish(&pca_job, &mut [], &[object_line], None);
    assert_eq!(tables(&object_result).len(), 1);
    assert_eq!(tables(&object_result)[0].features.len(), 3);

    // Oversized reports (both from a wide 200-band table and pasted JSON text) are refused before
    // native spawn, and PCA completion notes the size limit instead of offering Inverse PCA.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let wide_n = 200;
        let mut wide_fields = vec![rustgis_data::Field::new("component", rustgis_data::FieldType::Integer)];
        wide_fields
            .extend((1..=wide_n).map(|b| rustgis_data::Field::new(format!("{EIGENVECTOR_COLUMN}{b}"), rustgis_data::FieldType::Double)));
        let mut wide = Dataset::new("wide", rustgis_data::GeometryType::None, wide_fields);
        for r in 0..wide_n {
            let mut row = Vec::with_capacity(wide_n + 1);
            row.push(rustgis_data::Value::Int(r as i64 + 1));
            row.extend((0..wide_n).map(|c| rustgis_data::Value::Float(if r == c { 1.0 } else { 0.123456789 })));
            wide.push(None, row);
        }
        let table_err = inverse(&wide).unwrap_err();
        assert!(
            table_err.contains(&format!("past the {MAX_PCA_REPORT_ARG}-byte argument limit")),
            "expected arg-limit refusal for 200-band table, got: {table_err}"
        );
        let oversized_json = format!(r#"{{"eigenvectors":[[{}]]}}"#, "0.1,".repeat(MAX_PCA_REPORT_ARG / 4 + 10) + "0.1");
        let json_err = prepare_with(&spec, &meta, &f, &json!({"inputs": "dem;dem;dem", "pca_report": oversized_json})).unwrap_err();
        assert!(
            json_err.contains(&format!("past the {MAX_PCA_REPORT_ARG}-byte argument limit")),
            "expected arg-limit refusal for oversized JSON report, got: {json_err}"
        );

        let wide_vec: Vec<f64> = (0..wide_n).map(|_| 0.123456789).collect();
        let wide_mat: Vec<Vec<f64>> = (0..wide_n).map(|_| wide_vec.clone()).collect();
        let wide_report = json!({
            "eigenvalues": vec![1.0; wide_n],
            "explained_variances": vec![0.5; wide_n],
            "cumulative_variances": vec![100.0; wide_n],
            "eigenvectors": wide_mat,
            "factor_loadings": wide_mat,
        });
        let wide_result = finish_pca(&f, &wide_report.to_string());
        assert_eq!(tables(&wide_result).len(), 1);
        assert!(
            wide_result.messages.iter().any(|m| {
                m.contains("Inverse PCA can't use it: its eigenvectors are")
                    && m.contains(&format!("past the {MAX_PCA_REPORT_ARG}-byte argument limit"))
            }),
            "expected size-limit warning in PCA completion message, got: {:?}",
            wide_result.messages
        );
    }
}

/// Panchromatic Sharpening's default output, one `UInt32` band of packed colour `0xAABBGGRR`,
/// comes back as red, green, blue and alpha byte bands, exact: held as one band of 32-bit floats,
/// its red byte was lost and it drew grey (#2594). A band of IDs or counts stays as written.
#[test]
fn packed_colour_outputs_come_back_as_rgb_bands() {
    let job = Job {
        tool: "panchromatic_sharpening".into(),
        name: "Panchromatic Sharpening".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.tif".into(), "Sharpened".into())],
        crs: Crs::from_epsg(32723).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let returned = |tiff: &[u8]| {
        let r = finish(&job, &mut [("output.tif".into(), tiff.to_vec())], &[], None);
        let Output::Layers(mut layers) = r.output else { panic!("layers") };
        let Some(OutputLayer::Raster { bytes, file_name, .. }) = layers.pop() else { panic!("a raster: {layers:?}") };
        (bytes, file_name, r.messages)
    };
    let (bytes, file_name, messages) = returned(&u32_tiff([0xFF0A_141E, 0xFF00_0001, 0, 0xFFFF_FFFF], None, false));
    let rgba = rustgis_data::raster::read_bytes(&file_name, &bytes).unwrap();
    assert_eq!((rgba.band_count(), rgba.data_type.as_str(), &rgba.color), (4, "UInt8", &ColorHint::Rgb { alpha: true }));
    let px = |i: usize| rgba.bands.iter().map(|b| b.data[i]).collect::<Vec<f32>>();
    assert_eq!(px(0), [30.0, 20.0, 10.0, 255.0], "red is 0x1E, not 0");
    assert_eq!(px(1), [1.0, 0.0, 0.0, 255.0]);
    assert_eq!(px(2), [0.0; 4], "alpha 0 is see-through");
    assert_eq!(px(3), [255.0; 4]);
    assert_eq!((rgba.crs, rgba.transform.origin_x, rgba.transform.pixel_width), (Crs::Epsg(32723), 700_000.0, 2.0));
    assert!(messages.iter().any(|m| m.starts_with("Sharpened: its one band of packed colours") && m.contains("split")), "{messages:?}");
    // IDs under 2^24 (alpha 0 everywhere), and values whose top byte is neither 0 nor 255, aren't
    // colours: kept as written, and nothing is said. 0xFEFFFFFF reads as 0xFF000000 in `f32`.
    for ids in [[1, 2, 3, 0x00FF_FFFF], [0xFF00_0000, 0x8000_0000, 1, 2], [0xFF00_0000, 0xFEFF_FFFF, 1, 2]] {
        let tiff = u32_tiff(ids, None, false);
        let (bytes, _, messages) = returned(&tiff);
        assert_eq!(bytes, tiff, "{ids:x?}");
        assert!(messages.is_empty(), "{messages:?}");
    }
    // The no-data value, compared exactly, is see-through; 0xFFFFFFFE, which reads as the same
    // `f32` as the no-data 0xFFFFFFFF, is an opaque colour. A band of no-data alone isn't colour.
    let (bytes, file_name, _) = returned(&u32_tiff([0xFFFF_FFFE, 0xFFFF_FFFF, 0, 0], Some("4294967295"), false));
    let rgba = rustgis_data::raster::read_bytes(&file_name, &bytes).unwrap();
    let px = |i: usize| rgba.bands.iter().map(|b| b.data[i]).collect::<Vec<f32>>();
    assert_eq!((rgba.band_count(), px(0), px(1)[3]), (4, vec![254.0, 255.0, 255.0, 255.0], 0.0));
    let blank = u32_tiff([0xFFFF_FFFF; 4], Some("4294967295"), false);
    assert_eq!(returned(&blank).0, blank);
    // A rotated file is read resampled north up, so its packed pixels aren't split onto that
    // grid: kept as written, and said.
    let turned = u32_tiff([0xFF0A_141E; 4], None, true);
    let (bytes, _, messages) = returned(&turned);
    assert_eq!(bytes, turned);
    assert!(messages.iter().any(|m| m.contains("couldn't be split") && m.contains("rotated or skewed")), "{messages:?}");
    // A rotated band of IDs whose no-data value (2^32 as read) is past every colour isn't colour:
    // kept as written, and no loss of a red byte is said.
    let ids = u32_tiff([1, 2, 3, 0xFFFF_FFFF], Some("4294967295"), true);
    let (bytes, _, messages) = returned(&ids);
    assert_eq!(bytes, ids);
    assert!(messages.iter().all(|m| !m.contains("couldn't be split")), "{messages:?}");
    // A file with no GeoTIFF tags has only a stand-in place: never written out as coordinates.
    let tagless = {
        let mut out = std::io::Cursor::new(Vec::new());
        let mut enc = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
        enc.write_image::<tiff::encoder::colortype::Gray32>(2, 2, &[0xFF0A_141E; 4]).unwrap();
        out.into_inner()
    };
    let (bytes, _, messages) = returned(&tagless);
    assert_eq!(bytes, tagless, "kept as written");
    assert!(messages.iter().any(|m| m.contains("couldn't be split") && m.contains("no coordinates")), "{messages:?}");
}

/// Options left at the manifest's defaults aren't passed, so the runner uses its own defaults as
/// when it runs alone (#237: an explicit `flat_increment` of 0.0001 stopped flow on flats).
#[test]
fn defaults_are_left_to_the_runner() {
    let f = Fixture::new();
    let manifest = json!({
        "id": "fill_depressions", "display_name": "Fill Depressions", "category": "Raster", "summary": "",
        "defaults": {"fix_flats": true, "flat_increment": 0.0001, "flat_resolution": "garbrecht_martz", "max_depth": null, "z": 2},
        "params": [
            {"name": "dem", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
            {"name": "fix_flats", "data_kind": "bool", "required": false, "schema": {"kind": "bool"}},
            {"name": "flat_increment", "data_kind": "number", "required": false, "schema": {"kind": "scalar"}},
            {"name": "flat_resolution", "data_kind": "string", "required": false,
             "schema": {"kind": "enum", "options": [{"value": "garbrecht_martz"}, {"value": "natural"}]}},
            {"name": "max_depth", "data_kind": "number", "required": false, "schema": {"kind": "scalar"}},
            {"name": "z", "data_kind": "number", "required": true, "schema": {"kind": "scalar"}},
            {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    // The form fills in the defaults (as text, as it sends them): none of the optional ones go.
    let params =
        rustgis_analysis::resolve_params(&spec, &json!({"dem": "embedded", "fix_flats": "true", "flat_increment": "0.0001"})).unwrap();
    let job = prepare_with(&spec, &meta, &f, &params).unwrap();
    assert_eq!(job.argv("/work"), ["--dem=/work/in0-embedded.tif", "--z=2", "--output=/work/output.tif"]);
    // Changed values go, a required one always does.
    let params = rustgis_analysis::resolve_params(
        &spec,
        &json!({"dem": "embedded", "fix_flats": false, "flat_increment": 0.001, "flat_resolution": "natural", "max_depth": 5}),
    )
    .unwrap();
    let job = prepare_with(&spec, &meta, &f, &params).unwrap();
    assert_eq!(
        job.argv("/work"),
        [
            "--dem=/work/in0-embedded.tif",
            "--fix_flats=false",
            "--flat_increment=0.001",
            "--flat_resolution=natural",
            "--max_depth=5",
            "--z=2",
            "--output=/work/output.tif"
        ]
    );
}

/// A default that isn't text, on a field the form shows as text, comes back as its JSON text and
/// is still the default (#1517: `topo_render`'s list went to the runner, which refused it).
#[test]
fn a_default_sent_back_as_text_is_left_to_the_runner() {
    let f = Fixture::new();
    let manifest = json!({
        "id": "render", "display_name": "Render", "category": "Terrain", "summary": "",
        "defaults": {"colour": [255, 255, 255, 255], "reverse": false, "ambient": 0.2, "palette": "[soft]"},
        "params": [
            {"name": "dem", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
            {"name": "colour", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "reverse", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "ambient", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "palette", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "output", "io_role": "output", "data_kind": "raster", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    let argv = |params: Value| {
        let params = rustgis_analysis::resolve_params(&spec, &params).unwrap();
        prepare_with(&spec, &meta, &f, &params).unwrap().argv("/work")
    };
    let bare = ["--dem=/work/in0-embedded.tif", "--output=/work/output.tif"];
    // The form's text, the same list spaced out, and the JSON a script or the MCP gives.
    let text = json!({"dem": "embedded", "colour": "[255,255,255,255]", "reverse": "false", "ambient": "0.2", "palette": "[soft]"});
    assert_eq!(argv(text), bare);
    assert_eq!(argv(json!({"dem": "embedded", "colour": "[255, 255, 255, 255]"})), bare);
    assert_eq!(argv(json!({"dem": "embedded", "colour": [255, 255, 255, 255], "reverse": false, "ambient": 0.2})), bare);
    // Changed values go. Text is compared as text: quoted, it isn't the text default.
    let changed = json!({"dem": "embedded", "colour": "[0,0,0,255]", "reverse": "true", "ambient": "0.5", "palette": "\"[soft]\""});
    assert_eq!(
        argv(changed),
        [
            "--dem=/work/in0-embedded.tif",
            "--colour=[0,0,0,255]",
            "--reverse=true",
            "--ambient=0.5",
            "--palette=\"[soft]\"",
            "--output=/work/output.tif"
        ]
    );
}

/// A `.tif` output that holds JSON is read under another name, but what the reader says names the
/// file the tool wrote, not the renamed one the user never sees.
#[test]
fn a_json_read_from_a_tif_is_named_as_written() {
    let job = Job {
        tool: "longest_flowpath".into(),
        name: "Longest Flowpath".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.tif".into(), "Flowpaths".into())],
        crs: Crs::from_epsg(32632).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let city = br#"{"type":"CityJSON","version":"2.0","CityObjects":{},"vertices":[]}"#;
    let r = finish(&job, &mut [("output.tif".into(), city.to_vec())], &[], None);
    let said: Vec<&String> = r.messages.iter().chain(r.losses.iter().map(|l| &l.text)).collect();
    assert!(said.iter().any(|m| m.contains("output.tif") && m.contains("transform")), "{said:?}");
    assert!(said.iter().all(|m| !m.contains("output.json")), "{said:?}");
}

/// Longest Flowpath's manifest calls its output a raster, so it is asked for a `.tif`, and the
/// tool writes GeoJSON lines into it: they come back as a vector layer, not as a GeoTIFF that
/// fails to read (#2762). A real GeoTIFF named `.tif` is still read as one.
#[test]
fn a_vector_written_into_a_tif_comes_back_as_a_vector() {
    let job = Job {
        tool: "longest_flowpath".into(),
        name: "Longest Flowpath".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.tif".into(), "Flowpaths".into())],
        crs: Crs::from_epsg(32632).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    // As GeoLibre writes it, in longitude/latitude (here after a line break).
    let lines = "\n{\"type\":\"FeatureCollection\",\"features\":[{\"type\":\"Feature\",\"properties\":{\"BASIN\":1,\"LENGTH\":512.5},\"geometry\":{\"type\":\"LineString\",\"coordinates\":[[9.002,46.953],[9.002,46.952],[9.003,46.951]]}}]}";
    let r = finish(&job, &mut [("output.tif".into(), lines.as_bytes().to_vec())], &[], None);
    let Output::Layers(layers) = r.output else { panic!("layers") };
    let Some(OutputLayer::Vector(ds)) = layers.first() else { panic!("a vector: {layers:?} {:?}", r.messages) };
    assert_eq!((ds.name.as_str(), ds.features.len()), ("Flowpaths", 1));
    assert!(matches!(ds.features[0].geometry, Some(Geometry::Line(_))), "{:?}", ds.features[0].geometry);
    assert_eq!(ds.coord_crs(), Crs::LonLat, "not taken for the working system's numbers");
    assert!(r.messages.is_empty() && r.losses.is_empty(), "a clean output, no notices: {:?} {:?}", r.messages, r.losses);
    // With a byte-order mark, as some writers start a file.
    let marked = finish(&job, &mut [("output.tif".into(), [b"\xEF\xBB\xBF".as_slice(), lines.as_bytes()].concat())], &[], None);
    assert!(matches!(marked.output, Output::Layers(ref l) if matches!(l.first(), Some(OutputLayer::Vector(_)))), "{:?}", marked.messages);
    assert!(marked.messages.is_empty() && marked.losses.is_empty(), "a clean output, no notices: {:?}", marked.messages);
    // What the reader leaves out is said, with the layer it is about: a second feature, after the
    // first, whose geometry can't be read.
    let broken =
        lines.replace("}}]}", "}},{\"type\":\"Feature\",\"properties\":{},\"geometry\":{\"type\":\"LineString\",\"coordinates\":\"x\"}}]}");
    assert!(broken.ends_with("\"coordinates\":\"x\"}}]}") && broken.matches("\"Feature\"").count() == 2, "{broken}");
    let r = finish(&job, &mut [("output.tif".into(), broken.into_bytes())], &[], None);
    let said =
        r.messages.iter().chain(r.losses.iter().map(|l| &l.text)).any(|m| m.starts_with("Flowpaths: 1 features had unreadable geometry"));
    assert!(said, "{:?} {:?}", r.messages, r.losses);
    // A JSON report written into the `.tif` is shown as one, whole: a `<` in it isn't taken for a
    // tag, and one with a `type` of its own isn't taken for GeoJSON.
    for json in [r#"{"basins": 3, "rule": "length < 100", "longest": 512.5}"#, r#"{"type": "Report", "rule": "length < 100"}"#] {
        let report = finish(&job, &mut [("output.tif".into(), json.as_bytes().to_vec())], &[], None);
        assert!(matches!(report.output, Output::Layers(ref l) if l.is_empty()), "{json}");
        assert_eq!(report.messages, [format!("Flowpaths:\n{json}")]);
    }
    // A longer report shows its first 30 lines and says how many more it has.
    let txt = Job { outputs: vec![("output.txt".into(), "Flowpaths".into())], ..job.clone() };
    let long: String = (1..=33).map(|i| format!("line {i}\n")).collect();
    let r = finish(&txt, &mut [("output.txt".into(), long.into_bytes())], &[], None);
    assert!(r.messages.first().is_some_and(|m| m.ends_with("line 30")), "{:?}", r.messages);
    assert_eq!(r.messages.get(1).map(String::as_str), Some("Flowpaths: the report's other 3 non-empty lines aren't shown"));
    let short = finish(&txt, &mut [("output.txt".into(), b"line 1\nline 2\n".to_vec())], &[], None);
    assert_eq!(short.messages, ["Flowpaths:\nline 1\nline 2"]);
    // A line past 500 characters (a JSON report on one line) is cut, and said.
    let wide = finish(&txt, &mut [("output.txt".into(), format!("{}\nshort\n", "x".repeat(600)).into_bytes())], &[], None);
    assert_eq!(wide.messages.first().map(|m| m.chars().count()), Some("Flowpaths:\n".chars().count() + 500 + "…\nshort".chars().count()));
    assert_eq!(wide.messages.get(1).map(String::as_str), Some("Flowpaths: lines of the report cut at 500 characters: 1"));
    // GeoJSON cut short (the tool stopped while writing it) says why it can't be read, not shown as
    // a report; TopoJSON is taken for a layer too.
    let cut = finish(&job, &mut [("output.tif".into(), lines.get(..60).unwrap().as_bytes().to_vec())], &[], None);
    assert!(matches!(cut.output, Output::Layers(ref l) if l.is_empty()));
    assert!(
        cut.messages.iter().all(|m| !m.contains("FeatureCollection")) && cut.messages.iter().any(|m| m.starts_with("Flowpaths: ")),
        "{:?}",
        cut.messages
    );
    assert!(is_geojson(br#"{"type":"Topology","objects":{}}"#) && !is_geojson(br#"{"type":"Report"}"#) && !is_geojson(b"{}"));
    // A `type` that isn't text, a list and plain text are reports too; a byte-order mark is skipped.
    assert!(!is_geojson(br#"{"type": 42, "count": 2}"#) && !is_geojson(b"[1, 2]") && !is_geojson(b"done"));
    assert!(is_geojson(br#"{"type":"CityJSON","version":"2.0","CityObjects":{}}"#));
    // Cut short, its own `type` is found after a nested member (a `crs`, or the features of a writer
    // that sorts its keys) and past brackets in a string, never inside a member.
    assert!(is_geojson(br#"{"crs":{"type":"name","properties":{"name":"EPSG:2056"}},"type":"FeatureCollection","features":[{"#));
    assert!(is_geojson(br#"{"features":[{"type":"Feature"}],"name":"Flow [m] {x}","type":"FeatureCollection","bbox":[1,"#));
    assert!(!is_geojson(br#"{"stats":{"type":"Point"},"note":"a \"type\":\"Point\" in text","n":NaN"#));
    // The object's own `type`: escapes decoded, a quote in a name not taken for its end, nothing
    // nested, wherever it comes, also past the first 4 KB and in a document cut short.
    assert_eq!(own_type(br#"{ "a": {"b": [1, {"c": 2}]}, "s": "x { y", "type" : "Feature" }"#).as_deref(), Some("Feature"));
    assert_eq!(own_type(br#"{"\u0074ype":"Feature\u0043ollection","features":["#).as_deref(), Some("FeatureCollection"));
    assert!(is_geojson(br#"{"\u0074ype":"FeatureCollection","features":["#));
    assert_eq!(own_type(br#"{"a\"type":"Point","n":1}"#), None);
    assert_eq!(own_type(br#"{"name":"\ud83d\ude00","type":"Point"}"#).as_deref(), Some("Point"));
    assert_eq!(own_type(br#"{"type":{"type":"Point"}}"#), None);
    assert_eq!(own_type(br#"{"a":1}, {"type":"Point"}"#), None, "only the first object");
    let far = format!(r#"{{"crs":{{"name":"{}"}},"type":"FeatureCollection","features":[{{"#, "x".repeat(10_000));
    assert!(is_geojson(far.as_bytes()));
    assert_eq!(own_type(br#"{"type":"Fea"#), Some("Fea".into()), "cut inside the value");
    assert_eq!(own_type(br#"{"\u+074ype":"Point"}"#), None, "four hex digits, no sign");
    assert_eq!(own_type(br#"{"type":"Line\u0053tring","x":"\ud83d\ude00"}"#).as_deref(), Some("LineString"));
    assert_eq!(own_type(br#"{"type":"Report","type":"Point"}"#).as_deref(), Some("Report"), "the first counts");
    // Cut short anywhere, inside an escape or a surrogate pair too: an answer, never a panic.
    let sample = br#"{"a":"\"\\\/\b\f\n\r\t\u00e9\ud83d\ude00\ud800x\u12","b":[{"c":"]}"}],"\u0074ype":"Feature\u0043ollection"}"#;
    for end in 0..=sample.len() {
        let _ = own_type(&sample[..end]);
    }
    assert_eq!(own_type(sample).as_deref(), Some("FeatureCollection"));
    assert!(
        json_not_tiff(b"\xEF\xBB\xBF{\"type\":\"Feature\"}").is_some_and(is_geojson) && is_geojson(b"{\"type\":\"Feature\",\"geometry\":{")
    );
    // A `.json` output that isn't GeoJSON is shown, whatever it holds (as before this change), and a
    // GeoJSON one with a byte-order mark is read.
    let json = Job { outputs: vec![("output.json".into(), "Flowpaths".into())], ..job.clone() };
    for (text, shown) in [
        (b"[1, 2]".to_vec(), "[1, 2]"),
        (b"done in 3 s".to_vec(), "done in 3 s"),
        (b"\xEF\xBB\xBF{\"basins\": 3}".to_vec(), "{\"basins\": 3}"),
        (br#"{"type": 42, "count": 2}"#.to_vec(), r#"{"type": 42, "count": 2}"#),
        // JSON Lines and Python's `NaN` don't parse as one object, but name no GeoJSON type.
        (b"{\"step\": 1}\n{\"step\": 2}".to_vec(), "{\"step\": 1}\n{\"step\": 2}"),
        (br#"{"mean": NaN}"#.to_vec(), r#"{"mean": NaN}"#),
        // An object with a `type` of its own: shown, not taken for a feature without a geometry.
        (br#"{"type":"Report","count":2}"#.to_vec(), r#"{"type":"Report","count":2}"#),
        // A geometry type named only inside it, in JSON that doesn't parse.
        (br#"{"mean": NaN, "shape": {"type":"Point"}}"#.to_vec(), r#"{"mean": NaN, "shape": {"type":"Point"}}"#),
    ] {
        let r = finish(&json, &mut [("output.json".into(), text)], &[], None);
        assert_eq!(r.messages, [format!("Flowpaths:\n{shown}")]);
    }
    let tif_typed = finish(&job, &mut [("output.tif".into(), br#"{"type": 42, "count": 2}"#.to_vec())], &[], None);
    assert_eq!(
        tif_typed.messages,
        [r#"Flowpaths:
{"type": 42, "count": 2}"#]
    );
    let marked = finish(&json, &mut [("output.json".into(), [b"\xEF\xBB\xBF".as_slice(), lines.as_bytes()].concat())], &[], None);
    assert!(matches!(marked.output, Output::Layers(ref l) if matches!(l.first(), Some(OutputLayer::Vector(_)))), "{:?}", marked.messages);
    assert!(marked.messages.is_empty() && marked.losses.is_empty(), "a clean output, no notices: {:?}", marked.messages);
    // A GeoTIFF stays a raster, and a file that is neither still says why it can't be read.
    let tiff = finish(&job, &mut [("output.tif".into(), u32_tiff([1, 2, 3, 4], None, false))], &[], None);
    assert!(matches!(tiff.output, Output::Layers(ref l) if matches!(l.first(), Some(OutputLayer::Raster { .. }))));
    let junk = finish(&job, &mut [("output.tif".into(), b"not a picture".to_vec())], &[], None);
    assert!(matches!(junk.output, Output::Layers(ref l) if l.is_empty()));
    assert!(junk.messages.iter().any(|m| m.starts_with("Flowpaths:")), "{:?}", junk.messages);
}

/// A vector output with no features is neither added as a standalone table, which the next
/// command that wants a layer can't find (#4091: Polygonize giving `{"tables": ["PR"]}` without a
/// word), nor as a layer whose geometry type would be a guess: it is left out, and said. An empty
/// table output (`.csv`) is still a table, and a GeoJSON output whose features have no geometry
/// still comes back as one.
#[test]
fn a_vector_output_with_no_features_is_said_and_not_added_as_a_table() {
    let job = Job {
        tool: "polygonize".into(),
        name: "Polygonize".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.geojson".into(), "PR".into())],
        crs: Crs::from_epsg(31983).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let said = ["Polygonize: the output 'PR' has no features, so no layer is added"];
    let empty = br#"{"type":"FeatureCollection","features":[]}"#;
    let r = finish(&job, &mut [("output.geojson".into(), empty.to_vec())], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if l.is_empty()), "{:?}", r.output);
    assert_eq!(r.messages, said);
    assert!(r.losses.is_empty(), "{:?}", r.losses);
    // The same when the tool writes it into the `.tif` it was given (#2762).
    let tif = Job { outputs: vec![("output.tif".into(), "PR".into())], ..job.clone() };
    let r = finish(&tif, &mut [("output.tif".into(), empty.to_vec())], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if l.is_empty()), "{:?}", r.output);
    assert_eq!(r.messages, said);
    // And in a `.json`, as GeoJSON.
    let json = Job { outputs: vec![("output.json".into(), "PR".into())], ..job.clone() };
    let r = finish(&json, &mut [("output.json".into(), empty.to_vec())], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if l.is_empty()), "{:?}", r.output);
    assert_eq!(r.messages, said);
    // Features the reader left out (their geometry can't be read) are a loss, said as such, and
    // the output then has none that could be read.
    let unreadable =
        br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":"x"}}]}"#;
    let r = finish(&job, &mut [("output.geojson".into(), unreadable.to_vec())], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if l.is_empty()), "{:?}", r.output);
    assert_eq!(r.messages, ["Polygonize: the output 'PR' has no features that could be read, so no layer is added"]);
    assert!(r.losses.iter().any(|l| l.text.starts_with("PR: 1 features had unreadable geometry")), "{:?}", r.losses);
    // Features without a geometry are still a table, said by nothing new.
    let rows = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":null}]}"#;
    let r = finish(&job, &mut [("output.geojson".into(), rows.to_vec())], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if matches!(l.first(), Some(OutputLayer::Table(_)))), "{:?}", r.output);
    assert!(r.messages.iter().all(|m| !m.contains("has no features")), "{:?}", r.messages);
    // An empty table output is a table with no rows.
    let csv = Job { outputs: vec![("output.csv".into(), "PR".into())], ..job.clone() };
    let r = finish(&csv, &mut [("output.csv".into(), b"n,name\n".to_vec())], &[], None);
    assert!(
        matches!(r.output, Output::Layers(ref l) if matches!(l.first(), Some(OutputLayer::Table(t)) if t.features.is_empty())),
        "{:?}",
        r.output
    );
    assert!(r.messages.iter().all(|m| !m.contains("has no features")), "{:?}", r.messages);
}

/// Runner 1.8.3 calls these CSV outputs `file`, so category-based extension guesses are wrong
/// (#4525). The keys, rather than a free-text description, define the compatibility exception.
const FILE_CSV: [(&str, &str, &str); 5] = [
    ("calculate_distance_band", "output", "Vector"),
    ("band_collection_statistics", "output", "Raster"),
    ("extract_spectra_from_image", "output", "Raster"),
    ("presence_only_prediction", "report", "Raster"),
    ("storage_capacity", "output", "Raster"),
];

fn file_output_manifest(id: &str, name: &str, category: &str) -> Value {
    json!({"id": id, "display_name": label_of(id), "category": category, "params": [
        {"name": name, "io_role": "output", "data_kind": "file", "required": false, "schema": {"kind": "output"}}
    ]})
}

#[test]
fn file_csv_outputs_use_explicit_tool_and_parameter_pairs() {
    let f = Fixture::new();
    let got: Vec<_> = FILE_CSV
        .iter()
        .map(|&(id, name, category)| {
            let (spec, meta) = spec_of(&file_output_manifest(id, name, category)).unwrap();
            prepare_with(&spec, &meta, &f, &json!({})).unwrap().argv("/work")
        })
        .collect();
    let expected: Vec<_> = FILE_CSV.iter().map(|&(_, name, _)| vec![format!("--{name}=/work/{name}.csv")]).collect();
    assert_eq!(got, expected);
    // Other parameters and tools still follow their declared kind/category. Even these known
    // names must respect an explicit raster declaration if a later runner changes its contract.
    for (id, name, category) in FILE_CSV {
        for (tool, param, kind, ext) in [
            (id, "other", "file", if category == "Vector" { "geojson" } else { "tif" }),
            ("another_tool", name, "file", if category == "Vector" { "geojson" } else { "tif" }),
            (id, name, "raster", "tif"),
        ] {
            let mut manifest = file_output_manifest(tool, param, category);
            manifest["params"][0]["data_kind"] = json!(kind);
            let (spec, meta) = spec_of(&manifest).unwrap();
            let job = prepare_with(&spec, &meta, &f, &json!({})).unwrap();
            assert_eq!(job.argv("/work"), [format!("--{param}=/work/{param}.{ext}")], "{tool}.{param}");
        }
    }
}

#[test]
fn file_csv_outputs_finish_as_tables_without_parse_errors() {
    let f = Fixture::new();
    // Synthetic CSV in the distance-band format, with 200 per-feature rows.
    let mut csv = String::from("feature_id,kth_neighbor_distance\n");
    for i in 0..200 {
        csv.push_str(&format!("{i},{}\n", 100.5 + f64::from(i)));
    }
    for (id, name, category) in FILE_CSV {
        let (spec, meta) = spec_of(&file_output_manifest(id, name, category)).unwrap();
        let job = prepare_with(&spec, &meta, &f, &json!({"output": "Distances"})).unwrap();
        let file = job.outputs[0].0.clone();
        let result = finish(&job, &mut [(file, csv.as_bytes().to_vec())], &[], None);
        assert!(result.messages.is_empty() && result.losses.is_empty(), "{id}.{name}: {:?} {:?}", result.messages, result.losses);
        let Output::Layers(layers) = result.output else { panic!("{id}.{name}: expected a table") };
        let [OutputLayer::Table(table)] = layers.as_slice() else { panic!("{id}.{name}: {layers:?}") };
        assert_eq!(table.name, "Distances");
        assert_eq!(table.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["feature_id", "kth_neighbor_distance"]);
        assert_eq!(table.features.len(), 200);
        assert_eq!(table.features.value(199, 0), &rustgis_data::Value::Int(199));
        assert_eq!(table.features.value(199, 1), &rustgis_data::Value::Float(299.5));
    }
}

/// End-to-end checks when a supported runner is installed, as for the other runner tests.
#[test]
fn file_csv_outputs_run_distance_band_and_band_statistics() {
    if runner::find().is_none() {
        eprintln!("skipped: no GeoLibre runner (set {})", runner::ENV);
        return;
    }
    let mut f = Fixture::new();
    f.dem = Raster::new("dem", 40, 40, vec![f.dem.bands[0].data.clone(); 2], f.dem.transform, f.dem.crs, None, ColorHint::Gray, "Float32")
        .unwrap();
    f.tiff = rustgis_data::raster::geotiff::write_all(&f.dem).unwrap();
    f.points = Dataset::new("pts", rustgis_data::GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    let tf = f.dem.crs.transformer().unwrap();
    for i in 0..200 {
        let point = tf.to_lonlat(Coord::new(500_000.0 + f64::from(i % 20) * 100.0, 4_650_000.0 + f64::from(i / 20) * 100.0)).unwrap();
        f.points.push(Some(Geometry::Point(point)), vec![rustgis_data::Value::Int(i64::from(i))]);
    }
    for (tool, params, rows, fields) in [
        (
            "geolibre:calculate_distance_band",
            json!({"input":"pts", "neighbors":5, "output":"Distances"}),
            200,
            vec!["feature_id", "kth_neighbor_distance"],
        ),
        (
            "geolibre:band_collection_statistics",
            json!({"inputs":"embedded", "detail":"brief", "output":"Statistics"}),
            2,
            vec!["band", "count", "min", "max", "mean", "std"],
        ),
    ] {
        // The relevant 1.8.3 manifest fields; avoid global discovery, whose full manifest list
        // exceeds the deliberately small subprocess-output cap of this test build.
        let id = tool.strip_prefix(PREFIX).unwrap();
        let is_distance = id == "calculate_distance_band";
        let mut manifest = file_output_manifest(id, "output", if is_distance { "Vector" } else { "Raster" });
        manifest["params"].as_array_mut().unwrap().extend([
            json!({"name": if is_distance { "input" } else { "inputs" }, "io_role":"input",
                "data_kind": if is_distance { "vector" } else { "raster" }, "required":true, "schema":{"kind":"input"}}),
            json!({"name":"neighbors", "data_kind":"number", "schema":{"kind":"scalar"}}),
            json!({"name":"detail", "data_kind":"string", "schema":{"kind":"string"}}),
        ]);
        let (spec, meta) = spec_of(&manifest).unwrap();
        let job = prepare_with(&spec, &meta, &f, &params).unwrap();
        let result = native::run(&job).unwrap();
        let Output::Layers(layers) = result.output else { panic!("{tool}: expected table, {:?}", result.messages) };
        let [OutputLayer::Table(table)] = layers.as_slice() else { panic!("{tool}: {layers:?}, {:?}", result.messages) };
        assert_eq!(table.name, params["output"].as_str().unwrap());
        assert_eq!(table.features.len(), rows, "{tool}");
        assert_eq!(table.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), fields, "{tool}");
        assert!(result.losses.is_empty(), "{tool}: {:?}", result.losses);
    }
}

/// The table outputs #4247 reports: the runner (1.8.3) writes each with its vector writer, which
/// refuses a `.csv` path ("Unknown or unsupported vector format").
const NOT_CSV: [(&str, &str); 10] = [
    ("observer_points", "output_table"),
    ("summary_statistics", "output"),
    ("pivot_table", "output"),
    ("summarize_categorical_raster", "output"),
    ("simplify_by_circular_arcs", "output_arcs"),
    ("dendrogram", "output"),
    ("dissolve_route_events", "output"),
    ("forest_based_forecast", "output"),
    ("spatially_constrained_multivariate_clustering", "output_table"),
    ("compute_accuracy_for_object_detection", "output"),
];

#[test]
fn table_outputs_their_tool_cant_write_as_csv_are_staged_as_geojson() {
    let f = Fixture::new();
    let table =
        |name: &str| json!({"name": name, "io_role": "output", "data_kind": "table", "required": false, "schema": {"kind": "output"}});
    let manifest = |id: &str, outputs: Vec<Value>| {
        let mut params =
            vec![json!({"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}})];
        params.extend(outputs);
        json!({"id": id, "display_name": label_of(id), "category": "GIS", "params": params})
    };
    let job = |m: &Value| {
        let (spec, meta) = spec_of(m).unwrap();
        prepare_with(&spec, &meta, &f, &json!({})).unwrap()
    };
    let argv = |m: &Value| job(m).argv("/work");
    // A hand-written GeoJSON like the runner writes for most of them: rows with no geometry.
    let rows = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":null}]}"#;
    for (id, name) in NOT_CSV {
        let mut outputs = vec![table(name)];
        if name != "output" {
            outputs.insert(0, json!({"name": "output", "io_role": "output", "data_kind": "vector", "schema": {"kind": "output"}}));
        }
        let run = job(&manifest(id, outputs));
        let given = run.argv("/work");
        assert!(given.contains(&format!("--{name}=/work/{name}.geojson")), "{id}.{name}: {given:?}");
        // The file staged comes back as a table, with nothing said.
        let r = finish(&run, &mut [(format!("{name}.geojson"), rows.to_vec())], &[], None);
        let tables = match &r.output {
            Output::Layers(l) => {
                l.iter().filter_map(|l| if let OutputLayer::Table(t) = l { Some(t.features.len()) } else { None }).collect()
            }
            _ => Vec::new(),
        };
        assert_eq!(tables, [1], "{id}.{name}: {:?}", r.output);
        assert!(r.messages.is_empty() && r.losses.is_empty(), "{id}.{name}: {:?} {:?}", r.messages, r.losses);
        // Another table output of the same tool, and the same parameter of another tool, stay CSV.
        let given = argv(&manifest(id, vec![table(name), table("other_table")]));
        assert!(given.contains(&"--other_table=/work/other_table.csv".to_string()), "{id}: {given:?}");
        let given = argv(&manifest("polygon_neighbors", vec![table(name)]));
        assert_eq!(given, [format!("--{name}=/work/{name}.csv")], "{id}.{name}");
    }
    // Observer Points' rasters keep their extension beside the table.
    let observers = manifest(
        "observer_points",
        vec![
            json!({"name": "output", "io_role": "output", "data_kind": "raster", "schema": {"kind": "output"}}),
            json!({"name": "output_agl", "io_role": "output", "data_kind": "raster", "schema": {"kind": "output"}}),
            table("output_table"),
        ],
    );
    assert_eq!(
        argv(&observers),
        ["--output=/work/output.tif", "--output_agl=/work/output_agl.tif", "--output_table=/work/output_table.geojson"]
    );
}

/// A Reproject Vector run asking for `epsg`, in the working system of the issue's data (#4164).
fn reproject_job(epsg: Value) -> Job {
    Job {
        tool: "reproject_vector".into(),
        name: "Reproject Vector".into(),
        files: Vec::new(),
        args: vec![("epsg".into(), Arg::Value(epsg))],
        outputs: vec![("output.geojson".into(), "points_3035".into())],
        crs: Crs::from_epsg(32630).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    }
}

/// Two points as the runner writes Reproject Vector's output: longitude/latitude, with no `crs`.
const REPROJECTED: &[u8] = br#"{"type":"FeatureCollection","features":[
    {"type":"Feature","properties":{"name":"a"},"geometry":{"type":"Point","coordinates":[-0.3,53.7]}},
    {"type":"Feature","properties":{"name":"b"},"geometry":{"type":"Point","coordinates":[-0.2,53.75]}}]}"#;

/// The vector layer `job` reads back from `bytes`, with its messages and losses.
fn reprojected(job: &Job, bytes: &[u8]) -> (Dataset, Vec<String>, Vec<LossMessage>) {
    let r = finish(job, &mut [("output.geojson".into(), bytes.to_vec())], &[], None);
    let Output::Layers(mut layers) = r.output else { panic!("{:?}", r.output) };
    let Some(OutputLayer::Vector(ds)) = layers.pop() else { panic!("{layers:?}") };
    (ds, r.messages, r.losses)
}

/// Reproject Vector's output is held in the system it was asked for (#4164): the runner reprojects
/// to it, but writes the GeoJSON RustGIS asks for in longitude/latitude, so it came back as a WGS 84
/// layer that exported as EPSG:4326, without a word.
#[test]
fn a_reprojected_vector_output_is_held_in_the_system_asked_for() {
    let laea = Crs::from_epsg(3035).unwrap();
    let (ds, messages, losses) = reprojected(&reproject_job(json!(3035)), REPROJECTED);
    assert_eq!(ds.coord_crs(), laea, "held in the system asked for");
    assert_eq!(ds.crs, Some(laea), "which exports use by default");
    let expected = laea.transformer().unwrap().from_lonlat(Coord::new(-0.3, 53.7)).unwrap();
    assert_eq!(ds.features[0].geometry, Some(Geometry::Point(expected)));
    assert!(messages.is_empty() && losses.is_empty(), "{messages:?} {losses:?}");
    // The same when the code comes as text.
    assert_eq!(reprojected(&reproject_job(json!("3035")), REPROJECTED).0.coord_crs(), laea);
    // A number EPSG lacks is ESRI's, as the coordinate system boxes read it (USA Contiguous Albers).
    let albers = Crs::parse("102003").unwrap();
    let (ds, _, losses) = reprojected(&reproject_job(json!(102_003)), REPROJECTED);
    assert_eq!((ds.coord_crs(), ds.crs, losses.len()), (albers, Some(albers), 0));

    // Longitude/latitude asked for, and another tool's output, stay as read and say nothing.
    let (ds, _, losses) = reprojected(&reproject_job(json!(4326)), REPROJECTED);
    assert_eq!((ds.coord_crs(), ds.crs, losses.len()), (Crs::LonLat, None, 0));
    let other = Job { tool: "assign_projection_vector".into(), ..reproject_job(json!(3035)) };
    let (ds, _, losses) = reprojected(&other, REPROJECTED);
    assert_eq!((ds.coord_crs(), ds.crs, losses.len()), (Crs::LonLat, None, 0));
}

/// A tool's output left in the working system (UTM) has a feature whose place that system can't give
/// in longitude/latitude: kept as read, and a `dropped.geometry` loss, so `--strict` stops on it
/// (#4200). An output whose features all place says nothing of it.
#[test]
fn a_reprojected_vector_output_with_an_unplaceable_feature_is_a_coded_loss() {
    let job = reproject_job(json!(3035));
    let output = |second: &str| {
        format!(
            r#"{{"type":"FeatureCollection","features":[
            {{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[500000,4649776]}}}},
            {{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":{second}}}}}]}}"#
        )
    };
    let (ds, messages, losses) = reprojected(&job, output("[1e12,1e12]").as_bytes());
    assert_eq!(ds.features.len(), 2, "kept");
    assert_eq!(losses.len(), 1, "{losses:?} {messages:?}");
    assert_eq!(losses[0].code, LossCode::DroppedGeometry);
    assert!(
        losses[0].text.starts_with("points_3035: one of the features has a place in EPSG:32630 that can't be given in longitude/latitude"),
        "{}",
        losses[0].text
    );
    let (_, messages, losses) = reprojected(&job, output("[500100,4649776]").as_bytes());
    assert!(losses.iter().all(|l| l.code != LossCode::DroppedGeometry), "{losses:?} {messages:?}");
}

/// Where Reproject Vector's output can't be held in the system asked for (a code RustGIS doesn't
/// know, a place Web Mercator can't hold), it stays in longitude/latitude, and that is a loss with
/// its code, so `--strict` stops on it (#4164).
#[test]
fn a_reprojected_vector_output_that_cant_be_held_as_asked_is_a_loss() {
    // A code no catalog RustGIS reads has: kept as read, and said.
    let (ds, _, losses) = reprojected(&reproject_job(json!(999_999)), REPROJECTED);
    assert_eq!((ds.coord_crs(), ds.crs), (Crs::LonLat, None));
    assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(-0.3, 53.7))));
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert_eq!(losses[0].code, LossCode::DroppedCrsName);
    assert_eq!(
        losses[0].text,
        "points_3035: kept in WGS 84 longitude/latitude, not EPSG:999999 as asked: the runner writes its output in longitude/latitude, and RustGIS doesn't know that system; `share.exportLayer` with \"crs\" writes it in another system"
    );

    // A place the system can't hold (Web Mercator past 85.05°): kept as read, and said.
    let polar = br#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10,89]}}]}"#;
    let (ds, _, losses) = reprojected(&reproject_job(json!(3857)), polar);
    assert_eq!((ds.coord_crs(), ds.crs), (Crs::LonLat, None));
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert_eq!(losses[0].code, LossCode::DroppedCrsName);
    assert!(
        losses[0].text.starts_with("points_3035: kept in WGS 84 longitude/latitude, not EPSG:3857 as asked: the runner writes its output in longitude/latitude, and it can't be held there (feature "),
        "{}",
        losses[0].text
    );
}

/// Features that lie outside the working coordinate system are passed without geometry, which is
/// a loss with its code, and a clean input says nothing; `finish` hands the code on as a
/// `LossMessage` and keeps the plain notes as messages (the native and browser runners both end
/// in `finish`).
#[test]
fn features_passed_without_geometry_keep_their_code_to_the_result() {
    let mut f = Fixture::new();
    let crs = Crs::from_epsg(32617).unwrap();
    let tf = crs.transformer().unwrap();
    let mut job = Job {
        tool: "buffer".into(),
        name: "Buffer".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: Vec::new(),
        crs,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    stage(&f, "pts", Data::Vector, crs, &tf, &mut job, &mut Default::default()).unwrap();
    assert!(job.notes.is_empty(), "a clean layer says nothing: {:?}", job.notes);
    // A point with no place in the zone (no coordinates to give it).
    f.points.features.push_row(Feature::new(2, Some(Geometry::Point(Coord::new(f64::NAN, f64::NAN))), vec![rustgis_data::Value::Int(2)]));
    stage(&f, "pts", Data::Vector, crs, &tf, &mut job, &mut Default::default()).unwrap();
    let [note] = &job.notes[..] else { panic!("one notice: {:?}", job.notes) };
    assert_eq!(note.loss, Some(LossCode::DroppedGeometry));
    assert!(note.text.starts_with("pts: 1 features lie outside the working coordinate system"), "{note:?}");
    job.notes.push(Note::plain("Buffer: the output name is cut"));
    let r = finish(&job, &mut [], &[], None);
    assert_eq!(r.losses.len(), 1, "{:?}", r.losses);
    assert_eq!(r.losses[0].code, LossCode::DroppedGeometry);
    assert!(r.losses[0].text.contains("passed without geometry"), "{:?}", r.losses);
    assert_eq!(r.messages, ["Buffer: the output name is cut"], "the coded note is not said twice");
}

/// What reading a packed-colour output left out is said after the split with its code when it has
/// one, and as a plain message when it has none.
#[test]
fn what_reading_a_split_colour_output_left_out_keeps_its_code() {
    let tiff = u32_tiff([0xFF0A_141E, 0xFF00_0001, 0, 0xFFFF_FFFF], None, false);
    let mut grey = rustgis_data::raster::read_bytes("output.tif", &tiff).unwrap();
    grey.lost.push(Note::loss(LossCode::ChangedRounded, "values were rounded"));
    grey.lost.push(Note::plain("a table was left out"));
    let (mut messages, mut losses) = (Vec::new(), Vec::new());
    colours_split(&grey, tiff, "Sharpened", &mut messages, &mut losses, None);
    assert_eq!(losses, [LossMessage { code: LossCode::ChangedRounded, text: "Sharpened: values were rounded".into() }]);
    assert!(messages.iter().any(|m| m == "Sharpened: a table was left out"), "{messages:?}");
    assert!(!messages.iter().any(|m| m.contains("rounded")), "{messages:?}");
}

/// Unchanged GeoTIFF and ASCII grid outputs move their encoded buffers out of `files` into
/// `OutputLayer::Raster` without copying, while packed-colour GeoTIFFs still split with the
/// same outputs and notices (#5393).
#[test]
fn unchanged_raster_outputs_move_without_copying() {
    let job = Job {
        tool: "slope".into(),
        name: "Slope".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.tif".into(), "Slope".into())],
        crs: Crs::from_epsg(32723).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    // Unchanged GeoTIFF: reuses the exact same heap allocation and empties the source slot.
    let tiff = u32_tiff([1, 2, 3, 4], None, false);
    let expected = tiff.clone();
    let ptr = tiff.as_ptr();
    let mut files = vec![("output.tif".into(), tiff)];
    let result = finish(&job, &mut files, &[], None);
    let Output::Layers(layers) = result.output else { panic!("layers") };
    let [OutputLayer::Raster { bytes, .. }] = layers.as_slice() else { panic!("one raster: {layers:?}") };
    assert_eq!(bytes, &expected);
    assert_eq!(bytes.as_ptr(), ptr, "unchanged GeoTIFF buffer should be moved, not copied");
    assert!(files[0].1.is_empty(), "source GeoTIFF buffer should be moved out of files");
    assert!(result.messages.is_empty() && result.losses.is_empty(), "{:?} {:?}", result.messages, result.losses);

    // Rotated packed-colour GeoTIFF (kept as written after split error): also reuses allocation.
    let turned = u32_tiff([0xFF0A_141E; 4], None, true);
    let turned_expected = turned.clone();
    let turned_ptr = turned.as_ptr();
    let mut turned_files = vec![("output.tif".into(), turned)];
    let turned_result = finish(&job, &mut turned_files, &[], None);
    let Output::Layers(turned_layers) = turned_result.output else { panic!("layers") };
    let [OutputLayer::Raster { bytes: turned_bytes, .. }] = turned_layers.as_slice() else { panic!("one raster: {turned_layers:?}") };
    assert_eq!(turned_bytes, &turned_expected);
    assert_eq!(turned_bytes.as_ptr(), turned_ptr, "fallback GeoTIFF buffer should be moved, not copied");
    assert!(turned_files[0].1.is_empty(), "source fallback GeoTIFF buffer should be moved out of files");
    assert!(
        turned_result.messages.iter().any(|m| m.contains("couldn't be split") && m.contains("rotated or skewed")),
        "{:?}",
        turned_result.messages
    );

    // ASCII grid output: also moves its encoded buffer without copying.
    let asc_job = Job {
        tool: "slope".into(),
        name: "Slope".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.asc".into(), "Slope".into())],
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let asc = b"ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n".to_vec();
    let asc_expected = asc.clone();
    let asc_ptr = asc.as_ptr();
    let mut asc_files = vec![("output.asc".into(), asc)];
    let asc_result = finish(&asc_job, &mut asc_files, &[], None);
    let Output::Layers(asc_layers) = asc_result.output else { panic!("layers") };
    let [OutputLayer::Raster { bytes: asc_bytes, .. }] = asc_layers.as_slice() else { panic!("one raster: {asc_layers:?}") };
    assert_eq!(asc_bytes, &asc_expected);
    assert_eq!(asc_bytes.as_ptr(), asc_ptr, "ASCII grid buffer should be moved, not copied");
    assert!(asc_files[0].1.is_empty(), "source ASCII buffer should be moved out of files");

    // Packed-colour GeoTIFF: still splits into 4 UInt8 bands with the same notice and empties the
    // source slot so the original encoded buffer is not retained in `files`.
    let packed = u32_tiff([0xFF0A_141E, 0xFF00_0001, 0, 0xFFFF_FFFF], None, false);
    let mut packed_files = vec![("output.tif".into(), packed)];
    let packed_result = finish(&job, &mut packed_files, &[], None);
    let Output::Layers(packed_layers) = packed_result.output else { panic!("layers") };
    let [OutputLayer::Raster { file_name, bytes: rgba_bytes, .. }] = packed_layers.as_slice() else {
        panic!("one raster: {packed_layers:?}")
    };
    let rgba = rustgis_data::raster::read_bytes(file_name, rgba_bytes).unwrap();
    assert_eq!((rgba.band_count(), rgba.data_type.as_str(), &rgba.color), (4, "UInt8", &ColorHint::Rgb { alpha: true }));
    assert!(packed_files[0].1.is_empty(), "source packed-colour buffer should be moved out of files");
    assert!(
        packed_result.messages.iter().any(|m| m.starts_with("Slope: its one band of packed colours") && m.contains("split")),
        "{:?}",
        packed_result.messages
    );

    // Budgeted split: when remaining budget is below the 28-byte/pixel rewrite scratch (112 bytes
    // for 2x2) or cannot fit the encoded RGBA TIFF, splitting is skipped and the original buffer
    // is moved with a notice.
    let tight = u32_tiff([0xFF0A_141E, 0xFF00_0001, 0, 0xFFFF_FFFF], None, false);
    let tight_expected = tight.clone();
    let tight_ptr = tight.as_ptr();
    let mut tight_files = vec![("output.tif".into(), tight)];
    let tight_result = finish_within(&job, &mut tight_files, &[], None, Some(111));
    let Output::Layers(tight_layers) = tight_result.output else { panic!("layers") };
    let [OutputLayer::Raster { bytes: tight_bytes, .. }] = tight_layers.as_slice() else { panic!("one raster: {tight_layers:?}") };
    assert_eq!(tight_bytes, &tight_expected);
    assert_eq!(tight_bytes.as_ptr(), tight_ptr, "budget-capped fallback should still move without copying");
    assert!(
        tight_result.messages.iter().any(|m| m.contains("couldn't be split") && m.contains("too many to hold as four bands")),
        "{:?}",
        tight_result.messages
    );

    // Budget fits unpack + rewrite scratch (112 bytes) but not the encoded RGBA TIFF output:
    // `write_all_within` refuses and falls back to moving the original buffer.
    let tight_enc = u32_tiff([0xFF0A_141E, 0xFF00_0001, 0, 0xFFFF_FFFF], None, false);
    let tight_enc_expected = tight_enc.clone();
    let tight_enc_ptr = tight_enc.as_ptr();
    let mut tight_enc_files = vec![("output.tif".into(), tight_enc)];
    let tight_enc_result = finish_within(&job, &mut tight_enc_files, &[], None, Some(128));
    let Output::Layers(tight_enc_layers) = tight_enc_result.output else { panic!("layers") };
    let [OutputLayer::Raster { bytes: tight_enc_bytes, .. }] = tight_enc_layers.as_slice() else {
        panic!("one raster: {tight_enc_layers:?}")
    };
    assert_eq!(tight_enc_bytes, &tight_enc_expected);
    assert_eq!(tight_enc_bytes.as_ptr(), tight_enc_ptr, "encode-capped fallback should still move without copying");
    assert!(tight_enc_result.messages.iter().any(|m| m.contains("couldn't be split")), "{:?}", tight_enc_result.messages);

    // Two declared outputs sharing a stem do not revisit an already-moved file slot.
    let shared_stem_job = Job { outputs: vec![("output.tif".into(), "First".into()), ("output.tiff".into(), "Second".into())], ..job };
    let mut shared_files = vec![("output.tif".into(), u32_tiff([1, 2, 3, 4], None, false))];
    let shared_result = finish(&shared_stem_job, &mut shared_files, &[], None);
    let Output::Layers(shared_layers) = shared_result.output else { panic!("layers") };
    assert_eq!(shared_layers.len(), 1);
    assert!(shared_result.messages.is_empty(), "should not emit a decode error from reusing an emptied slot: {:?}", shared_result.messages);
}

/// A Raster To Vector Polygons run, with its output read back in longitude/latitude.
fn polygons_job(file: &str) -> Job {
    Job {
        tool: "raster_to_vector_polygons".into(),
        name: "Raster To Vector Polygons".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![(file.into(), "polys".into())],
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    }
}

/// Four squares as the runner (1.8.3) writes them from a raster with a NaN cell (#4252): the
/// fourth one's value is a bare `NaN`, which isn't JSON, or the word given as `fourth`.
fn nan_polygons(fourth: &str) -> Vec<u8> {
    let square = |fid: usize, value: &str| {
        let x = fid as f64;
        format!(
            r#"{{"type":"Feature","properties":{{"FID":{fid},"VALUE":{value}}},"geometry":{{"type":"Polygon","coordinates":[[[{x},0],[{e},0],[{e},1],[{x},1],[{x},0]]]}}}}"#,
            e = x + 1.0
        )
    };
    let features = [square(1, "1"), square(2, "2"), square(3, "3"), square(4, fourth)].join(",");
    format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#).into_bytes()
}

#[test]
fn a_tool_output_with_nan_values_is_read_with_them_as_null() {
    let values = |r: &ToolResult| {
        let Output::Layers(layers) = &r.output else { return Vec::new() };
        let Some(OutputLayer::Vector(ds)) = layers.first() else { return Vec::new() };
        let i = ds.fields.iter().position(|f| f.name == "VALUE");
        ds.features.iter().map(|f| i.and_then(|i| f.attrs.get(i)).and_then(|v| v.as_f64())).collect::<Vec<_>>()
    };
    let job = polygons_job("output.geojson");
    let said = |n: usize, what: &str| LossMessage {
        code: LossCode::DroppedValue,
        text: format!(
            "polys: {n} {what} the tool wrote as NaN or infinite, which JSON can't hold, replaced by null so the file could be read"
        ),
    };
    // Each word the runner writes for a value that isn't a finite number: the whole output comes
    // back, that value empty, and said once with the count.
    for word in ["NaN", "inf", "-inf", "Infinity", "-Infinity"] {
        let r = finish(&job, &mut [("output.geojson".into(), nan_polygons(word))], &[], None);
        assert_eq!(values(&r), [Some(1.0), Some(2.0), Some(3.0), None], "{word}: {:?}", r.messages);
        assert_eq!(r.losses, [said(1, "value")], "{word}");
        assert!(r.messages.is_empty(), "{word}: {:?}", r.messages);
    }
    // Two of them, one in a list.
    let two = String::from_utf8(nan_polygons("NaN")).unwrap().replace(r#""VALUE":1}"#, r#""VALUE":[inf, 1]}"#);
    let r = finish(&job, &mut [("output.geojson".into(), two.into_bytes())], &[], None);
    assert_eq!(r.losses, [said(2, "values")]);
    // GeoJSON the tool wrote into the `.tif` or `.json` it was given is read the same way (#2762).
    for file in ["output.tif", "output.json"] {
        let r = finish(&polygons_job(file), &mut [(file.into(), nan_polygons("NaN"))], &[], None);
        assert_eq!(values(&r), [Some(1.0), Some(2.0), Some(3.0), None], "{file}: {:?}", r.messages);
        assert_eq!(r.losses, [said(1, "value")], "{file}");
    }
    // After a byte-order mark, which the JSON reader refuses.
    let marked = [b"\xEF\xBB\xBF".as_slice(), &nan_polygons("NaN")].concat();
    let r = finish(&job, &mut [("output.geojson".into(), marked)], &[], None);
    assert_eq!(values(&r), [Some(1.0), Some(2.0), Some(3.0), None], "{:?}", r.messages);
    assert_eq!(r.losses, [said(1, "value")]);
    // One broken otherwise, with nothing to replace, is kept as the tool wrote it, mark and all.
    let mut broken = [b"\xEF\xBB\xBF".as_slice(), &nan_polygons("4")].concat();
    broken.truncate(broken.len() - 5);
    let mut files = [("output.geojson".to_string(), broken.clone())];
    let r = finish(&job, &mut files, &[], None);
    assert!(values(&r).is_empty() && r.losses.is_empty(), "{:?} {:?}", r.output, r.losses);
    assert_eq!(files[0].1, broken);
    // In a place, the null is the reader's to refuse: it leaves that feature out and says so, and
    // the count is of the values replaced, that one too.
    let placed = String::from_utf8(nan_polygons("4")).unwrap().replacen("[[[4,0]", "[[[NaN,0]", 1);
    let r = finish(&job, &mut [("output.geojson".into(), placed.into_bytes())], &[], None);
    assert_eq!(values(&r), [Some(1.0), Some(2.0), Some(3.0)], "{:?}", r.messages);
    assert_eq!(r.losses.iter().map(|l| l.code).collect::<Vec<_>>(), [LossCode::DroppedFeature, LossCode::DroppedValue], "{:?}", r.losses);
    assert_eq!(r.losses.last(), Some(&said(1, "value")));
    // A clean output says nothing; one broken otherwise still says the reader's error.
    let r = finish(&job, &mut [("output.geojson".into(), nan_polygons("4"))], &[], None);
    assert_eq!(values(&r), [Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
    assert!(r.losses.is_empty() && r.messages.is_empty(), "{:?} {:?}", r.losses, r.messages);
    // A file the reader refused as too large isn't rewritten: as `null`, `-Infinity` would make it
    // small enough to be read. Padded to 3 bytes past 1 MiB (the limit counts in MiB).
    let small = String::from_utf8(nan_polygons("-Infinity")).unwrap();
    let pad = "x".repeat((1 << 20) + 3 - small.len() - r#""note":"","#.len());
    let big = small.replacen(r#""FID":1,"#, &format!(r#""FID":1,"note":"{pad}","#), 1).into_bytes();
    assert_eq!(big.len(), (1 << 20) + 3);
    let limit = 1 << 20;
    let r = rustgis_data::io::with_max_bytes(limit, || finish(&job, &mut [("output.geojson".into(), big)], &[], None));
    assert!(values(&r).is_empty() && r.losses.is_empty(), "{:?} {:?}", r.output, r.losses);
    assert!(r.messages.iter().any(|m| m.contains("too large")), "{:?}", r.messages);
    // One at the limit is read, but the byte `null` adds to its `NaN` takes it past: that is said,
    // not the first read's error at the `NaN`.
    let small = String::from_utf8(nan_polygons("NaN")).unwrap();
    let pad = "x".repeat((1 << 20) - small.len() - r#""note":"","#.len());
    let full = small.replacen(r#""FID":1,"#, &format!(r#""FID":1,"note":"{pad}","#), 1).into_bytes();
    assert_eq!(full.len(), 1 << 20);
    let r = rustgis_data::io::with_max_bytes(limit, || finish(&job, &mut [("output.geojson".into(), full)], &[], None));
    assert!(values(&r).is_empty() && r.losses.is_empty(), "{:?} {:?}", r.output, r.losses);
    assert!(r.messages.iter().any(|m| m.contains("too large")), "{:?}", r.messages);
    assert!(!r.messages.iter().any(|m| m.contains("expected value")), "{:?}", r.messages);
    let mut cut = nan_polygons("NaN");
    cut.truncate(cut.len() - 5);
    let r = finish(&job, &mut [("output.geojson".into(), cut)], &[], None);
    assert!(values(&r).is_empty() && r.losses.is_empty(), "{:?} {:?}", r.output, r.losses);
    // The first read's error, at the `NaN`, not the second's at the end.
    assert!(r.messages.iter().any(|m| m.starts_with("polys: ") && m.contains("expected value")), "{:?}", r.messages);
    let r = finish(&job, &mut [("output.geojson".into(), nan_polygons("nan"))], &[], None);
    assert!(values(&r).is_empty() && r.losses.is_empty(), "{:?}", r.output);
    assert!(r.messages.iter().any(|m| m.starts_with("polys: ")), "{:?}", r.messages);
}

#[test]
fn only_bare_non_finite_values_are_read_as_null() {
    let fixed = |json: &str| {
        let mut bytes = json.as_bytes().to_vec();
        let n = non_finite_as_null(&mut bytes).unwrap();
        // Rewritten where it is, with room for no more than the bytes `null` adds.
        assert!(bytes.capacity() <= json.len() + json.matches("NaN").count() + json.matches("inf").count(), "{json}");
        assert!(n > 0 || bytes == json.as_bytes(), "{json}");
        (n > 0).then(|| (String::from_utf8(bytes).unwrap(), n))
    };
    assert_eq!(fixed(r#"{"a":NaN,"b":[inf,-inf,1],"c":-Infinity}"#), Some((r#"{"a":null,"b":[null,null,1],"c":null}"#.into(), 4)));
    // Inside strings, as names or text, escaped quotes included, they stay.
    assert_eq!(fixed(r#"{"NaN":"inf","s":"a \"NaN\" b","v":NaN}"#), Some((r#"{"NaN":"inf","s":"a \"NaN\" b","v":null}"#.into(), 1)));
    // Text that looks like a value list, or goes on past an escaped quote, is still text.
    assert_eq!(fixed(r#"{"s":"a, NaN","t":"[inf"}"#), None);
    assert_eq!(fixed(r#"{"s":"q\", NaN"}"#), None);
    // A doubled backslash ends in the string's own end.
    assert_eq!(fixed(r#"{"s":"a\\","v":NaN}"#), Some((r#"{"s":"a\\","v":null}"#.into(), 1)));
    // Whole words only: none of these is a bare non-finite value.
    assert_eq!(fixed(r#"{"a":"x","b":1,"c":null,"d":true}"#), None);
    assert_eq!(fixed(r#"{"a":NaNa}"#), None);
    assert_eq!(fixed(r#"{"a":xNaN}"#), None);
    assert_eq!(fixed(r#"{"a":1.inf}"#), None);
    assert_eq!(fixed(r#"{"a":info}"#), None);
    assert_eq!(fixed(r#"{"a":nan}"#), None);
    // Side by side, each a byte longer or shorter as `null`.
    assert_eq!(fixed("[NaN,inf,-Infinity,NaN,-inf,Infinity,-NaN]"), Some(("[null,null,null,null,null,null,null]".into(), 7)));
    // Right after another (not JSON either way), the second keeps its sign.
    assert_eq!(fixed("[-inf-inf]"), Some(("[null-null]".into(), 2)));
    // White space around the value is kept.
    assert_eq!(fixed("{\"a\": NaN ,\n\"b\":[ inf ]}"), Some(("{\"a\": null ,\n\"b\":[ null ]}".into(), 2)));
}

/// Each pass of the rewrite is a step of the progress, its bytes counted as it goes over the file.
#[test]
fn a_rewrite_of_non_finite_values_counts_its_progress() {
    /// Each step begun, with the bytes counted in it.
    #[derive(Default)]
    struct Steps(std::sync::Mutex<Vec<(u64, u64)>>);
    impl rustgis_data::progress::Probe for Steps {
        fn cancelled(&self) -> bool {
            false
        }
        fn begin(&self, total: u64) {
            self.0.lock().unwrap().push((total, 0));
        }
        fn advance(&self, n: u64) {
            if let Some(step) = self.0.lock().unwrap().last_mut() {
                step.1 += n;
            }
        }
    }
    let steps = std::sync::Arc::new(Steps::default());
    let _probe = rustgis_data::progress::install(Some(steps.clone()));
    // Two and a half MiB: counted up to the last MiB looked at, in each pass.
    let mut bytes = format!("[{}NaN]", "1,".repeat(5 << 18)).into_bytes();
    let len = bytes.len() as u64;
    assert_eq!(non_finite_as_null(&mut bytes).map_err(|e| e.to_string()), Ok(1));
    let steps = steps.0.lock().unwrap().clone();
    assert_eq!(steps.iter().map(|s| s.0).collect::<Vec<_>>(), [len, len]);
    assert!(steps.iter().all(|s| (2 << 20..len).contains(&s.1)), "{steps:?}");
}

/// The rewrite looks at Cancel as it goes over the file, in both its passes.
#[test]
fn a_rewrite_of_non_finite_values_stops_for_cancel() {
    /// Cancelled once asked `.0` times.
    struct CancelAfter(std::sync::atomic::AtomicUsize);
    impl rustgis_data::progress::Probe for CancelAfter {
        fn cancelled(&self) -> bool {
            let left = self.0.load(std::sync::atomic::Ordering::SeqCst);
            self.0.store(left.saturating_sub(1), std::sync::atomic::Ordering::SeqCst);
            left == 0
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }
    // Two and a half MiB: looked at three times in each pass.
    let json = format!("[{}NaN]", "1,".repeat(5 << 18));
    let rewrite = |asked: usize| {
        let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(CancelAfter(asked.into()))));
        let mut bytes = json.clone().into_bytes();
        (non_finite_as_null(&mut bytes).map_err(|e| e.to_string()), bytes == json.as_bytes())
    };
    assert_eq!(rewrite(0), (Err("cancelled".into()), true));
    assert_eq!(rewrite(3).0, Err("cancelled".into()));
    assert_eq!(rewrite(6), (Ok(1), false));
    // Stopped at any point of the read and the rewrite, the output is said to be cancelled, not
    // the reader's error; asked often enough, it is read.
    let job = polygons_job("output.geojson");
    let said = (0..64)
        .map(|asked| {
            let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(CancelAfter(asked.into()))));
            finish(&job, &mut [("output.geojson".into(), nan_polygons("NaN"))], &[], None).messages
        })
        .collect::<Vec<_>>();
    assert!(said.iter().all(|m| m.is_empty() || m == &["polys: cancelled"]), "{said:?}");
    assert!(said.first().is_some_and(|m| !m.is_empty()) && said.last().is_some_and(Vec::is_empty), "{said:?}");
}

/// A folder of results would disappear with the working directory (#6347).
#[test]
fn tools_requiring_an_output_folder_are_refused_before_staging() {
    let f = Fixture::new();
    let manifest = |id: &str, name: &str, kind: &str, output: &str| {
        json!({
            "id": id, "display_name": name,
            "params": [
                {"name": "input", "io_role": "input", "data_kind": kind, "required": true},
                {"name": output, "io_role": "output", "data_kind": "file", "required": true}
            ]
        })
    };
    for (id, name, kind, input, flag, out_kind, required) in [
        ("raster_to_tiles", "Raster to XYZ Tiles", "raster", "dem", "output_dir", "file", true),
        ("split_by_attributes", "Split By Attributes", "vector", "pts", "output_dir", "file", true),
        ("select_tiles_by_polygon", "Select Tiles By Polygon", "vector", "pts", "output_directory", "lidar", true),
        ("lidar_point_stats", "Lidar Point Stats", "lidar", "cloud.las", "output_directory", "raster", false),
    ] {
        let mut tool = manifest(id, name, kind, flag);
        tool["params"][1]["data_kind"] = json!(out_kind);
        tool["params"][1]["required"] = json!(required);
        let (spec, meta) = spec_of(&tool).unwrap();
        for key in ["output", flag] {
            let params = rustgis_analysis::resolve_params(&spec, &json!({"input": input, (key): "results"})).unwrap();
            let Err(error) = prepare_with(&spec, &meta, &f, &params) else { panic!("{id} accepted a folder output with {key}") };
            assert!(error.contains(name) && error.contains(&format!("geolibre {id}")) && error.contains(&format!("`--{flag}`")), "{error}");
        }
    }
    // Only output parameters count. The similarly named out_dir is a D8 direction raster.
    for param in [
        json!({"name": "out_dir", "io_role": "output", "data_kind": "raster", "required": false}),
        json!({"name": "output_dir", "io_role": "input", "data_kind": "raster", "required": true}),
        json!({"name": "output_dir", "data_kind": "string", "required": true}),
    ] {
        let (spec, meta) = spec_of(&json!({"id": "another_tool", "params": [param]})).unwrap();
        let params = rustgis_analysis::resolve_params(&spec, &json!({"output_dir": "dem"})).unwrap();
        prepare_with(&spec, &meta, &f, &params).unwrap();
    }

    // A single output file with the same data kind still comes back as a layer.
    let (spec, meta) = spec_of(&manifest("slope", "Slope", "raster", "output")).unwrap();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "dem", "output": "Grade"})).unwrap();
    let job = prepare_with(&spec, &meta, &f, &params).unwrap();
    let result = finish(&job, &mut [("output.tif".into(), f.tiff)], &[], None);
    let Output::Layers(layers) = result.output else { panic!("expected a layer") };
    assert!(matches!(&layers[..], [OutputLayer::Raster { name, .. }] if name == "Grade"));
}

/// Assign Projection Vector is refused (#4193): RustGIS stages a vector layer in a working system
/// (here the UTM zone around the points), so the tool would label those numbers, not the layer's
/// own, and move it. The error points to Define Projection. A file named by its path is passed
/// as it is, so the tool labels its own numbers, and isn't refused. Its raster twin isn't either:
/// a raster is staged as itself, in its own system, so the tool labels the raster's own numbers.
#[test]
fn assign_projection_vector_is_refused_for_define_projection() {
    let f = Fixture::new();
    let manifest = |id: &str, display: &str, data: &str| {
        json!({
            "id": id, "display_name": display, "category": "Projection", "summary": "",
            "params": [
                {"name": "input", "io_role": "input", "data_kind": data, "required": true, "schema": {"kind": "input"}},
                {"name": "epsg", "data_kind": "number", "required": true, "schema": {"kind": "scalar"}},
                {"name": "output", "io_role": "output", "data_kind": data, "required": true, "schema": {"kind": "output"}}
            ]
        })
    };
    let (spec, meta) = spec_of(&manifest("assign_projection_vector", "Assign Projection Vector", "vector")).unwrap();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "pts", "epsg": 27700})).unwrap();
    let error = prepare_with(&spec, &meta, &f, &params).unwrap_err();
    assert_eq!(
        error,
        "Assign Projection Vector: RustGIS stages the layer in a working system, not in its own coordinates, so this tool would label the wrong numbers and move the layer; use Define Projection (`layer.defineProjection` with \"layer\" and \"crs\"), which keeps the layer's own numbers and gives them the system"
    );
    // A file by its path: passed as it is.
    let dir = std::env::temp_dir().join(format!("rustgis-4193-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("points.geojson");
    std::fs::write(&path, br#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let path = path.display().to_string();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"input": path, "epsg": 27700})).unwrap();
    let job = prepare_with(&spec, &meta, &f, &params);
    let _ = std::fs::remove_dir_all(&dir);
    let job = job.unwrap();
    assert!(job.files.is_empty(), "nothing staged");
    assert_eq!(job.args("/work").first(), Some(&("input".to_string(), json!(path))));

    let (spec, meta) = spec_of(&manifest("assign_projection_raster", "Assign Projection Raster", "raster")).unwrap();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "dem", "epsg": 32618})).unwrap();
    let job = prepare_with(&spec, &meta, &f, &params).unwrap();
    assert_eq!(job.crs, f.dem.crs);
    let [(name, bytes)] = job.files.as_slice() else { panic!("{:?}", job.files.iter().map(|(n, _)| n).collect::<Vec<_>>()) };
    let staged = rustgis_data::raster::read_bytes(name, bytes).unwrap();
    assert_eq!((staged.crs, staged.transform), (f.dem.crs, f.dem.transform), "the DEM as it is, in its own system");
}

/// Assign Projection Vector given a raster layer refuses it as the wrong kind of input and names
/// Assign Projection Raster (#4596). The map holds a raster layer with an empty feature dataset, so
/// it was refused as a vector layer would be, with advice to use Define Projection, which refuses
/// rasters. A raster whose pixels are still being read is refused the same way, and a vector layer
/// still gets the Define Projection advice.
#[test]
fn assign_projection_vector_on_a_raster_names_assign_projection_raster() {
    /// The fixture's layers as the map holds them: a raster layer has an empty feature dataset.
    struct AsMapped {
        f: Fixture,
        empty: Dataset,
    }
    impl Inputs for AsMapped {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            if matches!(layer, "dem" | "unread") { Some(&self.empty) } else { self.f.dataset(layer) }
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
            self.f.raster(layer)
        }
        fn is_raster(&self, layer: &str) -> bool {
            matches!(layer, "dem" | "unread")
        }
    }
    let inputs = AsMapped { f: Fixture::new(), empty: Dataset::new("dem", rustgis_data::GeometryType::None, vec![]) };
    let manifest = json!({
        "id": "assign_projection_vector", "display_name": "Assign Projection Vector", "category": "Projection", "summary": "",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "epsg", "data_kind": "number", "required": true, "schema": {"kind": "scalar"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    let refused = |input: &str| {
        let params = rustgis_analysis::resolve_params(&spec, &json!({"input": input, "epsg": 32723})).unwrap();
        prepare_with(&spec, &meta, &inputs, &params).unwrap_err()
    };
    for raster in ["dem", "unread"] {
        assert_eq!(
            refused(raster),
            format!(
                "Assign Projection Vector: '{raster}' is a raster layer, and this tool takes vector data; use Assign Projection Raster for a raster"
            )
        );
    }
    assert!(refused("pts").contains("use Define Projection (`layer.defineProjection`"), "{}", refused("pts"));
}

/// A run says which system the map's vector layers were staged in, and is refused where the data
/// reach far enough from the zone's meridian that a tool that measures on the plane measures too
/// large (#4195).
#[test]
fn a_run_says_the_system_its_vector_inputs_were_staged_in() {
    let e = |min_x, min_y, max_x, max_y| Extent { min_x, min_y, max_x, max_y };
    let staged_as = |x: Extent| {
        let crs = working_crs(&[], &[x], &[]);
        staging_note(crs, &x, &crs.transformer().unwrap(), true, false)
    };
    let note = |x: Extent| staged_as(x).unwrap().map(|n| n.text);
    let refused = |x: Extent| staged_as(x).unwrap_err();
    // None says it with a loss code: they are plain notes, or a refusal.
    let code = |x: Extent| staged_as(x).unwrap().map(|n| n.loss);
    let staged = "the map's vector layers are staged in WGS 84 / UTM zone";
    let way_out = "more than the 0.5% in length allowed for a GeoLibre tool other than Reproject Vector (RustGIS can't tell which tools measure). Make a layer of the part in one UTM zone (within about 6° of its central meridian) with Make Layer From Selected Features (`select.layerFromSelection`; a selection alone is staged in the zone of its whole layer) and run the tool on it, one zone at a time; or, on the desktop or command line, export the layers in one projected system that suits the whole area (an equal-area one for areas) with `share.exportLayer` and \"crs\", and run the tool on the exported files by their paths, which are passed in their own system";
    // The issue's zones and lakes, 69°E to 94°E at 22°N–23°N: zone 44N, 13° from its meridian.
    // Lengths there come out 2.22% too large and areas 4.49% (Snyder's series for the ellipsoid's
    // transverse Mercator scale), said rounded up: refused.
    assert_eq!(
        refused(e(69.0, 22.0, 94.0, 23.0)),
        format!(
            "refused: {staged} 44N (EPSG:32644), the zone around their centre, but the data reach 13.0° from its central meridian (81°E), where a tool that measures on the plane measures lengths up to 2.3% and areas up to 4.5% too large, {way_out}"
        )
    );
    // The west zone alone is in its own zone, near its meridian: only the zone is said, as no loss.
    assert_eq!(note(e(69.0, 22.0, 70.0, 23.0)).as_deref(), Some(&*format!("{staged} 42N (EPSG:32642), the zone around their centre")));
    assert_eq!(code(e(69.0, 22.0, 70.0, 23.0)), Some(None));
    // On the equator, 5.5° from the meridian (75°W) is within half a percent (0.43%); 6° isn't
    // (0.51%, areas 1.03%).
    assert_eq!(note(e(-80.5, -1.0, -75.0, 1.0)).as_deref(), Some(&*format!("{staged} 18N (EPSG:32618), the zone around their centre")));
    assert_eq!(
        refused(e(-81.0, -1.0, -75.0, 1.0)),
        format!(
            "refused: {staged} 18N (EPSG:32618), the zone around their centre, but the data reach 6.0° from its central meridian (75°W), where a tool that measures on the plane measures lengths up to 0.6% and areas up to 1.1% too large, {way_out}"
        )
    );
    // Measured at the latitude nearest the equator: 10°, not 40° (2.52%, 5.11%).
    assert!(refused(e(68.0, 10.0, 94.0, 40.0)).contains("13.0° from its central meridian (81°E), where a tool that measures on the plane measures lengths up to 2.6% and areas up to 5.2% too large"));
    // South of the equator, likewise.
    assert!(refused(e(68.0, -30.0, 94.0, -22.0)).starts_with(&format!("refused: {staged} 44S (EPSG:32744)")));
    // Across the equator, measured on it (2.61%, 5.28%).
    assert!(refused(e(68.0, -30.0, 94.0, 22.0)).contains("lengths up to 2.7% and areas up to 5.3% too large"));
    // Wider than 40° of longitude, longitude/latitude; no data, nothing.
    assert_eq!(
        note(e(-100.0, 0.0, -50.0, 10.0)).as_deref(),
        Some(
            "the map's vector layers are kept in WGS 84 longitude/latitude, as their extent spans more than 40° of longitude (or crosses 180°), too wide for one UTM zone: a tool that measures on the plane measures them in degrees"
        )
    );
    assert_eq!(code(e(-100.0, 0.0, -50.0, 10.0)), Some(None));
    assert_eq!(note(Extent::EMPTY), None);
    // Latitudes past 90°, from a file that isn't longitude/latitude, can't be converted: the scale
    // is said to be unknown, as no loss.
    assert_eq!(
        note(e(69.0, 91.0, 70.0, 95.0)).as_deref(),
        Some(&*format!(
            "{staged} 42N (EPSG:32642), the zone around their centre; the zone's scale where the data reach farthest from its central meridian couldn't be measured, so a tool that measures on the plane may measure them too large"
        ))
    );
    assert_eq!(code(e(69.0, 91.0, 70.0, 95.0)), Some(None));

    // A run's messages start with it, under the tool's name; with a raster input, the vector
    // layers are staged in the raster's own system, and nothing is said. It says how the run was
    // set up, not what it gave, so a run that gives nothing else still says it gave no output.
    let f = Fixture::new();
    let manifest = json!({
        "id": "extract_values", "display_name": "Extract Values", "category": "Raster", "summary": "",
        "params": [
            {"name": "raster", "io_role": "input", "data_kind": "raster", "schema": {"kind": "input"}},
            {"name": "points", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    let run = |inputs: &Fixture, params: Value, lines: &[&str]| {
        let params = rustgis_analysis::resolve_params(&spec, &params).unwrap();
        let job = prepare_with(&spec, &meta, inputs, &params).unwrap();
        finish(&job, &mut [], &lines.iter().map(|l| l.to_string()).collect::<Vec<_>>(), None)
    };
    let zone = format!("Extract Values: {staged} 17N (EPSG:32617), the zone around their centre");
    let nothing = "Extract Values finished without output";
    assert_eq!(run(&f, json!({"points": "pts"}), &[]).messages, [zone.as_str(), nothing]);
    assert_eq!(run(&f, json!({"points": "pts"}), &["Done."]).messages, [zone.as_str(), "Done."]);
    assert_eq!(run(&f, json!({"points": "pts", "raster": "dem"}), &[]).messages, [nothing]);
    assert_eq!(run(&f, json!({"points": "pts", "raster": "dem"}), &["Done."]).messages, ["Done."]);
    // A layer given as a table is written as CSV in longitude/latitude, not staged in a zone, so
    // nothing is said of it.
    let table = json!({
        "id": "join_table", "display_name": "Join Table", "category": "Data", "summary": "",
        "params": [
            {"name": "rows", "io_role": "input", "data_kind": "table", "required": true, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "table", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (table_spec, table_meta) = spec_of(&table).unwrap();
    let params = rustgis_analysis::resolve_params(&table_spec, &json!({"rows": "pts"})).unwrap();
    let job = prepare_with(&table_spec, &table_meta, &f, &params).unwrap();
    assert!(job.files.iter().any(|(n, _)| n.ends_with(".csv")), "{:?}", job.files.iter().map(|(n, _)| n).collect::<Vec<_>>());
    assert_eq!(finish(&job, &mut [], &[], None).messages, ["Join Table finished without output"]);
    // Nor does it pull the zone: a table layer 60° east of the points leaves them in 17N, around
    // their own centre, as the note says, not in longitude/latitude for both.
    struct Two {
        points: Dataset,
        far: Dataset,
    }
    impl Inputs for Two {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            match layer {
                "pts" => Some(&self.points),
                "far" => Some(&self.far),
                _ => None,
            }
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, _: &str) -> Option<RasterInput<'_>> {
            None
        }
    }
    let Some(Geometry::Point(near)) = f.points.features.first().and_then(|f| f.geometry.clone()) else { panic!() };
    let mut far = Dataset::new("far", rustgis_data::GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    let place = Coord::new(near.x + 60.0, near.y);
    far.features.push_row(Feature::new(1, Some(Geometry::Point(place)), vec![rustgis_data::Value::Int(1)]));
    let two = Two { points: f.points.clone(), far };
    let both = json!({
        "id": "join_points", "display_name": "Join Points", "category": "Data", "summary": "",
        "params": [
            {"name": "rows", "io_role": "input", "data_kind": "table", "required": true, "schema": {"kind": "input"}},
            {"name": "points", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (both_spec, both_meta) = spec_of(&both).unwrap();
    let params = rustgis_analysis::resolve_params(&both_spec, &json!({"rows": "far", "points": "pts"})).unwrap();
    let job = prepare_with(&both_spec, &both_meta, &two, &params).unwrap();
    assert_eq!(job.crs, Crs::from_epsg(32617).unwrap());
    assert_eq!(
        finish(&job, &mut [], &[], None).messages,
        [format!("Join Points: {staged} 17N (EPSG:32617), the zone around their centre"), "Join Points finished without output".into()]
    );
    // It comes before what staging found, which, as before, counts as something said.
    let job = Job {
        tool: "extract_values".into(),
        name: "Extract Values".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: Vec::new(),
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: vec![Note::plain("pts: 1 feature left out")],
        tables: Vec::new(),
        staging: Some(Note::plain("staged")),
    };
    assert_eq!(finish(&job, &mut [], &[], None).messages, ["staged", "pts: 1 feature left out"]);
}

/// The issue's runs (#4195): Summarize Within on zones and lakes 25° wide is refused before anything
/// is staged, saying how far they reach and how to proceed; 1° wide, it runs as before; and the way
/// out, the data in one projected system given by their files' paths, is passed as it is.
#[test]
fn a_run_too_wide_for_one_zone_is_refused_with_a_way_out() {
    /// Layers, and the rows selected in them (by layer name).
    struct Layers(Vec<Dataset>, Vec<(&'static str, Vec<usize>)>);
    impl Inputs for Layers {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            self.0.iter().find(|d| d.name == layer)
        }
        fn selection(&self, layer: &str) -> &[usize] {
            self.1.iter().find(|(n, _)| *n == layer).map_or(&[], |(_, rows)| rows.as_slice())
        }
    }
    // Squares at 22°N, each `size`° wide, their west edges at `wests`, in longitude/latitude as a
    // run is given them.
    let squares = |name: &str, wests: &[f64], size: f64| {
        let mut ds = Dataset::new(name, rustgis_data::GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
        for (i, &w) in wests.iter().enumerate() {
            let ring = vec![
                Coord::new(w, 22.0),
                Coord::new(w + size, 22.0),
                Coord::new(w + size, 22.0 + size),
                Coord::new(w, 22.0 + size),
                Coord::new(w, 22.0),
            ];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![rustgis_data::Value::Int(i as i64 + 1)]);
        }
        ds
    };
    let manifest = |id: &str, name: &str, inputs: &[&str]| {
        let mut params: Vec<Value> = inputs
            .iter()
            .map(|p| json!({"name": p, "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}}))
            .collect();
        params.push(json!({"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}));
        json!({"id": id, "display_name": name, "category": "Vector", "summary": "", "params": params})
    };
    let (spec, meta) = spec_of(&manifest("summarize_within", "Summarize Within", &["polygons", "input"])).unwrap();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"polygons": "zones", "input": "lakes"})).unwrap();
    let run = |layers: &Layers| prepare_with(&spec, &meta, layers, &params);
    let wide = || Layers(vec![squares("zones", &[69.0, 81.0, 93.0], 1.0), squares("lakes", &[69.25, 81.25, 93.25], 0.5)], Vec::new());

    // 25° wide, in longitude/latitude: refused, with nothing staged or run.
    let error = run(&wide()).unwrap_err();
    assert!(
        error.starts_with(
            "Summarize Within: refused: the map's vector layers are staged in WGS 84 / UTM zone 44N (EPSG:32644), the zone around their centre, but the data reach 13.0° from its central meridian (81°E), where a tool that measures on the plane measures lengths up to 2.3% and areas up to 4.5% too large, more than the 0.5% in length allowed for a GeoLibre tool other than Reproject Vector"
        ),
        "{error}"
    );
    assert!(error.contains("`select.layerFromSelection`") && error.contains("one projected system that suits the whole area"), "{error}");
    // 1° wide: runs as before, staged in its zone, saying so.
    let narrow = Layers(vec![squares("zones", &[69.0], 1.0), squares("lakes", &[69.25], 0.5)], Vec::new());
    let job = run(&narrow).unwrap();
    assert_eq!(job.crs, Crs::from_epsg(32642).unwrap());
    assert_eq!(job.files.len(), 2);
    let said = finish(&job, &mut [], &[], None).messages;
    assert_eq!(
        said.first().map(String::as_str),
        Some("Summarize Within: the map's vector layers are staged in WGS 84 / UTM zone 42N (EPSG:32642), the zone around their centre")
    );

    // The way out: the same data exported in one projected system that suits the whole area, and
    // given by their paths, are passed as they are, in that system, with no refusal.
    let dir = std::env::temp_dir().join(format!("rustgis-4195-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |name: &str| {
        let path = dir.join(format!("{name}.geojson"));
        std::fs::write(&path, br#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        path.display().to_string()
    };
    let (zones, lakes) = (file("zones"), file("lakes"));
    let by_path = rustgis_analysis::resolve_params(&spec, &json!({"polygons": zones, "input": lakes})).unwrap();
    let job = prepare_with(&spec, &meta, &wide(), &by_path);
    let _ = std::fs::remove_dir_all(&dir);
    let job = job.unwrap();
    assert!(job.files.is_empty(), "nothing staged");
    assert_eq!(job.args("/work").first(), Some(&("polygons".to_string(), json!(zones))));
    assert_eq!(finish(&job, &mut [], &[], None).messages, ["Summarize Within finished without output"]);

    // A selection of the wide layers near the zone's meridian (81°E) is staged in the zone of the
    // whole layers, 44N, as before, and runs: how far the data reach is measured over what is
    // staged, not over features the run leaves out.
    let mut selected = wide();
    selected.1 = vec![("zones", vec![1]), ("lakes", vec![1])];
    let job = run(&selected).unwrap();
    assert_eq!(job.crs, Crs::from_epsg(32644).unwrap());
    let r = finish(&job, &mut [], &[], None);
    assert!(r.losses.is_empty(), "{:?}", r.losses);
    assert_eq!(
        r.messages.first().map(String::as_str),
        Some("Summarize Within: the map's vector layers are staged in WGS 84 / UTM zone 44N (EPSG:32644), the zone around their centre")
    );
    // A selection far from that meridian (69°E) is still refused, by its own reach (12°, not 13°).
    selected.1 = vec![("zones", vec![0]), ("lakes", vec![0])];
    let error = run(&selected).unwrap_err();
    assert!(error.contains("the data reach 12.0° from its central meridian (81°E)"), "{error}");

    // Reproject Vector converts rather than measures: never refused.
    let (spec, meta) = spec_of(&manifest("reproject_vector", "Reproject Vector", &["input"])).unwrap();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"input": "lakes"})).unwrap();
    let job = prepare_with(&spec, &meta, &wide(), &params).unwrap();
    assert_eq!(job.crs, Crs::from_epsg(32644).unwrap());
    assert_eq!(
        finish(&job, &mut [], &[], None).messages.first().map(String::as_str),
        Some("Reproject Vector: the map's vector layers are staged in WGS 84 / UTM zone 44N (EPSG:32644), the zone around their centre")
    );
}

/// Mosaic's summary from runner 1.8.3 says it blends where its inputs overlap, but it keeps one
/// input's cells there (#4239): RustGIS gives its own while the runner's says so.
#[test]
fn mosaic_says_it_keeps_one_inputs_cells_where_they_overlap() {
    let said = |id: &str, summary: &str| {
        let m = json!({"id": id, "display_name": "Mosaic", "category": "Remote Sensing", "summary": summary, "params": []});
        spec_of(&m).unwrap().0.summary
    };
    // Part of runner 1.8.3's summary, as the issue quotes it.
    let runner = "applies weighted blending (Feather blending or exponential weighting) across overlap regions. Overlapping pixels are blended using distance-weighted averaging from raster edges, creating smooth transitions while preserving interior pixel accuracy.";
    let own = said("mosaic", runner);
    assert!(own.contains("without blending") && own.contains("Mosaic With Feathering"), "{own}");
    // Whole in MCP `search_tools`, which cuts a summary at 200 characters.
    assert!(own.chars().count() <= 200, "{own}");
    assert!(!own.contains("weighted blending"), "{own}");
    // A runner whose summary no longer says it blends (only where to) is shown as it is, as is
    // another tool's.
    let fixed = "Mosaics two or more rasters; use Mosaic With Feathering to blend the seam.";
    assert_eq!(said("mosaic", fixed), fixed);
    assert_eq!(said("mosaic_with_feathering", runner), runner);
    // A language pack's text for the runner's summary isn't given for RustGIS's own.
    assert!(is_own_summary(own) && !is_own_summary(runner));
}

/// JSON arrays on `FieldNames` options (`*_fields`, `fields`) are joined with `,`; malformed
/// arrays and arrays on non-`FieldNames` scalar options are refused naming the parameter, while
/// multi-layer inputs keep joining with `;` (#4519).
#[test]
fn field_names_arrays_join_with_commas_and_other_option_arrays_are_refused() {
    let f = Fixture::new();
    let manifest = json!({
        "id": "ols_regression", "display_name": "OLS Regression", "category": "Statistics", "summary": "",
        "defaults": {"fields": "x1,id", "colour": [255, 255, 255, 255]},
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "rasters", "io_role": "input", "data_kind": "raster", "required": false, "schema": {"kind": "input", "cardinality": "many"}},
            {"name": "dependent_field", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "explanatory_fields", "data_kind": "string", "required": true, "schema": {"kind": "string"}},
            {"name": "fields", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "distance", "data_kind": "number", "required": false, "schema": {"kind": "scalar"}},
            {"name": "units", "data_kind": "string", "required": false,
             "schema": {"kind": "enum", "options": [{"value": "meters"}, {"value": "km"}]}},
            {"name": "standardize", "data_kind": "bool", "required": false, "schema": {"kind": "bool"}},
            {"name": "colour", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    let prepare_job = |params: Value| {
        let params = rustgis_analysis::resolve_params(&spec, &params)?;
        prepare_with(&spec, &meta, &f, &params)
    };

    // FieldNames array joins with `,` and trims whitespace; single-string form stays unchanged.
    for given in [json!(["x1", "id"]), json!([" x1 ", " id "]), json!("x1,id")] {
        let j = prepare_job(json!({"input": "pts", "explanatory_fields": given})).unwrap();
        assert_eq!(
            j.argv("/work"),
            ["--input=/work/in0-pts.geojson", "--explanatory_fields=x1,id", "--output=/work/output.parquet"],
            "{given}"
        );
    }
    // Single-element array produces the single name; an array matching a string default is omitted.
    let j = prepare_job(json!({"input": "pts", "explanatory_fields": ["x1"], "fields": ["x1", "id"]})).unwrap();
    assert_eq!(j.argv("/work"), ["--input=/work/in0-pts.geojson", "--explanatory_fields=x1", "--output=/work/output.parquet"]);

    // Malformed arrays on a FieldNames param are refused with the parameter name and accepted form.
    for bad in [json!(["x1", 3]), json!([{"a": 1}]), json!([["x1"]]), json!(["x1", "  "]), json!([""]), json!([])] {
        let err = prepare_job(json!({"input": "pts", "explanatory_fields": bad})).unwrap_err();
        assert!(err.contains("explanatory_fields") && err.contains("separated by commas"), "{bad}: {err}");
    }
    // A name holding the separator would run as two fields, so it is refused, naming the rule.
    for bad in [json!(["a,b"]), json!(["x1", "a;b"])] {
        let err = prepare_job(json!({"input": "pts", "explanatory_fields": bad})).unwrap_err();
        assert!(err.contains("explanatory_fields") && err.contains("separator"), "{bad}: {err}");
    }

    // Arrays on non-FieldNames scalar options are refused with the parameter name.
    // Call `prepare_with` directly, as a registered GeoLibre tool does: `resolve_params` treats an
    // unregistered spec as built-in and checks Choice/Bool itself.
    for (param, bad) in [
        ("dependent_field", json!(["y1", "y2"])),
        ("distance", json!([10, 20])),
        ("units", json!(["meters"])),
        ("standardize", json!([true])),
    ] {
        let err = prepare_with(&spec, &meta, &f, &json!({"input": "pts", "explanatory_fields": "x1", param: bad})).unwrap_err();
        assert!(err.contains(param) && err.contains("not a list"), "{param}={bad}: {err}");
    }
    // An option whose manifest default is itself a list (a colour) still takes a list, as before.
    let colour = prepare_with(&spec, &meta, &f, &json!({"input": "pts", "explanatory_fields": "x1", "colour": [0, 0, 0, 255]})).unwrap();
    assert!(colour.argv("/work").iter().any(|a| a == "--colour=[0,0,0,255]"), "{:?}", colour.argv("/work"));

    // Multi-input layers given as an array still stage and join with `;`, and scalar defaults work.
    let multi = prepare_job(json!({
        "input": "pts",
        "rasters": ["dem", "embedded"],
        "explanatory_fields": ["x1", "id"],
        "distance": 10.5,
        "standardize": true
    }))
    .unwrap();
    assert_eq!(
        multi.argv("/work"),
        [
            "--input=/work/in0-pts.geojson",
            "--rasters=/work/in1-dem.tif;/work/in2-embedded.tif",
            "--explanatory_fields=x1,id",
            "--distance=10.5",
            "--standardize=true",
            "--output=/work/output.parquet",
        ]
    );
}

/// A text option can hold JSON that comma-separated text can't say, such as the matrix of
/// `pairwise_comparison_weights`: a list of lists or of objects goes to the runner as JSON.
#[test]
fn option_arrays_of_lists_or_objects_go_through_as_json() {
    let f = Fixture::new();
    let manifest = json!({
        "id": "pairwise_comparison_weights", "display_name": "Pairwise Comparison Weights", "category": "Statistics", "summary": "",
        "defaults": {},
        "params": [
            {"name": "matrix", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "distance", "data_kind": "number", "required": false, "schema": {"kind": "scalar"}},
            {"name": "standardize", "data_kind": "bool", "required": false, "schema": {"kind": "bool"}},
            {"name": "method", "data_kind": "string", "required": false, "schema": {"kind": "enum", "options": [{"value": "eigen"}]}},
            {"name": "class_field", "data_kind": "string", "required": false, "schema": {"kind": "string"}},
            {"name": "output", "io_role": "output", "data_kind": "table", "required": false, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&manifest).unwrap();
    for (given, sent) in [
        (json!([[1, 3], [0.333, 1]]), "--matrix=[[1,3],[0.333,1]]"),
        (json!([{"prefix": "a"}]), r#"--matrix=[{"prefix":"a"}]"#),
        (json!([1, [2]]), "--matrix=[1,[2]]"),
        (json!("[[1,3],[0.333,1]]"), "--matrix=[[1,3],[0.333,1]]"),
    ] {
        let job = prepare_with(&spec, &meta, &f, &json!({"matrix": given})).unwrap();
        assert!(job.argv("/work").iter().any(|a| a == sent), "{given}: {:?}", job.argv("/work"));
    }
    // A flat list has a text form, and a number, a yes/no, a choice or a field never takes a list.
    for (param, bad) in [
        ("matrix", json!([1, 3])),
        ("distance", json!([[10]])),
        ("standardize", json!([[true]])),
        ("method", json!([["eigen"]])),
        ("class_field", json!([["kind"]])),
    ] {
        let err = prepare_with(&spec, &meta, &f, &json!({param: bad})).unwrap_err();
        assert!(err.contains(param) && err.contains("not a list"), "{param}={bad}: {err}");
    }
}

/// Generalized Linear Regression's report holds a model block of 3 columns, then a term block of
/// 6 (#4501). Read as one CSV, the terms lost their statistic, probability and VIF; each block is
/// now its own table, under its own header, with every value, and nothing is said lost.
#[test]
fn a_report_of_tables_of_different_widths_keeps_every_column() {
    let job = Job {
        tool: "generalized_linear_regression".into(),
        name: "Generalized Linear Regression".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("report.csv".into(), "glr report".into())],
        crs: Crs::from_epsg(31983).unwrap(),
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    // As the runner's `report_csv` writes it (1.8.3): fourteen model rows, then the terms, the
    // Intercept's VIF written as NaN. The same with Windows line ends, an empty VIF and numbers
    // written in full (`9.9e-31`).
    let model = "section,name,value\nmodel,family,gaussian\nmodel,observations,50\nmodel,terms,3\nmodel,aic,150.204\n\
model,aicc,151.093\nmodel,log_likelihood,-71.102\nmodel,deviance,44.5\nmodel,null_deviance,849.6\nmodel,r2,0.947594\n\
model,adjusted_r2,0.945364\nmodel,residual_ss,44.5\nkoenker,statistic,1.204\nkoenker,df,2\nkoenker,probability,0.547\n";
    let terms = "term,coefficient,std_error,statistic,probability,vif\n\
Intercept,2.52181603,1.01745244,2.479000,0.016800,NaN\n\
a,1.98638761,0.07181598,27.659000,9.9e-31,1.024146\n\
b,-1.42175201,0.12489157,-11.384000,4.1e-15,1.024146\n";
    for report in [format!("{model}{terms}"), format!("{model}{}", terms.replace("NaN", "")).replace('\n', "\r\n")] {
        check_glr_report(&job, &report);
    }
    // With a table of the term block's name in the project, the block doesn't take it (#5183).
    let held = Job { tables: vec!["glr report term".into()], ..job };
    let r = finish(&held, &mut [("report.csv".into(), format!("{model}{terms}").into_bytes())], &[], None);
    let Output::Layers(layers) = r.output else { panic!("expected tables") };
    let [_, OutputLayer::Table(terms)] = layers.as_slice() else { panic!("{layers:?}") };
    assert_eq!(terms.name, "glr report 2");
}

fn check_glr_report(job: &Job, report: &str) {
    assert_eq!(csv_blocks(report.as_bytes()).unwrap().len(), 2, "the report is split in two");
    let r = finish(job, &mut [("report.csv".into(), report.as_bytes().to_vec())], &[], None);
    // The Intercept's VIF the runner writes as NaN is read as empty, which is said.
    if report.contains("NaN") {
        let [loss] = r.losses.as_slice() else { panic!("{:?}", r.losses) };
        assert_eq!(loss.code, LossCode::DroppedValue);
        assert_eq!(loss.text, "glr report: 1 value the tool wrote as NaN or infinite in a column of numbers, read as empty");
    } else {
        assert!(r.losses.is_empty(), "{:?}", r.losses);
    }
    assert_eq!(
        r.messages,
        ["glr report: the report holds 2 tables of different widths, 2 read under their own headers: 'glr report', 'glr report term'"]
    );
    let Output::Layers(layers) = r.output else { panic!("expected tables") };
    let [OutputLayer::Table(model), OutputLayer::Table(terms)] = layers.as_slice() else { panic!("{layers:?}") };
    assert_eq!(model.name, "glr report");
    assert_eq!(model.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["section", "name", "value"]);
    assert_eq!(model.features.len(), 14);
    assert_eq!(model.features.value(13, 1), &rustgis_data::Value::Text("probability".into()));
    assert_eq!(terms.name, "glr report term");
    assert_eq!(
        terms.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
        ["term", "coefficient", "std_error", "statistic", "probability", "vif"]
    );
    assert_eq!(terms.features.len(), 3);
    let num = |row: usize, col: usize| terms.features.value(row, col).as_f64();
    assert_eq!(terms.features.value(0, 0), &rustgis_data::Value::Text("Intercept".into()));
    assert_eq!(num(0, 1), Some(2.52181603));
    assert_eq!(num(0, 2), Some(1.01745244));
    assert_eq!(num(0, 3), Some(2.479));
    assert_eq!(num(0, 4), Some(0.0168));
    assert!(terms.features.value(0, 5).is_null(), "{:?}", terms.features.value(0, 5));
    assert_eq!(num(1, 3), Some(27.659));
    assert_eq!(num(1, 4), Some(9.9e-31));
    assert_eq!(num(1, 5), Some(1.024146));
    assert_eq!(num(2, 1), Some(-1.42175201));
    assert_eq!(num(2, 3), Some(-11.384));
    assert_eq!(num(2, 4), Some(4.1e-15));
    assert_eq!(num(2, 5), Some(1.024146));
}

/// A CSV of one width, with quoted commas and line breaks, and one with a ragged row (coming back
/// to its width), are each one block, read as any CSV is: the split is only for distinct widths.
#[test]
fn csv_blocks_split_only_where_the_width_changes_for_good() {
    assert_eq!(csv_blocks(b"a,b\n1,2\n3,4\n").unwrap(), vec![0..12]);
    let quoted = b"a,b\n\"x,y\",2\n\"line\nbreak, too\",3\n";
    assert_eq!(csv_blocks(quoted).unwrap(), vec![0..quoted.len()]);
    let ragged = b"a,b,c\n1,2,3\n4,5\n6,7,8\n";
    assert_eq!(csv_blocks(ragged).unwrap(), vec![0..ragged.len()]);
    assert_eq!(csv_blocks(b"").unwrap(), vec![0..0]);
    let two = b"a,b\n1,2\n\nc,d,e\n3,4,5";
    assert_eq!(csv_blocks(two).unwrap(), [0..9, 9..two.len()]);
    // Rows that change width for good partway are one table: the first of the new width is a
    // row, not a header (a number in it, or nothing under it, or the first table has no row).
    for permanent in [
        &b"a,b,c\n1,2,3\n4,5,6,7\n8,9,10,11\n"[..],
        b"a,b,c\n1,2,3\nx,y,z,w\n",
        b"a,b,c\nx,y,z,w\n1,2,3,4\n",
        b"a,b,c\n1,2,3\nx,,,\n4,5,6,7\n",
    ] {
        assert_eq!(csv_blocks(permanent).unwrap(), vec![0..permanent.len()], "{}", String::from_utf8_lossy(permanent));
    }
    // A header that says its names in quotes, as some writers do, is still one.
    let quoted_header = b"a,b\n1,2\n\"t\",\"x\",\"y\"\nq,3,4\n";
    assert_eq!(csv_blocks(quoted_header).unwrap(), [0..8, 8..quoted_header.len()]);
    // A later block whose first cell is empty, or names a table already added, is numbered.
    assert_eq!(block_name("r", b",x,y\n", &(0..5), &["r".into()], &[]), "r 2");
    assert_eq!(block_name("r", b"t,x\n", &(0..4), &["r".into(), "r t".into()], &[]), "r 3");
    // A file of one width (a table output) reads as before: one table, nothing said.
    let job = Job {
        tool: "t".into(),
        name: "T".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("out.csv".into(), "Out".into())],
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let r = finish(&job, &mut [("out.csv".into(), ragged.to_vec())], &[], None);
    let Output::Layers(layers) = r.output else { panic!("expected a table") };
    assert!(matches!(layers.as_slice(), [OutputLayer::Table(t)] if t.name == "Out" && t.features.len() == 3), "{layers:?}");
    assert!(r.messages.iter().all(|m| !m.contains("tables of different widths")), "{:?}", r.messages);
}

/// Only a non-finite cell in a column of numbers is emptied, and the header and a text column
/// that says `NaN` are left as written.
#[test]
fn non_finite_cells_are_emptied_only_in_columns_of_numbers() {
    let mut text = b"a,b\n1,x\n2,NaN\n".to_vec();
    assert_eq!(non_finite_cells_emptied(&mut text).unwrap(), 0);
    assert_eq!(text, b"a,b\n1,x\n2,NaN\n");
    let mut csv = b"nan,name,v\r\nNaN,NaN,1\r\n2,\"x,\ny\",-inf\r\n\"3\",y,inf".to_vec();
    assert_eq!(non_finite_cells_emptied(&mut csv).unwrap(), 3);
    assert_eq!(String::from_utf8(csv).unwrap(), "nan,name,v\r\n,NaN,1\r\n2,\"x,\ny\",\r\n\"3\",y,");
    // A column with a cell that isn't UTF-8 (Latin-1 text) is text: its NaN stays, and the
    // output says no loss.
    let latin1 = b"v,name\n1,S\xe3o Paulo\n2,NaN\n".to_vec();
    let mut text = latin1.clone();
    assert_eq!(non_finite_cells_emptied(&mut text).unwrap(), 0);
    assert_eq!(text, latin1);
    let job = Job {
        tool: "t".into(),
        name: "T".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("out.csv".into(), "Out".into())],
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let r = finish(&job, &mut [("out.csv".into(), latin1)], &[], None);
    assert!(r.losses.iter().all(|l| !l.text.contains("NaN or infinite")), "{:?}", r.losses);
    // The only cell of a line stays a row.
    // Every spelling the runner may write, in any case, signed or not; nothing like them.
    for word in ["nan", "NaN", "-nan", "+NAN", "inf", "-Inf", "+inf", "Infinity", "-infinity", "+INFINITY"] {
        assert!(non_finite_cell(word), "{word}");
    }
    for word in ["", "n", "na", "infinit", "--inf", "+-nan", "nan1", "1", "-"] {
        assert!(!non_finite_cell(word), "{word}");
    }
    let mut one = b"v\r\nNaN\r\n1\ninf".to_vec();
    assert_eq!(non_finite_cells_emptied(&mut one).unwrap(), 2);
    assert_eq!(one, b"v\r\n\"\"\r\n1\n\"\"");
}

/// The passes over a staged CSV stop for Cancel, looked at once a MiB, and the output is said to
/// be cancelled rather than read; asked often enough, it is read.
#[test]
fn the_passes_over_a_staged_csv_stop_for_cancel() {
    /// Cancelled once asked `.0` times.
    struct CancelAfter(std::sync::atomic::AtomicUsize);
    impl rustgis_data::progress::Probe for CancelAfter {
        fn cancelled(&self) -> bool {
            let left = self.0.load(std::sync::atomic::Ordering::SeqCst);
            self.0.store(left.saturating_sub(1), std::sync::atomic::Ordering::SeqCst);
            left == 0
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }
    // Two and a half MiB with a NaN to empty: three looks in each of its four passes.
    let csv = format!("v\nNaN\n{}", "1\n".repeat(5 << 18));
    let job = Job {
        tool: "t".into(),
        name: "T".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("out.csv".into(), "Out".into())],
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let run = |asked: usize| {
        let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(CancelAfter(asked.into()))));
        finish(&job, &mut [("out.csv".into(), csv.clone().into_bytes())], &[], None)
    };
    for asked in [0, 2, 3, 5, 6, 8] {
        let r = run(asked);
        assert!(matches!(r.output, Output::Layers(ref l) if l.is_empty()), "{asked}: {:?}", r.output);
        assert!(r.messages.iter().any(|m| m.starts_with("Out:") && m.contains("cancel")), "{asked}: {:?}", r.messages);
    }
    let r = run(usize::MAX);
    let Output::Layers(layers) = r.output else { panic!("expected a table") };
    let [OutputLayer::Table(t)] = layers.as_slice() else { panic!("expected one table") };
    assert_eq!(t.features.len(), (5 << 18) + 1);
    assert!(t.features.value(0, 0).is_null(), "{:?}", t.features.value(0, 0));
    assert_eq!(t.features.value(1, 0), &rustgis_data::Value::Int(1));
    assert_eq!(r.losses.len(), 1, "{:?}", r.losses);
}

/// A report whose tables each hold a non-finite number gives one notice for the output with the
/// count of all of them; a table that can't be read is left out of the note and its emptied count,
/// and says why.
#[test]
fn a_split_report_says_its_emptied_values_once_and_lists_only_tables_read() {
    let job = Job {
        tool: "t".into(),
        name: "T".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("out.csv".into(), "Out".into())],
        crs: Crs::LonLat,
        own: None,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    };
    let report = "a,b\nx,NaN\ny,2\nterm,c,d\nz,inf,1\nw,NaN,2\n";
    let r = finish(&job, &mut [("out.csv".into(), report.as_bytes().to_vec())], &[], None);
    let [loss] = r.losses.as_slice() else { panic!("{:?}", r.losses) };
    assert_eq!(loss.code, LossCode::DroppedValue);
    assert_eq!(loss.text, "Out: 3 values the tool wrote as NaN or infinite in a column of numbers, read as empty");
    assert_eq!(r.messages, ["Out: the report holds 2 tables of different widths, 2 read under their own headers: 'Out', 'Out term'"]);
    // Cancelled while its second table is read, the first is kept and the note lists it alone;
    // the DroppedValue notice counts only the first table's emptied value even when cancellation
    // hits inside `load` after the second table's non-finite values were emptied.
    struct CancelAfter(std::sync::atomic::AtomicUsize);
    impl rustgis_data::progress::Probe for CancelAfter {
        fn cancelled(&self) -> bool {
            let left = self.0.load(std::sync::atomic::Ordering::SeqCst);
            self.0.store(left.saturating_sub(1), std::sync::atomic::Ordering::SeqCst);
            left == 0
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }
    let said: Vec<_> = (0..32)
        .map(|asked| {
            let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(CancelAfter(asked.into()))));
            let r = finish(&job, &mut [("out.csv".into(), report.as_bytes().to_vec())], &[], None);
            let Output::Layers(layers) = r.output else { panic!("expected tables") };
            (layers.len(), r.messages, r.losses)
        })
        .collect();
    let ones: Vec<_> = said.iter().filter(|(n, _, _)| *n == 1).collect();
    // `non_finite_cells_emptied` checks Cancel twice (count pass, rewrite pass); more than two
    // `n == 1` entries (with a full `n == 2` run after) means later entries cancelled inside `load`
    // after the second table's emptying had already returned.
    assert!(ones.len() > 2, "{said:?}");
    assert!(said.iter().any(|(n, _, _)| *n == 2), "{said:?}");
    for (n, _, losses) in &said {
        if *n == 0 {
            assert!(losses.is_empty(), "{losses:?}");
        }
    }
    for (_, messages, losses) in ones {
        assert!(messages.iter().any(|m| m.starts_with("Out term:") && m.contains("cancel")), "{messages:?}");
        assert!(
            messages.contains(&"Out: the report holds 2 tables of different widths, 1 read under its own header: 'Out'".to_string()),
            "{messages:?}"
        );
        let [loss] = losses.as_slice() else { panic!("{losses:?}") };
        assert_eq!(loss.code, LossCode::DroppedValue);
        assert_eq!(loss.text, "Out: 1 value the tool wrote as NaN or infinite in a column of numbers, read as empty");
    }
}

/// The systems #4504 is about (RD New, ED50, SAD69, Córrego Alegre), with the corner of a 1 km area.
const SHIFTED: [(u32, f64, f64); 4] =
    [(28992, 125_000.0, 480_000.0), (23031, 630_000.0, 5_797_000.0), (29193, 600_000.0, 7_800_000.0), (22523, 600_000.0, 7_800_000.0)];

/// The 100 m square in the middle of the area at `x`, `y` in `epsg`.
fn square(epsg: u32, x: f64, y: f64) -> Dataset {
    let crs = Crs::from_epsg(epsg).unwrap();
    let mut ds = Dataset::new("square", rustgis_data::GeometryType::Polygon, vec![Field::new("id", FieldType::Integer)]);
    (ds.held_in, ds.crs) = (crs, Some(crs));
    let at = |dx: f64, dy: f64| Coord::new(x + 450.0 + dx, y + 450.0 + dy);
    let ring = vec![at(0.0, 0.0), at(100.0, 0.0), at(100.0, 100.0), at(0.0, 100.0), at(0.0, 0.0)];
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![rustgis_data::Value::Int(7)]);
    ds
}

/// The same area as a raster of 10 m pixels: 2 in the square, 1 around it.
fn square_raster(epsg: u32, x: f64, y: f64) -> Raster {
    square_raster_in(Crs::from_epsg(epsg).unwrap(), x, y)
}

fn square_raster_in(crs: Crs, x: f64, y: f64) -> Raster {
    let gt = GeoTransform { origin_x: x, origin_y: y + 1000.0, pixel_width: 10.0, pixel_height: -10.0 };
    let inside = |i: usize| (45..55).contains(&(i % 100)) && (45..55).contains(&(i / 100));
    let band = (0..10_000).map(|i| if inside(i) { 2.0 } else { 1.0 }).collect();
    Raster::new("grid", 100, 100, vec![band], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
}

/// How far, in metres, the corners of the smallest feature of `ds` are from the square's, in `epsg`.
fn off_the_square(ds: &Dataset, epsg: u32, x: f64, y: f64) -> f64 {
    let ds = ds.in_crs(Crs::from_epsg(epsg).unwrap()).unwrap();
    let boxes = ds.features.rows().filter_map(|f| f.geometry().map(|g| g.extent()));
    let e = boxes.min_by(|a, b| a.width().total_cmp(&b.width())).unwrap();
    [e.min_x - x - 450.0, e.min_y - y - 450.0, e.max_x - x - 550.0, e.max_y - y - 550.0].into_iter().fold(0.0, |a, d| d.abs().max(a))
}

/// A map with one raster layer.
struct OneRaster(Raster);

impl Inputs for OneRaster {
    fn dataset(&self, _: &str) -> Option<&Dataset> {
        None
    }
    fn selection(&self, _: &str) -> &[usize] {
        &[]
    }
    fn raster(&self, layer: &str) -> Option<RasterInput<'_>> {
        (layer == "grid").then_some(RasterInput { raster: &self.0, path: None, embedded: None, header_only: false })
    }
}

/// A folder of the test's own, removed at its end.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("rustgis-4504-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn file(&self, name: &str) -> String {
        self.0.join(name).display().to_string()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A tool of one input of kind `data` and one vector output.
fn one_vector_output(id: &str, data: &str) -> (ToolSpec, Meta) {
    spec_of(&json!({"id": id, "display_name": label_of(id), "category": "Vector", "params": [
        {"name": "input", "io_role": "input", "data_kind": data, "required": true, "schema": {"kind": "input"}},
        {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
    ]}))
    .unwrap()
}

/// The runner writes GeoJSON in longitude/latitude without the datum shift, so a vector output of
/// data in another system than those RustGIS stages in is written as GeoParquet (#4504): of a
/// raster layer, of a layer staged in a WGS 84 UTM zone, whose GeoJSON comes back up to about 0.1 mm
/// away (#4195), or of a file named by its path, also one whose system isn't known. What is staged
/// in longitude/latitude, and Reproject Vector, keep GeoJSON.
#[test]
fn a_vector_output_is_geoparquet_where_the_runners_geojson_moves_it() {
    let dir = Scratch::new("ext");
    let ext = |id: &str, data: &str, inputs: &dyn Inputs, input: &str| {
        let (spec, meta) = one_vector_output(id, data);
        let job = prepare_with(&spec, &meta, inputs, &json!({"input": input})).unwrap();
        (job.outputs[0].0.clone(), job.own)
    };
    let (parquet, geojson) = ("output.parquet".to_string(), "output.geojson".to_string());
    let f = Fixture::new();
    assert_eq!(ext("polygonize", "raster", &f, "dem"), (parquet.clone(), Some(f.dem.crs)), "a raster in UTM 17N");
    assert_eq!(ext("buffer_vector", "vector", &f, "pts"), (parquet.clone(), Some(f.dem.crs)), "a layer, staged in UTM 17N");
    for (epsg, x, y) in SHIFTED {
        let crs = Crs::from_epsg(epsg);
        assert_eq!(ext("polygonize", "raster", &OneRaster(square_raster(epsg, x, y)), "grid"), (parquet.clone(), crs), "{epsg}");
        for kind in ["shp", "gpkg", "fgb", "parquet"] {
            let path = dir.file(&format!("s{epsg}.{kind}"));
            rustgis_data::io::write_path_in(&square(epsg, x, y), Path::new(&path), crs.unwrap()).unwrap();
            let (file, own) = ext("buffer_vector", "vector", &f, &path);
            assert_eq!(file, parquet, "{epsg} {kind}");
            let there = |c: Crs| c.transformer().unwrap().to_lonlat(Coord::new(x, y)).unwrap();
            assert!(wgs84_distance_m(there(own.unwrap()), there(crs.unwrap())) < 0.01, "{epsg} {kind}: {own:?}");
            assert_eq!(ext("reproject_vector", "vector", &f, &path).0, geojson, "{epsg} {kind}");
        }
        let path = dir.file(&format!("s{epsg}.tif"));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&square_raster(epsg, x, y), 0).unwrap()).unwrap();
        assert_eq!(ext("polygonize", "raster", &f, &path), (parquet.clone(), crs), "{epsg}");
    }
    // A file in UTM 23S on WGS 84, and one that doesn't say its system where RustGIS looks.
    let path = dir.file("utm.gpkg");
    rustgis_data::io::write_path_in(&square(32723, 600_000.0, 7_800_000.0), Path::new(&path), Crs::from_epsg(32723).unwrap()).unwrap();
    assert_eq!(ext("buffer_vector", "vector", &f, &path), (parquet.clone(), Crs::from_epsg(32723)));
    let path = dir.file("other.gml");
    std::fs::write(&path, "<gml/>").unwrap();
    assert_eq!(ext("buffer_vector", "vector", &f, &path), (parquet.clone(), None));
    // A GeoJSON is in longitude/latitude, but for one with a `crs`, here after its features.
    let path = dir.file("plain.geojson");
    std::fs::write(&path, br#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    assert_eq!(ext("buffer_vector", "vector", &f, &path), (geojson, Some(Crs::LonLat)));
    std::fs::write(&path, br#"{"type":"FeatureCollection","features":[],"crs":{}}"#).unwrap();
    assert_eq!(ext("buffer_vector", "vector", &f, &path), (parquet, None));
    // Also split between two of the blocks it is read in, and not in a longer name.
    for at in (1 << 20) - 6..=(1 << 20) {
        let text = |key: &str| format!("{{{}{key}:{{}}}}", " ".repeat(at));
        std::fs::write(&path, text("\"crs\"")).unwrap();
        assert_eq!(names_a_crs(Path::new(&path)), Some(true), "{at}");
        std::fs::write(&path, text("\"crs2\"")).unwrap();
        assert_eq!(names_a_crs(Path::new(&path)), Some(false), "{at}");
    }
    // Cancel stops it.
    struct Cancelled;
    impl rustgis_data::progress::Probe for Cancelled {
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
        fn cancelled(&self) -> bool {
            true
        }
    }
    let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(Cancelled)));
    assert_eq!(names_a_crs(Path::new(&path)), None);
}

/// The job of a run whose inputs are all in `own`, with a vector output in GeoParquet.
fn parquet_job(own: Option<Crs>) -> Job {
    Job {
        tool: "t".into(),
        name: "T".into(),
        files: Vec::new(),
        args: Vec::new(),
        outputs: vec![("output.parquet".into(), "Out".into())],
        crs: own.unwrap_or(Crs::LonLat),
        own,
        first: None,
        notes: Vec::new(),
        tables: Vec::new(),
        staging: None,
    }
}

/// The only layer `job` reads back from `bytes`, and what was said.
fn read_parquet(job: &Job, bytes: &[u8]) -> (Dataset, Vec<String>, Vec<LossMessage>) {
    let r = finish(job, &mut [("output.parquet".into(), bytes.to_vec())], &[], None);
    let Output::Layers(mut layers) = r.output else { panic!("{:?}", r.output) };
    match (layers.pop(), layers.len()) {
        (Some(OutputLayer::Vector(ds) | OutputLayer::Table(ds)), 0) => (ds, r.messages, r.losses),
        other => panic!("{other:?} {:?} {:?}", r.messages, r.losses),
    }
}

/// A GeoParquet output is held as the tool wrote it, in its own system (#4504): its numbers are
/// untouched. Where the file names a system the reader can't use, or one of the same projection on
/// another datum than the inputs' (the runner takes the `.prj` of ED50 / UTM zone 32N for
/// EPSG:2077), it is the inputs'; one the tool was asked for, or converted to, is the file's.
#[test]
fn a_geoparquet_output_is_held_in_its_own_system() {
    let crs = |code: u32| Crs::from_epsg(code).unwrap();
    let written = |code: u32, x: f64, y: f64| rustgis_data::source::parquet::write_in(&square(code, x, y), crs(code)).unwrap();
    for (epsg, x, y) in SHIFTED {
        let (ds, messages, losses) = read_parquet(&parquet_job(Some(crs(epsg))), &written(epsg, x, y));
        assert_eq!((ds.coord_crs(), ds.crs), (crs(epsg), Some(crs(epsg))));
        assert_eq!(ds.features[0], square(epsg, x, y).features[0], "{epsg}: to the last bit");
        assert!(messages.is_empty() && losses.is_empty(), "{messages:?} {losses:?}");
    }
    // One in a WGS 84 UTM zone is held in longitude/latitude, as its GeoJSON was (#4195), at the
    // places the zone's numbers give, without a word.
    let (ds, messages, losses) = read_parquet(&parquet_job(Some(crs(32617))), &written(32617, 500_000.0, 4_000_000.0));
    assert_eq!((ds.coord_crs(), ds.crs), (Crs::LonLat, Some(Crs::LonLat)));
    let mut at = square(32617, 500_000.0, 4_000_000.0);
    at.hold_as(Crs::LonLat, Some(Crs::LonLat)).unwrap();
    assert_eq!(ds.features[0], at.features[0], "converted as RustGIS converts the zone's numbers");
    assert!(messages.is_empty() && losses.is_empty(), "{messages:?} {losses:?}");
    // A WGS 84 UTM zone the run explicitly asked for (Assign Projection, CSV Points To Vector)
    // stays in that zone as written.
    let assign_utm = Job {
        tool: "assign_projection_vector".into(),
        args: vec![("epsg".into(), Arg::Value(json!(32617)))],
        ..parquet_job(Some(crs(32617)))
    };
    let (ds, messages, losses) = read_parquet(&assign_utm, &written(32617, 500_000.0, 4_000_000.0));
    assert_eq!((ds.coord_crs(), ds.crs), (crs(32617), Some(crs(32617))));
    assert_eq!(ds.features[0], square(32617, 500_000.0, 4_000_000.0).features[0]);
    assert!(messages.is_empty() && losses.is_empty(), "{messages:?} {losses:?}");
    // One in a WGS 84 UTM zone with an unplaceable feature stays untouched in the zone, with its
    // loss, rather than converting earlier features partway.
    let mut partial = square(32617, 500_000.0, 4_000_000.0);
    partial.push(square(32617, 1e30, 1e30).features[0].geometry.clone(), vec![rustgis_data::Value::Int(2)]);
    let partial_bytes = rustgis_data::source::parquet::write_in(&partial, crs(32617)).unwrap();
    let (ds, _, losses) = read_parquet(&parquet_job(Some(crs(32617))), &partial_bytes);
    assert_eq!((ds.coord_crs(), ds.crs), (crs(32617), Some(crs(32617))));
    assert_eq!(ds.features[0], partial.features[0], "earlier feature left in the zone");
    assert!(losses.iter().any(|l| l.code == LossCode::DroppedGeometry), "{losses:?}");
    // Cancelling during the row-by-row UTM conversion discards the output rather than returning
    // partially converted geometry.
    let mut many = square(32617, 500_000.0, 4_000_000.0);
    let geom = many.features[0].geometry.clone();
    for i in 1..300 {
        many.push(geom.clone(), vec![rustgis_data::Value::Int(i)]);
    }
    let many_bytes = rustgis_data::source::parquet::write_in(&many, crs(32617)).unwrap();
    struct CountChecks(std::sync::atomic::AtomicUsize);
    impl rustgis_data::progress::Probe for CountChecks {
        fn cancelled(&self) -> bool {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            false
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }
    let counter = std::sync::Arc::new(CountChecks(0.into()));
    {
        let _probe = rustgis_data::progress::install(Some(counter.clone()));
        let r = finish(&parquet_job(Some(crs(32617))), &mut [("output.parquet".into(), many_bytes.clone())], &[], None);
        let Output::Layers(layers) = r.output else { panic!("layers") };
        let [OutputLayer::Vector(ds)] = layers.as_slice() else { panic!("{layers:?}") };
        assert_eq!((ds.coord_crs(), ds.features.len()), (Crs::LonLat, 300));
    }
    let total_checks = counter.0.load(std::sync::atomic::Ordering::SeqCst);
    assert!(total_checks >= 3, "expected cancel checks in hold_in_lonlat_in_place: {total_checks}");
    struct CancelAfter(std::sync::atomic::AtomicUsize);
    impl rustgis_data::progress::Probe for CancelAfter {
        fn cancelled(&self) -> bool {
            let left = self.0.load(std::sync::atomic::Ordering::SeqCst);
            self.0.store(left.saturating_sub(1), std::sync::atomic::Ordering::SeqCst);
            left == 0
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }
    // Cancel on the final two checks (inside hold_in_lonlat_in_place): output is discarded.
    for asked in [total_checks - 2, total_checks - 1] {
        let _probe = rustgis_data::progress::install(Some(std::sync::Arc::new(CancelAfter(asked.into()))));
        let r = finish(&parquet_job(Some(crs(32617))), &mut [("output.parquet".into(), many_bytes.clone())], &[], None);
        let Output::Layers(layers) = r.output else { panic!("layers") };
        assert!(layers.is_empty(), "cancelled at check {asked}/{total_checks}: {layers:?}");
    }
    let (x, y) = (600_000.0, 5_500_000.0);
    // The inputs' system is ED50 / UTM zone 32N, and the file says ELD79's: a loss.
    let wrong = written(2077, x, y);
    let (ds, _, losses) = read_parquet(&parquet_job(Some(crs(23032))), &wrong);
    assert_eq!(ds.coord_crs(), crs(23032));
    assert!(matches!(losses.as_slice(), [l] if l.code == LossCode::AssumedCrs && l.text.contains("as EPSG:2077")), "{losses:?}");
    assert!(off_the_square(&ds, 23032, x, y) < 1e-6);
    // The run was given that code, or the inputs' system isn't known: the file's.
    let asked = Job { args: vec![("epsg".into(), Arg::Value(json!(2077)))], ..parquet_job(Some(crs(23032))) };
    assert_eq!(read_parquet(&asked, &wrong).0.coord_crs(), crs(2077));
    let distance = Job { args: vec![("distance".into(), Arg::Value(json!(2077)))], ..parquet_job(Some(crs(23032))) };
    assert_eq!(read_parquet(&distance, &wrong).0.coord_crs(), crs(23032));
    assert_eq!(read_parquet(&parquet_job(None), &wrong).0.coord_crs(), crs(2077));
    // Numbers the tool converted lie elsewhere in the inputs' system.
    assert_eq!(read_parquet(&parquet_job(Some(crs(29193))), &wrong).0.coord_crs(), crs(2077));

    // A code no catalog has (a GeoPackage's own srs_id): the inputs' system, as a loss; the reader's,
    // that it was read as longitude/latitude, is said where they have none.
    let mut unknown = written(29193, 600_000.0, 7_800_000.0);
    let text = b"\"code\":29193";
    let at: Vec<usize> = (0..unknown.len() - text.len()).filter(|&i| unknown[i..].starts_with(text)).collect();
    assert!(!at.is_empty());
    for i in at {
        unknown[i..i + text.len()].copy_from_slice(b"\"code\":99999");
    }
    let (ds, _, losses) = read_parquet(&parquet_job(Some(crs(29193))), &unknown);
    assert_eq!(ds.coord_crs(), crs(29193));
    assert!(matches!(losses.as_slice(), [l] if l.code == LossCode::AssumedCrs && l.text.contains("in its input's")), "{losses:?}");
    let (_, _, losses) = read_parquet(&parquet_job(None), &unknown);
    assert!(losses.iter().any(|l| l.code == LossCode::AssumedCrs), "{losses:?}");
}

/// An output without features, one whose rows have no geometry, and GeoJSON text a tool writes
/// whatever the name it is given (Delineate Depressions) read from `.parquet` as from `.geojson`.
#[test]
fn a_geoparquet_output_reads_as_a_geojson_one() {
    let sad = Crs::from_epsg(29193).unwrap();
    let job = parquet_job(Some(sad));
    let mut ds = square(29193, 600_000.0, 7_800_000.0);
    ds.features = Default::default();
    let empty = rustgis_data::source::parquet::write_in(&ds, sad).unwrap();
    let r = finish(&job, &mut [("output.parquet".into(), empty)], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if l.is_empty()), "{:?}", r.output);
    assert_eq!((r.messages, r.losses.len()), (vec!["T: the output 'Out' has no features, so no layer is added".to_string()], 0));
    ds.push(None, vec![rustgis_data::Value::Int(1)]);
    let rows = rustgis_data::source::parquet::write_in(&ds, sad).unwrap();
    let r = finish(&job, &mut [("output.parquet".into(), rows)], &[], None);
    assert!(matches!(r.output, Output::Layers(ref l) if matches!(l.as_slice(), [OutputLayer::Table(_)])), "{:?}", r.output);

    for member in ["", r#""crs":{"type":"name","properties":{"name":"EPSG:29193"}},"#] {
        let text = format!(
            r#"{{{member}"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"id":1}},"geometry":{{"type":"Point","coordinates":[600500,7800500]}}}}]}}"#
        );
        let (ds, messages, losses) = read_parquet(&job, text.as_bytes());
        assert_eq!((ds.coord_crs(), &ds.features[0].geometry), (sad, &Some(Geometry::Point(Coord::new(600_500.0, 7_800_500.0)))));
        assert!(messages.is_empty() && losses.is_empty(), "{messages:?} {losses:?}");
    }
}

/// A GeoParquet output that gives no system (a tool that drops its input's, as Non-Maximum
/// Suppression does) is taken to be in the inputs' own, as a loss; where the inputs' isn't known, the
/// notice to give it one stays. One whose numbers can't be in the inputs' system is longitude/latitude.
#[test]
fn a_geoparquet_output_without_a_system_is_in_the_inputs() {
    let unsaid = |epsg: u32, x: f64, y: f64| {
        let ds = Dataset { held_in: Crs::LonLat, crs: None, ..square(epsg, x, y) };
        rustgis_data::source::parquet::write_in(&ds, Crs::LonLat).unwrap()
    };
    let crs = |code: u32| Crs::from_epsg(code).unwrap();
    let metres = unsaid(29193, 600_000.0, 7_800_000.0);
    assert!(parquet_said_crs(&metres).is_none() && parquet_said_crs(b"PAR1").is_none());
    assert!(parquet_said_crs(&rustgis_data::source::parquet::write_in(&square(29193, 6e5, 7.8e6), crs(29193)).unwrap()).is_some());
    let (ds, messages, losses) = read_parquet(&parquet_job(Some(crs(29193))), &metres);
    assert_eq!((ds.coord_crs(), ds.crs), (crs(29193), Some(crs(29193))));
    assert!(off_the_square(&ds, 29193, 600_000.0, 7_800_000.0) < 1e-6);
    assert!(matches!(losses.as_slice(), [l] if l.code == LossCode::AssumedCrs) && messages.is_empty(), "{messages:?} {losses:?}");
    let (ds, messages, _) = read_parquet(&parquet_job(None), &metres);
    assert_eq!(ds.coord_crs(), Crs::LonLat);
    assert!(messages.iter().any(|m| m.contains("Define Projection")), "{messages:?}");
    // Degrees: SAD69's when that is the inputs' system, not when it is in metres.
    let mut point = Dataset::new("p", rustgis_data::GeometryType::Point, vec![]);
    point.push(Some(Geometry::Point(Coord::new(-45.0, -20.0))), vec![]);
    let degrees = rustgis_data::source::parquet::write_in(&point, Crs::LonLat).unwrap();
    assert_eq!(read_parquet(&parquet_job(Some(crs(4618))), &degrees).0.coord_crs(), crs(4618));
    assert_eq!(read_parquet(&parquet_job(Some(crs(29193))), &degrees).0.coord_crs(), Crs::LonLat);
}

/// A row whose geometry the GeoParquet reader refuses (a line of one vertex: a route to where it
/// starts) is left out, which is a loss with the count, never silent.
#[test]
fn a_geoparquet_outputs_unreadable_rows_are_a_loss() {
    let crs = Crs::from_epsg(29193).unwrap();
    let mut ds = Dataset::new("routes", rustgis_data::GeometryType::Polyline, vec![]);
    (ds.held_in, ds.crs) = (crs, Some(crs));
    let at = Coord::new(600_000.0, 7_800_000.0);
    ds.push(Some(Geometry::Line(vec![vec![at, Coord::new(600_100.0, 7_800_000.0)]])), vec![]);
    ds.push(Some(Geometry::Line(vec![vec![at]])), vec![]);
    let bytes = rustgis_data::source::parquet::write_in(&ds, crs).unwrap();
    let (back, _, losses) = read_parquet(&parquet_job(Some(crs)), &bytes);
    assert_eq!(back.features.len(), 1);
    let [loss] = losses.as_slice() else { panic!("{losses:?}") };
    assert_eq!(loss.code, LossCode::DroppedFeature);
    assert!(loss.text.starts_with("Out: 1 feature had a geometry that can't be read"), "{}", loss.text);
}

/// Reproject Vector on a file in SAD69 named by its path: the runner leaves the datum shift out, so
/// the layer is tens of metres off, and that is a loss with how far and the way out (#4504). Where the
/// runner does shift (RD New since 1.10.1) the output is where the file is, and nothing is said.
#[test]
fn reproject_vector_on_a_file_of_another_datum_is_a_loss() {
    let dir = Scratch::new("reproject");
    let f = Fixture::new();
    let (spec, meta) = one_vector_output("reproject_vector", "vector");
    let job_of = |input: &str| prepare_with(&spec, &meta, &f, &json!({"input": input}));
    for (epsg, x, y) in SHIFTED {
        let path = dir.file(&format!("s{epsg}.gpkg"));
        rustgis_data::io::write_path_in(&square(epsg, x, y), Path::new(&path), Crs::from_epsg(epsg).unwrap()).unwrap();
        let first = job_of(&path).unwrap().first.unwrap();
        let there = Crs::from_epsg(epsg).unwrap().transformer().unwrap().to_lonlat(Coord::new(x + 500.0, y + 500.0)).unwrap();
        assert!(wgs84_distance_m(first.center(), there) < 1.0, "{epsg}: {first:?}");
    }
    // The first point of `REPROJECTED`, where it is, and 60 m south of where it should be.
    let at = |y: f64| Job { first: Some(Extent::new(-0.3, y, -0.3, y)), ..reproject_job(json!(31983)) };
    for nothing in [0.0, 1.4] {
        assert!(reprojected(&at(53.7 + nothing / 111_320.0), REPROJECTED).2.is_empty(), "{nothing}");
    }
    // The same place on either side of 180 degrees.
    let edge = Job { first: Some(Extent::new(-180.0, 53.7, -180.0, 53.7)), ..reproject_job(json!(4326)) };
    let (ds, _, losses) = reprojected(&edge, &String::from_utf8_lossy(REPROJECTED).replace("-0.3", "180.0").into_bytes());
    assert!((ds.extent().max_x - 180.0).abs() < 1e-9 && losses.is_empty(), "{:?} {losses:?}", ds.extent());
    let (ds, _, losses) = reprojected(&at(53.7 + 60.0 / 111_320.0), REPROJECTED);
    assert_eq!(ds.coord_crs(), Crs::from_epsg(31983).unwrap());
    let [loss] = losses.as_slice() else { panic!("{losses:?}") };
    assert_eq!(loss.code, LossCode::ApproximatedDatum);
    assert!(loss.text.contains("without its datum shift, or only roughly, and places are about 60 m off: add the file"), "{}", loss.text);
    // A file in a system the runner holds right isn't looked at; one RustGIS can't open is a loss.
    let path = dir.file("utm.gpkg");
    rustgis_data::io::write_path_in(&square(32723, 6e5, 7.8e6), Path::new(&path), Crs::from_epsg(32723).unwrap()).unwrap();
    let job = job_of(&path).unwrap();
    assert!(job.first.is_none() && job.notes.is_empty(), "{:?}", job.notes);
    let path = dir.file("track.gpx");
    std::fs::write(&path, "<gpx/>").unwrap();
    assert!(job_of(&path).unwrap().notes.is_empty());
    // One without a feature has nothing to move.
    let path = dir.file("empty.gpkg");
    let mut empty = square(29193, 6e5, 7.8e6);
    empty.features = Default::default();
    rustgis_data::io::write_path_in(&empty, Path::new(&path), Crs::from_epsg(29193).unwrap()).unwrap();
    let job = job_of(&path).unwrap();
    assert!(job.first.is_none() && job.notes.is_empty(), "{:?}", job.notes);
    // One whose first place has none in longitude/latitude can't be compared.
    let path = dir.file("nowhere.gpkg");
    rustgis_data::io::write_path_in(&square(29193, 1e30, 1e30), Path::new(&path), Crs::from_epsg(29193).unwrap()).unwrap();
    let notes = job_of(&path).unwrap().notes;
    assert!(matches!(notes.as_slice(), [n] if n.loss == Some(LossCode::ApproximatedDatum)), "{notes:?}");
    // A pipe isn't waited for.
    #[cfg(unix)]
    {
        let path = dir.file("pipe.gpkg");
        assert!(std::process::Command::new("mkfifo").arg(&path).status().unwrap().success());
        let notes = job_of(&path).unwrap().notes;
        assert!(matches!(notes.as_slice(), [n] if n.loss == Some(LossCode::ApproximatedDatum)), "{notes:?}");
    }
    // One that doesn't say its system can't be compared.
    let path = dir.file("unsaid.shp");
    rustgis_data::io::write_path_in(&square(29193, 6e5, 7.8e6), Path::new(&path), Crs::from_epsg(29193).unwrap()).unwrap();
    assert!(job_of(&path).unwrap().first.is_some());
    std::fs::remove_file(dir.file("unsaid.prj")).unwrap();
    let job = job_of(&path).unwrap();
    assert!(job.first.is_none() && matches!(job.notes.as_slice(), [n] if n.loss == Some(LossCode::ApproximatedDatum)), "{:?}", job.notes);
    let path = dir.file("other.gml");
    std::fs::write(&path, "<gml/>").unwrap();
    let notes = job_of(&path).unwrap().notes;
    assert!(matches!(notes.as_slice(), [n] if n.loss == Some(LossCode::ApproximatedDatum)), "{notes:?}");
}

/// A system with no EPSG code is the output's too (#4504): as the file's own header gives it, also by
/// GeoKeys with a TOWGS84, and where RustGIS doesn't read the input's, by the WKT the runner writes,
/// which may have lost its datum: a loss. One that can't be read either is said as another.
#[test]
fn a_system_without_a_code_is_kept() {
    let dir = Scratch::new("wkt");
    let wkt = r#"PROJCS["Own Albers",GEOGCS["SAD69 own",DATUM["SAD69_own",SPHEROID["GRS 1967 Modified",6378160,298.25],TOWGS84[-67.35,3.88,-38.22,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["latitude_of_center",-12],PARAMETER["longitude_of_center",-54],PARAMETER["standard_parallel_1",-2],PARAMETER["standard_parallel_2",-22],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
    let own = rustgis_data::raster::wkt::crs_from_wkt(wkt).unwrap();
    assert_eq!(own.epsg(), 0, "{own:?}");
    let place = |c: Crs| c.transformer().unwrap().to_lonlat(Coord::new(9e5, -9e5)).unwrap();
    let path = dir.file("own.tif");
    let raster = square_raster_in(own, 9e5, -9e5);
    std::fs::write(&path, rustgis_data::raster::geotiff::write(&raster, 0).unwrap()).unwrap();
    assert!(wgs84_distance_m(place(path_crs(&path).unwrap()), place(own)) < 0.01);

    // As the runner writes it: a GeoParquet with the WKT for its system.
    let mut written = rustgis_data::source::parquet::write_in(&square(29193, 9e5, -9e5), Crs::from_epsg(29193).unwrap()).unwrap();
    let with = |crs: Value| geoparquet_with_crs(&written, &crs);
    let bare = wkt.replace(",TOWGS84[-67.35,3.88,-38.22,0,0,0,0]", "");
    let (ds, messages, losses) = read_parquet(&parquet_job(None), &with(json!({"wkt": bare})));
    let off = wgs84_distance_m(place(ds.coord_crs()), place(own));
    assert!((10.0..100.0).contains(&off), "{off} {:?}", ds.coord_crs());
    assert!(matches!(losses.as_slice(), [l] if l.code == LossCode::ApproximatedDatum) && messages.is_empty(), "{messages:?} {losses:?}");
    let (ds, _, losses) = read_parquet(&parquet_job(Some(own)), &with(json!({"wkt": bare})));
    assert_eq!((ds.coord_crs(), losses.len()), (own, 0));
    let (_, _, losses) = read_parquet(&parquet_job(None), &with(json!({"wkt": "?"})));
    assert!(losses.iter().any(|l| l.code == LossCode::AssumedCrs), "{losses:?}");
    // The primary column's, however the metadata is spaced, not the first one written.
    let geo = r#"{"columns": {"a": {"crs" : 1}, "g": {"crs" : 2}}, "primary_column": "g"}"#;
    let footer = [b"\x18\x03geo\x18\x47", geo.as_bytes()].concat();
    let file = [footer.as_slice(), &u32::try_from(footer.len()).unwrap().to_le_bytes(), b"PAR1"].concat();
    assert_eq!(parquet_said_crs(&file), Some(json!(2)));
    // Cut short, or not a GeoParquet, gives none and doesn't panic.
    written.truncate(written.len() / 2);
    assert!(parquet_said_crs(&written).is_none() && parquet_said_crs(b"PAR1").is_none());
}

/// A vector output of a raster comes back in its place (#4504) from a stand-in for the runner, which
/// writes what the real one does: in a `.geojson` the numbers in degrees of the raster's own datum,
/// as longitude/latitude, and in a `.parquet` the numbers as they are.
#[test]
fn a_vector_output_is_in_place_whatever_the_runner_shifts() {
    let (spec, meta) = one_vector_output("raster_to_vector_polygons", "raster");
    for ((epsg, x, y), degrees) in SHIFTED.into_iter().zip([4289, 4230, 4618, 4225]) {
        let job = prepare_with(&spec, &meta, &OneRaster(square_raster(epsg, x, y)), &json!({"input": "grid"})).unwrap();
        let name = job.outputs[0].0.clone();
        let polygon = square(epsg, x, y);
        let bytes = if name.ends_with(".geojson") {
            let unshifted = polygon.in_crs(Crs::from_epsg(degrees).unwrap()).unwrap().into_owned();
            let labelled = Dataset { held_in: Crs::LonLat, crs: None, ..unshifted };
            rustgis_data::io::write_bytes(&labelled, "geojson").unwrap().0
        } else {
            rustgis_data::source::parquet::write_in(&polygon, Crs::from_epsg(epsg).unwrap()).unwrap()
        };
        let r = finish(&job, &mut [(name, bytes)], &[], None);
        let Output::Layers(layers) = r.output else { panic!("{epsg}: {:?}", r.output) };
        let [OutputLayer::Vector(ds)] = layers.as_slice() else { panic!("{epsg}: {layers:?}") };
        let off = off_the_square(ds, epsg, x, y);
        assert!(off < 0.01, "{epsg}: {off} m off");
    }
}

/// The bytes of a GeoParquet RustGIS wrote, with `crs` in place of its system, padded to the same
/// length, which the file's metadata gives.
fn geoparquet_with_crs(bytes: &[u8], crs: &Value) -> Vec<u8> {
    let old = parquet_said_crs(bytes).unwrap();
    let at = bytes.windows(6).rposition(|w| w == br#""crs":"#).unwrap() + 6;
    let mut read = serde_json::Deserializer::from_slice(&bytes[at..]).into_iter::<Value>();
    assert_eq!(read.next().unwrap().unwrap(), old);
    let (length, new) = (read.byte_offset(), crs.to_string());
    assert!(new.len() <= length, "{} > {length}", new.len());
    let mut out = bytes.to_vec();
    out[at..at + length].copy_from_slice(format!("{new:length$}").as_bytes());
    out
}

/// The `epsg` a tool gives its output's coordinates counts as an input's system (#4504): a table's
/// points in SAD69, and a file relabelled to it, whatever its own system.
#[test]
fn a_system_given_by_a_parameter_counts() {
    let dir = Scratch::new("told");
    let f = Fixture::new();
    let sad = Crs::from_epsg(29193);
    let path = dir.file("utm.gpkg");
    rustgis_data::io::write_path_in(&square(32723, 6e5, 7.8e6), Path::new(&path), Crs::from_epsg(32723).unwrap()).unwrap();
    let run = |id: &str, data: &str, params: Value| {
        let (spec, meta) = spec_of(&json!({"id": id, "display_name": label_of(id), "category": "Vector", "params": [
            {"name": "input", "io_role": "input", "data_kind": data, "schema": {"kind": "input"}},
            {"name": "epsg", "io_role": "option", "data_kind": "scalar", "schema": {"kind": "scalar", "scalar": "int"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
        ]}))
        .unwrap();
        let job = prepare_with(&spec, &meta, &f, &params).unwrap();
        (job.outputs[0].0.clone(), job.own)
    };
    let (parquet, geojson) = ("output.parquet".to_string(), "output.geojson".to_string());
    assert_eq!(run("csv_points_to_vector", "table", json!({"epsg": 29193})), (parquet.clone(), sad));
    assert_eq!(run("csv_points_to_vector", "table", json!({"epsg": 4326})), (geojson.clone(), Some(Crs::LonLat)));
    assert_eq!(run("csv_points_to_vector", "table", json!({})), (geojson.clone(), None));
    assert_eq!(run("assign_projection_vector", "vector", json!({"input": path, "epsg": 29193})), (parquet.clone(), sad));
    // Files listed in a parameter that isn't an input (Build Seamlines' rasters, Route Recalibrate's
    // routes) count as inputs do, and text that isn't files doesn't.
    let listed = |value: String| {
        let (spec, meta) = spec_of(&json!({"id": "build_seamlines", "display_name": "Build Seamlines", "category": "Raster", "params": [
            {"name": "inputs", "required": true, "schema": {"kind": "string"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
        ]}))
        .unwrap();
        let job = prepare_with(&spec, &meta, &f, &json!({"inputs": value})).unwrap();
        (job.outputs[0].0.clone(), job.own)
    };
    let tifs = ["a", "b"].map(|n| {
        let path = dir.file(&format!("{n}.tif"));
        std::fs::write(&path, rustgis_data::raster::geotiff::write(&square_raster(29193, 6e5, 7.8e6), 0).unwrap()).unwrap();
        path
    });
    let unknown = dir.file("routes.geojson");
    std::fs::write(&unknown, r#"{"crs":{}}"#).unwrap();
    assert_eq!(listed(tifs.join(";")), (parquet.clone(), sad));
    assert_eq!(listed(unknown), (parquet.clone(), None));
    assert_eq!(listed(path.clone()), (parquet.clone(), Crs::from_epsg(32723)));
    assert_eq!(listed("a, b".into()), (geojson.clone(), None));
    // Another tool's `epsg` isn't its output's system.
    assert_eq!(run("idw_3d", "vector", json!({"input": path, "epsg": 29193})), (parquet, Crs::from_epsg(32723)));
}

/// The issue's table (#4504), through the runner: the 100 m square polygonized from a raster layer,
/// or passed through a tool as a file named by its path, comes back where it is, in the systems it
/// was moved in (and Brazil Mercator, 605 m) and in those it wasn't.
#[test]
fn vector_outputs_come_back_in_place_in_systems_of_other_datums() {
    let Some(f) = setup() else { return };
    let dir = Scratch::new("run");
    let right = [
        (5641, 5_000_000.0, 9_000_000.0),
        (32631, 630_000.0, 5_797_000.0),
        (31983, 600_000.0, 7_800_000.0),
        (2056, 2_600_000.0, 1_200_000.0),
    ];
    for (epsg, x, y) in SHIFTED.into_iter().chain(right) {
        let check = |r: ToolResult, what: &str| {
            let Output::Layers(layers) = r.output else { panic!("{:?}", r.output) };
            let [OutputLayer::Vector(ds)] = layers.as_slice() else { panic!("{epsg} {what}: {layers:?} {:?}", r.messages) };
            let off = off_the_square(ds, epsg, x, y);
            assert!(off < 0.01, "{epsg} {what}: {off} m off");
            assert!(r.losses.is_empty(), "{epsg} {what}: {:?}", r.losses);
        };
        let grid = OneRaster(square_raster(epsg, x, y));
        check(rustgis_analysis::run("geolibre:raster_to_vector_polygons", &grid, &json!({"input": "grid"})).unwrap(), "raster");
        for kind in ["shp", "gpkg"] {
            let path = dir.file(&format!("s{epsg}.{kind}"));
            rustgis_data::io::write_path_in(&square(epsg, x, y), Path::new(&path), Crs::from_epsg(epsg).unwrap()).unwrap();
            check(rustgis_analysis::run("geolibre:add_geometry_attributes", &f, &json!({"input": path})).unwrap(), kind);
        }
    }
}

/// The tools that read longitude/latitude get a map layer in WGS 84, with no staging note, where
/// another tool gets it in the UTM zone around it; with a projected raster input they are refused
/// rather than given the layer in the raster's system (#4505).
#[test]
fn tools_that_read_lonlat_get_layers_in_lonlat() {
    let f = Fixture::new();
    let tool = |id: &str, extra: Value| {
        let mut params = vec![
            json!({"name": "input", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}}),
            json!({"name": "output", "io_role": "output", "data_kind": "vector", "required": false, "schema": {"kind": "output"}}),
        ];
        params.extend(extra.as_array().cloned().unwrap_or_default());
        spec_of(&json!({"id": id, "display_name": id, "category": "Vector", "summary": "", "params": params})).unwrap()
    };
    let run = |id: &str, extra: Value, given: Value| {
        let (spec, meta) = tool(id, extra);
        let params = rustgis_analysis::resolve_params(&spec, &given)?;
        prepare_with(&spec, &meta, &f, &params)
    };
    for id in LONLAT_TOOLS {
        let job = run(id, json!([]), json!({"input": "pts"})).unwrap();
        assert_eq!(job.crs, Crs::LonLat, "{id}");
        assert!(job.staging.is_none(), "{id}: {:?}", job.staging);
    }
    // Another tool, as before: the UTM zone around the point, said.
    let other = run("polygon_area", json!([]), json!({"input": "pts"})).unwrap();
    assert_eq!(other.crs, Crs::from_epsg(32617).unwrap());
    assert!(other.staging.is_some());
    // Add Geometry Attributes only when it measures geodesically.
    let mode = json!([{"name": "measurement_mode", "data_kind": "string", "required": false, "schema": {"kind": "string"}}]);
    for (given, lonlat) in [("geodesic", true), (" Geodesic ", true), ("planar", false)] {
        let job = run("add_geometry_attributes", mode.clone(), json!({"input": "pts", "measurement_mode": given})).unwrap();
        assert_eq!(job.crs == Crs::LonLat, lonlat, "{given}");
    }
    // Left out or null: the runner's `auto`, which measures on the plane, so UTM as before.
    for given in [json!({"input": "pts"}), json!({"input": "pts", "measurement_mode": null})] {
        assert_eq!(run("add_geometry_attributes", mode.clone(), given.clone()).unwrap().crs, Crs::from_epsg(32617).unwrap(), "{given}");
    }
    // With the DEM (UTM 17N) as a second input: refused, naming its system.
    let raster = json!([{"name": "raster", "io_role": "input", "data_kind": "raster", "required": false, "schema": {"kind": "input"}}]);
    let refused = run("geodetic_densify", raster.clone(), json!({"input": "pts", "raster": "dem"})).unwrap_err();
    assert_eq!(
        refused,
        format!(
            "geodetic_densify: this tool reads its vector input as longitude/latitude, so its layers are staged in WGS 84, and another input is in {}; run it without that input, or with it in WGS 84 longitude/latitude",
            Crs::from_epsg(32617).unwrap().label()
        )
    );
    // The same raster as a file named by its path, which is passed as it is: refused too.
    let file = std::env::temp_dir().join(format!("rustgis-4505-{}.tif", std::process::id()));
    std::fs::write(&file, &f.tiff).unwrap();
    let path = file.to_string_lossy().into_owned();
    let by_path = run("geodetic_densify", raster.clone(), json!({"input": "pts", "raster": path}));
    std::fs::remove_file(&file).unwrap();
    assert!(by_path.unwrap_err().contains(&format!("and another input is in {}", Crs::from_epsg(32617).unwrap().label())));
    // Another tool with the same inputs is staged in the raster's system, as before.
    assert_eq!(run("polygon_area", raster, json!({"input": "pts", "raster": "dem"})).unwrap().crs, Crs::from_epsg(32617).unwrap());
}

/// A layer held in a projected system (a reader's declared one, a Reproject Vector output) is
/// staged from where it is held, not taken for longitude/latitude: in a UTM zone, where the same
/// layer held in longitude/latitude is; in its own system, as it is (#4645).
#[test]
fn a_layer_held_in_a_projected_system_is_staged_from_where_it_is_held() {
    let albers = Crs::from_epsg(5070).unwrap();
    let mut lonlat = Dataset::new("conus", rustgis_data::GeometryType::Point, vec![]);
    for (x, y) in [(-96.0, 40.0), (-95.5, 40.5)] {
        lonlat.push(Some(Geometry::Point(Coord::new(x, y))), vec![]);
    }
    let mut held = lonlat.clone();
    held.hold_in(albers).unwrap();
    let points = |bytes: Vec<u8>| -> Vec<Coord> {
        let text = String::from_utf8(bytes).unwrap();
        let (back, _) = rustgis_data::io::read_geojson(&text, "back").unwrap();
        (0..back.features.len())
            .filter_map(|i| match back.features.geometry(i).as_deref() {
                Some(Geometry::Point(c)) => Some(*c),
                _ => None,
            })
            .collect()
    };
    let utm = Crs::from_epsg(32614).unwrap();
    let (from_lonlat, lost) = vector_bytes(&lonlat, &[], utm, &utm.transformer().unwrap(), &mut Default::default()).unwrap();
    assert_eq!(lost, 0);
    let (from_held, lost) = vector_bytes(&held, &[], utm, &utm.transformer().unwrap(), &mut Default::default()).unwrap();
    assert_eq!(lost, 0);
    let (a, b) = (points(from_lonlat), points(from_held));
    assert_eq!(a.len(), 2);
    assert!(a.iter().zip(&b).all(|(p, q)| (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3), "{a:?} {b:?}");
    // In its own system: its coordinates as held, to the bit, under its `crs` member.
    let (own, lost) = vector_bytes(&held, &[], albers, &albers.transformer().unwrap(), &mut Default::default()).unwrap();
    assert_eq!(lost, 0);
    assert!(own.starts_with(br#"{"crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::5070"}}"#));
    let kept: Vec<Coord> = (0..held.features.len())
        .filter_map(|i| match held.features.geometry(i).as_deref() {
            Some(Geometry::Point(c)) => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(points(own), kept);
    // In longitude/latitude, where it is.
    let (degrees, lost) = vector_bytes(&held, &[], Crs::LonLat, &Crs::LonLat.transformer().unwrap(), &mut Default::default()).unwrap();
    assert_eq!(lost, 0);
    assert!(points(degrees).iter().zip([(-96.0, 40.0), (-95.5, 40.5)]).all(|(p, (x, y))| (p.x - x).abs() < 1e-9 && (p.y - y).abs() < 1e-9));
}

/// Layers all held in one projected system with an EPSG code and no datum shift from WGS 84 are
/// staged in it, and the run says so, with the unit when it isn't the metre and the scale where it
/// strays over the data, but doesn't refuse it (#4645). Others are staged as before.
#[test]
fn layers_held_in_one_projected_system_are_staged_in_it() {
    let e = |min_x, min_y, max_x, max_y| Extent { min_x, min_y, max_x, max_y };
    let albers = Crs::from_epsg(5070).unwrap();
    let dakota = e(-99.0, 45.0, -98.0, 46.0);
    assert_eq!(working_crs(&[], &[dakota], &[albers, albers]), albers);
    let ease = Crs::from_epsg(6933).unwrap();
    assert_eq!(working_crs(&[], &[dakota], &[ease]), ease);
    // Not all in it, in degrees, in Web Mercator, with a raster, with no data, or on a datum with a
    // shift from WGS 84 (ED50 / UTM zone 30N, whose GeoJSON outputs would lose it): as before.
    let zone = working_crs(&[], &[dakota], &[]);
    assert_eq!(zone.epsg(), 32614);
    assert_eq!(working_crs(&[], &[dakota], &[albers, ease]), zone);
    assert_eq!(working_crs(&[], &[dakota], &[albers, Crs::LonLat]), zone);
    assert_eq!(working_crs(&[], &[dakota], &[Crs::WebMercator]), zone);
    let raster = Crs::from_epsg(32615).unwrap();
    assert_eq!(working_crs(&[raster], &[dakota], &[albers]), raster);
    assert_eq!(own_system(&[albers], &[Extent::EMPTY]), None);
    let madrid = e(-4.0, 40.0, -3.5, 40.5);
    let ed50 = Crs::from_epsg(23030).unwrap();
    assert_eq!(own_system(&[ed50], &[madrid]), None);
    // WGS 84 geocentric, which holds no map coordinates: as before (review on #4995).
    assert_eq!(own_system(&[Crs::from_epsg(4978).unwrap()], &[dakota]), None);
    // NAD27 / UTM zone 14N, a datum shifted by a grid: as before too.
    assert_eq!(own_system(&[Crs::from_epsg(26714).unwrap()], &[dakota]), None);
    assert_eq!(working_crs(&[], &[madrid], &[ed50]).epsg(), 32630);
    let note = |crs: Crs, x: Extent| staging_note(crs, &x, &crs.transformer().unwrap(), true, true).unwrap();
    // Near the system's standard parallel (45.5°N), its scale is within half a percent: the system
    // alone, as no loss.
    let said = note(albers, dakota).unwrap();
    assert_eq!(said.text, "the map's vector layers are staged in EPSG:5070, the system they are held in");
    assert_eq!(said.loss, None);
    assert_eq!(note(albers, Extent::EMPTY), None);
    // A continent-wide layer: the scale strays past half a percent, said, not refused.
    assert_eq!(
        note(albers, e(-125.0, 24.0, -66.0, 50.0)).unwrap().text,
        "the map's vector layers are staged in EPSG:5070, the system they are held in; over the data a tool that measures on the plane measures lengths from 1.7% too small to 1.8% too large, by the system's own scale"
    );
    // A system in US survey feet says its unit, and, near its origin, nothing of its scale.
    assert_eq!(
        note(Crs::from_epsg(2263).unwrap(), e(-74.0, 40.6, -73.8, 40.8)).unwrap().text,
        "the map's vector layers are staged in EPSG:2263, the system they are held in; its unit is 0.3048006096 m, so a distance a tool is given is read in that unit"
    );
}

/// A point layer given as a table, held in a projected system (as the engine gives it in a run
/// working in the layers' own system), is written as CSV in longitude/latitude, as its columns say,
/// not with its metres under them (review on #4995).
#[test]
fn a_table_held_in_a_projected_system_is_written_in_longitude_latitude() {
    struct One(Dataset);
    impl Inputs for One {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            (layer == "rows").then_some(&self.0)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, _: &str) -> Option<RasterInput<'_>> {
            None
        }
    }
    let mut rows = Dataset::new("rows", rustgis_data::GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    rows.push(Some(Geometry::Point(Coord::new(-96.0, 40.0))), vec![rustgis_data::Value::Int(1)]);
    rows.hold_in(Crs::from_epsg(5070).unwrap()).unwrap();
    let table = json!({
        "id": "join_table", "display_name": "Join Table", "category": "Data", "summary": "",
        "params": [
            {"name": "rows", "io_role": "input", "data_kind": "table", "required": true, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "table", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&table).unwrap();
    let params = rustgis_analysis::resolve_params(&spec, &json!({"rows": "rows"})).unwrap();
    let job = prepare_with(&spec, &meta, &One(rows), &params).unwrap();
    let (_, csv) = job.files.iter().find(|(n, _)| n.ends_with(".csv")).expect("staged as CSV");
    let text = String::from_utf8(csv.clone()).unwrap();
    let mut lines = text.lines();
    let header = lines.next().unwrap();
    let row: Vec<&str> = lines.next().unwrap().split(',').collect();
    let column = |name: &str| header.split(',').position(|h| h == name).unwrap_or_else(|| panic!("{header}"));
    let (lon, lat): (f64, f64) = (row[column("longitude")].parse().unwrap(), row[column("latitude")].parse().unwrap());
    assert!((lon + 96.0).abs() < 1e-9 && (lat - 40.0).abs() < 1e-9, "{text}");
    // A local engineering drawing's table is written as it is, as before, not refused (review on
    // #4995).
    let mut drawing = Dataset::new("rows", rustgis_data::GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    drawing.push(Some(Geometry::Point(Coord::new(12.0, 34.0))), vec![rustgis_data::Value::Int(1)]);
    drawing.held_in = Crs::Engineering;
    drawing.crs = Some(Crs::Engineering);
    let job = prepare_with(&spec, &meta, &One(drawing), &params).unwrap();
    let (_, csv) = job.files.iter().find(|(n, _)| n.ends_with(".csv")).expect("staged as CSV");
    assert!(String::from_utf8_lossy(csv).contains("12,34,1"), "{}", String::from_utf8_lossy(csv));
}

/// A raster whose system has no EPSG code (a custom Albers, read from its WKT) can't be declared in
/// the GeoJSON, which said EPSG:0, a system the runner refuses (#5030): the vector layers go in
/// longitude/latitude, which the runner reprojects to the raster's system, where its datum is
/// WGS 84's; on another datum or an unshifted non-WGS 84 ellipsoid the run is refused.
#[test]
fn layers_with_a_raster_in_a_system_without_a_code_go_in_longitude_latitude() {
    let spec_json = json!({
        "id": "clip_raster_to_polygon", "display_name": "Clip Raster To Polygon", "category": "Raster", "summary": "",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
            {"name": "polygons", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "raster", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (spec, meta) = spec_of(&spec_json).unwrap();
    let mut f = Fixture::new();
    let Some(Geometry::Point(near)) = f.points.features.first().and_then(|f| f.geometry.clone()) else { panic!() };
    let assert_staged_lonlat = |job: &Job, expected_crs: Crs| {
        let (_, staged) = job.files.iter().find(|(n, _)| n.ends_with(".geojson")).expect("the layer is staged");
        let text = String::from_utf8_lossy(staged);
        assert!(!text.contains("EPSG::0") && !text.contains("\"crs\""), "{text}");
        let v: Value = serde_json::from_slice(staged).unwrap();
        assert_eq!(v["features"][0]["geometry"]["coordinates"], json!([near.x, near.y]), "as held, in longitude/latitude");
        assert_eq!((job.crs, job.own), (expected_crs, Some(expected_crs)), "outputs keep the raster's system");
    };
    f.dem.crs = Crs::parse("+proj=aea +lat_1=-2 +lat_2=-22 +lat_0=-12 +lon_0=-54 +x_0=0 +y_0=0 +datum=WGS84 +units=m +no_defs").unwrap();
    assert!(matches!(f.dem.crs, Crs::Custom(_)), "{:?}", f.dem.crs);
    let job = prepare_with(&spec, &meta, &f, &json!({"input": "dem", "polygons": "pts"})).unwrap();
    assert_staged_lonlat(&job, f.dem.crs);
    // The same read from the raster's `.prj`, as in the issue: a WKT on WGS 84.
    f.dem.crs = rustgis_data::raster::wkt::crs_from_wkt(WKT_ALBERS).unwrap();
    assert!(f.dem.crs.custom_def().is_some_and(|d| d.wkt.is_some()), "{:?}", f.dem.crs);
    let job = prepare_with(&spec, &meta, &f, &json!({"input": "dem", "polygons": "pts"})).unwrap();
    assert_staged_lonlat(&job, f.dem.crs);
    // A vector layer with no geometry has an empty extent: nothing is placed, so it stages in
    // longitude/latitude rather than failing on a NaN extent centre.
    let mut empty = Fixture::new();
    empty.dem.crs = f.dem.crs;
    empty.points = Dataset::new("pts", rustgis_data::GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    empty.points.push(None, vec![rustgis_data::Value::Int(1)]);
    let job = prepare_with(&spec, &meta, &empty, &json!({"input": "dem", "polygons": "pts"})).unwrap();
    let (_, staged) = job.files.iter().find(|(n, _)| n.ends_with(".geojson")).expect("empty layer is staged");
    let text = String::from_utf8_lossy(staged);
    assert!(!text.contains("EPSG::0") && !text.contains("\"crs\""), "{text}");
    assert_eq!((job.crs, job.own), (empty.dem.crs, Some(empty.dem.crs)));
    // On another datum (explicit shift, unshifted non-WGS 84 ellipsoid / ballpark identity, WKT
    // with no datum shift, or another body), refused, naming it.
    let refused_systems = [
        Crs::parse(
            "+proj=aea +lat_1=-2 +lat_2=-22 +lat_0=-12 +lon_0=-54 +x_0=0 +y_0=0 +ellps=intl +towgs84=-206,172,-6,0,0,0,0 +units=m +no_defs",
        )
        .unwrap(),
        Crs::parse("+proj=aea +lat_1=-2 +lat_2=-22 +lat_0=-12 +lon_0=-54 +x_0=0 +y_0=0 +ellps=intl +units=m +no_defs").unwrap(),
        rustgis_data::raster::wkt::crs_from_wkt(WKT_ALBERS_INTL_NO_SHIFT).unwrap(),
        Crs::parse("+proj=eqc +R=3396190 +units=m +no_defs").unwrap(),
    ];
    for crs in refused_systems {
        f.dem.crs = crs;
        let e = prepare_with(&spec, &meta, &f, &json!({"input": "dem", "polygons": "pts"})).unwrap_err();
        assert!(
            e.starts_with("Clip Raster To Polygon: the raster's coordinate system (")
                && e.contains("has no EPSG code, and RustGIS can't confirm its datum is WGS 84's"),
            "{crs:?}: {e}"
        );
    }
    // When another input (a path-given file in EPSG:4326) makes `job.own` None, `job.crs` still
    // holds the raster's custom system so an unsaid projected vector output reads back in it.
    let multi_spec_json = json!({
        "id": "custom_raster_vector_out", "display_name": "Custom Raster Vector Out", "category": "Raster", "summary": "",
        "params": [
            {"name": "input", "io_role": "input", "data_kind": "raster", "required": true, "schema": {"kind": "input"}},
            {"name": "polygons", "io_role": "input", "data_kind": "vector", "required": true, "schema": {"kind": "input"}},
            {"name": "mask", "io_role": "input", "data_kind": "vector", "required": false, "schema": {"kind": "input"}},
            {"name": "output", "io_role": "output", "data_kind": "vector", "required": true, "schema": {"kind": "output"}}
        ]
    });
    let (multi_spec, multi_meta) = spec_of(&multi_spec_json).unwrap();
    let dir = Scratch::new("5030");
    let mask_path = dir.0.join("mask.geojson");
    std::fs::write(&mask_path, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    f.dem.crs = rustgis_data::raster::wkt::crs_from_wkt(WKT_ALBERS).unwrap();
    let job = prepare_with(&multi_spec, &multi_meta, &f, &json!({"input": "dem", "polygons": "pts", "mask": mask_path.to_str().unwrap()}))
        .unwrap();
    assert_eq!((job.crs, job.own), (f.dem.crs, None));
    let (_, staged) = job.files.iter().find(|(n, _)| n.ends_with(".geojson")).expect("the layer is staged");
    assert!(!String::from_utf8_lossy(staged).contains("EPSG::0"));
    let projected = f.dem.crs.transformer().unwrap().from_lonlat(Coord::new(-54.0, -12.0)).unwrap();
    let out_geojson = json!({
        "type": "FeatureCollection",
        "features": [{"type": "Feature", "properties": {"id": 1}, "geometry": {"type": "Point", "coordinates": [projected.x + 1000.0, projected.y + 1000.0]}}]
    });
    let out_name = job.outputs[0].0.clone();
    let r = finish(&job, &mut [(out_name, out_geojson.to_string().into_bytes())], &[], None);
    let Output::Layers(layers) = r.output else { panic!("expected layers") };
    let [OutputLayer::Vector(ds)] = layers.as_slice() else { panic!("{layers:?}") };
    assert_eq!(ds.coord_crs(), f.dem.crs, "projected output without a CRS is relabelled to the raster's custom CRS");
}

/// The custom Albers of #4506 and #5030, as its `.prj` holds it: no EPSG code, on WGS 84.
const WKT_ALBERS: &str = r#"PROJCS["Albers_custom",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-54.0],PARAMETER["Standard_Parallel_1",-2.0],PARAMETER["Standard_Parallel_2",-22.0],PARAMETER["Latitude_Of_Origin",-12.0],UNIT["Meter",1.0]]"#;

/// A custom Albers on the International 1924 ellipsoid with no TOWGS84 shift (ballpark identity).
const WKT_ALBERS_INTL_NO_SHIFT: &str = r#"PROJCS["Albers_intl",GEOGCS["GCS_Unknown",DATUM["D_Unknown",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Albers"],PARAMETER["False_Easting",0.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-54.0],PARAMETER["Standard_Parallel_1",-2.0],PARAMETER["Standard_Parallel_2",-22.0],PARAMETER["Latitude_Of_Origin",-12.0],UNIT["Meter",1.0]]"#;

/// A split report's later table takes a number where the project already has a table of its name,
/// which it would replace (#5183), and a quoted header cell is read whole.
#[test]
fn a_report_table_keeps_off_the_projects_tables() {
    let name = |bytes: &[u8], tables: &[&str]| {
        let tables: Vec<String> = tables.iter().map(|t| t.to_string()).collect();
        block_name("r", bytes, &(0..bytes.len()), &["r".into()], &tables)
    };
    assert_eq!(name(b"term,x\n", &[]), "r term");
    assert_eq!(name(b"term,x\n", &["R Term"]), "r 2");
    let given = ["r".into(), "r Term".into()];
    assert_eq!(block_name("r", b"term,x\n", &(0..7), &given, &[]), "r 3", "two blocks differing only in case");
    assert_eq!(name(b"term,x\n", &["r term", "r 2"]), "r 3");
    assert_eq!(name(b"\"term, label\",x\r\n", &[]), "r term, label");
    assert_eq!(name(b"\"a \"\"b\"\"\",x\n", &[]), "r a \"b\"");
}
