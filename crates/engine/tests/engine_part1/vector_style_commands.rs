//! Vector symbology commands, style interchange, and styling layers read in place.

use crate::common::layer_fixtures::{grid_fgb, no_fill_layer, view_of, with_raster};
use crate::common::numbered_points;
#[cfg(not(target_arch = "wasm32"))]
use crate::common::picture_fixture::gif_base64;
use crate::common::raster_fixture::dem_b64;
use crate::common::temp_dir::Dir;
use crate::common::{four_layer_world, new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// An SVG image marker requires `svg-markers` as well as `picture-markers` wherever it is saved:
/// a symbol's, a stroke's markers, a dot fill, what No Fill hid and a saved style, in a project, a
/// map file and a layer file. A reader of PNG and JPEG markers only would draw it as a circle. A
/// PNG, or text that doesn't start as XML, requires `picture-markers` alone; text that starts as
/// XML counts as an SVG, as the renderer tells one, without reading it (#2266 part E1b).
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn an_svg_image_marker_requires_svg_markers_wherever_it_is_saved() {
    use base64::Engine;
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
    let svg = b64(br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"><rect width="8" height="4" fill="#c81e1e"/></svg>"##);
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(8, 4, image::Rgba([200, 30, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let png = b64(&png);
    let pictures = json!(["picture-markers"]);
    let both = json!(["picture-markers", "svg-markers"]);
    let requires = |p: &Project| serde_json::to_value(p).unwrap()["requires"].clone();
    let dir = Dir::new("svg-markers");
    let file = |s: &mut Session, command: &str, mut params: Value, name: &str| {
        let path = dir.0.join(name);
        params["path"] = json!(path.display().to_string());
        s.run(command, &params).unwrap();
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap()["requires"].clone()
    };
    // `<html>`: XML that isn't an SVG, which the renderer refuses when it reads it.
    for (image, expected) in [(png.as_str(), &pictures), (svg.as_str(), &both), ("bm90IGFuIGltYWdl", &pictures), ("PGh0bWw+", &both)] {
        // A symbol's (set directly: the command refuses an image that is neither), in the
        // project, a map file and a layer file.
        let mut s = world();
        let cities = s.map().layer_by_name("Cities").unwrap().id;
        let picture = rustgis_map::Marker::Picture(rustgis_map::Picture::new(image));
        s.map_mut().layer_mut(cities).unwrap().renderer.map_symbols(|sym| sym.marker = picture);
        assert_eq!(&requires(&s.project), expected, "symbol {image}");
        assert_eq!(&file(&mut s, "map.save", json!({}), "map.rgismap"), expected, "map file {image}");
        assert_eq!(&file(&mut s, "layer.save", json!({"layer": "Cities"}), "cities.rgislayer"), expected, "layer file {image}");
        // And the map file a map package holds, for a computer and for a phone.
        for mobile in [false, true] {
            let pkg = dir.0.join("map.rgismpk");
            s.run("map.package", &json!({"path": pkg.display().to_string(), "mobile": mobile})).unwrap();
            let entries = rustgis_data::zip::read_matching(&std::fs::read(&pkg).unwrap(), |n| n.ends_with(".rgismap")).unwrap();
            let packed: Value = serde_json::from_slice(&entries[0].1).unwrap();
            assert_eq!(&packed["requires"], expected, "package {image}, mobile: {mobile}");
        }
        // A saved style keeps it once the layer no longer does.
        s.run("style.new", &json!({"layer": "Cities", "name": "Icons"})).unwrap();
        s.run("layer.marker", &json!({"layer": "Cities", "shape": "circle"})).unwrap();
        assert_eq!(&requires(&s.project), expected, "style {image}");
    }
    for (image, expected) in [(&png, &pictures), (&svg, &both)] {
        // A stroke's markers.
        let mut s = world();
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"width": 1}, {"markers": {"image": image}}]})).unwrap();
        assert_eq!(&requires(&s.project), expected, "stroke");
        assert_eq!(&file(&mut s, "layer.save", json!({"layer": "Rivers"}), "rivers.rgislayer"), expected, "stroke layer file");
        // A dot fill, and what No Fill hid of it.
        let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
        s.run("layer.fillLayers", &json!({"layer": id, "fills": [{"pattern": "dots", "image": image}]})).unwrap();
        assert_eq!(&requires(&s.project), expected, "dot fill");
        s.run("layer.noFill", &Value::Null).unwrap();
        assert!(s.map().layer(id).unwrap().hidden_fills.is_some());
        assert_eq!(&requires(&s.project), expected, "hidden by No Fill");
    }
}

/// An image is a marker along a line, a mark at a point and a dot fill's marker, as it is a
/// point's (#2266), kept the first time and found where it's kept when given again; a call refused
/// for its layer, its class or what it names with the image keeps none.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn an_image_marks_a_line_a_point_and_a_dot_fill() {
    use base64::Engine;
    use rustgis_map::fills::FillPattern;
    use rustgis_map::{LineMark, Marker, Picture};
    let png = |rgb: [u8; 3]| {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(8, 4, image::Rgba([rgb[0], rgb[1], rgb[2], 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(&png)
    };
    // Each command is first given an image nothing kept yet, then the same image again.
    let (b64, dots) = (png([12, 34, 56]), png([65, 66, 67]));
    assert_eq!((Picture::kept(&b64), Picture::kept(&dots)), (None, None));
    let mut s = world();
    let depth = s.undo_depth();
    let mark_of = |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().line_strokes[0].markers.map(|m| m.mark);
    // Along a line, with or without "mark": "image"; at a point, as one of its marks.
    for markers in [json!({"image": b64, "size": 12}), json!({"mark": "image", "image": b64})] {
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"width": 1}, {"markers": markers}]})).unwrap();
        let picture = Marker::Picture(Picture::kept(&b64).expect("kept by the command"));
        assert_eq!(s.map().layer_by_name("Rivers").unwrap().line_strokes[1].markers.map(|m| m.mark), Some(LineMark::Marker(picture)));
    }
    let picture = Marker::Picture(Picture::new(&b64));
    s.run("layer.lineStrokes", &json!({"layer": "Cities", "strokes": [{"markers": {"image": b64}}]})).unwrap();
    assert_eq!(mark_of(&s, "Cities"), Some(LineMark::Marker(picture)));
    // A dot fill's marker.
    for fill in [json!({"pattern": "dots", "image": dots, "size": 6}), json!({"pattern": "dots", "marker": "image", "image": dots})] {
        s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [fill]})).unwrap();
        let picture = Marker::Picture(Picture::kept(&dots).expect("kept by the command"));
        let f = s.map().layer_by_name("Countries").unwrap().fill_layers.clone();
        assert!(matches!(f[0].pattern, FillPattern::Dots { marker, .. } if marker == picture), "{f:?}");
    }
    assert_eq!(s.undo_depth(), depth + 5);
    // Refused, changing nothing; on the wrong layer, or named with something else, before the
    // image is kept.
    let unkept = png([201, 202, 203]);
    let junk = "bm90IGFuIGltYWdl";
    // Kept, as a file gives one, but not an image: refused where it's kept.
    let _ = Picture::new("bm90IGFuIGltYWdlIGVpdGhlcg==");
    let too_long = "A".repeat(rustgis_map::symbology::MAX_PICTURE_BYTES + 4);
    for (layer, markers, says) in [
        ("Rivers", json!({"image": 7}), "PNG, JPEG or SVG image as base64"),
        ("Rivers", json!({"image": junk}), "PNG, JPEG or SVG image as base64"),
        ("Rivers", json!({"image": gif_base64()}), "PNG, JPEG or SVG image as base64"),
        ("Rivers", json!({"image": ""}), "image is empty"),
        ("Rivers", json!({"mark": "circle", "image": ""}), "image is empty"),
        ("Rivers", json!({"image": "bm90IGFuIGltYWdlIGVpdGhlcg=="}), "PNG, JPEG or SVG image as base64"),
        ("Rivers", json!({"image": too_long}), "at most 2 MiB"),
        ("Rivers", json!({"mark": "image"}), "needs its image"),
        ("Rivers", json!({"mark": "circle", "image": unkept}), "only one"),
        ("Rivers", json!({"mark": "hash", "image": unkept}), "only one"),
        ("Rivers", json!({"char": "x", "image": unkept}), "only one"),
        ("Countries", json!({"image": unkept}), "line and point layers"),
    ] {
        let err = s.run("layer.lineStrokes", &json!({"layer": layer, "strokes": [{"markers": markers}]})).unwrap_err();
        assert!(err.contains(says), "{err}");
    }
    for (layer, fill, says) in [
        ("Countries", json!({"pattern": "dots", "image": 7}), "PNG, JPEG or SVG image as base64"),
        ("Countries", json!({"pattern": "dots", "image": junk}), "PNG, JPEG or SVG image as base64"),
        ("Countries", json!({"pattern": "dots", "image": gif_base64()}), "PNG, JPEG or SVG image as base64"),
        ("Countries", json!({"pattern": "dots", "marker": "star", "image": ""}), "image is empty"),
        ("Countries", json!({"pattern": "hatch", "image": " "}), "image is empty"),
        ("Countries", json!({"pattern": "dots", "image": too_long}), "at most 2 MiB"),
        ("Countries", json!({"pattern": "dots", "marker": "image"}), "needs its image"),
        ("Countries", json!({"pattern": "dots", "marker": "star", "image": unkept}), "only one"),
        ("Countries", json!({"pattern": "dots", "char": "x", "image": unkept}), "only one"),
        ("Rivers", json!({"pattern": "dots", "image": unkept}), "containing polygons"),
        // Another pattern would drop it.
        ("Countries", json!({"pattern": "hatch", "image": unkept}), "an image is a dots fill's marker"),
        ("Countries", json!({"image": unkept}), "an image is a dots fill's marker"),
    ] {
        let err = s.run("layer.fillLayers", &json!({"layer": layer, "fills": [fill]})).unwrap_err();
        assert!(err.contains(says), "{err}");
    }
    // A class the layer doesn't have, as the wrong layer.
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "index": 99, "strokes": [{"markers": {"image": unkept}}]})).unwrap_err();
    s.run("layer.fillLayers", &json!({"layer": "Countries", "index": 99, "fills": [{"pattern": "dots", "image": unkept}]})).unwrap_err();
    // Two new images and a kept one in one call: each stroke its own.
    let (one, two) = (png([1, 2, 3]), png([4, 5, 6]));
    let strokes = json!([{"markers": {"image": one}}, {"markers": {"image": b64}}, {"markers": {"image": two}}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
    let marks: Vec<_> = s.map().layer_by_name("Rivers").unwrap().line_strokes.iter().map(|st| st.markers.map(|m| m.mark)).collect();
    let image = |b64: &str| Some(LineMark::Marker(Marker::Picture(Picture::kept(b64).expect("kept by the call"))));
    assert_eq!(marks, [image(&one), image(&b64), image(&two)]);
    // An image checked in an earlier stroke or fill, the call refused for a later one.
    let first = json!({"markers": {"image": unkept}});
    for later in [json!({"markers": {"image": ""}}), json!({"cap": "pointed"}), json!({"markers": {"image": junk}})] {
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [first, later]})).unwrap_err();
    }
    let first = json!({"pattern": "dots", "image": unkept});
    for later in [json!({"pattern": "dots", "image": ""}), json!({"pattern": "zigzag"}), json!({"pattern": "dots", "image": junk})] {
        s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [first, later]})).unwrap_err();
    }
    assert_eq!(Picture::kept(&unkept), None, "none of these refused calls kept its image");
    assert_eq!(s.undo_depth(), depth + 6);
}

/// A streamed layer holds the view's features only, so its size range isn't taken from them.
#[test]
fn a_streamed_layer_needs_bounds_for_its_size_mapping() {
    let path = grid_fgb("sized", 4);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let v = view_of(&mut s, rustgis_geom::Extent::new(-180.0, -80.0, 180.0, 80.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let id = s.map().layers[0].id;
    s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "i"})).unwrap();
    let err = s.run("layer.sizeBy", &json!({"layer": id, "field": "x"})).unwrap_err();
    assert!(err.contains("streamed"), "{err}");
    s.run("layer.sizeBy", &json!({"layer": id, "field": "x", "min": -180, "max": 180})).unwrap();
    assert!(s.map().layers[0].size_by.is_some());
}

