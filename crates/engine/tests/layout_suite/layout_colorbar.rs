//! A layout colorbar's label size and decimals (#3437).

use super::*;

/// A map layout with a colorbar; the colorbar's element id.
fn barred() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored colorbar `id`, as the project saves it.
fn bar(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Colorbar"].clone()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the colorbar's capability (an open layout requires
/// one of its own).
fn requires_labels(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-colorbar-labels")))
}

/// Runs `command` and expects it refused naming `said`, with nothing changed and no undo step.
fn refused(s: &mut Session, command: &str, params: Value, said: &str) {
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.undo_label();
    let err = s.run(command, &params).expect_err(&params.to_string());
    assert!(err.contains(said), "{params}: {err}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{params}");
    assert_eq!(s.undo_label(), undo, "{params}");
}

#[test]
fn a_colorbar_without_the_new_options_saves_none_of_them() {
    let (mut s, id) = barred();
    s.run("layout.addElement", &json!({"kind": "colorbar", "textSize": 8, "decimals": "auto"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "colorbar", "textSize": null, "decimals": null})).unwrap();
    for e in &s.project.layouts[0].elements {
        let stored = serde_json::to_value(&e.kind).unwrap();
        for key in ["text_size", "decimals"] {
            assert!(stored["Colorbar"].get(key).is_none(), "{key}: {stored}");
        }
    }
    assert!(bar(&s, id).get("ticks").is_some());
    assert!(!requires_labels(&s));
}

#[test]
fn a_text_size_is_kept_within_4_to_100_points_and_null_gives_8_back() {
    let (mut s, id) = barred();
    for size in [4.0, 14.0, 100.0] {
        update(&mut s, id, json!({"textSize": size})).unwrap();
        assert_eq!(bar(&s, id)["text_size"], json!(size));
    }
    update(&mut s, id, json!({"textSize": null})).unwrap();
    assert!(bar(&s, id).get("text_size").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "colorbar", "textSize": 12})).unwrap();
    assert_eq!(bar(&s, out["element"].as_u64().unwrap())["text_size"], json!(12.0));
    for size in [json!(3.9), json!(101), json!(0), json!(-8), json!("big"), json!(true), json!([])] {
        refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "textSize": size}), "textSize is ");
        refused(&mut s, "layout.update", json!({"element": id, "textSize": size}), "textSize is ");
    }
}

#[test]
fn decimals_are_auto_or_0_to_6_and_null_leaves_them() {
    let (mut s, id) = barred();
    for (given, kept) in [(json!(0), 0), (json!(2), 2), (json!("6"), 6), (json!(1.0), 1)] {
        update(&mut s, id, json!({"decimals": given})).unwrap();
        assert_eq!(bar(&s, id)["decimals"], json!(kept), "{given}");
    }
    update(&mut s, id, json!({"decimals": null, "ticks": 3})).unwrap();
    assert_eq!(bar(&s, id)["decimals"], json!(1));
    update(&mut s, id, json!({"decimals": " Auto "})).unwrap();
    assert!(bar(&s, id).get("decimals").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "colorbar", "decimals": 3})).unwrap();
    assert_eq!(bar(&s, out["element"].as_u64().unwrap())["decimals"], json!(3));
    for bad in [json!(7), json!(-1), json!(1.5), json!("x"), json!(true), json!({})] {
        let said = "decimals is \"auto\" or a whole number from 0 to 6";
        refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "decimals": bad}), said);
        refused(&mut s, "layout.update", json!({"element": id, "decimals": bad}), said);
    }
}

#[test]
fn a_file_s_text_size_and_decimals_are_brought_into_range() {
    let (mut s, id) = barred();
    update(&mut s, id, json!({"textSize": 12, "decimals": 2})).unwrap();
    let saved = serde_json::to_value(&s.project).unwrap();
    for (size, decimals, kept_size, kept_decimals) in [
        (json!(1000.0), json!(40), Some(100.0), Some(6)),
        (json!(1.0), json!(-3), Some(4.0), None),
        (json!(12.0), json!("lots"), Some(12.0), None),
        (json!(8.0), json!("auto"), None, None),
    ] {
        let mut document = saved.clone();
        for e in document["layouts"][0]["elements"].as_array_mut().unwrap() {
            if let Some(bar) = e["kind"].get_mut("Colorbar") {
                bar["text_size"] = size.clone();
                bar["decimals"] = decimals.clone();
            }
        }
        let read = Project::from_json(&document.to_string()).unwrap();
        s.project = read;
        assert_eq!(bar(&s, id).get("text_size").and_then(Value::as_f64), kept_size, "{size}");
        assert_eq!(bar(&s, id).get("decimals").and_then(Value::as_u64), kept_decimals, "{decimals}");
    }
}

