//! A colour gradient along a line stroke (#2524): set by command, refused where it can't be read,
//! saved with the capability an older reader needs to refuse it.

use super::*;
use rustgis_map::{LineGradient, Rgba};

/// The fixture's gradient reads back as written, and the project requires `line-gradients` for it,
/// so an older reader refuses it rather than drawing one colour and saving it without the
/// gradient. Taken off, the project requires nothing more.
#[test]
fn a_gradient_reads_back_and_is_required() {
    let text = include_str!("../../../../schema/fixtures/line_gradients.rgis");
    let mut fixture = Project::from_json(text).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let want = LineGradient { from: Rgba::rgb(179, 229, 252), to: Rgba::new(1, 87, 155, 128) };
    assert_eq!(fixture.maps[0].layers[0].line_strokes[0].gradient, Some(want));
    let saved = serde_json::to_value(&fixture).unwrap();
    assert_eq!(saved["requires"], json!([crate::project::LINE_GRADIENTS]));
    assert_eq!(Project::from_json(&saved.to_string()).unwrap().maps[0].layers[0].line_strokes[0].gradient, Some(want));
    fixture.maps[0].layers[0].line_strokes[0].gradient = None;
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(null));
}

/// `layer.lineStrokes` takes a gradient of two colours, on the layer or on one class, and refuses
/// one it can't read whole, naming the stroke and leaving the layer as it was.
#[test]
fn line_strokes_take_a_gradient() {
    let mut s = Session::new(crate::sample::world_project());
    let needs = |s: &Session| s.project.required_capabilities().contains(&crate::project::LINE_GRADIENTS);
    let rivers = |g: Value| json!({"layer": "Rivers", "strokes": [{"width": 1}, {"gradient": g}]});
    s.run("layer.lineStrokes", &rivers(json!({"from": "#ff0000", "to": "#0000FF80"}))).unwrap();
    let got = |s: &Session| s.map().layer_by_name("Rivers").unwrap().line_strokes.get(1).and_then(|st| st.gradient);
    let want = LineGradient { from: Rgba::rgb(255, 0, 0), to: Rgba::new(0, 0, 255, 128) };
    assert_eq!(got(&s), Some(want));
    assert!(needs(&s));
    let whole = "stroke 2: gradient: an object, such as {\"from\": \"#FFD54F\", \"to\": \"#B71C1C\"}";
    for (g, says) in [
        (json!({"from": "#FF0000"}), "stroke 2: gradient: to must be #RRGGBB or #RRGGBBAA"),
        (json!({"from": null, "to": "#FF0000"}), "stroke 2: gradient: from must be #RRGGBB or #RRGGBBAA"),
        (json!({"from": "red", "to": "#FF0000"}), "stroke 2: gradient: from must be #RRGGBB or #RRGGBBAA"),
        (json!({"from": "#FF0000", "to": 255}), "stroke 2: gradient: to must be #RRGGBB or #RRGGBBAA"),
        (json!("#FF0000"), whole),
        (json!(false), whole),
    ] {
        assert_eq!(s.run("layer.lineStrokes", &rivers(g.clone())).unwrap_err().to_string(), says, "{g}");
        assert_eq!(got(&s), Some(want), "{g}");
    }
    s.run("layer.lineStrokes", &rivers(Value::Null)).unwrap();
    assert_eq!((got(&s), needs(&s)), (None, false));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(got(&s), Some(want));
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": []})).unwrap();

    let field = s.map().layer_by_name("Rivers").unwrap().dataset.fields[0].name.clone();
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": field})).unwrap();
    assert!(!needs(&s));
    let class = json!({"layer": "Rivers", "other": true, "strokes": [{"gradient": {"from": "#FF0000", "to": "#0000FF"}}]});
    s.run("layer.lineStrokes", &class).unwrap();
    assert!(needs(&s), "a class's own");
}