/// Proportional Symbols on a layer read in place whose view holds no values yet take the values
/// given, rather than refusing for want of a range (#3387).
#[test]
fn proportional_symbols_on_a_layer_read_in_place_take_the_values_given() {
    let path = grid_fgb("proportional-unread", 4);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    let id = s.map().layers[0].id;
    let err = s.run("layer.symbology", &json!({"layer": id, "type": "proportional", "field": "x"})).unwrap_err();
    assert!(err.contains("has no numeric values"), "{err}");
    s.run("layer.symbology", &json!({"layer": id, "type": "proportional", "field": "x", "min": -180, "max": 180})).unwrap();
    let rustgis_map::Renderer::Proportional { min, max, .. } = &s.map().layers[0].renderer else { panic!("not Proportional Symbols") };
    assert_eq!((*min, *max), (-180.0, 180.0));
    // Applied again, it keeps them.
    s.run("layer.symbology", &json!({"layer": id, "type": "proportional", "field": "x", "maxSize": 30})).unwrap();
    let rustgis_map::Renderer::Proportional { min, max, max_size, .. } = &s.map().layers[0].renderer else {
        panic!("not Proportional Symbols")
    };
    assert_eq!((*min, *max, *max_size), (-180.0, 180.0, 30.0));
}

/// A symbol's point is 1/96 inch, not a text point's 1/72: a 72 pt marker is 72 pixels wide in a
/// map exported at 96 dpi, and the command help names that point for the sizes it covers (#4205).
#[test]
fn a_symbol_point_is_a_ninety_sixth_of_an_inch_and_the_help_says_so() {
    let mut s = numbered_points(&[1]);
    s.run("map.basemap", &json!({"name": "blank", "color": "#FFFFFF"})).unwrap();
    s.run("layer.marker", &json!({"shape": "circle", "size": 72})).unwrap();
    s.run("layer.color", &json!({"color": "#000000FF"})).unwrap();
    s.run("layer.outline", &json!({"width": 0})).unwrap();
    s.run("map.goToXY", &json!({"lon": 0.0, "lat": 0.0, "scale": 50_000_000})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-symbol-point-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("map.png");
    s.run("share.exportMap", &json!({"path": png.display().to_string(), "width": 300, "height": 200, "dpi": 96})).unwrap();
    let bytes = std::fs::read(&png);
    std::fs::remove_dir_all(&dir).ok();
    let img = rustgis_engine::render::decode_png(&bytes.unwrap()).unwrap();
    let dark = |x: u32, y: u32| img.pixel(x, y).is_some_and(|p| p.red() < 128);
    let widest = (0..img.height()).map(|y| (0..img.width()).filter(|&x| dark(x, y)).count()).max().unwrap_or(0);
    let tallest = (0..img.width()).map(|x| (0..img.height()).filter(|&y| dark(x, y)).count()).max().unwrap_or(0);
    assert!((71..=73).contains(&widest) && (71..=73).contains(&tallest), "{widest} × {tallest} pixels");
    // The help names the point for the symbol sizes people type.
    let entry = |cmd: &str, key: &str| {
        let help = s.registry.get(cmd).map(|c| c.params).unwrap_or_default();
        rustgis_engine::param_list(help).unwrap_or_default().iter().find(|p| p.key == key).map(|p| p.text.to_string()).unwrap_or_default()
    };
    for (cmd, key) in [
        ("layer.marker", "size"),
        ("layer.outline", "width"),
        ("layer.symbology", "minSize"),
        ("layer.symbology", "maxSize"),
        ("layer.sizeBy", "minSize"),
        ("layout.addElement", "width"),
        ("layout.update", "width"),
    ] {
        let text = entry(cmd, key);
        assert!(text.contains("1/96 inch"), "{cmd} {key}: {text:?}");
    }
    // Inside layer.lineStrokes' strokes, its widths and offsets name it.
    let strokes = entry("layer.lineStrokes", "strokes");
    for named in [r#""width"?: points|null (1/96 inch;"#, r#""offset"?: points (1/96 inch;"#] {
        assert!(strokes.contains(named), "{named} in {strokes:?}");
    }
    // So do the other symbol lengths (#4205): line marks, fill patterns, diagrams, effects,
    // aggregations, graphics, layout outlines, and the three label lengths drawn as a symbol's.
    for (cmd, key) in [
        ("layer.symbolBy", "size"),
        ("layer.symbolBy", "strokeWidth"),
        ("layer.diagram", "size"),
        ("layer.diagram", "outline"),
        ("layer.shadow", "dx"),
        ("layer.shadow", "dy"),
        ("layer.shadow", "blur"),
        ("layer.glow", "spread"),
        ("layer.glow", "blur"),
        ("layer.aggregation", "size"),
        ("layer.aggregation", "distance"),
        ("layer.aggregation", "ringWidth"),
        ("layer.aggregation", "gap"),
        ("layer.aggregation", "centerSize"),
        ("layer.aggregation", "symbolSize"),
        ("layer.aggregation", "radius"),
        ("graphics.add", "width"),
        ("graphics.add", "size"),
        ("graphics.style", "width"),
        ("graphics.style", "size"),
        ("graphics.edit", "width"),
        ("graphics.edit", "size"),
        ("labels.placement", "clearance"),
        ("labels.placement", "removeDuplicates"),
        ("labels.placement", "callout"),
        ("layout.addElement", "barOutline"),
        ("layout.update", "barOutline"),
        ("layout.update", "border"),
        ("layout.update", "extentIndicator"),
        ("layout.addElement", "dash"),
        ("layout.update", "dash"),
        ("layout.addElement", "background"),
        ("layout.addElement", "patchHeight"),
        ("layout.addElement", "patchWidth"),
        ("layout.update", "patchWidth"),
        ("layout.addElement", "of"),
        ("layer.aggregation", "radiusUnit"),
        ("layout.addElement", "lineWidth"),
    ] {
        let text = entry(cmd, key);
        assert!(text.contains("1/96 inch"), "{cmd} {key}: {text:?}");
    }
    for named in [
        r#""dash"?: [points (1/96 inch)"#,
        r#""size"?: points (1/96 inch; a marker's size"#,
        r#""interval"?: points (1/96 inch;"#,
        r#""offsetAlong"?: points (1/96 inch;"#,
        r#""averageAngle"?: points (1/96 inch;"#,
        r#""startWidth"?: points (1/96 inch;"#,
        r#""endWidth"?: points (1/96 inch;"#,
        r#""headLength"?: points (1/96 inch;"#,
        r#""headThickness"?: points (1/96 inch;"#,
    ] {
        assert!(strokes.contains(named), "{named} in {strokes:?}");
    }
    let fills = entry("layer.fillLayers", "fills");
    for named in [
        r#""spacing"?: points (1/96 inch)"#,
        r#""width"?: a hatch line's width in points of 1/96 inch"#,
        r#""offset"?: points (1/96 inch)"#,
        r#""size"?: a marker's size in points of 1/96 inch"#,
        r#""outlineWidth"?: points (1/96 inch)"#,
        r#""displacement"?: [across, down] points (1/96 inch)"#,
        r#""distance"?: points|null (1/96 inch;"#,
    ] {
        assert!(fills.contains(named), "{named} in {fills:?}");
    }
}

fn herd_legend(s: &Session) -> Vec<String> {
    s.map().layer_by_name("Herds").unwrap().renderer.legend().into_iter().map(|e| e.label).collect()
}

fn herd_classes(s: &Session) -> Vec<String> {
    match &s.map().layer_by_name("Herds").unwrap().renderer {
        rustgis_map::Renderer::Unique { classes, .. } => classes.iter().map(|c| c.0.clone()).collect(),
        r => panic!("{r:?}"),
    }
}

/// #1340: Unique Values on an integer field lists its classes and legend by number, as on a text
/// field holding only numbers; a text field of other text keeps text order.
#[test]
fn unique_values_on_a_number_field_are_in_numeric_order() {
    let herds = [10153, 12490, 14443, 1741, 1910, 19947, 2723, 3076, 3672, 4060, 5985, 7636, 9081, 9627];
    let mut s = numbered_points(&herds);
    let mut sorted = herds.to_vec();
    sorted.sort_unstable();
    let numbers: Vec<String> = sorted.iter().map(i64::to_string).collect();
    let mut legend = numbers.clone();
    legend.push("<all other values>".into());
    for field in ["n", "code"] {
        let mark = s.notice_mark();
        s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": field})).unwrap();
        assert_eq!(herd_classes(&s), numbers, "{field}");
        assert_eq!(herd_legend(&s), legend, "{field}");
        // Every value has a class: nothing to say.
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("past the first")), "{:?}", s.notices_since(mark));
    }
    // A renamed class keeps its value's row.
    s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "n"})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "Herds", "value": "9627", "label": "Most"})).unwrap();
    let mut renamed = legend.clone();
    renamed[sorted.iter().position(|v| *v == 9627).unwrap()] = "Most".into();
    assert_eq!(herd_legend(&s), renamed);
    // Text: text order.
    s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "name"})).unwrap();
    let mut names: Vec<String> = herds.iter().map(|n| format!("h{n}")).collect();
    names.sort();
    assert_eq!(herd_classes(&s), names);
    names.push("<all other values>".into());
    assert_eq!(herd_legend(&s), names);
}

/// More values than Unique Values keeps: the first by number (or by text, for text) are classes,
/// and the features past them are said, with how many, whether classed by a field or an
/// expression.
#[test]
fn unique_values_on_a_field_say_what_is_past_their_classes() {
    let max = rustgis_map::symbology::MAX_UNIQUE;
    // 100 values, each on two features, in no order.
    let values: Vec<i64> = (0..100).rev().chain(0..100).map(|i| i * 7).collect();
    let mut s = numbered_points(&values);
    let past = 2 * (100 - max);
    let first: Vec<String> = (0..max as i64).map(|i| (i * 7).to_string()).collect();
    for field in ["n", "code"] {
        let mark = s.notice_mark();
        s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": field})).unwrap();
        assert_eq!(herd_classes(&s), first, "{field}");
        let said = format!(
            "Herds: {past} features whose value is past the first {max} values of {field} (by number) are drawn as <all other values>; maxClasses up to 1000 keeps more"
        );
        assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{said}\n{:?}", s.notices_since(mark));
    }
    let mark = s.notice_mark();
    s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "expression": "n"})).unwrap();
    assert_eq!(herd_classes(&s), first);
    let said = format!("Herds: {past} features whose value is past the first {max} values the expression gives (by number)");
    assert!(s.notices_since(mark).iter().any(|n| n.text.starts_with(&said)), "{:?}", s.notices_since(mark));
    // Text: the first in text order.
    let mark = s.notice_mark();
    s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "name"})).unwrap();
    let mut names: Vec<String> = (0..100).map(|i| format!("h{}", i * 7)).collect();
    names.sort();
    assert_eq!(herd_classes(&s), names[..max]);
    let said = format!("Herds: {past} features whose value is past the first {max} values of name (in text order)");
    assert!(s.notices_since(mark).iter().any(|n| n.text.starts_with(&said)), "{:?}", s.notices_since(mark));
    // A selection of fewer values says nothing.
    let mark = s.notice_mark();
    s.run("layer.definitionQuery", &json!({"layer": "Herds", "where": "n < 300"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "n"})).unwrap();
    assert_eq!(herd_classes(&s).len(), 43);
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("past the first")), "{:?}", s.notices_since(mark));
}

