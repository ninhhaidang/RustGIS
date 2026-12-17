//! A label class's priority field (#4826): how `labels.placement` sets it, how a project keeps it,
//! what requires `label-priority` and what removes it.

use super::*;
use rustgis_data::loss::LossCode;

/// The Default class's priority, and whether its lower value wins.
fn priority(s: &Session, layer: &str) -> (Option<String>, bool) {
    let c = &s.map().layer_by_name(layer).unwrap().labels.default;
    (c.priority.clone(), c.priority_reversed)
}

fn place(s: &mut Session, params: serde_json::Value) -> Result<(), String> {
    let mut p = json!({"layer": "Cities"});
    p.as_object_mut().unwrap().extend(params.as_object().unwrap().clone());
    s.run("labels.placement", &p).map(|_| ())
}

fn coded(s: &Session, mark: u64, code: LossCode) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
}

fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn a_class_takes_a_priority_field() {
    let mut s = world();
    assert_eq!(priority(&s, "Cities"), (None, false));
    let mark = s.notice_mark();
    place(&mut s, json!({"priorityField": "POP_MAX"})).unwrap();
    assert_eq!(priority(&s, "Cities"), (Some("\"pop_max\"".into()), false), "the field's own name");
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    place(&mut s, json!({"priorityReversed": true})).unwrap();
    assert_eq!(priority(&s, "Cities"), (Some("\"pop_max\"".into()), true));
    place(&mut s, json!({"priorityField": " pop_max / 2 "})).unwrap();
    assert_eq!(priority(&s, "Cities"), (Some("pop_max / 2".into()), true), "an expression as given, the order kept");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(priority(&s, "Cities").0.as_deref(), Some("\"pop_max\""), "undoes");
    for none in [json!(null), json!(" ")] {
        place(&mut s, json!({"priorityField": "pop_max", "priorityReversed": true})).unwrap();
        place(&mut s, json!({"priorityField": none})).unwrap();
        assert_eq!(priority(&s, "Cities"), (None, false), "{none}: off, and no order left for the next one");
    }
    // Refused, changing nothing.
    place(&mut s, json!({"priorityField": "pop_max"})).unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    for (bad, says) in [
        (json!({"priorityField": 5}), "priorityField is a field's name or an expression, or null for none"),
        (json!({"priorityField": "gone"}), "gone"),
        (json!({"priorityField": "pop_max +"}), "priorityField"),
        (json!({"priorityField": "name"}), "gives no number"),
        (json!({"priorityReversed": "yes"}), "priorityReversed must be true or false"),
        (json!({"priorityField": null, "priorityReversed": true}), "priorityReversed needs a priorityField"),
    ] {
        let e = place(&mut s, bad.clone()).unwrap_err();
        assert!(e.contains(says), "{bad}: {e}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{bad}");
    }
    // The class named, not Default, and a lock holds, as for a weight.
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big"})).unwrap();
    place(&mut s, json!({"priorityField": null})).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 0, callout: None, lines: 0 })]);
    place(&mut s, json!({"class": "Big", "priorityField": "pop_max"})).unwrap();
    let labels = &s.map().layer(id).unwrap().labels;
    assert_eq!((labels.default.priority.as_deref(), labels.classes[0].priority.as_deref()), (None, Some("\"pop_max\"")));
    assert!(s.map().label_lock.is_some(), "a priority keeps the lock");
}

/// A field whose name isn't a word of an expression, or is one of its keywords, is taken by name; one
/// another field shares its name with but for case is refused, as it would rank by the first.
#[test]
fn a_priority_field_is_taken_by_its_name() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let i = s.map().layer(id).unwrap().dataset.field_index("pop_max").unwrap();
    for name in ["Pop. 2022", "order", "null", "say \"pop\""] {
        s.map_mut().layer_mut(id).unwrap().dataset.fields[i].name = name.into();
        place(&mut s, json!({"priorityField": name})).unwrap();
        let by = priority(&s, "Cities").0.unwrap();
        assert_eq!(by, format!("\"{}\"", name.replace('"', "\"\"")));
        let ds = &s.map().layer(id).unwrap().dataset;
        assert_eq!(rustgis_data::query::parse_fields(&by, ds), Ok(rustgis_data::query::Expr::Field(i)), "{name}");
    }
    place(&mut s, json!({"priorityField": null})).unwrap();
    // By the whole name first: `people ` isn't `people`.
    let fields = &mut s.map_mut().layer_mut(id).unwrap().dataset.fields;
    fields[i].name = "people".into();
    let twin = fields.iter().position(|f| f.name == "name").unwrap();
    let other = fields.iter().position(|f| f.ty.is_numeric() && f.name != "people").unwrap();
    let was = std::mem::replace(&mut fields[other].name, "people ".into());
    for (name, kept) in [("people ", "\"people \""), ("people", "\"people\""), (" people", "\"people\"")] {
        place(&mut s, json!({"priorityField": name})).unwrap();
        assert_eq!(priority(&s, "Cities").0.as_deref(), Some(kept));
    }
    place(&mut s, json!({"priorityField": null})).unwrap();
    let fields = &mut s.map_mut().layer_mut(id).unwrap().dataset.fields;
    fields[other].name = was;
    fields[twin].name = "PEOPLE".into();
    for by in ["people", "people / 2"] {
        let e = place(&mut s, json!({"priorityField": by})).unwrap_err();
        assert!(e.contains("ignoring case") && e.contains("a label priority"), "{e}");
    }
    assert_eq!(priority(&s, "Cities"), (None, false));
}

