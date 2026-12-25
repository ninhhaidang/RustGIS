//! A raster's stretch and enhancement past the ranges `raster.stretch` and `raster.enhance` take,
//! read from a file (#4577): brought into them and said.

use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use rustgis_map::raster::{Colorizer, RasterStyle};
use rustgis_map::{Layer, Stretch};
use serde_json::{Value, json};

use crate::{Project, Session};

/// A 100 × 2 ramp from 0 to 99, left to right, held in the project.
fn ramp() -> Session {
    use base64::Engine as _;
    let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.1, pixel_height: -0.1 };
    let cells = (0..200).map(|i| (i % 100) as f32).collect();
    let r = Raster::new("grad", 100, 2, vec![cells], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    let mut s = Session::new(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "grad.tif", "data": data})).unwrap();
    s
}

fn style<'a>(s: &'a Session, layer: &str) -> &'a RasterStyle {
    &s.map().layer_by_name(layer).and_then(|l| l.raster.as_ref()).unwrap().style
}

/// The raster layer of [`ramp`] as a file holds it, named `name`, `edit` made to its style.
fn layer(name: &str, edit: &Value) -> Layer {
    let mut l = ramp().map().layer_by_name("grad").unwrap().clone();
    l.name = name.into();
    let mut held = serde_json::to_value(&l).unwrap();
    for (k, v) in edit.as_object().unwrap() {
        held["raster"]["style"][k] = v.clone();
    }
    serde_json::from_value(held).unwrap()
}

/// A project's text holding `layers` in one map, "Map".
fn project(layers: &[Layer]) -> String {
    let mut p = ramp().project.clone();
    p.maps[0].name = "Map".into();
    p.maps[0].layers = layers.to_vec();
    for (l, id) in p.maps[0].layers.iter_mut().zip(1..) {
        l.id = id;
    }
    serde_json::to_string(&p).unwrap()
}

/// What was said of a raster style's ranges since `mark`: each notice's loss code and text.
fn said(s: &Session, mark: u64) -> Vec<(Option<LossCode>, String)> {
    let of_ranges = |t: &str| t.contains(" outside ") && t.contains("changed");
    s.notices_since(mark).iter().filter(|n| of_ranges(&n.text)).map(|n| (n.loss, n.text.clone())).collect()
}

/// A notice as [`said`] gives it.
fn repaired(text: &str) -> (Option<LossCode>, String) {
    (Some(LossCode::ChangedRepaired), text.to_string())
}

#[test]
fn a_project_past_the_ranges_opens_within_them_with_one_notice_of_each_kind() {
    let text = include_str!("../../../../schema/fixtures/raster_style_out_of_range.rgis");
    let mut s = Session::new(Project::default());
    let mark = s.notices_given();
    s.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(
        said(&s, mark),
        [
            repaired(
                "2 raster layers had their Percent Clip outside 0 to 49, so each was changed: clip in Map (low 60 is now 49, high 60 is now 49), one end in Map (high -3 is now 0)"
            ),
            repaired("1 raster layer had its Standard Deviation outside 0.1 to 10, so it was changed: deviations in Map (-1 is now 0.1)"),
            repaired("1 raster layer had its brightness outside -100 to 100, so it was changed: enhanced in Map (150 is now 100)"),
            repaired("1 raster layer had its contrast outside -100 to 100, so it was changed: enhanced in Map (-1e20 is now -100)"),
            repaired("1 raster layer had its gamma outside 0.1 to 10, so it was changed: enhanced in Map (20 is now 10)"),
        ]
    );
    assert_eq!(style(&s, "clip").stretch, Stretch::PercentClip { low: 49.0, high: 49.0 });
    assert_eq!(style(&s, "one end").stretch, Stretch::PercentClip { low: 2.0, high: 0.0 });
    assert_eq!(style(&s, "deviations").stretch, Stretch::StandardDeviation { n: 0.1 });
    let enhanced = style(&s, "enhanced");
    assert_eq!((enhanced.brightness, enhanced.contrast, enhanced.gamma), (100.0, -100.0, 10.0));
    let within = style(&s, "in range");
    assert_eq!((within.stretch, within.brightness, within.gamma), (Stretch::PercentClip { low: 0.0, high: 49.0 }, 100.0, 0.1));
    // Saved as drawn, it opens again with nothing to say.
    let again = serde_json::to_string(&s.project).unwrap();
    let mark = s.notices_given();
    s.run("project.openText", &json!({"text": again})).unwrap();
    assert_eq!(said(&s, mark), []);
}

