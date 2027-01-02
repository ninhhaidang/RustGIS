//! Shaded relief, raster tone curves, and relief presets.

use crate::common::layer_fixtures::with_raster;
use crate::common::raster_fixture::{dem_tiff_b64, odd_dem_tiff_b64};
use crate::common::{new_session, world};
#[cfg(not(target_arch = "wasm32"))]
use crate::process_fixture::isolate_process_test;
use crate::range_server_fixture::serve_ranges;
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Shaded Relief's cast shadows: set, kept when left out, clamped, a new one without; saved with
/// the project only when there are some, and drawn in an export (waited for).
#[test]
fn shaded_relief_keeps_its_cast_shadows() {
    let mut s = with_raster();
    let shadow = |s: &Session| match s.map().layers.first().and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { shadow, .. }) => *shadow,
        other => panic!("{other:?}"),
    };
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!(shadow(&s), 0.0);
    let shadows_saved = |s: &mut Session| s.project.saved_text(None).unwrap().0.matches("\"shadow\"").count();
    let before = shadows_saved(&mut s);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.7})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(shadow(&s), 0.7, "left out, kept");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 4})).unwrap();
    assert_eq!(shadow(&s), 1.0);
    assert_eq!(shadows_saved(&mut s), before + 1, "saved only when there are some");
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(300.0), Some(200.0), None).unwrap().len() > 1000);
    s.run("raster.symbology", &json!({"type": "stretch"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!(shadow(&s), 0.0, "a new Shaded Relief casts none");
}

/// Shaded Relief's sky visibility is set, clamped, kept when left out (the shadows' too), saved
/// with the project only when there is some, and drawn in an export (waited for) with nothing to
/// say.
#[test]
fn shaded_relief_keeps_its_sky_visibility() {
    let mut s = with_raster();
    let light = |s: &Session| match s.map().layers.first().and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { shadow, sky, .. }) => (*shadow, *sky),
        other => panic!("{other:?}"),
    };
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!(light(&s), (0.0, 0.0));
    let skies_saved = |s: &mut Session| s.project.saved_text(None).unwrap().0.matches("\"sky\"").count();
    let before = skies_saved(&mut s);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "sky": 0.6, "shadow": 0.5})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(light(&s), (0.5, 0.6), "left out, kept");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "sky": -3})).unwrap();
    assert_eq!(light(&s), (0.5, 0.0));
    assert_eq!(skies_saved(&mut s), before, "saved only when there is some");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "sky": 4})).unwrap();
    assert_eq!(light(&s), (0.5, 1.0));
    assert_eq!(skies_saved(&mut s), before + 1);
    s.notices.clear();
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(300.0), Some(200.0), None).unwrap().len() > 1000);
    assert!(s.notices.iter().all(|n| !n.text.contains("sky")), "{:?}", s.notices);
}

/// Shaded Relief's fill light is set, clamped, kept when left out, saved with the project only
/// when there is some, and back when the project is opened again.
#[test]
fn shaded_relief_keeps_its_fill_light() {
    let mut s = with_raster();
    let fill = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { fill, .. }) => *fill,
        other => panic!("{other:?}"),
    };
    let fills_saved = |s: &mut Session| s.project.saved_text(None).unwrap().0.matches("\"fill\"").count();
    let before = fills_saved(&mut s);
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!((fill(&s), fills_saved(&mut s)), (0.0, before), "none, and not saved");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "fill": 0.3})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(fill(&s), 0.3, "left out, kept");
    assert_eq!(fills_saved(&mut s), before + 1);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "fill": -2})).unwrap();
    assert_eq!(fill(&s), 0.0);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "fill": 7})).unwrap();
    assert_eq!(fill(&s), 1.0);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "fill": 0.45})).unwrap();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-fill-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("fill.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(fill(&t), 0.45, "back when opened");
}

/// Shaded Relief's ambient and balanced light (#1977) are set, clamped, kept when left out, saved
/// only when set, and back when the project is opened again; a null ambient is the default again.
#[test]
fn shaded_relief_keeps_its_ambient_and_balanced_light() {
    let mut s = with_raster();
    let light = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { ambient, balanced, .. }) => (*ambient, *balanced),
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| {
        let text = s.project.saved_text(None).unwrap().0;
        (text.matches("\"ambient\"").count(), text.matches("\"balanced\"").count())
    };
    let (a0, b0) = saved(&mut s);
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!((light(&s), saved(&mut s)), ((None, false), (a0, b0)), "unset, and not saved");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "ambient": 0.4, "balanced": true})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!((light(&s), saved(&mut s)), ((Some(0.4), true), (a0 + 1, b0 + 1)), "left out, kept");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "ambient": 3})).unwrap();
    assert_eq!(light(&s), (Some(1.0), true));
    s.run("raster.symbology", &json!({"type": "shadedRelief", "ambient": null})).unwrap();
    assert_eq!(light(&s), (None, true), "null: the default");
    assert!(s.run("raster.symbology", &json!({"type": "shadedRelief", "ambient": "dark"})).is_err());
    s.run("raster.symbology", &json!({"type": "shadedRelief", "ambient": "0.35"})).unwrap();
    assert_eq!(light(&s), (Some(0.35), true), "a number as text, as other keys take");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-ambient-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ambient.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(light(&t), (Some(0.35), true), "back when opened");
}

/// Shaded Relief's shadow softness (#3144) is set, kept when left out, refused by name outside its
/// range (never brought into it), saved only when set, and back when the project is opened again;
/// null, or the default's own value, is the default again, which saves nothing new.
#[test]
fn shaded_relief_keeps_its_shadow_softness() {
    let mut s = with_raster();
    let softness = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { shadow_softness, .. }) => *shadow_softness,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.8})).unwrap();
    assert_eq!(softness(&s), None);
    assert!(!saved(&mut s).contains("shadow_softness") && !saved(&mut s).contains("shaded-relief-shadow-softness"));
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadowSoftness": 1.5})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(softness(&s), Some(1.5), "left out, kept");
    for refused in [json!(0.4), json!(15.5), json!(-1), json!("soft"), json!(true)] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "shadowSoftness": refused})).unwrap_err();
        assert!(e.contains("\"shadowSoftness\"") && e.contains("0.5 to 15"), "{refused}: {e}");
        assert_eq!(softness(&s), Some(1.5), "{refused}: refused, nothing changed");
    }
    for bound in [0.5, 15.0] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "shadowSoftness": bound})).unwrap();
        assert_eq!(softness(&s), Some(bound));
    }
    let text = saved(&mut s);
    assert!(text.contains("\"shadow_softness\":15.0") && text.contains("shaded-relief-shadow-softness"), "saved, and required by name");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-softness-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("softness.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(softness(&t), Some(15.0), "back when opened");
    for default in [json!(null), json!(5)] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "shadowSoftness": 2})).unwrap();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "shadowSoftness": default})).unwrap();
        assert_eq!(softness(&s), None, "{default}: the default");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadowSoftness": 2})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(softness(&s), None, "undone");
    assert!(!saved(&mut s).contains("shadow_softness"), "the default saves nothing new");
    // The fixture reads back as saved, requiring what it sets by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_shadow_softness.rgis")).unwrap();
    assert_eq!(softness(&new_session(fixture.clone())), Some(1.5));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-effects", "shaded-relief-shadow-softness"]));
}