/// A web style, layer, map or scene draws a line as one stroke in its symbol's colour: each says
/// once which line layers have stacked strokes, theirs or a class's, that aren't in it, and nothing
/// for a line layer without any or one switched off in a map.
#[test]
fn web_shares_say_the_stacked_strokes_they_leave_out() {
    let mut s = Session::new(crate::sample::world_project());
    let dir = std::env::temp_dir().join(format!("rustgis-stroke-shares-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said = |s: &mut Session, kind: &str| {
        let mark = s.notice_mark();
        s.run(&format!("share.{kind}"), &json!({"layer": "Rivers", "path": dir.join(kind)})).unwrap();
        let coded = |n: &&crate::Notice| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedStyle);
        // What the window translates: said by template.
        assert!(s.notices_since(mark).iter().filter(coded).all(|n| n.localized.is_some()));
        s.notices_since(mark).iter().filter(coded).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let all = [("webStyle", "web style"), ("webLayer", "web layer"), ("webMap", "web map"), ("webScene", "web scene")];
    for (kind, _) in all {
        assert_eq!(said(&mut s, kind), Vec::<String>::new(), "{kind}: no stacked strokes");
    }
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"gradient": {"from": "#FF0000", "to": "#0000FF"}}]})).unwrap();
    let text =
        |name: &str| format!("Rivers: stacked strokes aren't in the {name}, which draws each line as one stroke in its symbol's colour");
    for (kind, name) in all {
        assert_eq!(said(&mut s, kind), [text(name)], "{kind}: the layer's");
    }
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": []})).unwrap();
    let field = s.map().layer_by_name("Rivers").unwrap().dataset.fields[0].name.clone();
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": field})).unwrap();
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "other": true, "strokes": [{"width": 4}, {"width": 2}]})).unwrap();
    for (kind, name) in all {
        assert_eq!(said(&mut s, kind), [text(name)], "{kind}: a class's");
    }
    // Two layers in one notice; one switched off isn't in a map.
    let roads = s.map().layer_by_name("Rivers").unwrap().dataset.clone();
    let id = s.map_mut().add_dataset(roads);
    let l = s.map_mut().layer_mut(id).unwrap();
    (l.name, l.line_strokes) = ("Roads".into(), vec![rustgis_map::LineStroke::default(); 2]);
    let both = said(&mut s, "webMap");
    assert_eq!(both.len(), 1, "{both:?}");
    assert!(both[0].starts_with("Roads, Rivers: stacked strokes aren't in the web map, which draws"), "{both:?}");
    s.map_mut().layer_mut(id).unwrap().visible = false;
    for (kind, name) in [("webMap", "web map"), ("webScene", "web scene")] {
        assert_eq!(said(&mut s, kind), [text(name)], "{kind}: one switched off");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Keys a gradient doesn't read are said, and so is one given to markers, which don't take it:
/// once, not with every later change of the stroke. A gradient drawn whole says nothing.
#[test]
fn unread_keys_and_undrawn_gradients_are_said() {
    let mut s = Session::new(crate::sample::world_project());
    let mut said = |stroke: Value| {
        let mark = s.notice_mark();
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [stroke]})).unwrap();
        // What the window translates, but for the count: said by template.
        assert!(s.notices_since(mark).iter().filter(|n| n.text.contains("stroke(s)")).all(|n| n.localized.is_some()));
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let g = json!({"from": "#FF0000", "to": "#0000FF"});
    assert_eq!(said(json!({"gradient": g})), Vec::<String>::new());
    let typo = json!({"gradient": {"from": "#FF0000", "to": "#0000FF", "middle": "#00FF00"}});
    assert_eq!(said(typo), ["layer.lineStrokes gradient ignores 'middle' (it reads from, to)"]);
    assert_eq!(said(json!({"width": 1})), Vec::<String>::new());
    // A colour picked for a line drawn in its gradient changes nothing on the map.
    let picked = json!({"color": "#00FF00", "gradient": g});
    assert_eq!(said(picked.clone()), ["1 stroke(s) keep a colour but aren't drawn in it: their gradient is drawn"]);
    assert_eq!(said(picked), Vec::<String>::new());
    let marked = json!({"gradient": g, "markers": {"mark": "circle"}});
    let undrawn = "1 stroke(s) drawn as markers or an arrow keep a gradient but aren't drawn with it: it applies to a line";
    assert_eq!(said(marked.clone()), [undrawn]);
    assert_eq!(said(marked.clone()), Vec::<String>::new());
    // A line drawn with one, then given markers, loses it from the map.
    said(json!({"gradient": g}));
    assert_eq!(said(marked), [undrawn]);
}