#[test]
fn undo_redo_duplicate_and_a_reopened_project_keep_the_options() {
    let (mut s, id) = barred();
    let plain = bar(&s, id);
    update(&mut s, id, json!({"textSize": 14, "decimals": 2})).unwrap();
    let set = bar(&s, id);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(bar(&s, id), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(bar(&s, id), set);
    let copy = s.run("layout.duplicateElement", &json!({"element": id})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(bar(&s, copy), set);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(requires_labels(&s), "{saved}");
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&reopened.layouts).unwrap(), saved["layouts"]);
    for id in [id, copy] {
        update(&mut s, id, json!({"textSize": null, "decimals": "auto"})).unwrap();
    }
    assert!(!requires_labels(&s));
}

#[test]
fn a_chart_still_takes_its_options_and_other_elements_take_neither() {
    let (mut s, _) = barred();
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].clone();
    refused(&mut s, "layout.addElement", json!({"kind": "rectangle", "decimals": 2}), "only charts take");
    refused(&mut s, "layout.update", json!({"element": rect, "decimals": 2}), "only charts take");
    refused(&mut s, "layout.addElement", json!({"kind": "rectangle", "textSize": 12}), "bivariate keys take textSize");
    refused(&mut s, "layout.update", json!({"element": rect, "textSize": 12}), "bivariate keys take textSize");
}

/// The sample's Countries drawn by Graduated Colors in five quantile classes (#5197).
fn quantiles(s: &mut Session) {
    let p = json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 5, "method": "quantile"});
    s.run("layer.symbology", &p).unwrap();
}

/// The notices said since `mark` that name classes left out.
fn left_out(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("class")).collect()
}

#[test]
fn a_colorbar_takes_a_graduated_vector_layer_and_refuses_another_renderer_saying_why() {
    let (mut s, id) = barred();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let shows = "a colorbar shows a raster layer's colour scale or the classes of a vector layer drawn by Graduated Colors \
                 without stacked strokes or fills";
    let said = format!("'Countries' is drawn by Unique Values: {shows}");
    refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "layer": "Countries"}), &said);
    refused(&mut s, "layout.update", json!({"element": id, "layer": "Countries"}), &said);
    refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "layer": "Nowhere"}), &format!("no layer 'Nowhere' in World: {shows}"));
    let names = "layer is the name of a raster layer or of a vector layer drawn by Graduated Colors";
    for bad in [json!(true), json!([]), json!({})] {
        refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "layer": bad}), names);
    }
    quantiles(&mut s);
    let plain = bar(&s, id);
    let added = s.run("layout.addElement", &json!({"kind": "colorbar", "layer": "Countries"})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(bar(&s, added)["layer"], json!("Countries"));
    assert_eq!(bar(&s, added)["title"], json!("Countries"));
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    let set = bar(&s, id);
    assert_eq!(set["layer"], json!("Countries"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(bar(&s, id), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(bar(&s, id), set);
    let saved = serde_json::to_value(&s.project).unwrap();
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&reopened.layouts).unwrap(), saved["layouts"]);
    // Set back to none, it follows the top raster again.
    update(&mut s, id, json!({"layer": ""})).unwrap();
    assert_eq!(bar(&s, id)["layer"], Value::Null);
}

/// A Graduated Colors line layer drawn with stacked strokes is refused, saying why: a colorbar
/// doesn't follow a stack's colours (#5197).
#[test]
fn a_colorbar_refuses_a_graduated_layer_drawn_with_stacked_strokes() {
    let (mut s, _) = barred();
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "graduated", "field": "scalerank", "classes": 4})).unwrap();
    s.run("layout.addElement", &json!({"kind": "colorbar", "layer": "Rivers"})).unwrap();
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"width": 3}, {"width": 1}]})).unwrap();
    let said = "'Rivers' is drawn by Graduated Colors with stacked strokes or fills, whose colours a colorbar doesn't follow: \
                a colorbar shows a raster layer's colour scale or the classes of a vector layer drawn by Graduated Colors \
                without stacked strokes or fills";
    refused(&mut s, "layout.addElement", json!({"kind": "colorbar", "layer": "Rivers"}), said);
}