/// A layer read in place isn't read whole to see that its text holds numbers: a priority by a text
/// field is kept and said; by a numeric one, only kept.
#[test]
fn a_text_priority_on_a_layer_read_in_place_is_kept_and_said_unchecked() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().dataset.windowed = true;
    for (by, unchecked) in [("name", true), ("pop_max", false)] {
        let mark = s.notice_mark();
        place(&mut s, json!({"priorityField": by})).unwrap();
        assert!(priority(&s, "Cities").0.is_some());
        assert_eq!(said(&s, mark).iter().any(|n| n.contains("it may rank none")), unchecked, "{by}: {:?}", said(&s, mark));
    }
}

/// A priority by a field converted to dates would rank none: the conversion is refused.
#[test]
fn a_priority_field_is_not_converted_to_dates() {
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "code", "type": "text"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "code", "expression": "'2022-01-01'"})).unwrap();
    let l = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(l).unwrap().labels.default.priority = Some("\"code\"".into());
    let p = json!({"layer": "Cities", "field": "code", "type": "date"});
    let e = s.run("edit.convertField", &p).unwrap_err();
    assert!(e.contains("wouldn't rank its labels by 'code' as dates"), "{e}");
    // So is one that gives the field's value through another function; one that gives a number isn't.
    for (by, refused) in [("coalesce(code, code)", true), ("case when 1 = 1 then code end", true), ("length(code)", false)] {
        s.map_mut().layer_mut(l).unwrap().labels.default.priority = Some(by.into());
        let r = s.run("edit.convertField", &p);
        assert_eq!(r.is_err(), refused, "{by}: {r:?}");
    }
}