/// A raster layer's tone curve (#3148): points set one channel, a curves file every channel, and
/// reset clears; bad points and files are refused by name, changing nothing; a file's curves past
/// the composite, red, green and blue that change tones are a counted loss; Save Curve writes the
/// file back; the curve is saved only when set, requires its capability, comes back when the
/// project is opened again, and Undo takes it back.
#[test]
fn raster_tone_curve_is_set_saved_and_read_back() {
    use rustgis_map::curve::{self, Channel, ToneCurve};
    let mut s = with_raster();
    let tone = |s: &Session| s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.curve.clone()).unwrap_or_default();
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    assert!(!saved(&mut s).contains("\"curve\""), "none saves nothing new");
    let e = s.run("raster.curve", &json!({})).unwrap_err();
    assert!(e.contains("required"), "{e}");
    let points = json!([[0, 30], [64, 70], [192, 200], [255, 255]]);
    s.run("raster.curve", &json!({"points": points})).unwrap();
    assert_eq!(tone(&s).all, vec![[0, 30], [64, 70], [192, 200], [255, 255]]);
    s.run("raster.curve", &json!({"channel": "Blue", "points": [[255, 240], [0, 10]]})).unwrap();
    assert_eq!(tone(&s).blue, vec![[0, 10], [255, 240]], "sorted, by channel");
    for (refused, says) in [
        (json!({"points": [[0, 0]]}), "2 to 19"),
        (json!({"points": [[0, 0], [0, 9]]}), "input 0"),
        (json!({"points": [[0, 0], [300, 9]]}), "outside 0 to 255"),
        (json!({"points": "steep"}), "[[input, output]"),
        (json!({"channel": "alpha", "points": points}), "unknown channel"),
        (json!({"channel": 5, "points": points}), "unknown channel"),
        (json!({"channel": true, "reset": true}), "unknown channel"),
        (json!({"points": points, "reset": true}), "one of"),
        (json!({"data": "%%%"}), "base64"),
        (json!({"data": "AAQABA==", "path": "c.acv"}), "not both"),
        (json!({"path": 5, "points": points}), "path must be text"),
        (json!({"data": 5, "path": "c.acv"}), "data must be text"),
        (json!({"data": "AAIAAQ=="}), "Photoshop curves file"),
    ] {
        let e = s.run("raster.curve", &refused).unwrap_err();
        assert!(e.contains(says), "{refused}: {e}");
        assert_eq!(tone(&s).blue, vec![[0, 10], [255, 240]], "{refused}: refused, nothing changed");
    }
    let text = saved(&mut s);
    assert!(text.contains("\"curve\":{\"all\":[[0,30]") && text.contains("raster-tone-curve"), "saved, and required by name");
    // Save Curve writes the file; reading it back gives the same curve.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-curve-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let acv = dir.join("relief.acv");
    s.run("raster.saveCurve", &json!({"path": acv.display().to_string()})).unwrap();
    let bytes = std::fs::read(&acv).unwrap();
    assert_eq!(curve::read_acv(&bytes).unwrap().curve, tone(&s));
    s.run("raster.curve", &json!({"reset": true})).unwrap();
    assert!(tone(&s).is_identity(), "reset clears every channel");
    s.run("raster.curve", &json!({"path": acv.display().to_string()})).unwrap();
    assert_eq!(tone(&s).blue, vec![[0, 10], [255, 240]], "read back from the file");
    s.run("raster.curve", &json!({"channel": "blue", "reset": true})).unwrap();
    assert!(tone(&s).blue.is_empty() && !tone(&s).all.is_empty(), "reset with a channel clears that one only");
    // A straight line or null is no curve.
    s.run("raster.curve", &json!({"points": [[0, 0], [255, 255]]})).unwrap();
    assert!(tone(&s).is_identity());
    // A file of five curves, the fifth changing tones: four read, one counted as lost; clean, none.
    use base64::Engine;
    let mut five = curve::write_acv(&ToneCurve { red: vec![[0, 20], [255, 255]], ..ToneCurve::default() });
    let lossless = base64::engine::general_purpose::STANDARD.encode(&five);
    let mark = s.notices.len();
    s.run("raster.curve", &json!({"data": lossless})).unwrap();
    assert!(s.notices[mark..].iter().all(|n| n.loss().is_none()), "a clean file says no loss");
    if let Some(count) = five.get_mut(3) {
        *count = 5;
    }
    five.extend_from_slice(&[0, 2, 0, 9, 0, 0, 0, 255, 0, 255]);
    let mark = s.notices.len();
    s.run("raster.curve", &json!({"data": base64::engine::general_purpose::STANDARD.encode(&five)})).unwrap();
    assert_eq!(tone(&s).red, vec![[0, 20], [255, 255]]);
    assert!(
        s.notices[mark..].iter().any(|n| n.text.starts_with("1 curve(s)") && n.loss() == Some(rustgis_data::loss::LossCode::DroppedCurve)),
        "{:?}",
        &s.notices[mark..]
    );
    // A `Crv ` extension naming red again: another red replaces the file's own, which is said as
    // lost with its code; the same red again says nothing.
    let extended = |red: [u16; 2]| {
        let mut bytes = curve::write_acv(&ToneCurve { red: vec![[0, 20], [255, 255]], ..ToneCurve::default() });
        bytes.extend_from_slice(b"Crv ");
        // Version 4, one curve, for red (slot 1), of two points, each stored output then input.
        for word in [4u16, 1, 1, 2, red[1], red[0], 255, 255] {
            bytes.extend_from_slice(&word.to_be_bytes());
        }
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    let mark = s.notices.len();
    s.run("raster.curve", &json!({"data": extended([0, 20])})).unwrap();
    assert!(s.notices[mark..].iter().all(|n| n.loss().is_none()), "the same red again says no loss: {:?}", &s.notices[mark..]);
    let mark = s.notices.len();
    s.run("raster.curve", &json!({"data": extended([0, 60])})).unwrap();
    assert_eq!(tone(&s).red, vec![[0, 60], [255, 255]], "the extension's red is read");
    assert!(
        s.notices[mark..].iter().any(|n| n.text.starts_with("1 curve(s)") && n.loss() == Some(rustgis_data::loss::LossCode::DroppedCurve)),
        "{:?}",
        &s.notices[mark..]
    );
    s.run("raster.curve", &json!({"data": base64::engine::general_purpose::STANDARD.encode(&five)})).unwrap();
    let path = dir.join("curve.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(tone(&t).red, vec![[0, 20], [255, 255]], "back when opened");
    s.run("raster.curve", &json!({"reset": true})).unwrap();
    assert!(tone(&s).points(Channel::Red).is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(tone(&s).red, vec![[0, 20], [255, 255]], "undone");
    // The fixture reads back as saved, requiring what it sets by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/raster_tone_curve.rgis")).unwrap();
    assert_eq!(tone(&new_session(fixture.clone())).all, vec![[0, 30], [64, 70], [192, 200], [255, 255]]);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["raster-tone-curve"]));
    // Values between whole tones are rounded, and that is said with its code; whole ones aren't.
    let mark = s.notices.len();
    s.run("raster.curve", &json!({"points": [[0, 0.5], [128.4, 64], [255, 255]]})).unwrap();
    let rounded: Vec<_> = s.notices[mark..].iter().filter(|n| n.text.contains("rounded")).map(|n| (n.text.clone(), n.loss())).collect();
    assert!(
        rounded.len() == 1 && rounded[0].0.contains('2') && rounded[0].1 == Some(rustgis_data::loss::LossCode::ChangedRounded),
        "{rounded:?}"
    );
    let mark = s.notices.len();
    s.run("raster.curve", &json!({"points": [[0, 0], [128, 64], [255, 255]]})).unwrap();
    assert!(s.notices[mark..].iter().all(|n| !n.text.contains("rounded")));
    // Data past the limit is refused as a file read from its path is, on the bytes it decodes to.
    {
        use base64::Engine;
        let big = base64::engine::general_purpose::STANDARD.encode(vec![0u8; 64 * 1024 + 2]);
        let e = s.run("raster.curve", &json!({"data": big})).unwrap_err();
        assert!(e.contains("too large"), "{e}");
    }
}

/// A Shaded Relief's lights given outside their range are brought into it and said, once each, with
/// the layer and both values, as a repaired value (#4564); in range, nothing is said.
#[test]
fn shaded_relief_says_the_lights_it_brings_into_range() {
    let mut s = with_raster();
    let relief = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { z_factor, altitude, .. }) => (*z_factor, *altitude),
        other => panic!("{other:?}"),
    };
    let layer = s.map().layers.iter().find(|l| l.raster.is_some()).unwrap().name.clone();
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zFactor": 1000, "altitude": 90})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "in range: {:?}", s.notices_since(mark));
    for (given, kept) in [(5000.0, 1000.0), (0.0001, 0.001)] {
        let mark = s.notice_mark();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "zFactor": given})).unwrap();
        assert_eq!(relief(&s).0, kept);
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        let text = format!("{layer}: the Shaded Relief's zFactor {given} is outside 0.001 to 1000, so it is set to {kept}");
        assert_eq!(said, [(text, Some(rustgis_data::loss::LossCode::ChangedRepaired))]);
    }
    // One notice per light, when a request repeats every key, as #4564's step 1b does.
    let mark = s.notice_mark();
    let p = json!({"type": "shadedRelief", "azimuth": 300, "altitude": 120, "zFactor": 5000, "shadow": 0, "sky": 0, "fill": 0});
    s.run("raster.symbology", &p).unwrap();
    assert_eq!(relief(&s), (1000.0, 90.0));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|t| t.contains("altitude 120 is outside 0 to 90, so it is set to 90")), "{said:?}");
    // A huge value is shown in exponent form.
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zFactor": 1e20})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("zFactor 1e20 is outside")), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zFactor": 1e-7})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("zFactor 1e-7 is outside")), "{:?}", s.notices_since(mark));
    // A refused run says only its error.
    let mark = s.notice_mark();
    assert!(s.run("raster.symbology", &json!({"type": "shadedRelief", "zFactor": 5000, "texture": 2})).is_err());
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("Shaded Relief's")), "{:?}", s.notices_since(mark));
    // Another renderer takes no light: nothing said.
    let mark = s.notice_mark();
    s.run("raster.symbology", &json!({"type": "stretch", "zFactor": 5000})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("Shaded Relief's")), "{:?}", s.notices_since(mark));
}

/// Shaded Relief's Z factor adjusted to the scale (#4000) is set (with ArcGIS Pro's defaults),
/// kept when left out, changed by `zPower` and `zPixelFactor`, refused by name for another text,
/// a value outside its range or a power or factor without `"adjusted"`, saved only when set (with
/// its capability), and off again with null or `"none"`.
#[test]
fn shaded_relief_keeps_its_z_factor_adjusted_to_the_scale() {
    let mut s = with_raster();
    let adjust = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { z_adjust, .. }) => *z_adjust,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zFactor": 2})).unwrap();
    assert_eq!(adjust(&s), None);
    assert!(!saved(&mut s).contains("z_adjust") && !saved(&mut s).contains("shaded-relief-z-scaling"), "none saves nothing new");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zScaling": "adjusted"})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust::DEFAULT));
    assert!(saved(&mut s).contains("shaded-relief-z-scaling"), "required by name once set");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust::DEFAULT), "left out, kept");
    // Undone like any symbology change: back to the one before, then to none.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zPower": 1.0})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust::DEFAULT), "the power undone");
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(adjust(&s), None, "the adjustment undone");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zScaling": "adjusted"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zPower": 0.8, "zPixelFactor": 0.05})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust { power: 0.8, factor: 0.05 }), "kept adjusted, new numbers");
    for bad in [
        json!({"zScaling": "stretched"}),
        json!({"zScaling": 1}),
        json!({"zPower": -1}),
        json!({"zPower": 2.5}),
        json!({"zPixelFactor": 1001}),
        json!({"zPixelFactor": "big"}),
    ] {
        let mut params = json!({"type": "shadedRelief"});
        params.as_object_mut().unwrap().extend(bad.as_object().unwrap().clone());
        let e = s.run("raster.symbology", &params).unwrap_err();
        assert!(e.contains("\"z"), "{bad}: {e}");
        assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust { power: 0.8, factor: 0.05 }), "{bad}: refused, nothing changed");
    }
    // A null number is its default, not the layer's own, so a preset lights every layer alike.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zScaling": "adjusted", "zPower": null, "zPixelFactor": null})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust::DEFAULT));
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zPower": 0.8, "zPixelFactor": 0.05})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zPixelFactor": null})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust { power: 0.8, factor: 0.024 }), "only the null one goes to its default");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zScaling": null})).unwrap();
    assert_eq!(adjust(&s), None);
    assert!(!saved(&mut s).contains("shaded-relief-z-scaling"));
    // Without "adjusted", a power or factor is refused rather than dropped.
    for params in [json!({"zPower": 0.7}), json!({"zScaling": "none", "zPixelFactor": 0.02})] {
        let mut p = json!({"type": "shadedRelief"});
        p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
        let e = s.run("raster.symbology", &p).unwrap_err();
        assert!(e.contains("\"zScaling\": \"adjusted\""), "{params}: {e}");
        assert_eq!(adjust(&s), None);
    }
}

/// A saved relief preset keeps a Z factor adjusted to the scale (#4000), with its power and factor,
/// and applying it brings it back; a preset without it turns it off.
#[test]
fn a_relief_preset_keeps_the_z_factor_adjusted_to_the_scale() {
    let mut s = with_raster();
    let adjust = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { z_adjust, .. }) => *z_adjust,
        other => panic!("{other:?}"),
    };
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zScaling": "adjusted", "zPower": 0.7, "zPixelFactor": 0.03})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"save": "Scaled"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "zScaling": null})).unwrap();
    assert_eq!(adjust(&s), None);
    s.run("raster.reliefPreset", &json!({"preset": "Scaled"})).unwrap();
    assert_eq!(adjust(&s), Some(rustgis_map::raster::ZAdjust { power: 0.7, factor: 0.03 }));
    // A built-in preset says nothing of it: the layer's goes back to none.
    s.run("raster.reliefPreset", &json!({"preset": "classic"})).unwrap();
    assert_eq!(adjust(&s), None);
}

