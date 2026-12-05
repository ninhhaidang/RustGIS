//! The halo behind a layout grid's labels.

use super::*;

/// A map layout whose frame has a grid added with `params`; the frame's element id.
fn gridded(params: Value) -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut p = params;
    p["kind"] = json!("grid");
    p["step"] = json!(30);
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The grid of frame `id`, as the project saves it.
fn grid(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["MapFrame"]["grid"].clone()
}

fn colour(r: u8, g: u8, b: u8) -> Value {
    serde_json::to_value(rustgis_map::Rgba::rgb(r, g, b)).unwrap()
}

fn update(s: &mut Session, id: u64, options: Value) -> Result<Value, String> {
    s.run("layout.update", &json!({"element": id, "grid": options}))
}

fn requires(project: &Value) -> bool {
    project["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-grid-halo")))
}

/// Whether the project, as saved, requires the grid's halo capability.
fn requires_halo(s: &Session) -> bool {
    requires(&serde_json::to_value(&s.project).unwrap())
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

fn svg(s: &mut Session) -> String {
    rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0
}

/// The white copies a grid's usual border keeps in SVG, and a halo of `colour`'s stroke.
fn stroked(svg: &str, colour: &str) -> bool {
    svg.contains(&format!(r#"stroke="{colour}""#))
}

#[test]
fn a_grid_left_with_its_usual_halo_saves_none() {
    for params in [json!({}), json!({"halo": true}), json!({"haloColor": null}), json!({"haloColor": ""}), json!({"haloWidth": null})] {
        let (s, id) = gridded(params.clone());
        assert_eq!(grid(&s, id)["halo"], Value::Null, "{params}");
        assert!(!requires_halo(&s), "{params}");
    }
}

#[test]
fn a_grids_halo_goes_off_and_takes_a_colour_each_one_undo_step() {
    let (mut s, id) = gridded(json!({}));
    let usual = svg(&mut s);
    update(&mut s, id, json!({"halo": false})).unwrap();
    assert_eq!(grid(&s, id)["halo"], json!({"on": false, "width": 1.0}));
    assert!(requires_halo(&s));
    let bare = svg(&mut s);
    assert_ne!(bare, usual, "the border is gone");
    update(&mut s, id, json!({"halo": true, "haloColor": "#ff00ff", "haloWidth": 3})).unwrap();
    assert_eq!(grid(&s, id)["halo"], json!({"on": true, "color": colour(255, 0, 255), "width": 3.0}));
    assert!(!stroked(&usual, "#ff00ff") && stroked(&svg(&mut s), "#ff00ff"));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(svg(&mut s), bare);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(svg(&mut s), usual);
    assert!(!requires_halo(&s));
}

#[test]
fn a_grids_halo_width_is_held_to_its_range() {
    let (mut s, id) = gridded(json!({"haloColor": "#ff0000", "haloWidth": 3}));
    assert_eq!(grid(&s, id)["halo"], json!({"on": true, "color": colour(255, 0, 0), "width": 3.0}));
    for (given, kept) in [(json!(25), 10.0), (json!(-3), 0.0)] {
        update(&mut s, id, json!({"haloWidth": given})).unwrap();
        assert_eq!(grid(&s, id)["halo"]["width"], json!(kept), "{given}");
    }
    update(&mut s, id, json!({"haloWidth": null, "haloColor": null})).unwrap();
    assert_eq!(grid(&s, id)["halo"], Value::Null);
}

#[test]
fn a_grids_halo_with_no_width_or_a_clear_colour_draws_as_none() {
    let (mut s, id) = gridded(json!({"halo": false}));
    let bare = svg(&mut s);
    for none in [json!({"halo": true, "haloWidth": 0}), json!({"halo": true, "haloWidth": 2, "haloColor": "#ff000000"})] {
        update(&mut s, id, none.clone()).unwrap();
        assert_eq!(svg(&mut s), bare, "{none}");
    }
}

#[test]
fn a_grid_without_labels_keeps_its_halo() {
    let (mut s, id) = gridded(json!({"labels": false, "halo": false}));
    assert_eq!(grid(&s, id)["halo"]["on"], json!(false));
    update(&mut s, id, json!({"labels": true})).unwrap();
    assert_eq!(grid(&s, id)["halo"]["on"], json!(false), "labels back on, the halo as it was");
}

#[test]
fn a_grids_halo_goes_through_a_save_and_a_damaged_one_opens_and_is_counted() {
    let (s, id) = gridded(json!({"haloColor": "#00ff00"}));
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let back: rustgis_map::layout::Layout = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    let at = s.project.layouts[0].elements.iter().position(|e| u64::from(e.id) == id).unwrap();
    for (damaged, kept) in [
        (json!(5), Value::Null),
        (json!({"on": "yes"}), Value::Null),
        (json!({"on": false, "colour": "x"}), json!({"on": false, "width": 1.0})),
        (json!({"on": true, "width": 900}), json!({"on": true, "width": 10.0})),
    ] {
        let mut l = saved.clone();
        l["elements"][at]["kind"]["MapFrame"]["grid"]["halo"] = damaged.clone();
        let mut l: rustgis_map::layout::Layout = serde_json::from_value(l).unwrap();
        // As a load does, which also clears the damage it counts.
        assert_eq!(l.clamp().halos_unread, 1, "{damaged}");
        let k = serde_json::to_value(&l.elements[at].kind).unwrap();
        assert_eq!(k["MapFrame"]["grid"]["halo"], kept, "{damaged}");
    }
}

#[test]
fn a_bad_grid_halo_is_refused() {
    let (mut s, id) = gridded(json!({}));
    for (bad, said) in [
        (json!({"halo": "yes"}), "halo is true or false"),
        (json!({"haloColor": "rojo"}), "haloColor must be #RRGGBB or #RRGGBBAA"),
        (json!({"haloWidth": "x"}), "haloWidth must be a number of points, or null"),
    ] {
        let mut add = bad.clone();
        add["kind"] = json!("grid");
        refused(&mut s, "layout.addElement", add, said);
        refused(&mut s, "layout.update", json!({"element": id, "grid": bad}), said);
    }
    // A map frame's halo is its grid's, given in its "grid" options.
    refused(&mut s, "layout.update", json!({"element": id, "halo": true}), "a map frame's in its \"grid\" options");
}

#[test]
fn a_publication_takes_a_grid_without_a_halo() {
    let mut s = world();
    s.run("layout.publication", &json!({"title": "A title", "grid": {"halo": false}})).unwrap();
    let off = s.project.layouts[0]
        .elements
        .iter()
        .map(|e| serde_json::to_value(&e.kind).unwrap()["MapFrame"]["grid"]["halo"]["on"].clone())
        .any(|on| on == json!(false));
    assert!(off);
    assert!(requires_halo(&s));
}

#[test]
fn a_saved_command_that_gives_a_grid_halo_requires_it() {
    for (command, params, required) in [
        ("layout.addElement", json!({"kind": "grid", "halo": false}), true),
        ("layout.addElement", json!({"kind": "grid", "haloWidth": 3}), true),
        ("layout.addElement", json!({"kind": "grid", "haloColor": null}), false),
        ("layout.addElement", json!({"kind": "grid"}), false),
        ("layout.update", json!({"element": 1, "grid": {"halo": false}}), true),
        ("layout.update", json!({"element": 1, "grid": {"step": 5}}), false),
        ("layout.publication", json!({"title": "T", "grid": {"haloColor": "#000000"}}), true),
        ("layout.publication", json!({"title": "T", "grid": "none"}), false),
        ("script.run", json!({"script": "layout.addElement {\"kind\": \"grid\", \"halo\": false}"}), true),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Grid", "command": command, "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(requires(&saved), required, "{command} {params}");
    }
}

/// A halo a file gives that can't be read draws as the usual one, so a saved import of it
/// requires nothing; one only brought into range is a halo of its own.
#[test]
fn a_saved_import_of_a_damaged_grid_halo_requires_it_only_when_it_isnt_the_usual_one() {
    let (s, id) = gridded(json!({"haloColor": "#00ff00"}));
    let layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let at = s.project.layouts[0].elements.iter().position(|e| u64::from(e.id) == id).unwrap();
    for (given, required) in
        [(json!(5), false), (json!({"on": "yes"}), false), (json!({"on": true, "x": 1}), false), (json!({"on": true, "width": 900}), true)]
    {
        let mut l = layout.clone();
        l["elements"][at]["kind"]["MapFrame"]["grid"]["halo"] = given.clone();
        let mut document = serde_json::to_value(Project::default()).unwrap();
        let params = json!({"text": l.to_string()});
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Grid", "command": "layout.import", "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        assert_eq!(requires(&saved), required, "{given}");
    }
}

/// Side labels run along their edge keep a halo of their own as vectors in SVG.
#[test]
fn a_vertical_labels_halo_is_a_vector_in_svg() {
    let edges = json!(["left", "right"]);
    let (mut s, id) = gridded(json!({"edges": edges, "labelOrientation": "vertical", "halo": false}));
    assert!(!stroked(&svg(&mut s), "#ff00ff"));
    update(&mut s, id, json!({"halo": true, "haloColor": "#ff00ff", "haloWidth": 3})).unwrap();
    let out = svg(&mut s);
    assert!(stroked(&out, "#ff00ff") && !out.contains("<image"), "the halo is drawn as strokes, nothing rasterized");
}

/// In PDF too a grid's own halo is drawn as vectors: the page holds no picture with it, and isn't
/// the one without it.
#[test]
fn a_grids_halo_is_a_vector_in_pdf() {
    let (mut s, id) = gridded(json!({"halo": false}));
    let dir = std::env::temp_dir().join(format!("rustgis-3747-pdf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pdf = |s: &mut Session, name: &str| {
        let path = dir.join(name);
        s.run("layout.export", &json!({"path": path, "dpi": 72})).unwrap();
        std::fs::read(path).unwrap()
    };
    let bare = pdf(&mut s, "bare.pdf");
    update(&mut s, id, json!({"halo": true, "haloColor": "#ff00ff", "haloWidth": 3})).unwrap();
    let haloed = pdf(&mut s, "haloed.pdf");
    std::fs::remove_dir_all(&dir).unwrap();
    let pictures = |bytes: &[u8]| bytes.windows(15).filter(|w| *w == b"/Subtype /Image").count();
    assert_eq!((pictures(&bare), pictures(&haloed)), (0, 0));
    // Its colour is set to stroke in the page's drawing, and only with it.
    assert!(!pdf_streams(&bare).contains("1 0 1 RG") && pdf_streams(&haloed).contains("1 0 1 RG"));
}

/// The text of every stream of `pdf`, inflated where it is deflated.
fn pdf_streams(pdf: &[u8]) -> String {
    let find = |from: usize, needle: &[u8]| pdf[from..].windows(needle.len()).position(|w| w == needle).map(|p| p + from);
    let (mut out, mut at) = (String::new(), 0);
    while let Some(start) = find(at, b"\nstream\n") {
        let Some(end) = find(start + 8, b"\nendstream") else { break };
        let data = &pdf[start + 8..end];
        let data = miniz_oxide::inflate::decompress_to_vec_zlib(data).unwrap_or_else(|_| data.to_vec());
        out.push_str(&String::from_utf8_lossy(&data));
        at = end;
    }
    out
}
