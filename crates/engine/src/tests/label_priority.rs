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

/// `pg.discardEdits` checks the reloaded layer when its PostGIS table schema changed: dropped or
/// retyped columns report lost label priorities, callout lines, label fields/expressions/filters,
/// definition queries and display filters prefixed with the layer name, without mutating the layer;
/// an unchanged schema produces no notices (#4878).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pg_discard_schema_change_reports_lost_labels_and_filters() {
    use rustgis_data::{Field, FieldType, GeometryType, Value as Data};
    use rustgis_map::effects::DisplayFilter;
    use rustgis_map::{LabelClass, Layer};

    let old_fields = vec![
        Field::new("id", FieldType::Integer),
        Field::new("name", FieldType::Text),
        Field::new("rank", FieldType::Integer),
        Field::new("score", FieldType::Integer),
        Field::new("when_col", FieldType::Integer),
        Field::new("from_x", FieldType::Double),
        Field::new("from_y", FieldType::Double),
    ];
    let mut ds = rustgis_data::Dataset::new("Parcels", GeometryType::Point, old_fields.clone());
    ds.push(
        None,
        vec![Data::Int(1), Data::Text("A".into()), Data::Int(5), Data::Int(42), Data::Int(2026), Data::Float(1.0), Data::Float(2.0)],
    );
    let mut layer = Layer::new(1, ds);
    layer.labels.enabled = true;
    layer.labels.default.field = "name".into();
    layer.labels.default.priority = Some("rank".into());
    layer.labels.default.callout = Some(60.0);
    layer.labels.default.callout_from = Some(["from_x".into(), "from_y".into()]);
    layer.labels.default.by.size = Some("rank / 2".into());
    layer.labels.default.where_ = Some("rank > 0".into());
    let mut by_score = LabelClass::default_for(&layer.dataset);
    by_score.name = "Scored".into();
    by_score.field = "id".into();
    by_score.priority = Some("score".into());
    let mut by_date = LabelClass::default_for(&layer.dataset);
    by_date.name = "Dated".into();
    by_date.field = "id".into();
    by_date.priority = Some("when_col".into());
    layer.labels.classes = vec![by_score, by_date];
    layer.definition_query = Some("rank > 0".into());
    layer.display_filters = vec![DisplayFilter { name: "High".into(), min_scale: None, max_scale: None, where_: "rank > 1".into() }];

    // Clean reload with unchanged fields: no notices.
    assert!(crate::cmd::pg::schema_change_notes(&layer, &old_fields, false).is_empty());

    // Added column only: everything still reads, so no notices.
    let mut added = old_fields.clone();
    added.push(Field::new("extra", FieldType::Text));
    layer.dataset.fields = added;
    assert!(crate::cmd::pg::schema_change_notes(&layer, &old_fields, false).is_empty());

    // Dropped columns (`name`, `rank`, `from_x`), `score` turned to text (numeric text "42"),
    // `when_col` turned to date.
    let new_fields = vec![
        Field::new("id", FieldType::Integer),
        Field::new("score", FieldType::Text),
        Field::new("when_col", FieldType::Date),
        Field::new("from_y", FieldType::Double),
    ];
    let mut reloaded = rustgis_data::Dataset::new("Parcels", GeometryType::Point, new_fields);
    reloaded.push(None, vec![Data::Int(1), Data::Text("42".into()), Data::parse("2026-01-02", FieldType::Date), Data::Float(2.0)]);
    layer.dataset = reloaded;

    let notes = crate::cmd::pg::schema_change_notes(&layer, &old_fields, false);
    assert!(notes.iter().all(|n| n.text.starts_with("Parcels: ")), "all prefixed: {notes:?}");
    let has_code = |code: LossCode| notes.iter().filter(|n| n.loss == Some(code)).map(|n| n.text.as_str()).collect::<Vec<_>>();
    let plain = notes.iter().filter(|n| n.loss.is_none()).map(|n| n.text.as_str()).collect::<Vec<_>>();

    // Dropped column (`rank`) + column turned to date (`when_col`) -> 2 classes in DroppedLabelPriority.
    let prio = has_code(LossCode::DroppedLabelPriority);
    assert_eq!(prio.len(), 1, "{notes:?}");
    assert!(prio[0].contains("2 label class(es)"), "{prio:?}");

    // Dropped callout field (`from_x`) -> DroppedCalloutLine.
    assert_eq!(has_code(LossCode::DroppedCalloutLine).len(), 1, "{notes:?}");

    // Definition query on dropped column -> AssumedNoQuery.
    let query = has_code(LossCode::AssumedNoQuery);
    assert_eq!(query.len(), 1, "{notes:?}");
    assert!(query[0].contains("definition query can't be read"), "{query:?}");

    // Plain notices: priority on field turned to text, label `by` expression, missing label field,
    // label class filter, and display filter.
    assert!(plain.iter().any(|t| t.contains("holds text now") && t.contains("1 label class(es)")), "{plain:?}");
    assert!(plain.iter().any(|t| t.contains("1 label expression(s) don't read")), "{plain:?}");
    assert!(plain.iter().any(|t| t.contains("1 label class(es) label a field the layer doesn't have now")), "{plain:?}");
    assert!(plain.iter().any(|t| t.contains("1 label class(es) have a filter that doesn't read")), "{plain:?}");
    assert!(plain.iter().any(|t| t.contains("1 display filter(s) can't be read")), "{plain:?}");

    // Never mutates layer settings.
    assert_eq!(layer.labels.default.priority.as_deref(), Some("rank"));
    assert!(layer.labels.default.callout_from.is_some());
    assert_eq!(layer.definition_query.as_deref(), Some("rank > 0"));
    assert_eq!(layer.display_filters.len(), 1);
}