/// A stroke that stops being drawn in its gradient, or is given a colour over it, is said beside
/// another that holds the same already, as a copy does.
#[test]
fn a_copy_does_not_hide_what_its_twin_loses() {
    let mut s = Session::new(crate::sample::world_project());
    let mut said = |strokes: Value| {
        let mark = s.notice_mark();
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let g = json!({"from": "#FF0000", "to": "#0000FF"});
    let line = json!({"gradient": g});
    let marked = json!({"gradient": g, "markers": {"mark": "circle"}});
    let arrow = json!({"gradient": g, "arrow": {}});
    let undrawn = "1 stroke(s) drawn as markers or an arrow keep a gradient but aren't drawn with it: it applies to a line";
    assert_eq!(said(json!([line, line])), Vec::<String>::new());
    assert_eq!(said(json!([line, marked])), [undrawn]);
    assert_eq!(said(json!([marked, line])), Vec::<String>::new(), "swapped");
    assert_eq!(said(json!([marked, arrow])), [undrawn]);
    let picked = json!({"color": "#00FF00", "gradient": g});
    let unseen = "1 stroke(s) keep a colour but aren't drawn in it: their gradient is drawn";
    said(json!([line, line]));
    assert_eq!(said(json!([picked, line])), [unseen]);
    assert_eq!(said(json!([line, picked])), Vec::<String>::new(), "swapped");
    assert_eq!(said(json!([picked, picked])), [unseen]);
    // A stroke added in the same call doesn't stand for the one that lost its gradient.
    let (thin, wide) = (json!({"gradient": g, "width": 1, "markers": {"mark": "circle"}}), json!({"gradient": g, "width": 5}));
    let wide_marked = json!({"gradient": g, "width": 5, "markers": {"mark": "circle"}});
    said(json!([thin, wide]));
    assert_eq!(said(json!([thin, wide_marked, {"width": 3}])), [undrawn]);
    // Nor does one removed in it, whose place the changed one takes.
    said(json!([thin, wide]));
    assert_eq!(said(json!([wide_marked])), [undrawn]);
    // A gradient given to markers beside others that hold it.
    said(json!([{"markers": {"mark": "circle"}}, marked]));
    assert_eq!(said(json!([marked, marked])), [undrawn]);
    // A gradient turned on over a stroke's own colour, then one of its ends picked: the colour isn't
    // what was given.
    said(json!([{"color": "#00FF00"}]));
    assert_eq!(said(json!([picked])), Vec::<String>::new(), "turned on");
    let other_end = json!({"color": "#00FF00", "gradient": {"from": "#FF0000", "to": "#FFFF00"}});
    assert_eq!(said(json!([other_end])), Vec::<String>::new(), "an end picked");
}

/// Strokes added, moved or removed round one that keeps what it isn't drawn with, or a change of its
/// width, say nothing: it was said when given. A copy of it, or a class's first own strokes, hold it
/// anew, which is said once.
#[test]
fn moved_strokes_dont_say_it_again_and_copies_do() {
    let mut s = Session::new(crate::sample::world_project());
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "graduated", "field": "scalerank"})).unwrap();
    let g = json!({"from": "#FF0000", "to": "#0000FF"});
    let fading = json!({"color": "#00FF00", "gradient": g});
    let marked = json!({"gradient": g, "markers": {"mark": "circle"}});
    let unseen = "1 stroke(s) keep a colour but aren't drawn in it: their gradient is drawn";
    let undrawn = "1 stroke(s) drawn as markers or an arrow keep a gradient but aren't drawn with it: it applies to a line";
    let (plain, other) = (json!({"color": "#333333"}), json!({"color": "#333333", "width": 5}));
    let lettered = json!({"gradient": g, "markers": {"char": "A", "font": "Arial"}});
    for (kept, text) in [(fading, unseen), (marked, undrawn), (lettered, undrawn)] {
        let mut wider = kept.clone();
        wider["width"] = json!(4);
        let mut widest = kept.clone();
        widest["width"] = json!(6);
        let calls = [
            (json!({"strokes": [plain, kept]}), true),
            (json!({"strokes": [other, kept]}), false),
            (json!({"strokes": [other, kept, plain]}), false),
            (json!({"strokes": [kept, other, plain]}), false),
            (json!({"strokes": [kept]}), false),
            (json!({"strokes": [wider]}), false),
            (json!({"strokes": [wider, wider]}), true),
            (json!({"strokes": [kept, wider]}), false),
            // One moved to the place of one that is changed.
            (json!({"strokes": [wider, widest]}), false),
            (json!({"index": 0, "strokes": [wider]}), true),
            (json!({"index": 0, "strokes": [kept]}), false),
        ];
        for (mut call, said) in calls {
            call["layer"] = json!("Rivers");
            let mark = s.notice_mark();
            s.run("layer.lineStrokes", &call).unwrap();
            let want: Vec<&str> = if said { vec![text] } else { Vec::new() };
            assert_eq!(s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>(), want, "{call}");
        }
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "index": 0, "strokes": []})).unwrap();
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": []})).unwrap();
    }
    // A cap too, which markers don't draw with.
    let capped = json!({"cap": "flat", "markers": {"mark": "circle"}});
    let wider = json!({"cap": "flat", "width": 4, "markers": {"mark": "circle"}});
    let widest = json!({"cap": "flat", "width": 6, "markers": {"mark": "circle"}});
    let reset = json!({"markers": {"mark": "circle"}});
    let wide_reset = json!({"width": 4, "markers": {"mark": "circle"}});
    let flat_line = json!({"cap": "flat"});
    let calls = [
        (json!({"strokes": [capped]}), true),
        (json!({"strokes": [plain, capped]}), false),
        (json!({"strokes": [capped, plain]}), false),
        (json!({"strokes": [capped, plain, capped]}), true),
        (json!({"strokes": [plain, capped]}), false),
        // Changed at its place, and a stroke added.
        (json!({"strokes": [plain, wider, plain]}), false),
        // Resetting cap to round while appending or removing another stroke still notifies.
        (json!({"strokes": [capped]}), true),
        (json!({"strokes": [reset, plain]}), true),
        (json!({"strokes": [capped, plain]}), true),
        (json!({"strokes": [reset]}), true),
        // Inserting a default marker stroke before a moved capped stroke does not notify.
        (json!({"strokes": [capped]}), true),
        (json!({"strokes": [reset, capped]}), false),
        // One moved to the place of one that is changed: its cap kept, then left out.
        (json!({"strokes": [capped, wider]}), true),
        (json!({"strokes": [wider, widest]}), false),
        (json!({"strokes": [widest, reset]}), true),
        // One removed, another moved, and one made wider: it isn't taken for the one removed.
        (json!({"strokes": [flat_line, plain, reset]}), false),
        (json!({"strokes": [plain, wide_reset]}), false),
        (json!({"index": 0, "strokes": [capped]}), true),
    ];
    for (mut call, want) in calls {
        call["layer"] = json!("Rivers");
        let mark = s.notice_mark();
        s.run("layer.lineStrokes", &call).unwrap();
        let said = s.notices_since(mark);
        assert_eq!(said.len(), usize::from(want), "{call}: {said:?}");
        assert!(said.iter().all(|n| n.text.starts_with("1 stroke(s)") && n.text.contains("a cap, join or dash")), "{said:?}");
    }
}