/// A saved relief preset keeps a grey relief's tones (#3997) and applying it brings them back; an
/// older preset without them clears the layer's; on a layer with a colour ramp, which the preset
/// leaves as it is, the tones are left out and that is said.
#[test]
fn a_relief_preset_keeps_the_tones() {
    let mut s = with_raster();
    let tones = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { tones, ramp, .. }) => (tones.map(|t| t.flat.map(|c| c.hex())), ramp.is_some()),
        other => panic!("{other:?}"),
    };
    s.run("raster.symbology", &json!({"type": "shadedRelief", "tones": {"shadow": "#2B2B6B", "flat": "#E8E0D0"}})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"save": "Dusk"})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "tones": null})).unwrap();
    assert_eq!(tones(&s), (None, true));
    // On a layer with a ramp the tones are left out, and said; the ramp stays.
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "Dusk"})).unwrap();
    assert_eq!(tones(&s), (None, true));
    assert!(s.notices[mark..].iter().any(|n| n.text.contains("its tones were left out")), "{:?}", &s.notices[mark..]);
    // On a grey relief they come back.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "grey": true})).unwrap();
    s.run("raster.reliefPreset", &json!({"preset": "Dusk"})).unwrap();
    let (flat, ramp) = tones(&s);
    assert!(flat.flatten().is_some_and(|c| c.eq_ignore_ascii_case("#e8e0d0")) && !ramp, "{:?}", tones(&s));
    // A built-in preset says nothing of them: the layer's go back to none.
    s.run("raster.reliefPreset", &json!({"preset": "classic"})).unwrap();
    assert_eq!(tones(&s).0, None);
    // A saved preset with tones colors is saved over again, and removed, without a newer-version error.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "tones": {"flat": "#E8E0D0"}})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"save": "Dusk"})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"save": "Dusk"})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"remove": "Dusk"})).unwrap();
    // A recorded preset step's settings give them the same way.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "grey": true})).unwrap();
    s.run("raster.reliefPreset", &json!({"preset": "Mine", "settings": {"tones": {"highlight": "#FFF2CC"}}})).unwrap();
    assert!(tones(&s).0.is_some());
}

/// Shaded Relief's light adapted to the landforms (#3149) is set, kept when left out, refused by
/// name outside 0 to 45 (never brought into it), saved only when set, and back when the project is
/// opened again; null or 0 is one light again, which saves nothing new. The relief is then drawn
/// with its light's turns, worked out off the frame like its cast shadows.
#[test]
fn shaded_relief_keeps_its_adapted_light() {
    let mut s = with_raster();
    let adapt = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { adapt, .. }) => *adapt,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.5})).unwrap();
    assert_eq!(adapt(&s), 0.0);
    assert!(!saved(&mut s).contains("\"adapt\":"), "none saves nothing new");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "adapt": 30})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(adapt(&s), 30.0, "left out, kept");
    for refused in [json!(-1), json!(46), json!("ridges"), json!(true)] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "adapt": refused})).unwrap_err();
        assert!(e.contains("\"adapt\"") && e.contains("0 to 45"), "{refused}: {e}");
        assert_eq!(adapt(&s), 30.0, "{refused}: refused, nothing changed");
    }
    // Its turns are worked out and drawn: waited for, as an export does.
    let rl = s.map().layers.iter().find_map(|l| l.raster.as_ref()).unwrap().clone();
    assert!(rl.casts_shadows(), "drawn again as its grids land");
    match rl.light_turns(true, (0, 1), || {}) {
        rustgis_map::raster::CastShadows::Ready(grid) => {
            assert_eq!(grid.len(), rl.preview_ok("test fixture").map_or(0, |d| d.width as usize * d.height as usize));
        }
        other => panic!("{other:?}"),
    }
    // With texture shading (#3146) too: both grids land, and an export waits for and draws both.
    // (No command sets the texture yet: set on the layer as a project holds it.)
    for rl in s.map_mut().layers.iter_mut().filter_map(|l| l.raster.as_mut()) {
        if let rustgis_map::RasterRenderer::ShadedRelief { texture, .. } = &mut rl.style.renderer {
            *texture = 0.5;
        }
    }
    let rl = s.map().layers.iter().find_map(|l| l.raster.as_ref()).unwrap().clone();
    let texture = rl.texture_light(true, (0, 1), || {});
    assert!(matches!(texture, rustgis_map::raster::CastShadows::Ready(_)), "{texture:?}");
    assert!(matches!(rl.light_turns(true, (0, 1), || {}), rustgis_map::raster::CastShadows::Ready(_)), "adapt kept beside texture");
    let png = std::env::temp_dir().join(format!("rustgis-adapt-texture-{}.png", std::process::id()));
    let out = s.run("share.exportMap", &json!({"path": png.display().to_string(), "width": 200, "height": 150}));
    let _ = std::fs::remove_file(&png);
    out.unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "adapt": 45})).unwrap();
    let text = saved(&mut s);
    assert!(text.contains("\"adapt\":45.0") && text.contains("shaded-relief-adapt"), "saved, and required by name");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-adapt-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("adapt.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(adapt(&t), 45.0, "back when opened");
    for none in [json!(null), json!(0)] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "adapt": 20})).unwrap();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "adapt": none})).unwrap();
        assert_eq!(adapt(&s), 0.0, "{none}: none");
    }
    let rl = s.map().layers.iter().find_map(|l| l.raster.as_ref()).unwrap().clone();
    assert_eq!(rl.light_turns(true, (0, 1), || {}), rustgis_map::raster::CastShadows::None, "one light: no turns");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "adapt": 20})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(adapt(&s), 0.0, "undone");
    assert!(!saved(&mut s).contains("\"adapt\":"), "none saves nothing new");
    // The fixture reads back as saved, requiring what it sets by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_adapt.rgis")).unwrap();
    assert_eq!(adapt(&new_session(fixture.clone())), 30.0);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-adapt"]));
}

/// The Z scaling given to a renderer that isn't a Shaded Relief is passed over, and said; `null` and
/// `"none"` ask nothing of it.
#[test]
fn a_z_scaling_given_to_another_renderer_is_said_ignored() {
    let mut s = with_raster();
    let said = |s: &mut Session, p: Value| {
        let mark = s.notice_mark();
        s.run("raster.symbology", &p).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("Z factor only")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        said(&mut s, json!({"type": "stretch", "zScaling": "adjusted", "zPower": 0.7})),
        ["zScaling, zPower ignored: they scale a Shaded Relief's Z factor only"]
    );
    assert!(said(&mut s, json!({"type": "stretch", "zScaling": null})).is_empty());
    assert!(said(&mut s, json!({"type": "stretch", "zScaling": "none"})).is_empty());
    assert!(said(&mut s, json!({"type": "shadedRelief", "zScaling": "adjusted"})).is_empty());
}

/// Shaded Relief presets (#3150): a built-in one lights the layer with its settings and the
/// defaults for the rest, keeping its band and colour ramp, as one Undo step; the layer's light is
/// saved by name with the preferences (no Undo step, not in the project), applied back, replaced
/// and removed; built-in names can't be taken or removed; a newer RustGIS's unknown setting is said.
#[test]
fn relief_presets_apply_save_and_remove() {
    let mut s = with_raster();
    let renderer = |s: &Session| s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone()).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "ramp": "Viridis", "fill": 0.9, "azimuth": 100})).unwrap();
    s.run("raster.stretch", &json!({"type": "minMax"})).unwrap();
    s.run("raster.reliefPreset", &json!({"preset": "Alpine"})).unwrap();
    match renderer(&s) {
        rustgis_map::RasterRenderer::ShadedRelief { azimuth, altitude, shadow, fill, rock, ramp, .. } => {
            assert_eq!((azimuth, altitude, shadow, fill), (315.0, 30.0, 0.8, 0.15), "the preset's, and the defaults for the rest");
            assert!(rock.is_some());
            assert_eq!(ramp.map(|r| r.name().to_string()), Some("Viridis".into()), "the ramp is kept");
        }
        other => panic!("{other:?}"),
    }
    let stretch = |s: &Session| s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.stretch).unwrap();
    assert_eq!(stretch(&s), rustgis_map::raster::Stretch::MinMax, "a relief's stretch is kept");
    s.run("edit.undo", &json!({})).unwrap();
    assert!(matches!(renderer(&s), rustgis_map::RasterRenderer::ShadedRelief { azimuth: 100.0, .. }), "one Undo step");
    // Every built-in preset applies, by id or by label.
    for (id, label, _) in rustgis_engine::cmd::relief_presets::BUILT_IN {
        s.run("raster.reliefPreset", &json!({"preset": id})).unwrap_or_else(|e| panic!("{id}: {e}"));
        s.run("raster.reliefPreset", &json!({"preset": label})).unwrap_or_else(|e| panic!("{label}: {e}"));
    }
    s.run("raster.reliefPreset", &json!({"preset": "rollingHills"})).unwrap();
    let hills = renderer(&s);
    let undo = s.undo_depth();
    s.run("raster.saveReliefPreset", &json!({"save": "Meu relevo"})).unwrap();
    assert_eq!(s.undo_depth(), undo, "a preset saved is a preference: no Undo step");
    assert!(!s.project.saved_text(None).unwrap().0.contains("Meu relevo"), "not in the project");
    s.run("raster.reliefPreset", &json!({"preset": "classic"})).unwrap();
    assert_ne!(renderer(&s), hills);
    s.run("raster.reliefPreset", &json!({"preset": "meu RELEVO"})).unwrap();
    assert_eq!(renderer(&s), hills, "a saved preset gives back the light it was saved from");
    let out = s.run("raster.saveReliefPreset", &json!({"save": "MEU RELEVO"})).unwrap();
    assert!(out["warnings"][0].as_str().unwrap().contains("replaced"));
    assert_eq!(s.relief_presets.len(), 1);
    for (refused, says) in [
        (json!({"save": "Alpine"}), "built-in"),
        (json!({"remove": "classic"}), "built-in"),
        (json!({"remove": "Nothing"}), "no relief preset"),
        (json!({"save": " "}), "1 to 40"),
        (json!({}), "required"),
    ] {
        let e = s.run("raster.saveReliefPreset", &refused).unwrap_err();
        assert!(e.contains(says), "{refused}: {e}");
    }
    let e = s.run("raster.reliefPreset", &json!({"preset": "Nowhere"})).unwrap_err();
    assert!(e.contains("no relief preset") && e.contains("alpine"), "{e}");
    for (key, junk) in [("save", json!(3)), ("remove", json!(["a"]))] {
        let e = s.run("raster.saveReliefPreset", &json!({ key: junk })).unwrap_err();
        assert!(e.contains(key) && e.contains("as text"), "{key}: {e}");
    }
    // A clean preset is applied without a notice.
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "alpine"})).unwrap();
    assert!(s.notices[mark..].is_empty(), "{:?}", &s.notices[mark..]);
    // Settings given with the step (what a recording holds) are applied in place of the named
    // preset's, saved or not where it runs.
    s.run("raster.reliefPreset", &json!({"preset": "Gone", "settings": {"altitude": 33, "zFactor": 2.5}})).unwrap();
    assert!(matches!(renderer(&s), rustgis_map::RasterRenderer::ShadedRelief { altitude: 33.0, z_factor: 2.5, .. }));
    let e = s.run("raster.reliefPreset", &json!({"preset": "alpine", "settings": 7})).unwrap_err();
    assert!(e.contains("settings"), "{e}");
    assert!(rustgis_engine::cmd::relief_presets::settings_of(&s, "meu relevo").is_some_and(|m| m.contains_key("altitude")));
    assert!(rustgis_engine::cmd::relief_presets::settings_of(&s, "alpine").is_some());
    assert!(rustgis_engine::cmd::relief_presets::settings_of(&s, "Nowhere").is_none());
    s.run("raster.saveReliefPreset", &json!({"remove": "Meu Relevo"})).unwrap();
    assert!(s.relief_presets.is_empty());
    // A preset a newer RustGIS saved, with a setting this one doesn't know: applied without it, said.
    s.relief_presets.insert("Newer".into(), json!({"altitude": 25, "glow": 0.5}));
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "Newer"})).unwrap();
    assert!(matches!(renderer(&s), rustgis_map::RasterRenderer::ShadedRelief { altitude: 25.0, .. }));
    assert!(s.notices[mark..].iter().any(|n| n.text.contains("glow")), "{:?}", &s.notices[mark..]);
    // An object's missing keys go to their defaults, not the layer's.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "flats": {"amount": 0.2, "size": 20}})).unwrap();
    s.relief_presets.insert("Part".into(), json!({"flats": {"amount": 0.4}}));
    s.run("raster.reliefPreset", &json!({"preset": "Part"})).unwrap();
    assert!(matches!(
        renderer(&s),
        rustgis_map::RasterRenderer::ShadedRelief { flats: Some(rustgis_map::raster::Flats { size: 6, .. }), .. }
    ));
    // A layer not drawn as a Shaded Relief has no light to save; applying makes it one, its ramp kept.
    s.run("raster.symbology", &json!({"type": "stretch", "ramp": "Batlow"})).unwrap();
    assert!(s.run("raster.saveReliefPreset", &json!({"save": "Flat"})).unwrap_err().contains("Shaded Relief"));
    s.run("raster.reliefPreset", &json!({"preset": "plain"})).unwrap();
    assert!(matches!(renderer(&s), rustgis_map::RasterRenderer::ShadedRelief { z_factor: 4.0, balanced: true, .. }));
    assert_eq!(renderer(&s).ramp().map(|r| r.name().to_string()), Some("Batlow".into()), "a stretch's ramp kept");
    // Preferences that are a list of presets read back; others are passed over, as they were.
    let (kept, passed) =
        rustgis_engine::cmd::relief_presets::read_saved(r#"{"Mine": {"altitude": 30}, "MINE": {}, "Alpine": {}, "Bad": 3}"#).unwrap();
    assert_eq!((kept.len(), passed.len()), (1, 3), "one of the two names, case aside; not a built-in name or an object");
    assert!(rustgis_engine::cmd::relief_presets::read_saved("[1]").is_none());
}