/// A web style says it leaves the priority out, by what the layer has.
#[test]
fn a_web_style_says_the_priority_is_left_out() {
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-label-priority-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = json!({"layer": "Cities", "path": dir.join("cities.json").display().to_string()});
    for (params, lost) in [
        (json!({"layer": "Cities"}), "its label priority isn't in it."),
        (json!({"layer": "Cities", "size": "9"}), "its label expressions and priority aren't in it."),
    ] {
        place(&mut s, json!({"priorityField": "pop_max"})).unwrap();
        if params.get("size").is_some() {
            s.run("labels.by", &params).unwrap();
        }
        let mark = s.notice_mark();
        s.run("share.webStyle", &p).unwrap();
        let notes = said(&s, mark);
        assert!(notes.iter().any(|n| n.ends_with(lost)), "{lost}: {notes:?}");
        assert_eq!(coded(&s, mark, LossCode::ApproximatedStyle).len(), 1, "{notes:?}");
    }
    // A named class's alone is said too, unless the class is hidden.
    s.run("labels.by", &json!({"layer": "Cities", "size": null})).unwrap();
    place(&mut s, json!({"priorityField": null})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big"})).unwrap();
    place(&mut s, json!({"class": "Big", "priorityField": "pop_max"})).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    for visible in [true, false] {
        s.map_mut().layer_mut(id).unwrap().labels.classes[0].visible = visible;
        let mark = s.notice_mark();
        s.run("share.webStyle", &p).unwrap();
        let notes = said(&s, mark);
        assert_eq!(notes.iter().any(|n| n.ends_with("its label priority isn't in it.")), visible, "{notes:?}");
    }
    // With Default hidden or without a field the style has no labels: coded only where a class
    // that is shown loses its priority with them.
    for (shown, hidden) in [(true, true), (true, false), (false, true)] {
        let labels = &mut s.map_mut().layer_mut(id).unwrap().labels;
        (labels.classes[0].visible, labels.default.visible) = (shown, !hidden);
        labels.default.field = if hidden { "name".into() } else { String::new() };
        let mark = s.notice_mark();
        s.run("share.webStyle", &p).unwrap();
        assert!(said(&s, mark).iter().any(|n| n.contains("style has no labels")), "{:?}", said(&s, mark));
        assert_eq!(coded(&s, mark, LossCode::ApproximatedStyle).len(), usize::from(shown), "{:?}", said(&s, mark));
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Pasted onto a layer without the field it would rank nothing: Paste Symbology refuses it.
#[test]
fn a_priority_is_checked_when_the_symbology_is_pasted() {
    let mut s = world();
    let mut towns = s.map().layer_by_name("Cities").unwrap().dataset.clone();
    towns.name = "Towns".into();
    s.map_mut().add_dataset(towns);
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    s.run("layer.pasteSymbology", &json!({"layer": "Towns"})).unwrap();
    // The field only the priority reads, which the other layer hasn't.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "seats", "type": "double"})).unwrap();
    place(&mut s, json!({"priorityField": "seats"})).unwrap();
    s.run("layer.copySymbology", &json!({"layer": "Cities"})).unwrap();
    let e = s.run("layer.pasteSymbology", &json!({"layer": "Towns"})).unwrap_err();
    assert!(e.contains("seats"), "{e}");
    assert_eq!(priority(&s, "Towns"), (None, false));
}

#[test]
fn a_priority_is_saved_and_requires_label_priority() {
    let mut s = world();
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved.get("requires").is_none());
    assert!(!saved.to_string().contains("priority_reversed"), "off isn't written");
    place(&mut s, json!({"priorityField": "pop_max", "priorityReversed": true})).unwrap();
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["requires"], json!(["label-priority"]));
    let read = Session::new(Project::from_json(&saved.to_string()).unwrap());
    assert_eq!(priority(&read, "Cities"), (Some("\"pop_max\"".into()), true), "read back as saved");
    assert!(read.notices.iter().all(|n| !n.text.contains("priority")), "{:?}", read.notices);
    // The fixture reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/label_priority.rgis")).unwrap();
    let c = &fixture.maps[0].layers[0].labels.default;
    assert_eq!((c.priority.as_deref(), c.priority_reversed), (Some("\"populacao\""), true));
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["label-priority"]));
    // Kept in a saved style too, with none left on the layer.
    s.run("style.new", &json!({"layer": "Cities", "name": "Ranked"})).unwrap();
    place(&mut s, json!({"priorityField": null})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-priority"]));
}

/// A priority that isn't text, an order that isn't true or false and an expression past the bound
/// are turned off on opening, each said once.
#[test]
fn a_damaged_priority_is_said_on_opening() {
    let mut s = world();
    place(&mut s, json!({"priorityField": "pop_max"})).unwrap();
    let clean = serde_json::to_string(&s.project).unwrap();
    let kept = "\"priority\":\"\\\"pop_max\\\"\"";
    assert_eq!(clean.matches(kept).count(), 1);
    let long = format!("\"priority\":\"pop_max{}\"", " + 1".repeat(20_000));
    for (damaged, says) in [
        ("\"priority\":7", "1 label priority setting(s) that didn't read turned off"),
        ("\"priority\":[],\"priority_reversed\":\"yes\"", "2 label priority setting(s) that didn't read turned off"),
        ("\"priority\":7,\"priority_reversed\":true", "1 label priority setting(s) that didn't read turned off"),
        (long.as_str(), "label expression"),
    ] {
        let mut read = Project::from_json(&clean.replace(kept, damaged)).unwrap();
        let cities = read.maps[0].layers.iter().find(|l| l.name == "Cities").unwrap();
        assert_eq!((cities.labels.default.priority.as_deref(), cities.labels.default.priority_reversed), (None, false), "{says}");
        let notices = read.take_read_notices(&crate::project::ALL_PARTS);
        let found: Vec<_> = notices.iter().filter(|n| n.text.english().contains(says)).collect();
        assert_eq!(found.len(), 1, "{says}: {notices:?}");
        assert!(found[0].loss.is_some(), "{says}: coded");
        // Saved again, it requires nothing, and the next priority isn't reversed.
        assert!(serde_json::to_value(&read).unwrap().get("requires").is_none(), "{says}");
        let mut s = Session::new(read);
        place(&mut s, json!({"priorityField": "pop_max"})).unwrap();
        assert_eq!(priority(&s, "Cities"), (Some("\"pop_max\"".into()), false), "{says}");
    }
}

