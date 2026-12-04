//! A halo a file gives that can't be read is left at its defaults and said (#3722).

use super::*;
use rustgis_data::loss::LossCode;

const KINDS: [(&str, &str); 4] = [("text", "Text"), ("scaleBar", "ScaleBar"), ("northArrow", "NorthArrow"), ("legend", "Legend")];

/// A map layout with one element of `kind`, its halo on; the element's id.
fn haloed(kind: &str) -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": kind, "halo": true})).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The translation key of the notice, from its start.
const KEY: &str = "{n} layout element(s) had halo settings";

fn is_translatable(n: &crate::Notice) -> bool {
    n.translated(|key, _| key.to_string()).is_some_and(|key| key.starts_with(KEY))
}

/// How many dropped-value notices name a halo and the layout it is in.
fn said<'a>(notices: impl IntoIterator<Item = &'a crate::Notice>) -> usize {
    notices
        .into_iter()
        .filter(|n| {
            n.loss() == Some(LossCode::DroppedValue) && n.text.contains("halo") && n.text.ends_with("(in \"Layout\")") && is_translatable(n)
        })
        .count()
}

/// The saved halo `value` in place of element `id`'s, read as a layout, imported and opened with
/// its project: what is kept, what the repairs count and how often each read says it.
fn read(kind: (&str, &str), value: Value) -> (Value, usize, usize, usize, usize) {
    let (mut s, id) = haloed(kind.0);
    let set = |layout: &mut Value| {
        let elements = layout["elements"].as_array_mut().unwrap();
        elements.iter_mut().find(|e| e["id"] == json!(id)).unwrap()["kind"][kind.1]["halo"] = value.clone();
    };
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    set(&mut layout);
    let text = layout.to_string();
    let mut project = serde_json::to_value(&s.project).unwrap();
    set(&mut project["layouts"][0]);
    let mut layout: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
    let repairs = layout.clamp();
    let kept = serde_json::to_value(&layout.element(id as u32).unwrap().kind).unwrap()[kind.1]["halo"].clone();
    let mark = s.notice_mark();
    s.run("layout.import", &json!({"text": text})).unwrap();
    let imported = said(s.notices_since(mark));
    let opened = Session::new(Project::from_json(&project.to_string()).unwrap());
    (kept, repairs.halos_unread, repairs.elements_adjusted, imported, said(&opened.notices))
}

#[test]
fn a_halo_that_reads_says_nothing() {
    for kind in KINDS {
        assert_eq!(read(kind, Value::Null), (Value::Null, 0, 0, 0, 0), "{kind:?}");
        let on = json!({"on": true, "width": 3.0});
        assert_eq!(read(kind, on.clone()), (on, 0, 0, 0, 0), "{kind:?}");
        let nulls = json!({"on": true, "color": null, "width": null});
        assert_eq!(read(kind, nulls), (json!({"on": true, "width": 1.0}), 0, 0, 0, 0), "{kind:?}");
    }
}

#[test]
fn a_damaged_halo_is_said_on_every_element_that_takes_one() {
    for kind in KINDS {
        for (bad, kept) in [
            (json!(5), Value::Null),
            (json!("on"), Value::Null),
            (json!({"on": "yes"}), Value::Null),
            (json!({"on": true, "color": 4}), json!({"on": true, "width": 1.0})),
            (json!({"on": true, "width": "wide"}), json!({"on": true, "width": 1.0})),
            (json!({"on": true, "width": 900}), json!({"on": true, "width": 10.0})),
            (json!({"on": true, "colour": "#ffffff"}), json!({"on": true, "width": 1.0})),
        ] {
            assert_eq!(read(kind, bad.clone()), (kept, 1, 0, 1, 1), "{kind:?} {bad}");
        }
    }
}

/// The commands take `""` as the automatic colour, so a file that says it has lost nothing.
#[test]
fn an_empty_halo_colour_is_the_automatic_one() {
    for kind in KINDS {
        for empty in ["", "  "] {
            let given = json!({"on": true, "color": empty});
            assert_eq!(read(kind, given), (json!({"on": true, "width": 1.0}), 0, 0, 0, 0), "{kind:?} {empty:?}");
        }
    }
}

/// An element removed for want of its map frame is said as removed, not as a damaged halo too.
#[test]
fn a_removed_elements_damaged_halo_is_not_counted() {
    let (s, id) = haloed("scaleBar");
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let elements = layout["elements"].as_array_mut().unwrap();
    let bar = elements.iter_mut().find(|e| e["id"] == json!(id)).unwrap();
    bar["kind"]["ScaleBar"]["halo"] = json!(5);
    bar["kind"]["ScaleBar"]["frame"] = json!(999);
    let mut layout: rustgis_map::layout::Layout = serde_json::from_value(layout).unwrap();
    let repairs = layout.clamp();
    assert_eq!((repairs.elements_removed, repairs.halos_unread), (1, 0));
}

/// Several layouts are named up to three, with how many more.
#[test]
fn a_projects_damaged_halos_are_counted_across_its_layouts() {
    let mut s = world();
    for name in ["A", "B", "C", "D"] {
        s.run("layout.new", &json!({"name": name, "template": "map"})).unwrap();
        s.run("layout.addElement", &json!({"kind": "legend", "halo": true})).unwrap();
    }
    let mut project = serde_json::to_value(&s.project).unwrap();
    for layout in project["layouts"].as_array_mut().unwrap() {
        let elements = layout["elements"].as_array_mut().unwrap();
        let legend = elements.iter_mut().rfind(|e| e["kind"].get("Legend").is_some()).unwrap();
        legend["kind"]["Legend"]["halo"] = json!(5);
    }
    let opened = Session::new(Project::from_json(&project.to_string()).unwrap());
    let said: Vec<&crate::Notice> = opened.notices.iter().filter(|n| is_translatable(n)).collect();
    assert_eq!(said.len(), 1, "{:?}", opened.notices.iter().map(|n| &n.text).collect::<Vec<_>>());
    assert!(said[0].text.starts_with("4 layout element(s)"), "{}", said[0].text);
    assert!(said[0].text.ends_with(r#"(in "A", "B", "C" and 1 more)"#), "{}", said[0].text);
}