/// A relief preset keeps the layer's own ramp, by value (a custom one the catalogue no longer
/// holds too), and gives a grey relief for a qualitative one; a light left out or null is its
/// default, an object's keys too; a setting this version doesn't know, nested or not, is said;
/// an existing relief keeps a stretch of none on more than bytes; and every light is saved (#3150).
#[test]
fn relief_presets_keep_the_layer_and_say_what_they_leave_out() {
    use rustgis_map::RasterRenderer;
    let mut s = with_raster();
    let renderer = |s: &Session| s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone()).unwrap();
    let set_renderer = |s: &mut Session, r: RasterRenderer| {
        if let Some(rl) = s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()) {
            rl.style.renderer = r;
        }
    };
    // A Unique Values layer's qualitative ramp can't colour heights: a grey relief.
    s.run("raster.symbology", &json!({"type": "unique"})).unwrap();
    assert!(renderer(&s).ramp().is_some_and(|r| r.is_qualitative()), "{:?}", renderer(&s));
    let out = s.run("raster.reliefPreset", &json!({"preset": "classic"})).unwrap();
    assert!(matches!(renderer(&s), RasterRenderer::ShadedRelief { ramp: None, .. }), "{:?}", renderer(&s));
    assert!(out["warnings"][0].as_str().is_some_and(|w| w.contains("qualitative")), "said in the answer: {out}");
    // A custom ramp is kept as the layer holds it, not looked up again by name.
    let custom = rustgis_map::color::CustomRamp::new(
        "DEM",
        rustgis_map::color::RampKind::Sequential,
        vec![(None, rustgis_map::Rgba::rgb(1, 2, 3)), (None, rustgis_map::Rgba::rgb(200, 210, 220))],
    )
    .unwrap();
    let ramp = rustgis_map::Ramp::Custom(Box::new(custom));
    if let RasterRenderer::ShadedRelief { band, .. } = renderer(&s) {
        set_renderer(&mut s, RasterRenderer::Stretch { band, ramp: ramp.clone(), invert: false, stops: None });
    }
    s.run("raster.reliefPreset", &json!({"preset": "alpine"})).unwrap();
    assert!(matches!(renderer(&s), RasterRenderer::ShadedRelief { ramp: Some(ref r), .. } if *r == ramp), "{:?}", renderer(&s));
    // Nulls, at the top and in an object, are the defaults, whatever the layer had.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.7, "fill": 0.6, "flats": {"amount": 0.2, "size": 20}})).unwrap();
    let mark = s.notices.len();
    let settings = json!({"shadow": null, "fill": null, "balanced": null, "flats": {"amount": 0.4, "size": null}});
    s.run("raster.reliefPreset", &json!({"preset": "Mine", "settings": settings})).unwrap();
    match renderer(&s) {
        RasterRenderer::ShadedRelief { shadow, fill, balanced, flats, .. } => {
            assert_eq!((shadow, fill, balanced), (0.0, 0.0, false));
            assert_eq!(flats.map(|f| f.size), Some(rustgis_map::raster::Flats::DEFAULT.size), "not the layer's 20");
        }
        other => panic!("{other:?}"),
    }
    assert!(s.notices[mark..].is_empty(), "nothing unknown, nothing said: {:?}", &s.notices[mark..]);
    // Unknown keys, nested too, are said; the saved preset keeps them.
    s.relief_presets.insert("Newer".into(), json!({"glow": 1, "flats": {"amount": 0.4, "mode": "x"}, "rock": {"from": 20, "hue": 3}}));
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "newer"})).unwrap();
    let said: Vec<_> = s.notices[mark..].iter().map(|n| n.text.clone()).collect();
    assert!(said.len() == 1 && ["glow", "flats.mode", "rock.hue"].iter().all(|k| said[0].contains(k)), "{said:?}");
    let codes: Vec<_> = s.notices[mark..].iter().map(|n| n.loss()).collect();
    assert_eq!(codes, [Some(rustgis_data::loss::LossCode::DroppedPresetSetting)], "a loss, with its code");
    assert_eq!(s.relief_presets["Newer"]["flats"]["mode"], json!("x"), "the preset keeps them");
    // An existing relief keeps a stretch of none on more than bytes.
    {
        use base64::Engine;
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
        let gt = GeoTransform { origin_x: 497_000.0, origin_y: 4_651_000.0, pixel_width: 500.0, pixel_height: -500.0 };
        let heights = (0..48).map(|i| 100.0 + i as f32 * 7.5).collect();
        let r = Raster::new("dem", 8, 6, vec![heights], gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
        let mut t = world();
        t.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": data})).unwrap();
        t.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
        if let Some(rl) = t.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()) {
            rl.style.stretch = rustgis_map::raster::Stretch::None;
        }
        t.run("raster.reliefPreset", &json!({"preset": "plain"})).unwrap();
        let stretch = t.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.stretch);
        assert_eq!(stretch, Some(rustgis_map::raster::Stretch::None));
    }
    // A preset is every light a relief has: what `preset_of` saves is what LIGHT_DEFAULTS applies.
    let saved = rustgis_engine::cmd::relief_presets::preset_of(&renderer(&s)).unwrap();
    let mut keys: Vec<&str> = saved.keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut light: Vec<&str> = rustgis_engine::cmd::relief_presets::light_keys().collect();
    light.sort_unstable();
    assert_eq!(keys, light);
}

