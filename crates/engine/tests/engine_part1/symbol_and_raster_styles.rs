//! Expression-driven symbols, raster class styles, and stretch controls.

use crate::common::layer_fixtures::with_raster;
use crate::common::raster_fixture::{dem_b64, two_class_b64, utm_tiff_b64};
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::json;

#[test]
fn a_symbol_is_set_by_expressions() {
    let mut s = world();
    let r = s
        .run("layer.symbolBy", &json!({"layer": "Cities", "size": "scale_linear(pop_max, 0, 2e7, 4, 20)", "fill": "if(pop_max > 1e7, '#ff0000', NULL)", "angle": "45"}))
        .unwrap();
    assert_eq!(r["angle"], "45");
    let l = s.map().layer_by_name("Cities").unwrap();
    let fi = l.dataset.field_index("pop_max").unwrap();
    let big = (0..l.dataset.features.len()).find(|r| l.dataset.value(*r, fi).as_f64().is_some_and(|v| v > 1e7)).unwrap();
    let st = l.styler(None);
    assert_eq!(st.symbol(big).fill, rustgis_map::Rgba::new(255, 0, 0, 255));
    assert!(st.symbol(big).size > 4.0);
    assert_eq!(st.marker_turn(big), 45.0);
    // Drawn in an export.
    let dir = std::env::temp_dir().join(format!("rustgis-symbol-by-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": "Cities", "size": "nosuch + 1"}), "size: "),
        (json!({"layer": "Cities", "fill": "'red' ||"}), "fill: "),
        (json!({"layer": "Cities", "stroke": 3}), "stroke is an expression"),
        (json!({"layer": "Rivers", "angle": "10"}), "angle works on point layers"),
        (json!({"layer": "Rivers", "size": "4"}), "size works on point layers"),
    ] {
        let err = s.run("layer.symbolBy", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    // A line's width by expression; the Cities keep theirs.
    s.run("layer.symbolBy", &json!({"layer": "Rivers", "strokeWidth": "2.5"})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().symbol_by.angle.as_deref(), Some("45"));
    // A key left out is kept; null removes one, and undo brings it back.
    s.run("layer.symbolBy", &json!({"layer": "Cities", "angle": null, "fill": ""})).unwrap();
    let by = &s.map().layer_by_name("Cities").unwrap().symbol_by;
    assert!(by.size.is_some() && by.fill.is_none() && by.angle.is_none());
    s.run("edit.undo", &serde_json::Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().symbol_by.angle.as_deref(), Some("45"));
}

/// `layer.classStyle` edits raster class colours and legend labels across Unique Values,
/// Colormap and Classify renderers using exact keys, records Undo/Redo, rejects feature-only
/// parameters, and gates saved overrides behind the `raster-class-style` capability (#889).
#[test]
fn layer_class_style_edits_raster_classes_and_capabilities() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_map::raster::{RasterLayer, RasterLegend, RasterRenderer};
    use rustgis_map::{Ramp, Rgba};

    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("Hazard", 4, 1, vec![vec![12000.0, 12345.0, 1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt16").unwrap();
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_raster("Hazard", RasterLayer::from_path(r, "hazard.tif"));

    // Stretch cannot use layer.classStyle.
    s.run("raster.symbology", &json!({"layer": id, "type": "stretch"})).unwrap();
    let err = s.run("layer.classStyle", &json!({"layer": id, "index": 0, "color": "#FF0000"})).unwrap_err();
    assert!(err.contains("Unique Values, Colormap and Classify"), "{err}");

    // Unique Values: values that format alike in the legend (12K) edit independently.
    s.run("raster.symbology", &json!({"layer": id, "type": "unique"})).unwrap();
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());

    // Feature-only options are rejected on rasters.
    for (k, v) in [("create", json!(true)), ("field", json!("x")), ("outline", json!("#000000"))] {
        let mut p = json!({"layer": id, "value": "12000", "color": "#FF0000"});
        p[k] = v;
        assert!(s.run("layer.classStyle", &p).is_err(), "feature-only key {k} must fail");
    }

    // Colour-only Unique Values edit lives in existing `values`, so no new capability is needed;
    // the reply preserves the non-opaque alpha channel.
    let res = s.run("layer.classStyle", &json!({"layer": id, "value": "12345", "color": "#11223380"})).unwrap();
    assert_eq!(res["color"], "#11223380");
    assert!(!has_raster_class_style(&s.project));
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    let RasterRenderer::UniqueValues { values, .. } = &rl.style.renderer else { panic!("expected unique") };
    assert_eq!(values.iter().find(|(v, _)| *v == 12345.0).unwrap().1, Rgba::new(0x11, 0x22, 0x33, 0x80));
    assert_ne!(values.iter().find(|(v, _)| *v == 12000.0).unwrap().1, Rgba::new(0x11, 0x22, 0x33, 0x80));

    // Exact keys keep 12000 vs 12345 distinct.
    s.run("layer.classStyle", &json!({"layer": id, "value": "12000", "label": "Twelve thousand"})).unwrap();
    s.run("layer.classStyle", &json!({"layer": id, "value": "2", "label": "Class two"})).unwrap();
    assert!(has_raster_class_style(&s.project));

    // Re-applying Unique Values on the same band & ramp keeps edited colours and labels, prunes
    // stale label keys, and switching to a new ramp recolours while keeping labels.
    if let RasterRenderer::UniqueValues { class_labels, .. } =
        &mut s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().style.renderer
    {
        class_labels.insert("99999".into(), "Stale".into());
    }
    s.run("raster.symbology", &json!({"layer": id, "type": "unique"})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    let RasterRenderer::UniqueValues { values, class_labels, .. } = &rl.style.renderer else { panic!("expected unique") };
    assert_eq!(values.iter().find(|(v, _)| *v == 12345.0).unwrap().1, Rgba::new(0x11, 0x22, 0x33, 0x80), "same ramp keeps colour");
    assert_eq!(rl.style.renderer.class_label_for_value(12000.0), Some("Twelve thousand"));
    assert!(!class_labels.contains_key("99999"), "stale label keys are pruned on re-apply");
    s.run("raster.symbology", &json!({"layer": id, "type": "unique", "ramp": Ramp::Viridis.name()})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    let RasterRenderer::UniqueValues { values, .. } = &rl.style.renderer else { panic!("expected unique") };
    assert_ne!(values.iter().find(|(v, _)| *v == 12345.0).unwrap().1, Rgba::new(0x11, 0x22, 0x33, 0x80), "new ramp recolours");
    assert_eq!(rl.style.renderer.class_label_for_value(12000.0), Some("Twelve thousand"), "new ramp keeps labels");
    // Re-applying with no ramp argument keeps the current ramp (Viridis) and newly edited colour.
    s.run("layer.classStyle", &json!({"layer": id, "value": "12345", "color": "#445566FF"})).unwrap();
    s.run("raster.symbology", &json!({"layer": id, "type": "unique"})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    let RasterRenderer::UniqueValues { ramp, values, .. } = &rl.style.renderer else { panic!("expected unique") };
    assert_eq!(*ramp, Ramp::Viridis);
    assert_eq!(values.iter().find(|(v, _)| *v == 12345.0).unwrap().1, Rgba::rgb(0x44, 0x55, 0x66));
    // Re-apply Undo/Redo check on a fresh label edit.
    s.run("layer.classStyle", &json!({"layer": id, "value": "2", "label": "Class two edited"})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().raster.as_ref().unwrap().style.renderer.class_label_for_value(2.0), Some("Class two"));
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().raster.as_ref().unwrap().style.renderer.class_label_for_value(2.0), Some("Class two edited"));

    // JSON save/open round-trips per-variant overrides and `requires`.
    let saved = serde_json::to_string(&s.project).unwrap();
    assert!(saved.contains("\"raster-class-style\""), "{saved}");
    let reopened = Project::from_json(&saved).unwrap();
    let reopened_rl = reopened.maps[0].layer(id).unwrap().raster.as_ref().unwrap();
    assert_eq!(reopened_rl.style.renderer.class_label_for_value(12000.0), Some("Twelve thousand"));
    assert_eq!(reopened_rl.style.renderer.class_label_for_value(12345.0), None);
    assert_eq!(reopened_rl.style.renderer.class_label_for_value(2.0), Some("Class two edited"));

    // Fractional Unique Values (e.g. from QGIS QML import) also keep 1.234 vs 1.2349 and tiny
    // numeric JSON values like 0.0000001 vs 0.0 distinct without 6-decimal display rounding.
    let fr =
        Raster::new("Frac", 4, 1, vec![vec![0.0, 0.0000001, 1.234, 1.2349]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let mut frl = RasterLayer::from_path(fr, "frac.tif");
    frl.style.renderer = RasterRenderer::UniqueValues {
        band: 0,
        ramp: Ramp::Harbour,
        values: vec![
            (0.0, Rgba::rgb(1, 2, 3)),
            (f64::from(0.0000001f32), Rgba::rgb(4, 5, 6)),
            (1.234, Rgba::rgb(10, 20, 30)),
            (1.2349, Rgba::rgb(40, 50, 60)),
        ],
        class_labels: Default::default(),
    };
    let fid = s.map_mut().add_raster("Frac", frl);
    s.run("layer.classStyle", &json!({"layer": fid, "value": "1.2349", "label": "High fractional"})).unwrap();
    s.run("layer.classStyle", &json!({"layer": fid, "value": 0.0000001, "label": "Tiny"})).unwrap();
    let frl = s.map().layer(fid).unwrap().raster.as_ref().unwrap();
    assert_eq!(frl.style.renderer.class_label_for_value(1.234), None);
    assert_eq!(frl.style.renderer.class_label_for_value(1.2349), Some("High fractional"));
    assert_eq!(frl.style.renderer.class_label_for_value(0.0), None);
    assert_eq!(frl.style.renderer.class_label_for_value(f64::from(0.0000001f32)), Some("Tiny"));
    s.run("layer.remove", &json!({"layer": fid})).unwrap();

    // Classify: index-based colour and label edits, ramp change clears colour overrides only.
    s.run("raster.symbology", &json!({"layer": id, "type": "classify", "classes": 3})).unwrap();
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none(), "switching renderer drops old overrides automatically");
    s.run("layer.classStyle", &json!({"layer": id, "index": 1, "color": "#AA5500", "label": "Mid band"})).unwrap();
    assert!(has_raster_class_style(&s.project));
    let labels: Vec<String> = s
        .map()
        .layer(id)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .legend()
        .into_iter()
        .filter_map(|e| match e {
            RasterLegend::Class { label, .. } => Some(label),
            _ => None,
        })
        .collect();
    assert_eq!(labels[1], "Mid band");
    // Masking an absent value leaves Classify breaks intact and preserves overrides; masking an
    // extreme value changes the breaks and clears stale overrides.
    s.run("raster.mask", &json!({"layer": id, "values": [999]})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    assert_eq!(rl.style.renderer.class_label_for_index(1), Some("Mid band"));
    assert_eq!(rl.style.renderer.classify_color(1), Some(Rgba::rgb(0xAA, 0x55, 0x00)));
    s.run("raster.mask", &json!({"layer": id, "values": [12345]})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    assert_eq!(rl.style.renderer.class_label_for_index(1), None, "changed breaks drop old overrides");
    s.run("raster.mask", &json!({"layer": id, "clear": true})).unwrap();
    s.run("layer.classStyle", &json!({"layer": id, "index": 1, "color": "#AA5500", "label": "Mid band"})).unwrap();
    // Same ramp keeps colour overrides; changing to a different ramp clears colour overrides only.
    s.run("raster.symbology", &json!({"layer": id, "type": "classify", "classes": 3, "ramp": Ramp::Viridis.name()})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    assert_eq!(rl.style.renderer.classify_color(1), Some(Rgba::rgb(0xAA, 0x55, 0x00)));
    s.run("raster.symbology", &json!({"layer": id, "type": "classify", "classes": 3, "ramp": Ramp::Ember.name()})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    assert_eq!(rl.style.renderer.class_label_for_index(1), Some("Mid band"));
    let RasterRenderer::Classify { class_colors, .. } = &rl.style.renderer else { panic!("expected classify") };
    assert!(class_colors.is_empty(), "changing ramp clears colour overrides");
    // Applying it again with no ramp keeps the current one, even a qualitative ramp, and so the
    // colours set by hand.
    s.run("raster.symbology", &json!({"layer": id, "type": "classify", "classes": 3, "ramp": Ramp::Harbour.name()})).unwrap();
    s.run("layer.classStyle", &json!({"layer": id, "index": 1, "color": "#AA5500", "label": "Mid band"})).unwrap();
    s.run("raster.symbology", &json!({"layer": id, "type": "classify", "classes": 3})).unwrap();
    let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
    assert_eq!(rl.style.renderer.ramp(), Some(Ramp::Harbour));
    assert_eq!(rl.style.renderer.classify_color(1), Some(Rgba::rgb(0xAA, 0x55, 0x00)));

    // Colormap with an index >= 10,000 works without fmt_num ("12K") mangling.
    let mut palette = vec![[0, 0, 0, 255]; 12005];
    palette[12000] = [20, 40, 60, 255];
    let pr = Raster::new("Pal", 2, 1, vec![vec![0.0, 12000.0]], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt16").unwrap();
    let pid = s.map_mut().add_raster("Pal", RasterLayer::from_path(pr, "pal.tif"));
    // Unedited Colormap serializes as bare `"Colormap"`.
    let bare = serde_json::to_value(&s.map().layer(pid).unwrap().raster.as_ref().unwrap().style.renderer).unwrap();
    assert_eq!(bare, json!("Colormap"));
    s.run("layer.classStyle", &json!({"layer": pid, "value": "12000", "color": "#00FF88", "label": "High code"})).unwrap();
    let prl = s.map().layer(pid).unwrap().raster.as_ref().unwrap();
    assert_eq!(prl.style.renderer.class_label_for_value(12000.0), Some("High code"));
    assert_eq!(prl.style.renderer.colormap_color(12000, Rgba::rgb(0, 0, 0)), Rgba::rgb(0, 255, 136));
    let saved = serde_json::to_string(&s.project).unwrap();
    let reopened = Project::from_json(&saved).unwrap();
    let rprl = reopened.maps[0].layer(pid).unwrap().raster.as_ref().unwrap();
    assert_eq!(rprl.style.renderer.class_label_for_value(12000.0), Some("High code"));
    assert_eq!(rprl.style.renderer.colormap_color(12000, Rgba::rgb(0, 0, 0)), Rgba::rgb(0, 255, 136));
}

fn has_raster_class_style(project: &Project) -> bool {
    serde_json::to_value(project).unwrap()["requires"].as_array().is_some_and(|requires| requires.contains(&json!("raster-class-style")))
}

#[test]
fn raster_stretch_custom_bounds_per_band() {
    use rustgis_map::Stretch;
    let mut s = with_raster();
    let layer = |s: &Session, i: usize| s.map().layers.get(i).and_then(|l| l.raster.as_ref()).unwrap().clone();
    let stretch = |s: &Session| layer(s, 0).style.stretch;
    // Three bands with ranges of their own.
    let ranges = [[0.0, 100.0], [0.0, 200.0], [10.0, 50.0]];
    {
        let rl = s.map_mut().layers.first_mut().and_then(|l| l.raster.as_mut()).unwrap();
        let mut d = (**rl.preview_ok("test fixture").unwrap()).clone();
        assert!(d.bands.len() >= 3);
        for (b, [lo, hi]) in d.bands.iter_mut().zip(ranges) {
            b.stats.min = lo;
            b.stats.max = hi;
        }
        rl.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(d)));
    }
    s.run("raster.symbology", &json!({"type": "rgb"})).unwrap();
    s.run("raster.stretch", &json!({"type": "minMax"})).unwrap();
    // Custom starts from the range each band is drawn over now.
    s.run("raster.stretch", &json!({"type": "custom"})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom_bands(ranges));
    // A bound for each band; null keeps that band's current one.
    s.run("raster.stretch", &json!({"type": "custom", "min": [null, 5, null], "max": [90, null, null]})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom_bands([[0.0, 90.0], [5.0, 200.0], [10.0, 50.0]]));
    // A number is for every band.
    s.run("raster.stretch", &json!({"type": "custom", "min": 1, "max": 99})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom(1.0, 99.0));
    s.run("raster.stretch", &json!({"type": "custom", "min": 1})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom_bands([[1.0, 99.0]; 3]), "the other bound is the range drawn now");
    // Bad bounds are refused, naming the band, and leave the stretch alone.
    let before = stretch(&s);
    for p in [
        json!({"type": "custom", "min": [300, null, null]}),
        json!({"type": "custom", "max": [null, null, 1]}),
        json!({"type": "custom", "min": [1, 2]}),
        json!({"type": "custom", "min": [1, "x", null]}),
        json!({"type": "custom", "min": [1, 2, 3, 4]}),
    ] {
        assert!(s.run("raster.stretch", &p).is_err(), "{p}");
        assert_eq!(stretch(&s), before, "{p}");
    }
    let e = s.run("raster.stretch", &json!({"type": "custom", "max": [null, null, 1]})).unwrap_err();
    assert!(e.to_string().contains("blue"), "{e}");
    // A project round trip keeps them.
    let json = serde_json::to_string(&stretch(&s)).unwrap();
    assert_eq!(serde_json::from_str::<Stretch>(&json).unwrap(), stretch(&s));
    // A channel moved to another band is redrawn over that band's range, the others keep theirs.
    s.run("raster.stretch", &json!({"type": "custom", "min": [2, 3, 12], "max": [80, 150, 40]})).unwrap();
    s.run("raster.bands", &json!({"red": 2})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom_bands([[0.0, 200.0], [3.0, 150.0], [12.0, 40.0]]));
    s.run("raster.bands", &json!({"red": 2})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom_bands([[0.0, 200.0], [3.0, 150.0], [12.0, 40.0]]), "same bands, same bounds");
    // Another stretch type leaves bands alone.
    s.run("raster.stretch", &json!({"type": "minMax"})).unwrap();
    s.run("raster.bands", &json!({"red": 3})).unwrap();
    assert_eq!(stretch(&s), Stretch::MinMax);
    // One band takes one pair only.
    s.run("raster.symbology", &json!({"type": "stretch", "band": 1})).unwrap();
    assert!(s.run("raster.stretch", &json!({"type": "custom", "min": [1, 2, 3]})).is_err());
    s.run("raster.stretch", &json!({"type": "custom", "min": 3, "max": 7})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom(3.0, 7.0));
}

#[test]
fn raster_stretch_like_copies_each_band() {
    use rustgis_map::Stretch;
    let mut s = with_raster();
    s.run("raster.symbology", &json!({"type": "rgb"})).unwrap();
    s.run("raster.stretch", &json!({"type": "custom", "min": [1, 2, 3], "max": [10, 20, 30]})).unwrap();
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": utm_tiff_b64()})).unwrap();
    let (from, to) = ("scene", "scene (2)");
    s.run("raster.symbology", &json!({"layer": to, "type": "rgb"})).unwrap();
    s.run("raster.stretch", &json!({"layer": to, "like": from})).unwrap();
    let st = s.map().layer_by_name(to).and_then(|l| l.raster.as_ref()).unwrap().style.stretch;
    assert_eq!(st, Stretch::custom_bands([[1.0, 10.0], [2.0, 20.0], [3.0, 30.0]]));
}

#[test]
fn raster_stretch_custom_bounds() {
    use rustgis_map::Stretch;
    let mut s = with_raster();
    // One band: a missing bound is that band's own statistic (on RGB it is the range drawn now).
    s.run("raster.symbology", &json!({"type": "stretch", "band": 1})).unwrap();
    let stretch = |s: &Session| s.map().layers.first().unwrap().raster.as_ref().unwrap().style.stretch;
    let stats = s.map().layers.first().unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].stats.clone();
    s.run("raster.stretch", &json!({"type": "custom", "min": 10, "max": 200})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom(10.0, 200.0));
    // A missing bound is the layer's own statistic.
    s.run("raster.stretch", &json!({"type": "custom", "min": 10})).unwrap();
    assert_eq!(stretch(&s), Stretch::custom(10.0, stats.max));
    // The bounds survive DRA and a project round trip.
    s.run("raster.dra", &json!({"on": true})).unwrap();
    let kept = serde_json::to_string(&stretch(&s)).unwrap();
    assert_eq!(serde_json::from_str::<Stretch>(&kept).unwrap(), stretch(&s));
    // Bad bounds are refused and leave the stretch alone.
    let before = stretch(&s);
    assert!(s.run("raster.stretch", &json!({"type": "custom", "min": 5, "max": 5})).is_err());
    assert!(s.run("raster.stretch", &json!({"type": "custom", "min": 9, "max": 1})).is_err());
    assert!(s.run("raster.stretch", &json!({"type": "custom", "min": 1e308})).is_err());
    // A bound that was given but isn't a number is refused, not replaced by the layer's own.
    assert!(s.run("raster.stretch", &json!({"type": "custom", "min": "NaN", "max": 100})).is_err());
    assert!(s.run("raster.stretch", &json!({"type": "custom", "min": "abc"})).is_err());
    assert_eq!(stretch(&s), before);
    // A band with one value still gets a range to edit from.
    let mut flat = with_raster();
    flat.run("raster.symbology", &json!({"type": "stretch", "band": 1})).unwrap();
    {
        let rl = flat.map_mut().layers.first_mut().and_then(|l| l.raster.as_mut()).unwrap();
        let mut d = (**rl.preview_ok("test fixture").unwrap()).clone();
        d.bands[0].stats.min = 7.0;
        d.bands[0].stats.max = 7.0;
        rl.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(d)));
    }
    flat.run("raster.stretch", &json!({"type": "custom"})).unwrap();
    assert_eq!(stretch(&flat), Stretch::custom(6.5, 7.5));
    // The padding follows the value's size, and statistics that aren't numbers are refused.
    let set_stats = |s: &mut Session, v: f64| {
        let rl = s.map_mut().layers.first_mut().and_then(|l| l.raster.as_mut()).unwrap();
        let mut d = (**rl.preview_ok("test fixture").unwrap()).clone();
        d.bands[0].stats.min = v;
        d.bands[0].stats.max = v;
        rl.data = Some(rustgis_data::raster::LayerPixels::new(std::sync::Arc::new(d)));
    };
    set_stats(&mut flat, 9007199254740992.0);
    flat.run("raster.stretch", &json!({"type": "custom"})).unwrap();
    assert!(matches!(stretch(&flat), Stretch::Custom { min, max, .. } if min < 9007199254740992.0 && max > 9007199254740992.0));
    let before = stretch(&flat);
    for v in [f64::NAN, f64::INFINITY] {
        set_stats(&mut flat, v);
        assert!(flat.run("raster.stretch", &json!({"type": "custom"})).is_err(), "{v}");
    }
    assert_eq!(stretch(&flat), before);
    // Projects saved before the custom stretch still load.
    assert_eq!(serde_json::from_str::<Stretch>("\"MinMax\"").unwrap(), Stretch::MinMax);
}

#[test]
fn default_raster_style_applies_to_new_rasters() {
    use rustgis_map::{RasterRenderer, Resampling, Stretch};
    let mut s = world();
    s.mark_saved();
    let undo = s.undo_label();
    // The layer just added (rasters go in under the vectors, the newest on top of them).
    let style = |s: &Session| s.map().layer(s.active_layer.unwrap()).unwrap().raster.as_ref().unwrap().style.clone();
    // Without settings: the black-to-white grey stretch.
    let shown = s.run("raster.setDefaultStyle", &json!({})).unwrap();
    assert_eq!(shown["ramp"], "gray");
    assert_eq!(shown["invert"], false);

    let shown = s
        .run(
            "raster.setDefaultStyle",
            &json!({"ramp": "viridis", "invert": false, "stretch": "standardDeviation", "n": 2.5, "resampling": "bilinear"}),
        )
        .unwrap();
    assert_eq!(shown, json!({"ramp": "Viridis", "invert": false, "stretch": "standardDeviation", "n": 2.5, "resampling": "Bilinear"}));
    assert!(!s.dirty() && s.undo_label() == undo, "an app setting, not a project change");
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let st = style(&s);
    assert_eq!(st.renderer, RasterRenderer::Stretch { band: 0, ramp: rustgis_map::Ramp::Viridis, invert: false, stops: None });
    assert_eq!(st.stretch, Stretch::StandardDeviation { n: 2.5 });
    assert_eq!(st.resampling, Resampling::Bilinear);
    // RGB keeps its channels and takes the default stretch and resampling.
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": two_class_b64()})).unwrap();
    let st = style(&s);
    assert!(matches!(st.renderer, RasterRenderer::Rgb { .. }), "{:?}", st.renderer);
    assert_eq!(st.stretch, Stretch::StandardDeviation { n: 2.5 });
    assert_eq!(st.resampling, Resampling::Bilinear);

    // From a layer: its ramp, inversion, stretch and resampling.
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64(), "name": "dem2"})).unwrap();
    s.run("raster.symbology", &json!({"type": "stretch", "ramp": "Batlow", "invert": true})).unwrap();
    s.run("raster.stretch", &json!({"type": "minMax"})).unwrap();
    s.run("raster.resampling", &json!({"type": "nearest"})).unwrap();
    let shown = s.run("raster.setDefaultStyle", &json!({"fromLayer": true})).unwrap();
    assert_eq!(shown, json!({"ramp": "Batlow", "invert": true, "stretch": "minMax", "resampling": "Nearest"}));
    // A custom stretch is in one raster's units: refused either way, the settings unchanged.
    s.run("raster.stretch", &json!({"type": "custom", "min": 1, "max": 2})).unwrap();
    assert!(s.run("raster.setDefaultStyle", &json!({"fromLayer": true})).is_err());
    assert!(s.run("raster.setDefaultStyle", &json!({"stretch": "custom"})).is_err());
    assert!(s.run("raster.setDefaultStyle", &json!({"ramp": "no such ramp"})).is_err());
    assert!(s.run("raster.setDefaultStyle", &json!({"resampling": "cubic-ish"})).is_err());
    s.run("raster.symbology", &json!({"type": "classify"})).unwrap();
    assert!(s.run("raster.setDefaultStyle", &json!({"fromLayer": true})).is_err(), "only a stretch");
    assert_eq!(s.raster_defaults.ramp, rustgis_map::Ramp::Batlow);

    // Reset: back to the grey stretch, and new rasters are drawn as before.
    s.run("raster.setDefaultStyle", &json!({"reset": true})).unwrap();
    assert_eq!(s.raster_defaults, rustgis_map::RasterDefaults::default());
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64(), "name": "dem3"})).unwrap();
    assert_eq!(style(&s).renderer, RasterRenderer::Stretch { band: 0, ramp: rustgis_map::Ramp::gray(), invert: false, stops: None });
    // An inverted stretch stays inverted when only its band changes (the pane sends no invert).
    let scene = |s: &Session| s.map().layer_by_name("scene").unwrap().raster.as_ref().unwrap().style.renderer.clone();
    s.run("raster.symbology", &json!({"layer": "scene", "type": "stretch", "band": 1, "invert": true})).unwrap();
    s.run("raster.symbology", &json!({"layer": "scene", "type": "stretch", "band": 2})).unwrap();
    assert!(matches!(scene(&s), RasterRenderer::Stretch { band: 1, invert: true, .. }), "{:?}", scene(&s));
    s.run("raster.symbology", &json!({"layer": "scene", "type": "classify"})).unwrap();
    s.run("raster.symbology", &json!({"layer": "scene", "type": "stretch"})).unwrap();
    assert!(matches!(scene(&s), RasterRenderer::Stretch { invert: false, .. }), "a new stretch isn't inverted");
}