#[test]
fn a_colorbar_of_classes_switched_off_says_which_it_leaves_out() {
    let (mut s, id) = barred();
    quantiles(&mut s);
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    assert_eq!(left_out(&s, mark), Vec::<String>::new());
    let countries = s.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap();
    let rustgis_engine::map::Renderer::Graduated { off, .. } = &mut countries.renderer else { panic!("graduated") };
    off.insert(1);
    let said = "the colorbar leaves out 1 class of 'Countries' switched off, as the map draws none of their features: ";
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "colorbar", "layer": "Countries"})).unwrap();
    let notices = left_out(&s, mark);
    assert!(notices.len() == 1 && notices[0].starts_with(said), "{notices:?}");
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    let notices = left_out(&s, mark);
    assert!(notices.len() == 1 && notices[0].starts_with(said), "{notices:?}");
    // Another change leaves it unsaid.
    let mark = s.notice_mark();
    update(&mut s, id, json!({"ticks": 3})).unwrap();
    assert_eq!(left_out(&s, mark), Vec::<String>::new());
    // Every class off: an empty placeholder, said.
    let countries = s.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap();
    let rustgis_engine::map::Renderer::Graduated { off, .. } = &mut countries.renderer else { panic!("graduated") };
    off.extend(0..5);
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    let all = "the colorbar draws an empty placeholder: every class of 'Countries' is switched off";
    assert_eq!(left_out(&s, mark), vec![all.to_string()]);
}

/// What exporting the page to `name` (a PNG, a PDF, an SVG) says.
fn exported(s: &mut Session, name: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("rustgis-5197-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": dir.join(name), "dpi": 36})).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("colorbar")).collect()
}

#[test]
fn an_export_says_a_colorbar_whose_layer_was_restyled_draws_a_placeholder() {
    let (mut s, id) = barred();
    quantiles(&mut s);
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    for name in ["page.png", "page.pdf", "page.svg"] {
        assert_eq!(exported(&mut s, name), Vec::<String>::new(), "{name}");
    }
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let said = "the colorbar \"Colorbar\" draws an empty placeholder: 'Countries' is drawn by Unique Values: \
                a colorbar shows a raster layer's colour scale or the classes of a vector layer drawn by Graduated Colors \
                without stacked strokes or fills";
    for name in ["page.png", "page.pdf", "page.svg"] {
        assert_eq!(exported(&mut s, name), vec![said.to_string()], "{name}");
    }
    // Hidden, it isn't drawn: no placeholder to say.
    update(&mut s, id, json!({"visible": false})).unwrap();
    for name in ["page.png", "page.pdf", "page.svg"] {
        assert_eq!(exported(&mut s, name), Vec::<String>::new(), "{name}");
    }
}

#[test]
fn bounds_that_arent_numbers_are_said_on_add_and_on_export() {
    let (mut s, id) = barred();
    quantiles(&mut s);
    let countries = s.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap();
    let rustgis_engine::map::Renderer::Graduated { breaks, .. } = &mut countries.renderer else { panic!("graduated") };
    breaks[1] = f64::NAN;
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    let said = "the colorbar of 'Countries' leaves 1 class bound unwritten: it isn't a number (NaN or infinite)";
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{:?}", left_out(&s, mark));
    assert_eq!(exported(&mut s, "page.png"), vec![said.to_string()]);
}

/// The saved project, and a layout file saved from it, require `layout-colorbar-classes` while a
/// colorbar names a vector layer; a raster's or the default's need nothing.
#[test]
fn a_colorbar_of_a_vector_layer_requires_its_capability() {
    let requires = |v: &Value| v["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-colorbar-classes")));
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/layout_colorbar_classes.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["layout-colorbar-classes"]));
    let (mut s, id) = barred();
    quantiles(&mut s);
    assert!(!requires(&serde_json::to_value(&s.project).unwrap()));
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    assert!(requires(&serde_json::to_value(&s.project).unwrap()));
    let dir = std::env::temp_dir().join(format!("rustgis-5197-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bar.rgislayout");
    s.run("layout.save", &json!({"path": path})).unwrap();
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(requires(&file), "{}", file["requires"]);
    // A vector layer it can't show is a placeholder in any reader: nothing required for it.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    assert!(!requires(&serde_json::to_value(&s.project).unwrap()));
    quantiles(&mut s);
    update(&mut s, id, json!({"layer": ""})).unwrap();
    assert!(!requires(&serde_json::to_value(&s.project).unwrap()));
}