/// Saving a relief preset never replaces or drops an entry this version passed over: a name one
/// holds is refused, and so is a save past the limit counting them; a removal drops nothing else.
#[test]
fn relief_presets_never_overwrite_what_this_version_passed_over() {
    let mut s = with_raster();
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    s.relief_presets_unread.insert("Newer One".into(), json!({"glow": 1}));
    let e = s.run("raster.saveReliefPreset", &json!({"save": "newer one"})).unwrap_err();
    assert!(e.contains("Newer One") && e.contains("pick another"), "{e}");
    for i in 0..49 {
        s.relief_presets.insert(format!("p{i}"), json!({}));
    }
    let e = s.run("raster.saveReliefPreset", &json!({"save": "Fiftieth"})).unwrap_err();
    assert!(e.contains("at most 50"), "49 saved and one passed over: {e}");
    // A second spelling of a kept preset passed over takes no slot, so it doesn't count.
    let held = std::mem::replace(&mut s.relief_presets_unread, json!({"P1": {"altitude": 9}}).as_object().cloned().unwrap_or_default());
    s.run("raster.saveReliefPreset", &json!({"save": "Fiftieth"})).unwrap();
    assert_eq!(s.relief_presets.len(), 50);
    s.run("raster.saveReliefPreset", &json!({"remove": "Fiftieth"})).unwrap();
    s.relief_presets_unread = held;
    s.run("raster.saveReliefPreset", &json!({"save": "p3"})).unwrap();
    // A preset holding a tone this version can't read (not text) isn't saved over; one with a
    // color is.
    s.relief_presets.insert("Tonal".into(), json!({"tones": {"flat": false}}));
    let e = s.run("raster.saveReliefPreset", &json!({"save": "Tonal"})).unwrap_err();
    assert!(e.contains("tones.flat"), "{e}");
    s.relief_presets.insert("Tonal".into(), json!({"tones": {"flat": "#E8E0D0"}}));
    s.run("raster.saveReliefPreset", &json!({"save": "Tonal"})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"remove": "Tonal"})).unwrap();
    // A refused save after a removal in the same call changes neither.
    let before = (s.relief_presets.clone(), s.relief_presets_unread.clone());
    assert!(s.run("raster.saveReliefPreset", &json!({"remove": "p0", "save": "Alpine"})).is_err(), "a built-in name");
    assert_eq!((s.relief_presets.clone(), s.relief_presets_unread.clone()), before);
    // A kept preset removed with settings a newer RustGIS saved: removed as asked, and what went
    // with it is said, with its code.
    s.relief_presets.insert("Newest".into(), json!({"altitude": 30, "glow": 1}));
    let mark = s.notices.len();
    s.run("raster.saveReliefPreset", &json!({"remove": "newest"})).unwrap();
    let said: Vec<_> = s.notices[mark..].iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert!(
        said.len() == 1 && said[0].0.contains("glow") && said[0].1 == Some(rustgis_data::loss::LossCode::DroppedPresetSetting),
        "{said:?}"
    );
    // A removal makes room: the entry passed over is read now, as a restart would, not dropped.
    s.run("raster.saveReliefPreset", &json!({"remove": "p0"})).unwrap();
    assert!(s.relief_presets_unread.is_empty() && s.relief_presets.contains_key("Newer One"), "{:?}", s.relief_presets_unread);
    // A second entry under a name kept is read once the first is removed.
    s.relief_presets_unread.insert("P1".into(), json!({"altitude": 12}));
    s.run("raster.saveReliefPreset", &json!({"remove": "p1"})).unwrap();
    assert_eq!(s.relief_presets.get("P1"), Some(&json!({"altitude": 12})));
    let text = rustgis_engine::cmd::relief_presets::to_saved(&s);
    assert!(text.contains("Newer One") && text.contains("glow"), "{text}");
    // Names are the same, case aside, beyond ASCII too.
    assert!(rustgis_engine::cmd::relief_presets::same("Ação", "AÇÃO"));
    // A name held by an entry passed over is said as saved but unusable, not as no preset.
    s.relief_presets_unread.insert("Elsewhere".into(), json!({"glow": 3}));
    let e = s.run("raster.saveReliefPreset", &json!({"remove": "elsewhere"})).unwrap_err();
    assert!(e.contains("\"Elsewhere\"") && e.contains("can't be removed here"), "{e}");
    assert!(s.relief_presets_unread.contains_key("Elsewhere"), "kept as it was");
    let e = s.run("raster.reliefPreset", &json!({"preset": "ELSEWHERE"})).unwrap_err();
    assert!(e.contains("is saved, but this version can't use it"), "{e}");
    // A kept preset with a setting a newer RustGIS saved isn't saved over, so it isn't lost.
    s.relief_presets.remove("p6");
    s.relief_presets.insert("Glowing".into(), json!({"altitude": 30, "glow": 1, "flats": {"amount": 0.5, "mode": "x"}}));
    let before = (s.relief_presets.clone(), s.relief_presets_unread.clone());
    let e = s.run("raster.saveReliefPreset", &json!({"save": "glowing"})).unwrap_err();
    assert!(e.contains("\"Glowing\"") && e.contains("glow") && e.contains("flats.mode") && e.contains("another name"), "{e}");
    assert_eq!((s.relief_presets.clone(), s.relief_presets_unread.clone()), before);
    // Nor one holding a known setting with a value of a kind this version can't read: a
    // `balanced` that isn't true or false is kept, a plain one replaced.
    s.relief_presets.remove("Glowing");
    s.relief_presets.insert("Auto".into(), json!({"balanced": "auto"}));
    let before = (s.relief_presets.clone(), s.relief_presets_unread.clone());
    let e = s.run("raster.saveReliefPreset", &json!({"save": "Auto"})).unwrap_err();
    assert!(e.contains("\"Auto\"") && e.contains("balanced") && e.contains("another name"), "{e}");
    assert_eq!((s.relief_presets.clone(), s.relief_presets_unread.clone()), before);
    s.relief_presets.insert("Auto".into(), json!({"balanced": true}));
    s.run("raster.saveReliefPreset", &json!({"save": "Auto"})).unwrap();
    s.relief_presets.remove("Auto");
    // Within `rock` and `flats` too: a known key of another kind than its default is kept.
    s.relief_presets.insert("Rocky".into(), json!({"rock": {"from": "30deg", "to": 60}}));
    let before = (s.relief_presets.clone(), s.relief_presets_unread.clone());
    let e = s.run("raster.saveReliefPreset", &json!({"save": "Rocky"})).unwrap_err();
    assert!(e.contains("\"Rocky\"") && e.contains("rock.from") && !e.contains("rock.to") && e.contains("another name"), "{e}");
    assert_eq!((s.relief_presets.clone(), s.relief_presets_unread.clone()), before);
    s.relief_presets.insert("Rocky".into(), json!({"rock": {"from": 30, "to": 60, "color": "#806040"}}));
    s.run("raster.saveReliefPreset", &json!({"save": "Rocky"})).unwrap();
    s.relief_presets.remove("Rocky");
    // Saving over one's own kept preset works though an entry passed over has its name too; that
    // entry stays as it was, and the replacement is said, not only answered.
    s.relief_presets.insert("Mine".into(), json!({"altitude": 1}));
    s.relief_presets_unread.insert("mine".into(), json!({"glow": 2}));
    s.relief_presets.remove("p5");
    let mark = s.notices.len();
    s.run("raster.saveReliefPreset", &json!({"save": "Mine"})).unwrap();
    assert_eq!(s.relief_presets_unread.get("mine"), Some(&json!({"glow": 2})));
    assert!(s.relief_presets.get("Mine").is_some_and(|v| v.get("altitude") != Some(&json!(1))), "replaced with the layer's light");
    assert!(s.notices[mark..].iter().any(|n| n.text.contains("is replaced")), "{:?}", &s.notices[mark..]);
    // Two names differing in case: the one kept sorts first. Saving under another spelling keeps
    // the kept one's, so the light saved now is the one a restart reads, not the old variant.
    let mut t = with_raster();
    t.run("raster.symbology", &json!({"type": "shadedRelief", "altitude": 33})).unwrap();
    let (kept, passed) = rustgis_engine::cmd::relief_presets::read_saved(r#"{"MINE": {"altitude": 1}, "Mine": {"altitude": 2}}"#).unwrap();
    assert!(kept.contains_key("MINE") && passed.contains_key("Mine"));
    (t.relief_presets, t.relief_presets_unread) = (kept, passed);
    let mark = t.notices.len();
    t.run("raster.saveReliefPreset", &json!({"save": "mine"})).unwrap();
    assert!(t.notices[mark..].iter().any(|n| n.text.contains("keeps that name")), "{:?}", &t.notices[mark..]);
    let (again, unread) = rustgis_engine::cmd::relief_presets::read_saved(&rustgis_engine::cmd::relief_presets::to_saved(&t)).unwrap();
    assert_eq!(again.get("MINE").and_then(|v| v.get("altitude")), Some(&json!(33.0)), "the light saved now is read back");
    assert_eq!(unread.get("Mine"), Some(&json!({"altitude": 2})), "the old variant stays as it was");
}

/// A light that isn't a number in a preset is refused by name, not left to the layer's value; a
/// script read ahead applies a preset saved here (#3150).
#[test]
fn relief_presets_refuse_lights_that_arent_numbers_and_reach_scripts() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut s = with_raster();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.7})).unwrap();
    for key in ["shadow", "sky", "fill", "azimuth"] {
        for junk in ["dark", "NaN", "inf", "-inf"] {
            let e = s.run("raster.reliefPreset", &json!({"preset": "x", "settings": { key: junk }})).unwrap_err();
            assert!(e.contains(&format!("\"{key}\"")) && e.contains("must be a number"), "{key} {junk}: {e}");
        }
    }
    for (key, out) in
        [("altitude", json!(120)), ("shadow", json!(1.5)), ("sky", json!(-0.1)), ("zFactor", json!(0)), ("ambient", json!("2"))]
    {
        let e = s.run("raster.reliefPreset", &json!({"preset": "x", "settings": { key: out }})).unwrap_err();
        assert!(e.contains(&format!("\"{key}\" must be from")), "{key}: {e}");
    }
    for junk in [json!(2), json!([true]), json!({"on": true}), json!("yes")] {
        let e = s.run("raster.reliefPreset", &json!({"preset": "x", "settings": {"balanced": junk}})).unwrap_err();
        assert!(e.contains("\"balanced\"") && e.contains("true or false"), "{junk}: {e}");
    }
    // Rock's angles out of 0 to 90 are refused by name, the layer left as it was.
    let before = s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone());
    for rock in [json!({"from": -10, "to": 40}), json!({"from": 10, "to": 120})] {
        let e = s.run("raster.reliefPreset", &json!({"preset": "x", "settings": {"rock": rock}})).unwrap_err();
        assert!(e.contains("\"rock.") && e.contains("from 0 to 90"), "{rock}: {e}");
        assert_eq!(s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| r.style.renderer.clone()), before);
    }
    s.run("raster.reliefPreset", &json!({"preset": "x", "settings": {"rock": {"from": 10, "to": 40}}})).unwrap();
    let rock = s.map().layers.iter().find_map(|l| l.raster.as_ref()).and_then(|r| match &r.style.renderer {
        rustgis_map::RasterRenderer::ShadedRelief { rock, .. } => rock.as_ref().map(|k| (k.from, k.to)),
        _ => None,
    });
    assert_eq!(rock, Some((10.0, 40.0)));
    s.run("raster.reliefPreset", &json!({"preset": "x", "settings": {"shadow": "0.4"}})).unwrap();
    s.relief_presets.insert("Mine".into(), json!({"altitude": 12}));
    let p = json!({"script": "raster.reliefPreset {\"preset\": \"Mine\"}"});
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::stoppable()).unwrap();
    read_land(&mut s, read).unwrap();
    let altitude = s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| match r.style.renderer {
        rustgis_map::RasterRenderer::ShadedRelief { altitude, .. } => altitude,
        _ => 0.0,
    });
    // raster.reliefPreset runs on the live session: a copy stops before it, and
    // the line runs on this session, which holds the presets, as the script lands.
    assert_eq!(altitude, Some(12.0), "the saved preset is applied when the script's line runs");
}

/// Shaded Relief's aerial perspective (#3141) is set, kept when left out, refused by name outside 0
/// to 1 (never brought into it), saved only when set, and back when the project is opened again;
/// null or 0 is none again, which saves nothing new.
#[test]
fn shaded_relief_keeps_its_aerial_perspective() {
    let mut s = with_raster();
    let aerial = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { aerial, .. }) => *aerial,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.8})).unwrap();
    assert_eq!(aerial(&s), 0.0);
    assert!(!saved(&mut s).contains("\"aerial\":"), "none saves nothing new");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "aerial": 0.6})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(aerial(&s), 0.6, "left out, kept");
    for refused in [json!(-0.1), json!(1.5), json!("haze"), json!(true)] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "aerial": refused})).unwrap_err();
        assert!(e.contains("\"aerial\"") && e.contains("0 to 1"), "{refused}: {e}");
        assert_eq!(aerial(&s), 0.6, "{refused}: refused, nothing changed");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "aerial": 1})).unwrap();
    assert_eq!(aerial(&s), 1.0);
    let text = saved(&mut s);
    assert!(text.contains("\"aerial\":1.0") && text.contains("shaded-relief-aerial"), "saved, and required by name");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-aerial-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("aerial.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(aerial(&t), 1.0, "back when opened");
    for none in [json!(null), json!(0)] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "aerial": 0.3})).unwrap();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "aerial": none})).unwrap();
        assert_eq!(aerial(&s), 0.0, "{none}: none");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "aerial": 0.3})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(aerial(&s), 0.0, "undone");
    assert!(!saved(&mut s).contains("\"aerial\":"), "none saves nothing new");
    // The fixture reads back as saved, requiring what it sets by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_aerial.rgis")).unwrap();
    assert_eq!(aerial(&new_session(fixture.clone())), 0.6);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-aerial"]));
}