/// #3586: `maxClasses` keeps more values than the first 64 as classes, by a field or an
/// expression, and is refused out of its range or with another symbology.
#[test]
fn unique_values_keep_as_many_classes_as_asked() {
    let max = rustgis_map::symbology::MAX_UNIQUE;
    // 100 values, each on two features, in no order.
    let values: Vec<i64> = (0..100).rev().chain(0..100).map(|i| i * 7).collect();
    let mut s = numbered_points(&values);
    let all: Vec<String> = (0..100i64).map(|i| (i * 7).to_string()).collect();
    let past = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("past the first")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    for (key, by) in [("field", "n"), ("field", "code"), ("expression", "n * 1")] {
        // Every value a class: nothing to say.
        let mark = s.notice_mark();
        s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", key: by, "maxClasses": 100})).unwrap();
        assert_eq!(herd_classes(&s), all, "{by}");
        assert!(past(&s, mark).is_empty(), "{by}: {:?}", s.notices_since(mark));
        // Fewer than the values: the first, and the rest said with the number asked for.
        let mark = s.notice_mark();
        s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", key: by, "maxClasses": 80})).unwrap();
        assert_eq!(herd_classes(&s), all[..80], "{by}");
        let values = if key == "field" { format!("of {by}") } else { "the expression gives".into() };
        let said = format!(
            "Herds: 40 features whose value is past the first 80 values {values} (by number) are drawn as <all other values>; maxClasses up to 1000 keeps more"
        );
        assert_eq!(past(&s, mark), [said], "{by}");
        // The colours past the default ramp's ten differ from the first ten's.
        let fills: Vec<rustgis_map::Rgba> = match &s.map().layer_by_name("Herds").unwrap().renderer {
            rustgis_map::Renderer::Unique { classes, .. } => classes.iter().map(|c| c.1.fill).collect(),
            r => panic!("{r:?}"),
        };
        assert_ne!(fills[10], fills[0], "{by}");
        // Not given (or null): the first 64, as before.
        let mark = s.notice_mark();
        s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", key: by, "maxClasses": null})).unwrap();
        assert_eq!(herd_classes(&s), all[..max], "{by}");
        assert_eq!(past(&s, mark).len(), 1, "{by}");
    }
    // At the most, with more values than it: nothing more to keep, so no hint.
    let many: Vec<i64> = (0..1001).collect();
    let mut big = numbered_points(&many);
    let mark = big.notice_mark();
    big.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "n", "maxClasses": 1000})).unwrap();
    assert_eq!(herd_classes(&big).len(), 1000);
    assert_eq!(
        past(&big, mark),
        ["Herds: 1 features whose value is past the first 1000 values of n (by number) are drawn as <all other values>"]
    );
    // Refused: out of range, not a whole number, or with another symbology; the layer stays.
    let before = herd_classes(&s);
    for bad in [json!(0), json!(1001), json!(-1), json!(64.5), json!("64.5"), json!("many"), json!(true), json!(1e20), json!([100])] {
        let e = s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "n", "maxClasses": bad})).unwrap_err();
        assert_eq!(e, "maxClasses is a whole number from 1 to 1000", "{bad}");
    }
    for kind in ["graduated", "single", "proportional"] {
        let e = s.run("layer.symbology", &json!({"layer": "Herds", "type": kind, "field": "n", "maxClasses": 100})).unwrap_err();
        assert_eq!(e, "maxClasses goes with Unique Values (type unique)", "{kind}");
    }
    assert_eq!(herd_classes(&s), before);
    // A whole number written as other whole-number parameters take one: with a decimal point
    // (forms send numbers as floats), or as text, spaces round it included.
    for (given, kept) in [(json!(80.0), 80), (json!("90"), 90), (json!(" 70 "), 70)] {
        s.run("layer.symbology", &json!({"layer": "Herds", "type": "unique", "field": "n", "maxClasses": given})).unwrap();
        assert_eq!(herd_classes(&s).len(), kept, "{given}");
    }
}

/// Subtypes draw the layer by Unique Values of the subtype field: past 64 values, the features
/// drawn as <all other values> are said too.
#[test]
fn subtypes_say_what_is_past_their_classes() {
    let max = rustgis_map::symbology::MAX_UNIQUE;
    let subtypes = json!([{"code": 0, "name": "None"}, {"code": 7, "name": "Seven"}]);
    let past = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("past the first")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    // 100 values, each on two features.
    let values: Vec<i64> = (0..100).rev().chain(0..100).map(|i| i * 7).collect();
    let mut s = numbered_points(&values);
    let mark = s.notice_mark();
    s.run("data.subtypes", &json!({"layer": "Herds", "field": "n", "subtypes": subtypes})).unwrap();
    let first: Vec<String> = (0..max as i64).map(|i| (i * 7).to_string()).collect();
    assert_eq!(herd_classes(&s), first);
    let said = format!(
        "Herds: {} features whose value is past the first {max} values of n (by number) are drawn as <all other values>",
        2 * (100 - max)
    );
    assert_eq!(past(&s, mark), [said]);
    // Only the features a definition query lets through are drawn, so only they are counted;
    // the classes still come from every feature.
    s.run("layer.definitionQuery", &json!({"layer": "Herds", "where": "n >= 600"})).unwrap();
    let mark = s.notice_mark();
    s.run("data.subtypes", &json!({"layer": "Herds", "field": "n", "subtypes": subtypes})).unwrap();
    assert_eq!(herd_classes(&s), first, "classes from every feature");
    let said = format!(
        "Herds: {} features whose value is past the first {max} values of n (by number) are drawn as <all other values>",
        2 * (100 - 600 / 7 - 1)
    );
    assert_eq!(past(&s, mark), [said]);
    s.run("layer.definitionQuery", &json!({"layer": "Herds", "where": "n < 300"})).unwrap();
    let mark = s.notice_mark();
    s.run("data.subtypes", &json!({"layer": "Herds", "field": "n", "subtypes": subtypes})).unwrap();
    assert!(past(&s, mark).is_empty(), "every drawn feature has a class");
    s.run("layer.definitionQuery", &json!({"layer": "Herds", "where": ""})).unwrap();
    // Not drawn by them, or with fewer values: nothing to say.
    let mark = s.notice_mark();
    s.run("data.subtypes", &json!({"layer": "Herds", "field": "n", "subtypes": subtypes, "symbolize": false})).unwrap();
    assert!(past(&s, mark).is_empty());
    let mut s = numbered_points(&[0, 7, 14, 7]);
    let mark = s.notice_mark();
    s.run("data.subtypes", &json!({"layer": "Herds", "field": "n", "subtypes": subtypes})).unwrap();
    assert_eq!(herd_classes(&s), ["0", "7", "14"]);
    assert!(past(&s, mark).is_empty());
}

/// A layer's style exported as a QGIS style reads back onto a layer: its symbol as it was; what
/// the style can't hold yet is said, with its loss code (#882 piece 14a).
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_style_exported_as_qgis_reads_back() {
    let guard = Dir::new("qgis-export");
    let path = guard.0.join("cities.qml").to_string_lossy().to_string();
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let symbol = |s: &Session| s.map().layer(id).unwrap().symbol(0);
    let one = rustgis_map::Symbol { size: 9.5, ..rustgis_map::Symbol::default_for(rustgis_data::GeometryType::Point, 3) };
    let l = s.map_mut().layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(one);
    // (Labels stacked on two lines where one doesn't fit, which QGIS has no setting for.)
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.stack = true;
    let before = symbol(&s);
    let mark = s.notice_mark();
    let r = s.run("style.exportQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    assert_eq!(r["path"], path.as_str());
    assert_eq!(r["notes"][0]["loss"], "dropped.qgis-export", "{r}");
    assert!(
        s.notices_since(mark).iter().any(|n| n.text.starts_with("Cities: its label settings QGIS has no setting for")
            && n.loss() == Some(rustgis_data::loss::LossCode::DroppedQgisExport)),
        "{:?}",
        s.notices_since(mark)
    );
    let written = std::fs::read_to_string(&path).unwrap();
    assert!(written.contains("<renderer-v2 type=\"singleSymbol\"") && written.contains("<labeling type=\"simple\">"), "{written}");
    // Another symbol, then the style read back: the one exported.
    s.run("layer.color", &json!({"layer": "Cities", "color": "#102030"})).unwrap();
    assert_ne!(symbol(&s), before);
    s.run("style.importQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    let after = symbol(&s);
    assert_eq!((after.fill, after.stroke, after.marker), (before.fill, before.stroke, before.marker));
    assert!((after.size - before.size).abs() < 1e-4 && (after.stroke_width - before.stroke_width).abs() < 1e-4, "{after:?} {before:?}");
    // Sized by a field's values, on a layer that has the field and on one that hasn't: said there.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "proportional", "field": "pop_max"})).unwrap();
    let sized = s.map().layer(id).unwrap().renderer.clone();
    s.run("style.exportQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "single"})).unwrap();
    s.run("style.importQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().renderer, sized);
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, written.replace("value=\"pop_max\"", "value=\"gone\"")).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    let said = |r: &serde_json::Value| {
        r["notes"].as_array().unwrap().iter().any(|n| {
            n["loss"] == "approximated.qgis-import" && n["text"].as_str().unwrap().starts_with("its sizes by the values of the field gone")
        })
    };
    assert!(said(&r), "{r}");
    assert!(matches!(s.map().layer(id).unwrap().renderer, rustgis_map::Renderer::Single(_)));
    // Beside classes too.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    s.run("style.exportQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    let written = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, written.replace("value=\"pop_max\"", "value=\"gone\"")).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "path": path})).unwrap();
    assert!(said(&r), "{r}");
    assert!(s.map().layer(id).unwrap().size_by.is_none());
}

#[test]
fn symbology_classes_follow_the_definition_query() {
    let mut s = world();
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": "continent = 'Europe'"})).unwrap();
    let shown = |s: &Session, field: &str| -> Vec<rustgis_data::Value> {
        let l = s.map().layer_by_name("Countries").unwrap();
        let fi = l.dataset.field_index(field).unwrap();
        l.visible_rows().iter().enumerate().filter(|(_, v)| **v).map(|(r, _)| l.dataset.value(r, fi).to_value()).collect()
    };
    // The top class ends at the largest country drawn, not at China (#236).
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 5})).unwrap();
    let top = shown(&s, "pop_est").iter().filter_map(|v| v.as_f64()).fold(f64::MIN, f64::max);
    let rustgis_map::Renderer::Graduated { breaks, .. } = &s.map().layer_by_name("Countries").unwrap().renderer else {
        panic!("graduated renderer expected")
    };
    assert_eq!(breaks.last().copied(), Some(top));
    // Unique values list only the values drawn.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "income_grp"})).unwrap();
    let mut drawn: Vec<String> = shown(&s, "income_grp").iter().map(|v| v.to_string()).collect();
    drawn.sort();
    drawn.dedup();
    let rustgis_map::Renderer::Unique { classes, .. } = &s.map().layer_by_name("Countries").unwrap().renderer else {
        panic!("unique renderer expected")
    };
    assert_eq!(classes.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(), drawn);
    // Classes are taken once: changing the query keeps them.
    let before = s.map().layer_by_name("Countries").unwrap().renderer.clone();
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": ""})).unwrap();
    assert_eq!(s.map().layer_by_name("Countries").unwrap().renderer, before);
    // A query no country passes leaves nothing to class.
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": "continent = 'Atlantis'"})).unwrap();
    let err = s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est"})).unwrap_err();
    assert!(err.contains("definition query"), "{err}");
}