/// QGIS's interpolated line comes in as a stroke that fades, by a style and by a project, which then
/// require `line-gradients`; on a layer of polygons it is said that it doesn't fade.
#[test]
fn a_qgis_interpolated_line_fades() {
    let ramp = r##"<Option name="color_ramp_shader" type="Map"><Option name="color_ramp_shader_items_list" type="List">
        <Option type="Map"><Option name="color" value="255,0,0,255"/><Option name="value" value="0"/></Option>
        <Option type="Map"><Option name="color" value="0,0,255,255"/><Option name="value" value="1"/></Option></Option></Option>"##;
    let end = |name: &str, v: u8| {
        format!(
            r#"<Option name="{name}" type="Map"><Option name="active" value="true"/><Option name="expression" value="{v}"/><Option name="type" value="3"/></Option>"#
        )
    };
    let renderer = format!(
        r#"<renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1"><layer class="InterpolatedLine" enabled="1">
        <Option type="Map">{ramp}<Option name="coloring_method" value="1"/><Option name="line_width" value="1"/></Option>
        <data_defined_properties><Option type="Map"><Option name="properties" type="Map">{}{}</Option></Option></data_defined_properties>
        </layer></symbol></symbols></renderer-v2>"#,
        end("lineStartColorValue", 0),
        end("lineEndColorValue", 1)
    );
    let want = Some(LineGradient { from: Rgba::rgb(255, 0, 0), to: Rgba::rgb(0, 0, 255) });
    let needs = |s: &Session| s.project.required_capabilities().contains(&crate::project::LINE_GRADIENTS);
    let note = "which draw only on a line layer";

    let mut s = Session::new(crate::sample::world_project());
    let qml = format!("<qgis>{renderer}</qgis>");
    let r = s.run("style.importQgis", &json!({"layer": "Rivers", "text": qml})).unwrap();
    assert!(!r["notes"].to_string().contains("interpolated"), "{r}");
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().line_strokes[0].gradient, want);
    assert!(needs(&s));
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml})).unwrap();
    assert!(r["notes"].to_string().contains(note), "{r}");

    let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data/sample.gpkg");
    let layer = |name: &str, table: &str| {
        format!(
            r#"<maplayer type="vector"><id>{name}</id><layername>{name}</layername><provider>ogr</provider>
            <datasource>{}|layername={table}</datasource>{renderer}</maplayer>"#,
            data.display()
        )
    };
    let qgs = format!(
        r#"<qgis version="3.40.5"><projectlayers>{}{}</projectlayers></qgis>"#,
        layer("flows", "lines"),
        layer("areas", "polygons")
    );
    let path = temp_path("interpolated-flows.qgs");
    std::fs::write(&path, qgs).unwrap();
    let mut s = Session::new(crate::sample::world_project());
    let r = s.run("project.importQgis", &json!({"path": path})).unwrap();
    let _ = std::fs::remove_file(&path);
    assert_eq!(s.map().layer_by_name("flows").unwrap_or_else(|| panic!("{r}")).line_strokes[0].gradient, want);
    assert!(needs(&s));
    assert_eq!(r.to_string().matches(note).count(), 1, "{r}");
}

/// The fixture's gradient expression reads back as written, and the project requires
/// `line-gradient-expressions` for it, so an older reader refuses it rather than drawing every line
/// alike and saving it without the expression.
#[test]
fn a_gradient_expression_reads_back_and_is_required() {
    let text = include_str!("../../../../schema/fixtures/line_gradient_expressions.rgis");
    let mut fixture = Project::from_json(text).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let kept = |p: &Project| p.maps[0].layers[0].symbol_by.gradient_to.clone();
    let want = Some("if(@map_scale > 1e6, '#E53935', '#1E88E5')".to_string());
    assert_eq!(kept(&fixture), want);
    let saved = serde_json::to_value(&fixture).unwrap();
    assert_eq!(saved["requires"], json!([crate::project::LINE_GRADIENTS, crate::project::LINE_GRADIENT_EXPRESSIONS]));
    assert_eq!(kept(&Project::from_json(&saved.to_string()).unwrap()), want);
    // So does a layer file.
    let file = crate::project::layer_file_bytes(&fixture.maps[0].layers[0]).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&file).unwrap()["requires"], saved["requires"]);
    fixture.maps[0].layers[0].symbol_by.gradient_to = None;
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!([crate::project::LINE_GRADIENTS]));
}