/// Shaded Relief's texture (#3146) is set, kept when left out, refused by name outside 0 to 1
/// (never brought into it), saved only when set and required by name, back when the project is
/// opened again, none again with null or 0, and undone; the fixture reads back as saved.
#[test]
fn shaded_relief_keeps_its_texture() {
    let mut s = with_raster();
    let texture = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { texture, .. }) => *texture,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.8})).unwrap();
    assert_eq!(texture(&s), 0.0);
    assert!(!saved(&mut s).contains("\"texture\":"), "none saves nothing new");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": 0.65})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(texture(&s), 0.65, "left out, kept");
    for refused in [json!(-0.1), json!(1.5), json!("ridges"), json!(true)] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": refused})).unwrap_err();
        assert!(e.ends_with("\"texture\" must be a number from 0 to 1, or null for none"), "{refused}: {e}");
        assert_eq!(texture(&s), 0.65, "{refused}: refused, nothing changed");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": "1"})).unwrap();
    assert_eq!(texture(&s), 1.0, "a numeric string is its number");
    let text = saved(&mut s);
    assert!(text.contains("\"texture\":1.0") && text.contains("shaded-relief-texture"), "saved, and required by name");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-texture-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("texture.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(texture(&t), 1.0, "back when opened");
    for none in [json!(null), json!(0)] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": 0.3})).unwrap();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": none})).unwrap();
        assert_eq!(texture(&s), 0.0, "{none}: none");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": 0.3})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(texture(&s), 0.0, "undone");
    assert!(!saved(&mut s).contains("\"texture\":"), "none saves nothing new");
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_texture.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-texture"]));
    assert_eq!(texture(&new_session(fixture)), 0.65);
}

/// Turning a texture on says how many cells of the band have no value and what the texture makes
/// of them, once (not at each change of its strength); a model without holes says nothing.
#[test]
fn a_texture_says_the_cells_it_takes_as_level_ground() {
    let said = |holes: &[usize], steps: &[Value]| {
        let mut s = new_session(Project::default());
        s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_tiff_b64(holes)})).unwrap();
        s.notices.clear();
        for p in steps {
            s.run("raster.symbology", p).unwrap();
        }
        s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("texture")).collect::<Vec<_>>()
    };
    let on =
        [json!({"type": "shadedRelief"}), json!({"type": "shadedRelief", "texture": 0.6}), json!({"type": "shadedRelief", "texture": 0.8})];
    assert_eq!(
        said(&[3, 4, 17], &on),
        [
            "'dem' has 3 cell(s) with no value: its texture takes them at the model's mean height, as level ground, so the texture beside them is of that ground, and they get none"
        ]
    );
    assert!(said(&[], &on).is_empty(), "no holes, nothing said");
    assert!(said(&[3], &on[..1]).is_empty(), "no texture, nothing said");
    // A grey band an alpha band makes see-through: its statistics leave out the 5 see-through
    // cells as well as its 3 holes, but only the holes are said, counted as the texture finds them.
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let gt = GeoTransform { origin_x: 600_000.0, origin_y: 7_750_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let grey = (0..30).map(|i| if (10..13).contains(&i) { -9999.0 } else { 100.0 + (i % 6) as f32 * 12.0 }).collect();
    let alpha = (0..30).map(|i| if i < 5 { 0.0 } else { 255.0 }).collect();
    let r = Raster::new("dem", 6, 5, vec![grey, alpha], gt, Crs::from_epsg(32723).unwrap(), Some(-9999.0), ColorHint::GrayAlpha, "Float32")
        .unwrap();
    assert_eq!(r.bands.first().map(|b| b.stats.count), Some(22), "both left out of its statistics");
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("dem".to_string(), rustgis_map::raster::RasterLayer::from_path(r, "dem.tif"));
    s.notices.clear();
    for p in &on {
        let mut p = p.clone();
        p["layer"] = json!("dem");
        s.run("raster.symbology", &p).unwrap();
    }
    let said: Vec<_> = s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("cell(s) with no value")).collect();
    assert_eq!(
        said,
        [
            "'dem' has 3 cell(s) with no value: its texture takes them at the model's mean height, as level ground, so the texture beside them is of that ground, and they get none"
        ]
    );
    // Its holes see-through too, as a warp that adds an alpha band leaves them: holes all the same,
    // as the texture takes them at the mean height whatever the alpha band says.
    let grey = (0..30).map(|i| if (10..13).contains(&i) { -9999.0 } else { 100.0 + (i % 6) as f32 * 12.0 }).collect();
    let alpha = (0..30).map(|i| if (10..13).contains(&i) { 0.0 } else { 255.0 }).collect();
    let r = Raster::new("dem", 6, 5, vec![grey, alpha], gt, Crs::from_epsg(32723).unwrap(), Some(-9999.0), ColorHint::GrayAlpha, "Float32")
        .unwrap();
    let mut s = new_session(Project::default());
    s.map_mut().add_raster("dem".to_string(), rustgis_map::raster::RasterLayer::from_path(r, "dem.tif"));
    s.notices.clear();
    for p in &on {
        let mut p = p.clone();
        p["layer"] = json!("dem");
        s.run("raster.symbology", &p).unwrap();
    }
    let holes: Vec<_> = s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("cell(s) with no value")).collect();
    assert_eq!(holes, said, "the same three, see-through or not");
}

/// A project opened with a texture already on says its holes, as turning the texture on did: one
/// layer's in its own words, several layers' in one notice naming the first five with their counts; a model
/// without holes says nothing.
#[test]
fn a_project_opened_with_a_texture_says_its_holes() {
    let reopened = |models: &[&[usize]]| {
        let mut s = new_session(Project::default());
        for (i, holes) in models.iter().enumerate() {
            let name = format!("dem{}.tif", if i == 0 { String::new() } else { (i + 1).to_string() });
            s.run("layer.addDataBytes", &json!({"fileName": name, "data": dem_tiff_b64(holes)})).unwrap();
            s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": 0.6})).unwrap();
        }
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-relief-holes-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relief.rgis");
        s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
        let mut t = new_session(Project::default());
        t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        t.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("with no value")).collect::<Vec<_>>()
    };
    assert_eq!(
        reopened(&[&[3, 4, 17]]),
        [
            "'dem' has 3 cell(s) with no value: its texture takes them at the model's mean height, as level ground, so the texture beside them is of that ground, and they get none"
        ]
    );
    assert_eq!(
        reopened(&[&[3, 4, 17], &[0, 1, 2, 3, 4]]),
        [
            "2 Shaded Reliefs' textures take their cells with no value at the model's mean height, as level ground: 'dem2' (5 cells), 'dem' (3 cells)"
        ],
        "one notice for both, in the layers' order, top first"
    );
    let seven: Vec<Vec<usize>> = (1..=7).map(|n| (0..n).collect()).collect();
    assert_eq!(
        reopened(&seven.iter().map(Vec::as_slice).collect::<Vec<_>>()),
        [
            "7 Shaded Reliefs' textures take their cells with no value at the model's mean height, as level ground: 'dem7' (7 cells), 'dem6' (6 cells), 'dem5' (5 cells), 'dem4' (4 cells), 'dem3' (3 cells) and 2 more"
        ],
        "the first five named, the rest counted"
    );
    assert!(reopened(&[&[]]).is_empty(), "no holes, nothing said");
}

/// A project whose textured model is downloaded whole after it opens (an S3 or login-wrapped
/// address, not read in place) says its holes when the pixels land, once, in one notice; a layer
/// read as the project opens is said then and not again; a layer removed, or a project replaced,
/// before its pixels land says nothing, and one given back by a command that fails still says them.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_texture_downloaded_after_the_project_opens_says_its_holes_when_it_lands() {
    if isolate_process_test("raster_relief::a_texture_downloaded_after_the_project_opens_says_its_holes_when_it_lands") {
        return;
    }
    use base64::Engine;
    use rustgis_data::source::remote;
    let bytes = |holes: &[usize]| base64::engine::general_purpose::STANDARD.decode(dem_tiff_b64(holes)).unwrap();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-landed-holes-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("dem.tif"), bytes(&[3, 4, 17])).unwrap();
    std::fs::write(dir.join("dem2.tif"), bytes(&[0, 1, 2, 3, 4])).unwrap();
    let mut s = new_session(Project::default());
    // Session construction installs the native fetcher; replace it only after that setup.
    let served = bytes(&[0, 1, 2, 3, 4]);
    remote::set_fetcher(move |url, want, done| {
        if url.ends_with("holes-bucket/dem2.tif") && matches!(want, remote::Want::Whole) {
            done(Ok(served.clone()));
        } else {
            done(Err(remote::Failed::Other("not served here".into())));
        }
    });
    for name in ["dem.tif", "dem2.tif"] {
        s.run("layer.addData", &json!({"path": dir.join(name).display().to_string()})).unwrap();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "texture": 0.6})).unwrap();
    }
    let local = dir.join("local.rgis");
    s.run("project.saveAs", &json!({"path": local.display().to_string()})).unwrap();
    let mut project: Value = serde_json::from_str(&std::fs::read_to_string(&local).unwrap()).unwrap();
    let layers = project["maps"][0]["layers"].as_array_mut().unwrap();
    let remote_layer = layers.iter_mut().find(|l| l["name"] == "dem2").unwrap();
    remote_layer["raster"]["path"] = json!("s3://holes-bucket/dem2.tif");
    let downloaded = dir.join("downloaded.rgis");
    std::fs::write(&downloaded, project.to_string()).unwrap();
    let holes = |s: &mut Session| {
        let said = s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("with no value")).collect::<Vec<_>>();
        s.notices.clear();
        said
    };
    let land = |s: &mut Session| {
        s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
        s.notice_landed_rasters();
    };
    let said_of = |layer: &str, n: usize| {
        format!(
            "'{layer}' has {n} cell(s) with no value: its texture takes them at the model's mean height, as level ground, so the texture beside them is of that ground, and they get none"
        )
    };
    let open = |path: &std::path::Path| {
        let mut t = new_session(Project::default());
        t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
        t
    };

    let mut t = open(&downloaded);
    assert_eq!(holes(&mut t), [said_of("dem", 3)], "the layer read as it opens, said then");
    land(&mut t);
    let landed = t.map().layers.iter().find(|l| l.name == "dem2").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.data.is_some());
    assert!(landed, "the download landed");
    assert_eq!(holes(&mut t), [said_of("dem2", 5)], "the downloaded layer, said as it lands");
    land(&mut t);
    assert!(holes(&mut t).is_empty(), "said once");

    let mut t = open(&downloaded);
    holes(&mut t);
    let id = t.map().layers.iter().find(|l| l.name == "dem2").map(|l| l.id).unwrap();
    t.run("layer.remove", &json!({"layer": id})).unwrap();
    land(&mut t);
    assert!(holes(&mut t).is_empty(), "a layer removed before it lands says nothing");

    let mut t = open(&downloaded);
    holes(&mut t);
    t.run("project.open", &json!({"path": local.display().to_string()})).unwrap();
    assert_eq!(holes(&mut t).len(), 1, "the project replacing it says its own layers' holes as it opens");
    land(&mut t);
    assert!(holes(&mut t).is_empty(), "a project replaced before its layer lands says nothing of it");

    // A script that opens another project and then fails gives this one back, still downloading.
    let mut t = open(&downloaded);
    holes(&mut t);
    let script =
        format!("project.open {}\nlayer.remove {}", json!({"path": local.display().to_string()}), json!({"layer": "No such layer"}));
    assert!(t.run("script.run", &json!({"script": script})).is_err());
    holes(&mut t);
    land(&mut t);
    assert_eq!(holes(&mut t), [said_of("dem2", 5)], "a project given back says its layer's holes as it lands");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Drains notices from an isolated session created by the caller.