#[test]
fn custom_colour_ramps_add_apply_save_and_travel() {
    use rustgis_map::{Ramp, RasterRenderer, Renderer, Rgba};
    let dir = std::env::temp_dir().join(format!("rustgis-ramps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |n: &str| dir.join(n).display().to_string();
    let mut s = world();
    let file = r##"[
        {"name": "Phosphor Frostfire", "kind": "diverging", "stops": ["#eff6ff", "#7b5ca6", "#fff5da"]},
        {"name": "Brand", "kind": "qualitative", "stops": ["#112233", "#445566"]}
    ]"##;
    let r = s.run("ramp.add", &json!({"text": file})).unwrap();
    assert_eq!(r["added"], json!(["Phosphor Frostfire", "Brand"]));
    // One ramp on its own is a file too; the same name replaces it.
    s.run("ramp.add", &json!({"text": r##"{"name": "brand", "kind": "qualitative", "stops": ["#112233", "#445566", "#778899"]}"##}))
        .unwrap();
    assert_eq!(s.project.ramps.len(), 2);
    for bad in
        [r##"{"name": "Ember", "stops": ["#000000", "#ffffff"]}"##, r##"[]"##, r##"{"name": "x", "stops": ["#000000"]}"##, "not json"]
    {
        assert!(s.run("ramp.add", &json!({"text": bad})).is_err(), "{bad}");
    }
    assert_eq!(s.project.ramps.len(), 2, "a refused file adds nothing");
    assert_eq!(s.run("project.connections", &Value::Null).unwrap()["ramps"], json!(["Phosphor Frostfire", "brand"]));

    // Three classes from a three-stop ramp take its colours as they are.
    s.run(
        "layer.symbology",
        &json!({"layer": "Cities", "type": "graduated", "field": "pop_max", "classes": 3, "ramp": "phosphor frostfire"}),
    )
    .unwrap();
    let fills = |s: &Session| match &s.map().layer_by_name("Cities").unwrap().renderer {
        Renderer::Graduated { symbols, ramp, .. } => (symbols.iter().map(|y| y.fill).collect::<Vec<_>>(), ramp.name().to_string()),
        r => panic!("{r:?}"),
    };
    let stops = vec![Rgba::rgb(0xef, 0xf6, 0xff), Rgba::rgb(0x7b, 0x5c, 0xa6), Rgba::rgb(0xff, 0xf5, 0xda)];
    assert_eq!(fills(&s), (stops.clone(), "Phosphor Frostfire".to_string()));
    // Color Scheme recolours with a custom ramp too.
    s.run("layer.ramp", &json!({"layer": "Countries", "ramp": "Brand"})).unwrap();
    assert!(s.run("layer.ramp", &json!({"layer": "Countries", "ramp": "Nope"})).is_err());

    // Saved with the project, and inside the layer's renderer.
    let p = rustgis_engine::Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
    assert_eq!(p.ramps, s.project.ramps);
    // A layer file carries the ramp to a project that doesn't have it.
    s.run("layer.save", &json!({"layer": "Cities", "path": path("cities.rgislyr")})).unwrap();
    s.run("ramp.save", &json!({"path": path("mine.rgisramp")})).unwrap();
    s.run("ramp.remove", &json!({"name": "PHOSPHOR FROSTFIRE"})).unwrap();
    assert!(s.run("ramp.remove", &json!({"name": "Phosphor Frostfire"})).is_err());
    assert_eq!(fills(&s).0, stops, "removing a ramp leaves layers that use it alone");
    // ...which can still be restyled with it, by name or by leaving the ramp out.
    let grad = json!({"layer": "Cities", "type": "graduated", "field": "pop_max", "classes": 3, "method": "quantile"});
    let mut named = grad.clone();
    named["ramp"] = json!("Phosphor Frostfire");
    s.run("layer.symbology", &named).unwrap();
    assert_eq!(fills(&s), (stops.clone(), "Phosphor Frostfire".to_string()));
    s.run("layer.symbology", &grad).unwrap();
    assert_eq!(fills(&s).1, "Phosphor Frostfire", "a ramp left out is kept");
    named["ramp"] = json!("Nope");
    assert!(s.run("layer.symbology", &named).is_err(), "an unknown ramp is an error");
    // A hand-edited project's repeated or built-in names are made unique, keeping every ramp.
    let mut p = s.project.clone();
    p.ramps = serde_json::from_str(
        r##"[{"name": "Brand", "stops": ["#000000", "#ffffff"]}, {"name": "brand", "stops": ["#111111", "#ffffff"]},
            {"name": "Ember", "stops": ["#222222", "#ffffff"]}, {"name": "jet", "stops": ["#333333", "#ffffff"]}]"##,
    )
    .unwrap();
    let jet = p.ramps.last().cloned().unwrap();
    fn graduated(p: &mut Project) -> Option<&mut Renderer> {
        p.maps.iter_mut().flat_map(|m| m.layers.iter_mut()).find(|l| l.name == "Cities").map(|l| &mut l.renderer)
    }
    if let Some(Renderer::Graduated { ramp, .. }) = graduated(&mut p) {
        *ramp = Ramp::Custom(Box::new(jet.clone()));
    }
    let _ = p.normalize();
    // The matplotlib library's names are built-in too: an older project's own "jet" is kept as
    // "jet (custom)", while layers keep the copy of it they hold.
    assert_eq!(p.ramps.iter().map(|r| r.name()).collect::<Vec<_>>(), ["Brand", "brand 2", "Ember (custom)", "jet (custom)"]);
    assert!(matches!(graduated(&mut p), Some(Renderer::Graduated { ramp: Ramp::Custom(c), .. }) if **c == jet));
    let mut t = world();
    t.run("layer.addData", &json!({"path": path("cities.rgislyr")})).unwrap();
    match &t.map().layer_by_name("Cities (2)").unwrap().renderer {
        Renderer::Graduated { symbols, ramp: Ramp::Custom(c), .. } => {
            assert_eq!(c.name(), "Phosphor Frostfire");
            assert_eq!(symbols.iter().map(|y| y.fill).collect::<Vec<_>>(), stops);
        }
        r => panic!("{r:?}"),
    }
    // The saved file adds them back.
    t.run("ramp.add", &json!({"path": path("mine.rgisramp")})).unwrap();
    assert_eq!(t.project.ramps.len(), 2);
    assert!(new_session(Project::default()).run("ramp.save", &json!({"path": path("none.rgisramp")})).is_err());

    // Rasters: stretch and classify with a custom ramp.
    let mut r = with_raster();
    r.run("ramp.add", &json!({"path": path("mine.rgisramp")})).unwrap();
    r.run("raster.symbology", &json!({"type": "stretch", "ramp": "Phosphor Frostfire"})).unwrap();
    let style = |r: &Session| r.map().layers.first().unwrap().raster.as_ref().unwrap().style.renderer.clone();
    assert!(matches!(style(&r), RasterRenderer::Stretch { ramp: Ramp::Custom(_), .. }));
    r.run("raster.symbology", &json!({"type": "classify", "classes": 3})).unwrap();
    assert!(matches!(style(&r), RasterRenderer::Classify { ramp: Ramp::Custom(_), .. }), "classify keeps the ramp");
    r.run("ramp.remove", &json!({"name": "Phosphor Frostfire"})).unwrap();
    r.run("raster.symbology", &json!({"type": "classify", "classes": 4, "ramp": "Phosphor Frostfire"})).unwrap();
    assert!(matches!(style(&r), RasterRenderer::Classify { ramp: Ramp::Custom(_), .. }), "the raster's own copy is found by name");
    assert!(r.run("raster.symbology", &json!({"type": "stretch", "ramp": "Nope"})).is_err());
    assert!(rustgis_engine::cmd::share::map_png(&mut r, Some(200.0), Some(150.0), None).unwrap().len() > 1000);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Unsupported or missing layers are refused without changing the project.
#[test]
fn polygon_no_fill_refuses_other_layers() {
    let mut s = with_raster();
    let raster = s.active_layer.unwrap();
    for layer in [json!("Cities"), json!("Rivers"), json!(raster), json!(99999)] {
        let before = serde_json::to_value(&s.project).unwrap();
        assert!(s.run("layer.noFill", &json!({"layer": layer})).is_err());
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
    }
    assert!(new_session(Project::default()).run("layer.noFill", &Value::Null).is_err());
}

/// After No Fill, a new symbology or a fill in the symbol's colour draws fills again (#1301), on
/// a layer read into memory (its symbols' fills made transparent) and on a streamed or mixed one
/// (a transparent fill over symbols that points and lines share) alike. Gradient fills, with
/// colours of their own, always did.
#[test]
fn fills_come_back_after_no_fill() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};
    let square = |x: f64| {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x, 0.0),
            Coord::new(x + 1.0, 0.0),
            Coord::new(x + 1.0, 1.0),
            Coord::new(x, 1.0),
            Coord::new(x, 0.0),
        ]]])
    };
    let dataset = |mixed: bool| {
        let mut ds =
            Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("kind", FieldType::Text), Field::new("n", FieldType::Integer)]);
        for (i, kind) in ["a", "b", "a"].into_iter().enumerate() {
            ds.push(Some(square(i as f64 * 2.0)), vec![Attr::Text(kind.into()), Attr::Int(i as i64)]);
        }
        if mixed {
            ds.push(Some(Geometry::Point(Coord::new(10.0, 0.5))), vec![Attr::Text("a".into()), Attr::Int(9)]);
        }
        ds
    };
    // Whether the polygons draw a fill: each of them, or, with none loaded (a streamed layer
    // away from its features), the layer's own fills over its symbol.
    let filled = |s: &Session| {
        let l = s.map().layer(s.active_layer.unwrap()).unwrap();
        let draws = |fills: &[rustgis_map::fills::FillLayer], fill: rustgis_map::Rgba| {
            if fills.is_empty() { fill.a() > 0 } else { fills.iter().any(|f| f.draws(fill)) }
        };
        let polygons: Vec<usize> =
            (0..l.dataset.features.len()).filter(|r| matches!(l.dataset.features[*r].geometry, Some(Geometry::Polygon(_)))).collect();
        if polygons.is_empty() {
            draws(&l.fill_layers, l.renderer.base_symbol().fill)
        } else {
            polygons.iter().all(|r| draws(l.fills(*r), l.symbol(*r).fill))
        }
    };
    for case in ["memory", "mixed", "streamed"] {
        let mut s = new_session(Project::default());
        if case == "streamed" {
            let path = std::env::temp_dir().join(format!("rustgis-engine-{}-fill-after-no-fill.geojson", std::process::id()));
            std::fs::write(&path, rustgis_data::io::to_geojson(&dataset(false)).to_string()).unwrap();
            s.run("layer.addData", &json!({"path": path.to_string_lossy(), "stream": true})).unwrap();
            let _ = std::fs::remove_file(path);
            let id = s.active_layer.unwrap();
            let l = s.map_mut().layer_mut(id).unwrap();
            assert!(l.is_streamed());
            l.dataset.features.truncate_rows(0);
        } else {
            let id = s.map_mut().add_dataset(dataset(case == "mixed"));
            s.active_layer = Some(id);
        }
        let id = s.active_layer.unwrap();
        assert!(filled(&s), "{case}: filled to begin with");
        let steps = [
            json!({"command": "layer.restoreFill", "params": {}}),
            json!({"command": "layer.symbology", "params": {"type": "single"}}),
            json!({"command": "layer.symbology", "params": {"type": "unique", "field": "kind"}}),
            // Again on the same field and scheme, which carries the classes over.
            json!({"command": "layer.symbology", "params": {"type": "unique", "field": "kind"}}),
            json!({"command": "layer.restoreFill", "params": {}}),
            json!({"command": "layer.symbology", "params": {"type": "graduated", "field": "n", "classes": 2}}),
            json!({"command": "layer.symbology", "params": {"type": "graduated", "field": "n", "classes": 2}}),
            json!({"command": "layer.restoreFill", "params": {}}),
            json!({"command": "layer.ramp", "params": {"ramp": "Harbour"}}),
            json!({"command": "layer.color", "params": {"color": "#336699"}}),
            json!({"command": "layer.fillLayers", "params": {"fills": [{"pattern": "solid"}]}}),
            json!({"command": "layer.fillLayers", "params": {"fills": [{"pattern": "hatch", "angle": 45}]}}),
            json!({"command": "layer.fillLayers", "params": {"fills": []}}),
            json!({"command": "layer.fillLayers", "params": {"fills": [{"pattern": "gradient", "color": "#336699"}]}}),
        ];
        // Graduated classes need values, which the streamed layer hasn't loaded.
        for step in steps.into_iter().filter(|st| case != "streamed" || st["params"]["type"] != "graduated") {
            s.run("layer.noFill", &Value::Null).unwrap();
            assert!(!filled(&s), "{case}: No Fill hides the fills before {step}");
            // The path each layer takes: a transparent fill over the symbols of a streamed or
            // mixed layer, the symbols' own fills made transparent on the other.
            let l = s.map().layer(id).unwrap();
            let over = matches!(l.fill_layers.as_slice(), [f] if f.color.is_some_and(|c| c.a() == 0));
            assert_eq!(over, case != "memory", "{case}: No Fill's path");
            assert_eq!(l.no_fill, Some(if over { rustgis_map::NoFill::Override } else { rustgis_map::NoFill::Symbols }));
            s.run(step["command"].as_str().unwrap(), &step["params"]).unwrap();
            assert!(filled(&s), "{case}: {step} after No Fill draws fills");
            if step["command"] == "layer.restoreFill" {
                assert!(s.map().layer(id).unwrap().no_fill.is_none());
                s.run("edit.undo", &Value::Null).unwrap();
                assert!(!filled(&s), "{case}: undo restores No Fill");
                let marker = Some(if over { rustgis_map::NoFill::Override } else { rustgis_map::NoFill::Symbols });
                assert_eq!(s.map().layer(id).unwrap().no_fill, marker, "{case}: undo restores No Fill's marker");
                s.run("edit.redo", &Value::Null).unwrap();
                assert!(filled(&s), "{case}: redo restores fills");
            }
        }
        // A fill given its own transparent colour leaves the polygons unfilled.
        for colour in ["#11223300", "#00000000"] {
            s.run("layer.symbology", &json!({"type": "single"})).unwrap();
            s.run("layer.noFill", &Value::Null).unwrap();
            s.run("layer.fillLayers", &json!({"fills": [{"pattern": "solid", "color": colour}]})).unwrap();
            assert!(!filled(&s), "{case}: a transparent fill {colour} stays transparent");
            // A new symbology then keeps that fill and turns No Fill off, showing the symbols'
            // fills under it.
            s.run("layer.symbology", &json!({"type": "single"})).unwrap();
            let l = s.map().layer(id).unwrap();
            assert!(
                matches!(l.fill_layers.as_slice(), [f] if f.color.is_some_and(|c| c.a() == 0)),
                "{case}: the chosen fill {colour} stays"
            );
            assert_eq!(l.no_fill, None, "{case}: No Fill is off");
            assert!(l.renderer.base_symbol().fill.a() > 0, "{case}: the symbol's fill is shown");
        }
        // One class's fills after No Fill show that class alone: a hatch, or its symbol's own
        // fill ([]). The streamed layer has no rows loaded to look at.
        if case != "streamed" {
            // Without the transparent layer fill chosen above, which a class without fills takes.
            s.run("layer.fillLayers", &json!({"fills": []})).unwrap();
            for fills in [json!([{"pattern": "hatch"}]), json!([])] {
                s.run("layer.symbology", &json!({"type": "unique", "field": "kind"})).unwrap();
                s.run("layer.noFill", &Value::Null).unwrap();
                s.run("layer.fillLayers", &json!({"value": "a", "fills": fills})).unwrap();
                let l = s.map().layer(id).unwrap();
                let shows = |row: usize| {
                    l.fills(row).iter().any(|f| f.draws(l.symbol(row).fill)) || (l.fills(row).is_empty() && l.symbol(row).fill.a() > 0)
                };
                assert!(shows(0) && shows(2), "{case}: class a shows with {fills}");
                assert!(!shows(1), "{case}: class b keeps No Fill with {fills}");
            }
        }
    }
    // A fill colour chosen transparent isn't No Fill: a new symbology keeps it.
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(dataset(false));
    s.active_layer = Some(id);
    s.run("layer.color", &json!({"color": "#33669900"})).unwrap();
    s.run("layer.symbology", &json!({"type": "unique", "field": "kind"})).unwrap();
    assert!(!filled(&s), "a chosen transparent fill stays");
    assert!(s.run("layer.restoreFill", &Value::Null).is_err(), "Restore Fill is off without No Fill");
    assert!(!filled(&s), "an explicit transparent colour stays");
}

