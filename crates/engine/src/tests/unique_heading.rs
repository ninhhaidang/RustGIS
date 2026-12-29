//! The heading over Unique Values' classes in the Layers pane (`layer.symbology`'s `heading`,
//! #2549): set and removed with the classes left as they are, kept in projects and style files,
//! which then require `unique-heading`.

use super::*;
use rustgis_map::Renderer;

const BY: &str = "CASE WHEN pop_max >= 10000000 THEN 'mega' ELSE 'city' END";

fn cities(s: &Session) -> &Renderer {
    &s.map().layer_by_name("Cities").unwrap().renderer
}

fn run(s: &mut Session, params: Value) -> Result<Value, String> {
    let mut p = json!({"layer": "Cities", "type": "unique"});
    p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
    s.run("layer.symbology", &p)
}

/// `r` without its heading, to compare the rest.
fn unheaded(r: &Renderer) -> Renderer {
    let mut r = r.clone();
    if let Renderer::Unique { heading, .. } = &mut r {
        *heading = None;
    }
    r
}

fn requires(s: &mut Session) -> Option<Value> {
    let (text, _) = s.project.saved_text(None).unwrap();
    serde_json::from_str::<Value>(&text).unwrap().get("requires").cloned()
}

/// A heading given alone changes nothing else: a class the rows don't give (one an expression has
/// only at some map scales) stays, as do the colours. Null and blank remove it, each one undo step.
#[test]
fn a_heading_given_alone_leaves_the_classes_as_they_are() {
    let mut s = world();
    run(&mut s, json!({"expression": BY})).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let l = s.map_mut().layer_mut(id).unwrap();
    let Renderer::Unique { classes, .. } = &mut l.renderer else { panic!() };
    let symbol = rustgis_map::Symbol { fill: rustgis_map::Rgba::rgb(1, 2, 3), ..classes[0].1 };
    classes.push(("only near".into(), symbol));
    let before = cities(&s).clone();
    let depth = s.undo_depth();
    run(&mut s, json!({"heading": "  Cities\nby size ", "ramp": null})).unwrap();
    assert_eq!(cities(&s).heading(), Some("Cities by size"), "on one line");
    assert_eq!(unheaded(cities(&s)), before);
    for none in [json!(null), json!(""), json!(" \t ")] {
        run(&mut s, json!({"heading": none})).unwrap();
        assert_eq!(cities(&s), &before, "{none}");
        s.undo();
        assert_eq!(cities(&s).heading(), Some("Cities by size"), "{none}: undone");
    }
    assert_eq!(s.undo_depth(), depth + 1);
}

/// With other settings the classes are made anew: the heading stays while the field or expression
/// does, unless another is given with them; a new field or expression starts without one.
#[test]
fn a_heading_stays_while_the_field_or_expression_does() {
    let mut s = world();
    // On a layer of one symbol, it makes the classes too.
    run(&mut s, json!({"expression": BY, "heading": "Size"})).unwrap();
    assert_eq!((cities(&s).expression(), cities(&s).heading()), (Some(BY), Some("Size")));
    run(&mut s, json!({"ramp": "Ember"})).unwrap();
    assert_eq!(cities(&s).heading(), Some("Size"));
    run(&mut s, json!({"ramp": "Harbour", "heading": "How big"})).unwrap();
    assert_eq!((cities(&s).expression(), cities(&s).heading()), (Some(BY), Some("How big")));
    // A null expression goes back to a field, though a heading is given.
    run(&mut s, json!({"expression": null, "heading": "By field"})).unwrap();
    assert_eq!((cities(&s).expression(), cities(&s).heading()), (None, Some("By field")));
    run(&mut s, json!({"expression": BY})).unwrap();
    assert_eq!(cities(&s).heading(), None);
}

