//! Labels moved along their lines (`labels.move` with `along`, and a class's `slide`): what they save, and where they
//! stay as their lines are edited, by commands and by scripts (#6173).

use super::*;

/// Whether a drag slides a class's labels along their lines is each class's own, off at first, in
/// projects saved before it too: kept with the project, moving no label, and undone.
#[test]
fn labels_slide_when_moved_by_class() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Trails", "name": "Big", "where": "name = 'Ridge'"})).unwrap();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "to": [1, 1]})).unwrap();
    let of = |s: &Session| s.map().layer_by_name("Trails").unwrap().labels.clone();
    let before = of(&s);
    assert!(!before.default.slide && !before.classes[0].slide);
    let text = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    let read = |text: &str| new_session(Project::from_json(text).unwrap()).map().layer_by_name("Trails").unwrap().labels.clone();
    let old = text(&mut s);
    assert!(!old.contains("\"slide\"") && !old.contains("label-along-line"));
    assert_eq!(read(&old), before);
    for bad in [json!(1), json!("no")] {
        assert!(s.run("labels.class.update", &json!({"layer": "Trails", "slide": bad})).is_err(), "{bad}");
    }
    s.run("labels.class.update", &json!({"layer": "Trails", "slide": true})).unwrap();
    let on = of(&s);
    assert!(on.default.slide && !on.classes[0].slide);
    assert_eq!((&on.default.moved, &on.classes[0].moved), (&before.default.moved, &before.classes[0].moved));
    assert_eq!(read(&text(&mut s)), on);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(of(&s), before);
    for off in [json!(false), json!(null)] {
        s.run("labels.class.update", &json!({"layer": "Trails", "slide": true})).unwrap();
        s.run("labels.class.update", &json!({"layer": "Trails", "slide": off})).unwrap();
        assert_eq!(of(&s), before);
    }
    // Kept where it does nothing, for a class not along its lines, and said.
    let mut said = |position: &str, slide: bool| {
        s.run("labels.placement", &json!({"layer": "Trails", "position": position})).unwrap();
        let mark = s.notice_mark();
        s.run("labels.class.update", &json!({"layer": "Trails", "slide": slide})).unwrap();
        assert_eq!(of(&s).default.slide, slide);
        s.notices_since(mark).iter().any(|n| n.text.contains("slide kept, but it does nothing here"))
    };
    assert!(said("above", true) && !said("above", false) && !said("parallel", true));
}

/// A project requires `label-along-line` only while a label is on its line: not for its class's
/// `slide` alone, which an older reader leaves out with every label where it was, nor once the
/// label is off its line again. One that doesn't know the capability refuses the project by name.
#[test]
fn only_a_label_on_its_line_needs_a_newer_reader() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    let text = |s: &mut Session| s.project.saved_text(None).unwrap().0;
    let of = |text: &str| new_session(Project::from_json(text).unwrap()).map().layer_by_name("Trails").unwrap().labels.clone();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "to": [1, 1]})).unwrap();
    let free = text(&mut s);
    s.run("labels.class.update", &json!({"layer": "Trails", "slide": true})).unwrap();
    let ticked = text(&mut s);
    assert!(ticked.contains("\"slide\":true") && !ticked.contains("label-along-line"));
    // As an older reader has it, the key unread.
    assert_eq!(of(&ticked.replace("\"slide\":true", "\"unread\":true")), of(&free));
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
    let slid = text(&mut s);
    assert!(slid.contains("label-along-line"));
    assert!(Project::from_json(&slid).is_ok());
    let refused = Project::from_json(&slid.replace("label-along-line", "label-of-a-later-release")).unwrap_err();
    assert!(refused.contains("label-of-a-later-release"), "{refused}");
    // The box off, the label is on its line still.
    s.run("labels.class.update", &json!({"layer": "Trails", "slide": false})).unwrap();
    assert!(text(&mut s).contains("label-along-line"));
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "to": [1, 1]})).unwrap();
    assert!(!text(&mut s).contains("label-along-line"));
}

