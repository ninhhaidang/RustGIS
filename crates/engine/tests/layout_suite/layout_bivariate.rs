//! The key of a layer drawn by two variables, on a layout (#5197).

use super::*;
use rustgis_engine::map::Renderer;
use rustgis_engine::map::layout::{BivariateKey, ElementKind};

/// Three classes of population by three of area, x first.
const CLASSES: &str = "case when pop_est < 5000000 then '1' when pop_est < 20000000 then '2' else '3' end || '-' || \
    case when name < 'F' then 'Low' when name < 'N' then 'Medium' else 'High' end";

/// A map layout whose map draws Countries by [`CLASSES`], with a bivariate key of `params`.
fn keyed(params: Value) -> (Session, u32) {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "expression": CLASSES})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = add(&mut s, params).unwrap();
    (s, id)
}

fn add(s: &mut Session, mut params: Value) -> Result<u32, String> {
    params["kind"] = json!("bivariate");
    s.run("layout.addElement", &params).map(|v| v["element"].as_u64().unwrap() as u32)
}

fn update(s: &mut Session, id: u32, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

fn key(s: &Session, id: u32) -> BivariateKey {
    match &s.project.layouts[0].element(id).unwrap().kind {
        ElementKind::Bivariate(key) => key.clone(),
        k => panic!("{k:?}"),
    }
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

fn said_since(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("bivariate key")).collect()
}

/// The page exported to `name`, and what the export says of its bivariate key.
fn exported(s: &mut Session, name: &str) -> (Vec<u8>, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("rustgis-5197-key-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": dir.join(name), "dpi": 36})).unwrap();
    let bytes = std::fs::read(dir.join(name)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    (bytes, said_since(s, mark))
}