/// While No Fill hides the fills, a swatch shows the opacity Restore Fill gives back
/// (`hidden_fill_opacity`): a colour picked from it is drawn, and No Fill and Restore Fill work on
/// it as before, for the layer's symbol and a class's alike (#2308). A fill No Fill doesn't hide
/// by its opacity (a mixed layer's), or one shown since, is shown as it is.
#[test]
fn a_swatch_shows_the_opacity_no_fill_hid() {
    use rustgis_engine::cmd::layer::hidden_fill_opacity;
    use rustgis_map::symbology::ClassRef;
    // The layer's symbol, as the Fill swatches pick it.
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let fill = |s: &Session| s.map().layer(id).unwrap().renderer.base_symbol().fill;
    let opacity = fill(&s).a();
    assert!(opacity > 0);
    assert_eq!(hidden_fill_opacity(s.map().layer(id).unwrap(), None), None, "nothing hidden");
    s.run("layer.noFill", &json!({"layer": id})).unwrap();
    assert_eq!(fill(&s).a(), 0);
    let shown = hidden_fill_opacity(s.map().layer(id).unwrap(), None);
    assert_eq!(shown, Some(opacity));
    // A hue picked in the swatch keeps the opacity it shows.
    let red = rustgis_map::Rgba::from_hex("#ff0000").unwrap().with_alpha(opacity);
    s.run("layer.color", &json!({"layer": id, "color": red.hex8()})).unwrap();
    assert_eq!(fill(&s), red);
    assert!(s.map().layer(id).unwrap().no_fill.is_none());
    s.run("layer.noFill", &json!({"layer": id})).unwrap();
    s.run("layer.restoreFill", &json!({"layer": id})).unwrap();
    assert_eq!(fill(&s), red, "No Fill and Restore Fill as before");
    // A class's, as its swatch in the Symbology pane picks it.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    let class = ClassRef::Value("c".into());
    let class_fill = |s: &Session| {
        let mut r = s.map().layer(id).unwrap().renderer.clone();
        let mut fills = Vec::new();
        r.map_symbols(|sym| fills.push(sym.fill));
        fills[2]
    };
    let opacity = class_fill(&s).a();
    s.run("layer.noFill", &Value::Null).unwrap();
    assert_eq!(hidden_fill_opacity(s.map().layer(id).unwrap(), Some(&class)), Some(opacity));
    let red = rustgis_map::Rgba::from_hex("#ff0000").unwrap().with_alpha(opacity);
    s.run("layer.classStyle", &json!({"value": "c", "color": red.hex8()})).unwrap();
    assert_eq!(hidden_fill_opacity(s.map().layer(id).unwrap(), Some(&class)), None, "shown since: as it is");
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert_eq!(class_fill(&s), red);
    // A class transparent before No Fill shows that, as Restore Fill gives it back.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.classStyle", &json!({"value": "c", "color": "#11223300"})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    assert_eq!(hidden_fill_opacity(s.map().layer(id).unwrap(), Some(&class)), Some(0));
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert_eq!(class_fill(&s).a(), 0);
    // The layer's symbol is its renderer's base one: Unique Values' first class, Graduated
    // Colors' last, each given an opacity of its own so that another class's would show.
    for (kind, params) in [
        ("unique", json!({"type": "unique", "field": "name"})),
        ("graduated", json!({"type": "graduated", "field": "pop_est", "classes": 3})),
    ] {
        let mut s = world();
        let id = s.map().layer_by_name("Countries").unwrap().id;
        s.active_layer = Some(id);
        s.run("layer.symbology", &params).unwrap();
        let mut n = 0;
        s.map_mut().layer_mut(id).unwrap().renderer.map_symbols(|sym| {
            n += 1;
            sym.fill = sym.fill.with_alpha(40 + n);
        });
        let base = s.map().layer(id).unwrap().renderer.base_symbol().fill.a();
        s.run("layer.noFill", &Value::Null).unwrap();
        assert_eq!(hidden_fill_opacity(s.map().layer(id).unwrap(), None), Some(base), "{kind}");
    }
    // A mixed layer's No Fill lays a transparent fill over the symbols, whose opacity is their own.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), true);
    s.run("layer.noFill", &Value::Null).unwrap();
    assert_eq!(hidden_fill_opacity(s.map().layer(id).unwrap(), None), None);
}

/// No Fill on again with nothing shown since keeps no record, so a project saved by an earlier
/// RustGIS (No Fill on, nothing kept) still says nothing was kept.
#[test]
fn no_fill_again_without_a_change_starts_no_record_of_what_was_hidden() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    s.map_mut().layer_mut(id).unwrap().hidden_fills = None;
    s.run("layer.noFill", &Value::Null).unwrap();
    assert!(s.map().layer(id).unwrap().hidden_fills.is_none());
    let mark = s.notice_mark();
    s.run("layer.restoreFill", &Value::Null).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("wasn't kept")), "{said:?}");
}

/// A record No Fill on again starts over a project that kept nothing (No Fill saved on by an
/// earlier RustGIS) holds only what it hid, so Restore Fill still says the rest wasn't kept.
#[test]
fn no_fill_again_over_nothing_kept_still_says_what_wasnt_kept() {
    for mixed in [false, true] {
        let (mut s, id) = no_fill_layer(new_session(Project::default()), mixed);
        s.run("layer.noFill", &Value::Null).unwrap();
        s.map_mut().layer_mut(id).unwrap().hidden_fills = None;
        s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "hatch"}]})).unwrap();
        s.run("layer.noFill", &Value::Null).unwrap();
        assert!(s.map().layer(id).unwrap().hidden_fills.as_ref().is_some_and(|h| h.partial), "mixed {mixed}");
        let mark = s.notice_mark();
        s.run("layer.restoreFill", &Value::Null).unwrap();
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let note = if mixed { "didn't keep them" } else { "wasn't kept" };
        assert!(said.iter().any(|t| t.contains(note)), "mixed {mixed}: {said:?}");
        assert!(!said.iter().any(|t| t.contains("changed since")), "mixed {mixed}: {said:?}");
    }
}

/// Applying a saved style or symbolizing by subtype gives the layer a new renderer, so No Fill
/// ends, as with a new symbology: Restore Fill can't put the old fills onto the new classes.
#[test]
fn a_new_renderer_from_a_style_or_subtypes_ends_no_fill() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("style.new", &json!({"name": "plain"})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"name": "plain"})).unwrap();
    let l = s.map().layer(id).unwrap();
    assert!(l.no_fill.is_none() && l.hidden_fills.is_none());
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("turning No Fill off drops")), "{said:?}");
    // A loss, coded (#4367).
    let coded = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedHiddenFill)).count();
    assert_eq!(coded, 1, "{said:?}");
    assert!(s.run("layer.restoreFill", &Value::Null).is_err());

    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.map_mut().layer_mut(id).unwrap().dataset.fields.push(rustgis_data::Field::new("code", rustgis_data::FieldType::Integer));
    s.map_mut().layer_mut(id).unwrap().dataset.features.edit_rows(|rows| {
        for f in rows.iter_mut() {
            f.attrs.push(rustgis_data::Value::Int(1));
        }
    });
    s.run("layer.noFill", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("data.subtypes", &json!({"field": "code", "subtypes": [{"code": 1, "name": "one"}]})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("turning No Fill off drops")), "{said:?}");
    let l = s.map().layer(id).unwrap();
    assert!(l.no_fill.is_none() && l.hidden_fills.is_none());
    let rustgis_map::Renderer::Unique { classes, other, .. } = &l.renderer else { panic!("subtype classes") };
    assert!(classes.iter().all(|(_, symbol)| symbol.fill.a() > 0));
    assert!(other.fill.a() > 0, "the new renderer's fills are drawn after No Fill ends");
}

/// A class's fill colour chosen while No Fill is on is recorded for Restore Fill only while the
/// saved opacities match the symbols: a record of other symbols is left as it is.
#[test]
fn class_style_leaves_a_mismatched_opacity_record_alone() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    s.map_mut().layer_mut(id).unwrap().hidden_fills.as_mut().unwrap().alphas = vec![0x11];
    s.run("layer.classStyle", &json!({"value": "a", "color": "#336699"})).unwrap();
    let hidden = s.map().layer(id).unwrap().hidden_fills.as_ref().unwrap();
    assert_eq!(hidden.alphas, vec![0x11], "{:?}", hidden.alphas);
}

/// The layer's own fill layers No Fill hid don't replace fill layers set since; Restore Fill says
/// it didn't put them back, and says nothing when the layer had none.
#[test]
fn restore_fill_says_when_the_layers_hidden_fill_layers_stay_hidden() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "color": "#00ff00"}]})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "color": "#ff0000"}]})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.noFill", &Value::Null).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("kept 1 fill stack(s) shown since")), "the green hatch replaced: {said:?}");
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "color": "#0000ff"}]})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.restoreFill", &Value::Null).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("fill layer(s) No Fill hid")), "{said:?}");
    assert_eq!(s.map().layer(id).unwrap().fill_layers.len(), 1);

    let (mut s, _) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert!(s.notices_since(mark).is_empty());
}

/// No Fill hides fill layers in a colour of their own on the symbols path too (they draw whatever
/// the symbol's opacity), the layer's and a class's, and Restore Fill puts them back.
#[test]
fn no_fill_hides_fill_layers_in_their_own_colour() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "hatch", "color": "#ff0000"}]})).unwrap();
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "color": "#00ff00"}]})).unwrap();
    let before = s.map().layer(id).unwrap().clone();
    s.run("layer.noFill", &Value::Null).unwrap();
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.no_fill, Some(rustgis_map::NoFill::Symbols));
    assert!(l.fill_layers.is_empty(), "the layer's own hatch is hidden");
    assert!(
        matches!(&l.renderer, rustgis_map::Renderer::Unique { class_fills, .. } if class_fills.is_empty()),
        "the class hatch is hidden"
    );
    s.run("layer.restoreFill", &Value::Null).unwrap();
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.fill_layers, before.fill_layers);
    assert_eq!(l.renderer, before.renderer);
}

/// A style saved while No Fill is on keeps the fills No Fill hid: the class hatch and the symbols'
/// opacities, as the layer had them.
#[test]
fn a_style_saved_during_no_fill_keeps_the_hidden_fills() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "hatch", "color": "#ff0000"}]})).unwrap();
    let before = s.map().layer(id).unwrap().renderer.clone();
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("style.new", &json!({"name": "kept"})).unwrap();
    let style = s.project.styles.iter().find(|t| t.name == "kept").unwrap();
    assert_eq!(style.renderer, before);
    assert!(s.map().layer(id).unwrap().no_fill.is_some(), "the layer itself stays as it is");

    // Clean: no notice. A class given fills of its own since: the hidden hatch is left out, said once.
    let mark = s.notice_mark();
    s.run("style.new", &json!({"name": "clean"})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("layer.fillLayers", &json!({"value": "a", "fills": [{"pattern": "dots"}]})).unwrap();
    let mark = s.notice_mark();
    s.run("style.new", &json!({"name": "dots"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("couldn't be put back")).count(), 1, "{said:?}");
}

/// A whole-layer fill in another colour, set while No Fill is on, is hidden by No Fill on again
/// and comes back with Restore Fill (symbols path: the layer's own fills are drawn).
#[test]
fn no_fill_again_hides_a_layer_fill_set_while_it_is_on() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "color": "#ff0000"}]})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().fill_layers.len(), 1);
    s.run("layer.noFill", &Value::Null).unwrap();
    assert!(s.map().layer(id).unwrap().fill_layers.is_empty());
    s.run("layer.restoreFill", &Value::Null).unwrap();
    assert_eq!(s.map().layer(id).unwrap().fill_layers.len(), 1, "the hatch comes back");
    assert!(s.map().layer(id).unwrap().no_fill.is_none());
}