/// Deleting the field a priority reads removes the priority and says so; another's leaves it.
#[test]
fn deleting_the_priority_field_removes_the_priority() {
    let mut s = world();
    place(&mut s, json!({"priorityField": "pop_max", "priorityReversed": true})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "adm0name"})).unwrap();
    assert_eq!(priority(&s, "Cities"), (Some("\"pop_max\"".into()), true), "another field's");
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    assert_eq!(priority(&s, "Cities"), (None, false));
    let gone = "Cities: its label class Default's priority expression read the deleted field pop_max, so it is removed";
    assert_eq!(coded(&s, mark, LossCode::DroppedLabelPriority), [gone], "{:?}", said(&s, mark));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(priority(&s, "Cities"), (Some("\"pop_max\"".into()), true), "undo brings it back");
}

/// Deleting a field the priority reads with other label expressions says each in its own notice:
/// only the priority's has its code, and the others' is the plain one it is without a priority.
#[test]
fn deleting_a_field_codes_the_priority_apart_from_the_other_expressions() {
    let mut s = world();
    place(&mut s, json!({"priorityField": "pop_max"})).unwrap();
    s.run("labels.by", &json!({"layer": "Cities", "size": "pop_max", "color": "if(pop_max > 1, 'red', 'blue')"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "pop_max"})).unwrap();
    let priority = "Cities: its label class Default's priority expression read the deleted field pop_max, so it is removed";
    assert_eq!(coded(&s, mark, LossCode::DroppedLabelPriority), [priority]);
    let rest = "Cities: its label class Default's size and colour expressions read the deleted field pop_max, so they are removed";
    let plain: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_none() && n.text == rest).collect();
    assert_eq!(plain.len(), 1, "{:?}", said(&s, mark));
}

/// A saved priority by a field the layer doesn't have is kept, and said once on opening and when
/// labels that were off are turned on, as a callout line's fields are; one that reads is not.
#[test]
fn a_saved_priority_by_a_missing_field_is_kept_and_said() {
    let mut s = world();
    place(&mut s, json!({"priorityField": "pop_max"})).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    for (by, on, n) in [("\"pop_max\"", true, 0), ("\"gone\"", true, 1), ("\"gone\"", false, 0)] {
        let labels = &mut s.map_mut().layer_mut(id).unwrap().labels;
        (labels.default.priority, labels.enabled) = (Some(by.into()), on);
        let mut open = Session::new(Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap());
        assert_eq!(priority(&open, "Cities").0.as_deref(), Some(by), "kept");
        assert_eq!(coded(&open, 0, LossCode::DroppedLabelPriority).len(), n, "{by}, labels on: {on}: {:?}", said(&open, 0));
        if !on {
            let mark = open.notice_mark();
            open.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
            assert_eq!(coded(&open, mark, LossCode::DroppedLabelPriority).len(), 1, "{:?}", said(&open, mark));
        }
    }
}

/// A style put on a layer its priority can't rank leaves the priority out, with a code; on one it
/// can, it stays.
#[test]
fn a_style_leaves_out_a_priority_the_layer_cannot_rank_by() {
    let mut s = world();
    place(&mut s, json!({"priorityField": "pop_max", "priorityReversed": true})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "ranked"})).unwrap();
    for (by, kept) in [("\"pop_max\"", true), ("\"elsewhere\"", false), ("\"name\"", false)] {
        s.project.styles[0].labels.default.priority = Some(by.into());
        let mark = s.notice_mark();
        s.run("style.apply", &json!({"layer": "Cities", "name": "ranked"})).unwrap();
        assert_eq!(priority(&s, "Cities"), (kept.then(|| by.to_string()), kept));
        let notes = coded(&s, mark, LossCode::DroppedLabelPriority);
        assert_eq!(notes.len(), usize::from(!kept), "{by}: {notes:?}");
        assert!(notes.iter().all(|n| n.starts_with("1 label class(es) in style ranked")), "{notes:?}");
    }
}

/// The annotations Convert To Annotation makes have none of the fields, so no priority.
#[test]
fn annotations_keep_no_priority() {
    let mut s = world();
    place(&mut s, json!({"priorityField": "pop_max", "priorityReversed": true})).unwrap();
    let r = s.run("labels.convert", &json!({"layer": "Cities"})).unwrap();
    let id = u32::try_from(r["layer"].as_u64().unwrap()).unwrap();
    let l = s.map().layers.iter().find(|l| l.id == id).unwrap();
    assert!(l.labels.in_order().all(|c| c.priority.is_none() && !c.priority_reversed));
}