/// What isn't text, is too long or goes with another symbology is refused, and nothing changes.
#[test]
fn a_heading_that_cant_be_kept_is_refused() {
    let mut s = world();
    run(&mut s, json!({"expression": BY, "heading": "é".repeat(200)})).unwrap();
    let (before, depth) = (cities(&s).clone(), s.undo_depth());
    assert_eq!(before.heading().map(|h| h.chars().count()), Some(200));
    for (bad, says) in [
        (json!({"heading": "é".repeat(201)}), "heading is at most 200 characters; this one has 201"),
        (json!({"heading": 5}), "heading is text"),
        (json!({"heading": false}), "heading is text"),
        (json!({"heading": ["a"]}), "heading is text"),
        (json!({"type": "graduated", "field": "pop_max", "heading": "Size"}), "heading goes with Unique Values (type unique)"),
        (json!({"type": "single", "heading": "Size"}), "heading goes with Unique Values (type unique)"),
    ] {
        assert_eq!(run(&mut s, bad.clone()).unwrap_err(), says, "{bad}");
    }
    assert_eq!((cities(&s), s.undo_depth()), (&before, depth));
    run(&mut s, json!({"type": "single", "heading": null})).unwrap();
}

/// A project, a layer file and a style file carry it and require a reader that keeps it; without
/// one they require nothing.
#[test]
fn a_heading_is_saved_in_projects_and_style_files() {
    let mut s = world();
    run(&mut s, json!({"expression": BY})).unwrap();
    assert_eq!(requires(&mut s), None);
    run(&mut s, json!({"heading": "Size"})).unwrap();
    assert_eq!(requires(&mut s), Some(json!(["unique-heading"])));
    let (text, _) = s.project.saved_text(None).unwrap();
    let mut reopened = Session::new(Project::from_json(&text).unwrap());
    assert!(reopened.project.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(cities(&reopened), cities(&s));

    let file = |s: &mut Session, kind: &str| {
        let (_, bytes) = crate::cmd::items::item_bytes(s, kind, &json!({"layer": "Cities"})).unwrap();
        String::from_utf8(bytes).unwrap()
    };
    let layer: Value = serde_json::from_str(&file(&mut s, "layer")).unwrap();
    assert_eq!(layer["requires"], json!(["unique-heading"]));
    s.run("style.new", &json!({"layer": "Cities", "name": "By size"})).unwrap();
    let styles = file(&mut s, "styles");
    assert_eq!(serde_json::from_str::<Value>(&styles).unwrap()["requires"], json!(["unique-heading"]));
    // So does a saved step whose inline text brings one.
    for (command, text) in [
        ("style.add", &styles),
        ("style.import", &text),
        ("layer.addLayerFile", &file(&mut s, "layer")),
        ("map.import", &file(&mut s, "map")),
        ("project.openText", &text),
    ] {
        let needs = |text: &str| crate::project::capabilities::commands_capabilities([(command, &json!({"text": text}))]);
        assert!(needs(text).contains(&"unique-heading"), "{command}");
        let without = text.replace("\"heading\"", "\"heading_was\"").replace("\"unique-heading\"", "");
        assert!(!needs(&without).contains(&"unique-heading"), "{command} without one");
    }

    // Added to another project and applied, by name.
    let mut other = world();
    other.run("style.add", &json!({"text": styles})).unwrap();
    assert_eq!(requires(&mut other), Some(json!(["unique-heading"])), "in a saved style alone");
    other.run("style.apply", &json!({"layer": "Cities", "name": "By size"})).unwrap();
    assert_eq!(cities(&other).heading(), Some("Size"));
}

/// The fixture reads back as saved, saying nothing.
#[test]
fn the_unique_heading_fixture_opens_with_its_heading() {
    let mut p = Project::from_json(include_str!("../../../../schema/fixtures/unique_heading.rgis")).unwrap();
    assert!(p.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(p.map().layers[0].renderer.heading(), Some("Suscetibilidade"));
    assert_eq!(serde_json::to_value(&p).unwrap()["requires"], json!(["unique-heading"]));
}