/// Turning No Fill off with a colour scheme, or with fill layers for the whole layer, says how
/// many hidden fills it drops, once; with nothing hidden it says nothing.
#[test]
fn turning_no_fill_off_says_what_it_drops() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    let mark = s.notice_mark();
    s.run("layer.ramp", &json!({"ramp": "Ember"})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "nothing hidden, nothing dropped");
    s.run("layer.noFill", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("layer.ramp", &json!({"ramp": "Ember"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && said[0].contains("drops"), "{said:?}");
    assert!(s.map().layer(id).unwrap().hidden_fills.is_none());
    // On a mixed layer, a whole-layer fill in any colour turns No Fill off, dropping the layer's
    // own fills it hid.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), true);
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "dots"}]})).unwrap();
    s.run("layer.noFill", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("layer.fillLayers", &json!({"fills": [{"pattern": "hatch", "color": "#ff0000"}]})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && said[0].contains("drops"), "{said:?}");
    assert!(s.map().layer(id).unwrap().no_fill.is_none());
    // A fill colour given to the layer turns No Fill off and says what it drops, too.
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("layer.color", &json!({"layer": id, "color": "#336699"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("drops")), "{said:?}");
    assert!(s.map().layer(id).unwrap().no_fill.is_none());
}

/// A QGIS style with symbols turns No Fill off as Apply Style does, saying what that drops; one
/// without leaves it on.
#[test]
fn qgis_style_turns_no_fill_off_only_with_symbols() {
    let (mut s, id) = no_fill_layer(new_session(Project::default()), false);
    s.run("layer.noFill", &Value::Null).unwrap();
    let qml = |renderer: &str| format!(r#"<qgis version="3.40.0"><renderer-v2 type="{renderer}"/></qgis>"#);
    s.run("style.importQgis", &json!({"text": qml("heatmapRenderer")})).unwrap();
    assert!(s.map().layer(id).unwrap().no_fill.is_some(), "no symbols in it: still on");
    for (case, says) in [("on", true), ("already off", false)] {
        let mark = s.notice_mark();
        s.run("style.importQgis", &json!({"text": qml("nullSymbol")})).unwrap();
        assert!(s.map().layer(id).unwrap().no_fill.is_none(), "{case}: its symbols: off");
        let said = s.notices_since(mark).iter().any(|n| n.text.contains("hidden fill"));
        assert_eq!(said, says, "{case}: the fills it drops are said");
    }
}

/// Restore Fill after an undo puts back what No Fill hid, on both paths: the symbols' own
/// opacities (one of them 0) and the fill stacks of the layer and its classes.
#[test]
fn restore_fill_after_an_undo_puts_back_the_style_from_before_no_fill() {
    for mixed in [false, true] {
        let (mut s, id) = no_fill_layer(new_session(Project::default()), mixed);
        s.run("layer.classStyle", &json!({"value": "a", "color": "#11223340"})).unwrap();
        s.run("layer.classStyle", &json!({"value": "b", "color": "#44556600"})).unwrap();
        if mixed {
            s.run("layer.fillLayers", &json!({"fills": [{"pattern": "dots"}]})).unwrap();
            s.run("layer.fillLayers", &json!({"value": "c", "fills": [{"pattern": "hatch", "angle": 30}]})).unwrap();
        }
        let style = |s: &Session| {
            let l = s.map().layer(id).unwrap();
            (l.renderer.clone(), l.fill_layers.clone())
        };
        let before = style(&s);
        s.run("layer.noFill", &Value::Null).unwrap();
        s.run("layer.outline", &json!({"color": "#112233"})).unwrap();
        s.run("edit.undo", &Value::Null).unwrap();
        assert!(s.map().layer(id).unwrap().hidden_fills.is_some(), "mixed: {mixed}");
        let mark = s.notice_mark();
        s.run("layer.restoreFill", &Value::Null).unwrap();
        assert!(s.notices_since(mark).is_empty(), "mixed: {mixed}: {:?}", s.notices_since(mark));
        assert!(style(&s) == before, "mixed: {mixed}");
    }
}

#[test]
fn layer_commands_act_on_the_whole_layer_selection() {
    let mut s = four_layer_world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&s), ["Cities", "Rivers", "Lakes", "Countries"]);
    // Hidden and shown layers swap to one state: the opposite of the active layer's (the last
    // one listed, Rivers, hidden: all are shown).
    s.run("layer.visibility", &json!({"layer": "Rivers", "visible": false})).unwrap();
    s.run("layer.select", &json!({"layer": ["Countries", "Rivers"]})).unwrap();
    s.run("layer.visibility", &Value::Null).unwrap();
    let shown = |s: &Session, n: &str| s.map().layer_by_name(n).unwrap().visible;
    assert!(shown(&s, "Rivers") && shown(&s, "Countries"));
    s.run("layer.visibility", &json!({"visible": false})).unwrap();
    assert!(!shown(&s, "Rivers") && !shown(&s, "Countries") && shown(&s, "Cities"));
    // To the top and to the bottom, keeping their order, each one undo step.
    s.run("layer.move", &json!({"to": 0})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Countries", "Cities", "Lakes"]);
    s.run("layer.move", &json!({"to": 1e9})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
    assert!(s.run("layer.move", &json!({"to": 1})).is_err(), "several layers can't go to the middle");
    // "to" is where the topmost of them lands, as for one layer: 2 of 4 at 2 is the bottom.
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("layer.move", &json!({"to": 2})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("layer.move", &json!({"to": 3})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Rivers", "Countries"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s), ["Rivers", "Countries", "Cities", "Lakes"]);
    // Selectable on all of them.
    s.run("layer.selectable", &json!({"on": false})).unwrap();
    assert!(!s.map().layer_by_name("Rivers").unwrap().selectable && !s.map().layer_by_name("Countries").unwrap().selectable);
    assert!(s.map().layer_by_name("Cities").unwrap().selectable);
    // Zoom to both: a view command, no undo step.
    let depth = s.undo_depth();
    s.run("layer.zoomTo", &Value::Null).unwrap();
    assert_eq!(s.undo_depth(), depth);
    // Removing: one undo step; the layer that takes the topmost one's place is active alone.
    s.run("layer.remove", &Value::Null).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes"]);
    assert_eq!(s.undo_depth(), depth + 1);
    assert_eq!(s.selected_layers(), vec![s.active_layer.unwrap()]);
    assert_eq!(s.active_layer, s.map().layer_by_name("Cities").map(|l| l.id));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s), ["Rivers", "Countries", "Cities", "Lakes"]);
    // A list with an unknown layer removes nothing.
    assert!(s.run("layer.remove", &json!({"layer": ["Rivers", "Nope"]})).is_err());
    assert_eq!(names(&s).len(), 4);
}

/// Another number of classes or method keeps the symbol the classes share: a line's width, a
/// marker's size and shape, an outline's width and a fill's opacity (#5535).
#[test]
fn changing_the_classes_keeps_the_rest_of_the_symbol() {
    use rustgis_map::{Renderer, Symbol, symbology::Marker};
    let mut s = world();
    for (name, first, change) in [
        ("Rivers", json!({"type": "unique", "field": "name"}), json!({"type": "unique", "maxClasses": 8})),
        ("Cities", json!({"type": "graduated", "field": "pop_max"}), json!({"type": "graduated", "classes": 6})),
        ("Countries", json!({"type": "graduated", "field": "pop_est"}), json!({"type": "graduated", "method": "quantile"})),
    ] {
        let id = s.map().layer_by_name(name).unwrap().id;
        let run = |s: &mut Session, mut p: Value| {
            p["layer"] = json!(id);
            s.run("layer.symbology", &p).unwrap();
        };
        run(&mut s, first);
        s.map_mut().layer_mut(id).unwrap().renderer.map_symbols(|sym| {
            *sym = Symbol { fill: sym.fill.with_alpha(90), stroke_width: 4.0, size: 14.0, marker: Marker::Square, ..*sym };
        });
        let before = s.map().layer(id).unwrap().renderer.clone();
        run(&mut s, change);
        let after = &s.map().layer(id).unwrap().renderer;
        assert_ne!(*after, before, "{name}: classed again");
        let symbols: Vec<Symbol> = match after {
            Renderer::Unique { classes, .. } => classes.iter().map(|c| c.1).collect(),
            Renderer::Graduated { symbols, .. } => symbols.clone(),
            _ => panic!("{name}"),
        };
        for sym in symbols {
            assert_eq!((sym.stroke_width, sym.size, sym.marker), (4.0, 14.0, Marker::Square), "{name}");
            assert!(name != "Countries" || sym.fill.a() == 90, "{name}: {:?}", sym.fill);
        }
    }
}

/// What the classes differ in goes back to the default; what they share stays (#5535).
#[test]
fn changing_the_classes_resets_only_what_they_differ_in() {
    use rustgis_map::{Renderer, symbology::Marker};
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "pop_max"})).unwrap();
    let mut size = 10.0;
    s.map_mut().layer_mut(id).unwrap().renderer.map_symbols(|sym| {
        size += 1.0;
        (sym.size, sym.marker) = (size, Marker::Square);
    });
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "classes": 6})).unwrap();
    let Renderer::Graduated { symbols, .. } = &s.map().layer(id).unwrap().renderer else { panic!("graduated") };
    assert!(symbols.len() == 6 && symbols.iter().all(|sym| (sym.size, sym.marker) == (7.0, Marker::Square)), "{symbols:?}");
}

#[test]
fn graduated_colors_checks_the_automatic_class_count() {
    use rustgis_map::Renderer;
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let renderer = |s: &Session| s.map().layer(id).unwrap().renderer.clone();
    let graduated = || json!({"layer": id, "type": "graduated", "field": "pop_est", "method": "equalInterval"});

    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "pop_est", "method": "equalInterval", "classes": 3}))
        .unwrap();
    let before = renderer(&s);
    for bad in [json!(20), json!(0), json!(2.6), json!(-1), json!("abc"), json!(false)] {
        let error = format!("classes {bad}: Graduated Colors takes a whole number of classes from 1 to 12");
        let mut p = graduated();
        p["classes"] = bad;
        assert_eq!(s.run("layer.symbology", &p), Err(error), "{p}");
        assert_eq!(renderer(&s), before, "{p}");
    }

    // A refused automatic count is checked before walking the rows selected by the definition
    // query. Manual bounds below still ignore the count instead of validating it up front.
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "continent = 'Atlantis'"})).unwrap();
    let mut refused = graduated();
    refused["classes"] = json!(20);
    assert_eq!(s.run("layer.symbology", &refused), Err("classes 20: Graduated Colors takes a whole number of classes from 1 to 12".into()));
    s.run("layer.definitionQuery", &json!({"layer": id, "where": ""})).unwrap();

    for (asked, want) in [(Some(json!(1)), 1), (Some(json!(12)), 12), (Some(json!("5")), 5), (None, 5), (Some(Value::Null), 5)] {
        let mut p = graduated();
        if let Some(n) = asked {
            p["classes"] = n;
        }
        s.run("layer.symbology", &p).unwrap();
        let Renderer::Graduated { breaks, .. } = renderer(&s) else { panic!("{p}") };
        assert_eq!(breaks.len(), want, "{p}");
    }

    let mark = s.notice_mark();
    s.run(
        "layer.symbology",
        &json!({
            "layer": id,
            "type": "graduated",
            "field": "pop_est",
            "method": "manual",
            "breaks": [10_000_000, 50_000_000],
            "classes": 20
        }),
    )
    .unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().any(|n| n.text == "Countries: classes ignored, the manual breaks make 3 classes"), "{notices:?}");
}