/// Takes the notices of Shaded Reliefs drawn from values outside a land elevation said since they
/// were last taken.
fn out_of_range_notices(s: &mut Session) -> Vec<String> {
    let said = s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("values outside")).collect();
    s.notices.clear();
    said
}

/// A Shaded Relief that arrives with an opened project or an imported map, drawn from values
/// outside a land elevation, says them as `raster.symbology` does when the relief is applied: one
/// layer's in its own words, several layers' in one notice with how many, the first five named
/// with their values. Reliefs within it say nothing (#3837).
#[test]
fn a_relief_arriving_with_values_outside_a_land_elevation_says_them() {
    let advice = "Depths, as in a bathymetry, are real and drawn as they are; a no-data the file doesn't declare, such as -32768, is drawn as cliffs. Check DEM (checkDem) finds where the values are, and raster.mask hides those that aren't terrain";
    let arrived = |corners: &[f32]| {
        let mut s = new_session(Project::default());
        for (i, corner) in corners.iter().enumerate() {
            let name = format!("dem{}.tif", if i == 0 { String::new() } else { (i + 1).to_string() });
            s.run("layer.addDataBytes", &json!({"fileName": name, "data": odd_dem_tiff_b64(*corner)})).unwrap();
            s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
        }
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("rustgis-relief-odd-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("relief.rgis");
        s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
        let mut opened = new_session(Project::default());
        opened.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
        let mut imported = new_session(Project::default());
        out_of_range_notices(&mut imported);
        imported.run("map.import", &json!({"path": path.display().to_string()})).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let (opened, imported) = (out_of_range_notices(&mut opened), out_of_range_notices(&mut imported));
        assert_eq!(opened, imported, "the same on opening and importing");
        opened
    };
    assert_eq!(arrived(&[-32768.0]), [format!("'dem' holds values outside -500 to 9000 (as low as -32768). {advice}")]);
    assert_eq!(
        arrived(&[-32768.0, 65535.0]),
        [format!("2 Shaded Reliefs hold values outside -500 to 9000: 'dem2' (as high as 65535), 'dem' (as low as -32768). {advice}")],
        "one notice for both, in the layers' order, top first"
    );
    assert_eq!(
        arrived(&[-10900.0, -10901.0, -10902.0, -10903.0, -10904.0, -10905.0, 818.0]),
        [format!(
            "6 Shaded Reliefs hold values outside -500 to 9000: 'dem6' (as low as -10905), 'dem5' (as low as -10904), 'dem4' (as low as -10903), 'dem3' (as low as -10902), 'dem2' (as low as -10901) and 1 more. {advice}"
        )],
        "the first five named, the rest counted, the one within left out"
    );
    assert!(arrived(&[818.0]).is_empty(), "within a land elevation, nothing said");
}

/// Shaded Relief's terrain type (#3142) is set, kept when left out, refused by name outside −1 to 1
/// (never brought into it), saved only when set, and back when the project is opened again; null
/// or 0 lights as before again, which saves nothing new.
#[test]
fn shaded_relief_keeps_its_terrain_type() {
    let mut s = with_raster();
    let terrain = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { terrain_type, .. }) => *terrain_type,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.8})).unwrap();
    assert_eq!(terrain(&s), 0.0);
    assert!(!saved(&mut s).contains("\"terrain_type\":"), "none saves nothing new");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "terrain": -0.6})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(terrain(&s), -0.6, "left out, kept");
    for refused in [json!(-1.5), json!(1.01), json!("hills"), json!(true)] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "terrain": refused})).unwrap_err();
        assert!(e.contains("\"terrain\"") && e.contains("-1 to 1"), "{refused}: {e}");
        assert_eq!(terrain(&s), -0.6, "{refused}: refused, nothing changed");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "terrain": "1"})).unwrap();
    assert_eq!(terrain(&s), 1.0, "a numeric string is its number");
    let text = saved(&mut s);
    assert!(text.contains("\"terrain_type\":1.0") && text.contains("shaded-relief-terrain-type"), "saved, and required by name");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-terrain-type-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("terrain.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(terrain(&t), 1.0, "back when opened");
    for none in [json!(null), json!(0)] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "terrain": 0.3})).unwrap();
        s.run("raster.symbology", &json!({"type": "shadedRelief", "terrain": none})).unwrap();
        assert_eq!(terrain(&s), 0.0, "{none}: none");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "terrain": 0.3})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(terrain(&s), 0.0, "undone");
    assert!(!saved(&mut s).contains("\"terrain_type\":"), "none saves nothing new");
    // The fixture reads back as saved, requiring what it sets by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_terrain_type.rgis")).unwrap();
    assert_eq!(terrain(&new_session(fixture.clone())), 0.6);
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-terrain-type"]));
}

/// Shaded Relief's detail on flat ground (#3143) is set, an object's missing keys from the current
/// one or the defaults (1 and 6), kept when left out, refused by name outside its ranges (nothing
/// changed), saved only when set, and back when the project is opened again; an amount of 0,
/// false or null is none again, which saves nothing new.
#[test]
fn shaded_relief_keeps_its_flat_ground_detail() {
    use rustgis_map::raster::Flats;
    let mut s = with_raster();
    let flats = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { flats, .. }) => *flats,
        other => panic!("{other:?}"),
    };
    let saved = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    let relief = |s: &mut Session, flats: Value| s.run("raster.symbology", &json!({"type": "shadedRelief", "flats": flats}));
    s.run("raster.symbology", &json!({"type": "shadedRelief", "shadow": 0.8})).unwrap();
    assert_eq!(flats(&s), None);
    assert!(!saved(&mut s).contains("\"flats\":"), "none saves nothing new");
    relief(&mut s, json!({})).unwrap();
    assert_eq!(flats(&s), Some(Flats::DEFAULT), "the defaults");
    relief(&mut s, json!({"size": "9"})).unwrap();
    relief(&mut s, json!({"amount": 0.4})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    assert_eq!(flats(&s), Some(Flats { amount: 0.4, size: 9 }), "missing keys and left out, kept");
    let refused = [json!({"amount": -0.1}), json!({"amount": "flat"}), json!({"size": 0}), json!({"size": 33}), json!({"size": 2.5})];
    for refused in refused.into_iter().chain([json!({"amount": 1.5}), json!(0.5), json!(true)]) {
        let e = relief(&mut s, refused.clone()).unwrap_err();
        assert!(e.contains("\"flats\"") && e.contains("0 to 1") && e.contains("1 to 32"), "{refused}: {e}");
        assert_eq!(flats(&s), Some(Flats { amount: 0.4, size: 9 }), "{refused}: refused, nothing changed");
    }
    let text = saved(&mut s);
    assert!(text.contains(r#""flats":{"amount":0.4,"size":9}"#) && text.contains("shaded-relief-flats"), "saved, and required by name");
    let reopened = Project::from_json(&text).unwrap();
    assert_eq!(flats(&new_session(reopened)), Some(Flats { amount: 0.4, size: 9 }), "back when opened");
    for none in [json!({"amount": 0}), json!(false), json!(null)] {
        relief(&mut s, json!({"amount": 0.3})).unwrap();
        relief(&mut s, none.clone()).unwrap();
        assert_eq!(flats(&s), None, "{none}: none");
    }
    relief(&mut s, json!({"amount": 0.3})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(flats(&s), None, "undone");
    assert!(!saved(&mut s).contains("\"flats\":"), "none saves nothing new");
    // The fixture reads back as saved, requiring what it sets by name.
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_flats.rgis")).unwrap();
    assert_eq!(flats(&new_session(fixture.clone())), Some(Flats::DEFAULT));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-flats"]));
}

/// A Shaded Relief's generalisation (#3145) reads back from a project, required by name; a new
/// relief has none. Its `"generalize"` sets it in metres (a numeric string is its number), is kept
/// when left out, goes back to none with null or 0, is undone, and is refused by name outside 0 to
/// the widest; one set is saved.
#[test]
fn shaded_relief_keeps_its_generalisation() {
    let generalize = |s: &Session| match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { generalize, .. }) => *generalize,
        other => panic!("{other:?}"),
    };
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/shaded_relief_generalize.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["shaded-relief-generalize"]));
    assert_eq!(generalize(&new_session(fixture)), 90.0);
    let mut s = with_raster();
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!(generalize(&s), 0.0, "none by default");
    s.run("raster.symbology", &json!({"type": "shadedRelief", "generalize": 120})).unwrap();
    assert_eq!(generalize(&s), 120.0);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200, "shadow": 0.5})).unwrap();
    assert_eq!(generalize(&s), 120.0, "kept");
    let widest = rustgis_map::raster::GENERALIZE_MAX;
    for bad in [json!(-1), json!(widest + 1.0), json!("wide"), json!(true)] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "generalize": bad})).unwrap_err();
        assert!(e.to_string().contains("\"generalize\""), "{bad}: {e}");
        assert_eq!(generalize(&s), 120.0, "{bad}: refused, not changed");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "generalize": "60"})).unwrap();
    assert_eq!(generalize(&s), 60.0, "a numeric string");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(generalize(&s), 120.0, "undone");
    for none in [json!(null), json!(0)] {
        s.run("raster.symbology", &json!({"type": "shadedRelief", "generalize": none})).unwrap();
        assert_eq!(generalize(&s), 0.0, "{none}: none");
        s.run("raster.symbology", &json!({"type": "shadedRelief", "generalize": widest})).unwrap();
        assert_eq!(generalize(&s), widest);
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "generalize": 120})).unwrap();
    let text = s.project.saved_text(None).unwrap().0;
    assert!(text.contains(r#""generalize":120.0"#) && text.contains("shaded-relief-generalize"), "{text}");
}

/// Shaded Relief's rock on steep slopes (#1913): an object turns it on, its missing keys from the
/// current rock or the defaults; kept when left out; `false` removes it; a `from` not below `to`
/// or a bad colour is refused; saved with the project only when set.
#[test]
fn shaded_relief_keeps_its_rock_on_steep_slopes() {
    use rustgis_map::raster::Rock;
    let mut s = with_raster();
    let rock = |s: &Session| match s.map().layers.first().and_then(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
        Some(rustgis_map::RasterRenderer::ShadedRelief { rock, .. }) => *rock,
        other => panic!("{other:?}"),
    };
    let rocks_saved = |s: &mut Session| s.project.saved_text(None).unwrap().0.matches("\"rock\"").count();
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    assert_eq!(rock(&s), None, "off by default");
    let before = rocks_saved(&mut s);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "rock": {}})).unwrap();
    assert_eq!(rock(&s), Some(Rock::DEFAULT));
    s.run("raster.symbology", &json!({"type": "shadedRelief", "rock": {"to": 50, "color": "#806040"}})).unwrap();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "azimuth": 200})).unwrap();
    let want = Rock { from: 25.0, to: 50.0, color: rustgis_map::Rgba::rgb(0x80, 0x60, 0x40) };
    assert_eq!(rock(&s), Some(want), "left out, kept; its missing keys too");
    assert_eq!(rocks_saved(&mut s), before + 1, "saved when set");
    for bad in
        [json!({"from": 40, "to": 30}), json!({"from": 30, "to": 30}), json!({"color": "rock"}), json!({"color": "#B2ACA480"}), json!(3)]
    {
        assert!(s.run("raster.symbology", &json!({"type": "shadedRelief", "rock": bad})).is_err(), "{bad}");
        assert_eq!(rock(&s), Some(want), "{bad}: refused, the rock kept");
    }
    // Angles out of 0 to 90 are refused by name, not clamped without a word.
    for bad in [json!({"from": -10, "to": 50}), json!({"from": 25, "to": 120})] {
        let e = s.run("raster.symbology", &json!({"type": "shadedRelief", "rock": bad})).unwrap_err();
        assert!(e.contains("rock's") && e.contains("0 to 90 degrees"), "{bad}: {e}");
        assert!(s.run("raster.symbology", &json!({"type": "shadedRelief", "rock": bad})).is_err(), "{bad}");
        assert_eq!(rock(&s), Some(want), "{bad}: refused, the rock kept");
    }
    s.run("raster.symbology", &json!({"type": "shadedRelief", "rock": false})).unwrap();
    assert_eq!(rock(&s), None);
    assert_eq!(rocks_saved(&mut s), before, "not saved once removed");
}