/// `labels.move` puts a line's label beside it: by a share of it or nearest a place, on a
/// side; saved, undone and put back as any move, and refused for labels that aren't along lines.
#[test]
fn labels_move_along_their_lines() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line.clone(), "attributes": {"name": "Ridge"}})).unwrap();
    let moved = |s: &Session| s.map().layer_by_name("Trails").unwrap().labels.default.moved.clone();
    let slide = |s: &mut Session, mut p: Value| {
        p["layer"] = json!("Trails");
        p["row"] = json!(0);
        s.run("labels.move", &p)
    };
    let err = slide(&mut s, json!({"along": 0.5})).unwrap_err();
    assert!(err.contains("curved"), "{err}");
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved", "lineOffset": 2})).unwrap();
    for bad in [
        json!({"along": 1.5}),
        json!({"along": "x"}),
        json!({"to": [1, 1], "side": "up"}),
        json!({"side": "left"}),
        json!({"to": null, "side": "left"}),
        json!({}),
    ] {
        assert!(slide(&mut s, bad.clone()).is_err(), "{bad}");
    }
    assert!(moved(&s).is_empty());
    let r = slide(&mut s, json!({"along": 0.25})).unwrap();
    assert_eq!(r["line"], json!({"along": 0.25, "side": "left"}), "{r}");
    assert!((r["at"][0].as_f64().unwrap() - 2.5).abs() < 1e-9);
    // Nearest a place; then along again, on the side it was.
    let r = slide(&mut s, json!({"to": [7, 3], "side": "right"})).unwrap();
    assert!((r["line"]["along"].as_f64().unwrap() - 0.7).abs() < 1e-9 && r["line"]["side"] == "right", "{r}");
    assert_eq!(slide(&mut s, json!({"along": 0.5})).unwrap()["line"]["side"], "right");
    // Saved with what it needs, and read back.
    let (text, _) = s.project.saved_text(None).unwrap();
    assert!(text.contains("label-along-line"));
    assert_eq!(moved(&new_session(Project::from_json(&text).unwrap())), moved(&s));
    // A step each to undo; a free move leaves the line, and needs nothing new; back where its class puts it.
    s.run("edit.undo", &json!({})).unwrap();
    assert!((moved(&s)[0].line.unwrap().along - 0.7).abs() < 1e-9);
    slide(&mut s, json!({"to": [1, 1]})).unwrap();
    assert!(moved(&s)[0].line.is_none());
    assert!(!s.project.saved_text(None).unwrap().0.contains("label-along-line"));
    slide(&mut s, json!({"to": null})).unwrap();
    assert!(moved(&s).is_empty());
    // Straight along the line too; placed level its place is kept, and Reset Moved clears it with
    // one moved freely, in one step to undo.
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Creek"}})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "parallel"})).unwrap();
    slide(&mut s, json!({"along": 0.25})).unwrap();
    s.run("labels.move", &json!({"layer": "Trails", "row": 1, "to": [1, 1]})).unwrap();
    let both = moved(&s);
    assert!(both.len() == 2 && both[0].line.is_some() && both[1].line.is_none());
    for position in ["auto", "curved"] {
        s.run("labels.placement", &json!({"layer": "Trails", "position": position})).unwrap();
        assert_eq!(moved(&s), both, "{position}");
    }
    s.run("labels.resetMoved", &json!({"layer": "Trails"})).unwrap();
    assert!(moved(&s).is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(moved(&s), both);
}

/// `labels.move` with no class is the class every other label falls to, whatever it is called.
#[test]
fn a_label_slides_in_the_default_class_when_that_is_renamed() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    let id = s.map().layer_by_name("Trails").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.name = "Rest".into();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25})).unwrap();
    assert_eq!(s.map().layer_by_name("Trails").unwrap().labels.default.moved.len(), 1);
    let said = s.run("labels.move", &json!({"layer": "Trails", "class": "Default", "row": 0, "along": 0.5})).unwrap_err();
    assert!(said.contains("'Default'"), "{said}");
}

/// Flip Line leaves a label moved along its line where it is, in every class, as one step to undo.
#[test]
fn flip_line_leaves_a_label_moved_along_it_where_it_is() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Trails", "name": "Big", "where": "name = 'Ridge'"})).unwrap();
    for class in ["Default", "Big"] {
        s.run("labels.placement", &json!({"layer": "Trails", "class": class, "position": "curved"})).unwrap();
        s.run("labels.move", &json!({"layer": "Trails", "class": class, "row": 0, "along": 0.25, "side": "left"})).unwrap();
    }
    let moved = |s: &Session| s.map().layer_by_name("Trails").unwrap().labels.in_order().map(|c| c.moved.clone()).collect::<Vec<_>>();
    let before = moved(&s);
    s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
    s.run("edit.flip", &Value::Null).unwrap();
    assert!(before.len() == 2 && before.iter().all(|c| c.len() == 1), "one in each class: {before:?}");
    assert_eq!(moved(&s).iter().map(Vec::len).collect::<Vec<_>>(), [1, 1]);
    for (now, was) in moved(&s).iter().flatten().zip(before.iter().flatten()) {
        assert_eq!(now.at, was.at);
        let line = json!(now.line);
        assert!(line["side"] == "right" && (line["along"].as_f64().unwrap() - 0.75).abs() < 1e-9, "{line}");
    }
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(moved(&s), before);
}

/// Whatever command draws a line the other way or edits it, its label stays on its side on the ground;
/// one the same step then moved is where that put it.
#[test]
fn a_line_changed_by_any_command_keeps_its_slid_label() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = |c: Value| json!({"type": "LineString", "coordinates": c});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line(json!([[0, 0], [10, 0]])), "attributes": {"name": "Ridge"}}))
        .unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
    let kept = |s: &Session| {
        let m = s.map().layer_by_name("Trails").unwrap().labels.default.moved[0];
        assert!((m.at[0] - 2.5).abs() < 1e-9, "{m:?}");
        let line = json!(m.line);
        ((line["along"].as_f64().unwrap() * 1e6).round() / 1e6, line["side"].as_str().unwrap().to_owned())
    };
    let was = |along: f64, side: &str| (along, side.to_owned());
    s.run("data.archive", &json!({"layer": "Trails"})).unwrap();
    let before = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs_f64() - 0.001;
    s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
    s.run("edit.flip", &Value::Null).unwrap();
    assert_eq!(kept(&s), was(0.75, "right"));
    s.run("data.archiveRestore", &json!({"layer": "Trails", "time": before})).unwrap();
    assert_eq!(kept(&s), was(0.25, "left"), "restored");
    for (shape, place) in [
        (json!([[10, 0], [0, 0]]), was(0.75, "right")),
        (json!([[0, 0], [10, 0]]), was(0.25, "left")),
        (json!([[0, 0], [50, 0]]), was(0.05, "left")),
    ] {
        s.run("edit.setGeometry", &json!({"layer": "Trails", "row": 0, "geometry": line(shape.clone())})).unwrap();
        assert_eq!(kept(&s), place, "{shape}");
    }
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(kept(&s), was(0.25, "left"), "undone");
    let script = "edit.flip {}\nlabels.move {\"layer\": \"Trails\", \"row\": 0, \"along\": 0.75, \"side\": \"left\"}\n";
    s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
    s.run("script.run", &json!({"script": script})).unwrap();
    assert_eq!(kept(&s), was(0.75, "left"), "moved by the script");
}