fn texts(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_key_is_added_with_its_options_and_updated() {
    // With no layer named, the top one that fits.
    let (mut s, id) = keyed(json!({"xTitle": "Population", "yClasses": ["Low", "Medium", "High"], "shares": true, "textSize": 7}));
    let added = key(&s, id);
    assert_eq!((added.layer.as_str(), added.x_title.as_str(), added.shares, added.text_size), ("Countries", "Population", true, 7.0));
    assert_eq!(added.y_classes, texts(&["Low", "Medium", "High"]));
    update(&mut s, id, json!({"yTitle": "Name", "xClasses": [3, 2, 1], "yClasses": null, "color": "#336699", "x": 20, "shares": false}))
        .unwrap();
    let changed = key(&s, id);
    assert_eq!((changed.x_title.as_str(), changed.y_title.as_str(), changed.shares), ("Population", "Name", false));
    assert_eq!((changed.x_classes, changed.y_classes), (texts(&["3", "2", "1"]), Vec::new()));
    assert_eq!(changed.color, rustgis_engine::map::Rgba::from_hex("#336699"));
    assert_eq!(s.project.layouts[0].element(id).unwrap().x, 20.0);
    update(&mut s, id, json!({"color": null, "textSize": null, "xClasses": []})).unwrap();
    assert_eq!(
        key(&s, id),
        BivariateKey { x_title: "Population".into(), y_title: "Name".into(), ..BivariateKey::new(added.frame, "Countries".into()) }
    );
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(key(&s, id).text_size, 7.0);
}

#[test]
fn what_doesnt_fit_is_refused() {
    let (mut s, id) = keyed(json!({}));
    let shows = "a bivariate key shows a vector layer drawn by Unique Values";
    for (params, said) in [
        (json!({"kind": "bivariate", "layer": "Rivers"}), shows),
        (json!({"kind": "bivariate", "layer": "Nowhere"}), "no layer 'Nowhere' in"),
        (json!({"kind": "bivariate", "title": "Two"}), "a bivariate key takes no \"title\""),
        (json!({"kind": "bivariate", "x": "Population"}), "an axis' title goes in \"xTitle\""),
        (json!({"kind": "bivariate", "xTitle": 5}), "xTitle is text"),
        (json!({"kind": "bivariate", "shares": "yes"}), "shares is true or false"),
        (json!({"kind": "bivariate", "yClasses": ["Low", "High"]}), "yClasses names each class 'Countries' has on that axis once"),
        (json!({"kind": "bivariate", "yClasses": "Low"}), "yClasses is a list"),
        (json!({"kind": "bivariate", "xClasses": [1, 2, 3, 4, 5, 6, 7]}), "xClasses is a list"),
        (json!({"kind": "colorbar", "shares": true}), "only bivariate keys take xTitle"),
    ] {
        refused(&mut s, "layout.addElement", params, said);
    }
    for (params, said) in [
        (json!({"element": id, "layer": "Rivers"}), shows),
        (json!({"element": id, "orientation": "vertical"}), "a bivariate key takes no \"orientation\""),
        (json!({"element": id, "xClasses": [1, 2]}), "xClasses names each class"),
        (json!({"element": id, "shadow": {}}), "shadow"),
        (json!({"element": 1, "xTitle": "Population"}), "only bivariate keys take xTitle"),
    ] {
        refused(&mut s, "layout.update", params, said);
    }
}

/// Every share is written, and they add up to 100%.
#[test]
fn nine_shares_add_up_to_a_hundred_percent() {
    let (mut s, _) = keyed(json!({"xTitle": "Population", "yTitle": "Initial", "yClasses": ["Low", "Medium", "High"], "shares": true}));
    let (svg, said) = exported(&mut s, "page.svg");
    assert_eq!(said, Vec::<String>::new());
    let svg = String::from_utf8(svg).unwrap();
    let key = svg.split("inkscape:label=\"Bivariate Key\"").nth(1).unwrap();
    // As every surround's text: its glyphs, labelled with what they say.
    let written: Vec<&str> = key.split("aria-label=\"").skip(1).filter_map(|t| t.split('"').next()).collect();
    let shares: Vec<f64> = written.iter().filter_map(|t| t.strip_suffix('%')).map(|t| t.parse().unwrap()).collect();
    assert_eq!(shares.len(), 9, "{written:?}");
    assert!((shares.iter().sum::<f64>() - 100.0).abs() < 1e-9, "{shares:?}");
    assert!(written.contains(&"Population") && written.contains(&"Initial"), "{written:?}");
    let (pdf, said) = exported(&mut s, "page.pdf");
    assert!(pdf.starts_with(b"%PDF") && said.is_empty(), "{said:?}");
}

#[test]
fn an_empty_cell_is_said_when_the_key_is_added_and_exported() {
    let (mut s, id) = keyed(json!({"yClasses": ["Low", "Medium", "High"]}));
    let countries = s.map_mut().layers.iter_mut().find(|l| l.name == "Countries").unwrap();
    let Renderer::Unique { classes, off, .. } = &mut countries.renderer else { panic!("unique") };
    classes.retain(|(v, _)| v != "1-Low");
    off.insert("2-High".into());
    let said = [
        "the bivariate key \"Bivariate Key\" draws 1 combination with no class in 'Countries' as an empty outlined cell: 1-Low",
        "the bivariate key \"Bivariate Key\" draws 1 class of 'Countries' switched off as an empty outlined cell, as the map draws none \
         of their features: 2-High",
    ];
    assert_eq!(exported(&mut s, "page.png").1, said);
    let mark = s.notice_mark();
    update(&mut s, id, json!({"xClasses": [1, 2, 3]})).unwrap();
    assert_eq!(said_since(&s, mark), said);
    // Another change leaves them unsaid.
    let mark = s.notice_mark();
    update(&mut s, id, json!({"x": 30})).unwrap();
    assert_eq!(said_since(&s, mark), Vec::<String>::new());
}

#[test]
fn a_key_follows_its_layers_name_and_drops_an_order_another_layer_doesnt_have() {
    let (mut s, id) = keyed(json!({"xClasses": [3, 2.0, 1], "yClasses": ["Low", "Medium", "High"]}));
    s.run("layer.rename", &json!({"layer": "Countries", "name": "Nations"})).unwrap();
    assert_eq!(key(&s, id).layer, "Nations");
    let words = CLASSES.replace("'Medium'", "'Middle'");
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "expression": words.replace("pop_est", "pop_max")})).unwrap();
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Cities"})).unwrap();
    // The order of the axis that has the same classes is kept.
    let moved = key(&s, id);
    assert_eq!((moved.layer.as_str(), moved.x_classes, moved.y_classes), ("Cities", texts(&["3", "2", "1"]), Vec::new()));
    let said = said_since(&s, mark);
    assert_eq!(said[0], "the bivariate key drops its yClasses, which don't name the classes of 'Cities'");
    let dropped = s.notices_since(mark).iter().find(|n| n.text == said[0]).unwrap();
    assert_eq!(dropped.loss(), Some(rustgis_engine::data::loss::LossCode::DroppedReference));
    let order = "the bivariate key \"Bivariate Key\" has the classes of 'Cities' in the order the layer lists them, low to high: High, Low, \
                 Middle on y; give \"yClasses\" for another order";
    assert_eq!(said.last().map(String::as_str), Some(order));
}

/// Words with no order given: said once the key is added or its layer or order changed, not with
/// every change.
#[test]
fn the_order_of_words_is_said() {
    let (mut s, first) = keyed(json!({}));
    let mark = s.notice_mark();
    let id = add(&mut s, json!({})).unwrap();
    let order = "low to high: High, Low, Medium on y; give \"yClasses\" for another order";
    let said = said_since(&s, mark);
    assert!(id != first && matches!(&said[..], [one] if one.ends_with(order)), "{said:?}");
    let severity = s.diagnostics.records().into_iter().find(|r| r.message == said[0]).map(|r| r.severity);
    assert_eq!(severity, Some(rustgis_engine::data::diagnostics::Severity::Info));
    let mut said_by = |params: Value| {
        let mark = s.notice_mark();
        update(&mut s, id, params).unwrap();
        said_since(&s, mark).len()
    };
    assert_eq!(said_by(json!({"xClasses": [3, 2, 1]})), 1);
    assert_eq!(said_by(json!({"xTitle": "People", "x": 30})), 0);
    assert_eq!(said_by(json!({"yClasses": ["Low", "Medium", "High"]})), 0);
    assert_eq!(said_by(json!({"yClasses": null})), 1);
}