/// A column turned from numeric to text with non-numeric rows reports `DroppedLabelPriority`
/// without duplicating the plain "holds text now" notice; on a partial reload (row limit hit) or
/// with labels turned off, the checks match `service.refresh` and `refresh_replaced_source`.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pg_discard_schema_change_text_priority_and_labels_off() {
    use rustgis_data::{Field, FieldType, GeometryType, Value as Data};
    use rustgis_map::Layer;

    let old_fields = vec![Field::new("id", FieldType::Integer), Field::new("score", FieldType::Integer)];
    let mut ds = rustgis_data::Dataset::new(
        "Sites",
        GeometryType::Point,
        vec![Field::new("id", FieldType::Integer), Field::new("score", FieldType::Text)],
    );
    ds.push(None, vec![Data::Int(1), Data::Text("n/a".into())]);
    let mut layer = Layer::new(1, ds);
    layer.labels.enabled = true;
    layer.labels.default.field = "id".into();
    layer.labels.default.priority = Some("score".into());
    layer.definition_query = Some("missing > 0".into());

    // Full reload with non-numeric text: DroppedLabelPriority, no duplicate "holds text now".
    let full = crate::cmd::pg::schema_change_notes(&layer, &old_fields, false);
    assert_eq!(full.iter().filter(|n| n.loss == Some(LossCode::DroppedLabelPriority)).count(), 1, "{full:?}");
    assert!(full.iter().all(|n| !n.text.contains("holds text now")), "no duplicate: {full:?}");
    assert_eq!(full.iter().filter(|n| n.loss == Some(LossCode::AssumedNoQuery)).count(), 1, "{full:?}");

    // Partial reload: values aren't judged as DroppedLabelPriority, plain "holds text now" says it.
    let partial = crate::cmd::pg::schema_change_notes(&layer, &old_fields, true);
    assert!(partial.iter().all(|n| n.loss != Some(LossCode::DroppedLabelPriority)), "{partial:?}");
    assert_eq!(partial.iter().filter(|n| n.loss.is_none() && n.text.contains("holds text now")).count(), 1, "{partial:?}");

    // Labels off: no label notices, definition query still reported.
    layer.labels.enabled = false;
    let off = crate::cmd::pg::schema_change_notes(&layer, &old_fields, false);
    assert!(off.iter().all(|n| !n.text.contains("priority") && !n.text.contains("label")), "{off:?}");
    assert_eq!(off.iter().filter(|n| n.loss == Some(LossCode::AssumedNoQuery)).count(), 1, "{off:?}");
}

/// On a complete non-empty reload, a conditional priority referencing a column that turned to Date
/// is judged against the real rows so it is not flagged as lost when real rows take a numeric
/// branch; on an empty or partial reload, the type check still catches a date-typed priority.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pg_discard_schema_change_conditional_date_priority_judges_real_rows() {
    use rustgis_data::{Field, FieldType, GeometryType, Value as Data};
    use rustgis_map::Layer;

    let old_fields =
        vec![Field::new("flag", FieldType::Integer), Field::new("when_col", FieldType::Integer), Field::new("score", FieldType::Integer)];
    let new_fields =
        vec![Field::new("flag", FieldType::Integer), Field::new("when_col", FieldType::Date), Field::new("score", FieldType::Integer)];
    let mut ds = rustgis_data::Dataset::new("Events", GeometryType::Point, new_fields.clone());
    ds.push(None, vec![Data::Int(0), Data::parse("2026-01-02", FieldType::Date), Data::Int(42)]);
    let mut layer = Layer::new(1, ds);
    layer.labels.enabled = true;
    layer.labels.default.field = "score".into();
    layer.labels.default.priority = Some("if(flag = 1, when_col, score)".into());

    // Real row has flag = 0 -> evaluates to score (42), so the priority still ranks.
    let full = crate::cmd::pg::schema_change_notes(&layer, &old_fields, false);
    assert!(full.iter().all(|n| n.loss != Some(LossCode::DroppedLabelPriority)), "{full:?}");

    // Bare Date field whose loaded rows are all null still reports DroppedLabelPriority.
    let mut null_dates = rustgis_data::Dataset::new("Events", GeometryType::Point, new_fields.clone());
    null_dates.push(None, vec![Data::Int(0), Data::Null, Data::Int(42)]);
    layer.dataset = null_dates;
    layer.labels.default.priority = Some("when_col".into());
    let all_null = crate::cmd::pg::schema_change_notes(&layer, &old_fields, false);
    assert_eq!(all_null.iter().filter(|n| n.loss == Some(LossCode::DroppedLabelPriority)).count(), 1, "{all_null:?}");

    // Empty reload with a plain Date priority still catches it via the type check.
    layer.dataset = rustgis_data::Dataset::new("Events", GeometryType::Point, new_fields);
    layer.labels.default.priority = Some("when_col".into());
    let empty = crate::cmd::pg::schema_change_notes(&layer, &old_fields, false);
    assert_eq!(empty.iter().filter(|n| n.loss == Some(LossCode::DroppedLabelPriority)).count(), 1, "{empty:?}");
    let partial = crate::cmd::pg::schema_change_notes(&layer, &old_fields, true);
    assert_eq!(partial.iter().filter(|n| n.loss == Some(LossCode::DroppedLabelPriority)).count(), 1, "{partial:?}");
}