/// Manual classes on a layer read in place (#2497): its features are those of the last view read,
/// so its range is unknown. The first class takes every value up to its bound and one more class
/// every value past the last, whatever the view holds, and the classes are saved with the project.
#[test]
fn manual_breaks_on_a_layer_read_in_place_are_open_at_both_ends() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_map::symbology::{OPEN_ABOVE, OPEN_BELOW};
    use rustgis_map::{ClassMethod, Renderer};
    // Heights 1 to 40 along the equator, each at its own longitude.
    let mut ds = Dataset::new("buildings", GeometryType::Point, vec![Field::new("height", FieldType::Double)]);
    for h in 1..=40 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(h), 0.0))), vec![V::Float(f64::from(h))]);
    }
    let dir = Dir::new("open-classes");
    let path = dir.0.join("buildings.fgb");
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    let id =
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    let layer = |s: &Session| s.map().layer(id).unwrap().clone();
    assert!(layer(&s).is_streamed() && layer(&s).dataset.features.is_empty());
    let classes = |s: &Session| match layer(s).renderer {
        Renderer::Graduated { breaks, min, method, .. } => (breaks, min, method),
        r => panic!("{r:?}"),
    };
    let labels = |s: &Session| layer(s).renderer.legend().into_iter().map(|e| e.label).collect::<Vec<_>>();
    let manual = |b: Value| json!({"layer": id, "type": "graduated", "field": "height", "method": "manual", "breaks": b});
    // With no bounds given or kept and no view read yet, the refusal says what to do.
    let refused = s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual"}));
    assert_eq!(
        refused.unwrap_err().to_string(),
        "'height' has no values in the view read so far: give manual breaks, or read a view where it has some"
    );
    s.run("layer.symbology", &manual(json!([4, 7, 10, 15, 25]))).unwrap();
    assert_eq!(classes(&s), (vec![4.0, 7.0, 10.0, 15.0, 25.0, OPEN_ABOVE], OPEN_BELOW, ClassMethod::Manual));
    assert_eq!(labels(&s), ["up to 4", "4 – 7", "7 – 10", "10 – 15", "15 – 25", "more than 25"]);
    // A view holding only low heights is read: they set no bound.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.5, -1.0, 3.5, 1.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let read: Vec<f64> = layer(&s).dataset.features.iter().filter_map(|f| f.attrs.first()?.as_f64()).collect();
    assert!(!read.is_empty() && read.iter().all(|h| *h < 20.0), "{read:?}");
    s.run("layer.symbology", &manual(json!([5, 20]))).unwrap();
    assert_eq!(classes(&s), (vec![5.0, 20.0, OPEN_ABOVE], OPEN_BELOW, ClassMethod::Manual));
    assert_eq!(labels(&s), ["up to 5", "5 – 20", "more than 20"]);
    // A number of classes the manual breaks don't make is said; one they make, not.
    let ignored = |s: &mut Session, classes: u32| {
        let mut p = manual(json!([5, 20]));
        p["classes"] = json!(classes);
        let mark = s.notice_mark();
        s.run("layer.symbology", &p).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("classes ignored, the manual breaks make 3 classes")).count()
    };
    assert_eq!(ignored(&mut s, 3), 0);
    assert_eq!(ignored(&mut s, 7), 1);
    // Manual with no bounds keeps the current classes, with one open class at the top.
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual"})).unwrap();
    assert_eq!(classes(&s).0, [5.0, 20.0, OPEN_ABOVE]);
    // Twelve classes from the view switch to Manual as twelve: the open class takes the place of
    // the bound that closed them at the largest value read.
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "equalInterval", "classes": 12}))
        .unwrap();
    let twelve = classes(&s).0;
    assert_eq!(twelve.len(), 12);
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual"})).unwrap();
    let (breaks, min, _) = classes(&s);
    assert_eq!((breaks.len(), breaks.get(..11), breaks.last(), min), (12, twelve.get(..11), Some(&OPEN_ABOVE), OPEN_BELOW));
    // Manual with no bounds to keep starts from the view's classes, open at both ends.
    s.run("layer.symbology", &json!({"layer": id, "type": "single"})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": id, "where": "height < 0"})).unwrap();
    let refused =
        s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual", "classes": 20}));
    assert_eq!(refused, Err("classes 20: Graduated Colors takes a whole number of classes from 1 to 12".into()));
    s.run("layer.definitionQuery", &json!({"layer": id, "where": ""})).unwrap();
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual", "classes": 3})).unwrap();
    let (breaks, min, method) = classes(&s);
    assert_eq!((breaks.len(), breaks.last(), min, method), (3, Some(&OPEN_ABOVE), OPEN_BELOW, ClassMethod::Manual));
    // A label and colour set by hand stay when the classes turn open: each feature keeps its class.
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "equalInterval", "classes": 3}))
        .unwrap();
    s.run("layer.classStyle", &json!({"layer": id, "index": 1, "label": "Tall", "color": "#ff0000"})).unwrap();
    let red = layer(&s).renderer.legend()[1].symbol.fill;
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual"})).unwrap();
    assert_eq!((classes(&s).0.last(), labels(&s)[1].as_str()), (Some(&OPEN_ABOVE), "Tall"));
    assert_eq!(layer(&s).renderer.legend()[1].symbol.fill, red);
    // One class stays one, of every value.
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "equalInterval", "classes": 1}))
        .unwrap();
    assert_eq!(classes(&s).0.len(), 1);
    s.run("layer.symbology", &json!({"layer": id, "type": "graduated", "field": "height", "method": "manual"})).unwrap();
    assert_eq!(classes(&s).0, [OPEN_ABOVE]);
    assert_eq!(labels(&s), ["every value"]);
    s.run("layer.symbology", &manual(json!([5, 20]))).unwrap();
    // Saved and opened again, the classes are the same.
    let saved = layer(&s).renderer;
    let project = dir.0.join("open.rgis");
    s.run("project.saveAs", &json!({"path": project.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": project.display().to_string()})).unwrap();
    let opened = t.map().layer_by_name("buildings").unwrap();
    assert!(opened.is_streamed());
    assert_eq!(opened.renderer, saved);
}

/// On a GeoParquet read in place, manual classes close at the field's range from the column
/// statistics, and classes worked out from the view say so (#2497).
#[test]
fn classes_on_a_geoparquet_read_in_place_close_at_its_statistics_and_say_what_comes_from_the_view() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_map::Renderer;
    let mut ds = Dataset::new("buildings", GeometryType::Point, vec![Field::new("height", FieldType::Double)]);
    for h in 1..=40 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(h), 0.0))), vec![V::Float(f64::from(h))]);
    }
    let dir = std::env::temp_dir().join(format!("rustgis-classes-in-view-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("buildings.parquet");
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    let id =
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap()["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().is_streamed());
    let classes = |s: &Session| match &s.map().layer(id).unwrap().renderer {
        Renderer::Graduated { breaks, min, .. } => (breaks.clone(), *min),
        r => panic!("{r:?}"),
    };
    // What a run said about the view.
    let run = |s: &mut Session, mut p: Value| {
        p["layer"] = json!(id);
        if p.get("field").is_none() {
            p["field"] = json!("height");
        }
        let mark = s.notice_mark();
        s.run("layer.symbology", &p).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("of the view read so far")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    // Manual breaks close at the file's smallest and largest values, before any view is read.
    assert!(run(&mut s, json!({"type": "graduated", "breaks": [4, 7, 10, 15, 25]})).is_empty());
    assert_eq!(classes(&s), (vec![4.0, 7.0, 10.0, 15.0, 25.0, 40.0], 1.0));
    // Kept, they stay as they are; a bound past the largest value is one of its own.
    run(&mut s, json!({"type": "graduated", "method": "manual"}));
    assert_eq!(classes(&s).0, [4.0, 7.0, 10.0, 15.0, 25.0, 40.0]);
    run(&mut s, json!({"type": "graduated", "breaks": [5, 50]}));
    run(&mut s, json!({"type": "graduated", "method": "manual"}));
    assert_eq!(classes(&s).0, [5.0, 50.0]);
    // A view of low heights is read: quantiles and unique values come from it, and say so.
    let v = view_of(&mut s, rustgis_geom::Extent::new(0.5, -1.0, 3.5, 1.0));
    rustgis_engine::render::render_png(s.map_mut(), &v).unwrap();
    let n = s.map().layer(id).unwrap().dataset.features.len();
    assert!(n > 0 && n < 40, "{n}");
    // One notice: the layer, the count of features read, and where values elsewhere go.
    let says = |said: &[String], then: &str| {
        let [one] = said else { panic!("{said:?}") };
        assert!(one.starts_with("buildings: ") && one.contains(&format!(" {n} features of the view read so far")), "{one}");
        assert!(one.contains(then), "{one}");
    };
    says(&run(&mut s, json!({"type": "graduated", "method": "quantile", "classes": 2})), "first or last class");
    says(&run(&mut s, json!({"type": "unique"})), "<all other values>");
    // Manual from the view's classes: its inner bounds come from the view, its ends from the file.
    run(&mut s, json!({"type": "single"}));
    says(&run(&mut s, json!({"type": "graduated", "method": "manual", "classes": 2})), "file's smallest and largest values");
    let (breaks, min) = classes(&s);
    assert_eq!((breaks.len(), breaks.last(), min), (2, Some(&40.0), 1.0));
    // The field named in another case finds the file's range too; a bound below it keeps the
    // first class open.
    run(&mut s, json!({"type": "graduated", "field": "HEIGHT", "breaks": [0.5, 4]}));
    assert_eq!(classes(&s), (vec![0.5, 4.0, 40.0], rustgis_map::symbology::OPEN_BELOW));
    let _ = std::fs::remove_dir_all(dir);
}

/// A QGIS heat map style draws a point layer as a heat map, its radius in map units made metres
/// and its weight counted as QGIS counts it; a layer that isn't of points, or a raster, takes
/// none, said, and its notes on how a heat map is drawn are taken back; a diagram it hides is said
/// (#882 piece 8b).
#[test]
fn a_qgis_heat_map_style_draws_points_as_a_heat_map() {
    let style = |file: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../map/testdata/qgis/generated/qml/{file}")))
            .unwrap()
    };
    let mut s = world();
    let geojson = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::2056"}},"features":[
        {"type":"Feature","properties":{"value":12},"geometry":{"type":"Point","coordinates":[2600000,1200000]}},
        {"type":"Feature","properties":{"value":null},"geometry":{"type":"Point","coordinates":[2600100,1200000]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "shops.geojson", "text": geojson})).unwrap();
    let r =
        s.run("style.importQgis", &json!({"layer": "shops", "text": style("renderer-heatmapRenderer-map-units-fixed-max.qml")})).unwrap();
    let heat = |s: &Session| s.map().layer_by_name("shops").unwrap().aggregation.as_ref().and_then(|a| a.heat.clone());
    let h = heat(&s).expect("a heat map");
    assert_eq!((h.radius, h.metres, h.max), (200.0, true, Some(2.5)), "{r}");
    assert!(r["notes"].to_string().contains("lowest density"), "{r}");
    let r =
        s.run("style.importQgis", &json!({"layer": "shops", "text": style("renderer-heatmapRenderer-weight-field-faded.qml")})).unwrap();
    // A field of numbers as it is: an empty one counts nothing, as in QGIS.
    assert_eq!(heat(&s).unwrap().weight.as_deref(), Some("value"), "{r}");
    assert!(!r["notes"].to_string().contains("diagrams"), "{r}");
    // The heat map the layer had (the first style's) is replaced by the second's: said; the same
    // style again replaces nothing, so says nothing.
    assert!(r["notes"].to_string().contains("the layer's own heat map settings, which the style's heat map replaces"), "{r}");
    let again =
        s.run("style.importQgis", &json!({"layer": "shops", "text": style("renderer-heatmapRenderer-weight-field-faded.qml")})).unwrap();
    assert!(!again["notes"].to_string().contains("heat map settings"), "{again}");
    // A diagram doesn't show over the heat map, where QGIS draws it: said.
    s.run("layer.diagram", &json!({"layer": "shops", "kind": "pie", "fields": ["value"]})).unwrap();
    let r =
        s.run("style.importQgis", &json!({"layer": "shops", "text": style("renderer-heatmapRenderer-weight-field-faded.qml")})).unwrap();
    assert!(r["notes"].to_string().contains("its diagrams, which RustGIS doesn't draw over a heat map"), "{r}");
    // Saved, it needs the heat map capability.
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().is_some_and(|r| r.iter().any(|c| c == "heat-map")), "{}", saved["requires"]);
    // A style with another renderer takes the heat map's place, as in QGIS: said.
    let r = s.run("style.importQgis", &json!({"layer": "shops", "text": style("renderer-singleSymbol.qml")})).unwrap();
    assert!(heat(&s).is_none(), "{r}");
    assert!(r["notes"].to_string().contains("the layer's heat map, which its renderer takes the place of"), "{r}");
    let r =
        s.run("style.importQgis", &json!({"layer": "shops", "text": style("renderer-heatmapRenderer-weight-field-faded.qml")})).unwrap();
    assert!(!r["notes"].to_string().contains("takes the place of"), "{r}");
    // Polygons take none, and aren't said to be drawn otherwise than QGIS draws a heat map.
    let r = s
        .run("style.importQgis", &json!({"layer": "Countries", "text": style("renderer-heatmapRenderer-weight-field-faded.qml")}))
        .unwrap();
    assert!(s.map().layer_by_name("Countries").unwrap().aggregation.is_none());
    assert!(r["notes"].to_string().contains("draws only points"), "{r}");
    assert!(!r["notes"].to_string().contains("colour bar"), "{r}");
    // A raster takes none, said, without the notes on how a heat map is drawn.
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "dem", "text": style("renderer-heatmapRenderer-weight-field-faded.qml")})).unwrap();
    assert!(r["notes"].to_string().contains("its heat map renderer, which draws only points"), "{r}");
    // Each note with its own code, said once.
    let note = |r: &Value, says: &str| {
        let found: Vec<&Value> =
            r["notes"].as_array().into_iter().flatten().filter(|n| n["text"].as_str().is_some_and(|t| t.contains(says))).collect();
        assert_eq!(found.len(), 1, "{says}: {r}");
        assert_eq!(found[0]["count"], 1, "{says}: {r}");
        found[0]["loss"].as_str().unwrap_or("").to_string()
    };
    assert_eq!(note(&r, "its heat map renderer, which draws only points"), "approximated.qgis-import");
    assert!(!r["notes"].to_string().contains("colour bar"), "{r}");
    // Fill outside and Merge features on a raster: said, each with its code.
    let r = s
        .run("style.importQgis", &json!({"layer": "dem", "text": style("renderer-mergedFeatureRenderer-invertedPolygonRenderer.qml")}))
        .unwrap();
    assert_eq!(note(&r, "which fills only around polygons"), "approximated.polygons-inverted");
    assert_eq!(note(&r, "which merges only lines and polygons"), "approximated.merged-features");
    // Around a renderer that draws nothing: said once, as it is read.
    let empty =
        style("renderer-mergedFeatureRenderer.qml").replacen("<symbols>", "<symbols-gone>", 1).replacen("</symbols>", "</symbols-gone>", 1);
    let r = s.run("style.importQgis", &json!({"layer": "dem", "text": empty})).unwrap();
    assert_eq!(note(&r, "has nothing to draw with"), "approximated.merged-features");
    assert!(!r["notes"].to_string().contains("which merges only lines and polygons"), "{r}");
}