/// A key whose layer was removed keeps the layer's name and takes its other changes; it is said, as
/// a loss, with each and by every export.
#[test]
fn a_key_whose_layer_is_gone_is_said() {
    let (mut s, id) = keyed(json!({}));
    s.run("layer.remove", &json!({"layer": "Countries"})).unwrap();
    let gone = "the bivariate key \"Bivariate Key\" draws an empty placeholder: its map frame shows no layer 'Countries'";
    let mark = s.notice_mark();
    update(&mut s, id, json!({"xTitle": "People"})).unwrap();
    assert_eq!((key(&s, id).layer.as_str(), key(&s, id).x_title.as_str()), ("Countries", "People"));
    assert_eq!(said_since(&s, mark), [gone]);
    for name in ["page.png", "page.pdf", "page.svg"] {
        let mark = s.notice_mark();
        assert_eq!(exported(&mut s, name).1, [gone], "{name}");
        let notice = s.notices_since(mark).iter().find(|n| n.text == gone).unwrap();
        assert_eq!(notice.loss(), Some(rustgis_engine::data::loss::LossCode::DroppedReference), "{name}");
    }
}

/// A report says of the key on its layout page what the layout's own export says.
#[test]
fn a_report_says_what_its_layouts_keys_dont_draw() {
    let (mut s, id) = keyed(json!({}));
    let layout = s.project.layouts[0].name.clone();
    s.run("report.new", &json!({"layer": "Countries", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": layout, "end": true})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    let (_, own) = exported(&mut s, "page.png");
    assert_eq!(own.len(), 1, "{own:?}");
    let dir = std::env::temp_dir().join(format!("rustgis-5197-report-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mark = s.notice_mark();
    s.run("report.export", &json!({"report": "R", "path": dir.join("r.pdf"), "dpi": 36})).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(said_since(&s, mark), [format!("The report, layout \"{layout}\": {}", own[0])]);
    // Hidden, or anchored to a place its frame doesn't show, it isn't drawn, and nothing is said of
    // its placeholder.
    let frame = s.project.layouts[0].first_frame().unwrap();
    update(&mut s, frame, json!({"center": [0, 0], "scale": 1_000_000})).unwrap();
    for change in [json!({"visible": false}), json!({"visible": true, "anchor": {"frame": frame, "lon": 100, "lat": 0}})] {
        update(&mut s, id, change.clone()).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let mark = s.notice_mark();
        s.run("report.export", &json!({"report": "R", "path": dir.join("r.pdf"), "dpi": 36})).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let said = said_since(&s, mark);
        assert!(!said.iter().any(|n| n.contains("placeholder")), "{change}: {said:?}");
    }
}

/// A saved project and a layout file with a key require `layout-bivariate`; one without don't.
#[test]
fn a_key_requires_its_capability() {
    let requires = |p: &Project| serde_json::to_value(p).unwrap()["requires"].to_string();
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/layout_bivariate.rgis")).unwrap();
    assert_eq!(requires(&fixture), "[\"layout-bivariate\"]");
    let shares = Project::from_json(include_str!("../../../../schema/fixtures/layout_bivariate_shares.rgis")).unwrap();
    assert_eq!(requires(&shares), "[\"layout-bivariate\",\"layout-bivariate-shares\"]");
    let ElementKind::Bivariate(read) = &fixture.layouts[0].element(2).unwrap().kind else { panic!("a key") };
    assert_eq!((read.x_title.as_str(), read.text_size, read.y_classes.len()), ("Income", 7.0, 2));
    let (mut s, id) = keyed(json!({}));
    assert!(requires(&s.project).contains("layout-bivariate"));
    s.run("layout.removeElement", &json!({"element": id})).unwrap();
    assert!(!requires(&s.project).contains("layout-bivariate"));
}

/// A hand-edited file's key is held to what a command takes, and drawn as a placeholder when its
/// order names no class.
#[test]
fn a_hand_edited_key_is_held_to_its_limits() {
    let mut file: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/layout_bivariate.rgis")).unwrap();
    let kind = &mut file["layouts"][0]["elements"][1]["kind"]["Bivariate"];
    kind["x_title"] = json!("x\n".repeat(5000));
    kind["y_classes"] = json!(vec!["Low"; 5000]);
    kind["text_size"] = json!(1e30);
    let project = Project::from_json(&file.to_string()).unwrap();
    let ElementKind::Bivariate(read) = &project.layouts[0].element(2).unwrap().kind else { panic!("a key") };
    assert_eq!((read.x_title.chars().count(), read.y_classes.len()), (200, 7));
    assert!(read.text_size <= 100.0, "{}", read.text_size);
    let mut s = new_session(project);
    s.run("layout.activate", &json!({"layout": 0})).unwrap();
    let said = exported(&mut s, "page.png").1;
    assert!(
        matches!(&said[..], [one] if one.starts_with("the bivariate key \"Key\" draws an empty placeholder: yClasses names each class")),
        "{said:?}"
    );
}