/// Of several steps of one script too, whichever of them move the label, change its line, or copy its layer
/// or rename what it is in.
#[test]
fn a_script_keeps_a_slid_label_on_its_side() {
    let line = |c: Value| json!({"type": "LineString", "coordinates": c});
    let shape = |c: Value| format!("edit.setGeometry {}\n", json!({"layer": "Trails", "row": 0, "geometry": line(c)}));
    let (there, back) = (shape(json!([[0, 0], [10, 0]])), shape(json!([[10, 0], [0, 0]])));
    let place = |along: f64| format!("labels.move {}\n", json!({"layer": "Trails", "row": 0, "along": along, "side": "left"}));
    let flip = "edit.flip {}\n";
    let copy = "layer.copy {\"layer\": \"Trails\"}\nlayer.paste {}\nselect.rows {\"layer\": \"Trails copy\", \"rows\": [0]}\n";
    let again = "map.duplicate {\"name\": \"Copy\"}\nselect.rows {\"layer\": \"Trails\", \"rows\": [0]}\n";
    let class = "labels.class.rename {\"layer\": \"Trails\", \"class\": \"Default\", \"name\": \"Names\"}\n";
    let mut wrong = Vec::new();
    for (script, at, along, side) in [
        (format!("{flip}{there}"), 2.5, 0.25, "left"),
        (format!("{back}{flip}"), 2.5, 0.25, "left"),
        (format!("{flip}{flip}"), 2.5, 0.25, "left"),
        (format!("{flip}{class}"), 2.5, 0.75, "right"),
        (format!("{}{back}", place(0.4)), 4.0, 0.6, "right"),
        (format!("{}{flip}", place(0.4)), 4.0, 0.6, "right"),
        (format!("{back}{}", place(0.4)), 6.0, 0.4, "left"),
        (format!("{back}{}{there}", place(0.4)), 6.0, 0.6, "right"),
        // (The record it had, but on the line as it now runs.)
        (format!("{}{back}{}", place(0.5), place(0.5)), 5.0, 0.5, "left"),
        (format!("{copy}{flip}"), 2.5, 0.75, "right"),
        (format!("{}{copy}{flip}", place(0.4)), 4.0, 0.6, "right"),
        (format!("{flip}{copy}"), 2.5, 0.75, "right"),
        (format!("{}{again}{flip}", place(0.4)), 4.0, 0.6, "right"),
        // (On the side it was on, as its line runs by then.)
        (format!("{flip}{}", place(0.6).replace(",\"side\":\"left\"", "")), 4.0, 0.6, "right"),
        (format!("{back}{}", place(0.6).replace(",\"side\":\"left\"", "")), 4.0, 0.6, "right"),
    ] {
        let mut s = Session::new(Project::default());
        s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
        s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line(json!([[0, 0], [10, 0]])), "attributes": {"name": "Ridge"}}))
            .unwrap();
        s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
        s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
        s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
        s.run("script.run", &json!({"script": script})).unwrap();
        let l = s.map().layer_by_name(if script.contains("layer.paste") { "Trails copy" } else { "Trails" }).unwrap();
        let m = l.labels.default.moved[0];
        let kept = json!(m.line);
        if (m.at[0] - at).abs() > 1e-9 || (kept["along"].as_f64().unwrap() - along).abs() > 1e-9 || kept["side"] != side {
            wrong.push(format!("{script}: {m:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A layer of these lines, each named, with their labels on the line and the first line selected.
fn slid_labels(lines: &[Value]) -> Session {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    for (i, line) in lines.iter().enumerate() {
        let line = json!({"type": "LineString", "coordinates": line});
        s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": format!("Ridge {i}")}})).unwrap();
    }
    s.run("labels.field", &json!({"layer": "Trails", "field": "name"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved", "lineOffset": 4})).unwrap();
    s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
    s
}

/// The side each of layer `l`'s slid labels is on, class by class, Default last.
fn slid_sides(l: &rustgis_map::Layer) -> Vec<Value> {
    l.labels.in_order().flat_map(|c| c.moved.iter().map(|m| json!(m.line)["side"].clone())).collect()
}

/// A line drawn the other way has its label on the other side as it runs, however the line bends there: at
/// a sharp corner, at a loop's start, and where it crosses itself.
#[test]
fn a_slid_label_at_a_corner_stays_on_its_side() {
    let mut wrong = Vec::new();
    for (line, x) in [
        (json!([[0, 0], [10, 0], [0, 5]]), 10.0),
        (json!([[0, 0], [10, 0], [0, 5], [0, 0]]), 0.0),
        (json!([[0, 0], [10, 0], [10, 5], [5, 5], [5, -5]]), 5.0),
    ] {
        let back: Vec<Value> = line.as_array().unwrap().iter().rev().cloned().collect();
        let shape = json!({"layer": "Trails", "row": 0, "geometry": {"type": "LineString", "coordinates": back}});
        for (id, params) in [("edit.flip", json!({})), ("edit.setGeometry", shape)] {
            for (side, other) in [("left", "right"), ("right", "left")] {
                let mut s = slid_labels(std::slice::from_ref(&line));
                s.run("labels.move", &json!({"layer": "Trails", "row": 0, "to": [x, 0], "side": side})).unwrap();
                s.run(id, &params).unwrap();
                if slid_sides(s.map().layer_by_name("Trails").unwrap()) != [other] {
                    wrong.push(format!("{id} of {line}, {side}"));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// What a script does after a line was drawn the other way finds its label already on its side: a project
/// saved, a layer copied to be pasted later, and an annotation made of it.
#[test]
fn a_script_reads_slid_labels_on_their_side() {
    let start = || {
        let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
        s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
        s
    };
    let turned = "edit.setGeometry {\"layer\": \"Trails\", \"row\": 0, \"geometry\": {\"type\": \"LineString\", \"coordinates\": [[10, 0], [0, 0]]}}";
    let file = std::env::temp_dir().join(format!("rustgis-slid-{}.rgis", std::process::id()));
    let mut wrong = Vec::new();
    for turn in ["edit.flip {}", turned] {
        let mut s = start();
        let save = json!({"path": file.display().to_string()});
        s.run("script.run", &json!({"script": format!("{turn}\nproject.save {save}\nlayer.copy {{\"layer\": \"Trails\"}}\n")})).unwrap();
        let saved = Project::from_json(&std::fs::read_to_string(&file).unwrap()).unwrap();
        if slid_sides(saved.map().layer_by_name("Trails").unwrap()) != ["right"] {
            wrong.push(format!("saved after {turn}"));
        }
        s.run("layer.paste", &json!({})).unwrap();
        if slid_sides(s.map().layer_by_name("Trails copy").unwrap()) != ["right"] {
            wrong.push(format!("pasted after {turn}"));
        }

        let mut s = start();
        s.run("layer.zoomTo", &json!({"layer": "Trails"})).unwrap();
        s.run("script.run", &json!({"script": format!("{turn}\nlabels.convert {{\"layer\": \"Trails\"}}\n")})).unwrap();
        let l = s.map().layer_by_name("Trails Annotation").unwrap();
        let g = l.dataset.features.row(0).unwrap().geometry().unwrap().into_owned();
        let rustgis_data::Geometry::Point(at) = l.dataset.geometry_to_lonlat(&g).unwrap().into_owned() else { panic!("a point") };
        if (at.x - 2.5).abs() > 0.2 || at.y < 0.02 {
            wrong.push(format!("converted after {turn}: {at:?}"));
        }
    }
    let _ = std::fs::remove_file(&file);
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Several labels of a layer copied in a script are each kept by the layer copied, not by another copy.
#[test]
fn slid_labels_of_a_copied_layer_are_told_apart() {
    let put = |row: u32, along: f64| json!({"layer": "Trails", "row": row, "along": along, "side": "left"});
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]]), json!([[0, 5], [10, 5]])]);
    s.run("labels.move", &put(0, 0.25)).unwrap();
    s.run("labels.move", &put(1, 0.25)).unwrap();
    s.run("layer.copy", &json!({"layer": "Trails"})).unwrap();
    s.run("layer.paste", &json!({})).unwrap();
    s.run("layer.rename", &json!({"layer": "Trails copy", "name": "First"})).unwrap();
    s.run("labels.move", &put(1, 0.4)).unwrap();
    s.run("select.clear", &json!({})).unwrap();
    let copy = "layer.copy {\"layer\": \"Trails\"}\nlayer.paste {}\nselect.rows {\"layer\": \"Trails copy\", \"rows\": [1]}\n";
    s.run("script.run", &json!({"script": format!("{copy}edit.flip {{}}\n")})).unwrap();
    assert_eq!(slid_sides(s.map().layer_by_name("Trails copy").unwrap()), ["left", "right"]);
}

/// Moving the vertex of a sharp corner beside a slid label leaves it on its side of the line, though the leg
/// after the corner is now the nearer.
#[test]
fn a_slid_label_at_a_moved_corner_stays_on_its_side() {
    let mut wrong = Vec::new();
    for (side, to) in [("left", [10, -1]), ("right", [10, -1]), ("left", [11, 0]), ("left", [8, 3])] {
        let mut s = slid_labels(&[json!([[0, 0], [10, 0], [0, 5]])]);
        s.run("labels.move", &json!({"layer": "Trails", "row": 0, "to": [10, 0], "side": side})).unwrap();
        let vertex = json!({"layer": "Trails", "row": 0, "action": "move", "index": 1, "lon": to[0], "lat": to[1]});
        s.run("edit.vertex", &vertex).unwrap();
        if slid_sides(s.map().layer_by_name("Trails").unwrap()) != [side] {
            wrong.push(format!("{side}, corner moved to {to:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// Reshape can draw a loop the other way and leave the rest of the line as it ran. Only a label on what it turned
/// round changes sides, not one on a stem it cut on the way. (On a leg it gave a vertex too, nothing tells for
/// certain, and the label keeps its side as the line runs.)
#[test]
fn reshaping_a_loop_the_other_way_turns_only_the_labels_on_it() {
    let trail = json!([[0, 0], [10, 0], [14, 6], [18, 0], [10, 0], [10, -10]]);
    let from_the_stem = json!([[8, 0], [10, 0], [18, 0], [14, 6], [10, 0], [10, -5]]);
    let one_more_vertex = json!([[10, 0], [18, 0], [14, 6], [12, 3], [10, 0], [10, -5]]);
    let zigzag = json!([[0, 0], [20, 0], [10, 5], [30, 5]]);
    let mut wrong = Vec::new();
    for (line, drawn, at, turned) in [
        (&trail, &from_the_stem, [4.0, 0.0], false),
        (&trail, &from_the_stem, [9.0, 0.0], false),
        (&trail, &from_the_stem, [12.0, 3.0], true),
        (&trail, &from_the_stem, [16.0, 3.0], true),
        (&trail, &from_the_stem, [10.0, -2.0], false),
        (&trail, &from_the_stem, [10.0, -8.0], false),
        (&trail, &one_more_vertex, [4.0, 0.0], false),
        (&trail, &one_more_vertex, [16.0, 3.0], true),
        (&trail, &one_more_vertex, [13.0, 4.5], false),
        (&zigzag, &json!([[0, 0], [10, 5], [20, 0], [30, 5]]), [3.0, 0.0], false),
        (&zigzag, &json!([[0, 0], [10, 5], [20, 0], [30, 5]]), [27.0, 5.0], false),
    ] {
        for (side, other) in [("left", "right"), ("right", "left")] {
            let mut s = slid_labels(std::slice::from_ref(line));
            s.run("labels.move", &json!({"layer": "Trails", "row": 0, "to": at, "along": 0.5, "side": side})).unwrap();
            s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
            s.run("edit.reshape", &json!({"line": {"type": "LineString", "coordinates": drawn}})).unwrap();
            let now = slid_sides(s.map().layer_by_name("Trails").unwrap());
            if now != [if turned { other } else { side }] {
                wrong.push(format!("{line} drawn again by {drawn}: {side} at {at:?} is {now:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// Every command that changes a line's shape leaves a slid label on the side it was, as the line runs, but for
/// one that draws the line the other way, which has it on the other: on straight and bent lines, loops, lines
/// that go back along themselves and lines of parts that meet, with the label at each bend and between them.
#[test]
fn every_edit_of_a_line_leaves_its_slid_label_on_its_side() {
    let shapes = [
        ("straight", json!([[[0, 0], [10, 0]]])),
        ("three in a row", json!([[[0, 0], [4, 0], [10, 0]]])),
        ("bent", json!([[[0, 0], [10, 0], [0, 5]]])),
        ("half a turn leaves it on itself", json!([[[0, 0], [6, 0], [6, 4], [12, 4]]])),
        ("loop", json!([[[0, 0], [10, 0], [10, 10], [0, 10], [0, 0]]])),
        ("out and back", json!([[[0, 0], [10, 0], [14, 6], [10, 0], [2, -3]]])),
        ("parts that meet", json!([[[0, 0], [4, 0], [10, 0]], [[10, 0], [20, 0]]])),
        ("out in one segment, home in another part", json!([[[0, 0], [10, 0]], [[10, 0], [5, 8], [0, 0]]])),
        ("a stem out in one part and home in another", json!([[[0, 0], [4, 0], [8, 0], [12, 6]], [[8, 0], [4, 0], [0, 0]]])),
        ("a way home and on, and the way out", json!([[[10, 0], [5, 8], [0, 0], [-6, 0]], [[0, 0], [10, 0]]])),
        ("a stem and its loop", json!([[[0, 0], [10, 0], [14, 6], [18, 0], [10, 0]]])),
        ("a part and its way back", json!([[[0, 0], [4, 0], [10, 0]], [[10, 0], [0, 0]]])),
    ];
    let vertex = |action: &str, index: u32, at: [f64; 2]| {
        ("edit.vertex", json!({"layer": "Trails", "row": 0, "action": action, "index": index, "lon": at[0], "lat": at[1]}))
    };
    let set = |parts: Vec<Vec<Value>>| {
        ("edit.setGeometry", json!({"layer": "Trails", "row": 0, "geometry": {"type": "MultiLineString", "coordinates": parts}}))
    };
    let mut wrong = Vec::new();
    for (shape, parts) in &shapes {
        let mut s = slid_labels(&[json!([[0, 0], [1, 1]]), json!([[10, 0], [10, 10]])]);
        let whole = json!({"type": "MultiLineString", "coordinates": parts});
        s.run("edit.setGeometry", &json!({"layer": "Trails", "row": 0, "geometry": whole})).unwrap();
        let parts: Vec<Vec<Value>> = parts.as_array().unwrap().iter().map(|p| p.as_array().unwrap().clone()).collect();
        let back: Vec<Vec<Value>> = parts.iter().rev().map(|p| p.iter().rev().cloned().collect()).collect();
        let mut longer_back = back.clone();
        longer_back[0].insert(0, json!([-7, 30]));
        let first_back =
            parts.iter().enumerate().map(|(i, p)| if i == 0 { p.iter().rev().cloned().collect() } else { p.clone() }).collect();
        let cut = parts.iter().map(|p| p[..2].to_vec()).collect();
        let script = |lines: &str| ("script.run", json!({"script": lines}));
        let mut edits = vec![
            (vertex("move", 0, [-3.0, 2.0]), false),
            (vertex("move", 1, [6.5, 0.0]), false),
            (vertex("move", 1, [10.0, -1.0]), false),
            (vertex("insert", 1, [2.0, 1.0]), false),
            (("edit.move", json!({"dx": 40_000, "dy": 9_000})), false),
            (("edit.rotate", json!({"angle": 90})), false),
            (("edit.rotate", json!({"angle": 120})), false),
            (("edit.rotate", json!({"angle": 180})), false),
            (("edit.scale", json!({"factor": 3})), false),
            (("edit.reshape", json!({"line": {"type": "LineString", "coordinates": [[1, -1], [1, 1], [3, 1], [3, -1]]}})), false),
            (("edit.split", json!({"lon": 2, "lat": 0})), false),
            (script("select.rows {\"layer\": \"Trails\", \"rows\": [0, 1]}\nedit.merge {}\n"), false),
            (set(cut), false),
            (("edit.flip", json!({})), true),
            (set(back), true),
            (set(longer_back), true),
            (set(first_back), true),
        ];
        if parts[0].len() > 2 {
            edits.push((vertex("delete", 1, [0.0, 0.0]), false));
        }
        if parts.len() > 1 {
            edits.push((("edit.explode", json!({})), false));
        }
        // Split at every vertex, but one that is an end too, where Split has nothing to cut.
        for (k, part) in parts.iter().enumerate() {
            let ends: Vec<&Value> = parts[..=k].iter().flat_map(|p| [&p[0], &p[p.len() - 1]]).collect();
            for at in part.iter().filter(|at| !ends.contains(at)) {
                edits.push((("edit.split", json!({"lon": at[0], "lat": at[1]})), false));
            }
        }
        let ends = |w: &[Value]| [w[0].clone(), w[1].clone()];
        let segments: Vec<[Value; 2]> = parts.iter().flat_map(|p| p.windows(2).map(ends)).collect();
        let both_ways = |w: &[Value]| segments.contains(&[w[1].clone(), w[0].clone()]);
        let doubled = segments.iter().any(|s| both_ways(s));
        // (A turn leaves the label's place where it was, by whatever leg the line then has there: on a line that
        // runs both ways, perhaps one of those.)
        if !doubled {
            edits.push((script("edit.flip {}\nedit.rotate {\"angle\": 180}\nedit.flip {}\n"), false));
            edits.push((script("edit.rotate {\"angle\": 180}\nedit.flip {}\n"), true));
        }
        // Labels on the first part, for every edit; and at three places on the later ones, for the edits that turn
        // nothing round. (Where a line runs both ways, one drawn the other way still has a leg that runs as the
        // label's did, which it may keep: left to a test of its own.)
        let first = parts[0].windows(2).flat_map(|w| {
            let at = |p: &Value, i: usize| p[i].as_f64().unwrap();
            let (x, y, u, v) = (at(&w[0], 0), at(&w[0], 1), at(&w[1], 0), at(&w[1], 1));
            [0.0, 0.3, 0.9].map(|t| ([x + (u - x) * t, y + (v - y) * t], !both_ways(w) && (t > 0.0 || !doubled)))
        });
        let (mut places, mut one_way): (Vec<Value>, Vec<bool>) =
            first.chain([([10.0, 0.0], !doubled)]).map(|(to, one_way)| (json!({"to": to, "along": 0.0}), one_way)).unzip();
        if parts.len() > 1 {
            places.extend([0.7, 0.85, 0.97].map(|along| json!({"along": along})));
            one_way.extend([false; 3]);
        }
        for ((id, params), turned) in &edits {
            for (i, place) in places.iter().enumerate().filter(|(i, _)| !*turned || one_way[*i]) {
                let (side, other) = if i % 2 == 0 { ("left", "right") } else { ("right", "left") };
                s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
                let mut put = json!({"layer": "Trails", "row": 0, "side": side});
                put.as_object_mut().unwrap().extend(place.as_object().unwrap().clone());
                s.run("labels.move", &put).unwrap();
                match s.run(id, params) {
                    Err(e) => wrong.push(format!("{shape}: {id} {params}: {e}")),
                    Ok(_) => {
                        let now = slid_sides(s.map().layer_by_name("Trails").unwrap());
                        if now != [if *turned { other } else { side }] {
                            wrong.push(format!("{shape}: {id} {params}: {side} at {place} is {now:?}"));
                        }
                        s.run("edit.undo", &json!({})).unwrap();
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
}

/// A script that takes a flip back puts back the label the line had before it, not one on the other side; and
/// what the script does next to the line put back is followed.
#[test]
fn a_flip_taken_back_by_a_script_brings_back_its_slid_label() {
    let put = json!({"layer": "Trails", "row": 0, "along": 0.5, "side": "left"});
    let mut wrong = Vec::new();
    for (back, then, side) in [
        ("edit.undo {}", "", "left"),
        ("edit.undo {}", "edit.flip {}\n", "right"),
        ("edit.undo {}\nedit.redo {}", "", "left"),
        ("project.restore {\"name\": \"before\"}", "", "left"),
        ("project.restore {\"name\": \"before\"}", "edit.flip {}\n", "right"),
    ] {
        let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
        s.run("labels.move", &put).unwrap();
        s.run("project.checkpoint", &json!({"name": "before"})).unwrap();
        s.run("script.run", &json!({"script": format!("edit.flip {{}}\nlabels.move {put}\n")})).unwrap();
        s.run("script.run", &json!({"script": format!("{back}\n{then}")})).unwrap();
        if slid_sides(s.map().layer_by_name("Trails").unwrap()) != [side] {
            wrong.push(format!("{back}, then '{then}'"));
        }
    }
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
    s.run("labels.move", &put).unwrap();
    s.run("project.checkpoint", &json!({"name": "before"})).unwrap();
    s.run("script.run", &json!({"script": format!("edit.flip {{}}\nlabels.move {put}\n")})).unwrap();
    s.run("project.restore", &json!({"name": "before"})).unwrap();
    if slid_sides(s.map().layer_by_name("Trails").unwrap()) != ["left"] {
        wrong.push("project.restore by itself".into());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A label of a project opened by a script stays on its side of a line the same script then reverses, as when
/// they are two commands.
#[test]
fn a_slid_label_of_a_project_opened_by_a_script_stays_on_its_side() {
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
    let path = std::env::temp_dir().join(format!("rustgis-slid-opened-{}.rgis", std::process::id()));
    s.run("project.saveAs", &json!({"path": path})).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let open = json!({"text": text});
    let turn = json!({"layer": "Trails", "row": 0, "geometry": {"type": "LineString", "coordinates": [[10, 0], [0, 0]]}});
    let mut s = Session::new(Project::default());
    s.run("script.run", &json!({"script": format!("project.openText {open}\nedit.setGeometry {turn}\n")})).unwrap();
    assert_eq!(slid_sides(s.map().layer_by_name("Trails").unwrap()), ["right"]);
}

/// A line deleted and brought back by one script has its label where labels go by themselves, as when they
/// are two commands, not on the side it had on the line as it was deleted.
#[test]
fn a_line_deleted_and_restored_by_a_script_has_no_slid_label() {
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]]), json!([[0, 5], [10, 5]])]);
    s.run("data.archive", &json!({"layer": "Trails"})).unwrap();
    for row in [0, 1] {
        s.run("labels.move", &json!({"layer": "Trails", "row": row, "along": 0.25, "side": "left"})).unwrap();
    }
    let before = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs_f64() - 0.001;
    s.run("edit.flip", &json!({})).unwrap();
    let script = format!("edit.delete {{}}\ndata.archiveRestore {{\"layer\": \"Trails\", \"time\": {before}}}\n");
    s.run("script.run", &json!({"script": script})).unwrap();
    let trails = s.map().layer_by_name("Trails").unwrap();
    assert_eq!(trails.dataset.features.len(), 2);
    assert_eq!(slid_sides(trails), ["left"], "the other line's");
}

/// Two classes' labels at the same place on a line are told apart, one of them moved there by the script.
#[test]
fn slid_labels_of_two_classes_are_told_apart() {
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
    s.run("labels.class.add", &json!({"layer": "Trails", "name": "Big"})).unwrap();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.5, "side": "left"})).unwrap();
    let big = json!({"layer": "Trails", "class": "Big", "row": 0, "along": 0.5, "side": "left"});
    s.run("script.run", &json!({"script": format!("edit.flip {{}}\nlabels.move {big}\n")})).unwrap();
    assert_eq!(slid_sides(s.map().layer_by_name("Trails").unwrap()), ["left", "right"], "Big, then Default");
}

/// A layer the script added itself, from a layer file.
#[test]
fn a_slid_label_of_a_layer_added_by_the_script_stays_on_its_side() {
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
    let file = std::env::temp_dir().join(format!("rustgis-slid-{}.rgislyr", std::process::id()));
    let path = json!({"path": file.display().to_string()});
    s.run("layer.save", &json!({"layer": "Trails", "path": path["path"]})).unwrap();
    let mut s = Session::new(Project::default());
    let script = format!("layer.addLayerFile {path}\nselect.rows {{\"layer\": \"Trails\", \"rows\": [0]}}\nedit.flip {{}}\n");
    s.run("script.run", &json!({"script": script})).unwrap();
    assert_eq!(slid_sides(s.map().layer_by_name("Trails").unwrap()), ["right"]);
    let _ = std::fs::remove_file(&file);
}

/// A layer read a part at a time, with the label's line outside the view, that the script loads whole and then
/// draws the other way.
#[test]
fn a_slid_label_of_a_layer_loaded_whole_by_the_script_stays_on_its_side() {
    use rustgis_data::{Dataset, Geometry, GeometryType};
    let mut ds = Dataset::new("trails", GeometryType::Polyline, vec![]);
    for y in [0.0, 60.0] {
        ds.push(Some(Geometry::Line(vec![vec![rustgis_geom::Coord::new(0.0, y), rustgis_geom::Coord::new(10.0, y)]])), vec![]);
    }
    let dir = std::env::temp_dir().join(format!("rustgis-slid-streamed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shp = dir.join("trails.shp");
    rustgis_data::io::write_path(&ds, &shp).unwrap();
    rustgis_data::source::shp::use_temporary_index_dir();
    let mut s = Session::new(Project::default());
    let id = s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap()["layer"].clone();
    let view = |s: &mut Session, south: f64, north: f64| {
        let id = id.as_u64().unwrap() as u32;
        s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().reset();
        s.map_mut().sync_sources(&rustgis_geom::Extent::new(-1.0, south, 11.0, north), 1000.0, true);
        s.map().layer(id).unwrap().dataset.features.len()
    };
    assert_eq!(view(&mut s, -1.0, 1.0), 1);
    s.run("labels.placement", &json!({"layer": id, "position": "curved"})).unwrap();
    s.run("labels.move", &json!({"layer": id, "row": 0, "along": 0.25, "side": "left"})).unwrap();
    let moved = s.map().layer(id.as_u64().unwrap() as u32).unwrap().labels.default.moved[0];
    assert_eq!(view(&mut s, 59.0, 61.0), 1);
    assert!(s.map().layers[0].dataset.features.rows().all(|f| f.id() != moved.id), "its line is out of view");
    let script = format!("layer.loadAll {{\"layer\": {id}}}\nselect.rows {{\"layer\": {id}, \"rows\": [0]}}\nedit.flip {{}}\n");
    s.run("script.run", &json!({"script": script})).unwrap();
    let l = s.map().layer(id.as_u64().unwrap() as u32).unwrap();
    assert!(!l.is_streamed() && l.dataset.features.len() == 2);
    assert_eq!(slid_sides(l), ["right"]);
    drop(s);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A line drawn the other way in an offline map keeps its label on its side in all three once synced: the
/// source map, the open offline map, and the area's own copy, which the next offline map is opened from.
#[test]
fn a_flip_come_home_keeps_the_offline_areas_label_on_its_side() {
    let mut s = slid_labels(&[json!([[0, 0], [10, 0]])]);
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
    s.run("offline.download", &json!({"name": "A", "extent": [-1, -1, 11, 1]})).unwrap();
    s.run("offline.open", &json!({"name": "A"})).unwrap();
    s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
    s.run("edit.flip", &json!({})).unwrap();
    s.run("offline.sync", &json!({"name": "A"})).unwrap();
    let sides: Vec<_> = s.project.maps.iter().filter_map(|m| m.layer_by_name("Trails")).map(slid_sides).collect();
    assert_eq!(sides, [["right"], ["right"]], "the maps");
    assert_eq!(slid_sides(s.project.offline_areas[0].data.layer_by_name("Trails").unwrap()), ["right"], "the area");
}

/// A label moved along its line becomes an annotation beside the line, where the map drew it, and
/// says so; while its class places labels otherwise, its place on the line isn't used.
#[test]
fn a_label_moved_along_its_line_converts_where_it_is_drawn() {
    for (position, beside) in [("curved", true), ("parallel", true), ("above", false)] {
        let mut s = Session::new(Project::default());
        s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
        let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
        s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
        s.run("labels.field", &json!({"layer": "Trails", "field": "name"})).unwrap();
        s.run("labels.placement", &json!({"layer": "Trails", "position": "curved", "lineOffset": 4})).unwrap();
        s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.75, "side": "right"})).unwrap();
        s.run("labels.placement", &json!({"layer": "Trails", "position": position})).unwrap();
        s.run("layer.zoomTo", &json!({"layer": "Trails"})).unwrap();
        let mark = s.notice_mark();
        s.run("labels.convert", &json!({"layer": "Trails"})).unwrap();
        let said = s.notices_since(mark).iter().any(|n| n.text.contains("moved along their lines are now upright points where they were"));
        assert_eq!(said, beside, "{position}");
        let lost: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| (n.loss(), n.text.to_string())).collect();
        if beside {
            assert!(
                matches!(&lost[..], [(Some(rustgis_data::loss::LossCode::ChangedPosition), t)] if t.contains(": 1 label(s)")),
                "{lost:?}"
            );
        } else {
            assert!(lost.is_empty(), "{lost:?}");
        }
        let l = s.map().layer_by_name("Trails Annotation").unwrap();
        let g = l.dataset.features.row(0).unwrap().geometry().unwrap().into_owned();
        let rustgis_data::Geometry::Point(at) = l.dataset.geometry_to_lonlat(&g).unwrap().into_owned() else { panic!("a point") };
        if beside {
            assert!((at.x - 7.5).abs() < 0.2 && at.y < -0.02 && at.y > -1.5, "{position}: {at:?}");
        } else {
            // (At the line's middle vertex, as one never moved.)
            assert!((at.x - 10.0).abs() < 0.5, "{position}: {at:?}");
        }
        // Moved by hand, it stays where it is put; one its class placed isn't moved.
        let moved = &l.labels.default.moved;
        assert_eq!(moved.len(), usize::from(beside), "{position}");
        assert!(moved.iter().all(|m| m.line.is_none() && (m.at[0] - at.x).hypot(m.at[1] - at.y) < 1e-6), "{position}: {moved:?}");
    }
}

/// With labels paused, a label moved along its line becomes an annotation on the line as it is now,
/// not where the line was when the label was moved.
#[test]
fn a_label_moved_along_an_edited_line_converts_onto_the_line() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
    s.run("labels.field", &json!({"layer": "Trails", "field": "name"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.75, "side": "right"})).unwrap();
    let id = s.map().layer_by_name("Trails").unwrap().id;
    let north = rustgis_data::Geometry::Line(vec![vec![rustgis_data::Coord::new(0.0, 4.0), rustgis_data::Coord::new(10.0, 4.0)]]);
    let layer = s.map_mut().layer_mut(id).unwrap();
    layer.dataset.features.set_geometry(0, Some(north), &mut rustgis_data::ZmDrops::default());
    layer.touch_geometry();
    s.run("labels.pause", &json!({"on": true})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.convert", &json!({"layer": "Trails"})).unwrap();
    let said: Vec<String> =
        s.notices_since(mark).iter().map(|n| n.text.to_string()).filter(|n| n.contains("moved along their lines")).collect();
    assert!(said.len() == 1 && said[0].contains("on the lines themselves"), "{said:?}");
    let l = s.map().layer_by_name("Trails Annotation").unwrap();
    let g = l.dataset.features.row(0).unwrap().geometry().unwrap().into_owned();
    let rustgis_data::Geometry::Point(at) = l.dataset.geometry_to_lonlat(&g).unwrap().into_owned() else { panic!("a point") };
    assert!((at.x - 7.5).abs() < 0.01 && (at.y - 4.0).abs() < 0.01, "{at:?}");
}

/// Given a place with its share of the line, as the map gives one it found on the line drawn (bent on
/// the globe), a label is kept at that place, not taken onto the straight line between its ends.
#[test]
fn a_place_given_with_its_share_is_kept_as_it_is() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[-60, 50], [60, 50]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line, "attributes": {"name": "Ridge"}})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    let p = json!({"layer": "Trails", "row": 0, "to": [30, 64.2], "along": 0.7, "side": "left"});
    let r = s.run("labels.move", &p).unwrap();
    assert_eq!(r["at"], json!([30.0, 64.2]), "{r}");
    assert!((r["line"]["along"].as_f64().unwrap() - 0.75).abs() < 1e-6, "{r}");
}