/// QGIS's 2.5D renderer comes in as an extrusion where the layer is in metres or feet, and lies
/// flat, noted, where its coordinates are degrees.
#[test]
fn a_qgis_two_and_a_half_d_style_raises_a_projected_layer() {
    let qml = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../map/testdata/qgis/generated/qml/renderer-25dRenderer-height-field-custom.qml"),
    )
    .unwrap();
    let mut s = world();
    let geojson = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::2056"}},"features":[
        {"type":"Feature","properties":{"value":12},"geometry":{"type":"Polygon","coordinates":[[[2600000,1200000],[2600010,1200000],[2600010,1200010],[2600000,1200000]]]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "houses.geojson", "text": geojson})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "houses", "text": qml})).unwrap();
    let x = s.map().layer_by_name("houses").unwrap().extrusion.clone().expect("raised");
    assert_eq!((x.field.as_deref(), x.factor), (Some("value"), 2.0), "{r}");
    assert!(r["notes"].to_string().contains("not at QGIS's 45° from east"), "{r}");
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml})).unwrap();
    assert!(s.map().layer_by_name("Countries").unwrap().extrusion.is_none());
    assert!(r["notes"].to_string().contains("in degrees as the layer's coordinates are: drawn flat"), "{r}");
    assert!(!r["notes"].to_string().contains("45°"), "a layer lying flat isn't said to be drawn at an angle: {r}");
    assert!(r["notes"].to_string().contains("QGIS's order-by"), "lying flat, its order is said: {r}");
    // A raster takes none of it, and isn't said to be raised.
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "dem", "text": qml})).unwrap();
    assert!(r["notes"].to_string().contains("which a raster hasn't"), "{r}");
    assert!(!r["notes"].to_string().contains("extrusion"), "{r}");
    assert!(!r["notes"].to_string().contains("order-by"), "a raster has no features to order: {r}");

    // In a project, the notes stand for the layer that is raised alone: a raster RustGIS opens
    // for a layer QGIS styled as features takes none.
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-25d-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("houses.geojson"), geojson).unwrap();
    use base64::Engine;
    std::fs::write(dir.join("dem.tif"), base64::engine::general_purpose::STANDARD.decode(dem_b64()).unwrap()).unwrap();
    let renderer = &qml[qml.find("<renderer-v2").unwrap()..qml.find("</renderer-v2>").unwrap() + "</renderer-v2>".len()];
    let custom = &qml[qml.find("<customproperties>").unwrap()..qml.find("</customproperties>").unwrap() + "</customproperties>".len()];
    let layer = |id: &str, file: &str| {
        format!(
            r#"<maplayer type="vector" geometry="Polygon"><id>{id}</id><datasource>./{file}</datasource><layername>{id}</layername><provider>ogr</provider>{renderer}{custom}</maplayer>"#
        )
    };
    // Tiles beside the raised layer take none either.
    let tiles = format!(
        r#"<maplayer type="vector"><id>tiles</id><datasource>type=xyz&amp;url=https://tiles.example/%7Bz%7D/%7Bx%7D/%7By%7D.pbf</datasource><layername>tiles</layername><provider>xyzvectortiles</provider>{renderer}{custom}</maplayer>"#
    );
    let qgs = format!(
        "<qgis version=\"4.4.0\"><projectlayers>{tiles}{}{}{tiles}</projectlayers></qgis>",
        layer("houses", "houses.geojson"),
        layer("dem", "dem.tif")
    );
    let mut s = world();
    let r = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
    // Read in place, before its first view, it is raised in its file's system.
    let mut streamed = world();
    let added = streamed.run("layer.addData", &json!({"path": dir.join("houses.geojson").display().to_string(), "stream": true})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    assert!(streamed.map().layer(id).unwrap().is_streamed(), "{added}");
    let styled = streamed.run("style.importQgis", &json!({"layer": id, "text": qml})).unwrap();
    let x = streamed.map().layer(id).unwrap().extrusion.clone().expect("raised");
    assert_eq!((x.field.as_deref(), x.factor), (Some("value"), 2.0), "{styled}");
    assert!(streamed.map().layer(id).unwrap().source.as_ref().is_some_and(|s| s.is_open()), "{added}");
    assert!(!styled["notes"].to_string().contains("in degrees"), "{styled}");
    assert!(!styled["notes"].to_string().contains("taken as metres"), "its own system's units: {styled}");
    std::fs::remove_dir_all(&dir).ok();
    assert!(s.map().layer_by_name("houses").unwrap().extrusion.is_some(), "{r}");
    assert!(s.map().layer_by_name("dem").unwrap().raster.is_some(), "{r}");
    let said = |layer: &str| {
        r["notes"].as_array().unwrap().iter().any(|n| n["layer"] == layer && n["text"].as_str().unwrap().contains("drawn as an extrusion"))
    };
    assert!(said("houses") && !said("dem") && !said("tiles"), "{r}");
    let ordered = |layer: &str| {
        r["notes"].as_array().unwrap().iter().any(|n| n["layer"] == layer && n["text"].as_str().unwrap().contains("order-by"))
    };
    assert!(!ordered("houses") && !ordered("dem") && !ordered("tiles"), "raised, RustGIS paints by depth: {r}");
}

/// `outlineLevel` reaches a layer with polygons among its points, as `layer.fillLayers` does
/// (#4566); a layer of points alone has no outlines to give a level.
#[test]
fn an_outline_level_reaches_the_polygons_of_a_mixed_layer() {
    let mut s = new_session(Project::default());
    let point = |x: f64| json!({"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [x, x]}});
    let ring = json!([[[0, 0], [1, 0], [1, 1], [0, 1], [0, 0]]]);
    let polygon = json!({"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": ring}});
    let mut add = |name: &str, features: Value| {
        let text = json!({"type": "FeatureCollection", "features": features}).to_string();
        s.run("layer.addDataText", &json!({"name": name, "fileName": "cells.geojson", "text": text})).unwrap();
    };
    add("mixed", json!([point(0.2), point(0.8), polygon]));
    add("points", json!([point(0.2), point(0.8)]));
    assert_eq!(s.map().layer_by_name("mixed").unwrap().geometry_type(), rustgis_data::GeometryType::Point);
    let answer = s.run("layer.strokeLevels", &json!({"layer": "mixed", "on": true, "outlineLevel": 2})).unwrap();
    assert_eq!(answer, json!({"on": true, "outlineLevel": 2}));
    let answer = s.run("layer.strokeLevels", &json!({"layer": "mixed", "outlineLevel": null})).unwrap();
    assert_eq!(answer, json!({"on": true, "outlineLevel": null}));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("mixed").unwrap().fill_outline_level, Some(2));
    let refused = s.run("layer.strokeLevels", &json!({"layer": "points", "outlineLevel": 2})).unwrap_err();
    assert_eq!(refused.to_string(), "outlineLevel works on layers containing polygons");
    // A level kept from when the layer had polygons is cleared without them.
    let id = s.map().layer_by_name("points").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().fill_outline_level = Some(2);
    s.run("layer.strokeLevels", &json!({"layer": "points", "outlineLevel": null})).unwrap();
    assert_eq!(s.map().layer_by_name("points").unwrap().fill_outline_level, None);
}

/// Read in place, a layer takes an outline level whatever the view has loaded, as its source may
/// hold polygons elsewhere; with none loaded that is said. One set before is cleared.
#[test]
fn a_layer_read_in_place_takes_an_outline_level_and_says_when_no_polygon_is_loaded() {
    let dir = std::env::temp_dir().join(format!("rustgis-4566-{}-{}", std::process::id(), line!()));
    std::fs::create_dir_all(&dir).unwrap();
    let feature = |kind: &str, at: Value| json!({"type": "Feature", "properties": {}, "geometry": {"type": kind, "coordinates": at}});
    let points: Vec<Value> = (0..3).map(|x| feature("Point", json!([x, 0]))).collect();
    // Two squares far from the points, the second over the first one's right edge, at 51.3°.
    let square = |w: f64, e: f64| feature("Polygon", json!([[[w, 40], [e, 40], [e, 41], [w, 41], [w, 40]]]));
    let mixed = [points.clone(), vec![square(50.0, 51.3), square(50.7, 52.6)]].concat();
    let mut s = new_session(Project::default());
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    for (name, features) in [("points", points), ("mixed", mixed)] {
        let path = dir.join(format!("{name}.geojson"));
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": name})).unwrap();
        assert!(s.map().layer_by_name(name).unwrap().is_streamed());
    }
    let grey = rustgis_map::Symbol {
        fill: rustgis_map::Rgba::rgb(128, 128, 128),
        stroke: rustgis_map::Rgba::rgb(0, 0, 0),
        stroke_width: 4.0,
        size: 4.0,
        marker: rustgis_map::Marker::Circle,
    };
    let id = s.map().layer_by_name("mixed").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().renderer = rustgis_map::Renderer::Single(grey);
    // Whether setting `level` on `layer` is taken and said.
    let set = |s: &mut Session, layer: &str, level: Value| {
        let mark = s.notice_mark();
        let answer = s.run("layer.strokeLevels", &json!({"layer": layer, "on": true, "outlineLevel": level})).unwrap();
        assert_eq!(answer, json!({"on": true, "outlineLevel": level}));
        s.notices_since(mark).iter().any(|n| n.text.contains("no polygons among the features loaded for this view"))
    };
    let polygons = |s: &Session| s.map().layer_by_name("mixed").unwrap().has_geometry(rustgis_data::GeometryType::Polygon);
    // In a view of the points alone.
    s.map_mut().sync_sources(&rustgis_geom::Extent::new(-1.0, -1.0, 4.0, 1.0), 1000.0, true);
    assert!(!polygons(&s));
    for layer in ["points", "mixed"] {
        assert!(set(&mut s, layer, json!(1)), "{layer}");
        assert!(!set(&mut s, layer, Value::Null), "{layer}, cleared");
    }
    // The first square's right edge, in the middle of a view of them, shows over the second's fill
    // with the level set in the view of the points.
    let edge = |s: &mut Session| {
        let path = dir.join("map.png");
        s.run("map.zoomToExtent", &json!({"extent": [49.3, 40, 53.3, 41]})).unwrap();
        s.run("share.exportMap", &json!({"path": path.display().to_string(), "width": 200, "height": 200, "dpi": 96})).unwrap();
        let p = rustgis_engine::render::decode_png(&std::fs::read(&path).unwrap()).unwrap();
        let p = p.pixel(p.width() / 2, p.height() / 2).unwrap();
        [p.red(), p.green(), p.blue()]
    };
    assert_eq!(edge(&mut s), [128; 3], "no level");
    assert!(set(&mut s, "mixed", json!(1)));
    assert_eq!(edge(&mut s), [0; 3]);
    // With the polygons loaded there is nothing to say.
    s.map_mut().sync_sources(&rustgis_geom::Extent::new(49.0, 39.0, 54.0, 42.0), 1000.0, true);
    assert!(polygons(&s));
    assert!(!set(&mut s, "mixed", json!(2)));
    std::fs::remove_dir_all(&dir).ok();
}