/// On a refreshed layer too large to read whole for the check, a priority that gives no number for
/// the features read is said, without a loss code: a later one might.
#[test]
fn a_service_refresh_says_a_priority_it_could_not_check_whole() {
    use super::ogc_server::{ITEMS, Server, fixture_features};
    let server = Server::group_fixture();
    let features = |value: Value, n: usize| {
        let mut doc: Value = serde_json::from_str(fixture_features()).unwrap();
        doc["features"][0]["properties"] = json!({"name": "Place", "value": value});
        let one = doc["features"][0].clone();
        doc["features"] = Value::Array(vec![one; n]);
        doc.to_string()
    };
    server.set(ITEMS, &features(json!(12), 1));
    let mut s = Session::new(Project::default());
    let group = s.run("service.import", &json!({"url": server.root()})).unwrap()["group"].clone();
    let id = s.map().layer_by_name("Places").unwrap().id;
    let labels = &mut s.map_mut().layer_mut(id).unwrap().labels;
    (labels.enabled, labels.default.field, labels.default.priority) = (true, "name".into(), Some("value / 2".into()));
    server.set(ITEMS, &features(json!("n/a"), crate::cmd::effects::WEIGHT_EXPRESSION_ROWS + 1));
    let mark = s.notice_mark();
    s.run("service.refresh", &json!({"group": group})).unwrap();
    assert!(coded(&s, mark, LossCode::DroppedLabelPriority).is_empty(), "{:?}", said(&s, mark));
    let unchecked =
        said(&s, mark).iter().filter(|n| n.starts_with("the priority of 1 label class(es)") && n.contains("may rank none")).count();
    assert_eq!(unchecked, 1, "{:?}", said(&s, mark));
}

/// A service refresh that loses the priority's field, or gives text in it, keeps the priority and
/// says it with its own code, apart from the other label expressions; with the labels off nothing
/// is lost, and neither an empty value nor those of an answer cut short are judged.
#[test]
fn a_service_refresh_codes_a_priority_that_ranks_nothing_now() {
    use super::ogc_server::{ITEMS, Server, fixture_features};
    let gone = json!({"name": "Place"});
    for (now, on, size, others, lost) in [
        (gone.clone(), true, None, 0, 1),
        (json!({"name": "Place", "cut": true}), true, None, 0, 1),
        (json!({"name": "Place", "value": "n/a", "cut": true}), true, None, 0, 0),
        (gone.clone(), true, Some("value / 2"), 1, 1),
        (gone, false, None, 0, 0),
        (json!({"name": "Place", "value": "n/a"}), true, None, 0, 1),
        (json!({"name": "Place", "value": 7}), true, None, 0, 0),
        (json!({"name": "Place", "value": null}), true, None, 0, 0),
    ] {
        let server = Server::group_fixture();
        let features = |properties: Value| {
            let mut doc: Value = serde_json::from_str(fixture_features()).unwrap();
            if properties["cut"] == true {
                doc["numberMatched"] = 25.into();
            }
            doc["features"][0]["properties"] = properties;
            doc.to_string()
        };
        server.set(ITEMS, &features(json!({"name": "Place", "value": 12})));
        let mut s = Session::new(Project::default());
        let group = s.run("service.import", &json!({"url": server.root()})).unwrap()["group"].clone();
        let id = s.map().layer_by_name("Places").unwrap().id;
        let labels = &mut s.map_mut().layer_mut(id).unwrap().labels;
        (labels.enabled, labels.default.field) = (on, "name".into());
        (labels.default.priority, labels.default.by.size) = (Some("value".into()), size.map(String::from));
        server.set(ITEMS, &features(now));
        let mark = s.notice_mark();
        s.run("service.refresh", &json!({"group": group})).unwrap();
        assert_eq!(priority(&s, "Places").0.as_deref(), Some("value"), "kept: the field may come back");
        assert_eq!(coded(&s, mark, LossCode::DroppedLabelPriority).len(), lost, "{:?}", said(&s, mark));
        let left_out = said(&s, mark).iter().filter(|n| n.contains("label expressions that don't read") && n.contains("(1, in")).count();
        assert_eq!(left_out, others, "{:?}", said(&s, mark));
    }
}