/// A generalised relief (#3145) read in place smooths the cells past the part in view too: a
/// small view's pixels are the middle of a view twice as large, with no step at its edges.
#[test]
fn a_generalised_relief_read_in_place_has_no_step_at_the_views_edges() {
    let (base, _) = serve_ranges(rustgis_data::raster::cog::example(2048, 256));
    let mut s = new_session(Project::default());
    s.run("layer.addUrl", &json!({"url": format!("{base}/scene.tif")})).unwrap();
    s.map_mut().camera.center = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(10.5, 45.5));
    s.map_mut().camera.res = 25.0;
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    let tif = std::env::temp_dir().join(format!("rustgis-generalize-in-place-{}.tif", std::process::id()));
    let drawn = |s: &mut Session, side: u32| {
        s.view_size = (f64::from(side), f64::from(side));
        s.run("share.exportMap", &json!({"path": tif.to_string_lossy(), "width": side, "height": side})).unwrap();
        rustgis_data::raster::geotiff::read(std::io::Cursor::new(std::fs::read(&tif).unwrap()), "view").unwrap()
    };
    let mut views = Vec::new();
    for metres in [0.0, 150.0] {
        if let Some(rustgis_map::RasterRenderer::ShadedRelief { generalize, .. }) =
            s.map_mut().layers.iter_mut().find_map(|l| l.raster.as_mut()).map(|r| &mut r.style.renderer)
        {
            *generalize = metres;
        }
        let (small, large) = (drawn(&mut s, 64), drawn(&mut s, 128));
        let at = |b: usize, x: usize, y: usize, r: &rustgis_data::raster::Raster| r.bands[b].data[y * r.width as usize + x];
        let differ =
            (0..3 * 64 * 64).filter(|i| at(i / 4096, i % 64, i / 64 % 64, &small) != at(i / 4096, i % 64 + 32, i / 64 % 64 + 32, &large));
        assert_eq!(differ.count(), 0, "{metres} m: pixels of the small view drawn otherwise");
        views.push(small);
    }
    assert_ne!(views[0].bands[0].data, views[1].bands[0].data, "generalised");
    let _ = std::fs::remove_file(&tif);
}

/// A relief's colours taken by another way of coloring it are a loss with its code, so `--strict`,
/// Python and MCP see it (#3997): tones over a ramp, a ramp or a light color over tones, a color
/// scheme over tones, and a preset's tones left out on a ramped layer. A ramp that `"grey": true`
/// discards takes nothing, so it says nothing.
#[test]
fn a_relief_color_taken_by_another_is_a_loss_with_its_code() {
    use rustgis_data::loss::LossCode::DroppedReliefColor;
    let mut s = with_raster();
    let relief = |s: &mut Session, extra: serde_json::Value| {
        let mut p = json!({"type": "shadedRelief"});
        if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        s.run("raster.symbology", &p)
    };
    let coded = |s: &Session, mark: usize| s.notices[mark..].iter().filter(|n| n.loss() == Some(DroppedReliefColor)).count();
    let tones = json!({"tones": {"flat": "#CCCCCC"}});
    // Tones over the layer's ramp.
    relief(&mut s, json!({})).unwrap();
    let mark = s.notices.len();
    relief(&mut s, tones.clone()).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    // Tones over a grey relief's colored light (cleared in the same request).
    relief(&mut s, json!({"grey": true, "tones": null, "sunColor": "#FFFBF3"})).unwrap();
    let mark = s.notices.len();
    relief(&mut s, json!({"grey": true, "sunColor": null, "shadowColor": null, "tones": {"flat": "#CCCCCC"}})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    assert!(s.notices[mark..].iter().any(|n| n.text.contains("colored light was replaced by tones")), "{:?}", &s.notices[mark..]);
    // Tones over a relief with both a ramp and a colored light: one notice naming both.
    relief(&mut s, json!({"ramp": "Terrain", "tones": null, "sunColor": "#FFFBF3"})).unwrap();
    let mark = s.notices.len();
    relief(&mut s, json!({"grey": true, "sunColor": null, "shadowColor": null, "tones": {"flat": "#CCCCCC"}})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    assert!(
        s.notices[mark..].iter().any(|n| n.text.contains("color ramp and colored light were replaced by tones")),
        "{:?}",
        &s.notices[mark..]
    );
    // Clean cases: clearing colored light without tones, and turning tones on from a plain grey relief.
    relief(&mut s, json!({"grey": true, "tones": null, "sunColor": "#FFFBF3"})).unwrap();
    let mark = s.notices.len();
    relief(&mut s, json!({"grey": true, "sunColor": null, "shadowColor": null})).unwrap();
    assert_eq!(coded(&s, mark), 0, "{:?}", &s.notices[mark..]);
    let mark = s.notices.len();
    relief(&mut s, json!({"grey": true, "tones": {"flat": "#CCCCCC"}})).unwrap();
    assert_eq!(coded(&s, mark), 0, "{:?}", &s.notices[mark..]);
    // A ramp, or a light color, given with `"tones": null`.
    let mark = s.notices.len();
    relief(&mut s, json!({"ramp": "Terrain", "tones": null})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    relief(&mut s, tones.clone()).unwrap();
    let mark = s.notices.len();
    relief(&mut s, json!({"sunColor": "#FFFBF3", "tones": null})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    relief(&mut s, json!({"sunColor": null})).unwrap();
    // A ramp that `grey` discards takes no tones, so nothing is lost, and nothing said.
    relief(&mut s, json!({"grey": true, "tones": {"flat": "#CCCCCC"}})).unwrap();
    let mark = s.notices.len();
    relief(&mut s, json!({"tones": null, "ramp": "Terrain", "grey": true})).unwrap();
    assert_eq!(coded(&s, mark), 0, "{:?}", &s.notices[mark..]);
    // A color scheme over tones.
    relief(&mut s, json!({"grey": true, "tones": {"flat": "#CCCCCC"}})).unwrap();
    let mark = s.notices.len();
    s.run("layer.ramp", &json!({"ramp": "Terrain"})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    // A preset's tones left out on a layer with a ramp.
    relief(&mut s, json!({"grey": true, "tones": {"flat": "#CCCCCC"}})).unwrap();
    s.run("raster.saveReliefPreset", &json!({"save": "Dusk"})).unwrap();
    relief(&mut s, json!({"tones": null})).unwrap();
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "Dusk"})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
}

/// Another Symbology type takes a relief's tones with it, and says so with `dropped.relief-color`;
/// a saved preset holding a tone color this version can't read (not an opaque `#RRGGBB`) isn't
/// saved over (#3997).
#[test]
fn leaving_a_toned_relief_says_its_tones_go_and_a_preset_keeps_a_color_it_cant_read() {
    use rustgis_data::loss::LossCode::DroppedReliefColor;
    let mut s = with_raster();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "tones": {"flat": "#CCCCCC"}})).unwrap();
    let mark = s.notices.len();
    s.run("raster.symbology", &json!({"type": "stretch"})).unwrap();
    assert_eq!(s.notices[mark..].iter().filter(|n| n.loss() == Some(DroppedReliefColor)).count(), 1, "{:?}", &s.notices[mark..]);
    // A relief without tones says nothing on leaving.
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    let mark = s.notices.len();
    s.run("raster.symbology", &json!({"type": "stretch"})).unwrap();
    assert_eq!(s.notices[mark..].iter().filter(|n| n.loss() == Some(DroppedReliefColor)).count(), 0, "{:?}", &s.notices[mark..]);
    // A preset is saved from a relief.
    s.run("raster.symbology", &json!({"type": "shadedRelief"})).unwrap();
    for bad in ["blue", "#E8E0D080"] {
        s.relief_presets.insert("Tonal".into(), json!({"tones": {"flat": bad}}));
        let e = s.run("raster.saveReliefPreset", &json!({"save": "Tonal"})).unwrap_err();
        assert!(e.contains("tones.flat"), "{bad}: {e}");
    }
}

/// A relief preset that holds no tones takes the toned layer's, and says so with its code; one with
/// tones of its own replaces them, and a layer without tones is told nothing (#3997).
#[test]
fn a_relief_preset_says_it_took_the_tones_it_holds_none_of() {
    use rustgis_data::loss::LossCode::DroppedReliefColor;
    let mut s = with_raster();
    let coded = |s: &Session, mark: usize| s.notices[mark..].iter().filter(|n| n.loss() == Some(DroppedReliefColor)).count();
    s.run("raster.symbology", &json!({"type": "shadedRelief", "grey": true})).unwrap();
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "classic"})).unwrap();
    assert_eq!(coded(&s, mark), 0, "no tones, nothing to say: {:?}", &s.notices[mark..]);
    s.run("raster.symbology", &json!({"type": "shadedRelief", "tones": {"flat": "#CCCCCC"}})).unwrap();
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "classic"})).unwrap();
    assert_eq!(coded(&s, mark), 1, "{:?}", &s.notices[mark..]);
    // A preset with tones of its own replaces them without a word.
    s.run("raster.symbology", &json!({"type": "shadedRelief", "grey": true, "tones": {"flat": "#CCCCCC"}})).unwrap();
    let mark = s.notices.len();
    s.run("raster.reliefPreset", &json!({"preset": "x", "settings": {"tones": {"flat": "#112233"}}})).unwrap();
    assert_eq!(coded(&s, mark), 0, "{:?}", &s.notices[mark..]);
}