/// A stretch that drew every cell the same grey draws the ramp from dark to light once opened.
#[test]
fn a_stretch_past_its_range_no_longer_opens_flat() {
    let text = project(&[
        layer("clip", &json!({"stretch": {"PercentClip": {"low": 60.0, "high": 60.0}}})),
        layer("deviations", &json!({"stretch": {"StandardDeviation": {"n": -1.0}}})),
    ]);
    let mut s = Session::new(Project::default());
    s.run("project.openText", &json!({"text": text})).unwrap();
    for name in ["clip", "deviations"] {
        let rl = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).unwrap();
        let drawn = Colorizer::new(&rl.style, rl.preview_ok("test fixture").unwrap(), None);
        let grey = |v: f32| drawn.color(&[v], None).unwrap()[0];
        assert!(grey(0.0) < grey(99.0), "{name}: {} to {}", grey(0.0), grey(99.0));
    }
}

/// The other routes a raster layer's style comes in by.
#[test]
fn each_route_that_reads_layers_brings_a_raster_style_into_range_and_says_it() {
    for (gamma, now) in [(20.0, 10.0), (10.0, 10.0)] {
        let l = layer("dem", &json!({"gamma": gamma}));
        let mut map = ramp().map().clone();
        (map.name, map.layers) = ("Imported".into(), vec![l.clone()]);
        let group = json!({"format": 2, "requires": ["layer-group"],
            "groups": [{"id": 1, "name": "G", "children": [l.id]}], "layers": [l]});
        let want = |map: &str| {
            let text = format!("1 raster layer had its gamma outside 0.1 to 10, so it was changed: dem in {map} (20 is now 10)");
            if gamma > 10.0 { vec![repaired(&text)] } else { Vec::new() }
        };
        for (route, command, text, on) in [
            ("project template", "project.fromTemplate", project(std::slice::from_ref(&l)), "Map"),
            ("layer file", "layer.addLayerFile", String::from_utf8(crate::project::layer_file_bytes(&l).unwrap()).unwrap(), "Map"),
            ("group file", "layer.addLayerFile", group.to_string(), "Map"),
            ("map file", "map.import", serde_json::to_string(&map).unwrap(), "Imported"),
        ] {
            let mut s = Session::new(Project::default());
            let mark = s.notices_given();
            s.run(command, &json!({"text": text})).unwrap();
            assert_eq!(said(&s, mark), want(on), "{route}");
            assert_eq!(style(&s, "dem").gamma, now, "{route}");
        }
        // An offline area's map, which a project's read doesn't check, opened.
        let mut s = ramp();
        s.run("offline.download", &json!({"name": "Field", "extent": [10.0, 49.0, 20.0, 51.0]})).unwrap();
        s.project.offline_areas[0].data.layers = vec![l.clone()];
        let mark = s.notices_given();
        s.run("offline.open", &json!({"name": "Field"})).unwrap();
        let on = s.map().name.clone();
        assert_eq!(said(&s, mark), want(&on), "offline map");
        assert_eq!(style(&s, "dem").gamma, now, "offline map");
    }
}

/// A default style taken from a layer whose stretch is past its range says so. The stretch is set
/// on the layer itself here: no command takes it, and a file's is brought into range as it opens.
#[test]
fn a_default_raster_style_brought_into_range_is_said() {
    let mut s = ramp();
    let set = |s: &mut Session, stretch| {
        let id = s.map().layer_by_name("grad").unwrap().id;
        s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().style.stretch = stretch;
    };
    set(&mut s, Stretch::PercentClip { low: 60.0, high: 60.0 });
    let mark = s.notices_given();
    let got = s.run("raster.setDefaultStyle", &json!({"layer": "grad", "fromLayer": true})).unwrap();
    assert_eq!((&got["low"], &got["high"]), (&json!(49.0), &json!(49.0)));
    assert_eq!(
        said(&s, mark),
        [repaired("The default raster style had its Percent Clip outside 0 to 49, so it was changed: low 60 is now 49, high 60 is now 49")]
    );
    set(&mut s, Stretch::StandardDeviation { n: 2.5 });
    let mark = s.notices_given();
    s.run("raster.setDefaultStyle", &json!({"layer": "grad", "fromLayer": true})).unwrap();
    assert_eq!(s.raster_defaults.stretch, Stretch::StandardDeviation { n: 2.5 });
    assert_eq!(said(&s, mark), []);
}
