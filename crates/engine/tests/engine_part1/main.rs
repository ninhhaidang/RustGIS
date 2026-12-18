//! Consolidated engine integration tests (engine_part1).
#![expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]

#[path = "../common/mod.rs"]
mod common;
use common::*;
use rustgis_engine::{Project, Session, sample};
use serde_json::{Value, json};

mod elevation_tiles;
mod message_runs;
mod raster_palette;
#[cfg(not(target_arch = "wasm32"))]
mod refused_first_read;
#[cfg(not(target_arch = "wasm32"))]
mod remembered_database;
mod sde_connections;
#[cfg(not(target_arch = "wasm32"))]
mod tool_output_systems;
mod unplaced_edits;
mod unplaced_out;

#[test]
fn cached_sample_projects_have_distinct_instance_ids() {
    let a = world();
    let b = world();
    assert_ne!(a.map().instance_id(), b.map().instance_id(), "each sample session needs a fresh map instance id");
    assert_eq!(a.map().layers.len(), b.map().layers.len());
    for (la, lb) in a.map().layers.iter().zip(&b.map().layers) {
        assert_eq!(la.id, lb.id);
        assert_ne!(la.instance_id(), lb.instance_id(), "layer {} must get a fresh instance id", la.name);
    }
}

#[test]
fn worldview_swaps_only_untouched_sample_countries() {
    isolate();
    use sample::{Detail, View, Worldview, swap_countries};
    let countries = |s: &Session| s.map().layer_by_name("Countries").unwrap().dataset.features.len();
    // Japan's view, which no other test uses, given countries that differ from the built-in ones
    // (every country but the first) as if downloaded.
    let japan = View::new(Worldview::from_code("jpn").unwrap(), Detail::Original);
    let mut fewer: Value = serde_json::from_str(sample::COUNTRIES).unwrap();
    fewer["features"].as_array_mut().unwrap().remove(0);
    let mut s = world();
    s.mark_saved();
    let n = countries(&s);
    // Not before the view's countries are at hand.
    assert!(!sample::ready(japan));
    assert!(!swap_countries(&mut s, View::DEFAULT, japan));
    sample::accept(japan, fewer.to_string().into_bytes()).unwrap();
    assert!(sample::ready(japan));
    // The layer holds the default countries, not Japan's.
    assert!(!swap_countries(&mut s, japan, View::DEFAULT));
    assert!(swap_countries(&mut s, View::DEFAULT, japan));
    assert_eq!(countries(&s), n - 1);
    assert!(!s.dirty());
    assert!(swap_countries(&mut s, japan, View::DEFAULT));
    assert_eq!(countries(&s), n);
    // Not in a project with changes, or a saved one; it still holds the sample's countries (the
    // app then says they're kept).
    s.mark_unsaved();
    assert!(!swap_countries(&mut s, View::DEFAULT, japan));
    assert!(sample::holds_countries(&s, View::DEFAULT));
    assert!(!sample::holds_countries(&s, japan));
    s.mark_saved();
    s.path = Some("atlas.rgis".into());
    assert!(!swap_countries(&mut s, View::DEFAULT, japan));
    // Not someone else's layer named Countries.
    let mut t = world();
    t.mark_saved();
    t.run("edit.deleteField", &json!({"layer": "Countries", "field": "pop_est"})).unwrap();
    t.mark_saved();
    // With nothing to undo, so only the layer's own countries stop the swap.
    t.clear_history();
    assert!(!t.can_undo());
    assert!(!swap_countries(&mut t, View::DEFAULT, japan));
    assert!(!sample::holds_countries(&t, View::DEFAULT));
}

#[test]
fn a_worldview_download_that_isnt_countries_is_refused() {
    isolate();
    use sample::{Detail, View, Worldview};
    let korea = View::new(Worldview::from_code("kor").unwrap(), Detail::Simplified);
    for bad in [b"\xff\xfe".to_vec(), b"<html>404</html>".to_vec(), sample::CITIES.as_bytes().to_vec()] {
        assert!(sample::accept(korea, bad).is_err());
    }
    assert!(!sample::ready(korea));
    // Nor is a download over the size allowed at its detail.
    assert!(sample::accept(korea, vec![b' '; Detail::Simplified.max_bytes() + 1]).unwrap_err().contains("more than"));
    // Applying it before then keeps the current view and says which one was asked for.
    assert_eq!(sample::apply_view("kor", "simplified"), korea);
    assert_ne!(sample::view(), korea);
    assert_eq!(sample::wanted_view("kor", "nonsense"), korea);
    // The default is built in.
    assert!(sample::ready(View::DEFAULT));
    assert!(sample::download_blocking(View::DEFAULT).is_ok());
}

#[test]
fn an_original_worldview_downloads_gzipped() {
    isolate();
    use sample::{Detail, View, Worldview};
    let gzip = |text: &[u8]| {
        let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
        out.extend(miniz_oxide::deflate::compress_to_vec(text, 6));
        out.extend([0; 8]);
        out
    };
    // Vietnam's view, original detail, which no other test uses.
    let v = View::new(Worldview::from_code("vnm").unwrap(), Detail::Original);
    // Something that unpacks to more than the original detail allows is refused, not cut.
    let huge = gzip(&vec![b' '; Detail::Original.max_bytes() + 1]);
    assert!(sample::accept(v, huge).unwrap_err().contains("can't be unpacked"));
    assert!(sample::accept(v, vec![0x1f, 0x8b, 8]).is_err());
    assert!(sample::text(v).is_none());
    sample::accept(v, gzip(sample::COUNTRIES.as_bytes())).unwrap();
    assert_eq!(sample::text(v), Some(sample::COUNTRIES));
    // The default worldview's original detail is a download too.
    assert!(!sample::ready(View::new(Worldview::DEFAULT, Detail::Original)));
}

#[test]
fn sample_project_loads() {
    let s = world();
    let names: Vec<&str> = s.map().layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Cities", "Rivers", "Lakes", "Countries"]);
    assert!(s.active_layer.is_some());
    assert!(!sample::world_project().map().bookmarks.is_empty());
}

#[test]
fn layer_move_reorders_in_one_undo_step() {
    let mut s = world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let depth = s.undo_depth();
    // Down three places: one command, one undo step.
    s.run("layer.move", &json!({"layer": "Cities", "to": 3})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Lakes", "Countries", "Cities"]);
    assert_eq!(s.undo_depth(), depth + 1);
    // Up, to the middle.
    s.run("layer.move", &json!({"layer": "Cities", "to": 1})).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Lakes", "Countries"]);
    // Past the end is the bottom.
    s.run("layer.move", &json!({"layer": "Rivers", "to": 1e9})).unwrap();
    assert_eq!(names(&s), ["Cities", "Lakes", "Countries", "Rivers"]);
    // A missing or junk position and an unknown layer fail and leave no undo step.
    let depth = s.undo_depth();
    for p in [
        json!({"layer": "Rivers"}),
        json!({"layer": "Rivers", "to": -1}),
        json!({"layer": "Rivers", "to": 1.5}),
        json!({"layer": "Nope", "to": 0}),
    ] {
        assert!(s.run("layer.move", &p).is_err(), "{p}");
    }
    assert_eq!(names(&s), ["Cities", "Lakes", "Countries", "Rivers"]);
    assert_eq!(s.undo_depth(), depth);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s), ["Rivers", "Cities", "Lakes", "Countries"]);
}

/// A move to where the layers already are succeeds and changes nothing, with no undo step and
/// nothing to save, so a script setting the drawing order runs on any map (#2621).
#[test]
fn layer_move_to_where_layers_are_is_a_no_op() {
    let mut s = world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    s.mark_saved();
    let (depth, order) = (s.undo_depth(), names(&s));
    let [top, second, .., last] = &order[..] else { panic!("{order:?}") };
    for p in [
        json!({"layer": top, "to": 0}),
        json!({"layer": second, "to": 1}),
        // Past the end is the bottom, where the last layer already is.
        json!({"layer": last, "to": 99}),
        json!({"layer": [top, second], "to": 0}),
        json!({"layer": [second, top], "to": 0}),
    ] {
        s.run("layer.move", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(names(&s), order, "{p}");
        assert_eq!(s.undo_depth(), depth, "{p}");
        assert!(!s.dirty(), "{p}");
    }
    // A move still leaves its step after the no-ops.
    s.run("layer.move", &json!({"layer": top, "to": 1})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s), order);
    // In a group: the layer's own place is a no-op, outside the group is still refused.
    let (third, last) = (order[2].clone(), last.clone());
    s.run("group.add", &json!({"name": "Bottom", "layers": [&third, &last]})).unwrap();
    let (depth, order) = (s.undo_depth(), names(&s));
    let at = order.iter().position(|n| *n == last).unwrap();
    for p in [json!({"layer": &last, "to": at}), json!({"layer": [&third, &last], "to": 99})] {
        s.run("layer.move", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!((names(&s), s.undo_depth()), (order.clone(), depth), "{p}");
    }
    assert!(s.run("layer.move", &json!({"layer": &last, "to": 0})).is_err());
    assert_eq!((names(&s), s.undo_depth()), (order, depth));
}

/// In a script, a line that changes nothing doesn't take away the undo step of an earlier line's
/// edit, wherever it comes; a script of such lines alone leaves none.
#[test]
fn script_keeps_its_undo_step_when_a_line_changes_nothing() {
    let mut s = world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    s.mark_saved();
    let (depth, order) = (s.undo_depth(), names(&s));
    let top = &order[0];
    let stay = format!("layer.move {}", json!({"layer": top, "to": 0}));
    // Nor do lines that only read or move the view, before or after one that changes nothing, nor
    // comments alone: as each run by itself.
    let reads = "info.project {}\nmap.zoomIn {}";
    for script in [format!("{stay}\n{stay}"), reads.into(), format!("{stay}\n{reads}"), format!("{reads}\n{stay}"), "# nothing\n\n".into()]
    {
        s.run("script.run", &json!({"script": script})).unwrap();
        assert_eq!((names(&s), s.undo_depth(), s.dirty()), (order.clone(), depth, false), "{script}");
    }
    // Down, then down again where it already is; and the other way round.
    let down = format!("layer.move {}", json!({"layer": top, "to": 99}));
    for script in [format!("{down}\n{down}"), format!("{stay}\n{down}")] {
        s.run("script.run", &json!({"script": script})).unwrap();
        assert_eq!(names(&s).last(), Some(top), "{script}");
        assert_eq!(s.undo_depth(), depth + 1, "{script}");
        assert!(s.dirty(), "{script}");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(names(&s), order, "{script}");
    }
    // An undo in the script is its edit, though the move after it changes nothing: the script
    // undoes as one step, bringing back what the undo took.
    s.run("layer.move", &json!({"layer": top, "to": 99})).unwrap();
    s.run("script.run", &json!({"script": format!("edit.undo {{}}\n{stay}")})).unwrap();
    assert_eq!((names(&s), s.undo_depth()), (order.clone(), depth + 1));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s).last(), Some(top));
}

/// A task's steps are counted as a script's lines: an undo step only when one edited (#2621).
#[test]
fn task_takes_an_undo_step_only_when_a_step_edits() {
    let mut s = world();
    let names = |s: &Session| s.map().layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>();
    let order = names(&s);
    let top = order[0].clone();
    let stay = json!({"title": "Stay", "command": "layer.move", "params": {"layer": &top, "to": 0}});
    let down = json!({"title": "Down", "command": "layer.move", "params": {"layer": &top, "to": 99}});
    let read = json!({"title": "Read", "command": "info.project", "params": {}});
    for (n, (steps, edits)) in
        [(json!([&stay, &read]), false), (json!([&read]), false), (json!([&down, &stay]), true), (json!([&stay, &down, &read]), true)]
            .into_iter()
            .enumerate()
    {
        let name = format!("Task {n}");
        s.run("task.new", &json!({"name": &name, "steps": steps})).unwrap();
        s.mark_saved();
        let depth = s.undo_depth();
        s.run("task.run", &json!({"task": &name})).unwrap();
        assert_eq!((s.undo_depth(), s.dirty()), (depth + usize::from(edits), edits), "{steps}");
        if edits {
            s.run("edit.undo", &Value::Null).unwrap();
            assert_eq!(names(&s), order, "{steps}");
        }
    }
    // A task run as a script's line: a no-op task leaves the script none, an editing one its one.
    for (task, edits) in [("Task 0", false), ("Task 2", true)] {
        s.mark_saved();
        let depth = s.undo_depth();
        let script = format!("info.project {{}}\ntask.run {}", json!({"task": task}));
        s.run("script.run", &json!({"script": script})).unwrap();
        assert_eq!((s.undo_depth(), s.dirty()), (depth + usize::from(edits), edits), "{task}");
        if edits {
            s.run("edit.undo", &Value::Null).unwrap();
            assert_eq!(names(&s), order, "{task}");
        }
    }
}

#[test]
fn table_remove_takes_a_standalone_table_out_of_the_project() {
    let mut s = world();
    let names = |s: &Session| s.project.tables.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
    for name in ["sites", "notes"] {
        s.run("layer.addDataText", &json!({"fileName": format!("{name}.csv"), "text": "id,street\n1,Champ de Mars\n"})).unwrap();
    }
    assert_eq!(names(&s), ["sites", "notes"]);
    let (depth, layers) = (s.undo_depth(), s.map().layers.len());
    s.run("table.remove", &json!({"table": "sites"})).unwrap();
    assert_eq!(names(&s), ["notes"]);
    assert_eq!((s.undo_depth(), s.map().layers.len()), (depth + 1, layers), "one undo step, and the map's layers stay");
    // A table that isn't there, a layer's name and a missing or junk name fail and leave no undo step.
    for p in [json!({"table": "sites"}), json!({"table": "Cities"}), json!({}), json!({"table": 3}), Value::Null] {
        assert!(s.run("table.remove", &p).is_err(), "{p}");
    }
    assert_eq!((names(&s), s.undo_depth()), (vec!["notes".to_string()], depth + 1));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(names(&s), ["sites", "notes"]);
    // Two tables of one name have ids of their own: the id says which, the name is the first.
    s.run("layer.addDataText", &json!({"fileName": "notes.csv", "text": "id,city\n1,Paris\n"})).unwrap();
    assert_eq!(names(&s), ["sites", "notes", "notes"]);
    let ids: Vec<u32> = s.project.tables.iter().map(|t| t.id).collect();
    assert!(ids.iter().all(|&id| id != 0) && ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2], "{ids:?}");
    for table in [json!(0), json!(9999), json!(-1), json!(1.5), json!("9999")] {
        assert!(s.run("table.remove", &json!({"table": table})).is_err(), "{table}");
    }
    // The position the command took before ids is refused, not ignored.
    assert!(s.run("table.remove", &json!({"table": "notes", "at": 2})).is_err());
    assert_eq!(names(&s), ["sites", "notes", "notes"]);
    s.run("table.remove", &json!({"table": ids[2]})).unwrap();
    assert_eq!(s.project.tables.iter().map(|t| t.id).collect::<Vec<_>>(), [ids[0], ids[1]]);
    assert!(s.project.table(ids[1]).is_some_and(|t| t.field_index("street").is_some()), "the first of the two stays");
    // An id in text works as well, and an id isn't given again: undo brings the table back under its own.
    s.run("table.remove", &json!({"table": ids[1].to_string()})).unwrap();
    let again = s.run("layer.addDataText", &json!({"fileName": "more.csv", "text": "id,city\n1,Paris\n"})).unwrap();
    assert!(again["id"].as_u64().is_some_and(|id| ids.iter().all(|&old| u64::from(old) != id)), "{again}");
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.tables.iter().map(|t| t.id).collect::<Vec<_>>(), [ids[0], ids[1]]);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.project.tables.iter().map(|t| t.id).collect::<Vec<_>>(), [ids[0]]);
    // A table added and undone leaves its id unused: the next table gets another.
    let undone = s.run("layer.addDataText", &json!({"fileName": "a.csv", "text": "id,city\n1,Paris\n"})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    let next = s.run("layer.addDataText", &json!({"fileName": "b.csv", "text": "id,city\n1,Paris\n"})).unwrap();
    assert!(undone["id"].as_u64() < next["id"].as_u64(), "{undone} then {next}");
}

/// Trusted notebook cells also run inline; a failed cell must preserve rows and release its guard.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn notebook_table_writes_are_refused_before_rows_change() {
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "records.csv", "text": format!("n\n{}", "1\n".repeat(20_000))})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("notebook.new", &json!({"name": "Edit records"})).unwrap();
    let p = json!({"table": "records", "field": "n", "expression": "n + 1"});
    let cell = s.run("notebook.addCell", &json!({"source": format!("edit.calculateField {p}")})).unwrap()["cell"].clone();
    let before = serde_json::to_value(&s.project.tables).unwrap();
    let result = s.run("notebook.run", &json!({"cell": cell})).unwrap();
    assert_eq!(result["error"], cell);
    assert_eq!(serde_json::to_value(&s.project.tables).unwrap(), before);
    let at = usize::try_from(cell.as_u64().unwrap()).unwrap();
    assert!(s.project.notebooks[0].cells[at].output.as_deref().is_some_and(|text| text.contains("prepare the table edit on a worker")));
    s.run("edit.calculateField", &p).unwrap();
    assert_eq!(s.project.tables[0].dataset.value(0, 0), &rustgis_data::Value::Int(2));
}

#[test]
fn a_standalone_table_is_edited_with_the_edit_commands() {
    let mut s = world();
    s.run("layer.addDataText", &json!({"fileName": "sites.csv", "text": "id,street,visits\n1,Champ de Mars,3\n2,Rue Cler,5\n"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    // No layer active: the table is what the commands are checked against and change.
    s.active_layer = None;
    let layers = serde_json::to_value(&s.map().layers).unwrap();
    let table = |s: &Session| s.project.tables[0].dataset.clone();
    let cell = |s: &Session, row: usize, field: &str| {
        let t = table(s);
        t.value(row, t.field_index(field).unwrap()).to_value()
    };
    let depth = s.undo_depth();
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"table": "sites", "row": 1, "field": "street", "value": "Rue Saint-Dominique"})).unwrap();
    assert_eq!(cell(&s, 1, "street"), rustgis_data::Value::Text("Rue Saint-Dominique".into()));
    let row = s.run("edit.addFeature", &json!({"table": "sites", "attributes": {"id": 3, "street": "Quai Branly"}})).unwrap();
    assert_eq!((row["row"].as_u64(), table(&s).features.len()), (Some(2), 3));
    assert!(table(&s).features[2].geometry.is_none());
    s.run("edit.addField", &json!({"table": "sites", "name": "opened", "type": "text"})).unwrap();
    s.run("edit.calculateField", &json!({"table": "sites", "field": "opened", "expression": "'2026-0' || id || '-01'"})).unwrap();
    let converted = s.run("edit.convertField", &json!({"table": "sites", "field": "opened", "type": "date"})).unwrap();
    assert_eq!(converted, json!({"converted": 3, "null": 0}));
    s.run("edit.deleteField", &json!({"table": "sites", "field": "visits"})).unwrap();
    assert!(table(&s).field_index("visits").is_none() && table(&s).features.iter().all(|f| f.attrs.len() == 3));
    assert!(s.notices_since(mark).is_empty(), "clean edits say nothing: {:?}", s.notices_since(mark));
    // An undo step each, and the map's layers untouched.
    assert_eq!(s.undo_depth(), depth + 6);
    assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), layers);
    for _ in 0..6 {
        s.run("edit.undo", &Value::Null).unwrap();
    }
    assert_eq!((cell(&s, 1, "street"), table(&s).features.len()), (rustgis_data::Value::Text("Rue Cler".into()), 2));
    // A value a field can't hold whole is said, as in a layer.
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"table": "sites", "row": 0, "field": "visits", "value": "2.7"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("sites, field 'visits', row 1") && n.text.contains("fraction")));
    let mark = s.notice_mark();
    s.run("edit.addFeature", &json!({"table": "sites", "attributes": {"visits": 1.5}})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("sites, field 'visits', row 3") && n.text.contains("fraction")));
    // Supplied attributes must be an object; null remains an optional blank row.
    let before = (serde_json::to_value(&s.project.tables).unwrap(), s.undo_depth());
    for attributes in [json!("street=Quai Branly"), json!([]), json!(7), json!(true)] {
        let err = s.run("edit.addFeature", &json!({"table": "sites", "attributes": attributes})).unwrap_err();
        assert!(err.contains("attributes is an object"), "{err}");
        assert_eq!((serde_json::to_value(&s.project.tables).unwrap(), s.undo_depth()), before);
    }
    let mark = s.notice_mark();
    s.run("edit.addFeature", &json!({"table": "sites", "attributes": null})).unwrap();
    assert!(s.notices_since(mark).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    // A row past the 32-bit range is no row, on every build.
    assert!(s.run("edit.setValue", &json!({"table": "sites", "row": 4_294_967_296u64, "field": "street", "value": "x"})).is_err());
    // A name in another case finds its field; one naming no field is said, not dropped quietly.
    let mark = s.notice_mark();
    s.run("edit.addFeature", &json!({"table": "sites", "attributes": {"STREET": "Rue Amélie", "stret": "x"}})).unwrap();
    assert_eq!(cell(&s, 3, "street"), rustgis_data::Value::Text("Rue Amélie".into()));
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(said.len() == 1 && said[0].contains("leaves out 1 attribute naming no field: 'stret'"), "{said:?}");
    // Fields named alike but for case: a key gives the one it names exactly and no other, and a
    // second key reaching a field already given is said.
    s.run("layer.addDataText", &json!({"fileName": "twins.csv", "text": "id,Name,name\n1,a,b\n"})).unwrap();
    let twin = |s: &Session, f: usize| s.project.tables[1].dataset.value(1, f).to_value();
    let mark = s.notice_mark();
    s.run("edit.addFeature", &json!({"table": "twins", "attributes": {"name": "lower"}})).unwrap();
    assert_eq!((twin(&s, 1), twin(&s, 2)), (rustgis_data::Value::Null, rustgis_data::Value::Text("lower".into())));
    assert!(s.notices_since(mark).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    let rows = s.project.tables[1].dataset.features.len();
    let depth = s.undo_depth();
    let err = s.run("edit.addFeature", &json!({"table": "twins", "attributes": {"Name": "A", "NAME": "B"}})).unwrap_err();
    assert!(err.contains("is ambiguous: case-insensitive collision between 'Name' and 'name'; use an exact field name"), "{err}");
    assert_eq!(s.project.tables[1].dataset.features.len(), rows);
    assert_eq!(s.undo_depth(), depth);
    let mark = s.notice_mark();
    s.run("edit.addFeature", &json!({"table": "sites", "attributes": {"street": "A", "STREET": "B"}})).unwrap();
    assert_eq!(cell(&s, 4, "street"), rustgis_data::Value::Text("A".into()));
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert!(
        said.len() == 1 && said[0].contains("leaves out 1 attribute naming a field another attribute already gives: 'STREET'"),
        "{said:?}"
    );
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"table": "sites", "field": "visits", "expression": "visits / 2"})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("Calculate Field: 'visits'") && n.text.contains("fraction")));
    // A script's line and a task's step naming the table are checked against it too.
    s.run(
        "script.run",
        &json!({"script": "edit.setValue {\"table\": \"sites\", \"row\": 0, \"field\": \"street\", \"value\": \"Avenue Rapp\"}"}),
    )
    .unwrap();
    assert_eq!(cell(&s, 0, "street"), rustgis_data::Value::Text("Avenue Rapp".into()));
    let steps =
        json!([{"title": "Add a field", "command": "edit.addField", "params": {"table": "sites", "name": "checked", "type": "boolean"}}]);
    s.run("task.new", &json!({"name": "Check sites", "steps": steps})).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    assert!(s.run("task.run", &json!({"task": "Check sites"})).is_err_and(|e| e.contains("run the table edit directly")));
    #[cfg(target_arch = "wasm32")]
    {
        s.run("task.run", &json!({"task": "Check sites"})).unwrap();
        assert!(table(&s).field_index("checked").is_some());
    }
    assert_eq!(s.active_layer, None);
    // Rows change only while editing is on; fields either way, as a layer's.
    s.run("edit.enable", &json!({"on": false})).unwrap();
    for (id, p) in [
        ("edit.setValue", json!({"table": "sites", "row": 0, "field": "street", "value": "x"})),
        ("edit.addFeature", json!({"table": "sites"})),
        ("edit.calculateField", json!({"table": "sites", "field": "id", "expression": "1"})),
    ] {
        assert!(s.run(id, &p).is_err_and(|e| e.contains("editing is turned off")), "{id}");
    }
    s.run("edit.addField", &json!({"table": "sites", "name": "note", "type": "text"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    // A table has no geometry or templates; a layer and a table at once, or a table that isn't
    // there, are refused and change nothing.
    let before = (serde_json::to_value(&s.project.tables).unwrap(), s.undo_depth());
    for (id, p) in [
        ("edit.addFeature", json!({"table": "sites", "geometry": {"type": "Point", "coordinates": [2.3, 48.9]}})),
        ("edit.addFeature", json!({"table": "sites", "template": "Default"})),
        ("edit.setValue", json!({"table": "sites", "layer": "Cities", "row": 0, "field": "street", "value": "x"})),
        ("edit.setValue", json!({"table": "nope", "row": 0, "field": "street", "value": "x"})),
        ("edit.setValue", json!({"table": "sites", "row": 9, "field": "street", "value": "x"})),
        ("edit.addField", json!({"table": "sites", "name": "street", "type": "text"})),
        ("edit.deleteField", json!({"table": "sites", "field": "nope"})),
        ("edit.convertField", json!({"table": "sites", "field": "id", "type": "date"})),
    ] {
        assert!(s.run(id, &p).is_err(), "{id} {p}");
    }
    assert_eq!((serde_json::to_value(&s.project.tables).unwrap(), s.undo_depth()), before);
}

/// `edit.delete` with a table deletes the rows it names, once each, in one Undo step, leaving the
/// map's selected features alone; without a table it still deletes the layers' selection. Rows
/// the table doesn't have, rows without a table, editing turned off, and a table that isn't there
/// are refused, deleting nothing.
#[test]
fn a_standalone_tables_rows_are_deleted_by_number() {
    let mut s = world();
    s.run(
        "layer.addDataText",
        &json!({"fileName": "sites.csv", "text": "id,street\n1,Champ de Mars\n2,Rue Cler\n3,Quai Branly\n4,Avenue Rapp\n"}),
    )
    .unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.active_layer = None;
    let cities = s.map().layers.iter().find(|l| l.name == "Cities").unwrap().id;
    s.run("select.rows", &json!({"layer": cities, "rows": [0, 1]})).unwrap();
    let layers = serde_json::to_value(&s.map().layers).unwrap();
    let ids = |s: &Session| -> Vec<String> {
        let t = &s.project.tables[0].dataset;
        (0..t.features.len()).map(|r| t.value(r, 0).to_string()).collect()
    };
    let depth = s.undo_depth();
    let mark = s.notice_mark();
    let answer = s.run("edit.delete", &json!({"table": "sites", "rows": [2, 0, 2]})).unwrap();
    assert_eq!(answer, json!({"deleted": 2}));
    assert_eq!(ids(&s), ["2", "4"]);
    assert!(s.notices_since(mark).iter().any(|n| n.text == "Deleted 2 rows"));
    assert_eq!(s.undo_depth(), depth + 1);
    assert_eq!(serde_json::to_value(&s.map().layers).unwrap(), layers, "the map's selection is left alone");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(ids(&s), ["1", "2", "3", "4"]);
    s.run("edit.delete", &json!({"table": "sites", "rows": [0]})).unwrap();
    let queued = rustgis_engine::cmd::reads::read_ahead(&mut s, "edit.delete", &json!({"table": "sites", "rows": [0]})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(queued.refresh_table_input(&mut s).err().unwrap().contains("the table changed"));
    assert_eq!(ids(&s), ["1", "2", "3", "4"]);
    // One row is said in the singular.
    let mark = s.notice_mark();
    s.run("edit.delete", &json!({"table": "sites", "rows": [1]})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text == "Deleted 1 row"));
    s.run("edit.undo", &Value::Null).unwrap();
    // No rows named deletes nothing, and says nothing.
    let mark = s.notice_mark();
    assert_eq!(s.run("edit.delete", &json!({"table": "sites", "rows": []})).unwrap(), json!({"deleted": 0}));
    assert!(s.notices_since(mark).is_empty());
    // A run of rows, [first, last], deletes both ends and those between; one overlapping a row
    // named on its own deletes each once.
    assert_eq!(s.run("edit.delete", &json!({"table": "sites", "rows": [[1, 2], 2]})).unwrap(), json!({"deleted": 2}));
    assert_eq!(ids(&s), ["1", "4"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.run("edit.delete", &json!({"table": "sites", "rows": [[0, 3]]})).unwrap(), json!({"deleted": 4}));
    assert!(ids(&s).is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    // Runs that overlap, touch or repeat, in any order, delete each row once.
    let many: Vec<Value> = std::iter::repeat_n(json!([0, 1]), 10_000).chain([json!([3, 3]), json!([1, 2]), json!(0)]).collect();
    assert_eq!(s.run("edit.delete", &json!({"table": "sites", "rows": many})).unwrap(), json!({"deleted": 4}));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.run("edit.delete", &json!({"table": "sites", "rows": [[2, 3], [0, 0]]})).unwrap(), json!({"deleted": 3}));
    assert_eq!(ids(&s), ["2"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(ids(&s), ["1", "2", "3", "4"]);

    // Refused, and nothing changes.
    let before = (serde_json::to_value(&s.project.tables).unwrap(), serde_json::to_value(&s.map().layers).unwrap());
    for p in [
        json!({"table": "sites", "rows": [1, 4]}),
        json!({"table": "sites", "rows": [-1]}),
        json!({"table": "sites", "rows": ["1"]}),
        json!({"table": "sites", "rows": [4_294_967_296u64]}),
        json!({"table": "sites"}),
        json!({"table": "nope", "rows": [0]}),
        json!({"table": "sites", "layer": "Cities", "rows": [0]}),
        json!({"rows": [0]}),
    ] {
        assert!(s.run("edit.delete", &p).is_err(), "{p}");
        assert_eq!((serde_json::to_value(&s.project.tables).unwrap(), serde_json::to_value(&s.map().layers).unwrap()), before, "{p}");
    }
    let err = s.run("edit.delete", &json!({"table": "sites", "rows": [7]})).unwrap_err();
    assert!(err.contains("no row 7") && err.contains("nothing was deleted"), "{err}");
    // A row that isn't a whole number, and rows that aren't a list, say so.
    for (rows, said) in [
        (json!([1.5]), "1.5 isn't a row number"),
        (json!([2.0]), "2.0 isn't a row number"),
        (json!(3), "rows is a list"),
        (json!([[2, 1]]), "runs backwards"),
        (json!([[0]]), "isn't a run of rows"),
        (json!([[0, 1, 2]]), "isn't a run of rows"),
        (json!([[0, 9]]), "no row 9"),
        (json!([[0, 1], 9]), "no row 9"),
    ] {
        let err = s.run("edit.delete", &json!({"table": "sites", "rows": rows})).unwrap_err();
        assert!(err.contains(said), "{rows}: {err}");
    }
    s.run("edit.enable", &json!({"on": false})).unwrap();
    let err = s.run("edit.delete", &json!({"table": "sites", "rows": [0]})).unwrap_err();
    assert!(err.contains("editing is turned off"), "{err}");
    assert_eq!(ids(&s), ["1", "2", "3", "4"]);
    s.run("edit.enable", &json!({"on": true})).unwrap();

    // Without a table, the layers' selected features go, as before; the table stays.
    let n = s.map().layer(cities).unwrap().dataset.features.len();
    assert_eq!(s.run("edit.delete", &Value::Null).unwrap(), json!({"deleted": 2}));
    assert_eq!(s.map().layer(cities).unwrap().dataset.features.len(), n - 2);
    assert_eq!(ids(&s), ["1", "2", "3", "4"]);
}

#[test]
fn a_saved_selection_is_read_in_range_in_order_and_once() {
    // A selection edited by hand: a row repeated, out of order, and one past the layer's end.
    let s = world();
    let mut v: Value = serde_json::to_value(&s.project).unwrap();
    let layers = v["maps"][0]["layers"].as_array_mut().unwrap();
    let i = layers.iter().position(|l| l["name"] == "Countries").unwrap();
    layers[i]["selection"] = json!([3, 1, 3, 1_000_000]);
    let p = Project::from_json(&v.to_string()).unwrap();
    let countries = p.map().layers.iter().find(|l| l.name == "Countries").unwrap();
    assert_eq!(countries.selection, [1, 3]);
    // An offline area's snapshot, edited the same way, opens with the selection put right too.
    let mut s = world();
    s.run("offline.download", &json!({"name": "Paris", "extent": [1.0, 48.0, 4.0, 50.0]})).unwrap();
    let cities = s.project.offline_areas[0].data.layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    let last = cities.dataset.features.len() - 1;
    cities.selection = vec![last, 0, last, last + 1];
    s.run("offline.open", &json!({"name": "Paris"})).unwrap();
    let mut want = vec![0, last];
    // Row 0 and the last row, once each: one row when the layer has a single feature.
    want.dedup();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().selection, want);
}

#[test]
fn standalone_tables_keep_their_ids_in_the_project_file() {
    let mut s = world();
    for name in ["sites", "sites", "notes"] {
        s.run("layer.addDataText", &json!({"fileName": format!("{name}.csv"), "text": "id,street\n1,Champ de Mars\n"})).unwrap();
    }
    s.run("table.remove", &json!({"table": "sites"})).unwrap();
    let ids: Vec<u32> = s.project.tables.iter().map(|t| t.id).collect();
    // Saved and read again: the same ids, and the next table gets one that was never used.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut p = Project::from_json(&text).unwrap();
    assert!(!text.contains("instance_id"), "runtime table identities must not change the saved format");
    assert_ne!(p.tables[0].instance_id(), s.project.tables[0].instance_id());
    assert_eq!(
        p.tables.iter().map(|t| (t.id, t.name.clone(), t.features.len())).collect::<Vec<_>>(),
        [(ids[0], "sites".to_string(), 1), (ids[1], "notes".to_string(), 1)]
    );
    let next = p.add_table(rustgis_data::Dataset::new("more", rustgis_data::GeometryType::None, Vec::new()));
    assert!(next > ids[1], "{next} after {ids:?}");
    // A file from before tables had ids, and one with an id repeated by hand: every table gets
    // an id of its own, and those that had a good one keep it.
    let mut v: Value = serde_json::from_str(&text).unwrap();
    for t in v["tables"].as_array_mut().unwrap() {
        t.as_object_mut().unwrap().remove("id");
    }
    v.as_object_mut().unwrap().remove("next_table_id");
    let old = Project::from_json(&v.to_string()).unwrap();
    assert_eq!(old.tables.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2]);
    v["tables"][0]["id"] = json!(7);
    v["tables"][1]["id"] = json!(7);
    let edited = Project::from_json(&v.to_string()).unwrap();
    assert_eq!(edited.tables.iter().map(|t| t.id).collect::<Vec<_>>(), [7, 8]);
    // A tool's table put again under its name keeps the id.
    let stats = json!({"tool": "summaryStatistics", "params": {"input": "Countries", "field": "pop_est", "case": "continent"}});
    s.run("gp.run", &stats).unwrap();
    let id = s.project.tables.last().map(|t| t.id).unwrap();
    let instance = s.project.table(id).unwrap().instance_id();
    s.run("gp.run", &stats).unwrap();
    assert_eq!((s.project.tables.len(), s.project.tables.last().map(|t| t.id)), (3, Some(id)));
    assert_ne!(s.project.table(id).unwrap().instance_id(), instance, "rerunning a tool replaces its table contents");
    // Commands and tools reach a table by its id as well as by its name, which is the first of
    // two tables sharing it.
    for v in [10, 99] {
        s.run("layer.addDataText", &json!({"fileName": "counts.csv", "text": format!("k,v\na,{v}\n")})).unwrap();
    }
    let info = s.run("info.project", &Value::Null).unwrap();
    let counts: Vec<u64> =
        info["tables"].as_array().unwrap().iter().filter(|t| t["name"] == "counts").filter_map(|t| t["id"].as_u64()).collect();
    assert_eq!((counts.len(), info["tables"][0]["rows"].as_u64()), (2, Some(1)), "{info}");
    // A name exactly as written comes before one that differs in case, for tools as for commands.
    s.run("layer.addDataText", &json!({"fileName": "Counts.csv", "text": "k,v\na,5\n"})).unwrap();
    let upper = s.project.tables.last().map(|t| t.id).unwrap();
    assert_eq!(s.table_index(&json!({"table": "Counts"})).ok().and_then(|i| s.project.tables.get(i)).map(|t| t.id), Some(upper));
    for (input, sum) in [(json!("counts"), 10.0), (json!("COUNTS"), 10.0), (json!("Counts"), 5.0), (json!(counts[1].to_string()), 99.0)] {
        s.run("gp.run", &json!({"tool": "summaryStatistics", "params": {"input": input, "field": "v"}})).unwrap();
        // The run's table is the last: put again under its name, or added.
        let out = s.project.tables.last().unwrap();
        assert_eq!(out.value(0, out.field_index("SUM_v").unwrap()), &rustgis_data::Value::Float(sum), "{input}");
    }
    // A table named as another's id: the text finds it by its name, and a number is the id.
    s.run("layer.addDataText", &json!({"fileName": format!("{}.csv", counts[1]), "text": "k,v\na,1\n"})).unwrap();
    assert_eq!(s.project.tables.last().map(|t| t.name.clone()), Some(counts[1].to_string()));
    for (input, sum) in [(json!(counts[1].to_string()), 1.0), (json!(counts[1]), 99.0)] {
        s.run("gp.run", &json!({"tool": "summaryStatistics", "params": {"input": input, "field": "v"}})).unwrap();
        let out = s.project.tables.last().unwrap();
        assert_eq!(out.value(0, out.field_index("SUM_v").unwrap()), &rustgis_data::Value::Float(sum), "{input}");
    }
    for input in [json!(9999), json!(-1), json!(1.5)] {
        assert!(s.run("gp.run", &json!({"tool": "summaryStatistics", "params": {"input": input, "field": "v"}})).is_err());
    }
    let dir = std::env::temp_dir().join(format!("rustgis-table-ids-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("counts.csv");
    s.run("share.exportTable", &json!({"table": counts[1], "path": path})).unwrap();
    assert!(std::fs::read_to_string(&path).unwrap().contains("99"));
    std::fs::remove_dir_all(&dir).ok();
    assert!(s.run("share.exportTable", &json!({"table": 9999, "path": path})).is_err());
    // The table the attribute table shows is forgotten with the table, and with the project.
    s.table_standalone = Some(id);
    s.run("table.remove", &json!({"table": ids[0]})).unwrap();
    assert_eq!(s.table_standalone, Some(id), "another table's removal leaves it");
    s.run("table.remove", &json!({"table": id})).unwrap();
    assert_eq!(s.table_standalone, None);
    s.table_standalone = Some(ids[1]);
    s.run("project.new", &Value::Null).unwrap();
    assert_eq!(s.table_standalone, None);
}

/// Export the ranked table itself, preserving ties and the source table; options are validated
/// before writing. A Summary Statistics result follows the same standalone-table path.
#[test]
fn table_export_sorts_stably_and_keeps_the_first_rows() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Cell};
    let mut s = world();
    let mut ds =
        Dataset::new("ranked", GeometryType::None, vec![Field::new("label", FieldType::Text), Field::new("score", FieldType::Integer)]);
    for (label, score) in [("z", Some(2)), ("b", None), ("c", Some(10)), ("a", Some(10)), ("d", Some(-1))] {
        ds.push(None, vec![Cell::Text(label.into()), score.map(Cell::Int).unwrap_or(Cell::Null)]);
    }
    let original = ds.clone();
    let table = s.project.add_table(ds);
    let dir = std::env::temp_dir().join(format!("rustgis-table-order-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut export = |file: &str, sort: Value, limit: Value, expected: &[&str], omitted: Option<usize>| {
        let path = dir.join(file);
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table": table, "path": path, "sort": sort, "limit": limit})).unwrap();
        let csv = std::fs::read_to_string(path).unwrap();
        let labels: Vec<_> = csv.lines().skip(1).map(|line| line.split(',').next().unwrap()).collect();
        assert_eq!(labels, expected, "{file}: {csv}");
        let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("requested limit")).collect();
        if let Some(n) = omitted {
            assert_eq!(notices.len(), 1);
            assert!(notices[0].text.contains(&format!("{n} row(s)")));
        } else {
            assert!(notices.is_empty());
        }
        assert_eq!(s.project.table(table).unwrap().dataset, original);
    };
    let number = json!([{"field": "score", "descending": true}]);
    export("desc.csv", number.clone(), Value::Null, &["c", "a", "z", "d", "b"], None);
    export("top.csv", number.clone(), json!(1), &["c"], Some(4));
    export("text.csv", json!([{"field": "label"}]), Value::Null, &["a", "b", "c", "d", "z"], None);
    export("asc.csv", json!([{"field": "score"}]), Value::Null, &["d", "z", "c", "a", "b"], None);
    export("multi.csv", json!([{"field": "score", "descending": true}, {"field": "label"}]), json!(20), &["a", "c", "z", "d", "b"], None);
    export("default.csv", Value::Null, Value::Null, &["z", "b", "c", "a", "d"], None);
    export("first.csv", Value::Null, json!(2), &["z", "b"], Some(3));
    export("empty.csv", number, json!(0), &[], Some(5));
    for bad in [
        json!({"sort": [{"field": "missing"}]}),
        json!({"sort": "score"}),
        json!({"sort": [{}]}),
        json!({"sort": [{"field": "score", "descending": "yes"}]}),
        json!({"limit": -1}),
        json!({"limit": 1.5}),
        json!({"limit": "2"}),
    ] {
        let path = dir.join("refused.csv");
        let mut params = bad.clone();
        params["table"] = json!(table);
        params["path"] = json!(path);
        let error = s.run("share.exportTable", &params).unwrap_err();
        if bad["sort"][0]["field"] == "missing" {
            assert!(error.contains("no field named 'missing'"), "{error}");
        }
        assert!(!path.exists(), "invalid options must not write: {bad}");
    }
    s.run(
        "gp.run",
        &json!({"tool": "summaryStatistics", "params": {
            "input": "ranked", "case": ["label"], "statistics": [{"field": "score", "statistic": "SUM"}],
        }}),
    )
    .unwrap();
    let stats = s.project.tables.last().unwrap().id;
    let path = dir.join("summary.csv");
    s.run("share.exportTable", &json!({"table": stats, "path": path, "sort": [{"field": "SUM_score", "descending": true}], "limit": 2}))
        .unwrap();
    let csv = std::fs::read_to_string(path).unwrap();
    assert_eq!(csv.lines().skip(1).map(|line| line.split(',').next().unwrap()).collect::<Vec<_>>(), ["a", "c"]);
    // The writer turns nonfinite numbers into blank cells; they must sort alongside nulls,
    // including stable ties between all four forms, and never displace the largest finite row.
    let mut ds =
        Dataset::new("nonfinite", GeometryType::None, vec![Field::new("label", FieldType::Text), Field::new("score", FieldType::Double)]);
    for (label, score) in [
        ("nan", Cell::Float(f64::NAN)),
        ("high", Cell::Int(9)),
        ("inf", Cell::Float(f64::INFINITY)),
        ("null", Cell::Null),
        ("low", Cell::Float(-2.5)),
        ("neg-inf", Cell::Float(f64::NEG_INFINITY)),
    ] {
        ds.push(None, vec![Cell::Text(label.into()), score]);
    }
    let table = s.project.add_table(ds);
    for (descending, want) in
        [(true, vec!["high", "low", "nan", "inf", "null", "neg-inf"]), (false, vec!["low", "high", "nan", "inf", "null", "neg-inf"])]
    {
        let path = dir.join(format!("nonfinite-{descending}.geojson"));
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table": table, "path": path, "sort": [{"field":"score", "descending":descending}]})).unwrap();
        let written: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let rows = written["features"].as_array().unwrap();
        assert_eq!(rows.iter().map(|row| row["properties"]["label"].as_str().unwrap()).collect::<Vec<_>>(), want);
        assert!(rows.iter().skip(2).all(|row| row["properties"]["score"].is_null()), "{written}");
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("3") && n.text.contains("null")));
    }
    let path = dir.join("finite-top.geojson");
    let mark = s.notice_mark();
    s.run("share.exportTable", &json!({"table":table,"path":path,"sort":[{"field":"score","descending":true}],"limit":1})).unwrap();
    let written: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(written["features"][0]["properties"]["label"], "high");
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("written as null")));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn select_symbolize_undo_redo() {
    let mut s = world();
    let r = s.run("select.byAttributes", &json!({"layer": "Countries", "where": "continent = 'Africa'"})).unwrap();
    assert!(r["selected"].as_u64().unwrap() > 40);
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    assert_eq!(s.map().layer_by_name("Countries").unwrap().renderer.kind_label(), "Unique Values");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Countries").unwrap().renderer.kind_label(), "Graduated Colors");
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Countries").unwrap().renderer.kind_label(), "Unique Values");
}

#[test]
fn geoprocessing_adds_layers_and_history() {
    let mut s = world();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 200}})).unwrap();
    assert!(s.map().layer_by_name("Cities_Buffer").is_some());
    s.run("gp.run", &json!({"tool": "summaryStatistics", "params": {"input": "Countries", "field": "pop_est", "case": "continent"}}))
        .unwrap();
    assert_eq!(s.project.tables.len(), 1);
    assert!(s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Nope"}})).is_err());
    assert_eq!(s.project.gp_history.len(), 2, "a failed run restores the project");
}

/// Simulation intersects selected polygons with the query for both count modes; an empty
/// intersection stays empty, and an unreadable saved query keeps the selection with a notice.
#[test]
fn simulation_respects_selected_polygons_and_the_definition_query() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};

    for field_count in [false, true] {
        for (query, selection, expected) in [
            ("number = 2", vec![0, 1], vec![1]),
            ("number = 2", vec![], vec![1]),
            ("number = 2", vec![0], vec![]),
            ("", vec![0, 1], vec![0, 1]),
            ("missing = 1", vec![0, 1], vec![0, 1]),
        ] {
            let mut s = new_session(Project::default());
            let mut ds = Dataset::new(
                "Polygons {error}",
                GeometryType::Polygon,
                vec![Field::new("number", FieldType::Integer), Field::new("count", FieldType::Integer)],
            );
            for row in 0..3 {
                let x = 10.0 * row as f64;
                let ring =
                    vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 1.0), Coord::new(x, 0.0)];
                ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Cell::Int(row + 1), Cell::Int(2)]);
            }
            let id = s.map_mut().add_dataset(ds);
            let layer = s.map_mut().layer_mut(id).unwrap();
            layer.selection = selection;
            // Saved projects can retain a query whose field no longer exists.
            layer.definition_query = Some(query.into());
            let mut params = json!({"layer": id, "count": 2, "seed": 3});
            if field_count {
                params["field"] = json!("count");
                params["rate"] = json!(1);
            }
            let mark = s.notice_mark();
            let result = s.run("analysis.simulate", &params).unwrap();
            assert_eq!(result["points"], expected.len() * 2, "query={query:?}, field_count={field_count}");
            let output = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
            let origins: Vec<_> = (0..output.dataset.features.len()).map(|row| output.dataset.value(row, 0).to_value()).collect();
            let expected_origins: Vec<_> = expected.iter().flat_map(|row| [Cell::Int(*row), Cell::Int(*row)]).collect();
            assert_eq!(origins, expected_origins);
            let notices = s.notices_since(mark);
            assert_eq!(notices.len(), usize::from(query == "missing = 1"), "{notices:?}");
            if query == "missing = 1" {
                assert!(notices[0].text.contains("Polygons {error}") && notices[0].text.contains("missing"), "{notices:?}");
                assert_eq!(notices[0].loss(), Some(rustgis_data::loss::LossCode::AssumedNoQuery));
                let translated = notices[0].translated(|key, args| {
                    if key == "{layer}: {error}" {
                        assert_eq!(args.iter().find(|(key, _)| *key == "layer").map(|(_, value)| *value), Some("Polygons {error}"));
                        assert!(args.iter().any(|(key, value)| *key == "error" && value.contains("missing")));
                    } else {
                        assert_eq!(key, "{count} layer with an unreadable definition query; reading without that query: {layers}");
                        assert_eq!(args.iter().find(|(key, _)| *key == "count").map(|(_, value)| *value), Some("1"));
                    }
                    key.to_string()
                });
                assert!(translated.is_some(), "the query fallback must retain a translatable template");
            }
        }
    }
}

/// Routes use the query-visible network, even when only one segment is selected. A broken
/// saved query keeps that network with one typed notice rather than silently bypassing it.
#[test]
fn route_reports_unreadable_query_and_keeps_query_only_network() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};

    for (query, succeeds, warns) in [
        ("", true, false),
        ("number >= 1", true, false),
        ("number = 1", false, false),
        ("number > 2", false, false),
        ("missing = 1", true, true),
    ] {
        let mut s = new_session(Project::default());
        let mut ds = Dataset::new("Roads {error}", GeometryType::Polyline, vec![Field::new("number", FieldType::Integer)]);
        for row in 0..2 {
            ds.push(
                Some(Geometry::Line(vec![vec![Coord::new(row as f64, 0.0), Coord::new(row as f64 + 1.0, 0.0)]])),
                vec![Cell::Int(row + 1)],
            );
        }
        let id = s.map_mut().add_dataset(ds);
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.selection = vec![0];
        layer.definition_query = Some(query.into());
        let mark = s.notice_mark();
        let result = s.run("analysis.route", &json!({"layer": id, "from": [0, 0], "to": [2, 0], "snapDistance": 1}));
        assert_eq!(result.is_ok(), succeeds, "{query}: {result:?}");
        if let Ok(result) = result {
            assert_eq!(result["segments"], 2, "the selected segment alone cannot connect the endpoints");
            let output = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
            assert_eq!(output.dataset.features.len(), 1);
        }
        let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("definition query")).collect();
        assert_eq!(notices.len(), usize::from(warns), "{query}: {notices:?}");
        if warns {
            assert!(notices[0].text.contains("Roads {error}") && notices[0].text.contains("missing"));
            assert_eq!(notices[0].loss(), Some(rustgis_data::loss::LossCode::AssumedNoQuery));
            assert!(
                notices[0]
                    .translated(|key, args| {
                        if key == "{layer}: {error}" {
                            assert_eq!(args.iter().find(|(key, _)| *key == "layer").map(|(_, value)| *value), Some("Roads {error}"));
                        } else {
                            assert_eq!(key, "{count} layer with an unreadable definition query; reading without that query: {layers}");
                        }
                        key.to_string()
                    })
                    .is_some()
            );
        }
    }
}

/// Neighborhood searches ignore old selections, replace them only on request, and report
/// broken saved queries once across affected layers, including layers with no nearby rows.
#[test]
fn neighborhood_reports_unreadable_queries_and_keeps_query_only_search() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};

    for (query, expected) in [("", vec![0, 1]), ("number = 2", vec![1]), ("number > 3", vec![]), ("missing = 1", vec![0, 1])] {
        let mut s = new_session(Project::default());
        let mut ids = Vec::new();
        for (name, latitude, visible) in [("Near {error}", 0.0, true), ("Far {layer}", 10.0, true), ("Hidden", 0.0, false)] {
            let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("number", FieldType::Integer)]);
            for row in 0..3 {
                ds.push(Some(Geometry::Point(Coord::new(row as f64 * 0.01, latitude))), vec![Cell::Int(row + 1)]);
            }
            let id = s.map_mut().add_dataset(ds);
            let layer = s.map_mut().layer_mut(id).unwrap();
            layer.selection = vec![2];
            layer.definition_query = Some(query.into());
            layer.visible = visible;
            ids.push(id);
        }
        // Exercise a saved broken query, rather than the query-setting command's validation.
        let saved = serde_json::to_string(&s.project).unwrap();
        let mut s = new_session(Project::from_json(&saved).unwrap());
        for select in [false, true] {
            let mark = s.notice_mark();
            let result = s.run("analysis.neighborhood", &json!({"lon": 0, "lat": 0, "radius": 1500, "select": select})).unwrap();
            assert_eq!(result["layers"].as_array().unwrap().len(), usize::from(!expected.is_empty()), "{query}: {result}");
            if !expected.is_empty() {
                assert_eq!(result["layers"][0]["count"], expected.len());
                assert_eq!(result["layers"][0]["sums"]["number"].as_f64(), Some(expected.iter().map(|r| r + 1).sum::<usize>() as f64));
            }
            assert_eq!(s.map().layer(ids[0]).unwrap().selection, if select { expected.clone() } else { vec![2] });
            for id in &ids[1..] {
                assert_eq!(s.map().layer(*id).unwrap().selection, if select { vec![] } else { vec![2] });
            }
            let notices = s.notices_since(mark);
            assert_eq!(notices.len(), usize::from(query == "missing = 1"), "{notices:?}");
            if query == "missing = 1" {
                assert!(
                    notices[0].text.contains("Near {error}")
                        && notices[0].text.contains("Far {layer}")
                        && !notices[0].text.contains("Hidden")
                );
                assert!(
                    notices[0]
                        .translated(|key, args| {
                            assert!(
                                !key.contains("missing") && !key.contains("Near") && !key.contains("Far"),
                                "literal data became a template: {key}"
                            );
                            if key.contains("unreadable definition") {
                                assert_eq!(args.iter().find(|(key, _)| *key == "count").map(|(_, value)| *value), Some("2"));
                            }
                            if key == "{layer}: {error}" {
                                assert!(args.iter().any(|(key, value)| *key == "layer" && ["Near {error}", "Far {layer}"].contains(value)));
                                assert!(args.iter().any(|(key, value)| *key == "error" && value.contains("missing")));
                            }
                            key.to_string()
                        })
                        .is_some()
                );
            }
        }
    }
}

/// Six layers with unreadable queries name five and count the last one in the singular.
#[test]
fn six_unreadable_queries_count_one_more_layer() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut s = new_session(Project::default());
    for i in 0..6 {
        let mut ds = Dataset::new(format!("Road {i}"), GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let id = s.map_mut().add_dataset(ds);
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("missing = 1".into());
    }
    let mark = s.notice_mark();
    s.run("analysis.neighborhood", &json!({"lon": 0, "lat": 0, "radius": 100})).unwrap();
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    let text = &notices[0].text;
    assert!(text.starts_with("6 layers with unreadable definition queries"), "{text}");
    assert_eq!(notices[0].loss(), Some(rustgis_data::loss::LossCode::AssumedNoQuery));
    assert!(text.ends_with("; 1 more layer"), "{text}");
    assert!(!text.contains("1 more layers"), "{text}");
}

/// The fallback count covers every searched layer, while the recursive diagnostic list stays
/// bounded and says how many layer details it omitted.
#[test]
fn neighborhood_bounds_query_notice_details_and_keeps_total_count() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let mut s = new_session(Project::default());
    for i in 0..7 {
        let mut ds = Dataset::new(format!("Road {i}"), GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
        let id = s.map_mut().add_dataset(ds);
        s.map_mut().layer_mut(id).unwrap().definition_query = Some("missing = 1".into());
    }
    let names: Vec<_> = s.map().layers.iter().map(|layer| layer.name.clone()).collect();
    let mark = s.notice_mark();
    let result = s.run("analysis.neighborhood", &json!({"lon": 0, "lat": 0, "radius": 100})).unwrap();
    assert_eq!(result["layers"].as_array().unwrap().len(), 7);
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1);
    let text = &notices[0].text;
    assert!(text.starts_with("7 layers with unreadable definition queries"), "{text}");
    assert!(text.contains("2 more layers"), "{text}");
    for name in names.iter().take(5) {
        assert!(text.contains(name), "{text}");
    }
    for name in names.iter().skip(5) {
        assert!(!text.contains(name), "{text}");
    }
}

/// Pivot Table adds a standalone table in one undo step: a row for each continent and a field for
/// each income group, holding the population summed over that continent's countries in the group.
#[test]
fn pivot_table_adds_a_table_in_one_undo_step() {
    let mut s = world();
    let countries = s.map().layer_by_name("Countries").map(|l| l.dataset.clone()).unwrap();
    let total: f64 =
        (0..countries.features.len()).filter_map(|r| countries.value(r, countries.field_index("pop_est").unwrap()).as_f64()).sum();
    let params = json!({"input": "Countries", "fields": "continent", "pivot": "income_grp", "value": "pop_est", "statistic": "SUM"});
    s.run("gp.run", &json!({"tool": "pivotTable", "params": params})).unwrap();
    let t = s.project.tables.last().unwrap();
    assert_eq!(t.name, "Countries_Pivot");
    assert_eq!(t.fields.first().map(|f| f.name.as_str()), Some("continent"));
    assert!(t.fields.len() > 2 && t.fields.iter().skip(1).all(|f| f.name.starts_with("income_grp")), "{:?}", t.fields);
    let cells: f64 = (0..t.features.len()).flat_map(|r| (1..t.fields.len()).filter_map(move |c| t.value(r, c).as_f64())).sum();
    assert!((cells - total).abs() < 1.0, "{cells} != {total}");
    assert_eq!(s.project.gp_history.len(), 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.project.tables.is_empty());
}

#[test]
fn spatial_join_command_joins_layers_and_records_history() {
    let mut s = world();
    s.run(
        "gp.spatialJoin",
        &json!({
            "target": "Cities",
            "join": "Countries",
            "match": "Intersects",
            "operation": "Join one to one",
            "output": "Joined_Cities"
        }),
    )
    .unwrap();
    let l = s.map().layer_by_name("Joined_Cities").unwrap();
    assert_eq!(l.dataset.features.len(), s.map().layer_by_name("Cities").unwrap().dataset.features.len());
    assert!(l.dataset.field_index("join_count").is_some());
    assert_eq!(s.project.gp_history.len(), 1);

    s.run(
        "gp.run",
        &json!({
            "tool": "spatialJoin",
            "params": {
                "target": "Countries",
                "join": "Cities",
                "match": "Contains",
                "output": "Countries_With_Cities"
            }
        }),
    )
    .unwrap();
    assert!(s.map().layer_by_name("Countries_With_Cities").is_some());
}

#[test]
fn editing_features_and_fields() {
    let mut s = world();
    s.run(
        "edit.addFeature",
        &json!({"layer": "Cities", "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}, "attributes": {"name": "Null Island"}}),
    )
    .unwrap();
    let n = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    assert!(
        s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": {"type": "LineString", "coordinates": [[0,0],[1,1]]}})).is_err()
    );
    s.run("edit.addField", &json!({"layer": "Cities", "name": "score", "type": "double"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "score", "expression": "pop_max / 1000"})).unwrap();
    s.run("edit.delete", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().dataset.features.len(), n - 1);
}

#[test]
fn deleting_features_repacks_changed_parts_and_undo_restores_them() {
    use rustgis_data::{Coord, Dataset, Feature, Features, Field, FieldType, Geometry, GeometryType, Value as Attr};

    // The final two parts fit together once each loses a row. Undo also
    // holds the untouched first part, which should still be shared.
    let part = Features::ROWS_PER_PART;
    let removed = [part, 2 * part];
    let mut s = world();
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    let rows: Vec<_> = (0..2 * part + 2)
        .map(|i| {
            Feature::new(i as u64 + 1, Some(Geometry::Point(Coord::new(i as f64 / 100.0, 1.0))), vec![Attr::Text(format!("point {i}"))])
        })
        .collect();
    ds.features = rows.clone().into();
    let id = s.map_mut().add_layer(rustgis_map::Layer::new(0, ds));
    s.run("select.rows", &json!({"layer": id, "rows": removed})).unwrap();
    let features = |s: &Session| s.map().layer(id).unwrap().dataset.features.clone();
    let before = features(&s);
    let untouched: Vec<_> = before.pieces().take(3).map(|piece| piece.id()).collect();
    assert_eq!(before.pieces().count(), 9);
    s.run("edit.delete", &Value::Null).unwrap();
    let after = features(&s);
    assert_eq!(after.pieces().count(), 6);
    assert_eq!(after.pieces().take(3).map(|piece| piece.id()).collect::<Vec<_>>(), untouched);
    let expected: Vec<_> = rows.iter().enumerate().filter(|(i, _)| !removed.contains(i)).map(|(_, row)| row.clone()).collect();
    assert_eq!(after.to_rows(), expected);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(features(&s).to_rows(), rows);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(features(&s), after);
}

/// A value written into a whole-number field says what it lost, with its code: a fraction cut, a
/// value that isn't a number written as null, one past the 64-bit range clamped; a whole number
/// and an empty value lose nothing.
#[test]
fn set_value_says_what_a_whole_number_field_took_with_its_code() {
    use rustgis_data::loss::LossCode::*;
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "count", "type": "integer"})).unwrap();
    for (value, code) in [
        (json!(2.5), Some(ChangedTruncated)),
        (json!("many"), Some(DroppedValue)),
        (json!(1e30), Some(DroppedValue)),
        (json!(7), None),
        (json!(""), None),
    ] {
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "count", "value": value})).unwrap();
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("field 'count'")).map(|n| n.loss()).collect();
        assert_eq!(said, code.into_iter().map(Some).collect::<Vec<_>>(), "{value}");
    }
}

#[test]
fn yes_no_text_that_isnt_yes_or_no_is_refused_or_said_never_read_as_no() {
    use rustgis_data::{Value as V, loss::LossCode};
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "flag", "type": "boolean"})).unwrap();
    let cell = |s: &Session, row: usize| {
        let ds = &s.map().layer_by_name("Cities").unwrap().dataset;
        ds.value(row, ds.field_index("flag").unwrap()).to_value()
    };
    // The yes/no words go in, and a whole number is yes when it isn't 0; anything else is refused.
    for (value, held) in [(json!(" No "), false), (json!("t"), true), (json!(2), true), (json!(0), false)] {
        s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "flag", "value": value})).unwrap();
        assert_eq!(cell(&s, 0), V::Bool(held), "{value}");
    }
    let err = s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "flag", "value": "maybe"})).unwrap_err();
    assert_eq!(err, "'maybe' isn't a Boolean value");
    let err = s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "flag", "value": 0.5})).unwrap_err();
    assert_eq!(err, "'0.5' isn't a Boolean value");
    let err = s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "flag", "value": 1e-7})).unwrap_err();
    assert!(err.ends_with("isn't a Boolean value"), "not the 0 it shows as: {err}");
    let err = s.run("edit.template", &json!({"layer": "Cities", "name": "T", "defaults": {"flag": 1e-7}})).unwrap_err();
    assert_eq!(err, "field 'flag': '0.0000001' isn't a Boolean value", "named as given");
    assert_eq!(cell(&s, 0), V::Bool(false), "a refused value leaves the cell as it was");
    // Calculate Field writes null for a result that isn't yes or no, and says so; clean results say nothing.
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "flag", "expression": "'yes'"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("Calculate Field")), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "flag", "expression": "'maybe'"})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("'flag' is null in")).map(|n| n.loss()).collect();
    assert_eq!(said, [Some(LossCode::DroppedValue)], "{:?}", s.notices_since(mark));
    assert_eq!(cell(&s, 0), V::Null);
    // Paste: the same.
    let point = json!({"type": "Point", "coordinates": [0.0, 0.0]});
    let pasted = |flags: &[&str]| {
        let features: Vec<Value> = flags.iter().map(|f| json!({"type": "Feature", "geometry": point, "properties": {"flag": f}})).collect();
        json!({"layer": "Cities", "text": json!({"type": "FeatureCollection", "features": features}).to_string()})
    };
    let mark = s.notice_mark();
    s.run("edit.paste", &pasted(&["yes", "N", ""])).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("is null in")), "{:?}", s.notices_since(mark));
    s.run("edit.undo", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("edit.paste", &pasted(&["yes", "maybe", "later"])).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("'flag' is null in 2 features")).map(|n| n.loss()).collect();
    assert_eq!(said, [Some(LossCode::DroppedValue)], "{:?}", s.notices_since(mark));
    s.run("edit.undo", &Value::Null).unwrap();
}

#[test]
fn a_default_its_field_cant_hold_as_given_is_refused_when_set() {
    use rustgis_data::Value as V;
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "n", "type": "long"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "flag", "type": "boolean"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "x", "type": "double"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "kind", "type": "long"})).unwrap();
    for (field, value) in [("n", json!(2.7)), ("n", json!("seven")), ("n", json!(1e30)), ("flag", json!("maybe"))] {
        let defaults = json!({field: value});
        let err = s.run("edit.template", &json!({"layer": "Cities", "name": "T", "defaults": defaults})).unwrap_err();
        assert!(err.starts_with(&format!("field '{field}': ")) && (err.contains("isn't a") || err.contains("as given")), "{value}: {err}");
        let subtypes = json!([{"code": 1, "name": "One", "defaults": defaults}]);
        let err = s.run("data.subtypes", &json!({"layer": "Cities", "field": "kind", "subtypes": subtypes})).unwrap_err();
        assert!(err.starts_with(&format!("field '{field}': ")), "{value}: {err}");
    }
    let err = s.run("edit.template", &json!({"layer": "Cities", "name": "T", "defaults": {"x": 9_007_199_254_740_993_i64}})).unwrap_err();
    assert_eq!(err, "field 'x': a Double field can't hold '9007199254740993' as given");
    for (field, text) in
        [("x", "9007199254740993.0"), ("x", "12345678901234567890"), ("n", "1.00000000000000001e0"), ("n", "9007199254740993e0")]
    {
        let err = s.run("edit.template", &json!({"layer": "Cities", "name": "T", "defaults": {field: text}})).unwrap_err();
        assert_eq!(err, format!("field '{field}': a {} field can't hold '{text}' as given", if field == "n" { "Long" } else { "Double" }));
    }
    // edit.setValue keeps such values, and says what holding them lost; exact ones say nothing.
    for (field, value, said) in [
        ("x", json!(9_007_199_254_740_993_i64), Some(rustgis_data::loss::LossCode::ChangedRounded)),
        ("x", json!("9007199254740993.0"), Some(rustgis_data::loss::LossCode::ChangedRounded)),
        ("x", json!("9007199254740992.0"), None),
        ("x", json!(0.1), None),
        ("n", json!("2.0000000000000000001e0"), Some(rustgis_data::loss::LossCode::ChangedTruncated)),
        ("n", json!("1e3"), None),
        ("n", json!("9007199254740993e0"), Some(rustgis_data::loss::LossCode::ChangedRounded)),
        ("n", json!("9007199254740992e0"), None),
    ] {
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": field, "value": value})).unwrap();
        let codes: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
        assert_eq!(codes, said.into_iter().collect::<Vec<_>>(), "{value}");
        s.run("edit.undo", &Value::Null).unwrap();
    }
    let err = s.run("data.contingentValues", &json!({"layer": "Cities", "name": "C", "fields": ["n", "flag"], "combos": [[2.5, true]]}));
    assert_eq!(err.unwrap_err(), "field 'n': a Long field can't hold '2.5' as given");
    let err = s.run("data.domain", &json!({"layer": "Cities", "field": "flag", "coded": [[true, "Yes"], ["maybe", "Maybe"]]})).unwrap_err();
    assert_eq!(err, "field 'flag': 'maybe' isn't a Boolean value");
    assert!(s.map().layer_by_name("Cities").unwrap().design.templates.is_empty(), "a refused template isn't added");
    // Defaults the fields hold as given are kept, and fill new features with nothing to say.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "note", "type": "text"})).unwrap();
    let defaults = json!({"n": 2.0, "flag": "yes", "x": "9007199254740992.0", "note": 0.1234567});
    s.run("edit.template", &json!({"layer": "Cities", "name": "T", "defaults": defaults})).unwrap();
    let mark = s.notice_mark();
    let point = json!({"type": "Point", "coordinates": [0.0, 0.0]});
    let row = s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": point, "template": "T"})).unwrap()["row"].as_u64().unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    let ds = &s.map().layer_by_name("Cities").unwrap().dataset;
    let row = row as usize;
    assert_eq!(
        (ds.value(row, ds.field_index("n").unwrap()), ds.value(row, ds.field_index("flag").unwrap())),
        (rustgis_data::ValueRef::Int(2), rustgis_data::ValueRef::Bool(true))
    );
    assert_eq!(ds.value(row, ds.field_index("note").unwrap()), &V::Text("0.1234567".into()), "in full, not to six places");
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "note", "value": 0.1234567})).unwrap();
    let ds = &s.map().layer_by_name("Cities").unwrap().dataset;
    assert_eq!(ds.value(0, ds.field_index("note").unwrap()), &V::Text("0.1234567".into()), "edit.setValue too");
    s.run("edit.undo", &Value::Null).unwrap();
    // Calculate Field and Paste say what a decimal field rounds; exact values say nothing.
    // (A number written in an expression is read as a decimal when it is parsed, so text stands in.)
    for (expression, said) in
        [("'9007199254740993.0'", true), ("'9007199254740993'", true), ("'9007199254740992.0'", false), ("0.1", false)]
    {
        let mark = s.notice_mark();
        s.run("edit.calculateField", &json!({"layer": "Cities", "field": "x", "expression": expression})).unwrap();
        let codes: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
        assert_eq!(codes.contains(&rustgis_data::loss::LossCode::ChangedRounded), said, "{expression}: {:?}", s.notices_since(mark));
        s.run("edit.undo", &Value::Null).unwrap();
    }
    for (x, said) in [(json!(9_007_199_254_740_993_i64), true), (json!(0.1), false)] {
        let feature = json!({"type": "Feature", "geometry": {"type": "Point", "coordinates": [0.0, 0.0]}, "properties": {"x": x}});
        let text = json!({"type": "FeatureCollection", "features": [feature]}).to_string();
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": "Cities", "text": text})).unwrap();
        let codes: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
        assert_eq!(codes.contains(&rustgis_data::loss::LossCode::ChangedRounded), said, "{x}: {:?}", s.notices_since(mark));
        s.run("edit.undo", &Value::Null).unwrap();
    }
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "note", "expression": "0.1234567"})).unwrap();
    let ds = &s.map().layer_by_name("Cities").unwrap().dataset;
    assert_eq!(ds.value(0, ds.field_index("note").unwrap()), &V::Text("0.1234567".into()), "Calculate Field too");
    s.run("edit.undo", &Value::Null).unwrap();
    // A subtype's defaults fill a new feature of its code. One saved before defaults were
    // checked, that its field can't hold as given, is left out and said.
    let subtypes = json!([{"code": 1, "name": "One", "defaults": {"n": "7", "flag": "no"}}]);
    s.run("data.subtypes", &json!({"layer": "Cities", "field": "kind", "subtypes": subtypes, "symbolize": false})).unwrap();
    let new = |s: &mut Session| {
        let mark = s.notice_mark();
        let row = s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": point, "attributes": {"kind": 1}})).unwrap()["row"]
            .as_u64()
            .unwrap();
        let ds = &s.map().layer_by_name("Cities").unwrap().dataset;
        let held = (
            ds.value(row as usize, ds.field_index("n").unwrap()).to_value(),
            ds.value(row as usize, ds.field_index("flag").unwrap()).to_value(),
        );
        let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| (n.text.clone(), n.loss())).collect();
        s.run("edit.undo", &Value::Null).unwrap();
        (held, said)
    };
    assert_eq!(new(&mut s), ((V::Int(7), V::Bool(false)), vec![]));
    let cities = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    let defaults = &mut cities.design.subtypes.as_mut().unwrap().subtypes[0].defaults;
    defaults.iter_mut().find(|(f, _)| f == "n").unwrap().1 = V::Float(2.7);
    let (held, said) = new(&mut s);
    assert_eq!(held, (V::Null, V::Bool(false)));
    assert_eq!(
        said,
        [(
            "Cities: subtype defaults left out of 1 new feature, as their fields can't hold them as given: 'n'".to_string(),
            Some(rustgis_data::loss::LossCode::DroppedValue)
        )]
    );
}

/// A date field is added, edited as ISO text, compared in a where clause, calculated, offered to
/// the time slider, and kept as dates through a project save; arithmetic on it is an error, and
/// text that isn't a date is reported, not quietly stored as null.
#[test]
fn date_fields_work_from_adding_to_saving() {
    use rustgis_data::Value as V;
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "founded", "type": "date"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "seen", "type": "datetime"})).unwrap();
    let fields = s.run("layer.fields", &json!({"layer": "Cities"})).unwrap();
    let types: Vec<&str> = fields.as_array().unwrap().iter().filter_map(|f| f["type"].as_str()).collect();
    assert!(types.ends_with(&["Date", "DateTime"]), "{types:?}");
    for (row, day) in [(0, "2026-03-05"), (1, "1999-12-31"), (2, "2026-01-01")] {
        s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "founded", "value": day})).unwrap();
    }
    let selected = s.run("select.byAttributes", &json!({"layer": "Cities", "where": "founded >= '2026-01-01'"})).unwrap();
    assert_eq!(selected["selected"], 2);
    s.run("select.clear", &Value::Null).unwrap();
    let err = s.run("edit.calculateField", &json!({"layer": "Cities", "field": "founded", "expression": "founded + 30"})).unwrap_err();
    assert!(err.contains("arithmetic on dates"), "{err}");
    // Also for a date field named like a literal, which the earlier calculator reads first.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "true", "type": "date"})).unwrap();
    let err = s.run("edit.calculateField", &json!({"layer": "Cities", "field": "founded", "expression": "true + 1"})).unwrap_err();
    assert!(err.contains("arithmetic on dates"), "{err}");
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "true"})).unwrap();
    // A date into a date-time field is its midnight; text that isn't a date is reported.
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "seen", "expression": "founded"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("Calculate Field")), "clean results give no notice");
    let cell = |s: &Session, layer: &str, row: usize, field: &str| {
        let ds = &s.map().layer_by_name(layer).unwrap().dataset;
        ds.value(row, ds.field_index(field).unwrap()).to_string()
    };
    assert_eq!(cell(&s, "Cities", 0, "seen"), "2026-03-05T00:00:00");
    // A template's default a date field can't hold is refused, as edit.addFeature refuses it.
    let err = s.run("edit.template", &json!({"layer": "Cities", "name": "Old", "defaults": {"founded": "soon"}})).unwrap_err();
    assert_eq!(err, "field 'founded': 'soon' isn't a Date value");
    // A native caller's date-time default keeps only its day in a date field, and that is said; a
    // midnight without a zone loses nothing.
    s.run("edit.template", &json!({"layer": "Cities", "name": "Old", "defaults": {"founded": "2026-03-05"}})).unwrap();
    let here = json!({"type": "Point", "coordinates": [0.0, 0.0]});
    for (when, said) in [("2026-03-07T14:30:00", true), ("2026-03-07T00:00:00", false)] {
        let t = rustgis_data::DateTime::parse(when).unwrap();
        let cities = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
        let old = cities.design.templates.iter_mut().find(|x| x.name == "Old").unwrap();
        old.defaults[0].1 = V::DateTime(t);
        let mark = s.notice_mark();
        let row =
            s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": here, "template": "Old"})).unwrap()["row"].as_u64().unwrap();
        let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        let hits: Vec<_> = notices.iter().filter(|(n, _)| n.contains("field 'founded'") && n.contains("kept only its day")).collect();
        assert_eq!(!hits.is_empty(), said, "{when}: {notices:?}");
        assert!(hits.iter().all(|(_, loss)| *loss == Some(rustgis_data::loss::LossCode::DroppedTime)), "{when}: {notices:?}");
        assert_eq!(cell(&s, "Cities", row as usize, "founded"), "2026-03-07");
        s.run("edit.undo", &Value::Null).unwrap();
    }
    // A date default for a yes/no field is null, and said.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "flag", "type": "boolean"})).unwrap();
    s.run("edit.template", &json!({"layer": "Cities", "name": "Old", "defaults": {"flag": true}})).unwrap();
    let cities = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    let old = cities.design.templates.iter_mut().find(|x| x.name == "Old").unwrap();
    old.defaults[0].1 = V::parse("2026-03-07", rustgis_data::FieldType::Date);
    let mark = s.notice_mark();
    s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": here, "template": "Old"})).unwrap();
    let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(notices.iter().any(|n| n.contains("field 'flag'") && n.contains("isn't a yes/no value")), "{notices:?}");
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "flag"})).unwrap();
    s.run("edit.template", &json!({"layer": "Cities", "name": "Old", "remove": true})).unwrap();
    // A date-time with a time of day, into a date field by Calculate Field or Paste, keeps its day, and that is said.
    s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "seen", "value": "2026-03-07T14:30:00"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "founded", "expression": "seen"})).unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text == "Calculate Field: 'founded' holds dates, so 1 result kept only its day"),
        "{:?}",
        s.notices_since(mark)
    );
    assert_eq!(cell(&s, "Cities", 0, "founded"), "2026-03-07");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(cell(&s, "Cities", 0, "founded"), "2026-03-05");
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "seen > '2026-03-05T12:00:00'"})).unwrap();
    s.run("edit.copy", &Value::Null).unwrap();
    s.run("edit.pasteSpecial", &json!({"name": "Moments"})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Moments", "field": "seen"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Moments", "name": "seen", "type": "date"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.paste", &json!({"layer": "Moments"})).unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text == "Paste: 'seen' holds dates, so 1 result kept only its day"
            && n.loss() == Some(rustgis_data::loss::LossCode::DroppedTime)),
        "{:?}",
        s.notices_since(mark)
    );
    let pasted = s.map().layer_by_name("Moments").unwrap().dataset.features.len() - 1;
    assert_eq!(cell(&s, "Moments", pasted, "seen"), "2026-03-07");
    s.run("layer.remove", &json!({"layer": "Moments"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "seen", "value": "2026-03-05T00:00:00"})).unwrap();
    let err = s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "founded", "value": "soon"})).unwrap_err();
    assert_eq!(err, "'soon' isn't a Date value");
    // So is any other value a date field can't hold, given as a number.
    let err = s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "founded", "value": 20260305})).unwrap_err();
    assert_eq!(err, "'20260305' isn't a Date value");
    let point = json!({"type": "Point", "coordinates": [0.0, 0.0]});
    let err = s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": point, "attributes": {"founded": 20260305}})).unwrap_err();
    assert_eq!(err, "field 'founded': '20260305' isn't a Date value");
    let added = s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": point, "attributes": {"founded": "2026-03-05"}})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    // `<null>` asks for null, as in the table and edit.setValue.
    s.run("edit.addFeature", &json!({"layer": "Cities", "geometry": point, "attributes": {"founded": "<null>"}})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    // Pasted dates go in; a value the field can't hold is said, and empty text is no loss.
    let pasted = |founded: &[&str]| {
        let features: Vec<Value> =
            founded.iter().map(|f| json!({"type": "Feature", "geometry": point, "properties": {"founded": f}})).collect();
        json!({"layer": "Cities", "text": json!({"type": "FeatureCollection", "features": features}).to_string()})
    };
    let mark = s.notice_mark();
    s.run("edit.paste", &pasted(&["2026-03-05", ""])).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("is null in")), "{:?}", s.notices_since(mark));
    s.run("edit.undo", &Value::Null).unwrap();
    let mark = s.notice_mark();
    s.run("edit.paste", &pasted(&["2026-03-05", "soon", "March 5"])).unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text == "Paste: 'founded' is null in 2 features, whose value isn't a Date value"),
        "{:?}",
        s.notices_since(mark)
    );
    s.run("edit.undo", &Value::Null).unwrap();
    // So does a result of empty text: null, with no notice.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "n", "type": "long"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "n", "expression": "''"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("Calculate Field")), "{:?}", s.notices_since(mark));
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "n"})).unwrap();
    assert!(added["row"].is_u64());
    let ds = |s: &Session| s.map().layer_by_name("Cities").unwrap().dataset.clone();
    let seen = ds(&s).field_index("seen").unwrap();
    assert_eq!(ds(&s).value(0, seen).to_string(), "2026-03-05T00:00:00");
    let mark = s.notice_mark();
    s.run(
        "edit.calculateField",
        &json!({"layer": "Cities", "field": "founded", "expression": "CASE WHEN @row_number = 1 THEN 'soon' ELSE founded END"}),
    )
    .unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text.contains("'founded' is null in 1 row, whose result isn't a Date value")),
        "{:?}",
        s.notices_since(mark)
    );
    assert!(rustgis_map::time::time_fields(&ds(&s)).iter().any(|(f, _)| f == "seen"), "the slider is offered the date field");
    // A calculation rule writing a date into a number field writes null, and says so; a clean one
    // says nothing.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "yr", "type": "long"})).unwrap();
    for (expression, said) in [("founded", true), ("1", false)] {
        let rule = json!({"layer": "Cities", "name": "Year", "kind": "calculation", "field": "yr", "expression": expression});
        s.run("data.attributeRule", &rule).unwrap();
        let mark = s.notice_mark();
        s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "founded", "value": "2026-03-05"})).unwrap();
        let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let null = "Attribute rule Year: 'yr' is null in 1 row, whose result isn't a Long value".to_string();
        assert_eq!(notices.contains(&null), said, "{expression}: {notices:?}");
        s.run("data.attributeRule", &json!({"layer": "Cities", "name": "Year", "remove": true})).unwrap();
    }
    // A rule whose expression fails writes null, and says why.
    let rule = json!({"layer": "Cities", "name": "Year", "kind": "calculation", "field": "yr", "expression": "1 / 0"});
    s.run("data.attributeRule", &rule).unwrap();
    let mark = s.notice_mark();
    s.run("edit.setValue", &json!({"layer": "Cities", "row": 0, "field": "founded", "value": "2026-03-05"})).unwrap();
    let notices: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        notices.contains(&"Attribute rule Year: 'yr' is null in 1 row because of a division by zero (row 1)".to_string()),
        "{notices:?}"
    );
    s.run("data.attributeRule", &json!({"layer": "Cities", "name": "Year", "remove": true})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "yr"})).unwrap();
    // Saved and opened, the values are still dates.
    // Removed however the test ends, and its own each run (the process id alone can repeat).
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-dates-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("dates.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    let (a, b) = (ds(&s), ds(&t));
    let founded = b.field_index("founded").unwrap();
    assert_eq!(b.fields[founded].ty, rustgis_data::FieldType::Date);
    assert!(matches!(b.value(1, founded), rustgis_data::ValueRef::Date(d) if d.to_string() == "1999-12-31"));
    assert_eq!(
        (0..a.features.len()).map(|r| a.value(r, seen).to_value()).collect::<Vec<_>>(),
        (0..b.features.len()).map(|r| b.value(r, seen).to_value()).collect::<Vec<_>>()
    );
}

/// A text field converts to dates: ISO text becomes dates, text that isn't one becomes null and is
/// said with examples, and undo brings the text back. A field that isn't text, a filter that
/// would stop reading, and a type that isn't a date are refused.
#[test]
fn text_fields_convert_to_dates() {
    use rustgis_data::{FieldType, Value as V};
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "founded", "type": "text"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "seen", "type": "text"})).unwrap();
    let rows = [("2026-03-05", "2026-03-05 14:30"), ("1999-12-31T00:00:00", "2026-03-05T14:30:00+02:00"), ("n/a", "soon"), ("", "<null>")];
    for (row, (day, at)) in rows.iter().enumerate() {
        s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "founded", "value": day})).unwrap();
        s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "seen", "value": at})).unwrap();
    }
    let column = |s: &Session, field: &str| {
        let ds = &s.map().layer_by_name("Cities").unwrap().dataset;
        let k = ds.field_index(field).unwrap();
        (ds.fields[k].ty, (0..4).map(|r| ds.value(r, k).to_value()).collect::<Vec<_>>())
    };
    let before = column(&s, "founded");
    let mark = s.notice_mark();
    let out = s.run("edit.convertField", &json!({"layer": "Cities", "field": "founded", "type": "date"})).unwrap();
    assert_eq!((out["converted"].as_u64(), out["null"].as_u64()), (Some(2), Some(1)));
    let day = |d| V::parse(d, FieldType::Date);
    assert_eq!(column(&s, "founded"), (FieldType::Date, vec![day("2026-03-05"), day("1999-12-31"), V::Null, V::Null]));
    let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(
        notices,
        [(
            "Convert Field: 'founded' holds dates now, and is null in 1 row whose text isn't a date: 'n/a'".to_string(),
            Some(rustgis_data::loss::LossCode::DroppedValue)
        )]
    );
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(column(&s, "founded"), before);

    let mark = s.notice_mark();
    s.run("edit.convertField", &json!({"layer": "Cities", "field": "seen", "type": "datetime"})).unwrap();
    let at = |t| V::parse(t, FieldType::DateTime);
    assert_eq!(
        column(&s, "seen"),
        (FieldType::DateTime, vec![at("2026-03-05T14:30:00"), at("2026-03-05T14:30:00+02:00"), V::Null, V::Null])
    );
    assert_eq!(s.notices_since(mark).len(), 1);
    // Clean text converts without a word.
    s.run("edit.setValue", &json!({"layer": "Cities", "row": 2, "field": "founded", "value": "2026-01-01"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.convertField", &json!({"layer": "Cities", "field": "founded", "type": "date"})).unwrap();
    assert!(s.notices_since(mark).is_empty());

    // A field with text and none of it a date is refused, and stays text; digits past the
    // microsecond are rounded and said, none said for fewer.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "us", "type": "text"})).unwrap();
    for (row, text) in ["03/05/2026", "05.03.2026", "", "<null>"].into_iter().enumerate() {
        s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "us", "value": text})).unwrap();
    }
    let mark = s.notice_mark();
    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "us", "type": "date"})).unwrap_err();
    assert_eq!(err, "'us' stays text: none of its values is a date (ISO 8601, like 2026-03-05), first '03/05/2026'");
    assert_eq!(column(&s, "us").0, FieldType::Text);
    assert!(s.notices_since(mark).iter().all(|n| !n.text.starts_with("Convert Field")));
    s.run("edit.addField", &json!({"layer": "Cities", "name": "fine", "type": "text"})).unwrap();
    for (row, text) in
        ["2026-03-05T14:30:00.123456789Z", "2026-03-05T14:30:00.5Z", "2026-03-05T14:30:00.000000400Z", ""].into_iter().enumerate()
    {
        s.run("edit.setValue", &json!({"layer": "Cities", "row": row, "field": "fine", "value": text})).unwrap();
    }
    let mark = s.notice_mark();
    let out = s.run("edit.convertField", &json!({"layer": "Cities", "field": "fine", "type": "datetime"})).unwrap();
    assert_eq!((out["converted"].as_u64(), out["null"].as_u64()), (Some(3), Some(0)));
    let notices: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(
        notices,
        [(
            "Convert Field: 2 values were rounded to the microsecond in 'fine', as more digits than that aren't kept".to_string(),
            Some(rustgis_data::loss::LossCode::ChangedRounded)
        )]
    );
    assert_eq!(column(&s, "fine").1[0], at("2026-03-05T14:30:00.123457Z"));

    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "founded", "type": "date"})).unwrap_err();
    assert_eq!(err, "'founded' is a Date field: only a text field converts to dates");
    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "name", "type": "long"})).unwrap_err();
    assert!(err.contains("date or datetime"), "{err}");
    s.run("edit.addField", &json!({"layer": "Cities", "name": "code", "type": "text"})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "code > 5 OR code IS NULL"})).unwrap();
    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "code", "type": "date"})).unwrap_err();
    assert!(err.starts_with("the definition query (code > 5 OR code IS NULL) wouldn't read 'code' as dates"), "{err}");
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": ""})).unwrap();
    // So is one an attribute rule would stop reading: it would stop checking without a word.
    let rule = json!({"layer": "Cities", "name": "Small", "kind": "constraint", "expression": "code > 5 OR code IS NULL"});
    s.run("data.attributeRule", &rule).unwrap();
    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "code", "type": "date"})).unwrap_err();
    assert!(err.starts_with("attribute rule 'Small' wouldn't read 'code' as dates"), "{err}");
    s.run("data.attributeRule", &json!({"layer": "Cities", "name": "Small", "remove": true})).unwrap();
    // So is one the labels' text expression would stop reading.
    s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().labels.default.by.text = Some("code + 1".into());
    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "code", "type": "date"})).unwrap_err();
    assert!(err.starts_with("the labels' text expression wouldn't read 'code' as dates"), "{err}");
    // So is one a label class's clause would stop reading.
    let cities = s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap();
    cities.labels.default.by.text = None;
    let mut class = cities.labels.default.clone();
    (class.name, class.where_) = ("Coded".into(), Some("code > 5".into()));
    cities.labels.classes.push(class);
    let err = s.run("edit.convertField", &json!({"layer": "Cities", "field": "code", "type": "date"})).unwrap_err();
    assert!(err.starts_with("label class 'Coded' wouldn't read 'code' as dates"), "{err}");
}

/// A Shapefile read in place a view at a time says, once, the dates its view reads found weren't
/// dates (a whole read says them as it reads).
#[test]
fn a_streamed_shapefile_says_dates_it_could_not_read_once() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-streamed-dates-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut ds = Dataset::new("permits", GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
    for (i, day) in ["2026-03-05", "1999-12-31"].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(i as f64, 1.0))), vec![V::parse(day, FieldType::Date)]);
    }
    let shp = dir.0.join("permits.shp");
    rustgis_data::io::write_path(&ds, &shp).unwrap();
    let dbf = shp.with_extension("dbf");
    let mut table = std::fs::read(&dbf).unwrap();
    let at = table.windows(8).position(|w| w == b"19991231").unwrap();
    table[at..at + 8].copy_from_slice(b"20260230");
    std::fs::write(&dbf, table).unwrap();
    #[cfg(not(target_arch = "wasm32"))]
    rustgis_data::source::shp::use_temporary_index_dir();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap();
    let mark = s.notice_mark();
    for _ in 0..2 {
        s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
        s.notice_landed_rasters();
    }
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("date")).collect();
    assert_eq!(
        said,
        [
            "permits: some values in its date fields aren't dates and show as empty (Load All Features counts them all); so far, 1 value isn't a date and was read as empty, in 'issued'"
        ]
    );
    // Converting a field is refused while the layer is read in place, as every edit is.
    s.run("edit.addField", &json!({"layer": "permits", "name": "note", "type": "text"})).unwrap_err();
    let err = s.run("edit.convertField", &json!({"layer": "permits", "field": "issued", "type": "datetime"})).unwrap_err();
    assert!(err.contains("Load All Features"), "{err}");
}

/// A Shapefile read in place says, once, the text values `<Null>` its view reads took for empty,
/// and its streamed exports (Export, Data Interop) say them too; a clean one says nothing (#2059).
#[test]
fn a_streamed_shapefile_says_null_markers_once_and_in_its_exports() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-streamed-nulls-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    for (name, second, said) in [("zoning", "<Null>", true), ("clean", "R-1", false)] {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("ZONING", FieldType::Text)]);
        for (i, z) in ["C-2", second].into_iter().enumerate() {
            ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(i as f64, 1.0))), vec![V::Text(z.into())]);
        }
        let shp = dir.0.join(format!("{name}.shp"));
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        let mut s = new_session(Project::default());
        let added = s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        assert!(s.map().layer(id).unwrap().is_streamed(), "{name} is read in place");
        let nulls = |s: &Session, mark| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("written as Null")).collect()
        };
        let mark = s.notice_mark();
        for _ in 0..2 {
            s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
            s.notice_landed_rasters();
        }
        let expected: &[&str] = if said {
            &[
                "zoning: some text values written as Null in it show as empty (Load All Features counts them all); so far, 1 value written as Null was read as empty, in 'ZONING'",
            ]
        } else {
            &[]
        };
        assert_eq!(nulls(&s, mark), expected, "{name}: view reads");
        // An export a chunk at a time, and a Data Interop conversion of the source, say it.
        s.map_mut().layer_mut(id).unwrap().dataset.features.truncate_rows(0);
        for (command, params) in [
            ("share.exportLayer", json!({"layer": id, "path": dir.0.join(format!("{name}.csv"))})),
            ("data.convert", json!({"layer": id, "format": "geojson", "path": dir.0.join(format!("{name}.geojson"))})),
        ] {
            let mark = s.notice_mark();
            s.run(command, &params).unwrap();
            let notes = nulls(&s, mark);
            assert_eq!(notes.len(), usize::from(said), "{name} {command}: {:?}", s.notices_since(mark));
            if said {
                assert!(
                    notes[0].ends_with("zoning: 1 value written as Null was read as empty, in 'ZONING' (empty in the export)"),
                    "{}",
                    notes[0]
                );
            }
        }
    }
}

/// A Shapefile read in place that names no encoding says, once, the text values its view reads
/// found weren't UTF-8 (Big5 here), and its streamed exports (Export, Data Interop) say them too;
/// a clean one says nothing.
#[test]
fn a_streamed_shapefile_says_text_that_isnt_utf8_once_and_in_its_exports() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-streamed-not-utf8-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    // What the notice must carry: the count, the field and the replacement, not its wording.
    let says = |t: &str, encoding: &str| {
        ["1 text value", "'NAME'", "U+FFFD", ".cpg", &format!("isn't valid {encoding}")].iter().all(|k| t.contains(k))
    };
    // 臺北101 in Big5, and as many bytes of ASCII. The last value is named Big5 by its language
    // driver (0x4F) and ends in a lead byte; the one before it is valid Big5 and says nothing.
    let cases: [(&str, &[u8], u8, Option<&str>); 4] = [
        ("big5", b"\xbb\x4f\xa5\x5f101", 0, Some("UTF-8")),
        ("clean", b"Tainan1", 0, None),
        ("declared", b"Taipei\xa4", 0x4F, Some("Big5")),
        ("validbig5", b"\xbb\x4f\xa5\x5f101", 0x4F, None),
    ];
    for (name, second, ldid, encoding) in cases {
        let said = encoding.is_some();
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("NAME", FieldType::Text)]);
        for (i, text) in ["Taipei", "AAAAAAA"].into_iter().enumerate() {
            ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(i as f64, 1.0))), vec![V::Text(text.into())]);
        }
        let shp = dir.0.join(format!("{name}.shp"));
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        // No `.cpg`; the language driver in the `.dbf` names the encoding, or none (0).
        std::fs::remove_file(shp.with_extension("cpg")).unwrap();
        let dbf = shp.with_extension("dbf");
        let mut table = std::fs::read(&dbf).unwrap();
        table[29] = ldid;
        let at = table.windows(7).position(|w| w == b"AAAAAAA").unwrap();
        table[at..at + 7].copy_from_slice(second);
        std::fs::write(&dbf, table).unwrap();
        let mut s = new_session(Project::default());
        let added = s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        assert!(s.map().layer(id).unwrap().is_streamed(), "{name} is read in place");
        let not_utf8 = |s: &Session, mark| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("valid UTF-8") || t.contains("valid Big5")).collect()
        };
        let mark = s.notice_mark();
        let view = rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0);
        s.map_mut().sync_sources(&view, 1000.0, true);
        s.notice_landed_rasters();
        // A second read of the same opening lands its batch again and says nothing more.
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.dataset.features.truncate_rows(0);
        layer.source.as_mut().unwrap().reset();
        s.map_mut().sync_sources(&view, 1000.0, true);
        s.notice_landed_rasters();
        assert!(!s.map().layer(id).unwrap().dataset.features.is_empty(), "{name}: the second read lands");
        let notes = not_utf8(&s, mark);
        assert_eq!(notes.len(), usize::from(said), "{name}: view reads: {notes:?}");
        if let Some(encoding) = encoding {
            let note = &notes[0];
            assert!(note.starts_with(&format!("{name}: ")) && note.contains("Load All Features") && says(note, encoding), "{note}");
        }
        // An export a chunk at a time, and a Data Interop conversion of the source, say it.
        s.map_mut().layer_mut(id).unwrap().dataset.features.truncate_rows(0);
        for (command, params) in [
            ("share.exportLayer", json!({"layer": id, "path": dir.0.join(format!("{name}.csv"))})),
            ("data.convert", json!({"layer": id, "format": "geojson", "path": dir.0.join(format!("{name}.geojson"))})),
        ] {
            let mark = s.notice_mark();
            s.run(command, &params).unwrap();
            let notes = not_utf8(&s, mark);
            assert_eq!(notes.len(), usize::from(said), "{name} {command}: {:?}", s.notices_since(mark));
            if let Some(encoding) = encoding {
                assert!(notes[0].contains(&format!("{name}: ")) && says(&notes[0], encoding), "{command}: {}", notes[0]);
            }
        }
    }
}

/// A window read twice before the notice pass (after a reset) counts its non-UTF-8 text once, not
/// twice: the notice's "so far" count is what the layer holds.
#[test]
fn a_window_read_twice_before_the_notice_pass_counts_once() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-streamed-twice-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut ds = Dataset::new("big5", GeometryType::Point, vec![Field::new("NAME", FieldType::Text)]);
    for (i, text) in ["Taipei", "AAAAAAA"].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(i as f64, 1.0))), vec![V::Text(text.into())]);
    }
    let shp = dir.0.join("big5.shp");
    rustgis_data::io::write_path(&ds, &shp).unwrap();
    std::fs::remove_file(shp.with_extension("cpg")).unwrap();
    let dbf = shp.with_extension("dbf");
    let mut table = std::fs::read(&dbf).unwrap();
    table[29] = 0;
    let at = table.windows(7).position(|w| w == b"AAAAAAA").unwrap();
    table[at..at + 7].copy_from_slice(b"\xbb\x4f\xa5\x5f101");
    std::fs::write(&dbf, table).unwrap();
    let mut s = new_session(Project::default());
    let added = s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    let mark = s.notice_mark();
    let view = rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0);
    s.map_mut().sync_sources(&view, 1000.0, true);
    // The same window again, with no notice pass between the two reads.
    s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().reset();
    s.map_mut().sync_sources(&view, 1000.0, true);
    s.notice_landed_rasters();
    let notes: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("valid UTF-8")).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("1 text value isn't valid UTF-8"), "{}", notes[0]);
}

/// What the map's reads of a layer read in place lost (`Batch::notes`, here a Shapefile line left
/// out for a NaN point under a stored box that frames the layer) is said once for its opening, not
/// on each read of the view, and again once after the source is opened anew; a clean file says
/// nothing.
#[test]
fn a_streamed_layer_says_its_view_reads_notes_once() {
    use rustgis_data::{Dataset, Geometry, GeometryType};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-streamed-read-notes-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    const SAID: &str = "have a coordinate that isn't a number under a bounding box that is one";
    for (name, nan) in [("roads", true), ("clean", false)] {
        let mut ds = Dataset::new(name, GeometryType::Polyline, vec![]);
        for k in 0..3 {
            let k = f64::from(k);
            ds.push(Some(Geometry::Line(vec![vec![rustgis_geom::Coord::new(k, k), rustgis_geom::Coord::new(k + 1.0, k + 1.0)]])), vec![]);
        }
        let shp = dir.0.join(format!("{name}.shp"));
        rustgis_data::io::write_path(&ds, &shp).unwrap();
        if nan {
            // The second record's first x (each record 8 + 80 bytes after the 100-byte header, a
            // point's x 48 bytes into its content), its stored box (1, 1, 2, 2) left as it is.
            let mut b = std::fs::read(&shp).unwrap();
            b[244..252].copy_from_slice(&f64::NAN.to_le_bytes());
            std::fs::write(&shp, b).unwrap();
        }
        let mut s = new_session(Project::default());
        let added = s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap();
        let id = added["layer"].as_u64().unwrap() as u32;
        assert!(s.map().layer(id).unwrap().is_streamed(), "{name} is read in place");
        let notes = |s: &Session, mark| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains(SAID)).collect()
        };
        let expected: &[&str] = if nan {
            &[
                "roads: 1 shape(s) have a coordinate that isn't a number under a bounding box that is one: they have no geometry, so the read leaves them out, but the layer's extent and its index still take in their stored boxes",
            ]
        } else {
            &[]
        };
        // The view read again and again, as redraws after a change do, says it once.
        let reads = |s: &mut Session| {
            for _ in 0..3 {
                s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().reset();
                s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
                s.notice_landed_rasters();
            }
        };
        let mark = s.notice_mark();
        reads(&mut s);
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), if nan { 2 } else { 3 }, "{name}: the view read");
        assert_eq!(notes(&s, mark), expected, "{name}: view reads");
        // Opened anew (the file may have changed), the source says it again, once.
        let mark = s.notice_mark();
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.source.as_mut().unwrap().reopen(&layer.dataset.fields).unwrap();
        reads(&mut s);
        assert_eq!(notes(&s, mark), expected, "{name}: reopened");
        // Undo and redo bring back the same opening, not what it had said then: a snapshot taken
        // before the note was read, and one taken while it was read but not yet said, each leave
        // it said once, by the live layer.
        let mark = s.notice_mark();
        let source = s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap();
        source.forget_read_notes();
        source.reset();
        s.run("layer.rename", &json!({"layer": id, "name": format!("{name} 1")})).unwrap();
        s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
        s.run("layer.rename", &json!({"layer": id, "name": format!("{name} 2")})).unwrap();
        s.notice_landed_rasters();
        for step in ["edit.undo", "edit.redo", "edit.undo", "edit.undo"] {
            s.run(step, &Value::Null).unwrap();
            reads(&mut s);
        }
        assert_eq!(s.map().layer(id).unwrap().name, name, "undone");
        assert_eq!(notes(&s, mark).len(), expected.len(), "{name}: undo and redo: {:?}", notes(&s, mark));
    }
}

/// A Shapefile with a NaN point under a backwards stored box: the index can't frame the shape, so
/// reads by area (the map's) never visit it and no read note counts it. The source's open-time note
/// says it, "1 shape(s) have no usable bounding box", as Add Data adds the layer read in place:
/// once, however often the map reads it. The same file with its box in order says nothing of it.
#[test]
fn a_streamed_shapefile_says_a_shape_without_a_usable_box_once_as_it_is_added() {
    use rustgis_data::{Dataset, Geometry, GeometryType};
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-streamed-unboxed-{}-{nanos}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    const UNBOXED: &str = "1 shape(s) have no usable bounding box";
    let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![]);
    for k in 0..3 {
        let k = f64::from(k);
        ds.push(Some(Geometry::Line(vec![vec![rustgis_geom::Coord::new(k, k), rustgis_geom::Coord::new(k + 1.0, k + 1.0)]])), vec![]);
    }
    let clean = dir.0.join("clean.shp");
    rustgis_data::io::write_path(&ds, &clean).unwrap();
    let shp = dir.0.join("roads.shp");
    rustgis_data::io::write_path(&ds, &shp).unwrap();
    // The second record's stored box made backwards, (2, 2, 1, 1) at 200..232, and its first x
    // (at 244) NaN.
    let mut b = std::fs::read(&shp).unwrap();
    for (at, v) in [(200, 2.0), (208, 2.0), (216, 1.0), (224, 1.0)] {
        b[at..at + 8].copy_from_slice(&f64::to_le_bytes(v));
    }
    b[244..252].copy_from_slice(&f64::NAN.to_le_bytes());
    std::fs::write(&shp, b).unwrap();
    let unboxed = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains(UNBOXED)).collect()
    };
    let reads = |s: &mut Session| {
        for _ in 0..3 {
            for l in s.map_mut().layers.iter_mut() {
                if let Some(source) = l.source.as_mut() {
                    source.reset();
                }
            }
            s.map_mut().sync_sources(&rustgis_geom::Extent::new(-180.0, -90.0, 180.0, 90.0), 1000.0, true);
            s.notice_landed_rasters();
        }
    };
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": shp.display().to_string(), "stream": true})).unwrap();
    reads(&mut s);
    assert!(s.map().layers.iter().any(|l| l.is_streamed()), "read in place");
    assert_eq!(unboxed(&s, mark).len(), 1, "added: {:?}", s.notices_since(mark));
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": clean.display().to_string(), "stream": true})).unwrap();
    reads(&mut s);
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("no usable bounding box")), "{:?}", s.notices_since(mark));
}

/// Load All Features of a GeoPackage read in place says the date-times it read rounded to the
/// microsecond; a clean one says nothing of them.
#[test]
fn loading_a_streamed_layer_whole_says_the_date_times_it_rounded() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("rustgis-whole-rounded-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, stored, said) in [("fine", "2026-03-05T14:30:00.123456789Z", 1), ("clean", "2026-03-05T14:30:00.123456Z", 0)] {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("seen", FieldType::DateTime)]);
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 1.0))), vec![V::parse("2026-01-01T00:00:00Z", FieldType::DateTime)]);
        let path = dir.join(format!("{name}.gpkg"));
        rustgis_data::io::write_path(&ds, &path).unwrap();
        // The spatial index's triggers call GeoPackage functions a plain connection lacks; the
        // geometry isn't changed, so the index stays right without them.
        let c = rusqlite::Connection::open(&path).unwrap();
        let triggers: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        for t in triggers {
            c.execute(&format!("DROP TRIGGER \"{t}\""), []).unwrap();
        }
        c.execute(&format!("UPDATE \"{name}\" SET seen = ?1"), [stored]).unwrap();
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
        assert!(s.map().layers[0].is_streamed(), "{name} is read in place");
        let rounded = |s: &Session, mark| -> Vec<String> {
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("rounded to the microsecond")).collect()
        };
        // A tool reading the layer whole, and a share of it, say it too.
        let mark = s.notice_mark();
        let out = s.run("gp.run", &json!({"tool": "buffer", "params": {"input": name, "distance": 10}})).unwrap();
        assert_eq!(rounded(&s, mark).len(), said, "{name} buffer: {out}");
        let mark = s.notice_mark();
        rustgis_engine::cmd::sharing::share_bytes(&mut s, "webLayer", &json!({"layer": name})).unwrap();
        assert_eq!(rounded(&s, mark).len(), said, "{name} share");
        let mark = s.notice_mark();
        s.run("layer.loadAll", &json!({"layer": name})).unwrap();
        let said_now = rounded(&s, mark);
        assert_eq!(said_now.len(), said, "{name}: {said_now:?}");
        if said == 1 {
            assert!(said_now[0].starts_with(&format!("{name}: 1 date-time was rounded to the microsecond")), "{said_now:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Every export of a layer read in place, the browser's download too, says what its whole read did
/// to dates: values read as empty and date-times rounded; a clean read says nothing.
#[test]
fn an_export_says_what_its_whole_read_did_to_dates() {
    use rustgis_data::loss::{LossCode, Note};
    let lost = rustgis_map::Unreadable {
        rows: 0,
        dates: Some(Note::loss(LossCode::DroppedValue, "1 value isn't a date and was read as empty, in 'day'")),
        rounded: Some(Note::loss(
            LossCode::ChangedRounded,
            "1 date-time was rounded to the microsecond, as more digits than that aren't kept, in 'at'",
        )),
        ..Default::default()
    };
    let notes = rustgis_engine::cmd::share::read_date_notes("out.geojson", "Sites", &lost);
    assert_eq!(notes.iter().map(|n| n.loss).collect::<Vec<_>>(), [Some(LossCode::DroppedValue), Some(LossCode::ChangedRounded)]);
    assert_eq!(
        notes.iter().map(Note::as_str).collect::<Vec<_>>(),
        [
            "out.geojson: Sites: 1 value isn't a date and was read as empty, in 'day' (empty in the export)",
            "out.geojson: Sites: 1 date-time was rounded to the microsecond, as more digits than that aren't kept, in 'at' when read for the export",
        ]
    );
    assert!(rustgis_engine::cmd::share::read_date_notes("out.geojson", "Sites", &rustgis_map::Unreadable::default()).is_empty());
}

/// A polygon layer stacks fills (a colour, hatch lines, markers on a grid), for the layer or a
/// class of its own; junk is refused and numbers held within range; each change undoes, and the
/// project keeps them (a layer without them saves as before).
#[test]
fn fill_layers_stack_and_survive_save_and_undo() {
    use rustgis_map::Rgba;
    use rustgis_map::fills::{FillLayer, FillPattern, MAX_FILLS};
    let mut s = world();
    let before = serde_json::to_string(&s.project).unwrap();
    assert!(!before.contains("fill_layers") && !before.contains("class_fills"), "nothing written for layers without them");
    let depth = s.undo_depth();
    let fills = json!([
        {"color": "#E8F0D0", "pattern": "solid"},
        {"color": "#336633", "pattern": "hatch", "angle": 45, "spacing": 6, "width": 0.75},
        {"pattern": "dots", "marker": "square", "size": 2, "spacing": [8, 6], "displacement": [4, 0], "outline": "#000000", "outlineWidth": 0.5}
    ]);
    assert_eq!(s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": fills})).unwrap(), json!({"fills": 3}));
    assert_eq!(s.undo_depth(), depth + 1, "one undo step");
    let got = |s: &Session| s.map().layer_by_name("Countries").unwrap().fill_layers.clone();
    let f = got(&s);
    assert_eq!(f[0], FillLayer { level: None, color: Some(Rgba::rgb(0xE8, 0xF0, 0xD0)), pattern: FillPattern::Solid });
    assert_eq!(f[1].pattern, FillPattern::Hatch { angle: 45.0, spacing: 6.0, width: 0.75, offset: 0.0 });
    let FillPattern::Dots { marker, spacing, outline, .. } = f[2].pattern else { panic!("{f:?}") };
    assert_eq!((marker, spacing, outline, f[2].color), (rustgis_map::Marker::Square, [8.0, 6.0], Some(Rgba::rgb(0, 0, 0)), None));
    // Kept with the project, and undone.
    let text = serde_json::to_string(&s.project).unwrap();
    let reopened = new_session(serde_json::from_str(&text).unwrap());
    assert_eq!(got(&reopened), f);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(got(&s).is_empty());
    // Held within range; a number given for both ways.
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"pattern": "hatch", "spacing": 1e300, "width": -4, "angle": -45}, {"pattern": "dots", "spacing": 1e9}]}))
        .unwrap();
    let f = got(&s);
    assert_eq!(f[0].pattern, FillPattern::Hatch { angle: 315.0, spacing: 500.0, width: 0.0, offset: 0.0 });
    assert!(matches!(f[1].pattern, FillPattern::Dots { spacing: [500.0, 500.0], .. }), "{f:?}");
    // A character of a font as the dots (a QGIS font marker's), kept with its family; not with a
    // shape too.
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"pattern": "dots", "char": "★", "font": "Noto Sans"}]})).unwrap();
    let FillPattern::Dots { marker: rustgis_map::Marker::Char(g), .. } = got(&s)[0].pattern else { panic!("{:?}", got(&s)) };
    assert_eq!((g.ch, g.font.as_str()), ('★', "Noto Sans"));
    assert!(
        s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"pattern": "dots", "marker": "square", "char": "x"}]})).is_err()
    );
    // A class's own (Unique Values), then back to the layer's.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let value = match &s.map().layer_by_name("Countries").unwrap().renderer {
        rustgis_map::Renderer::Unique { classes, .. } => classes[0].0.clone(),
        r => panic!("{r:?}"),
    };
    s.run("layer.fillLayers", &json!({"layer": "Countries", "value": value, "fills": [{"pattern": "hatch"}]})).unwrap();
    let class_fills = |s: &Session| match &s.map().layer_by_name("Countries").unwrap().renderer {
        rustgis_map::Renderer::Unique { class_fills, .. } => class_fills.clone(),
        _ => Default::default(),
    };
    assert_eq!(class_fills(&s).get(&value).map(Vec::len), Some(1));
    s.run("layer.fillLayers", &json!({"layer": "Countries", "value": value, "fills": []})).unwrap();
    assert!(class_fills(&s).is_empty());
    assert!(s.run("layer.fillLayers", &json!({"layer": "Countries", "value": "no such class", "fills": []})).is_err());
    // Junk, and a layer that isn't polygons.
    let many: Vec<Value> = (0..=MAX_FILLS).map(|_| json!({})).collect();
    for bad in [
        json!({"layer": "Countries"}),
        json!({"layer": "Countries", "fills": "hatch"}),
        json!({"layer": "Countries", "fills": many}),
        json!({"layer": "Countries", "fills": [7]}),
        json!({"layer": "Countries", "fills": [{"pattern": "stripes"}]}),
        json!({"layer": "Countries", "fills": [{"color": "red"}]}),
        json!({"layer": "Countries", "fills": [{"pattern": "hatch", "spacing": "wide"}]}),
        json!({"layer": "Countries", "fills": [{"pattern": "dots", "spacing": [1]}]}),
        json!({"layer": "Countries", "fills": [{"pattern": "dots", "marker": "blob"}]}),
        json!({"layer": "Rivers", "fills": []}),
    ] {
        assert!(s.run("layer.fillLayers", &bad).is_err(), "{bad}");
    }
}

/// Gradient and shapeburst fills: their colours, stops and how they run, kept with the project;
/// junk refused, numbers held within range.
#[test]
fn gradient_and_shapeburst_fills_are_set_and_kept() {
    use rustgis_map::Rgba;
    use rustgis_map::fills::{FillPattern, GradientPoint, GradientShape, MAX_GRADIENT_POINT, Spread, Stop};
    let mut s = world();
    let fills = json!([
        {"color": "#FF0000", "pattern": "gradient", "color2": "#0000FF", "shape": "radial", "from": "centroid", "to": [1, 0.5], "spread": "reflect", "angle": 30, "stops": [[0.5, "#00FF00"]]},
        {"color": "#2B6ADB", "pattern": "shapeburst", "color2": "#6A94DB", "distance": 14, "blur": 10, "ignoreRings": true, "discrete": true}
    ]);
    assert_eq!(s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": fills})).unwrap(), json!({"fills": 2}));
    let got = |s: &Session| s.map().layer_by_name("Countries").unwrap().fill_layers.clone();
    let f = got(&s);
    let FillPattern::Gradient { shape, color2, stops, from, to, spread, angle, in_view, discrete } = f[0].pattern else { panic!("{f:?}") };
    assert_eq!(
        (shape, color2, from, to, spread, angle, in_view, discrete),
        (
            GradientShape::Radial,
            Rgba::rgb(0, 0, 255),
            GradientPoint::CENTROID,
            GradientPoint::At([1.0, 0.5]),
            Spread::Reflect,
            30.0,
            false,
            false
        )
    );
    assert_eq!(stops.as_slice(), &[Stop { at: 0.5, color: Rgba::rgb(0, 255, 0) }]);
    assert_eq!(
        f[1].pattern,
        FillPattern::Shapeburst {
            color2: Rgba::rgb(0x6A, 0x94, 0xDB),
            stops: Default::default(),
            discrete: true,
            distance: Some(14.0),
            blur: 10,
            ignore_rings: true
        }
    );
    // Kept with the project.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains(r#""from":"centroid""#), "{text}");
    assert_eq!(got(&new_session(serde_json::from_str(&text).unwrap())), f);
    // Defaults: QGIS's, top middle to bottom middle, to white; a shapeburst over the whole shape.
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"pattern": "gradient"}, {"pattern": "shapeburst"}]})).unwrap();
    let f = got(&s);
    assert!(
        matches!(f[0].pattern, FillPattern::Gradient { shape: GradientShape::Linear, from: GradientPoint::At([0.5, 0.0]), to: GradientPoint::At([0.5, 1.0]), color2, .. } if color2 == Rgba::rgb(255, 255, 255)),
        "{f:?}"
    );
    assert!(matches!(f[1].pattern, FillPattern::Shapeburst { distance: None, blur: 0, .. }), "{f:?}");
    // Held within range.
    s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [{"pattern": "gradient", "from": [1e300, -1e300], "angle": -90, "stops": [[7, "#000000"], [-1, "#FFFFFF"]]}]})).unwrap();
    let FillPattern::Gradient { from, angle, stops, .. } = got(&s)[0].pattern else { panic!() };
    assert_eq!((from, angle), (GradientPoint::At([MAX_GRADIENT_POINT, -MAX_GRADIENT_POINT]), 270.0));
    assert_eq!(stops.as_slice().iter().map(|s| s.at).collect::<Vec<_>>(), vec![0.0, 1.0], "in order, within 0 to 1");
    for bad in [
        json!({"pattern": "gradient", "shape": "spiral"}),
        json!({"pattern": "gradient", "spread": 2}),
        json!({"pattern": "gradient", "from": "middle"}),
        json!({"pattern": "gradient", "from": [0.5]}),
        json!({"pattern": "gradient", "stops": [[0.5]]}),
        json!({"pattern": "gradient", "stops": [[0.5, "green"]]}),
        json!({"pattern": "gradient", "stops": (0..20).map(|i| json!([i as f64 / 20.0, "#000000"])).collect::<Vec<_>>()}),
        json!({"pattern": "gradient", "inView": "yes"}),
        json!({"pattern": "shapeburst", "blur": 99}),
        json!({"pattern": "shapeburst", "distance": -1}),
        json!({"pattern": "shapeburst", "color2": "blue"}),
    ] {
        assert!(s.run("layer.fillLayers", &json!({"layer": "Countries", "fills": [bad]})).is_err(), "{bad}");
    }
}

#[test]
fn line_strokes_stack_and_survive_save_and_undo() {
    use rustgis_map::{LineCap, LineJoin, LineStroke, Rgba};
    let mut s = world();
    let depth = s.undo_depth();
    // A black casing under an orange core, both shifted 8.5 pt right (#478).
    let strokes = json!([
        {"color": "#000000", "width": 11.5, "offset": 8.5, "cap": "round", "join": "round"},
        {"color": "#FF8C00", "width": 7, "offset": 8.5, "cap": "flat", "join": "miter"},
        {"offset": -2}
    ]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
    let want = vec![
        LineStroke {
            color: Some(Rgba::rgb(0, 0, 0)),
            width: Some(11.5),
            offset: 8.5,
            cap: LineCap::Round,
            join: LineJoin::Round,
            level: None,
            dash: None,
            markers: None,
            arrow: None,
        },
        LineStroke {
            color: Some(Rgba::rgb(0xFF, 0x8C, 0)),
            width: Some(7.0),
            offset: 8.5,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            level: None,
            dash: None,
            markers: None,
            arrow: None,
        },
        LineStroke { offset: -2.0, ..LineStroke::default() },
    ];
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().line_strokes, want);
    assert_eq!(s.undo_depth(), depth + 1);
    // Kept in the project file, and drawn in an export.
    let dir = std::env::temp_dir().join(format!("rustgis-strokes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("strokes.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(t.map().layer_by_name("Rivers").unwrap().line_strokes, want);
    let png = dir.join("map.png");
    t.run("share.exportMap", &json!({"path": png.display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    // Out-of-range numbers are brought into range; junk is refused and changes nothing.
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"width": 1e9, "offset": -1e9}]})).unwrap();
    let st = s.map().layer_by_name("Rivers").unwrap().line_strokes.clone();
    assert_eq!((st[0].width, st[0].offset), (Some(50.0), -100.0));
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"width": 1e300, "offset": 1e300}]})).unwrap();
    let st = s.map().layer_by_name("Rivers").unwrap().line_strokes.clone();
    assert_eq!((st[0].width, st[0].offset), (Some(50.0), 100.0));
    let depth = s.undo_depth();
    for bad in [
        json!({"layer": "Rivers"}),
        json!({"layer": "Rivers", "strokes": [{"cap": "pointy"}]}),
        json!({"layer": "Rivers", "strokes": [{"join": "zigzag"}]}),
        json!({"layer": "Rivers", "strokes": [{"cap": 5}]}),
        json!({"layer": "Rivers", "strokes": [{"join": true}]}),
        json!({"layer": "Rivers", "strokes": [{"color": "orange"}]}),
        json!({"layer": "Rivers", "strokes": [{"width": "wide"}]}),
        json!({"layer": "Rivers", "strokes": [7]}),
        json!({"layer": "Rivers", "strokes": vec![json!({}); 17]}),
        // Polygons have no strokes of their own (points have marks).
        json!({"layer": "Countries", "strokes": []}),
    ] {
        assert!(s.run("layer.lineStrokes", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.undo_depth(), depth);
    s.run("layer.lineStrokes", &json!({"layer": "Cities", "strokes": []})).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    // [] goes back to the single stroke; undo brings the stack back.
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": []})).unwrap();
    assert!(s.map().layer_by_name("Rivers").unwrap().line_strokes.is_empty());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().line_strokes.len(), 1);
}

#[test]
fn line_strokes_take_markers_and_hash_marks_along_the_line() {
    use rustgis_map::{LineMark, LineMarkers, Marker, Placements, Rgba};
    let mut s = world();
    // A river: its line, triangles at both ends turned with it, and ticks across it.
    let strokes = json!([
        {"color": "#1E5AA8", "width": 2},
        {"color": "#1E5AA8", "markers": {"mark": "Triangle", "size": 8, "at": ["first", "last"], "outline": "#FFFFFF"}, "width": 1},
        {"color": "#1E5AA8", "width": 1, "markers": {"mark": "hash", "size": 6, "interval": 10, "angle": 30, "rotate": false}}
    ]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
    let st = s.map().layer_by_name("Rivers").unwrap().line_strokes.clone();
    assert_eq!(st[0].markers, None);
    let ends = LineMarkers {
        mark: LineMark::Marker(Marker::Triangle),
        size: 8.0,
        at: Placements::FIRST.with(Placements::LAST),
        outline: Some(Rgba::rgb(255, 255, 255)),
        ..LineMarkers::default()
    };
    assert_eq!(st[1].markers, Some(ends));
    let ticks = LineMarkers { mark: LineMark::Hash, size: 6.0, interval: 10.0, angle: 30.0, rotate: false, ..LineMarkers::default() };
    assert_eq!(st[2].markers, Some(ticks));
    // A single place is a list of one; out-of-range numbers are brought into range.
    let one = json!([{"markers": {"at": "middle", "size": 1e9, "interval": 0, "angle": 450}}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": one})).unwrap();
    let m = s.map().layer_by_name("Rivers").unwrap().line_strokes[0].markers.unwrap();
    assert_eq!((m.at, m.size, m.interval, m.angle), (Placements::MIDDLE, 100.0, 0.5, 90.0));
    // Drawn in an export.
    let dir = std::env::temp_dir().join(format!("rustgis-markers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    // Junk is refused, saying where, and changes nothing.
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"markers": 5}), "stroke 1: markers: an object"),
        (json!({"markers": {"mark": "hexagon"}}), "unknown mark 'hexagon'"),
        (json!({"markers": {"mark": 3}}), "mark is"),
        (json!({"markers": {"at": "sideways"}}), "at is a placement"),
        (json!({"markers": {"at": []}}), "at is a placement"),
        (json!({"markers": {"at": ["first", 2]}}), "at is a placement"),
        (json!({"markers": {"rotate": "yes"}}), "rotate is true or false"),
        (json!({"markers": {"size": "big"}}), "size is a number"),
        (json!({"markers": {"outline": "white"}}), "outline must be"),
    ] {
        let err = s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [bad]})).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
}

/// A marker size outside what RustGIS draws sets the symbol's size to the nearer end, and says so
/// (#4207); one inside, fractional included, says nothing. The notice names the symbol's size, not
/// a drawn one: a layer sized by a field or an expression draws its rows at their own sizes.
#[test]
fn layer_marker_says_when_a_size_is_set_to_its_limit() {
    let mut s = world();
    // The size the renderer keeps (a row's drawn size can follow a field or an expression).
    let size = |s: &Session| s.map().layer_by_name("Cities").unwrap().renderer.base_symbol().size;
    let said = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("Marker size")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    for (asked, drawn, says) in [
        (120.0, 80.0, Some("Marker size 120 is outside 1 to 80 points: the symbol's size is set to 80")),
        (0.25, 1.0, Some("Marker size 0.25 is outside 1 to 80 points: the symbol's size is set to 1")),
        (-4.0, 1.0, Some("the symbol's size is set to 1")),
        (12.3, 12.3, None),
        (80.0, 80.0, None),
        (1.0, 1.0, None),
    ] {
        let mark = s.notice_mark();
        s.run("layer.marker", &json!({"layer": "Cities", "size": asked})).unwrap();
        assert_eq!(size(&s), drawn as f32, "{asked}");
        let said = said(&s, mark);
        match says {
            Some(text) => assert!(said.len() == 1 && said[0].contains(text), "{asked}: {said:?}"),
            None => assert!(said.is_empty(), "{asked}: {said:?}"),
        }
    }
    // A call without a size, or one refused, says nothing about it.
    let mark = s.notice_mark();
    s.run("layer.marker", &json!({"layer": "Cities", "shape": "star"})).unwrap();
    assert!(s.run("layer.marker", &json!({"layer": "Cities", "shape": "no such shape", "size": 500})).is_err());
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
}

#[test]
fn a_character_of_a_font_is_a_marker_on_points_and_along_lines() {
    use rustgis_map::{Glyph, LineMark, Marker};
    let mut s = world();
    let marker = |s: &Session| s.map().layer_by_name("Cities").unwrap().symbol(0).marker;
    s.run("layer.marker", &json!({"layer": "Cities", "char": "★x", "font": "DejaVu Sans", "size": 14})).unwrap();
    assert_eq!(marker(&s), Marker::Char(Glyph::new('★', "DejaVu Sans")));
    // Another character keeps the family; a family alone changes the character's.
    s.run("layer.marker", &json!({"layer": "Cities", "char": "A"})).unwrap();
    assert_eq!(marker(&s), Marker::Char(Glyph::new('A', "DejaVu Sans")));
    s.run("layer.marker", &json!({"layer": "Cities", "font": ""})).unwrap();
    assert_eq!(marker(&s), Marker::Char(Glyph::new('A', "")));
    // Drawn in an export, a family this machine lacks in the label font.
    let dir = std::env::temp_dir().join(format!("rustgis-chars-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("layer.marker", &json!({"layer": "Cities", "font": "No Such Family"})).unwrap();
    let strokes =
        json!([{"color": "#1E5AA8", "markers": {"mark": "character", "char": "»", "font": "DejaVu Sans", "size": 8, "interval": 20}}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
    let m = s.map().layer_by_name("Rivers").unwrap().line_strokes[0].markers.unwrap();
    assert_eq!(m.mark, LineMark::Marker(Marker::Char(Glyph::new('»', "DejaVu Sans"))));
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    // A shape goes back to the shape.
    s.run("layer.marker", &json!({"layer": "Cities", "shape": "square"})).unwrap();
    assert_eq!(marker(&s), Marker::Square);
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": "Cities", "char": ""}), "char is a character"),
        (json!({"layer": "Cities", "char": 7}), "char is a character"),
        (json!({"layer": "Cities", "char": "a", "shape": "star"}), "not both"),
    ] {
        let err = s.run("layer.marker", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    let err = s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"markers": {"mark": "hash", "char": "x"}}]})).unwrap_err();
    assert!(err.contains("hash marks take no char"), "{err}");
    let err = s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"markers": {"mark": "character"}}]})).unwrap_err();
    assert!(err.contains("needs its char"), "{err}");
    // A shape with a char is refused, as by `layer.marker`.
    let err =
        s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"markers": {"mark": "circle", "char": "x"}}]})).unwrap_err();
    assert!(err.contains("not both"), "{err}");
    assert_eq!(s.undo_depth(), depth);
}

/// A saved image marker whose image declares more pixels than a marker's takes opens said, with
/// why, and drawn as a circle; its image kept for saving.
#[test]
fn a_large_picture_marker_fixture_opens_said_as_a_circle() {
    let text = include_str!("../../../../schema/fixtures/picture_markers_large.rgis");
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": text})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        said.iter().any(|n| n == "Image markers in \"Schools\" have more pixels than 2048 × 2048 and are drawn as circles"),
        "{said:?}"
    );
    let rustgis_map::Renderer::Single(symbol) = &s.project.styles[0].renderer else { panic!("a single symbol") };
    let rustgis_map::Marker::Picture(picture) = symbol.marker else { panic!("an image marker") };
    assert!(picture.base64().starts_with("iVBORw0KGgo") && !rustgis_render::picture_marker_draws(picture));
}

/// An SVG is a marker's image: `layer.marker` takes one, drawn at its proportions, as an undo
/// step. One with filters, or with more to draw than a 2048 × 2048 image, is refused saying why,
/// and changes nothing.
#[test]
fn layer_marker_takes_an_svg_and_refuses_one_it_cant_draw() {
    use base64::Engine;
    use rustgis_map::{Marker, Picture};
    let svg = |body: &str| {
        let text = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">{body}</svg>"#);
        base64::engine::general_purpose::STANDARD.encode(text)
    };
    let mut s = world();
    let marker = |s: &Session| s.map().layer_by_name("Cities").unwrap().symbol(0).marker;
    let depth = s.undo_depth();
    let blurred = svg(r#"<filter id="f"><feGaussianBlur stdDeviation="2"/></filter><rect width="40" height="20" filter="url(#f)"/>"#);
    let piled = svg(&r##"<rect width="40" height="20" fill="#0a0" fill-opacity="0.5"/>"##.repeat(2000));
    for (refused, why) in [
        (
            blurred,
            "this one is an SVG with filters, text, images, animation or links to other files, which RustGIS doesn't draw in marker images",
        ),
        (piled, "this one is an SVG with more to draw than a 2048 × 2048 image"),
    ] {
        let e = s.run("layer.marker", &json!({"layer": "Cities", "image": refused})).unwrap_err();
        assert!(e.to_string().ends_with(why), "{e}");
        assert_eq!((marker(&s), s.undo_depth()), (Marker::Circle, depth));
    }
    let pin = svg(r##"<circle cx="10" cy="10" r="9" fill="#c00"/><rect x="22" y="2" width="16" height="16" fill="#00c"/>"##);
    s.run("layer.marker", &json!({"layer": "Cities", "image": pin, "size": 20})).unwrap();
    assert_eq!((marker(&s), s.undo_depth()), (Marker::Picture(Picture::new(&pin)), depth + 1));
    assert_eq!(rustgis_render::picture_marker_kept_check(Picture::new(&pin)), Ok(0.5));
}

/// Saved image markers that are SVGs open drawn, and one with a filter, which RustGIS doesn't draw,
/// opens said and drawn as a circle, its image kept for saving (#2266 part E).
#[test]
fn an_svg_picture_marker_fixture_opens_drawn_or_said() {
    let text = include_str!("../../../../schema/fixtures/picture_markers_svg.rgis");
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": text})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    let glows = "Image markers in \"Glows\" are SVGs with filters, text, images, animation or links to other files";
    assert!(said.iter().any(|n| n.contains(glows)) && !said.iter().any(|n| n.contains("\"Pins\"")), "{said:?}");
    let picture = |i: usize| match &s.project.styles[i].renderer {
        rustgis_map::Renderer::Single(symbol) => match symbol.marker {
            rustgis_map::Marker::Picture(p) => p,
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    assert!(rustgis_render::picture_marker_draws(picture(0)));
    assert!(picture(1).base64().starts_with("PHN2Zy") && !rustgis_render::picture_marker_draws(picture(1)));
    // Saving names the SVGs for a reader of PNG and JPEG markers only to refuse (#2266 part E1b).
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["picture-markers", "svg-markers"]));
}

/// A saved image marker that is a GIF (which the desktop's decoder reads and the web's doesn't)
/// opens said and drawn as a circle on every platform, its image kept for saving.
#[test]
fn a_gif_picture_marker_fixture_opens_said_as_a_circle() {
    let text = include_str!("../../../../schema/fixtures/picture_markers_gif.rgis");
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": text})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n.contains("Image markers in \"Schools\" aren't PNG, JPEG or SVG images")), "{said:?}");
    let rustgis_map::Renderer::Single(symbol) = &s.project.styles[0].renderer else { panic!("a single symbol") };
    let rustgis_map::Marker::Picture(picture) = symbol.marker else { panic!("an image marker") };
    assert!(picture.base64().starts_with("R0lGOD") && !rustgis_render::picture_marker_draws(picture));
}

#[test]
fn a_point_takes_stacked_marks_and_turns_by_a_field() {
    use rustgis_map::{Glyph, LineMark, Marker};
    let mut s = world();
    // A white disc under a black character, and a red square 6 pt right of the point.
    let marks = json!([
        {"color": "#FFFFFF", "markers": {"mark": "circle", "size": 14}},
        {"color": "#000000", "markers": {"mark": "character", "char": "A", "size": 12}},
        {"color": "#FF0000", "markers": {"mark": "square", "size": 4, "offsetAlong": 6}}
    ]);
    let mark = s.notice_mark();
    s.run("layer.lineStrokes", &json!({"layer": "Cities", "strokes": marks})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("ignores")), "every key is read");
    let st = s.map().layer_by_name("Cities").unwrap().line_strokes.clone();
    assert_eq!(st.len(), 3);
    assert_eq!(st[1].markers.unwrap().mark, LineMark::Marker(Marker::Char(Glyph::new('A', ""))));
    assert_eq!(st[2].markers.unwrap().offset_along, 6.0);
    // A line stroke would draw nothing at a point.
    let err = s.run("layer.lineStrokes", &json!({"layer": "Cities", "strokes": [{"width": 2}]})).unwrap_err();
    assert!(err.contains("stroke 1: a point layer's strokes are markers"), "{err}");
    let err = s.run("layer.lineStrokes", &json!({"layer": "Countries", "strokes": marks})).unwrap_err();
    assert!(err.contains("line and point layers"), "{err}");
    // Turned by a numeric field, counterclockwise.
    s.run("layer.markerRotation", &json!({"layer": "Cities", "field": "pop_max", "counterclockwise": true})).unwrap();
    let l = s.map().layer_by_name("Cities").unwrap();
    let r = l.marker_rotation.clone().unwrap();
    assert_eq!((r.field.as_str(), r.counterclockwise), ("pop_max", true));
    let fi = l.dataset.field_index("pop_max").unwrap();
    let v = l.dataset.value(0, fi).as_f64().unwrap();
    assert_eq!(l.marker_turn(0), -(v.rem_euclid(360.0) as f32));
    // Drawn in an export.
    let dir = std::env::temp_dir().join(format!("rustgis-marks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": "Cities", "field": "name"}), "not a numeric field"),
        (json!({"layer": "Cities", "field": "nowhere"}), "no field named"),
        (json!({"layer": "Cities", "field": 3}), "field is a field's name"),
        (json!({"layer": "Rivers", "field": "pop_max"}), "point layers"),
    ] {
        let err = s.run("layer.markerRotation", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    // None turns them back.
    s.run("layer.markerRotation", &json!({"layer": "Cities", "field": null})).unwrap();
    assert!(s.map().layer_by_name("Cities").unwrap().marker_rotation.is_none());
}

/// A field with one value in every row, with no bounds given, says so rather than comparing
/// bounds that weren't given; a bound given is still compared with the other.
#[test]
fn sizing_by_a_field_with_one_value_asks_for_bounds() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "flat", "type": "double"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": "Cities", "field": "flat", "expression": "5"})).unwrap();
    let err = s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "flat"})).unwrap_err();
    assert_eq!(err, "'flat' has the same value (5) in every row, so give min and max");
    let err = s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "flat", "min": 5})).unwrap_err();
    assert!(err.contains("max (5) must be above min (5)"), "{err}");
}

/// Proportional Symbols take their marker sizes and the values they stand for from
/// `layer.symbology`, keep the sizes when applied again on the same field, and `layer.sizeBy`
/// changes them; what doesn't fit is refused without an undo step (#3387).
#[test]
fn proportional_symbols_take_the_sizes_they_are_given() {
    let mut s = world();
    let set = |s: &Session| match &s.map().layer_by_name("Cities").unwrap().renderer {
        rustgis_map::Renderer::Proportional { min, max, min_size, max_size, .. } => (*min, *max, *min_size, *max_size),
        r => panic!("not Proportional Symbols: {r:?}"),
    };
    let (lo, hi) = {
        let l = s.map().layer_by_name("Cities").unwrap();
        l.dataset.numeric_range(l.dataset.field_index("pop_max").unwrap(), &[]).unwrap()
    };
    let mark = s.notice_mark();
    let p = json!({"layer": "Cities", "type": "proportional", "field": "pop_max", "minSize": 2, "maxSize": 40});
    s.run("layer.symbology", &p).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("ignores")), "{:?}", s.notices_since(mark));
    assert_eq!(set(&s), (lo, hi, 2.0, 40.0));
    let legend = s.map().layer_by_name("Cities").unwrap().renderer.legend();
    let sizes: Vec<f32> = legend.iter().map(|e| e.symbol.size).collect();
    assert_eq!(sizes, [2.0, 2.0 + 38.0 * 0.707, 40.0]);
    // Applied again on the same field, the sizes stay; values given are taken.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "proportional", "min": 0, "max": 2e7})).unwrap();
    assert_eq!(set(&s), (0.0, 2e7, 2.0, 40.0));
    // So do the values.
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "proportional", "field": "pop_max"})).unwrap();
    assert_eq!(set(&s), (0.0, 2e7, 2.0, 40.0));
    // layer.sizeBy changes them, with or without the layer's own field, and keeps the rest.
    let r = s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 30})).unwrap();
    assert_eq!(r, json!({"field": "pop_max", "min": 0.0, "max": 2e7, "minSize": 2.0, "maxSize": 30.0, "scaling": "area"}));
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max", "min": 1000})).unwrap();
    assert_eq!(set(&s), (1000.0, 2e7, 2.0, 30.0));
    let depth = s.undo_depth();
    for (command, bad, says) in [
        ("layer.symbology", json!({"type": "proportional", "minSize": 10, "maxSize": 10}), "maxSize (10) must be above minSize (10)"),
        ("layer.symbology", json!({"type": "proportional", "min": 5, "max": 1}), "max (1) must be above min (5)"),
        ("layer.symbology", json!({"type": "proportional", "maxSize": 1e4}), "maxSize is from 0"),
        ("layer.sizeBy", json!({"maxSize": 1}), "maxSize (1) must be above minSize (2)"),
        ("layer.sizeBy", json!({"min": 3e7}), "must be above min"),
        ("layer.sizeBy", json!({"field": null}), "always sized by their field"),
        ("layer.sizeBy", json!({"field": "name"}), "sized by 'pop_max'"),
        ("layer.sizeBy", json!({"scaling": "radius"}), "\"area\""),
    ] {
        let mut bad = bad;
        bad["layer"] = json!("Cities");
        let err = s.run(command, &bad).unwrap_err();
        assert!(err.contains(says), "{command} {bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    assert_eq!(set(&s), (1000.0, 2e7, 2.0, 30.0));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(set(&s), (0.0, 2e7, 2.0, 30.0));
    // Sizes out of order, as a GeoLibre style file can give them, don't stop an edit of the values;
    // a size given is still compared with the other.
    let id = s.map().layer_by_name("Cities").unwrap().id;
    if let Some(rustgis_map::Renderer::Proportional { min_size, max_size, .. }) = s.map_mut().layer_mut(id).map(|l| &mut l.renderer) {
        (*min_size, *max_size) = (20.0, 10.0);
    }
    s.run("layer.sizeBy", &json!({"layer": "Cities", "min": 500})).unwrap();
    assert_eq!(set(&s), (500.0, 2e7, 20.0, 10.0));
    let err = s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 15})).unwrap_err();
    assert!(err.contains("maxSize (15) must be above minSize (20)"), "{err}");
    // Another symbology says it doesn't read them, once applied; a failed one says nothing of them.
    let mark = s.notice_mark();
    let p = json!({"layer": "Cities", "type": "graduated", "field": "name", "maxSize": 30});
    assert!(s.run("layer.symbology", &p).is_err());
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("ignores")), "{:?}", s.notices_since(mark));
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "graduated", "field": "pop_max", "maxSize": 30})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("layer.symbology ignores 'maxSize'")), "{:?}", s.notices_since(mark));
}

/// `layer.sizeBy` sizes a classified point layer by a field, keeping what it isn't given, refusing
/// what doesn't fit (without an undo step), and is undone and removed like any style.
#[test]
fn a_classified_point_layer_is_sized_by_a_field() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "single"})).unwrap();
    let err = s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max"})).unwrap_err();
    assert!(err.contains("Unique Values or Graduated Colors"), "{err}");
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    let r = s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max", "max": 2e7, "scaling": "radius"})).unwrap();
    let err = s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max", "min": -1e308, "max": 1e308})).unwrap_err();
    assert!(err.contains("too wide"), "{err}");
    // Without a field, the mapping keeps its field and takes the new settings; with none to
    // change, it's refused.
    s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 30})).unwrap();
    let by = s.map().layer_by_name("Cities").and_then(|l| l.size_by.clone()).unwrap();
    assert_eq!((by.field.as_str(), by.max_size), ("pop_max", 30.0));
    s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 24})).unwrap();
    // The mapping's field named in another case is still its field: its bounds are kept.
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(id).and_then(|l| l.size_by.as_mut()).unwrap().field = "POP_MAX".into();
    s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 24})).unwrap();
    let by = s.map().layer_by_name("Cities").and_then(|l| l.size_by.clone()).unwrap();
    assert_eq!((by.field.as_str(), by.max), ("pop_max", 2e7));
    let (lo, _) = {
        let l = s.map().layer_by_name("Cities").unwrap();
        l.dataset.numeric_range(l.dataset.field_index("pop_max").unwrap(), &[]).unwrap()
    };
    assert_eq!(r, json!({"field": "pop_max", "min": lo, "max": 2e7, "minSize": 4.0, "maxSize": 24.0, "scaling": "radius"}));
    // What isn't given keeps the mapping's.
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "pop_max", "maxSize": 30})).unwrap();
    let by = s.map().layer_by_name("Cities").unwrap().size_by.clone().unwrap();
    assert_eq!((by.max, by.max_size, by.scaling), (2e7, 30.0, rustgis_map::symbol_by::SizeScaling::Radius));
    let depth = s.undo_depth();
    for (bad, says) in [
        (json!({"layer": "Cities", "field": "name"}), "not a numeric field"),
        (json!({"layer": "Cities", "field": "pop_max", "min": 5, "max": 5}), "must be above min"),
        (json!({"layer": "Cities", "field": "pop_max", "maxSize": 1e4}), "maxSize is from 0"),
        (json!({"layer": "Cities", "field": "pop_max", "scaling": "cube"}), "scaling is"),
        (json!({"layer": "Countries", "field": "pop_max"}), "line and point layers"),
    ] {
        let err = s.run("layer.sizeBy", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.undo_depth(), depth);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().size_by.as_ref().map(|b| b.max_size), Some(24.0));
    // A web style has no size mapping: said, and nothing said once there is none.
    let dir = std::env::temp_dir().join(format!("rustgis-size-by-style-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cities.json").display().to_string();
    let web_style_says = |s: &mut Session| {
        let mark = s.notice_mark();
        s.run("share.webStyle", &json!({"layer": "Cities", "path": path})).unwrap();
        s.notices_since(mark).iter().any(|n| n.text.contains("sizes by pop_max aren't in it"))
    };
    assert!(web_style_says(&mut s));
    // Bins drawn instead of the points: said, whichever comes second.
    let bins_said = |s: &mut Session, command: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(command, &p).unwrap();
        s.notices_since(mark).iter().any(|n| n.text.contains("aggregated into bins"))
    };
    assert!(bins_said(&mut s, "layer.aggregation", json!({"layer": "Cities", "shape": "hexagon"})));
    assert!(bins_said(&mut s, "layer.sizeBy", json!({"layer": "Cities", "maxSize": 24})));
    assert!(!bins_said(&mut s, "layer.aggregation", json!({"layer": "Cities", "shape": "none"})));
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": null})).unwrap();
    assert!(s.map().layer_by_name("Cities").unwrap().size_by.is_none());
    assert!(!web_style_says(&mut s));
    std::fs::remove_dir_all(&dir).ok();
    let err = s.run("layer.sizeBy", &json!({"layer": "Cities", "maxSize": 30})).unwrap_err();
    assert!(err.contains("no size mapping"), "{err}");
    // A saved project's mapping is read back (the schema fixture `size_by.rgis`).
    let saved = Project::from_json(include_str!("../../../../schema/fixtures/size_by.rgis")).unwrap();
    let by = saved.maps[0].layers[0].size_by.clone().unwrap();
    assert_eq!((by.field.as_str(), by.min, by.max, by.max_size), ("mag", 2.5, 7.5, 36.0));
    let invalid = include_str!("../../../../schema/fixtures/size_by.rgis").replace("\"radius\"", "\"unknown-scaling\"");
    assert!(Project::from_json(&invalid).is_err(), "unreadable mapping must not be silently discarded");
}

/// A web style draws a plain line as wide as the map draws it (#3730): a thin or 0-wide line as
/// the map's half-pixel hairline, not a point wide; wider ones at their width.
#[test]
fn a_web_style_draws_thin_lines_as_the_map_does() {
    let s = world();
    let mut l = s.map().layer_by_name("Rivers").unwrap().clone();
    let width_in_style = |l: &rustgis_map::Layer| {
        let style = rustgis_engine::cmd::sharing::web_style(l);
        style["layers"].as_array().unwrap().iter().find(|x| x["type"] == "line").unwrap()["paint"]["line-width"].clone()
    };
    for (width, drawn) in [(0.0, 0.5), (0.3, 0.5), (0.5, 0.5), (0.75, 0.75), (2.5, 2.5), (f32::NAN, 0.5)] {
        let sym = rustgis_map::Symbol { stroke_width: width, ..l.renderer.base_symbol() };
        l.renderer = rustgis_map::Renderer::Single(sym);
        assert_eq!(width_in_style(&l), json!(drawn), "a line {width} points wide");
    }
    // Classes keep their own widths, each floored as the map draws it, not the first one's for all.
    let mut s = s;
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": "name"})).unwrap();
    let mut l = s.map().layer_by_name("Rivers").unwrap().clone();
    let rustgis_map::Renderer::Unique { classes, other, .. } = &mut l.renderer else { panic!("unique") };
    assert!(classes.len() > 1, "rivers of several names");
    classes[0].1.stroke_width = 1.0;
    classes[1].1.stroke_width = 0.2;
    other.stroke_width = 0.3;
    let w = width_in_style(&l);
    assert_eq!(w[0], json!("match"), "{w}");
    assert_eq!((w[3].clone(), w[5].clone(), w.as_array().unwrap().last().cloned()), (json!(1.0), json!(0.5), Some(json!(0.5))), "{w}");
}

/// Desktop range detection lands a worker result without scanning on the window thread, and
/// rejects a stale result after an edit rather than rescanning on that thread.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_size_field_range_is_prepared_off_the_window_thread() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::reads::{read_ahead, read_land};
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    s.statistics_need_read_ahead(true);
    let params = json!({"layer": "Cities", "field": "pop_max"});
    assert!(s.run("layer.sizeBy", &params).unwrap_err().contains("background read queue"));
    let read = read_ahead(&mut s, "layer.sizeBy", &params).unwrap();
    assert!(read.reads());
    let read = read.run(&Control::new()).unwrap();
    assert!(read_land(&mut s, read).unwrap()["max"].as_f64().unwrap() > 0.0);
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": null})).unwrap();
    let read = read_ahead(&mut s, "layer.sizeBy", &params).unwrap().run(&Control::new()).unwrap();
    s.map_mut().layers.iter_mut().find(|l| l.name == "Cities").unwrap().dataset.features.edit_rows(|rows| {
        rows.get_mut(0).unwrap().attrs.clear();
    });
    assert!(read_land(&mut s, read).unwrap_err().contains("layer changed"));
}

/// Applied again by its own expression, an imported rule style keeps as many classes as it has
/// (past the first 64 values, up to the 200 an import makes); classes by an expression reading the map's scale are said to be
/// the values given without one.
#[test]
fn unique_values_by_expression_keep_their_classes_and_say_scales() {
    let mut s = world();
    let mut ds = rustgis_data::Dataset::new(
        "many",
        rustgis_data::GeometryType::Point,
        vec![rustgis_data::Field::new("v", rustgis_data::FieldType::Integer)],
    );
    let n = rustgis_map::symbology::MAX_EXPRESSION_CLASSES as i64;
    for i in 0..n {
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(i as f64 / 10.0, 1.0))), vec![rustgis_data::Value::Int(i)]);
    }
    let many = s.map_mut().add_dataset(ds);
    let rules: String =
        (0..n).map(|i| format!(r#"<rule filter="&quot;v&quot; = {i} AND &quot;v&quot; &gt;= 0" symbol="0" label="R{i:03}"/>"#)).collect();
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">{rules}</rules><symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#
    );
    s.run("style.importQgis", &json!({"layer": many, "text": qml})).unwrap();
    let classes = |s: &Session| match &s.map().layer(many).unwrap().renderer {
        rustgis_map::Renderer::Unique { classes, expression: Some(_), .. } => classes.len(),
        r => panic!("{r:?}"),
    };
    assert_eq!(classes(&s), n as usize);
    let mark = s.notice_mark();
    s.run("layer.symbology", &json!({"layer": many, "type": "unique", "ramp": "Ember"})).unwrap();
    assert_eq!(classes(&s), n as usize, "every rule keeps its class, up to the limit");
    // Classes asked for past the rule styles' 200 are kept too when applied again (#3586).
    let mut many_ds = rustgis_data::Dataset::new(
        "more",
        rustgis_data::GeometryType::Point,
        vec![rustgis_data::Field::new("v", rustgis_data::FieldType::Integer)],
    );
    for i in 0..300 {
        many_ds.push(
            Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(f64::from(i) / 10.0, 2.0))),
            vec![rustgis_data::Value::Int(i64::from(i))],
        );
    }
    let more = s.map_mut().add_dataset(many_ds);
    s.run("layer.symbology", &json!({"layer": more, "type": "unique", "expression": "v * 2", "maxClasses": 1000})).unwrap();
    let count = |s: &Session| match &s.map().layer(more).unwrap().renderer {
        rustgis_map::Renderer::Unique { classes, expression: Some(_), .. } => classes.len(),
        r => panic!("{r:?}"),
    };
    assert_eq!(count(&s), 300);
    s.run("layer.symbology", &json!({"layer": more, "type": "unique", "ramp": "Ember"})).unwrap();
    assert_eq!(count(&s), 300, "applied again by its expression, it keeps its 300 classes");
    let said = |s: &Session, what: &str| s.notices_since(mark).iter().any(|n| n.text.contains(what));
    assert!(!said(&s, "past the first"), "{:?}", s.notices_since(mark));
    assert!(!said(&s, "without a map scale"));
    // An expression of its own keeps the first 64, and says so.
    s.run("layer.symbology", &json!({"layer": many, "type": "unique", "expression": "'k' || (1000 + v)"})).unwrap();
    assert_eq!(classes(&s), rustgis_map::symbology::MAX_UNIQUE);
    assert!(said(&s, "past the first 64"));
    // One reading the map's scale is classed without one, and says so.
    let mark = s.notice_mark();
    s.run(
        "layer.symbology",
        &json!({"layer": many, "type": "unique", "expression": "CASE WHEN @map_scale < 50000 THEN 'detail' ELSE 'overview' END"}),
    )
    .unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("without a map scale")), "{:?}", s.notices_since(mark));
    // Its classes are what it gives with no scale: 'detail' only at some scales isn't one.
    let rustgis_map::Renderer::Unique { classes: kept, .. } = &s.map().layer(many).unwrap().renderer else { panic!() };
    assert_eq!(kept.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["overview"]);
    // So too with the scale written right after a word, which the expression still reads.
    let mark = s.notice_mark();
    s.run(
        "layer.symbology",
        &json!({"layer": many, "type": "unique", "expression": "CASE WHEN@map_scale < 50000 THEN 'detail' ELSE 'overview' END"}),
    )
    .unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("without a map scale")), "{:?}", s.notices_since(mark));
    let rustgis_map::Renderer::Unique { classes: kept, .. } = &s.map().layer(many).unwrap().renderer else { panic!() };
    assert_eq!(kept.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["overview"]);
}

#[test]
fn qgis_measures_in_project_units_are_left_out() {
    // QGIS's $area is in the project's units, which aren't read: left out, noted, not read as m².
    let mut s = world();
    let qml = |filter: &str| {
        format!(
            r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">
            <rule filter="{filter}" symbol="0" label="Big"/><rule filter="&quot;pop_est&quot; &gt; 5" symbol="0" label="Kept"/></rules>
            <symbols><symbol type="fill" name="0"><layer class="SimpleFill" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml("$area &gt; 2")})).unwrap();
    let said: Vec<&str> = r["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str()).collect();
    assert!(said.iter().any(|n| n.contains("the rule \"Big\"") && n.contains("project's units")), "{said:?}");
    // Named only in quotes, it is text: the rule reads.
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml("name &lt;&gt; '$area'")})).unwrap();
    assert!(!r["notes"].to_string().contains("project's units"), "{r}");
}

/// A QGIS project's annotation layers come in as graphics layers, taken to longitude/latitude,
/// the main one on top; a picture is read from its file and fitted to its aspect.
#[test]
fn qgis_annotation_layers_import_as_graphics_layers() {
    let mut s = world();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/annotations-styled.qgs");
    let notes =
        |r: &serde_json::Value| r["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let r = s.run("project.importQgis", &json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(r["layers"], json!(["styled annotations", "Annotations"]), "{r}");
    // The main annotation layer on top, both graphics layers.
    let names: Vec<&str> = s.map().layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Annotations", "styled annotations"]);
    let l = s.map().layer_by_name("styled annotations").unwrap();
    assert!(l.graphics);
    let ds = &l.dataset;
    let row = (0..ds.features.len()).find(|r| rustgis_map::graphics::label(ds, *r) == Some("right, bold, red")).unwrap();
    assert!(rustgis_map::graphics::bold(ds, row));
    // Taken from Swiss LV95 to longitude/latitude (Winterthur).
    let Some(rustgis_data::Geometry::Point(c)) = &ds.features[row].geometry else { panic!() };
    assert!((c.x - 8.73).abs() < 0.02 && (c.y - 47.5).abs() < 0.02, "{c:?}");
    // The picture, read from its file and fitted to its 2:1 aspect.
    let pic = (0..ds.features.len()).find(|r| rustgis_map::graphics::kind(ds, *r) == "picture").unwrap();
    let image = ds.field_index("image").map(|fi| ds.value(pic, fi).to_value());
    assert!(matches!(image, Some(rustgis_data::Value::Text(t)) if !t.is_empty()));
    let e = ds.features[pic].geometry.as_ref().unwrap().extent();
    let ratio = (e.max_x - e.min_x) * (47.5f64).to_radians().cos() / (e.max_y - e.min_y);
    assert!((ratio - 2.0).abs() < 0.1, "{ratio}");
    assert!(notes(&r).iter().any(|n| n.contains("an SVG picture annotation")), "{:?}", notes(&r));

    // Given as text with no folder: the relative picture is noted, the rest comes in.
    let text = std::fs::read_to_string(&path).unwrap();
    let r = s.run("project.importQgis", &json!({"text": text})).unwrap();
    assert!(notes(&r).iter().any(|n| n.contains("relative to a folder the import wasn't given")), "{:?}", notes(&r));
    let l = s.map().layer_by_name("styled annotations").unwrap();
    assert!((0..l.dataset.features.len()).all(|r| rustgis_map::graphics::kind(&l.dataset, r) != "picture"));
    let texts = (0..l.dataset.features.len()).filter(|r| rustgis_map::graphics::label(&l.dataset, *r).is_some()).count();
    assert_eq!(texts, 8, "the texts come in all the same");

    // Unsafe picture annotation paths (network shares, drive-relative, web URLs, attachments) are skipped.
    let unsafe_qgs = r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>Unsafe</layername><items>
        <item type="picture" path="\\server\share\a.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
        <item type="picture" path="/\server\share\b.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
        <item type="picture" path="C:rel.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
        <item type="picture" path="https://example.com/c.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
        <item type="picture" path="attachment:d.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
      </items></maplayer></projectlayers></qgis>"#;
    let r = s.run("project.importQgis", &json!({"text": unsafe_qgs, "dir": "/tmp"})).unwrap();
    let l = s.map().layer_by_name("Unsafe").unwrap();
    assert!(l.dataset.features.is_empty());
    assert!(notes(&r).iter().any(|n| n.contains("network share")), "{:?}", notes(&r));
    assert!(notes(&r).iter().any(|n| n.contains("drive's working folder")), "{:?}", notes(&r));
    assert!(notes(&r).iter().any(|n| n.contains("web address")), "{:?}", notes(&r));
    assert!(notes(&r).iter().any(|n| n.contains(".qgz project")), "{:?}", notes(&r));
}

/// A QGIS style's and project's SVG markers draw their file through the importer's one reader, in
/// the layer's colours where it takes them, and saving asks for `svg-markers`.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn qgis_svg_markers_draw_their_file_and_saving_requires_svg_markers() {
    use base64::Engine;
    use rustgis_map::{Marker, Picture};
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-svg-markers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 4"><rect width="8" height="4" fill="#c81e1e"/></svg>"##;
    std::fs::write(dir.join("pin.svg"), svg).unwrap();
    std::fs::write(dir.join("tinted.svg"), svg.replace("#c81e1e", "param(fill) #c81e1e")).unwrap();
    let qml = |file: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
            <layer class="SvgMarker" enabled="1"><Option type="Map"><Option name="name" value="{file}"/><Option name="size" value="6"/>
            <Option name="size_unit" value="Point"/></Option></layer></symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let marker = |s: &Session| s.map().layer_by_name("Cities").unwrap().symbol(0).marker;
    let notes =
        |r: &serde_json::Value| r["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let b64 = base64::engine::general_purpose::STANDARD.encode(svg);
    let path = dir.join("pins.qml");
    // From its file beside the style, and embedded in the text with no folder.
    for params in
        [json!({"layer": "Cities", "path": path.to_string_lossy()}), json!({"layer": "Cities", "text": qml(&format!("base64:{b64}"))})]
    {
        std::fs::write(&path, qml("pin.svg")).unwrap();
        let mut s = world();
        let r = s.run("style.importQgis", &params).unwrap();
        assert_eq!(marker(&s), Marker::Picture(Picture::new(&b64)), "{params}");
        assert!(notes(&r).is_empty(), "{:?}", notes(&r));
        assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["picture-markers", "svg-markers"]));
    }
    // One whose colours the style sets takes the layer's, from the file and embedded.
    let tinted = svg.replace("#c81e1e", "param(fill) #c81e1e");
    let b64 = base64::engine::general_purpose::STANDARD.encode(&tinted);
    let set = base64::engine::general_purpose::STANDARD.encode(svg.replace("#c81e1e", "#1e963c"));
    for file in ["tinted.svg".to_string(), format!("base64:{b64}")] {
        let colour = r#"<Option name="color" value="30,150,60,255"/></Option></layer>"#;
        std::fs::write(&path, qml(&file).replace("</Option></layer>", colour)).unwrap();
        let mut s = world();
        let r = s.run("style.importQgis", &json!({"layer": "Cities", "path": path.to_string_lossy()})).unwrap();
        assert!(notes(&r).is_empty(), "{:?}", notes(&r));
        assert_eq!(marker(&s), Marker::Picture(Picture::new(&set)), "{file}");
        assert!(rustgis_render::picture_marker_draws(Picture::new(&set)));
        assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["picture-markers", "svg-markers"]));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A text QGIS draws under a shape of its layer (a lower z) is drawn over it, as RustGIS draws a
/// layer's texts last: noted, with how many. A text on top, or a layer of texts only, isn't.
#[test]
fn qgis_annotation_texts_under_shapes_are_noted() {
    let mut s = world();
    let text = |z: i32| format!(r#"<item type="pointtext" text="t" x="8" y="47" zIndex="{z}"/>"#);
    let marker = |z: i32| format!(r#"<item type="marker" x="8" y="47" zIndex="{z}"/>"#);
    for (items, noted) in [
        (format!("{}{}{}", text(0), text(1), marker(2)), Some("2 annotation texts QGIS draws under other annotations")),
        (format!("{}{}", marker(2), text(0)), Some("an annotation text QGIS draws under other annotations")),
        (format!("{}{}", marker(0), text(1)), None),
        (format!("{}{}", text(0), text(1)), None),
    ] {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>N</layername><items>{items}</items></maplayer></projectlayers></qgis>"#
        );
        let r = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
        let texts: Vec<&str> = r["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str()).collect();
        let said = texts.iter().find(|t| t.contains("QGIS draws under other annotations"));
        match noted {
            Some(part) => assert!(said.is_some_and(|t| t.contains(part)), "{items}: {texts:?}"),
            None => assert!(said.is_none(), "{items}: {texts:?}"),
        }
    }
}

/// An annotation layer's texts under a layer above that draws more than texts (here a marker)
/// are noted, as RustGIS draws them over it; the top layer's own texts, with nothing above, aren't.
#[test]
fn qgis_annotation_texts_under_layers_above_are_noted() {
    let mut s = world();
    let layer = |id: &str, items: &str| {
        format!(r#"<maplayer type="annotation"><id>{id}</id><layername>{id}</layername><items>{items}</items></maplayer>"#)
    };
    let text = r#"<item type="pointtext" text="t" x="8" y="47"/>"#;
    let marker = r#"<item type="marker" x="8" y="47"/>"#;
    // QGIS lists the top layer first.
    let qgs = format!(
        r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>{}{}{}</projectlayers></qgis>"#,
        layer("top", &format!("{text}{text}")),
        layer("shapes", marker),
        layer("bottom", &format!("{text}{text}"))
    );
    let r = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let notes: Vec<(String, String)> = r["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| (n["layer"].as_str().unwrap_or_default().to_string(), n["text"].as_str().unwrap().to_string()))
        .collect();
    let under = |l: &str| notes.iter().any(|(layer, t)| layer == l && t.contains("layers above draw over in QGIS"));
    assert!(under("bottom") && !under("top") && !under("shapes"), "{notes:?}");

    // The marker layer hidden: it covers nothing, and nothing is noted.
    let tree = r#"<layer-tree-group><layer-tree-layer id="top" checked="Qt::Checked"/><layer-tree-layer id="shapes" checked="Qt::Unchecked"/><layer-tree-layer id="bottom" checked="Qt::Checked"/></layer-tree-group>"#;
    let hidden = qgs.replace("<projectlayers>", &format!("{tree}<projectlayers>"));
    let r = s.run("project.importQgis", &json!({"text": hidden})).unwrap();
    let texts: Vec<&str> = r["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str()).collect();
    assert!(!texts.iter().any(|t| t.contains("layers above draw over in QGIS")), "{texts:?}");
}

/// A project's layer tree comes in as nested layer groups: each layer in its group with its own
/// box, the groups' boxes, open state and a group layer's opacity on the groups, the drawing
/// order kept (a group's own layers above and below a subgroup stay there). A web tile layer in a
/// group comes in outside it, noted.
#[test]
fn qgis_layer_tree_groups_import_as_layer_groups() {
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-groups-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let point = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[8.7,47.5]}}]}"#;
    let layer = |id: &str| {
        std::fs::write(dir.join(format!("{id}.geojson")), point).unwrap();
        format!(
            r#"<maplayer type="vector"><id>{id}</id><datasource>./{id}.geojson</datasource><layername>{id}</layername><provider>ogr</provider></maplayer>"#
        )
    };
    let layers: String = ["e", "a", "b", "c", "d"].iter().map(|id| layer(id)).collect();
    let qgs = format!(
        r#"<qgis version="4.2.3"><layer-tree-group>
      <layer-tree-group checked="Qt::Checked" expanded="0" name="Outer">
        <layer-tree-layer checked="Qt::Checked" id="e"/>
        <layer-tree-group checked="Qt::Unchecked" expanded="1" name="Inner"><layer-tree-layer checked="Qt::Checked" id="a"/></layer-tree-group>
        <layer-tree-layer checked="Qt::Unchecked" id="b"/>
        <layer-tree-layer checked="Qt::Checked" id="t"/>
      </layer-tree-group>
      <layer-tree-layer checked="Qt::Checked" id="c"/>
      <layer-tree-group checked="Qt::Checked" expanded="1" groupLayer="gl" name="Drawn as one"><layer-tree-layer checked="Qt::Checked" id="d"/><layer-tree-layer checked="Qt::Checked" id="t2"/></layer-tree-group>
      <layer-tree-group checked="Qt::Checked" expanded="1" name="Empty"/>
    </layer-tree-group><projectlayers>{layers}
      <maplayer type="group" hasScaleBasedVisibilityFlag="1" minScale="50000" maxScale="1000"><id>gl</id><layername>Drawn as one</layername><layerOpacity>0.25</layerOpacity><blendMode>0</blendMode></maplayer>
      <maplayer type="raster"><id>t2</id><datasource>type=xyz&amp;url=https://tiles2.example/%7Bz%7D/%7Bx%7D/%7By%7D.png</datasource><layername>Tiles 2</layername><provider>wms</provider></maplayer>
      <maplayer type="raster"><id>t</id><datasource>type=xyz&amp;url=https://tiles.example/%7Bz%7D/%7Bx%7D/%7By%7D.png</datasource><layername>Tiles</layername><provider>wms</provider></maplayer>
    </projectlayers></qgis>"#
    );
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
    let m = s.map();
    let names: Vec<&str> = m.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["e", "a", "b", "c", "d"], "the tree's order, top first: {out}");
    let group = |name: &str| m.groups.iter().find(|g| g.name == name).unwrap_or_else(|| panic!("{name}: {out}"));
    let (outer, inner, one, empty) = (group("Outer"), group("Inner"), group("Drawn as one"), group("Empty"));
    assert_eq!((outer.visible, outer.expanded, outer.parent), (true, false, None));
    assert_eq!((inner.visible, inner.parent), (false, Some(outer.id)));
    assert_eq!((one.transparency, one.parent), (75.0, None));
    // Its visibility range, in RustGIS's scales.
    let q = rustgis_map::qgis::QGIS_SCALE;
    assert_eq!((one.min_scale, one.max_scale), (Some(50_000.0 * q), Some(1000.0 * q)));
    assert!(empty.children.is_empty(), "kept, as QGIS keeps it");
    let id = |name: &str| m.layer_by_name(name).unwrap().id;
    let visible = |name: &str| m.layer_by_name(name).unwrap().visible;
    assert_eq!(m.group_of(id("a")).map(|g| g.id), Some(inner.id));
    assert_eq!(m.group_of(id("b")).map(|g| g.id), Some(outer.id));
    assert_eq!(m.group_of(id("e")).map(|g| g.id), Some(outer.id));
    assert_eq!(m.group_of(id("c")).map(|g| g.id), None);
    assert_eq!(m.group_of(id("d")).map(|g| g.id), Some(one.id));
    // Its own box: a is checked in its unchecked group (the group hides it), b is unchecked.
    assert_eq!([visible("a"), visible("b"), visible("c"), visible("d")], [true, false, true, true]);
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    assert!(notes.contains("its place in the group Outer: a web tile layer, added outside the group"), "{notes}");
    assert!(notes.contains("its place in the group Drawn as one and the opacity of a group drawn as one holding it"), "{notes}");
    assert!(notes.contains("opacity of groups drawn as one (1: Drawn as one)"), "{notes}");
    assert!(!notes.contains("RustGIS doesn't read QGIS's group layers"), "{notes}");
    std::fs::remove_dir_all(&dir).ok();
}

/// A QGIS project's bookmarks come in at their places (turned as QGIS turns them), its relations
/// as relationships, its map's rotation as the bearing, and its layers' time settings as time
/// slider bindings, the slider left off as QGIS opens a project (every feature drawn).
#[test]
fn qgis_bookmarks_relations_rotation_and_time_import() {
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-structure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = |id: &str, props: &[&str]| {
        let features: Vec<String> = props
            .iter()
            .map(|p| format!(r#"{{"type":"Feature","properties":{p},"geometry":{{"type":"Point","coordinates":[8.5,47.4]}}}}"#))
            .collect();
        std::fs::write(dir.join(format!("{id}.geojson")), format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(",")))
            .unwrap();
    };
    file("parcels", &[r#"{"id":1}"#, r#"{"id":2}"#]);
    file("owners", &[r#"{"pid":1}"#, r#"{"pid":2}"#]);
    file("Owners", &[r#"{"pid":1,"when":"soon"}"#]);
    // Two date fields: QGIS's is the second.
    file("events", &[r#"{"made":"2019-01-01","when":"2020-03-01","note":"a"}"#, r#"{"made":"2019-02-01","when":"2021-05-01","note":"b"}"#]);
    // A file of several layers (waypoints, tracks, track points), each with a name field: QGIS's
    // layer is one of them (`layerid`).
    std::fs::write(
        dir.join("trip.gpx"),
        r#"<gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="47.4" lon="8.5"><name>a</name></wpt><trk><name>b</name><trkseg><trkpt lat="47.4" lon="8.5"/><trkpt lat="47.5" lon="8.6"/></trkseg></trk></gpx>"#,
    )
    .unwrap();
    let layer = |id: &str, temporal: &str| {
        format!(
            r#"<maplayer type="vector"><id>{id}_1</id><datasource>./{id}.geojson</datasource><layername>{id}</layername><provider>ogr</provider>{temporal}</maplayer>"#
        )
    };
    let on = |field: &str| format!(r#"<temporal enabled="1" mode="1" startField="{field}" accumulate="0" limitMode="0"/>"#);
    let layers = [layer("parcels", &on("nope")), layer("owners", ""), layer("events", &on("when")), layer("Owners", &on("when"))].concat()
        + r#"<maplayer type="vector"><id>trip_1</id><datasource>./trip.gpx|layerid=1</datasource><layername>trip</layername><provider>ogr</provider></maplayer>"#;
    let qgs = format!(
        r#"<qgis version="4.2.3">
      <projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs>
      <mapcanvas name="theMapCanvas"><extent><xmin>930000</xmin><ymin>6000000</ymin><xmax>960000</xmax><ymax>6030000</ymax></extent><rotation>15</rotation></mapcanvas>
      <projectlayers>{layers}</projectlayers>
      <relations>
        <relation id="own" name="Owners of parcel" referencedLayer="parcels_1" referencingLayer="owners_1" strength="Association"><fieldRef referencedField="id" referencingField="pid"/></relation>
        <relation id="gone" name="To nowhere" referencedLayer="parcels_1" referencingLayer="missing_1" strength="Association"><fieldRef referencedField="id" referencingField="pid"/></relation>
        <relation id="trip" name="Trip names" referencedLayer="trip_1" referencingLayer="owners_1" strength="Association"><fieldRef referencedField="name" referencingField="pid"/></relation>
        <relation id="points" name="Trip points" referencedLayer="trip_1" referencingLayer="owners_1" strength="Association"><fieldRef referencedField="points" referencingField="pid"/></relation>
        <relation id="self" name="Trip self" referencedLayer="trip_1" referencingLayer="trip_1" strength="Association"><fieldRef referencedField="points" referencingField="track"/></relation>
      </relations>
      <Bookmarks>
        <Bookmark extent="Polygon ((8.4 47.3, 8.6 47.3, 8.6 47.45, 8.4 47.45, 8.4 47.3))" group="" id="a" name="Zurich" rotation="0"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
        <Bookmark extent="Polygon ((900000 5900000, 1000000 5900000, 1000000 6000000, 900000 6000000, 900000 5900000))" group="" id="b" name="Web" rotation="30"/>
        <Bookmark extent="Polygon ((2680000 1240000, 2700000 1240000, 2700000 1260000, 2680000 1260000, 2680000 1240000))" group="" id="c" name="Zurich" rotation="0"><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></Bookmark>
        <Bookmark extent="Polygon ((1 1, 2 1, 2 2, 1 2, 1 1))" group="" id="d" name="Odd" rotation="0"><spatialrefsys><authid>EPSG:999999</authid></spatialrefsys></Bookmark>
        <Bookmark extent="Polygon ((-400 0, 10 0, 10 10, -400 10, -400 0))" group="" id="e" name="Beyond" rotation="0"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      </Bookmarks>
    </qgis>"#
    );
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    let m = s.map();
    let turned = |bearing: f64, by: f64| (bearing + by).rem_euclid(360.0).min((-(bearing + by)).rem_euclid(360.0)) < 1e-9;
    // The map turned 15° clockwise: north 15° east of up.
    assert!(turned(m.camera.bearing, 15.0), "{}", m.camera.bearing);
    let names: Vec<&str> = m.bookmarks.iter().map(|b| b.name.as_str()).collect();
    assert_eq!(names, ["Zurich", "Web", "Zurich 2"], "{notes}");
    let centre = |i: usize| m.to_lonlat(m.bookmarks[i].camera.center).unwrap();
    let (zurich, lv95) = (centre(0), centre(2));
    assert!((zurich.x - 8.5).abs() < 1e-6 && (zurich.y - 47.375).abs() < 0.01, "{zurich:?}");
    // LV95 2690000/1250000 is 8.631°E 47.395°N.
    assert!((lv95.x - 8.631).abs() < 0.001 && (lv95.y - 47.395).abs() < 0.001, "{lv95:?}");
    assert!(turned(m.bookmarks[1].camera.bearing, 30.0), "{}", m.bookmarks[1].camera.bearing);
    assert!(turned(m.bookmarks[0].camera.bearing, 0.0));
    // Fitted facing north whatever came before (the map turned 15°, the bookmark not): the zoom
    // a north-up map fitting the same place takes.
    let mut north = rustgis_map::Map::new("north");
    north.fit_lonlat(&rustgis_geom::Extent::new(8.4, 47.3, 8.6, 47.45), s.view_size.0, s.view_size.1);
    assert!(
        (m.bookmarks[0].camera.res - north.camera.res).abs() < 1e-6 * north.camera.res,
        "{} {}",
        m.bookmarks[0].camera.res,
        north.camera.res
    );
    assert!(notes.contains("its bookmarks in a coordinate system RustGIS can't read (1: Odd)"), "{notes}");
    assert!(notes.contains("its bookmarks whose place lies outside their coordinate system's area (1: Beyond)"), "{notes}");
    let rels = &m.editing.relationships;
    assert_eq!(rels.len(), 2, "{notes}");
    let r = &rels[0];
    assert_eq!(
        (r.name.as_str(), r.origin.as_str(), r.origin_key.as_str(), r.destination.as_str(), r.destination_key.as_str()),
        // Another layer's name differs only by case: layers' names are kept apart, the relation
        // following the one renamed.
        ("Owners of parcel", "parcels", "id", "owners (2)", "pid")
    );
    assert!(notes.contains("its relations between layers that didn't come in or haven't the fields (1: To nowhere)"), "{notes}");
    // Its layer came in as two with the field: not related to either, and said.
    assert!(
        notes
            .contains("its relations to a layer that came in as several tables with the field, any of which it could mean (1: Trip names)"),
        "{notes}"
    );
    // A relation of it to itself whose fields are in two of its tables (tracks and track points):
    // not made, and said why.
    assert!(notes.contains("whose two fields are in two of the tables it came in as, neither holding both (1: Trip self)"), "{notes}");
    // Of its tables, only the tracks have `points` (routes have it too, but this file has none):
    // related to them, said to be a guess.
    assert_eq!((rels[1].name.as_str(), rels[1].origin_key.as_str()), ("Trip points", "points"));
    assert!(notes.contains("related to the one table with the field, QGIS's own not being known (1: Trip points)"), "{notes}");
    assert!(!notes.contains("not being known (2"), "{notes}");
    // Bound, the slider off: every feature shows, as QGIS opens a project.
    let events = m.layer_by_name("events").unwrap();
    assert_eq!(events.time.as_ref().map(|t| t.field.as_str()), Some("when"));
    assert!(m.time.is_none());
    assert!(events.time.as_ref().unwrap().keeps(&events.dataset).is_none());
    assert!(m.layer_by_name("parcels").unwrap().time.is_none());
    assert!(notes.contains("its time settings, by the field nope, which the layer hasn't"), "{notes}");
    assert!(notes.contains("its time settings, by the field when, none of whose values read as dates"), "{notes}");
    // Related Data selects through it.
    let id = s.map().layer_by_name("parcels").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    s.run("data.related", &json!({"name": "Owners of parcel"})).unwrap();
    assert_eq!(s.map().layer_by_name("owners (2)").unwrap().selection.len(), 1);
    // Turned on for it (as the Time Slider button does), the slider keeps its field and spans its
    // dates.
    let on = s.run("time.bind", &json!({"layer": "events"})).unwrap();
    assert_eq!(on["field"], "when", "{on}");
    assert_eq!((&on["start"], &on["end"]), (&json!("2020-03"), &json!("2021-05")), "{on}");
    // Bound to a field with no dates, it takes one that has them, as before.
    let id = s.map().layer_by_name("events").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().time = Some(rustgis_map::time::TimeBinding::new("note"));
    let on = s.run("time.bind", &json!({"layer": "events"})).unwrap();
    assert_ne!(on["field"], "note", "{on}");
    std::fs::remove_dir_all(&dir).ok();
}

/// QGIS's other sources come in as RustGIS reads them: a GPX file's tracks, a memory layer empty
/// with its fields (as QGIS opens it), a virtual layer on another layer as that layer with the
/// filters of both, vector tiles (by XYZ address and with a MapLibre style) with their style
/// noted, and database tables noted with a saved connection to log in to, made once a database
/// and never with a password. What isn't read is noted.
#[test]
fn qgis_sources_import_as_their_layers() {
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-sources-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("trip.gpx"),
        r#"<gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="47.4" lon="8.5"><name>a</name></wpt><trk><name>b</name><trkseg><trkpt lat="47.4" lon="8.5"/><trkpt lat="47.5" lon="8.6"/></trkseg></trk></gpx>"#,
    )
    .unwrap();
    let point = |kind: &str, value: i32| {
        format!(
            r#"{{"type":"Feature","properties":{{"kind":"{kind}","value":{value}}},"geometry":{{"type":"Point","coordinates":[8.5,47.4]}}}}"#
        )
    };
    let features = [point("x", 1), point("x", 30), point("y", 30)].join(",");
    std::fs::write(dir.join("pts.geojson"), format!(r#"{{"type":"FeatureCollection","features":[{features}]}}"#)).unwrap();
    let layer = |id: &str, kind: &str, provider: &str, source: &str| {
        format!(
            r#"<maplayer type="{kind}"><id>{id}</id><datasource>{source}</datasource><layername>{id}</layername><provider>{provider}</provider></maplayer>"#
        )
    };
    let layers = [
        layer("track", "vector", "gpx", "./trip.gpx?type=track"),
        layer("scratch", "vector", "memory", "memory?geometry=LineString&amp;crs=EPSG:2056&amp;field=name:string(20,0)&amp;field=at:time(0,0)"),
        layer("pts", "vector", "ogr", "./pts.geojson|subset=\"kind\" = 'x'"),
        layer("big", "vector", "virtual", "?layer_ref=pts:p&amp;query=SELECT%20*%20FROM%20p%20WHERE%20value%20%3E%2020"),
        layer("counts", "vector", "virtual", "?layer_ref=pts:p&amp;query=SELECT%20kind,%20count(*)%20FROM%20p%20GROUP%20BY%20kind"),
        layer("tiles", "vector-tile", "xyzvectortiles", "type=xyz&amp;url=https://e.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.pbf&amp;zmax=14&amp;zmin=0"),
        layer("towns", "vector", "postgres", "dbname='gis' host=db.invalid port=5432 user='me' password='secret' sslmode=disable sslrootcert='/k/ca.pem' aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=1 key='id' srid=2056 type=Point table=\"public\".\"towns\" (geom)"),
        layer("roads", "vector", "postgres", "dbname='gis' host=db.invalid port=5432 user='me' password='secret' sslmode=disable table=\"public\".\"roads\" (geom) sql=\"value\" &gt; 20"),
        layer("sites", "vector", "mssql", "dbname='gis' host=sql.invalid\\main user='me' password='secret' table=\"dbo\".\"sites\" (geom)"),
        layer("named", "vector", "postgres", "service='prod' sslrootcert='/k/x.pem' table=\"public\".\"x\" (geom)"),
        layer("bag", "vector", "memory", "GeometryCollection?crs=EPSG:4326&amp;field=a:integer"),
        layer("served", "vector", "postgres", "service='prod' host=db.invalid table=\"public\".\"y\" (geom)"),
        layer("escaped", "vector", "postgres", r"dbname='gis' host=db.invalid port=5432 user='me' password='p4ss\' table=x' sslmode=disable table=public.z"),
        layer("web mbtiles", "vector-tile", "mbtilesvectortiles", "type=mbtiles&amp;url=https://e.invalid/t.mbtiles"),
        layer("share", "vector-tile", "xyzvectortiles", "type=xyz&amp;url=file://server/share/t.pmtiles"),
        layer("gone", "vector-tile", "mbtilesvectortiles", "type=mbtiles&amp;url=.%2Fnope.mbtiles"),
        layer("look one", "vector-tile", "xyzvectortiles", "type=xyz&amp;url=https://same.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.pbf"),
        layer("look two", "vector-tile", "xyzvectortiles", "type=xyz&amp;url=https://same.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.pbf"),
        // Two layers of one name (each with its own id, as QGIS writes them) on the same tiles.
        layer("osm_1", "raster", "wms", "type=xyz&amp;url=https://twin.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.png").replace("<layername>osm_1<", "<layername>osm<"),
        layer("osm_2", "raster", "wms", "type=xyz&amp;url=https://twin.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.png").replace("<layername>osm_2<", "<layername>osm<"),
        // A memory layer with Z values and a repeated field name; virtual layers on a name
        // none of their sources has, on a layer id the project lacks, and on the latter.
        layer("zm", "vector", "memory", "PointZ?crs=EPSG:4326&amp;field=a:string&amp;field=A:integer"),
        layer("lost", "vector", "virtual", "?layer=ogr:.%2Fpts.geojson:p&amp;query=SELECT%20*%20FROM%20nosuch"),
        layer("orphan", "vector", "virtual", "?layer_ref=gone_1:g&amp;query=SELECT%20*%20FROM%20g"),
        layer("on orphan", "vector", "virtual", "?layer_ref=orphan:o&amp;query=SELECT%20*%20FROM%20o"),
        // On a virtual layer on a memory layer: not a ring, not too deep.
        layer("on mem", "vector", "virtual", "?layer_ref=scratch:s&amp;query=SELECT%20*%20FROM%20s"),
        layer("on on mem", "vector", "virtual", "?layer_ref=on mem:o&amp;query=SELECT%20*%20FROM%20o"),
        // A project layer of a GeoPackage named without a layer, and a virtual layer on it.
        layer("whole gpkg", "vector", "ogr", "./sample.gpkg"),
        layer("on whole gpkg", "vector", "virtual", "?layer_ref=whole gpkg:w&amp;query=SELECT%20*%20FROM%20w"),
        layer("ring a", "vector", "virtual", "?layer_ref=ring b:b&amp;query=SELECT%20*%20FROM%20b"),
        layer("deep 0", "vector", "virtual", "?layer_ref=deep 1:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 1", "vector", "virtual", "?layer_ref=deep 2:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 2", "vector", "virtual", "?layer_ref=deep 3:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 3", "vector", "virtual", "?layer_ref=deep 4:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 4", "vector", "virtual", "?layer_ref=deep 5:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 5", "vector", "virtual", "?layer_ref=deep 6:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 6", "vector", "virtual", "?layer_ref=deep 7:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 7", "vector", "virtual", "?layer_ref=deep 8:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 8", "vector", "virtual", "?layer_ref=deep 9:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 9", "vector", "virtual", "?layer_ref=deep 10:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 10", "vector", "virtual", "?layer_ref=deep 11:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("deep 11", "vector", "virtual", "?layer_ref=pts:p&amp;query=SELECT%20*%20FROM%20p"),
        layer("ring b", "vector", "virtual", "?layer_ref=ring a:a&amp;query=SELECT%20*%20FROM%20a"),
        // A raster PMTiles archive: read as an archive, not as a tile address.
        layer("raster archive", "raster", "wms", "type=xyz&amp;url=.%2Fnone.pmtiles"),
        // A network share's archive, by its Windows path.
        layer("unc share", "vector-tile", "mbtilesvectortiles", "type=mbtiles&amp;url=%5C%5Cserver%5Cshare%5Ct.mbtiles"),
        // Paths Windows reads as a share too, with a slash and a backslash, and a drive's
        // working folder, which names no one file.
        layer("mixed share", "raster", "wms", "type=xyz&amp;url=%2F%5Cserver%5Cshare%5Cx.pmtiles"),
        layer("mixed share 2", "raster", "wms", "type=xyz&amp;url=%5C%2Fserver%2Fshare%2Fx.pmtiles"),
        layer("drive folder", "raster", "wms", "type=xyz&amp;url=C:x.pmtiles"),
        // Two tile layers on the same tiles, of the name of a file layer added before them.
        layer("dup_1", "raster", "wms", "type=xyz&amp;url=https://dup.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.png").replace("<layername>dup_1<", "<layername>dup<"),
        layer("dup_2", "raster", "wms", "type=xyz&amp;url=https://dup.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.png").replace("<layername>dup_2<", "<layername>dup<"),
        layer("dup_3", "vector", "gpx", "./trip.gpx?type=track").replace("<layername>dup_3<", "<layername>dup<"),
    ]
    .concat();
    let qgs = format!(r#"<qgis version="4.2.3"><projectlayers>{layers}</projectlayers></qgis>"#);
    let mut s = world();
    // A tile layer of the user's own on the twin tiles stays: the import makes a map of its own.
    s.run("map.addTiles", &json!({"url": "https://twin.invalid/{z}/{x}/{y}.png", "name": "mine", "overlay": true})).unwrap();
    let mine = s.project.active_map;
    let before = s.connections.connections.len();
    let out = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    let m = s.map();
    // The GPX file's tracks alone.
    let track = m.layer_by_name("track").unwrap();
    assert_eq!((track.dataset.geometry_type, track.dataset.features.len()), (rustgis_data::GeometryType::Polyline, 1), "{notes}");
    assert!(m.layers.iter().all(|l| !l.name.contains("waypoints")), "{notes}");
    // Empty, with its fields; the one of a kind RustGIS hasn't as text.
    let scratch = m.layer_by_name("scratch").unwrap();
    let fields: Vec<(&str, rustgis_data::FieldType)> = scratch.dataset.fields.iter().map(|f| (f.name.as_str(), f.ty)).collect();
    assert_eq!(fields, [("name", rustgis_data::FieldType::Text), ("at", rustgis_data::FieldType::Text)]);
    assert!(scratch.dataset.features.is_empty() && scratch.dataset.geometry_type == rustgis_data::GeometryType::Polyline);
    assert!(notes.contains("its fields of kinds RustGIS hasn't, as text (1: at (time))"), "{notes}");
    assert!(scratch.dataset.crs.is_some(), "{notes}");
    // The virtual layer: its base layer's file with both filters, one feature of three.
    let big = m.layer_by_name("big").unwrap();
    let keeps = |l: &rustgis_map::Layer| {
        let q = rustgis_data::query::parse(l.definition_query.as_deref().unwrap(), &l.dataset).unwrap();
        (0..l.dataset.features.len()).filter(|&i| rustgis_data::query::eval(&q, &l.dataset, i)).count()
    };
    assert_eq!(keeps(big), 1, "{:?}", big.definition_query);
    assert!(notes.contains("the virtual layer `SELECT kind, count(*) FROM p GROUP BY kind`"), "{notes}");
    assert!(m.layer_by_name("counts").is_none());
    // Vector tiles, their style noted.
    assert!(m.tiles.iter().any(|t| t.name == "tiles"), "{notes}");
    assert!(notes.contains("its vector tile style: drawn in RustGIS's colours"), "{notes}");
    // One saved connection a database (two tables of one PostGIS database), none for a service
    // name; no password kept.
    assert_eq!(s.connections.connections.len(), before + 2, "{notes}");
    let pg = s.connections.connections.iter().find(|c| c.kind == "postgres").unwrap();
    assert_eq!(pg.address, "postgres:host=db.invalid port=5432 dbname=gis user=me sslmode=disable");
    let sql = s.connections.connections.iter().find(|c| c.kind == "sqlserver").unwrap();
    assert_eq!(sql.address, "mssql://me@sql.invalid/gis?instance=main");
    assert!(!format!("{:?}", s.connections.connections).contains("secret"));
    assert!(!notes.contains("secret") && !notes.contains("p4ss"), "{notes}");
    assert!(notes.contains(&format!("log in to the saved connection '{}' (to db.invalid, sslmode disable;", pg.name)), "{notes}");
    for (table, c) in
        [("PostGIS table public.towns", &pg.name), ("PostGIS table public.roads", &pg.name), ("SQL Server table dbo.sites", &sql.name)]
    {
        assert!(notes.contains(&format!("the {table}: log in to the saved connection '{c}'")), "{table}: {notes}");
    }
    assert!(notes.contains("the PostGIS table public.x (service=prod): connect to the database to add it"), "{notes}");
    assert!(notes.contains("the PostGIS table public.y (service=prod host=db.invalid): connect to the database to add it"), "{notes}");
    assert!(notes.contains("the PostGIS table public.z: log in to the saved connection"), "{notes}");
    assert!(notes.contains("the tile archive at a web address"), "{notes}");
    assert!(notes.contains("the saved connection leaves out these settings of the project's: sslrootcert, and 1 more"), "{notes}");
    // A table's filter (`sql=`) is named among them, not its text.
    assert!(
        notes.contains("the PostGIS table public.roads: log in to the saved connection")
            && notes.contains("settings of the project's: sql"),
        "{notes}"
    );
    assert!(!notes.contains("value\" > 20") && !notes.contains("\"value\" &gt;"), "{notes}");
    // No saved connection: the connection text's left-out settings are named too.
    assert!(
        notes.contains(
            "(service=prod): connect to the database to add it; the connection text leaves out these settings of the project's: sslrootcert"
        ),
        "{notes}"
    );
    assert!(notes.contains("none.pmtiles: no file there"), "{notes}");
    assert!(m.tiles.iter().all(|t| t.name != "raster archive"), "{notes}");
    assert!(!notes.contains("/k/ca.pem"), "{notes}");
    assert!(notes.contains("its geometry (geometrycollection), of a kind RustGIS hasn't: a table without geometry"), "{notes}");
    assert!(notes.contains("the tile archive on a network share"), "{notes}");
    assert!(notes.contains("nope.mbtiles: no file there"), "{notes}");
    // Two layers on the same tiles: the one on top takes the other's place, said; the other
    // isn't listed as added.
    let said = |layer: &str, text: &str| {
        out["notes"].as_array().unwrap().iter().any(|n| n["layer"] == layer && n["text"].as_str().unwrap().contains(text))
    };
    assert!(said("unc share", "the tile archive on a network share"), "{notes}");
    assert!(said("mixed share", "the tile archive on a network share"), "{notes}");
    assert!(said("mixed share 2", "the tile archive on a network share"), "{notes}");
    assert!(!notes.contains("x.pmtiles: no file there"), "a share isn't looked for: {notes}");
    assert!(said("drive folder", "the file C:x.pmtiles, relative to a drive's working directory"), "{notes}");
    assert!(s.project.maps[mine].tiles.iter().any(|t| t.name == "mine"), "{notes}");
    assert!(said("zm", "its geometry's Z and M values: RustGIS keeps x and y"), "{notes}");
    assert!(said("zm", "its fields of a name an earlier field has (1)"), "{notes}");
    assert!(said("lost", "the layer `nosuch` it selects from isn't in the project"), "{notes}");
    assert!(said("orphan", "the layer with id `gone_1` it selects from isn't in the project"), "{notes}");
    assert!(said("on orphan", "the layer with id `gone_1` it selects from isn't in the project"), "{notes}");
    assert!(said("ring a", "the virtual layers it selects from select from each other"), "{notes}");
    assert!(said("on on mem", "on a layer RustGIS doesn't read as a file's layer"), "{notes}");
    assert!(said("on whole gpkg", "its source names no layer of sample.gpkg, a file that holds several"), "{notes}");
    // A chain deeper than RustGIS follows (each pass resolves one link, as they come after the
    // layers they select from): those near the file come in, the farthest are said.
    assert!(m.layer_by_name("deep 11").is_some(), "{notes}");
    assert!(said("deep 0", "or go deeper than the 8 RustGIS follows"), "{notes}");
    assert!(said("look two", "the layer: the same tiles as look one, which takes its place"), "{notes}");
    assert!(said("osm", "the layer: the same tiles as osm, which takes its place"), "{notes}");
    let listed: Vec<&str> = out["layers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(listed.contains(&"look one") && !listed.contains(&"look two"), "{listed:?}");
    assert_eq!(listed.iter().filter(|n| **n == "osm").count(), 1, "{listed:?}");
    // The file layer named as the replaced tile layer stays listed: the tile layer on top and it.
    assert_eq!(listed.iter().filter(|n| **n == "dup").count(), 2, "{listed:?}");
    assert!(s.map().layer_by_name("dup").is_some(), "{notes}");
    assert_eq!(s.map().tiles.iter().filter(|t| t.name == "osm").count(), 1);
    assert!(m.tiles.iter().all(|t| t.name != "web mbtiles" && t.name != "share"), "{notes}");
    // Imported again: the saved connections are used, none made twice.
    let pg_name = pg.name.clone();
    let mut again = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
    assert_eq!(s.connections.connections.len(), before + 2);
    assert!(serde_json::to_string(&again["notes"].take()).unwrap().contains(&format!("log in to the saved connection '{pg_name}'")));
    std::fs::remove_dir_all(&dir).ok();
}

/// Sources that carry over whole give no notes: a GPX file's tracks, a memory layer of kinds
/// RustGIS has, and a virtual layer that filters a file's layer.
#[test]
fn qgis_sources_that_carry_over_whole_are_not_noted() {
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-clean-sources-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("trip.gpx"),
        r#"<gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1"><trk><name>b</name><trkseg><trkpt lat="47.4" lon="8.5"/><trkpt lat="47.5" lon="8.6"/></trkseg></trk></gpx>"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("pts.geojson"),
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"value":30},"geometry":{"type":"Point","coordinates":[8.5,47.4]}},{"type":"Feature","properties":{"value":10},"geometry":{"type":"Point","coordinates":[8.6,47.4]}}]}"#,
    )
    .unwrap();
    let layer = |id: &str, provider: &str, source: &str| {
        format!(
            r#"<maplayer type="vector"><id>{id}</id><datasource>{source}</datasource><layername>{id}</layername><provider>{provider}</provider></maplayer>"#
        )
    };
    let layers = [
        layer("track", "gpx", "./trip.gpx?type=track"),
        layer(
            "scratch",
            "memory",
            "memory?geometry=Point&amp;crs=EPSG:4326&amp;field=name:string(20,0)&amp;field=n:integer(10,0)&amp;field=d:date",
        ),
        layer("big", "virtual", "?layer=ogr:.%2Fpts.geojson:p&amp;query=SELECT%20*%20FROM%20p%20WHERE%20p.value%20%3E%2020"),
    ]
    .concat();
    let qgs = format!(r#"<qgis version="4.2.3"><projectlayers>{layers}</projectlayers></qgis>"#);
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
    assert_eq!(out["notes"], json!([]), "{}", out["notes"]);
    assert_eq!(out["layers"].as_array().map(Vec::len), Some(3), "{out}");
    // The filter, its field written with the table, keeps one feature of the two.
    let big = s.map().layer_by_name("big").unwrap();
    let q = rustgis_data::query::parse(big.definition_query.as_deref().unwrap(), &big.dataset).unwrap();
    let kept: Vec<usize> = (0..big.dataset.features.len()).filter(|&i| rustgis_data::query::eval(&q, &big.dataset, i)).collect();
    assert_eq!(kept.len(), 1, "{:?}", big.definition_query);
    std::fs::remove_dir_all(&dir).ok();
}

/// An import makes at most 16 saved connections, and none whose address it would have to guess
/// at (a quoted value, a Windows user), each table still noted.
#[test]
fn qgis_database_connections_are_bounded_and_never_guessed() {
    let layer = |i: usize, provider: &str, source: &str| {
        format!(
            r#"<maplayer type="vector"><id>l{i}</id><datasource>{source}</datasource><layername>l{i}</layername><provider>{provider}</provider></maplayer>"#
        )
    };
    // First those no address is made for, then more databases than an import makes connections for.
    let mut layers = vec![
        layer(20, "postgres", r#"dbname='my gis' host=db.invalid table="public"."t" (geom)"#),
        layer(21, "mssql", r#"dbname='gis' host=sql.invalid user='CORP\\me' table="dbo"."t" (geom)"#),
        layer(22, "mssql", r#"dbname='gis' host=,1433 table="dbo"."t" (geom)"#),
        layer(23, "postgres", r#"dbname='gis' host=db.invalid user='a\\b' table="public"."t" (geom)"#),
    ];
    layers
        .extend((0..20).map(|i| layer(i, "postgres", &format!(r#"dbname='gis' host=db{i}.invalid user='me' table="public"."t" (geom)"#))));
    let qgs = format!(r#"<qgis version="4.2.3"><projectlayers>{}</projectlayers></qgis>"#, layers.concat());
    let mut s = world();
    let before = s.connections.connections.len();
    let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    assert_eq!(s.connections.connections.len(), before + 16, "{notes}");
    assert_eq!(notes.matches("log in to the saved connection").count(), 16, "{notes}");
    assert_eq!(notes.matches("connect to the database to add it").count(), 8, "{notes}");
    // Those past the limit say why no connection was saved; those not guessed at don't.
    assert_eq!(notes.matches("(no connection could be saved: an import makes at most 16)").count(), 4, "{notes}");
    let addresses: Vec<&str> = s.connections.connections.iter().map(|c| c.address.as_str()).collect();
    assert!(!addresses.iter().any(|a| ["my gis", "CORP", "a\\b", "host=,"].iter().any(|t| a.contains(t))), "{addresses:?}");
}

/// A vector tile layer with a MapLibre style keeps its own tiles, its style noted (without the
/// style's address, which may carry a key).
#[test]
fn qgis_vector_tiles_with_a_style_keep_their_tiles() {
    let qgs = r#"<qgis version="4.2.3"><projectlayers><maplayer type="vector-tile"><id>t</id><datasource>styleUrl=https://e.invalid/style.json&amp;type=xyz&amp;url=https://e.invalid/%7Bz%7D/%7Bx%7D/%7By%7D.pbf</datasource><layername>styled</layername><provider>xyzvectortiles</provider></maplayer></projectlayers></qgis>"#;
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    let t = s.map().tiles.iter().find(|t| t.name == "styled").unwrap_or_else(|| panic!("{notes}"));
    assert!(format!("{t:?}").contains("https://e.invalid/{z}/{x}/{y}.pbf"), "{t:?}");
    assert!(notes.contains("its vector tile style, and the MapLibre style QGIS made it from: drawn in RustGIS's colours"), "{notes}");
    assert!(!notes.contains("style.json"), "{notes}");
}

/// A bookmark the map's projection doesn't reach isn't saved with another place's view, and a
/// name past a bookmark's longest is cut, both noted.
#[test]
fn qgis_bookmarks_the_map_cannot_show_or_name_are_noted() {
    let long = "N".repeat(130);
    // A name that fits, twice: the second is shortened to make room for its number.
    let fits = "M".repeat(119);
    let qgs = format!(
        r#"<qgis version="4.2.3"><projectCrs><spatialrefsys><authid>EPSG:32631</authid></spatialrefsys></projectCrs><Bookmarks>
      <Bookmark extent="Polygon ((2.2 48.8, 2.5 48.8, 2.5 48.9, 2.2 48.9, 2.2 48.8))" name="{fits}"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((2.2 48.8, 2.5 48.8, 2.5 48.9, 2.2 48.9, 2.2 48.8))" name="{fits}"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((2.2 48.8, 2.5 48.8, 2.5 48.9, 2.2 48.9, 2.2 48.8))" name="Paris"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((-74.1 40.6, -73.8 40.6, -73.8 40.9, -74.1 40.9, -74.1 40.6))" name="New York"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((2.2 48.8, 2.5 48.8, 2.5 48.9, 2.2 48.9, 2.2 48.8))" name="{long}"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((440000 5400000, 460000 5400000, 460000 5420000, 440000 5420000, 440000 5400000))" name="In the project's"/>
    </Bookmarks></qgis>"#
    );
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    let names: Vec<usize> = s.map().bookmarks.iter().map(|b| b.name.chars().count()).collect();
    assert_eq!(names, [119, 120, 5, 120, 16], "{notes}");
    assert!(s.map().bookmarks[1].name.ends_with("M 2"));
    assert!(notes.contains("its bookmarks whose place the map's projection doesn't reach (1: New York)"), "{notes}");
    assert!(notes.contains("bookmark names cut to 120 characters (2)"), "{notes}");
    // One read in the project's coordinate system, said.
    assert!(notes.contains("its bookmarks with no coordinate system of their own, read in the project's (1: In the project's)"), "{notes}");
    // On a Web Mercator map, one reaching past its 85° is fitted to the part it shows, and said.
    let polar = r#"<qgis version="4.2.3"><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs><Bookmarks>
      <Bookmark extent="Polygon ((10 80, 20 80, 20 89, 10 89, 10 80))" name="Polar"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((10 70, 20 70, 20 80, 10 80, 10 70))" name="Arctic"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
      <Bookmark extent="Polygon ((10 86, 20 86, 20 89, 10 89, 10 86))" name="Pole"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>
    </Bookmarks></qgis>"#;
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": polar})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    assert_eq!(s.map().bookmarks.len(), 2, "{notes}");
    // One wholly past them shows nothing: not added, and said.
    assert!(notes.contains("its bookmarks whose place the map's projection doesn't reach (1: Pole)"), "{notes}");
    assert!(
        notes.contains("its bookmarks reaching past the 85° a Web Mercator map shows, fitted to the part it does (1: Polar)"),
        "{notes}"
    );
}

/// A QGIS style's time settings bind a streamed layer on its date field, though its rows aren't
/// read until it is drawn; a field it hasn't is still refused, and noted.
#[test]
fn qgis_time_settings_bind_a_streamed_layer() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut ds = Dataset::new("dated", GeometryType::Point, vec![Field::new("when", FieldType::Text)]);
    for (i, d) in ["2020-01-01", "2021-06-01"].iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(8.0 + i as f64, 47.0))), vec![V::Text((*d).into())]);
    }
    let path = std::env::temp_dir().join(format!("rustgis-engine-{}-dated.fgb", std::process::id()));
    rustgis_data::io::write_path(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true})).unwrap();
    assert!(s.map().layers[0].is_streamed() && s.map().layers[0].dataset.features.is_empty());
    let qml = |field: &str| {
        format!(r#"<qgis version="4.2.3"><temporal enabled="1" mode="1" startField="{field}" accumulate="0" limitMode="0"/></qgis>"#)
    };
    let out = s.run("style.importQgis", &json!({"layer": "dated", "text": qml("when")})).unwrap();
    assert_eq!(s.map().layers[0].time.as_ref().map(|t| t.field.as_str()), Some("when"), "{out}");
    // Its dates aren't read yet: said.
    assert!(out.to_string().contains("bound before its features are read"), "{out}");
    s.map_mut().layers[0].time = None;
    let out = s.run("style.importQgis", &json!({"layer": "dated", "text": qml("nope")})).unwrap();
    assert!(s.map().layers[0].time.is_none());
    assert!(out.to_string().contains("its time settings, by the field nope, which the layer hasn't"), "{out}");
    let _ = std::fs::remove_file(path);
}

/// Bookmarks in more coordinate systems than an import reads: those past the first 100 systems
/// are left out, and noted.
#[test]
fn qgis_bookmarks_in_too_many_coordinate_systems_are_noted() {
    let mark = |i: u32, code: u32| {
        format!(
            r#"<Bookmark extent="Polygon ((500000 0, 500100 0, 500100 100, 500000 100, 500000 0))" name="B{i}"><spatialrefsys><authid>EPSG:{code}</authid></spatialrefsys></Bookmark>"#
        )
    };
    // 101 UTM zones, north and south.
    let codes = (32601..=32660).chain(32701..=32741);
    let marks: String = codes.enumerate().map(|(i, c)| mark(i as u32, c)).collect();
    let qgs = format!(r#"<qgis version="4.2.3"><Bookmarks>{marks}</Bookmarks></qgis>"#);
    let mut s = world();
    let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    assert!(notes.contains("its bookmarks in coordinate systems past the first 100 (1: B100)"), "{notes}");
    assert!(!s.map().bookmarks.iter().any(|b| b.name == "B100"));
}

/// Many bookmarks of one name come in numbered, quickly (each name's next number remembered).
#[test]
fn many_qgis_bookmarks_of_one_name_come_in_numbered() {
    let mark = r#"<Bookmark extent="Polygon ((8.4 47.3, 8.6 47.3, 8.6 47.45, 8.4 47.45, 8.4 47.3))" name="Here"><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></Bookmark>"#;
    let qgs = format!(r#"<qgis version="4.2.3"><Bookmarks>{}</Bookmarks></qgis>"#, mark.repeat(5000));
    let mut s = world();
    let started = std::time::Instant::now();
    s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    let m = s.map();
    assert_eq!(m.bookmarks.len(), 5000);
    assert_eq!(
        (m.bookmarks[0].name.as_str(), m.bookmarks[1].name.as_str(), m.bookmarks[4999].name.as_str()),
        ("Here", "Here 2", "Here 5000")
    );
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

/// A picture whose aspect is locked keeps it on the map, as QGIS fits it on its canvas: in a
/// project in degrees (drawn as plate carrée) its box in degrees, in a Web Mercator one its box in
/// Mercator metres, has the picture's 2:1 aspect, the layer being in degrees either way.
#[test]
fn qgis_annotation_pictures_keep_their_aspect_on_the_map() {
    let mut s = world();
    let png =
        std::fs::read(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data/picture.png")).unwrap();
    let b64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png);
    let mercator = |c: rustgis_geom::Coord| {
        (c.x.to_radians() * 6_378_137.0, (std::f64::consts::FRAC_PI_4 + c.y.to_radians() / 2.0).tan().ln() * 6_378_137.0)
    };
    for (project, on_map) in [("EPSG:4326", false), ("EPSG:3857", true)] {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>{project}</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>P</layername><srs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></srs><items><item type="picture" path="base64:{b64}" lockAspect="1" xMin="8" yMin="60" xMax="9" yMax="61"/></items></maplayer></projectlayers></qgis>"#
        );
        let r = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
        let l = s.map().layer_by_name("P").unwrap();
        let ds = &l.dataset;
        let pic = (0..ds.features.len()).find(|r| rustgis_map::graphics::kind(ds, *r) == "picture").unwrap_or_else(|| panic!("{r}"));
        let e = ds.features[pic].geometry.as_ref().unwrap().extent();
        let (w, h) = if on_map {
            let (a, b) = (mercator(rustgis_geom::Coord::new(e.min_x, e.min_y)), mercator(rustgis_geom::Coord::new(e.max_x, e.max_y)));
            (b.0 - a.0, b.1 - a.1)
        } else {
            (e.max_x - e.min_x, e.max_y - e.min_y)
        };
        assert!((w / h - 2.0).abs() < 0.01, "{project}: {w} × {h}");
        assert!(!r["notes"].to_string().contains("whose aspect is locked"), "{r}");
    }
    // A project in an ESRI code (Mollweide) the map takes: fitted on it, nothing noted.
    let qgs = format!(
        r#"<qgis><projectCrs><spatialrefsys><authid>ESRI:54009</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>M</layername><srs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></srs><items><item type="picture" path="base64:{b64}" lockAspect="1" xMin="8" yMin="60" xMax="9" yMax="61"/></items></maplayer></projectlayers></qgis>"#
    );
    let r = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
    assert!(!r["notes"].to_string().contains("whose aspect is locked"), "{r}");
    assert!(
        s.map()
            .layer_by_name("M")
            .is_some_and(|l| (0..l.dataset.features.len()).any(|r| rustgis_map::graphics::kind(&l.dataset, r) == "picture")),
        "{r}"
    );
}

/// A QGIS diagram reaches the layer through `style.importQgis`; categories on fields the layer
/// hasn't are left out, and a diagram left with none removed, each noted with the fields. Undo
/// takes it back.
#[test]
fn qgis_diagrams_import_on_the_fields_the_layer_has() {
    let mut s = world();
    let qml = |attrs: &str| {
        format!(
            r##"<qgis version="3.40.0"><SingleCategoryDiagramRenderer diagramType="Pie"><DiagramCategory enabled="1" direction="0" width="10" sizeType="MM">{attrs}</DiagramCategory></SingleCategoryDiagramRenderer></qgis>"##
        )
    };
    let notes =
        |r: &serde_json::Value| r["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let both = r##"<attribute field="&quot;POP_EST&quot;" color="#ff0000"/><attribute field="gdp_md" color="#0000ff"/>"##;
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml(both)})).unwrap();
    assert!(notes(&r).is_empty(), "{:?}", notes(&r));
    let fields = |s: &Session| {
        s.map()
            .layer_by_name("Countries")
            .unwrap()
            .diagram
            .as_ref()
            .map(|d| d.categories.iter().map(|c| c.field.clone()).collect::<Vec<_>>())
    };
    assert_eq!(fields(&s), Some(vec!["POP_EST".to_string(), "gdp_md".to_string()]));
    // One undo step takes it back.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(fields(&s), None);
    // A category on a field the layer hasn't is left out.
    let r = s
        .run(
            "style.importQgis",
            &json!({"layer": "Countries", "text": qml(&format!(r##"{both}<attribute field="nosuch" color="#00ff00"/>"##))}),
        )
        .unwrap();
    assert!(notes(&r).iter().any(|n| n == "its diagram categories on fields the layer hasn't (nosuch)"), "{:?}", notes(&r));
    assert_eq!(fields(&s), Some(vec!["POP_EST".to_string(), "gdp_md".to_string()]));
    // None left: no diagram, noted.
    let r =
        s.run("style.importQgis", &json!({"layer": "Countries", "text": qml(r##"<attribute field="nosuch" color="#00ff00"/>"##)})).unwrap();
    assert!(notes(&r).iter().any(|n| n == "its diagrams, whose fields the layer hasn't (nosuch)"), "{:?}", notes(&r));
    assert_eq!(fields(&s), None);
    // Sized between two values, a pie losing a category is sized by the rest: noted. One of a
    // fixed size says nothing of its size.
    let scaled = |attrs: &str| {
        format!(
            r##"<qgis version="3.40.0"><LinearlyInterpolatedDiagramRenderer diagramType="Pie" lowerValue="0" upperValue="1000" lowerWidth="0" upperWidth="20" classificationAttributeExpression="&quot;pop_est&quot; + &quot;nosuch&quot;"><DiagramCategory enabled="1" direction="0">{attrs}</DiagramCategory></LinearlyInterpolatedDiagramRenderer></qgis>"##
        )
    };
    let sized = "its diagrams sized by the sum of the categories left, without those on fields the layer hasn't";
    let pair = r##"<attribute field="pop_est" color="#ff0000"/><attribute field="nosuch" color="#00ff00"/>"##;
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": scaled(pair)})).unwrap();
    assert!(notes(&r).iter().any(|n| n == sized), "{:?}", notes(&r));
    assert!(!notes(&r).iter().any(|n| n.contains("not by")), "the sum QGIS sizes by is the categories': {:?}", notes(&r));
    // A missing category excluded by QGIS's classification does not change the sizing sum.
    let matching = scaled(pair).replace("&quot;pop_est&quot; + &quot;nosuch&quot;", "&quot;pop_est&quot;");
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": matching})).unwrap();
    assert!(notes(&r).iter().any(|n| n.contains("fields the layer hasn't (nosuch)")), "{:?}", notes(&r));
    assert!(!notes(&r).iter().any(|n| n.contains("not by") || n == sized), "the retained sum matches QGIS: {:?}", notes(&r));
    let r = s.run("style.importQgis", &json!({"layer": "Countries", "text": qml(pair)})).unwrap();
    assert!(!notes(&r).iter().any(|n| n == sized), "{:?}", notes(&r));
    let r = s
        .run("style.importQgis", &json!({"layer": "Countries", "text": scaled(r##"<attribute field="pop_est" color="#ff0000"/>"##)}))
        .unwrap();
    assert!(!notes(&r).iter().any(|n| n == sized), "nothing dropped: {:?}", notes(&r));
    // A graphics layer takes none: noted as left out.
    s.run("graphics.newLayer", &json!({"name": "Sketch"})).unwrap();
    let r = s.run("style.importQgis", &json!({"layer": "Sketch", "text": qml(both)})).unwrap();
    assert!(notes(&r).iter().any(|n| n == "its diagrams (a graphics layer draws none)"), "{:?}", notes(&r));
    assert!(s.map().layer_by_name("Sketch").unwrap().diagram.is_none());
}

#[test]
fn qgis_import_reports_reach_session_notices_without_clean_import_noise() {
    let mut s = world();
    for field in ["pop_est", "missing_category"] {
        let mark = s.notice_mark();
        let qml = format!(
            r##"<qgis><SingleCategoryDiagramRenderer diagramType="Pie"><DiagramCategory enabled="1" width="2" sizeType="MM"><attribute field="{field}" color="#ff0000"/></DiagramCategory></SingleCategoryDiagramRenderer></qgis>"##
        );
        let result = s.run("style.importQgis", &json!({"layer":"Countries", "text":qml})).unwrap();
        let notes = result["notes"].as_array().unwrap();
        let said = s.notices_since(mark);
        assert_eq!(said.len(), notes.len());
        for note in notes {
            assert!(said.iter().any(|n| n.text.contains(note["text"].as_str().unwrap()) && n.text.contains("count 1")));
        }
        assert_eq!(said.is_empty(), field == "pop_est");
    }
    // Project imports use the same delivery path, including notes for a layer left out.
    for layers in [
        "",
        r#"<maplayer type="vector"><id>x</id><layername>Unsupported</layername><provider>not-a-provider</provider><datasource>x</datasource></maplayer>"#,
    ] {
        let mark = s.notice_mark();
        let result = s.run("project.importQgis", &json!({"text":format!("<qgis><projectlayers>{layers}</projectlayers></qgis>")})).unwrap();
        let said = s.notices_since(mark);
        for note in result["notes"].as_array().unwrap() {
            assert!(said.iter().any(|n| n.text.contains(note["text"].as_str().unwrap()) && n.text.contains("count 1")));
        }
        assert_eq!(said.is_empty(), layers.is_empty());
    }
}

#[test]
fn qgis_import_notices_group_layers_and_bound_the_sample_without_dropping_returned_notes() {
    let mut s = world();
    let layers = (0..10).map(|i| format!(r#"<maplayer type="vector"><id>{i}</id><layername>Unsupported{i}</layername><provider>not-a-provider</provider><datasource>x</datasource></maplayer>"#)).collect::<String>();
    let mark = s.notice_mark();
    let result = s.run("project.importQgis", &json!({"text":format!("<qgis><projectlayers>{layers}</projectlayers></qgis>")})).unwrap();
    let notes = result["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 10, "the returned report remains complete");
    assert!(notes.iter().all(|note| note["kind"] == "skipped"));
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.starts_with("QGIS import")).collect();
    assert_eq!(said.len(), 1, "one omission notice across all layers");
    assert!(said[0].text.contains("10 omissions") && said[0].text.contains("affected layers: 10"));
    assert!(
        said[0].text.contains(notes[0]["layer"].as_str().unwrap()) && said[0].text.contains("2 additional notes not listed here"),
        "{}",
        said[0].text
    );
    assert!(!said[0].text.contains(notes[9]["layer"].as_str().unwrap()));
    assert!(said[0].text.len() < 4096);
}

#[test]
fn qgis_import_codes_only_the_notes_that_lose_data() {
    use rustgis_data::loss::LossCode;
    let mut s = world();
    let layer = |name: &str, provider: &str, source: &str| {
        format!(
            r#"<maplayer type="vector"><id>{name}</id><layername>{name}</layername><provider>{provider}</provider><datasource>{source}</datasource></maplayer>"#
        )
    };
    let layers = [
        layer("Unsupported", "not-a-provider", "x"),
        r#"<maplayer type="vector"><id>Unnamed</id><layername>Unnamed</layername><datasource>x</datasource></maplayer>"#.to_string(),
        layer("Heights", "memory", "PointZ?crs=EPSG:4326&amp;field=a:string"),
        layer("Arcs", "memory", "CompoundCurve?crs=EPSG:4326&amp;field=a:string"),
    ]
    .concat();
    let text = format!(
        r#"<qgis><projectlayers>{layers}</projectlayers><Layouts><Layout name="page"><LayoutItem type="65642" position="1,1,mm" size="5,5,mm"/></Layout></Layouts></qgis>"#
    );
    let mark = s.notice_mark();
    let result = s.run("project.importQgis", &json!({"text": text})).unwrap();
    let notes = result["notes"].as_array().unwrap();
    let json_loss = |layer: &str, text: &str| {
        notes.iter().find(|n| n["layer"] == layer && n["text"].as_str().unwrap().contains(text)).map(|n| n["loss"].as_str())
    };
    assert_eq!(json_loss("Unsupported", "RustGIS doesn't read"), Some(Some("dropped.feature")));
    assert_eq!(json_loss("Unnamed", "RustGIS doesn't read"), Some(Some("dropped.feature")), "a vector layer naming no provider");
    // A memory layer opens empty, so its Z values and curves held no data: plain.
    assert_eq!(json_loss("Heights", "Z and M"), Some(None));
    assert_eq!(json_loss("Arcs", "curves read as lines"), Some(None));
    assert_eq!(json_loss("", "legends whose map isn't on their page"), Some(None), "a layout is drawing, not data: no code");
    let said = s.notices_since(mark);
    let with = |code| said.iter().filter(|n| n.loss() == Some(code)).collect::<Vec<_>>();
    assert!(with(LossCode::DroppedFeature)[0].text.contains("Unsupported"), "{said:?}");
    assert!(with(LossCode::DroppedZm).is_empty() && with(LossCode::ApproximatedCurve).is_empty(), "{said:?}");
    let layouts: Vec<_> = said.iter().filter(|n| n.text.contains("print layouts")).collect();
    assert_eq!(layouts.len(), 1);
    assert_eq!(layouts[0].loss(), None);
    assert!(said.iter().filter(|n| n.loss().is_some()).all(|n| !n.text.contains("print layouts")), "no coded notice holds a plain note");
}

/// A QGIS categorized renderer by an expression classes by it where the expression reads on the
/// layer; where it doesn't, every feature draws with the first category's symbol, noted, as before.
#[test]
fn qgis_categories_by_an_expression_class_by_it_where_it_reads() {
    let mut s = world();
    let qml = |attr: &str, cats: &str| {
        format!(
            r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="{attr}"><categories>{cats}</categories><symbols>
            <symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"><prop k="color" v="255,0,0,255"/></layer></symbol>
            <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,0,255,255"/></layer></symbol>
            </symbols></renderer-v2></qgis>"#
        )
    };
    let notes =
        |r: &serde_json::Value| r["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    let cats = r#"<category value="Big" symbol="0" label="Over 5 M"/><category value="" symbol="1" label="Others"/>"#;
    let big = "CASE WHEN &quot;pop_max&quot; &gt; 5000000 THEN 'Big' END";
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(big, cats)})).unwrap();
    let said = notes(&r);
    assert!(!said.iter().any(|n| n.contains("expression")), "{said:?}");
    let l = s.map().layer_by_name("Cities").unwrap();
    assert_eq!(l.renderer.expression(), Some("CASE WHEN \"pop_max\" > 5000000 THEN 'Big' END"));
    let c = l.renderer.classer(&l.dataset, None);
    let pop = l.dataset.field_index("pop_max").unwrap();
    for row in 0..l.dataset.features.len() {
        let over = l.dataset.value(row, pop).as_f64().is_some_and(|v| v > 5_000_000.0);
        assert_eq!(l.renderer.unique_class(&l.dataset, row, &c).is_some(), over, "row {row}");
    }
    // Naming a field the layer hasn't: the first category's symbol for every feature, noted
    // with the expression as QGIS wrote it.
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("upper(&quot;nosuch&quot;)", cats)})).unwrap();
    let said = notes(&r);
    assert!(
        said.iter()
            .any(|n| n.contains("upper(\"nosuch\")") && n.contains("doesn't fit the layer") && n.contains("first category's symbol")),
        "{said:?}"
    );
    let fill = |s: &Session| match &s.map().layer_by_name("Cities").unwrap().renderer {
        rustgis_map::Renderer::Single(sym) => sym.fill.0,
        other => panic!("{other:?}"),
    };
    assert_eq!(fill(&s), [255, 0, 0, 255]);
    // The first category is the first listed, "all other values" too.
    let rest_first = r#"<category value="" symbol="1"/><category value="Big" symbol="0"/>"#;
    s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("upper(&quot;nosuch&quot;)", rest_first)})).unwrap();
    assert_eq!(fill(&s), [0, 0, 255, 255]);
    // Undone, the style before.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(fill(&s), [255, 0, 0, 255]);
    // A switched-off first category is passed over; with no category to draw, said so.
    let off_first = r#"<category value="X" symbol="1" render="false"/><category value="Big" symbol="0"/>"#;
    s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("upper(&quot;nosuch&quot;)", off_first)})).unwrap();
    assert_eq!(fill(&s), [255, 0, 0, 255]);
    let none = r#"<category value="Big" symbol="9"/>"#;
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("upper(&quot;nosuch&quot;)", none)})).unwrap();
    assert!(notes(&r).iter().any(|n| n.contains("every feature drawn as the rest, which draws nothing")), "{:?}", notes(&r));
    s.run("edit.undo", &Value::Null).unwrap();

    // A field's name with a space, as QGIS writes it (unquoted): classed by that field.
    // (Add Field takes no space; a file's field can have one.)
    s.run("edit.addField", &json!({"layer": "Cities", "name": "size_class", "type": "text"})).unwrap();
    s.run(
        "edit.calculateField",
        &json!({"layer": "Cities", "field": "size_class", "expression": "CASE WHEN pop_max > 5000000 THEN 'Big' END"}),
    )
    .unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    if let Some(f) = s.map_mut().layer_mut(id).and_then(|l| l.dataset.fields.iter_mut().find(|f| f.name == "size_class")) {
        f.name = "Size Class".into();
    }
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("size class", cats)})).unwrap();
    assert!(notes(&r).is_empty(), "{:?}", notes(&r));
    let l = s.map().layer_by_name("Cities").unwrap();
    assert!(
        matches!(&l.renderer, rustgis_map::Renderer::Unique { field, expression: None, .. } if field == "Size Class"),
        "{:?}",
        l.renderer
    );
    // Each feature over five million is "Big", every other the rest.
    let picks = |l: &rustgis_map::Layer| {
        let c = l.renderer.classer(&l.dataset, None);
        let Some(pop) = l.dataset.field_index("pop_max") else { panic!("pop_max") };
        let Some(classes) = (match &l.renderer {
            rustgis_map::Renderer::Unique { classes, .. } => Some(classes.clone()),
            _ => None,
        }) else {
            panic!("{:?}", l.renderer)
        };
        (0..l.dataset.features.len())
            .map(|row| {
                let over = l.dataset.value(row, pop).as_f64().is_some_and(|v| v > 5_000_000.0);
                (over, l.renderer.unique_class(&l.dataset, row, &c).and_then(|i| classes.get(i)).map(|k| k.0.clone()))
            })
            .collect::<Vec<_>>()
    };
    let rows = picks(l);
    assert!(rows.iter().any(|r| r.0));
    for (row, (over, class)) in rows.iter().enumerate() {
        assert_eq!(class.as_deref(), over.then_some("Big"), "row {row}");
    }
    // Boolean categories (as QGIS writes them) by such a field: matching its text "true" and
    // "false" as they are, a boolean field's values as RustGIS prints them.
    let bools = r#"<category value="true" type="bool" symbol="0"/><category value="false" type="bool" symbol="1"/>"#;
    // (A bare name is a field to the importer itself; one with a space is matched here.)
    for (ty, name) in [("text", "Is Big"), ("boolean", "Big Flag"), ("boolean", "big_bool")] {
        let tmp = name.replace(' ', "_");
        s.run("edit.addField", &json!({"layer": "Cities", "name": tmp, "type": ty})).unwrap();
        let e = if ty == "text" { "CASE WHEN pop_max > 5000000 THEN 'true' ELSE 'false' END" } else { "pop_max > 5000000" };
        s.run("edit.calculateField", &json!({"layer": "Cities", "field": tmp, "expression": e})).unwrap();
        if let Some(f) = s.map_mut().layer_mut(id).and_then(|l| l.dataset.fields.iter_mut().find(|f| f.name == tmp)) {
            f.name = name.into();
        }
        let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(name, bools)})).unwrap();
        assert!(notes(&r).is_empty(), "{:?}", notes(&r));
        let rows = picks(s.map().layer_by_name("Cities").unwrap());
        let (yes, no) = if ty == "text" { ("true", "false") } else { ("True", "False") };
        for (row, (over, class)) in rows.iter().enumerate() {
            assert_eq!(class.as_deref(), Some(if *over { yes } else { no }), "{ty} {name} row {row}");
        }
    }
    // A text category "True" beside boolean ones by a text field: each keeps its own value, the
    // boolean ones matching the field's "true" and "false", the text one only "True".
    let mixed = format!(r#"<category value="True" type="string" symbol="1" label="Text"/>{bools}"#);
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml("Is Big", &mixed)})).unwrap();
    assert!(notes(&r).is_empty(), "{:?}", notes(&r));
    let l = s.map().layer_by_name("Cities").unwrap();
    let rustgis_map::Renderer::Unique { classes, class_labels, .. } = &l.renderer else { panic!("{:?}", l.renderer) };
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["True", "true", "false"], "{:?}", notes(&r));
    assert_eq!(class_labels.get("True").map(String::as_str), Some("Text"));
    for (row, (over, class)) in picks(l).iter().enumerate() {
        assert_eq!(class.as_deref(), Some(if *over { "true" } else { "false" }), "mixed row {row}");
    }
    // By an expression, boolean categories match its value as RustGIS prints it.
    let by_expr = "&quot;pop_max&quot; &gt; 5000000";
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(by_expr, bools)})).unwrap();
    assert!(notes(&r).is_empty(), "{:?}", notes(&r));
    for (row, (over, class)) in picks(s.map().layer_by_name("Cities").unwrap()).iter().enumerate() {
        assert_eq!(class.as_deref(), Some(if *over { "True" } else { "False" }), "expression row {row}");
    }
    // ... unless another category has that value: kept as written, said once with a count.
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(by_expr, &mixed)})).unwrap();
    let said = notes(&r);
    assert!(said.iter().any(|n| n.contains("1 boolean category kept as written (the first: true), as another category")), "{said:?}");
    let l = s.map().layer_by_name("Cities").unwrap();
    let rustgis_map::Renderer::Unique { classes, .. } = &l.renderer else { panic!("{:?}", l.renderer) };
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["True", "true", "False"]);
    // ... or when two categories list the value: drawn as the rest, said.
    let twice = r#"<category value="true" type="bool" symbol="0"/><category value="true" type="bool" symbol="1"/>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(by_expr, twice)})).unwrap());
    assert!(said.iter().any(|n| n.contains("its value listed by more than one category: its features drawn as the rest")), "{said:?}");

    // The layer's own classes by an expression are left alone by a style that sets no renderer,
    // even one an import couldn't take (it measures: QGIS's measures are in the project's units).
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "expression": "CASE WHEN $area >= 0 THEN 'Big' END"}))
        .unwrap();
    assert!(s.map().layer_by_name("Countries").unwrap().renderer.expression().is_some_and(|e| e.contains("$area")));
    let before = s.map().layer_by_name("Countries").unwrap().renderer.clone();
    let labels_only = r#"<qgis version="3.40.0"><renderer-v2 type="heatmapRenderer"/></qgis>"#;
    s.run("style.importQgis", &json!({"layer": "Countries", "text": labels_only})).unwrap();
    assert_eq!(s.map().layer_by_name("Countries").unwrap().renderer, before);
}

#[test]
fn qgis_rules_class_features_and_say_which_several_rules_pick() {
    let mut s = world();
    let qml = |rules: &str| {
        format!(
            r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">{rules}</rules><symbols>
            <symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"><prop k="color" v="255,0,0,255"/></layer></symbol>
            <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,0,255,255"/></layer></symbol>
            </symbols></renderer-v2></qgis>"#
        )
    };
    let notes =
        |r: &serde_json::Value| r["notes"].as_array().unwrap().iter().map(|n| n["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // Every city of more than a million picks both rules, at the same scales.
    let big = s.map().layer_by_name("Cities").unwrap();
    let both = (0..big.dataset.features.len())
        .filter(|r| big.dataset.field_index("pop_max").and_then(|f| big.dataset.value(*r, f).as_f64()).is_some_and(|v| v > 5_000_000.0))
        .count();
    assert!(both > 0);
    let rules = r#"<rule filter="&quot;pop_max&quot; &gt; 1000000 AND length(name) &gt; 0" symbol="0" label="Million"/>
        <rule filter="&quot;pop_max&quot; &gt; 5000000" symbol="1" label="Five"/>"#;
    let r = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(rules)})).unwrap();
    let said = notes(&r);
    assert!(said.iter().any(|n| n.contains(&format!("{both} features that more than one of its rules picks"))), "{said:?}");
    let l = s.map().layer_by_name("Cities").unwrap();
    assert!(l.renderer.expression().is_some_and(|e| e.contains("THEN 'Million'")), "{:?}", l.renderer);
    // At scales that never meet, nothing is said.
    let apart = r#"<rule filter="&quot;pop_max&quot; &gt; 1000000 AND length(name) &gt; 0" symbol="0" scalemaxdenom="10000"/>
        <rule filter="&quot;pop_max&quot; &gt; 5000000" symbol="1" scalemindenom="20000"/>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(apart)})).unwrap());
    assert!(!said.iter().any(|n| n.contains("more than one")), "{said:?}");
    // Rules reading the map's scale can't be counted at no scale: said without a count.
    let scaled = r#"<rule filter="$scale &gt; 0 AND &quot;pop_max&quot; &gt; 1000000" symbol="0"/>
        <rule filter="&quot;pop_max&quot; &gt; 5000000" symbol="1"/>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(scaled)})).unwrap());
    assert!(said.iter().any(|n| n.contains("features that more than one of its rules picks (if any)")), "{said:?}");
    // The scale named only in quotes is text: counted.
    let quoted = r#"<rule filter="&quot;pop_max&quot; &gt; 1000000 AND name &lt;&gt; '@map_scale'" symbol="0"/>
        <rule filter="&quot;pop_max&quot; &gt; 5000000" symbol="1"/>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(quoted)})).unwrap());
    assert!(said.iter().any(|n| n.contains(&format!("{both} features that more than one of its rules picks"))), "{said:?}");
    // Only the features its definition query keeps are counted.
    let cities = s.map().layer_by_name("Cities").unwrap();
    let shown = (0..cities.dataset.features.len())
        .filter(|r| {
            cities.dataset.field_index("pop_max").and_then(|f| cities.dataset.value(*r, f).as_f64()).is_some_and(|v| v > 10_000_000.0)
        })
        .count();
    assert!(shown > 0 && shown < both);
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": "pop_max > 10000000"})).unwrap();
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(rules)})).unwrap());
    assert!(said.iter().any(|n| n.contains(&format!("{shown} features that more than one of its rules picks"))), "{said:?}");
    s.run("layer.definitionQuery", &json!({"layer": "Cities", "where": ""})).unwrap();
    // An else rule picks what its siblings don't: nothing two rules pick.
    let rest = r#"<rule filter="&quot;pop_max&quot; &gt; 0"><rule filter="&quot;pop_max&quot; &lt; 1000000" symbol="0"/><rule filter="ELSE" symbol="1"/></rule>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(rest)})).unwrap());
    assert!(!said.iter().any(|n| n.contains("more than one")), "{said:?}");
    // A rule whose filter names a field the layer hasn't: left out by its label, the others kept.
    let gone = r#"<rule filter="&quot;nosuch&quot; + 1 &gt; 2" symbol="0" label="Gone"/><rule filter="&quot;pop_max&quot; &gt; 5" symbol="1" label="Kept"/>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(gone)})).unwrap());
    assert!(said.iter().any(|n| n.contains("the rule \"Gone\"") && n.contains("nosuch")), "{said:?}");
    // Several that don't fit: one note, with how many and the first.
    let two = format!("{gone}<rule filter=\"&quot;nosuch2&quot; = 1\" symbol=\"0\" label=\"Gone too\"/>");
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(&two)})).unwrap());
    assert_eq!(said.iter().filter(|n| n.contains("fit the layer")).count(), 1, "{said:?}");
    assert!(said.iter().any(|n| n.contains("2 rules whose filters don't fit the layer, the first \"Gone\"")), "{said:?}");
    s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(gone)})).unwrap();
    let l = s.map().layer_by_name("Cities").unwrap();
    let rustgis_map::Renderer::Unique { classes, expression: Some(e), .. } = &l.renderer else { panic!("{:?}", l.renderer) };
    assert_eq!((classes.len(), classes[0].0.as_str()), (1, "Kept"));
    assert!(!e.contains("nosuch"), "{e}");
    let styler = l.styler(Some(1e6));
    let drawn = (0..l.dataset.features.len()).filter(|r| styler.symbol(*r).fill == rustgis_map::Rgba::rgb(0, 0, 255)).count();
    assert!(drawn > 0, "the kept rule draws");
    // None that reads: the first rule's symbol for every feature, as before rules were classed.
    let none = r#"<rule filter="&quot;nosuch&quot; = 1" symbol="1"/><rule filter="$area &gt; 2" symbol="0"/>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": qml(none)})).unwrap());
    assert!(said.iter().any(|n| n.contains("none of whose filters fit the layer")), "{said:?}");
    let l = s.map().layer_by_name("Cities").unwrap();
    assert!(matches!(l.renderer, rustgis_map::Renderer::Single(sym) if sym.fill == rustgis_map::Rgba::rgb(0, 0, 255)), "{:?}", l.renderer);
    // A layer's filter that is an expression now carries over.
    let filtered = r#"<qgis version="3.40.0"><labeling type="rule-based"><rules key="r">
        <rule filter="length(&quot;name&quot;) &lt;= 5"><settings><text-style fieldName="name"/></settings></rule></rules></labeling></qgis>"#;
    let said = notes(&s.run("style.importQgis", &json!({"layer": "Cities", "text": filtered})).unwrap());
    assert!(said.is_empty(), "{said:?}");
    let l = s.map().layer_by_name("Cities").unwrap();
    assert_eq!(l.labels.classes.first().and_then(|c| c.where_.as_deref()), Some("length(\"name\") <= 5"));
}

#[test]
fn a_qgis_styles_data_defined_settings_are_kept_where_they_read() {
    let mut s = world();
    // Size by a field Cities has; fill by a QGIS function RustGIS lacks; outline by a field it hasn't.
    let dd = |name: &str, expr: &str| {
        format!(
            r#"<Option type="Map" name="{name}"><Option value="true" type="bool" name="active"/><Option value="{expr}" type="QString" name="expression"/><Option value="3" type="int" name="type"/></Option>"#
        )
    };
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
        <layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="circle"/><Option name="size_unit" value="Pixel"/></Option>
        <data_defined_properties><Option type="Map"><Option type="Map" name="properties">{}{}{}</Option></Option></data_defined_properties></layer>
        </symbol></symbols></renderer-v2></qgis>"#,
        dd("size", "&quot;pop_max&quot; / 1e6"),
        dd("fillColor", "set_color_part(@symbol_color, 'value', 40)"),
        dd("outlineColor", "&quot;nosuch&quot;"),
    );
    let out = s.run("style.importQgis", &json!({"layer": "Cities", "text": qml})).unwrap();
    let by = &s.map().layer_by_name("Cities").unwrap().symbol_by;
    assert_eq!((by.size.as_deref(), &by.fill, &by.stroke), (Some(r#""pop_max" / 1e6"#), &None, &None), "{by:?}");
    let notes = serde_json::to_string(&out["notes"]).unwrap();
    assert!(
        notes.contains("data-defined symbol fill colour `set_color_part") && notes.contains("outline colour `\\\"nosuch\\\"`"),
        "{notes}"
    );
}

#[test]
fn a_stroke_is_dashed_by_command() {
    let mut s = world();
    let stroke = |dash: Value| json!({"layer": "Rivers", "strokes": [{"color": "#000000", "width": 2, "dash": dash}]});
    s.run("layer.lineStrokes", &stroke(json!([4, 2.5]))).unwrap();
    let dash = |s: &Session| s.map().layer_by_name("Rivers").unwrap().line_strokes[0].dash.map(|d| d.steps().to_vec());
    assert_eq!(dash(&s), Some(vec![4.0, 2.5]));
    let depth = s.undo_depth();
    for bad in [json!([]), json!([0, 0]), json!([-1, 2]), json!([1, "2"]), json!("4 2"), json!([1, 1, 1, 1, 1, 1, 1, 1, 1]), json!([1e9])] {
        assert!(s.run("layer.lineStrokes", &stroke(bad.clone())).is_err(), "{bad}");
    }
    assert_eq!((s.undo_depth(), dash(&s)), (depth, Some(vec![4.0, 2.5])), "a refused pattern changes nothing");
    s.run("layer.lineStrokes", &stroke(Value::Null)).unwrap();
    assert_eq!(dash(&s), None, "null: solid");
}

#[test]
fn a_class_stacks_strokes_of_its_own() {
    use rustgis_map::symbology::ClassRef;
    use rustgis_map::{LineStroke, Rgba};
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": "scalerank"})).unwrap();
    // The layer's one stroke, a casing and core for rivers of rank 1, a thin line for
    // <all other values>; rank 2 keeps the layer's.
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": [{"offset": 3}]})).unwrap();
    let depth = s.undo_depth();
    let pair = json!([{"color": "#000000", "width": 6}, {"color": "#FF8C00", "width": 3}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "value": "1", "strokes": pair})).unwrap();
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "other": true, "strokes": [{"width": 0.5}]})).unwrap();
    assert_eq!(s.undo_depth(), depth + 2);
    let casing = vec![
        LineStroke { color: Some(Rgba::rgb(0, 0, 0)), width: Some(6.0), ..Default::default() },
        LineStroke { color: Some(Rgba::rgb(0xFF, 0x8C, 0)), width: Some(3.0), ..Default::default() },
    ];
    let layer_own = vec![LineStroke { offset: 3.0, ..Default::default() }];
    let check = |s: &Session| {
        let l = s.map().layer_by_name("Rivers").unwrap();
        let fi = l.dataset.field_index("scalerank").unwrap();
        assert!(l.has_strokes());
        for row in 0..l.dataset.features.len() {
            let want = if l.dataset.value(row, fi).to_string() == "1" { &casing } else { &layer_own };
            assert_eq!(l.strokes(row), want.as_slice(), "row {row}");
            // Classed once, the same as asked apart.
            assert_eq!(l.style(row), (l.symbol(row), want.as_slice()), "row {row}");
        }
        assert_eq!(l.renderer.class_strokes(&ClassRef::Other).unwrap().len(), 1);
    };
    check(&s);
    // A number names the class as the data prints it.
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "value": 1, "strokes": pair})).unwrap();
    check(&s);
    // Kept in the project file, and through applying the same symbology again.
    let dir = std::env::temp_dir().join(format!("rustgis-class-strokes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("strokes.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    check(&t);
    let png = dir.join("map.png");
    t.run("share.exportMap", &json!({"path": png.display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": "scalerank", "ramp": "Ember"})).unwrap();
    check(&s);
    // Junk, a class that isn't there, or a class on the wrong renderer: refused, nothing changes.
    let depth = s.undo_depth();
    for bad in [
        json!({"layer": "Rivers", "value": "7", "strokes": pair}),
        json!({"layer": "Rivers", "index": 0, "strokes": pair}),
        json!({"layer": "Rivers", "value": "1", "index": 0, "strokes": pair}),
        json!({"layer": "Rivers", "value": [1], "strokes": pair}),
        json!({"layer": "Rivers", "value": "1", "strokes": vec![json!({}); 17]}),
        json!({"layer": "Rivers", "value": "1", "strokes": [{"cap": "pointy"}]}),
        json!({"layer": "Cities", "value": "1", "strokes": []}),
    ] {
        assert!(s.run("layer.lineStrokes", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.undo_depth(), depth);
    // [] gives the class back to the layer's strokes; undo brings its own back.
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "value": "1", "strokes": []})).unwrap();
    assert!(s.map().layer_by_name("Rivers").unwrap().strokes(0).iter().all(|st| st.offset == 3.0));
    s.run("edit.undo", &Value::Null).unwrap();
    check(&s);
    // Another field starts fresh.
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "unique", "field": "name"})).unwrap();
    assert!(!s.map().layer_by_name("Rivers").unwrap().renderer.has_class_strokes());
    // Graduated Colors classes go by index; a single symbol has no classes.
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "graduated", "field": "scalerank", "classes": 2})).unwrap();
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "index": 0, "strokes": pair})).unwrap();
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().renderer.class_strokes(&ClassRef::Index(0)).unwrap(), casing.as_slice());
    assert!(s.run("layer.lineStrokes", &json!({"layer": "Rivers", "index": 9, "strokes": pair})).is_err());
    assert!(s.run("layer.lineStrokes", &json!({"layer": "Rivers", "value": "1", "strokes": pair})).is_err());
    s.run("layer.symbology", &json!({"layer": "Rivers", "type": "single"})).unwrap();
    assert!(s.run("layer.lineStrokes", &json!({"layer": "Rivers", "index": 0, "strokes": pair})).is_err());
}

#[test]
fn strokes_draw_in_levels() {
    let mut s = world();
    let depth = s.undo_depth();
    let strokes = json!([{"color": "#000000", "width": 6, "level": 2}, {"color": "#FFFFFF", "width": 2}]);
    s.run("layer.lineStrokes", &json!({"layer": "Rivers", "strokes": strokes})).unwrap();
    s.run("layer.strokeLevels", &json!({"layer": "Rivers", "on": true})).unwrap();
    assert_eq!(s.undo_depth(), depth + 2);
    let check = |s: &Session| {
        let l = s.map().layer_by_name("Rivers").unwrap();
        assert!(l.stroke_levels);
        assert_eq!(l.line_strokes[0].level, Some(2));
        // Without a level of its own, a stroke draws at its place in the stack.
        assert_eq!((l.line_strokes[0].level_at(0), l.line_strokes[1].level_at(1)), (2, 1));
    };
    check(&s);
    let dir = std::env::temp_dir().join(format!("rustgis-stroke-levels-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("levels.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    check(&t);
    t.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let depth = s.undo_depth();
    for (id, bad) in [
        ("layer.lineStrokes", json!({"layer": "Rivers", "strokes": [{"level": 256}]})),
        ("layer.lineStrokes", json!({"layer": "Rivers", "strokes": [{"level": -1}]})),
        ("layer.lineStrokes", json!({"layer": "Rivers", "strokes": [{"level": 1.5}]})),
        ("layer.lineStrokes", json!({"layer": "Rivers", "strokes": [{"level": "top"}]})),
        ("layer.strokeLevels", json!({"layer": "Rivers"})),
        // An outline level is a polygon layer's.
        ("layer.strokeLevels", json!({"layer": "Rivers", "outlineLevel": 1})),
    ] {
        assert!(s.run(id, &bad).is_err(), "{id} {bad}");
    }
    assert_eq!(s.undo_depth(), depth);
    s.run("layer.strokeLevels", &json!({"layer": "Rivers", "on": false})).unwrap();
    assert!(!s.map().layer_by_name("Rivers").unwrap().stroke_levels);
    s.run("edit.undo", &Value::Null).unwrap();
    check(&s);
}

#[test]
fn a_reference_scale_is_set_kept_and_undone() {
    let mut s = world();
    let depth = s.undo_depth();
    s.run("layer.referenceScale", &json!({"layer": "Rivers", "scale": 25000})).unwrap();
    // "current" takes the map's scale, rounded.
    let now = s.map().scale().round();
    s.run("layer.referenceScale", &json!({"layer": "Cities", "scale": "current"})).unwrap();
    assert_eq!(s.undo_depth(), depth + 2);
    let check = |s: &Session| {
        let at = |n: &str| s.map().layer_by_name(n).unwrap().reference_scale;
        assert_eq!((at("Rivers"), at("Cities"), at("Lakes")), (Some(25000.0), Some(now), None));
    };
    check(&s);
    let dir = std::env::temp_dir().join(format!("rustgis-reference-scale-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("reference.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    check(&t);
    t.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let depth = s.undo_depth();
    for bad in [
        json!({"layer": "Rivers", "scale": 0}),
        json!({"layer": "Rivers", "scale": -25000}),
        json!({"layer": "Rivers", "scale": 1e12}),
        json!({"layer": "Rivers", "scale": "big"}),
        json!({"layer": "Rivers", "scale": [25000]}),
        json!({"layer": "Nowhere", "scale": 25000}),
    ] {
        assert!(s.run("layer.referenceScale", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.undo_depth(), depth);
    s.run("layer.referenceScale", &json!({"layer": "Rivers", "scale": null})).unwrap();
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().reference_scale, None);
    s.run("edit.undo", &Value::Null).unwrap();
    check(&s);
}

/// A project whose perpendicular label line doesn't read, names no layer, or is out of range
/// says so on opening, one notice with a count; a good one or none says nothing (#2263).
#[test]
fn opening_a_project_says_when_a_perpendicular_line_is_dropped() {
    let said = |v: &Value| {
        let s = new_session(Project::from_json(&v.to_string()).unwrap());
        s.notices.iter().filter(|n| n.text.contains("perpendicular label line")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let clean: Value = serde_json::to_value(&world().project).unwrap();
    assert!(said(&clean).is_empty());
    let mut fine = clean.clone();
    fine["maps"][0]["layers"][0]["labels"]["square_to"] = json!({"layer": "Rivers", "within": 30, "side": "left"});
    assert!(said(&fine).is_empty());
    let mut damaged = clean.clone();
    damaged["maps"][0]["layers"][0]["labels"]["square_to"] = json!({"layer": ""});
    damaged["maps"][0]["layers"][1]["labels"]["square_to"] = json!({"layer": "Rivers", "within": 9000});
    let loaded = Project::from_json(&damaged.to_string()).unwrap();
    assert_eq!(loaded.maps[0].layers[0].labels.default.square_to, None);
    assert_eq!(loaded.maps[0].layers[1].labels.default.square_to.as_ref().map(|t| t.within), Some(500.0));
    let notes = said(&damaged);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("2 perpendicular label line setting(s)"), "{notes:?}");
}

/// Import Styles takes each layer's labels and guides: a guide its map can't follow is still
/// said, while a clean project's style import stays quiet.
#[test]
fn style_import_says_a_guide_it_cant_follow() {
    let mut s = world();
    let clean = serde_json::to_string(&s.project).unwrap();
    s.map_mut().layers.iter_mut().find(|l| l.name == "Lakes").unwrap().labels.default.guide =
        Some(rustgis_engine::map::LabelGuide { layer: "Nowhere".into(), field: None });
    let damaged = serde_json::to_string(&s.project).unwrap();
    let said = |text: &str| {
        let mut t = new_session(Project::default());
        let mark = t.notice_mark();
        t.run("style.import", &json!({"text": text})).unwrap();
        let said: Vec<String> = t.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        said.into_iter().filter(|n| n.contains("label guide")).collect::<Vec<_>>()
    };
    assert!(said(&clean).is_empty());
    let notes = said(&damaged);
    assert!(notes.len() == 1 && notes[0].contains("'Nowhere'"), "{notes:?}");
}

/// Import Styles from a layer file holding a group says a guide it can't follow there, as from a
/// map file or a project; a guide to a line layer in the group is quiet.
#[test]
fn style_import_from_a_group_file_says_a_guide_it_cant_follow() {
    let s = world();
    let lakes = s.map().layers.iter().find(|l| l.name == "Lakes").unwrap().clone();
    let rivers = s.map().layers.iter().find(|l| l.name == "Rivers").unwrap().clone();
    let group = |guide: &str| {
        let mut l = lakes.clone();
        l.labels.default.guide = Some(rustgis_engine::map::LabelGuide { layer: guide.into(), field: None });
        let children = [l.id, rivers.id];
        json!({"format": 2, "requires": ["layer-group"], "groups": [{"id": 1, "name": "G", "children": children}], "layers": [l, rivers]})
            .to_string()
    };
    let said = |text: &str| {
        let mut t = new_session(Project::default());
        let mark = t.notice_mark();
        t.run("style.import", &json!({"text": text})).unwrap();
        let said: Vec<String> = t.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        said.into_iter().filter(|n| n.contains("label guide")).collect::<Vec<_>>()
    };
    let notes = said(&group("Nowhere"));
    assert!(notes.len() == 1 && notes[0].contains("'Nowhere'"), "{notes:?}");
    let notes = said(&group("Rivers"));
    assert!(notes.is_empty(), "{notes:?}");
}

/// Import Styles matches each layer of a map file once: two layers that share an id in a
/// hand-edited file are each audited, so an over-long expression on the second is said.
#[test]
fn style_import_audits_each_of_two_layers_sharing_an_id() {
    let s = world();
    let mut map: Value = serde_json::to_value(s.map()).unwrap();
    let layers = map["layers"].as_array_mut().unwrap();
    let mut first = layers.iter().find(|l| l["name"] == "Lakes").unwrap().clone();
    let mut second = first.clone();
    first["name"] = json!("A");
    second["name"] = json!("B");
    second["labels"]["by"] = json!({"text": "x".repeat(rustgis_data::query::MAX_LEN + 1)});
    *layers = vec![first, second];
    let mut t = new_session(Project::default());
    let mark = t.notice_mark();
    t.run("style.import", &json!({"text": map.to_string()})).unwrap();
    let said: Vec<_> = t.notices_since(mark).iter().filter(|n| n.text.contains("label expression")).cloned().collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("1 label expression(s)"), "{said:?}");
    assert_eq!(said[0].loss(), Some(rustgis_data::loss::LossCode::DroppedOverLimit));
}

#[test]
fn rivers_are_labelled_along_their_lines_in_italics() {
    let mut s = world();
    s.run("labels.field", &json!({"layer": "Rivers", "field": "name"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved"})).unwrap();
    s.run("labels.style", &json!({"layer": "Rivers", "italic": true})).unwrap();
    let check = |s: &Session| {
        let c = &s.map().layer_by_name("Rivers").unwrap().labels.default;
        assert_eq!((c.placement, c.italic), (rustgis_map::LabelPlacement::Curved, true));
    };
    check(&s);
    let dir = std::env::temp_dir().join(format!("rustgis-line-labels-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("labels.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    check(&t);
    t.run("share.exportMap", &json!({"path": dir.join("map.png").display().to_string(), "width": 320, "height": 200})).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "parallel"})).unwrap();
    assert_eq!(s.map().layer_by_name("Rivers").unwrap().labels.default.placement, rustgis_map::LabelPlacement::Parallel);
    // Not slanted unless asked: a project from before reads as upright.
    s.run("labels.style", &json!({"layer": "Rivers", "italic": false})).unwrap();
    let text = serde_json::to_string(&s.map().layer_by_name("Rivers").unwrap().labels).unwrap();
    assert!(!text.contains("italic"), "{text}");
}

#[test]
fn a_qgis_project_in_degrees_opens_in_equirectangular() {
    // QGIS draws a project in degrees as plate carrée, longitude and latitude as x and y.
    // A PROJ string goes where QGIS keeps it for a system without an authority code.
    let qgs = |crs: &str| {
        let tag = if crs.starts_with('+') { "proj4" } else { "authid" };
        format!(
            r#"<qgis version="3.10.0"><title>World</title><projectCrs><spatialrefsys><{tag}>{crs}</{tag}></spatialrefsys></projectCrs>
  <mapcanvas name="theMapCanvas"><extent><xmin>5</xmin><ymin>45</ymin><xmax>15</xmax><ymax>50</ymax></extent></mapcanvas><projectlayers/></qgis>"#
        )
    };
    let map_proj_code = rustgis_data::loss::LossCode::ApproximatedMapProjection.spec().id;
    let mut s = world();
    for (crs, datum_note) in [
        ("EPSG:4326", false),
        ("EPSG:4258", false),
        ("OGC:CRS84", false),
        ("EPSG:4314", true),
        // Saved without an authority code: its PROJ string.
        ("+proj=longlat +datum=WGS84 +no_defs", false),
        ("+proj=longlat +datum=WGS84 +pm=0.0 +no_defs", false),
        ("+proj=longlat +ellps=bessel +towgs84=598.1,73.7,418.2,0.202,0.045,-2.455,6.7 +no_defs", true),
    ] {
        let out = s.run("project.importQgis", &json!({"text": qgs(crs)})).unwrap();
        assert_eq!(s.map().projection.code(), "equirectangular", "{crs}");
        let text = serde_json::to_string(&out["notes"]).unwrap();
        assert!(!text.contains("Web Mercator"), "{crs}: {text}");
        assert_eq!(text.contains("drawn in Equirectangular on WGS 84"), datum_note, "{crs}: {text}");
        assert_eq!(out["notes"].as_array().unwrap().iter().any(|n| n["loss"] == map_proj_code), datum_note, "{crs}: {text}");
        // The saved view, read in degrees.
        let c = s.map().to_lonlat(s.map().camera.center).unwrap();
        assert!((c.x - 10.0).abs() < 0.5 && (c.y - 47.5).abs() < 0.5, "{crs}: {c:?}");
    }
    // Longitudes from Paris (in grads): drawn the same way, the view left to the data.
    let out = s.run("project.importQgis", &json!({"text": qgs("EPSG:4807")})).unwrap();
    assert_eq!(s.map().projection.code(), "equirectangular");
    let text = serde_json::to_string(&out["notes"]).unwrap();
    assert!(text.contains("on WGS 84") && text.contains("from Greenwich"), "{text}");
    assert!(out["notes"].as_array().unwrap().iter().any(|n| n["loss"] == map_proj_code), "{text}");
    // A projected one keeps its own projection.
    s.run("project.importQgis", &json!({"text": qgs("EPSG:2056").replace("<xmin>5</xmin>", "<xmin>2600000</xmin>")})).unwrap();
    assert_eq!(s.map().projection.code(), "EPSG:2056");
}

#[test]
fn a_qgis_project_with_a_geographic_proj_string_keeps_its_saved_view() {
    let map_proj_code = rustgis_data::loss::LossCode::ApproximatedMapProjection.spec().id;
    for (crs, datum_note, saved_view) in [
        ("+proj=longlat +datum=WGS84", false, true),
        ("+proj=latlong +datum=WGS84", false, true),
        ("+proj=lonlat +datum=WGS84", false, true),
        ("+proj=latlon +datum=WGS84", false, true),
        ("  +datum=WGS84 +proj=longlat +no_defs", false, true),
        ("+proj=longlat +datum=potsdam", true, true),
        ("+proj=longlat +datum=WGS84 +pm=paris", true, false),
    ] {
        let text = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid></authid><proj4>{crs}</proj4></spatialrefsys></projectCrs>
<mapcanvas><extent><xmin>5</xmin><ymin>45</ymin><xmax>15</xmax><ymax>50</ymax></extent></mapcanvas><projectlayers/></qgis>"#
        );
        let mut s = world();
        let out = s.run("project.importQgis", &json!({"text": text})).unwrap();
        assert_eq!(s.map().projection.code(), "equirectangular", "{crs}");
        let notes = serde_json::to_string(&out["notes"]).unwrap();
        assert!(!notes.contains("Web Mercator"), "{crs}: {notes}");
        assert_eq!(notes.contains("drawn in Equirectangular on WGS 84"), datum_note, "{crs}: {notes}");
        assert_eq!(out["notes"].as_array().unwrap().iter().any(|n| n["loss"] == map_proj_code), datum_note, "{crs}: {notes}");
        let c = s.map().to_lonlat(s.map().camera.center).unwrap();
        assert_eq!((c.x - 10.0).abs() < 0.5 && (c.y - 47.5).abs() < 0.5, saved_view, "{crs}: {c:?}");
    }
}

#[test]
fn project_save_and_open_roundtrip() {
    let mut s = world();
    let dir = std::env::temp_dir().join(format!("rustgis-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("atlas.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(t.map().layers.len(), 4);
    let png = dir.join("map.png");
    t.run("share.exportMap", &json!({"path": png.display().to_string(), "width": 320, "height": 200})).unwrap();
    assert!(std::fs::metadata(&png).unwrap().len() > 1000);
    std::fs::remove_dir_all(&dir).ok();
}

/// RustGIS files are read only from regular files: a device that reports no size and never ends
/// (`/dev/zero`) would exhaust memory, and a named pipe without a writer would hang the reader.
#[cfg(unix)]
#[test]
fn item_files_refuse_devices_and_pipes() {
    let dir = std::env::temp_dir().join(format!("rustgis-item-pipe-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    for (id, name) in [
        ("style.add", "styles.rgisstyle"),
        ("report.open", "report.rgisreport"),
        ("project.open", "p.rgis"),
        ("project.open", "p.rgispkg"),
        ("project.importQgis", "q.qgz"),
        ("layout.import", "l.rgislayout"),
        ("dl.import", "m.rgisdlpk"),
        ("layer.addData", "l.rgislyr"),
    ] {
        let fifo = dir.join(name);
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        for path in [std::path::Path::new("/dev/zero"), fifo.as_path()] {
            if id == "layer.addData" && path == std::path::Path::new("/dev/zero") {
                continue; // Without its extension it isn't read as a layer file.
            }
            let error = s.run(id, &json!({"path": path})).unwrap_err();
            assert!(error.contains("isn't a file"), "{id} {}: {error}", path.display());
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn project_extension_is_rgis_and_legacy_rgisx_opens() {
    let mut s = world();
    let dir = std::env::temp_dir().join(format!("rustgis-ext-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    s.run("project.saveAs", &json!({"path": dir.join("atlas").display().to_string()})).unwrap();
    let saved = dir.join("atlas.rgis");
    assert!(saved.exists(), "a path without an extension gets .rgis");
    let legacy = dir.join("old.rgisx");
    std::fs::copy(&saved, &legacy).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.open", &json!({"path": legacy.display().to_string()})).unwrap();
    assert_eq!(t.map().layers.len(), 4);
    for (name, is) in [("a.rgis", true), ("A.RGISX", true), ("a.rgismap", false), ("a.rgispkg", false), ("rgis", false)] {
        assert_eq!(rustgis_engine::project::is_project_file(name), is, "{name}");
    }
    for (name, opens) in [("a.rgis", true), ("A.RGISPKG", true), ("rgispkg", false), ("a.geojson", false), ("a.rgismap", false)] {
        assert_eq!(rustgis_engine::project::opens_as_project(name), opens, "{name}");
    }
    assert_eq!(rustgis_engine::project::open_command("dir/a.geojson"), "layer.addData");
    // A curves file dropped or opened on the desktop is the raster's tone curve, as the browser reads it.
    assert_eq!(rustgis_engine::project::open_command("dir/Warm.ACV"), "raster.curve");
    std::fs::remove_dir_all(&dir).ok();
}

/// Save and Save As write only to a project file: a data file or a package path is refused and
/// left as it was, with the session unchanged, while any case of `.rgis`/`.rgisx` saves.
/// Opening project JSON under another extension never exempts that path from validation.
#[test]
fn save_refuses_a_path_that_isnt_a_project_file() {
    let dir = std::env::temp_dir().join(format!("rustgis-save-ext-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    let first = dir.join("atlas.rgis");
    s.run("project.saveAs", &json!({"path": first})).unwrap();
    let name = s.project.name.clone();
    let data = dir.join("roads.geojson");
    std::fs::write(&data, b"keep this data").unwrap();
    let e = s.run("project.saveAs", &json!({"path": data})).unwrap_err();
    assert!(e.contains("a .rgis file, not a .geojson one"), "{e}");
    let e = s.run("project.save", &json!({"path": dir.join("data.GPKG")})).unwrap_err();
    assert!(e.contains("not a .gpkg one"), "{e}");
    // A bare trailing dot, or a folder named like a project, is refused without naming an extension.
    for odd in ["foo.", "a.rgis.", "atlas.rgis/"] {
        let e = s.run("project.saveAs", &json!({"path": format!("{}/{odd}", dir.display())})).unwrap_err();
        assert_eq!(e, "a project saves to a .rgis file", "{odd}");
    }
    let package = dir.join("atlas.rgispkg");
    let e = s.run("project.saveAs", &json!({"path": package})).unwrap_err();
    assert!(e.contains("project.package"), "{e}");
    assert_eq!(std::fs::read(&data).unwrap(), b"keep this data");
    assert!(!package.exists() && !dir.join("data.GPKG").exists());
    assert_eq!(s.path.as_deref(), Some(first.as_path()));
    assert_eq!(s.project.name, name, "a refused Save As keeps the project's name");
    for ok in ["Upper.RGIS", "old.rgisx"] {
        s.run("project.saveAs", &json!({"path": dir.join(ok)})).unwrap();
        assert!(Project::load(&dir.join(ok)).is_ok(), "{ok}");
    }
    // Opening project JSON under another extension does not permit overwriting it.
    let kept = dir.join("atlas.json");
    std::fs::copy(&first, &kept).unwrap();
    s.run("project.open", &json!({"path": kept})).unwrap();
    s.run("project.rename", &json!({"name": "renamed"})).unwrap();
    let before = std::fs::read(&kept).unwrap();
    assert!(s.run("project.save", &Value::Null).is_err());
    assert!(s.run("project.saveAs", &json!({"path": kept})).is_err());
    assert_eq!(std::fs::read(&kept).unwrap(), before);
    assert_eq!(s.project.name, "renamed");
    assert!(s.dirty());
    assert_eq!(s.path.as_deref(), Some(kept.as_path()));
    std::fs::remove_dir_all(&dir).ok();
}

/// A table file picked inside a File Geodatabase stands for the geodatabase, in `layer.addData`
/// and `info.fileLayers` alike; through GDAL when it is installed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_file_inside_a_geodatabase_adds_the_geodatabase() {
    let dir = std::env::temp_dir().join(format!("rustgis-gdb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gdb = dir.join("roads.gdb");
    let table = gdb.join("a00000001.gdbtable").display().to_string();
    let mut s = new_session(Project::default());
    if rustgis_data::source::gdal::test_runs().unwrap() {
        let geojson = dir.join("cities.geojson");
        std::fs::write(
            &geojson,
            r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"name":"a"},"geometry":{"type":"Point","coordinates":[8.5,47.4]}},
{"type":"Feature","properties":{"name":"b"},"geometry":{"type":"Point","coordinates":[7.4,46.9]}}]}"#,
        )
        .unwrap();
        let made = std::process::Command::new("ogr2ogr")
            .args(["-f", "OpenFileGDB", "-nln", "cities"])
            .arg(&gdb)
            .arg(&geojson)
            .status()
            .is_ok_and(|st| st.success());
        if made {
            let listed = s.run("info.fileLayers", &json!({"path": table})).unwrap();
            assert_eq!(listed["layers"], json!(["cities"]), "{listed}");
            let added = s.run("layer.addData", &json!({"path": table})).unwrap();
            assert_eq!(added["features"], json!(2), "{added}");
            std::fs::remove_dir_all(&dir).ok();
            return;
        }
    }
    // Without GDAL the geodatabase can't be read, but the error names it, not the table.
    std::fs::create_dir_all(&gdb).unwrap();
    std::fs::write(&table, b"").unwrap();
    for cmd in ["layer.addData", "info.fileLayers"] {
        let e = s.run(cmd, &json!({"path": table})).unwrap_err();
        assert!(e.contains("roads.gdb") && !e.contains("gdbtable"), "{cmd}: {e}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn save_clears_dirty_and_open_clears_history() {
    let mut s = world();
    assert!(!s.dirty() && !s.can_undo(), "a fresh sample is clean");
    s.run("layer.color", &json!({"layer": "Countries", "color": "#336699"})).unwrap();
    assert!(s.dirty() && s.can_undo());
    let dir = std::env::temp_dir().join(format!("rustgis-dirty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.rgis");
    s.run("project.saveAs", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!s.dirty(), "saving clears the dirty marker");
    assert!(s.can_undo(), "saving keeps the edit history");
    s.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    assert!(!s.dirty() && !s.can_undo() && !s.can_redo(), "opening starts a fresh history");
    assert!(s.run("edit.undo", &Value::Null).is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn open_from_text() {
    let mut s = world();
    let text = serde_json::to_string(&s.project).unwrap();
    s.run("layer.addDataText", &json!({"fileName": "pts.csv", "text": "name,lon,lat\nA,1,2\n"})).unwrap();
    assert!(s.map().layer_by_name("pts").is_some());
    assert!(s.run("layer.addDataText", &json!({"fileName": "x.shp", "text": ""})).is_err());
    assert!(s.run("layer.addDataText", &json!({"fileName": "x.geojson", "text": "{"})).is_err());
    assert!(s.run("project.openText", &json!({"text": "not json"})).is_err());
    s.run("project.openText", &json!({"text": text})).unwrap();
    assert!(s.map().layer_by_name("pts").is_none() && !s.dirty() && !s.can_undo());
}

#[test]
fn opened_project_is_named_after_its_file() {
    // Issue #197: a project saved from the sample and renamed kept the sample's name.
    let mut s = world();
    let text = serde_json::to_string(&s.project).unwrap();
    s.run("project.openText", &json!({"text": text, "fileName": "test.rgis"})).unwrap();
    assert_eq!(s.project.name, "test");
    s.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(s.project.name, "World Atlas", "without a file name the project keeps its own");
    s.run("project.openText", &json!({"text": text, "fileName": " .rgis"})).unwrap();
    assert_eq!(s.project.name, "World Atlas", "an empty file name doesn't rename it");
    let dir = std::env::temp_dir().join(format!("rustgis-named-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Trip plan.rgis");
    std::fs::write(&path, &text).unwrap();
    s.run("project.open", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(s.project.name, "Trip plan");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn command_ids_are_unique() {
    let s = new_session(Project::default());
    let mut ids: Vec<&str> = s.registry.commands.iter().map(|c| c.id).collect();
    ids.sort_unstable();
    let n = ids.len();
    ids.dedup();
    assert_eq!(n, ids.len());
}

/// The parts of a large GeoTIFF the web app reads (#140), opened and kept in a project: a
/// cloud-optimised file read a part at a time, as `parts.rs` reads a picked file.
#[test]
fn geotiff_parts_open_and_survive_a_saved_project() {
    use base64::Engine;
    use rustgis_data::raster::cog::{self, Sparse};
    use rustgis_data::raster::geotiff::{self, Partial};
    let file = cog::example(1024, 256);
    let len = file.len() as u64;
    let mut parts = Sparse::default().with_len(len).with(0, file[..4096].to_vec());
    let mut done = false;
    for _ in 0..100 {
        match geotiff::read_sparse(&parts, "scene").unwrap() {
            Partial::Done(_) => {
                done = true;
                break;
            }
            Partial::Need(a, b) => {
                let end = b.max(a + (64 << 10)).min(len).min(parts.next_start(a).unwrap_or(len));
                parts = parts.with(a, file[a as usize..end as usize].to_vec());
            }
        }
    }
    assert!(done);
    let container = parts.container();
    let mut s = world();
    let data = base64::engine::general_purpose::STANDARD.encode(&container);
    s.run("layer.addDataBytes", &json!({"fileName": "scene.tif", "data": data})).unwrap();
    let value = |s: &Session| s.map().layer_by_name("scene").and_then(|l| l.raster.as_ref()?.data.as_ref()?.value(0, 300, 200));
    // Pixel (x, y) of the example is (x + y) % 256.
    assert_eq!(value(&s), Some(244.0));
    // Saved, the project keeps the parts, not the whole file, and opens the raster again.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.len() < file.len() * 2, "{} for a {}-byte file", text.len(), file.len());
    s.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(value(&s), Some(244.0));
}

#[test]
fn tissot_indicatrix_reports_the_maps_own_distortion() {
    let mut s = new_session(sample::world_project());
    let field = |s: &Session, layer: &str, lat: f64, name: &str| -> Value {
        let ds = &s.map().layer_by_name(layer).unwrap().dataset;
        let col = |n: &str| ds.fields.iter().position(|f| f.name == n).unwrap();
        let row = (0..ds.features.len())
            .find(|&r| {
                ds.value(r, col("lat")) == rustgis_data::Value::Float(lat) && ds.value(r, col("lon")) == rustgis_data::Value::Float(0.0)
            })
            .unwrap();
        match ds.value(row, col(name)) {
            rustgis_data::ValueRef::Float(v) => json!(v),
            rustgis_data::ValueRef::Text(t) => json!(t),
            v => panic!("{name}: {v:?}"),
        }
    };
    // Web Mercator, the default: area grows to about sec² 60° = 4, shapes are kept.
    s.run("gp.run", &json!({"tool": "tissot", "params": {"output": "merc"}})).unwrap();
    assert_eq!(field(&s, "merc", 60.0, "projection"), json!("Web Mercator"));
    let area = field(&s, "merc", 60.0, "area_scale").as_f64().unwrap();
    assert!((area - 4.0).abs() < 0.05, "{area}");
    assert!(field(&s, "merc", 60.0, "max_angle").as_f64().unwrap() < 0.5);
    // Mollweide is equal-area: about 1 everywhere, while angles bend away from its centre.
    s.run("map.projection", &json!({"type": "mollweide"})).unwrap();
    s.run("gp.run", &json!({"tool": "tissot", "params": {"output": "moll"}})).unwrap();
    for lat in [-60.0, 0.0, 30.0, 60.0] {
        let area = field(&s, "moll", lat, "area_scale").as_f64().unwrap();
        assert!((area - 1.0).abs() < 0.01, "{lat}: {area}");
    }
    assert!(field(&s, "moll", 60.0, "max_angle").as_f64().unwrap() > 10.0);
    // On the globe there's no flat projection to measure: circles only.
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    s.run("gp.run", &json!({"tool": "tissot", "params": {"output": "globe"}})).unwrap();
    let fields: Vec<String> = s.map().layer_by_name("globe").unwrap().dataset.fields.iter().map(|f| f.name.clone()).collect();
    assert_eq!(fields, ["lat", "lon"]);
    // Map Extent on the globe fills the whole Earth.
    s.run("gp.run", &json!({"tool": "tissot", "params": {"area": "Map Extent", "spacing": 60, "output": "globeView"}})).unwrap();
    // Six columns of 60° and three rows (−60°, 0°, 60°; the poles' rows are left out).
    assert_eq!(s.map().layer_by_name("globeView").unwrap().dataset.features.len(), 18);
}

/// A5 grids (#551) through gp.run: a world grid of equal-area cells, and the sample's cities
/// counted by cell, every city in one.
#[test]
fn a5_grids_and_points_by_cell() {
    let mut s = world();
    let r = s.run("gp.run", &json!({"tool": "a5Grid", "params": {"resolution": 1, "area": "World", "output": "cells"}})).unwrap();
    let cells = s.map().layer_by_name("cells").unwrap_or_else(|| panic!("{r}"));
    let names: Vec<&str> = cells.dataset.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a5", "resolution", "area_km2"]);
    assert!(cells.dataset.features.len() > 12);
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    s.run("gp.run", &json!({"tool": "a5Aggregate", "params": {"input": "Cities", "resolution": 2, "output": "by cell"}})).unwrap();
    let by = &s.map().layer_by_name("by cell").unwrap().dataset;
    let i = by.field_index("count").unwrap();
    let total: f64 = (0..by.features.len()).map(|r| by.value(r, i).as_f64().unwrap()).sum();
    assert_eq!(total as usize, cities);
    assert!(s.run("gp.run", &json!({"tool": "a5Grid", "params": {"resolution": 13, "area": "World"}})).is_err());
    // A script saved with the names the tools had before they took a system still runs them.
    s.run("gp.run", &json!({"tool": "A5 Grid", "params": {"resolution": 1, "area": "World", "output": "old name"}})).unwrap();
    assert_eq!(s.map().layer_by_name("old name").unwrap().dataset.fields[0].name, "a5");
    s.run("gp.run", &json!({"tool": "Aggregate Points to A5", "params": {"input": "Cities", "resolution": 2, "output": "old by cell"}}))
        .unwrap();
    assert!(s.map().layer_by_name("old by cell").is_some());
}

/// Generate Tessellation and Aggregate Points to Grid through `gp.run` in every system, every
/// city in one cell; the hexagon grid is laid on the map's projection, and on Web Mercator for a
/// globe, and its layer says which.
#[test]
fn tessellations_and_points_by_cell_in_every_system() {
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    let counted = |s: &Session, name: &str| {
        let by = &s.map().layer_by_name(name).unwrap().dataset;
        let i = by.field_index("count").unwrap();
        (0..by.features.len()).map(|r| by.value(r, i).as_f64().unwrap()).sum::<f64>() as usize
    };
    for (system, res, key) in [("H3", 1, "h3"), ("S2", 3, "s2"), ("A5", 2, "a5"), ("Hexagon", 2, "hex")] {
        let out = format!("{system} cells");
        let r = s
            .run("gp.run", &json!({"tool": "a5Grid", "params": {"system": system, "resolution": res, "area": "World", "output": out}}))
            .unwrap();
        let cells = s.map().layer_by_name(&out).unwrap_or_else(|| panic!("{r}"));
        assert_eq!(cells.dataset.fields[0].name, key);
        assert!(cells.dataset.features.len() > 12, "{system}");
        let by = format!("{system} by cell");
        s.run("gp.run", &json!({"tool": "a5Aggregate", "params": {"system": system, "input": "Cities", "resolution": res, "output": by}}))
            .unwrap();
        assert_eq!(counted(&s, &by), cities, "{system}");
    }
    let plane = |s: &Session, name: &str| s.map().layer_by_name(name).unwrap().dataset.value(0, 3).to_string();
    assert_eq!(plane(&s, "Hexagon cells"), "Web Mercator");
    // On an equal-area map the hexagons are laid on its plane: no city is near a pole, so every
    // one is counted, in a cell the projection can draw.
    s.run("map.projection", &json!({"type": "mollweide"})).unwrap();
    let r = s
        .run(
            "gp.run",
            &json!({"tool": "a5Aggregate", "params": {"system": "Hexagon", "input": "Cities", "resolution": 6, "output": "moll"}}),
        )
        .unwrap();
    assert!(plane(&s, "moll").contains("ollweide"), "{}", plane(&s, "moll"));
    assert_eq!(counted(&s, "moll"), cities, "{r}");
    // The world on it reaches both poles, where its plane loses the longitude.
    let r = s
        .run(
            "gp.run",
            &json!({"tool": "a5Grid", "params": {"system": "Hexagon", "resolution": 2, "area": "World", "output": "moll world"}}),
        )
        .unwrap();
    assert!(s.map().layer_by_name("moll world").is_some_and(|l| l.dataset.features.len() > 12), "{r}");
    assert!(!r.to_string().contains("85.05"), "{r}");
    // On a map centred on the Pacific the world is cut at the map's edge, 30°W: the same grid as
    // on one centred on Greenwich.
    let mut world_on = |code: &str, out: &str| {
        s.run("map.projection", &json!({"type": code})).unwrap();
        let p = json!({"tool": "a5Grid", "params": {"system": "Hexagon", "resolution": 2, "area": "World", "output": out}});
        let r = s.run("gp.run", &p).unwrap();
        let n = s.map().layer_by_name(out).unwrap_or_else(|| panic!("{code}: {r}")).dataset.features.len();
        assert!(n > 12, "{code}: {r}");
        n
    };
    assert_eq!(world_on("equirectangular", "eqc 0"), world_on("equirectangular +lon_0=150", "eqc 150"));
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    s.run(
        "gp.run",
        &json!({"tool": "a5Aggregate", "params": {"system": "Hexagon", "input": "Cities", "resolution": 6, "output": "globe"}}),
    )
    .unwrap();
    assert_eq!(plane(&s, "globe"), "Web Mercator");
    assert!(s.run("gp.run", &json!({"tool": "a5Grid", "params": {"system": "H3", "resolution": 7, "area": "World"}})).is_err());
}

/// `map.projection` takes ESRI codes (#213): South America Albers, the issue's regional map.
#[test]
fn esri_projection_codes() {
    let mut s = world();
    s.run("map.goToXY", &json!({"lon": -60.0, "lat": -15.0, "scale": 20_000_000})).unwrap();
    let r = s.run("map.projection", &json!({"type": "esri:102033"})).unwrap();
    assert_eq!(r["projection"], "ESRI:102033");
    assert_eq!(r["label"], "ESRI:102033");
    let c = s.map().center_lonlat();
    assert!((c.x + 60.0).abs() < 1e-6 && (c.y + 15.0).abs() < 1e-6, "{c:?}");
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap().len() > 1000);
    let json = serde_json::to_string(&s.project).unwrap();
    assert_eq!(Project::from_json(&json).unwrap().map().projection.code(), "ESRI:102033");
    // A code that isn't an ESRI projected system RustGIS draws (a Hammer–Aitoff PROJ can't write
    // as a PROJ string) is refused, and the map keeps its projection.
    let e = s.run("map.projection", &json!({"type": "ESRI:54044"})).unwrap_err();
    assert!(e.contains("ESRI:54044"), "{e}");
    assert_eq!(s.map().projection.code(), "ESRI:102033");
    // ESRI's Web Mercator is the default map.
    assert_eq!(s.run("map.projection", &json!({"type": "ESRI:102100"})).unwrap()["projection"], "mercator");
}

/// Presets take a central meridian, and the conics their standard parallels too (#517). The map
/// keeps them, and a bad value changes nothing.
#[test]
fn projection_presets_take_parameters() {
    let mut s = world();
    let r = s.run("map.projection", &json!({"type": "robinson", "lon_0": 150})).unwrap();
    assert_eq!(r["projection"], "robinson +lon_0=150");
    assert_eq!(r["label"], "Robinson (lon_0=150)");
    // Without a type, the values go to the map's own preset. A code with them, as typed, is the same.
    s.run("map.projection", &json!({"lon_0": -20})).unwrap();
    assert_eq!(s.map().projection.code(), "robinson +lon_0=-20");
    s.run("map.projection", &json!({"type": "Albers Equal Area Conic +lat_2=-35 +lon_0=-55 +lat_1=-5"})).unwrap();
    assert_eq!(s.map().projection.code(), "albers +lon_0=-55 +lat_1=-5 +lat_2=-35");
    s.run("map.projection", &json!({"lat_1": 0})).unwrap();
    assert_eq!(s.map().projection.code(), "albers +lon_0=-55 +lat_1=0 +lat_2=-35");
    // The preset's own value drops out.
    s.run("map.projection", &json!({"type": "robinson", "lon_0": 0})).unwrap();
    assert_eq!(s.map().projection.code(), "robinson");
    // Out of range, a parameter the preset doesn't take, not a number, parameters on a code or on
    // Web Mercator, and parallels that make no cone: refused, and the map keeps its projection.
    s.run("map.projection", &json!({"type": "robinson", "lon_0": 150})).unwrap();
    for bad in [
        json!({"lon_0": 200}),
        json!({"lat_1": 10}),
        json!({"lon_0": "east"}),
        json!({"type": "EPSG:3035", "lon_0": 10}),
        json!({"type": "mercator", "lon_0": 10}),
        json!({"type": "robinson +lon_0=999"}),
        json!({"type": "albers", "lat_1": -30, "lat_2": 30}),
    ] {
        assert!(s.run("map.projection", &bad).is_err(), "{bad}");
        assert_eq!(s.map().projection.code(), "robinson +lon_0=150", "{bad}");
    }
    // Saved with the map, and drawn.
    let json = serde_json::to_string(&s.project).unwrap();
    assert_eq!(Project::from_json(&json).unwrap().map().projection.code(), "robinson +lon_0=150");
    let png = rustgis_engine::cmd::share::map_png(&mut s, Some(400.0), Some(300.0), None).unwrap();
    assert!(png.len() > 1000);
}

#[test]
fn vn2000_projection_command_and_project_persistence() {
    let mut s = world();
    // Explicit prefixed province syntax works and canonicalizes to the preset
    s.run("map.projection", &json!({"type": "vn2000:danang"})).unwrap();
    assert_eq!(s.map().projection.code(), "vn2000tm3 +lon_0=107.75");
    assert_eq!(s.map().projection.label(), "VN-2000 / TM-3 (Vietnam) (lon_0=107.75)");

    // Capital Hanoi on central meridian 105.0 drops redundant parameter
    s.run("map.projection", &json!({"type": "vn2000:hanoi"})).unwrap();
    assert_eq!(s.map().projection.code(), "vn2000tm3");
    assert_eq!(s.map().projection.label(), "VN-2000 / TM-3 (Vietnam)");

    // UTM zones work
    s.run("map.projection", &json!({"type": "vn2000Utm48"})).unwrap();
    assert_eq!(s.map().projection.code(), "vn2000Utm48");
    assert_eq!(s.map().projection.label(), "VN-2000 / UTM zone 48N");

    s.run("map.projection", &json!({"type": "vn2000Utm49"})).unwrap();
    assert_eq!(s.map().projection.code(), "vn2000Utm49");
    assert_eq!(s.map().projection.label(), "VN-2000 / UTM zone 49N");

    // Bare province names and "vietnam" are rejected in strict command context
    for bare in ["danang", "vinh", "hanoi", "hue", "hcm", "vietnam"] {
        assert!(s.run("map.projection", &json!({"type": bare})).is_err(), "{bare}");
    }
    // Ambiguous bare VN-2000 is rejected
    for bare in ["vn2000", "VN-2000", "VN2000"] {
        let err = s.run("map.projection", &json!({"type": bare})).unwrap_err();
        assert!(err.contains("ambiguous"), "{bare}: {err}");
    }

    // Set a provincial TM-3 projection and verify project save and reload
    s.run("map.projection", &json!({"type": "VN-2000 / Đà Nẵng"})).unwrap();
    assert_eq!(s.map().projection.code(), "vn2000tm3 +lon_0=107.75");
    let text = serde_json::to_string(&s.project).unwrap();

    // Reload project from serialized JSON text
    let mut s2 = world();
    s2.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(s2.map().projection.code(), "vn2000tm3 +lon_0=107.75");
    assert_eq!(s2.map().projection.label(), "VN-2000 / TM-3 (Vietnam) (lon_0=107.75)");
}

/// A map in NAD27 (EPSG:26717), whose most accurate datum transformation needs a grid RustGIS
/// doesn't have yet: the session says so once, naming the system, however often it draws.
#[test]
fn a_missing_datum_grid_is_said_once() {
    let mut s = world();
    let said = |s: &Session| s.notices.iter().filter(|n| n.text.starts_with("EPSG:26717:") && n.text.contains("grid")).count();
    s.run("map.projection", &json!({"type": "EPSG:26717"})).unwrap();
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(200.0), Some(150.0), None).unwrap().len() > 100);
    s.run("map.zoomIn", &json!({})).unwrap();
    assert_eq!(said(&s), 1, "{:?}", s.notices);
    assert!(rustgis_engine::cmd::share::map_png(&mut s, Some(200.0), Some(150.0), None).unwrap().len() > 100);
    s.run("map.zoomOut", &json!({})).unwrap();
    assert_eq!(said(&s), 1, "once");
    // An export to NAD27 longitude/latitude says it too, though nothing in the project is in it.
    let mut s = world();
    let dir = std::env::temp_dir().join(format!("rustgis-engine-nad27-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("cities.gpkg");
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": path, "crs": "EPSG:4267"})).unwrap();
    let nad27 = s.notices.iter().filter(|n| n.text.starts_with("EPSG:4267:") && n.text.contains("grid")).count();
    assert_eq!(nad27, 1, "{:?}", s.notices);
    std::fs::remove_dir_all(&dir).ok();
    // WGS 84's UTM has nothing to say.
    let mut s = world();
    s.run("map.projection", &json!({"type": "EPSG:32617"})).unwrap();
    s.run("map.zoomIn", &json!({})).unwrap();
    assert!(s.notices.iter().all(|n| !n.text.starts_with("EPSG:32617:")), "{:?}", s.notices);
}

/// Data added in a system without its grid is said in full once and, read in its own system, not
/// again; a tool run in the background, whose conversions run on its own thread, is said by
/// `gp.finish` applying it: the second through the same system gets the short line. A clean
/// system gets none.
#[test]
fn a_missing_datum_grid_is_a_loss_of_each_add_and_background_tool_converting_through_it() {
    use rustgis_analysis::control::Control;
    use rustgis_engine::cmd::gp::{tool_complete, tool_start};
    let approximated = |s: &Session, mark| {
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedTransformation))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    let dir = std::env::temp_dir().join(format!("rustgis-engine-grid-add-tool-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    std::fs::write(dir.join("sites.csv"), "name,longitude,latitude,v\nA,-81.0,28.0,1\nB,-80.8,28.2,2\nC,-81.2,28.3,3\n").unwrap();
    std::fs::write(dir.join("utm.csv"), "name,x,y,v\nA,500000,3100000,1\nB,520000,3120000,2\n").unwrap();
    let mut s = new_session(Project::default());
    let add = |s: &mut Session, file: &str, name: &str, x: &str, y: &str, crs: &str| {
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path(file), "name": name, "x": x, "y": y, "crs": crs})).unwrap();
        approximated(s, mark)
    };
    let first = add(&mut s, "sites.csv", "nad27", "longitude", "latitude", "EPSG:4267");
    assert!(first.len() == 1 && first[0].starts_with("EPSG:4267: "), "{first:?}");
    // Read again: its places are only checked in longitude/latitude, not converted, so not again.
    assert_eq!(add(&mut s, "sites.csv", "again", "longitude", "latitude", "EPSG:4267"), Vec::<String>::new());
    assert_eq!(add(&mut s, "utm.csv", "utm", "x", "y", "EPSG:32617"), Vec::<String>::new());
    let tool = |s: &mut Session, crs: &str| {
        let run = tool_start(s, "idwInterpolation", &json!({"input": "nad27", "field": "v", "pixelSize": 2000.0, "crs": crs})).unwrap();
        let id = run.id;
        let done = std::thread::spawn(move || run.run(&Control::new())).join().unwrap();
        tool_complete(s, id, done).unwrap();
        let mark = s.notice_mark();
        s.run("gp.finish", &json!({"id": id})).unwrap();
        approximated(s, mark)
    };
    // Made in NAD27's UTM from NAD27 longitude/latitude: the new system said in full, then each
    // later run through it says it again.
    let first = tool(&mut s, "EPSG:26717");
    assert_eq!(first.iter().filter(|t| t.contains("needs a grid")).count(), 1, "{first:?}");
    let second = tool(&mut s, "EPSG:26717");
    assert!(second.len() == 1 && second[0].ends_with("as said before"), "{second:?}");
    // From a clean layer to a clean system: none.
    let run =
        tool_start(&mut s, "idwInterpolation", &json!({"input": "utm", "field": "v", "pixelSize": 2000.0, "crs": "EPSG:32617"})).unwrap();
    let id = run.id;
    let done = std::thread::spawn(move || run.run(&Control::new())).join().unwrap();
    tool_complete(&mut s, id, done).unwrap();
    let mark = s.notice_mark();
    s.run("gp.finish", &json!({"id": id})).unwrap();
    assert_eq!(approximated(&s, mark), Vec::<String>::new());
    std::fs::remove_dir_all(&dir).ok();
}

/// Measuring converts nothing, so it notes nothing (#4565): in systems without their grid, a raster
/// added again (its extent measured in longitude/latitude), XY Table To Point's check of each place,
/// and a layout's frame (the map's scale and centre) give no loss. An export that converts the
/// points still does.
#[test]
fn measuring_through_a_system_without_its_grid_is_no_loss() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-engine-grid-measure-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    let z: Vec<f32> = (0..100).map(|i| i as f32).collect();
    let cells = [
        ("nad27.tif", 4267, GeoTransform { origin_x: -81.2, origin_y: 28.3, pixel_width: 0.03, pixel_height: -0.03 }),
        ("utm27.tif", 26717, GeoTransform { origin_x: 480_000.0, origin_y: 3_130_000.0, pixel_width: 2000.0, pixel_height: -2000.0 }),
    ];
    for (name, epsg, gt) in cells {
        let crs = Crs::from_epsg(epsg).unwrap();
        let r = Raster::new(name, 10, 10, vec![z.clone()], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
        std::fs::write(dir.join(name), geotiff::write(&r, 0).unwrap()).unwrap();
    }
    std::fs::write(dir.join("xy.csv"), "name,east,north\na,-100.5,40.2\nb,-99.1,41.0\n").unwrap();
    let mut s = new_session(Project::default());
    let run = |s: &mut Session, cmd: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(cmd, &p).unwrap();
        s.notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(LossCode::ApproximatedTransformation))
            .map(|n| n.text.clone())
            .collect::<Vec<_>>()
    };
    let none = Vec::<String>::new();
    // The first add says its system in full, as #4118 keeps it.
    let first = run(&mut s, "layer.addData", json!({"path": path("nad27.tif"), "name": "nad27.tif"}));
    assert!(first.len() == 1 && first[0].contains("EPSG:4267") && first[0].contains("needs a grid"), "nad27.tif: {first:?}");
    // The second file's first add: its system said in full, or already said (writing the files
    // above used it), never the short line of a conversion made again.
    let utm = run(&mut s, "layer.addData", json!({"path": path("utm27.tif"), "name": "utm27.tif"}));
    assert!(utm.iter().all(|t| t.contains("EPSG:26717") && t.contains("needs a grid")), "utm27.tif: {utm:?}");
    for (file, _, _) in cells {
        let again = run(&mut s, "layer.addData", json!({"path": path(file), "name": format!("{file} again")}));
        assert_eq!(again, none, "{file} again");
    }
    run(&mut s, "layer.addData", json!({"path": path("xy.csv"), "name": "t"}));
    let xy = json!({"tool": "xyTableToPoint", "params": {"input": "t", "x": "east", "y": "north", "crs": "EPSG:4267", "output": "p27"}});
    assert_eq!(run(&mut s, "gp.run", xy), none, "xyTableToPoint");
    let out = run(&mut s, "share.exportLayer", json!({"layer": "p27", "path": path("p27.gpkg"), "crs": "EPSG:4326"}));
    assert!(out.len() == 1 && out[0].ends_with("as said before"), "export: {out:?}");
    run(&mut s, "map.projection", json!({"type": "EPSG:26717"}));
    assert_eq!(run(&mut s, "layout.new", json!({"name": "L", "template": "blank"})), none, "layout.new blank");
    assert_eq!(run(&mut s, "layout.addFrame", json!({})), none, "layout.addFrame");
    assert_eq!(run(&mut s, "layout.addFrame", json!({})), none, "layout.addFrame again");
    assert_eq!(run(&mut s, "layout.new", json!({"name": "M", "template": "map"})), none, "layout.new map");
    std::fs::remove_dir_all(&dir).ok();
}

/// A Shaded Relief drawn from a band holding values outside the range of a land elevation (an
/// undeclared no-data of -32768, a height of 65535, a depth of a bathymetry) says so and names
/// them, without calling a depth a no-data, once: not again at a change of its light. A clean band,
/// or one whose no-data is declared, says nothing (#3151).
#[test]
fn shaded_relief_names_values_outside_a_land_elevation() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-relief-values-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    for (name, head, corner, said) in [
        ("hole.asc", "", "-32768", Some("as low as -32768")),
        ("high.asc", "", "65535", Some("as high as 65535")),
        ("deep.asc", "", "-10900", Some("as low as -10900")),
        ("clean.asc", "", "818", None),
        ("declared.asc", "NODATA_value -32768\n", "-32768", None),
    ] {
        let path = dir.join(name);
        let grid =
            format!("ncols 3\nnrows 3\nxllcorner 10\nyllcorner 40\ncellsize 0.001\n{head}812 815 {corner}\n809 811 814\n806 808 810\n");
        std::fs::write(&path, grid).unwrap();
        let id = s.run("layer.addData", &json!({"path": path})).unwrap()["layer"].as_u64().unwrap();
        let mark = s.notice_mark();
        s.run("raster.symbology", &json!({"layer": id, "type": "shadedRelief"})).unwrap();
        let notice = s.notices_since(mark).iter().find(|n| n.text.contains("holds values outside")).map(|n| n.text.clone());
        match said {
            Some(values) => {
                let notice = notice.unwrap_or_else(|| panic!("{name}: {:?}", s.notices_since(mark)));
                assert!(notice.contains(values) && notice.contains("Check DEM (checkDem)"), "{notice}");
                // A depth is real: the notice names it as one, and the undeclared no-data apart from it.
                assert!(
                    notice.contains("Depths, as in a bathymetry, are real") && notice.contains("a no-data the file doesn't declare"),
                    "{notice}"
                );
            }
            None => assert_eq!(notice, None, "{name}"),
        }
        // A change of the relief's light says nothing again.
        let mark = s.notice_mark();
        s.run("raster.symbology", &json!({"layer": id, "type": "shadedRelief", "azimuth": 270})).unwrap();
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("holds values outside")), "{name}");
        // Another symbology says nothing of it.
        let mark = s.notice_mark();
        s.run("raster.symbology", &json!({"layer": id, "type": "stretch"})).unwrap();
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("holds values outside")), "{name}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A texture outside 0 to 1 in a project file (written by hand) is set to the nearest the command
/// takes and said, naming the layer and its map; one within needs nothing said.
#[test]
fn a_texture_outside_its_range_in_a_file_is_set_and_said() {
    let mut fixture: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/shaded_relief_texture.rgis")).unwrap();
    let opened = |fixture: &Value| {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("rustgis-relief-range-{}-{nanos}.rgis", std::process::id()));
        std::fs::write(&path, fixture.to_string()).unwrap();
        let mut s = new_session(Project::default());
        let done = s.run("project.open", &json!({"path": path.display().to_string()}));
        let _ = std::fs::remove_file(&path);
        // A fixture that fails to open says why, rather than a NaN texture and no notice.
        done.unwrap();
        let texture = match s.map().layers.iter().find_map(|l| l.raster.as_ref()).map(|r| &r.style.renderer) {
            Some(rustgis_map::RasterRenderer::ShadedRelief { texture, .. }) => *texture,
            _ => f64::NAN,
        };
        (texture, s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("texture")).collect::<Vec<_>>())
    };
    assert_eq!(opened(&fixture), (0.65, Vec::<String>::new()));
    fixture["maps"][0]["layers"][0]["raster"]["style"]["renderer"]["ShadedRelief"]["texture"] = json!(2.5);
    assert_eq!(
        opened(&fixture),
        (
            1.0,
            vec![
                "dem in Map (2.5, now 1): its Shaded Relief's texture was outside 0 to 1, so it is set to the nearest it can be"
                    .to_string()
            ]
        )
    );
    fixture["maps"][0]["layers"][0]["raster"]["style"]["renderer"]["ShadedRelief"]["texture"] = json!(-0.5);
    assert_eq!(opened(&fixture).0, 0.0, "below 0, none");
}

/// An export draws the rock on steep slopes: a grey relief whose east half is a 63° wall turns
/// red there with a red rock, and keeps the same pixels on the flat west half.
#[test]
fn an_export_draws_the_rock_on_steep_slopes() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = world();
    // 41 cells of 30 m a side: flat to column 20, then rising 60 m a cell eastward.
    let wall: Vec<f32> = (0..41 * 41).map(|i| ((i % 41 - 20).max(0) * 60) as f32).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 7_000_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let r = Raster::new("wall", 41, 41, vec![wall], gt, Crs::from_epsg(31983).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "wall", rustgis_map::RasterLayer::from_bytes(r, "wall.tif".to_string(), bytes))
        .unwrap();
    s.run("layer.zoomTo", &json!({"layer": "wall"})).unwrap();
    let drawn = |s: &mut Session, rock: Value| {
        s.run("raster.symbology", &json!({"layer": "wall", "type": "shadedRelief", "grey": true, "azimuth": 270, "rock": rock})).unwrap();
        let png = rustgis_engine::cmd::share::map_png(s, Some(200.0), Some(200.0), None).unwrap();
        rustgis_engine::render::decode_png(&png).unwrap()
    };
    let plain = drawn(&mut s, json!(false));
    let rocky = drawn(&mut s, json!({"from": 10, "to": 20, "color": "#FF0000"}));
    let px = |p: &tiny_skia::Pixmap, x: u32| p.pixel(x, 100).map(|c| [c.red(), c.green(), c.blue()]).unwrap();
    // The flat west half: the same grey. The wall: grey without the rock, red with it.
    assert_eq!(px(&rocky, 70), px(&plain, 70));
    let ([r0, g0, b0], [r1, g1, b1]) = (px(&plain, 130), px(&rocky, 130));
    assert!(r0 == g0 && g0 == b0 && r0 > 0, "a grey wall: {:?}", [r0, g0, b0]);
    assert!(r1 > 0 && g1 == 0 && b1 == 0, "a red wall: {:?}", [r1, g1, b1]);
}

/// An export draws the sky a pit hides: its floor darker with `sky` 1 than with 0, the ground
/// around it (which sees the whole sky) the same. The first export with the sky, from a cold
/// cache, waits for the grid: it is the same image as one drawn once the grid is kept.
#[test]
fn an_export_draws_the_sky_a_pit_hides_and_waits_for_it() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = world();
    // A round pit 16 cells across and 400 m deep, in flat ground 41 cells of 30 m a side.
    let pit: Vec<f32> =
        (0..41 * 41).map(|i| if f64::from(i % 41 - 20).hypot(f64::from(i / 41 - 20)) <= 8.0 { -400.0 } else { 0.0 }).collect();
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 7_000_000.0, pixel_width: 30.0, pixel_height: -30.0 };
    let r = Raster::new("pit", 41, 41, vec![pit], gt, Crs::from_epsg(31983).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "pit", rustgis_map::RasterLayer::from_bytes(r, "pit.tif".to_string(), bytes)).unwrap();
    s.run("layer.zoomTo", &json!({"layer": "pit"})).unwrap();
    let drawn = |s: &mut Session, sky: f64| {
        s.run("raster.symbology", &json!({"layer": "pit", "type": "shadedRelief", "grey": true, "sky": sky})).unwrap();
        let png = rustgis_engine::cmd::share::map_png(s, Some(200.0), Some(200.0), None).unwrap();
        rustgis_engine::render::decode_png(&png).unwrap()
    };
    let open = drawn(&mut s, 0.0);
    let cold = drawn(&mut s, 1.0);
    let ready = drawn(&mut s, 1.0);
    assert!(cold.data() == ready.data(), "the first export waited for the sky");
    let red = |p: &tiny_skia::Pixmap, x: u32, y: u32| p.pixel(x, y).unwrap().red();
    // The pit's floor, in the middle, sees less sky; flat ground well outside it, all of it.
    assert!(red(&cold, 100, 100) < red(&open, 100, 100), "{} vs {}", red(&cold, 100, 100), red(&open, 100, 100));
    assert_eq!(red(&cold, 170, 100), red(&open, 170, 100));
}

#[test]
fn every_tool_survives_an_environment_extent() {
    // An extent holding some features, and one holding none, with every tool and junk params.
    for extent in [json!([0, 40, 20, 55]), json!([-179.9, -89, -179.8, -88.9])] {
        for t in rustgis_analysis::tools().filter(|t| !rustgis_analysis::is_external(t)) {
            let mut s = world();
            s.run("gp.env", &json!({"extent": extent})).unwrap();
            for params in [json!({"input": "Countries"}), json!({"input": "Cities", "distance": 1e9, "clip": "Countries"})] {
                let _ = s.run("gp.run", &json!({"tool": t.id, "params": params}));
            }
            let _ = s.run("info.project", &Value::Null);
        }
    }
    let mut s = world();
    s.run("gp.env", &json!({"extent": [-179.9, -89, -179.8, -88.9]})).unwrap();
    let e = s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 10}})).unwrap_err();
    assert!(e.contains("inside the environment"), "{e}");
}

#[test]
fn clipboard_copies_cuts_and_pastes_features() {
    let mut s = world();
    assert!(s.run("edit.copy", &Value::Null).is_err(), "nothing selected");
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Paris'"})).unwrap();
    let r = s.run("edit.copy", &Value::Null).unwrap();
    assert_eq!(r["copied"], 1);
    let text = r["text"].as_str().unwrap().to_string();
    assert!(text.contains("Paris"));
    // Into the same layer, then as a new layer, then from GeoJSON text.
    let n = s.map().layer_by_name("Cities").unwrap().dataset.features.len();
    s.run("edit.paste", &json!({"layer": "Cities"})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().dataset.features.len(), n + 1);
    assert!(s.run("edit.paste", &json!({"layer": "Countries"})).is_err(), "points don't go in polygons");
    let r = s.run("edit.pasteSpecial", &json!({"name": "Copied"})).unwrap();
    assert_eq!(r["pasted"], 1);
    assert_eq!(s.map().layer_by_name("Copied").unwrap().dataset.features.len(), 1);
    s.run("edit.pasteSpecial", &json!({"text": text, "name": "FromText"})).unwrap();
    assert!(s.map().layer_by_name("FromText").is_some());
    assert!(s.run("edit.paste", &json!({"layer": "Cities", "text": "not json"})).is_err());
    // Cut removes the features.
    s.run("select.byAttributes", &json!({"layer": "Cities", "where": "name = 'Paris'"})).unwrap();
    let cut = s.run("edit.cut", &Value::Null).unwrap();
    assert_eq!(cut["copied"], 2);
    assert_eq!(s.map().layer_by_name("Cities").unwrap().dataset.features.len(), n - 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().dataset.features.len(), n + 1);
    // The sample layers live in the project, not in files.
    assert!(s.run("layer.copyPath", &json!({"layer": "Cities"})).is_err());
}

#[test]
fn popup_modes_choose_what_identify_reports() {
    let mut s = world();
    let at = json!({"lon": 2.35, "lat": 48.85, "tolerancePx": 5});
    let top = s.run("identify", &at).unwrap();
    assert_eq!(top["layer"], "Cities");
    s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
    let all = s.run("identify", &at).unwrap();
    let layers: Vec<&str> = all["results"].as_array().unwrap().iter().map(|r| r["layer"].as_str().unwrap()).collect();
    assert_eq!(layers, ["Cities", "Countries"]);
    s.run("map.popupMode", &json!({"mode": "selectedInContents"})).unwrap();
    s.run("layer.select", &json!({"layer": "Countries"})).unwrap();
    assert_eq!(s.run("identify", &at).unwrap()["layer"], "Countries");
    s.run("map.popupMode", &json!({"mode": "none"})).unwrap();
    assert!(s.run("identify", &at).unwrap().is_null());
    assert!(s.run("map.popupMode", &json!({"mode": "bogus"})).is_err());
    // The mode is saved with the project.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("\"popup_mode\":\"None\""));
}

#[test]
fn identify_reports_every_overlapping_feature() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut s = world();
    // Two buoys on one spot of the South Atlantic, far from any country, under a float.
    let spot = || Some(Geometry::Point(rustgis_geom::Coord::new(-20.0, -30.0)));
    let mut d = Dataset::new("Buoys", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for n in [1, 2] {
        d.push(spot(), vec![V::Int(n)]);
    }
    let id = u64::from(s.map_mut().add_dataset(d));
    let mut d = Dataset::new("Floats", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    d.push(spot(), vec![V::Int(1)]);
    let float = u64::from(s.map_mut().add_dataset(d));
    let at = json!({"lon": -20.0, "lat": -30.0, "tolerancePx": 5});
    let rows = |v: &Value| {
        v["results"].as_array().unwrap().iter().map(|r| (r["layerId"].as_u64().unwrap(), r["row"].as_u64().unwrap())).collect::<Vec<_>>()
    };
    // Topmost: every feature of the top layer with one; both buoys, the one drawn on top first (#232).
    assert_eq!(rows(&s.run("identify", &at).unwrap()), [(float, 0)]);
    s.run("layer.visibility", &json!({"layer": "Floats", "visible": false})).unwrap();
    let top = s.run("identify", &at).unwrap();
    assert_eq!(rows(&top), [(id, 1), (id, 0)]);
    assert_eq!(top["row"], 1);
    // Each result carries its feature id, to find the feature again after a streamed read.
    assert_eq!(top["results"][0]["fid"], 2);
    assert_eq!(top["results"][1]["fid"], 1);
    s.run("layer.visibility", &json!({"layer": "Floats", "visible": true})).unwrap();
    s.run("map.popupMode", &json!({"mode": "visible"})).unwrap();
    assert_eq!(rows(&s.run("identify", &at).unwrap()), [(float, 0), (id, 1), (id, 0)]);
    // Selectable: every selectable layer, not only the top one.
    s.run("map.popupMode", &json!({"mode": "selectable"})).unwrap();
    assert_eq!(rows(&s.run("identify", &at).unwrap()), [(float, 0), (id, 1), (id, 0)]);
    s.run("layer.selectable", &json!({"layer": "Floats", "on": false})).unwrap();
    assert_eq!(rows(&s.run("identify", &at).unwrap()), [(id, 1), (id, 0)]);
    // A definition query hides one.
    s.run("layer.definitionQuery", &json!({"layer": "Buoys", "where": "n = 1"})).unwrap();
    assert_eq!(rows(&s.run("identify", &at).unwrap()), [(id, 0)]);
}

#[test]
fn label_size_stays_within_what_text_symbol_shows() {
    // Labeling › Text Symbol offers the range `labels.style` accepts (#457): 72 pt is kept, and
    // anything outside is brought back to the nearest end.
    let mut s = world();
    let size = |s: &Session| s.map().layers.iter().find(|l| l.name == "Countries").map(|l| f64::from(l.labels.default.size));
    for (given, kept) in [(72.0, 72.0), (100.0, 72.0), (1.0, 4.0)] {
        s.run("labels.style", &json!({"layer": "Countries", "size": given})).unwrap();
        assert_eq!(size(&s), Some(kept), "size {given}");
    }
    let range = rustgis_map::symbology::LABEL_SIZE;
    assert_eq!((*range.start(), *range.end()), (4.0, 72.0));
}

#[test]
fn label_range_placement_lock_and_convert() {
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Countries", "on": true})).unwrap();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 50.0, "scale": 20_000_000})).unwrap();
    let view = |s: &Session| View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let count = |s: &mut Session| {
        let v = view(s);
        rustgis_engine::render::render(s.map_mut(), &v).unwrap().labels.len()
    };
    let placed = count(&mut s);
    assert!(placed > 5);
    // Out beyond 1:5,000,000: no labels at 1:20,000,000.
    s.run("labels.scaleRange", &json!({"layer": "Countries", "min": 5_000_000})).unwrap();
    let n = count(&mut s);
    assert!(n < placed, "{n} < {placed}");
    s.run("labels.scaleRange", &json!({"layer": "Countries", "clear": true})).unwrap();
    assert_eq!(count(&mut s), placed);
    s.run("labels.distanceRange", &json!({"layer": "Countries", "farthest": 1000})).unwrap();
    assert!(count(&mut s) < placed);
    s.run("labels.distanceRange", &json!({"layer": "Countries", "farthest": null})).unwrap();
    assert!(s.run("labels.scaleRange", &json!({"layer": "Countries", "min": -4})).is_err());
    // Pause hides every label; unplaced labels are reported when asked for.
    s.run("labels.pause", &json!({"on": true})).unwrap();
    assert_eq!(count(&mut s), 0);
    s.run("labels.pause", &json!({"on": false})).unwrap();
    s.run("labels.viewUnplaced", &json!({"on": true})).unwrap();
    let v = view(&s);
    let r = rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    assert!(!r.unplaced.is_empty() && r.unplaced.iter().all(|l| l.color == rustgis_engine::render::UNPLACED));
    s.run("labels.viewUnplaced", &json!({"on": false})).unwrap();
    // Placement moves labels.
    s.run("labels.placement", &json!({"layer": "Cities", "position": "right"})).unwrap();
    assert_eq!(s.map().layer_by_name("Cities").unwrap().labels.default.placement, rustgis_engine::map::LabelPlacement::Right);
    assert!(s.run("labels.placement", &json!({"position": "sideways"})).is_err());
    // Lock keeps the labelled set as the map moves.
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let locked = count(&mut s);
    assert!(s.map().label_lock.is_some());
    s.run("map.zoomOut", &Value::Null).unwrap();
    assert!(count(&mut s) <= locked);
    s.run("labels.lock", &json!({"on": false})).unwrap();
    count(&mut s);
    assert!(s.map().label_lock.is_none());
    // Convert makes an annotation layer and turns the source's labels off; its labels stay on
    // their points, even when the source's classes had the other places on (#1011: refused for
    // polygons by labels.placement, but a project file may have it).
    s.run("labels.class.add", &json!({"layer": "Countries", "name": "Big", "where": "pop_est > 100000000"})).unwrap();
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    let labels = &mut s.map_mut().layer_mut(countries).unwrap().labels;
    labels.default.other_positions = true;
    labels.classes.iter_mut().for_each(|c| c.other_positions = true);
    let r = s.run("labels.convert", &json!({"layer": "Countries"})).unwrap();
    assert!(r["annotations"].as_u64().unwrap() > 100);
    let a = s.map().layer_by_name("Countries Annotation").unwrap();
    assert!(a.labels.enabled && a.labels.default.field == "TEXT");
    assert!(!a.labels.default.other_positions && !a.labels.classes.is_empty());
    assert!(a.labels.classes.iter().all(|c| !c.other_positions), "every class's, not only Default's");
    assert!(!s.map().layer_by_name("Countries").unwrap().labels.enabled);
}

/// A label class's font is set by its family name, installed here or not (the project may be
/// drawn on a machine that has it), and cleared with a blank one; `labels.fonts` lists the
/// installed families.
#[test]
fn labels_take_a_font_by_family_name() {
    let mut s = world();
    let font = |s: &Session| s.map().layer_by_name("Cities").unwrap().labels.default.font.clone();
    s.run("labels.style", &json!({"layer": "Cities", "font": " Liberation Sans Narrow "})).unwrap();
    assert_eq!(font(&s).as_deref(), Some("Liberation Sans Narrow"));
    // Drawn in the label font where it isn't installed, without fail.
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    let v = rustgis_engine::render::View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    s.run("labels.style", &json!({"layer": "Cities", "size": 12})).unwrap();
    assert!(font(&s).is_some(), "other settings leave it");
    s.run("labels.style", &json!({"layer": "Cities", "font": ""})).unwrap();
    assert_eq!(font(&s), None);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(font(&s).is_some(), "undoes");
    let listed = s.run("labels.fonts", &json!({"search": "zzz-no-such-family"})).unwrap();
    assert_eq!(listed["fonts"], json!([]));
    assert!(s.run("labels.fonts", &json!({})).unwrap()["fonts"].is_array());
}

/// `labels.move` takes a row, as `read_features` gives it, or a feature's id, not both; it answers
/// with the feature moved and its label, and says when the map doesn't draw it there (#3391).
#[test]
fn labels_move_takes_a_row_names_the_label_and_says_when_hidden() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let l = s.map().layer(id).unwrap();
    let field = l.labels.default.field.clone();
    let fi = l.dataset.fields.iter().position(|f| f.name == field).unwrap();
    let f = &l.dataset.features[3];
    let (fid, name) = (f.id, f.attrs[fi].to_string());
    assert_ne!(fid, 3, "the row and the id differ");
    let others = format!("\"{field}\" <> '{}'", name.replace('\'', "''"));
    let moved = |s: &Session| s.map().layer(id).unwrap().labels.default.moved.clone();
    let hidden = |s: &Session, mark| s.notices_since(mark).iter().any(|n: &rustgis_engine::Notice| n.text.contains("won't show"));
    let mark = s.notice_mark();
    let r = s.run("labels.move", &json!({"layer": id, "row": 3, "to": [1, 2]})).unwrap();
    assert_eq!(r, json!({"feature": fid, "label": name}));
    assert_eq!(moved(&s), vec![rustgis_map::symbology::MovedLabel { id: fid, at: [1.0, 2.0] }]);
    assert!(!hidden(&s, mark), "drawn: no notice");
    // By its id, the same answer.
    let r = s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [1, 3]})).unwrap();
    assert_eq!(r, json!({"feature": fid, "label": name}));
    // Both, neither, or a row that isn't one: refused, nothing changed.
    for bad in [
        json!({"row": 3, "feature": fid, "to": [1, 1]}),
        json!({"to": [1, 1]}),
        json!({"row": 1_000_000, "to": [1, 1]}),
        json!({"row": -1, "to": [1, 1]}),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!(id);
        assert!(s.run("labels.move", &p).is_err(), "{bad}");
    }
    assert_eq!(moved(&s)[0].at, [1.0, 3.0]);
    // A row of a layer that isn't there: the layer's error, not the row's.
    let error = s.run("labels.move", &json!({"layer": "No Such Layer", "row": 3, "to": [1, 1]})).unwrap_err();
    assert!(error.contains("No Such Layer") && !error.contains("loaded rows"), "{error}");
    // Left out by the definition query: moved, and said.
    s.run("layer.definitionQuery", &json!({"layer": id, "where": others})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "row": 3, "to": [1, 4]})).unwrap();
    let said = format!("feature {fid} isn't drawn (the definition query leaves it out); its label is moved but won't show");
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{:?}", s.notices_since(mark));
    assert_eq!(moved(&s)[0].at, [1.0, 4.0], "kept");
    s.run("layer.definitionQuery", &json!({"layer": id, "where": ""})).unwrap();
    // Left out by its label class's where.
    s.run("labels.class.add", &json!({"layer": id, "name": "Others", "where": others})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "class": "Others", "row": 3, "to": [1, 5]})).unwrap();
    assert!(
        s.notices_since(mark).iter().any(|n| n.text
            == format!("the label of feature {fid} won't show (label class Others's where leaves it out); it is moved all the same")),
        "{:?}",
        s.notices_since(mark)
    );
    // Put back: nothing to say.
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "class": "Others", "row": 3, "to": null})).unwrap();
    assert!(!hidden(&s, mark));
    // A where reading the map's scale is read at it: drawn at 1:5000, nothing said.
    s.run("map.goToXY", &json!({"lon": 0, "lat": 0, "scale": 5000})).unwrap();
    s.run("labels.class.add", &json!({"layer": id, "name": "Near", "where": "@map_scale > 1000"})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "class": "Near", "row": 3, "to": [1, 5]})).unwrap();
    assert!(!hidden(&s, mark), "{:?}", s.notices_since(mark));
    // Labels by a text expression: the text the map shows, not the field's value.
    s.run("labels.by", &json!({"layer": id, "text": format!("\"{field}\" || '!'")})).unwrap();
    let r = s.run("labels.move", &json!({"layer": id, "row": 3, "to": [1, 6]})).unwrap();
    assert_eq!(r["label"], json!(format!("{name}!")));
    // One giving no text there: no label.
    s.run("labels.by", &json!({"layer": id, "text": "' '"})).unwrap();
    let r = s.run("labels.move", &json!({"layer": id, "row": 3, "to": [1, 7]})).unwrap();
    assert_eq!(r["label"], Value::Null);
}

/// A streamed window cannot discard saved moves for off-window features to make space at the cap.
#[test]
fn moved_labels_preserve_off_window_features_at_the_cap() {
    use rustgis_map::symbology::{MAX_MOVED_LABELS, MovedLabel};
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let fid = s.map().layer(id).unwrap().dataset.features.first().unwrap().id;
    let layer = s.map_mut().layer_mut(id).unwrap();
    layer.dataset.windowed = true;
    layer.labels.default.moved = (0..MAX_MOVED_LABELS).map(|i| MovedLabel { id: 1_000_000 + i as u64, at: [1.0, 1.0] }).collect();
    let error = s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [2, 2]})).unwrap_err();
    assert!(error.contains("at most"), "{error}");
    assert_eq!(s.map().layer(id).unwrap().labels.default.moved.len(), MAX_MOVED_LABELS);
    let error = s.run("labels.move", &json!({"layer": id, "feature": u64::MAX, "to": [2, 2]})).unwrap_err();
    assert!(error.contains("not present"), "{error}");
}

/// A class at its most drops the saved moves of features no longer in the layer to make room, and
/// says how many; a class with room drops none and says nothing.
#[test]
fn moved_labels_of_removed_features_make_room_with_a_notice() {
    use rustgis_map::symbology::{MAX_MOVED_LABELS, MovedLabel};
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let fid = s.map().layer(id).unwrap().dataset.features.first().unwrap().id;
    let layer = s.map_mut().layer_mut(id).unwrap();
    layer.labels.default.moved = (0..MAX_MOVED_LABELS).map(|i| MovedLabel { id: 1_000_000 + i as u64, at: [1.0, 1.0] }).collect();
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [2, 2]})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().labels.default.moved.len(), 1);
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("10000 saved label move(s) of features no longer in the layer")));
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [3, 3]})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("dropped to make room")));
}

/// A label moved where the map's projection can't draw it is kept, and said not to be drawn;
/// one moved inside it gets no notice.
#[test]
fn a_label_moved_outside_the_projection_says_so() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let fid = s.map().layer(id).unwrap().dataset.features.first().unwrap().id;
    s.run("map.projection", &json!({"type": "usaAlbers"})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [-100.0, 40.0]})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("isn't drawn")), "inside: no notice");
    let mark = s.notice_mark();
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [12.5, 41.9]})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("outside the area the map's projection")));
    assert_eq!(s.map().layer(id).unwrap().labels.default.moved.len(), 1, "kept");
}

/// Labels are moved by hand by feature id and put back, one class's or all; bad input is refused.
#[test]
fn labels_are_moved_by_command_and_reset() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let fid = s.map().layer(id).unwrap().dataset.features.first().unwrap().id;
    let moved = |s: &Session| s.map().layer(id).unwrap().labels.default.moved.clone();
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [12.5, 41.9]})).unwrap();
    assert_eq!(moved(&s), vec![rustgis_map::symbology::MovedLabel { id: fid, at: [12.5, 41.9] }]);
    // By the class's name too (Default's); again moves it again.
    let name = s.map().layer(id).unwrap().labels.default.name.clone();
    s.run("labels.move", &json!({"layer": id, "class": name, "feature": fid, "to": [13.0, 42.0]})).unwrap();
    assert_eq!(moved(&s).len(), 1);
    // Bad values change nothing.
    for bad in [
        json!({"feature": fid}),
        json!({"feature": "one", "to": [1, 1]}),
        json!({"feature": fid, "to": [1]}),
        json!({"feature": fid, "to": [1, 200]}),
        json!({"feature": fid, "to": ["a", 1]}),
        json!({"feature": fid, "to": [1, 1], "class": "No such class"}),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!(id);
        assert!(s.run("labels.move", &p).is_err(), "{bad}");
    }
    assert_eq!(moved(&s)[0].at, [13.0, 42.0]);
    // Saved with the project's layer, and one undo step a move.
    let saved = serde_json::to_value(&s.map().layer(id).unwrap().labels).unwrap();
    assert_eq!(saved["moved"], json!([{"id": fid, "at": [13.0, 42.0]}]));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(moved(&s)[0].at, [12.5, 41.9]);
    // Put back: one, then all.
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": null})).unwrap();
    assert!(moved(&s).is_empty());
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [1, 1]})).unwrap();
    // A bad "all" is refused, not taken as false.
    assert!(s.run("labels.resetMoved", &json!({"layer": id, "all": "tru"})).is_err());
    assert_eq!(moved(&s).len(), 1);
    s.run("labels.class.add", &json!({"layer": id, "name": "Named"})).unwrap();
    s.run("labels.move", &json!({"layer": id, "class": "Named", "feature": fid, "to": [3, 3]})).unwrap();
    s.run("labels.resetMoved", &json!({"layer": id, "all": true})).unwrap();
    assert!(moved(&s).is_empty());
    assert!(s.map().layer(id).unwrap().labels.class("Named").unwrap().moved.is_empty(), "every class's");
    s.run("labels.class.remove", &json!({"layer": id, "class": "Named"})).unwrap();
    // Locked, a move locks the labels again where they are placed next: the one moved may not
    // have been placed when the lock was taken.
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let v = rustgis_engine::render::View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    assert!(s.map().label_lock.is_some());
    // With nothing moved, Reset Moved changes nothing and the lock holds.
    s.run("labels.resetMoved", &json!({"layer": id, "all": true})).unwrap();
    assert!(s.map().label_lock.is_some(), "a reset with nothing moved keeps the lock");
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [2, 2]})).unwrap();
    assert!(s.map().label_lock.is_none() && s.map().label_display.locked, "locked again, not unlocked");
    // A move to where the label already is changes nothing either.
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    s.run("labels.move", &json!({"layer": id, "feature": fid, "to": [2, 2]})).unwrap();
    assert!(s.map().label_lock.is_some(), "a move that changes nothing keeps the lock");
    // Converted to annotations, a moved label's annotation is where it was put, and the
    // annotations' classes keep none moved (their ids aren't the features').
    s.run("labels.lock", &json!({"on": false})).unwrap();
    let r = s.run("labels.convert", &json!({"layer": id})).unwrap();
    let a = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    // It stays moved there under its new id, so its class's offset doesn't shift it.
    let at = |g: &Option<rustgis_data::Geometry>| match g {
        Some(rustgis_data::Geometry::Point(c)) => Some([c.x, c.y]),
        _ => None,
    };
    let put = a.dataset.features.iter().find(|f| at(&f.geometry) == Some([2.0, 2.0])).expect("the moved one's annotation");
    assert_eq!(a.labels.default.moved, vec![rustgis_map::symbology::MovedLabel { id: put.id, at: [2.0, 2.0] }]);
    // The tool by its code.
    s.run("tool.set", &json!({"tool": "moveLabel"})).unwrap();
    assert_eq!(s.tool, rustgis_engine::Tool::MoveLabel);
}

#[test]
fn labels_show_all_and_take_callouts() {
    // A project file's 0 is off, as the command's is; a length is kept.
    let ds = rustgis_data::Dataset::new("d", rustgis_data::GeometryType::Point, vec![]);
    let mut v = serde_json::to_value(rustgis_map::LabelClass::default_for(&ds)).unwrap();
    for (file, read) in [(json!(0), None), (json!(-3), None), (json!(30), Some(30.0))] {
        v["callout"] = file;
        assert_eq!(serde_json::from_value::<rustgis_map::LabelClass>(v.clone()).unwrap().callout, read);
    }
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Cities").unwrap().labels.default;
        (c.show_all, c.callout)
    };
    assert_eq!(class(&s), (false, None));
    s.run("labels.placement", &json!({"layer": "Cities", "showAll": true})).unwrap();
    assert_eq!(class(&s), (true, None), "no position needed");
    // On: the default length, then one given, kept within range; on again keeps it.
    s.run("labels.placement", &json!({"layer": "Cities", "callout": true})).unwrap();
    assert_eq!(class(&s).1, Some(rustgis_map::symbology::DEFAULT_CALLOUT));
    let adjusted = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("callout length")).count();
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Cities", "callout": 80})).unwrap();
    assert_eq!(class(&s).1, Some(80.0));
    assert_eq!(adjusted(&s, mark), 0, "a length in range says nothing");
    s.run("labels.placement", &json!({"layer": "Cities", "callout": 99999})).unwrap();
    assert_eq!(class(&s).1, Some(500.0), "within its range");
    assert_eq!(adjusted(&s, mark), 1, "and says it was adjusted");
    s.run("labels.placement", &json!({"layer": "Cities", "callout": true})).unwrap();
    assert_eq!(class(&s).1, Some(500.0), "on again keeps its length");
    // Saved with the layer, and read back.
    let saved = serde_json::to_value(&s.map().layer_by_name("Cities").unwrap().labels).unwrap();
    assert_eq!((saved["show_all"].clone(), saved["callout"].clone()), (json!(true), json!(500.0)));
    let back: rustgis_map::symbology::Labeling = serde_json::from_value(saved).unwrap();
    assert_eq!((back.default.show_all, back.default.callout), (true, Some(500.0)));
    // A project file's out-of-range length is brought within range.
    let mut wild = serde_json::to_value(&back).unwrap();
    wild["callout"] = json!(1e9);
    let read: rustgis_map::symbology::Labeling = serde_json::from_value(wild).unwrap();
    assert_eq!(read.default.callout, Some(500.0));
    // Off, three ways; bad values change nothing.
    for off in [json!(false), json!(0), json!(null)] {
        s.run("labels.placement", &json!({"layer": "Cities", "callout": 40})).unwrap();
        s.run("labels.placement", &json!({"layer": "Cities", "callout": off})).unwrap();
        assert_eq!(class(&s).1, None, "{off}");
    }
    for bad in [json!({"callout": "long"}), json!({"callout": -5}), json!({"showAll": "yes"})] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        assert!(s.run("labels.placement", &p).is_err(), "{bad}");
    }
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(class(&s), (true, Some(40.0)), "undoes");
}

/// A label class's halo takes its own colour and width, and its letters a spacing; blank and null
/// go back to the automatic colour and the thin halo, and other settings leave them.
#[test]
fn labels_take_a_halo_colour_and_width_and_letter_spacing() {
    use rustgis_map::Rgba;
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Cities").unwrap().labels.default;
        (c.halo_color, c.halo_width, c.spacing)
    };
    assert_eq!(class(&s), (None, None, 0.0));
    let mark = s.notice_mark();
    s.run("labels.style", &json!({"layer": "Cities", "haloColor": "#FFEE00", "haloWidth": 1.42, "spacing": "0.5"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("ignores")), "every key is read");
    assert_eq!(class(&s), (Some(Rgba::rgb(0xFF, 0xEE, 0)), Some(1.42), 0.5));
    s.run("labels.style", &json!({"layer": "Cities", "size": 12})).unwrap();
    assert_eq!(class(&s), (Some(Rgba::rgb(0xFF, 0xEE, 0)), Some(1.42), 0.5), "other settings leave them");
    s.run("labels.style", &json!({"layer": "Cities", "haloWidth": 99, "spacing": -99})).unwrap();
    assert_eq!(class(&s), (Some(Rgba::rgb(0xFF, 0xEE, 0)), Some(10.0), -5.0), "within their ranges");
    s.run("labels.style", &json!({"layer": "Cities", "haloColor": "", "haloWidth": null})).unwrap();
    assert_eq!(class(&s), (None, None, -5.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(class(&s), (Some(Rgba::rgb(0xFF, 0xEE, 0)), Some(10.0), -5.0), "undoes");
    s.run("labels.style", &json!({"layer": "Cities", "haloColor": null})).unwrap();
    assert_eq!(class(&s).0, None);
    for bad in [
        json!({"haloColor": "pink"}),
        json!({"haloColor": 7}),
        json!({"haloWidth": "wide"}),
        json!({"spacing": null}),
        json!({"spacing": [1]}),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        assert!(s.run("labels.style", &p).is_err(), "{bad}");
    }
}

/// A label class takes wrapping and its lines' alignment with its text symbol, and a repeat along
/// lines with its placement; junk is refused, numbers kept within their ranges, each change undoes
/// and the project keeps them.
#[test]
fn labels_take_wrapping_and_a_repeat_along_lines() {
    use rustgis_map::layout::TextAlign;
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Rivers").unwrap().labels.default;
        (c.wrap_char.clone(), c.wrap_length, c.line_align, c.repeat, c.placement)
    };
    let placement = class(&s).4;
    assert_eq!(class(&s), (None, 0, TextAlign::Left, None, placement));
    let mark = s.notice_mark();
    s.run("labels.style", &json!({"layer": "Rivers", "wrapChar": " ", "wrapLength": "12", "lineAlign": "CENTER"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": 144})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("ignores")), "every key is read");
    assert_eq!(class(&s), (Some(" ".into()), 12, TextAlign::Center, Some(144.0), placement), "a repeat alone keeps the position");
    // Within their ranges; none again.
    s.run("labels.style", &json!({"layer": "Rivers", "wrapChar": "abcdefghijk", "wrapLength": 1e9})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": 0.5})).unwrap();
    let c = class(&s);
    assert_eq!((c.0.as_deref(), c.1, c.3), (Some("abcdefgh"), rustgis_map::symbology::MAX_WRAP_LENGTH, Some(10.0)));
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": 1e9})).unwrap();
    assert_eq!(class(&s).3, Some(10_000.0));
    s.run("labels.style", &json!({"layer": "Rivers", "wrapChar": "", "wrapLength": 0})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": null})).unwrap();
    assert_eq!((class(&s).0, class(&s).1, class(&s).3), (None, 0, None));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(class(&s).3, Some(10_000.0), "undoes");
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": 0})).unwrap();
    assert_eq!(class(&s).3, None, "0 is none");
    for bad in [
        json!({"wrapChar": 7}),
        json!({"wrapLength": -3}),
        json!({"wrapLength": "long"}),
        json!({"lineAlign": "justify"}),
        json!({"lineAlign": 1}),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Rivers");
        assert!(s.run("labels.style", &p).is_err(), "{bad}");
    }
    for bad in [json!({"repeat": -5}), json!({"repeat": "often"}), json!({"repeat": [1]})] {
        let mut p = bad.clone();
        p["layer"] = json!("Rivers");
        assert!(s.run("labels.placement", &p).is_err(), "{bad}");
    }
    // Kept with the project.
    s.run("labels.style", &json!({"layer": "Rivers", "wrapChar": "/", "lineAlign": "right"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "repeat": 200})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let reopened = new_session(serde_json::from_str(&text).unwrap());
    assert_eq!(class(&reopened), class(&s));
}

/// A line's label class takes an overrun: held to its range, null unsets it, junk is refused and
/// an out of range one in a project is said on opening.
#[test]
fn labels_take_an_overrun() {
    let mut s = world();
    let overrun = |s: &Session| s.map().layer_by_name("Rivers").unwrap().labels.default.overrun;
    for (given, kept) in [(json!(40), Some(40.0)), (json!(0), Some(0.0)), (json!(1e9), Some(200.0)), (json!(null), None)] {
        s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "overrun": given})).unwrap();
        assert_eq!(overrun(&s), kept, "{given}");
    }
    assert!(s.notices.iter().any(|n| n.text.starts_with("Rivers: overrun 1e9 points adjusted to 200")), "{:?}", s.notices);
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "overrun": "far"})).is_err());
    s.run("labels.placement", &json!({"layer": "Rivers", "overrun": 30})).unwrap();
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Cities", "overrun": 5})).unwrap();
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.starts_with("Cities: overrun kept, but it does nothing")), "{said:?}");
    s.run("labels.placement", &json!({"layer": "Cities", "overrun": null})).unwrap();
    // Kept with the project, which requires `label-overrun`; the fixture reads back as saved.
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-overrun"]));
    let fixture = new_session(Project::from_json(include_str!("../../../../schema/fixtures/label_overrun.rgis")).unwrap());
    assert!(!fixture.notices.iter().any(|n| n.text.contains("overrun")), "{:?}", fixture.notices);
    assert_eq!(fixture.map().layer_by_name("rios").unwrap().labels.default.overrun, Some(30.0));
    let saved = serde_json::to_string(&s.project).unwrap();
    assert_eq!(overrun(&new_session(Project::from_json(&saved).unwrap())), Some(30.0));
    let damaged = saved.replace("\"overrun\":30.0", "\"overrun\":900.0");
    let opened = new_session(Project::from_json(&damaged).unwrap());
    assert!(opened.notices.iter().any(|n| n.text.contains("1 label overrun(s) out of range")), "{:?}", opened.notices);
    assert_eq!(overrun(&opened), Some(200.0));
    // An annotation's labels aren't along a line: they keep none.
    let r = s.run("labels.convert", &json!({"layer": "Rivers"})).unwrap();
    let id = u32::try_from(r["layer"].as_u64().unwrap()).unwrap();
    assert!(s.map().layers.iter().any(|l| l.id == id && l.labels.in_order().all(|c| c.overrun.is_none())), "{r}");
    s.run("edit.undo", &Value::Null).unwrap();
    // Unset, the project needs nothing again; undo brings it back.
    s.run("labels.placement", &json!({"layer": "Rivers", "overrun": null})).unwrap();
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(overrun(&s), Some(30.0));
}

/// A line's label class takes a distance from the line (#1187): alone it keeps the position, it is
/// held to its range, 0 and null put the label back on the line, junk is refused, it undoes and the
/// project keeps it.
#[test]
fn labels_take_a_distance_from_the_line() {
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Rivers").unwrap().labels.default;
        (c.line_offset, c.placement)
    };
    let placement = class(&s).1;
    assert_eq!(class(&s), (0.0, placement));
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Rivers", "lineOffset": 4})).unwrap();
    assert_eq!(class(&s), (4.0, placement), "a distance alone keeps the position");
    s.run("labels.placement", &json!({"layer": "Rivers", "lineOffset": "-2.5"})).unwrap();
    assert_eq!(class(&s).0, -2.5, "below the line");
    s.run("labels.placement", &json!({"layer": "Rivers", "lineOffset": 200})).unwrap();
    // Kept on a class not placed along its line, which each call says (#2639), and nothing of its
    // range.
    let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said.iter().all(|t| t.starts_with("Rivers: lineOffset kept, but")), "{said:?}");
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Rivers", "lineOffset": 1e9})).unwrap();
    assert_eq!(class(&s).0, 200.0, "within its range");
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        said.iter().any(|t| t == "Rivers: lineOffset 1e9 points adjusted to 200 (a label sits at most 200 points above or below its line)"),
        "and says where, in short: {said:?}"
    );
    s.run("labels.placement", &json!({"layer": "Rivers", "lineOffset": null})).unwrap();
    assert_eq!(class(&s).0, 0.0, "null is on the line");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(class(&s).0, 200.0, "undoes");
    s.run("labels.placement", &json!({"layer": "Rivers", "lineOffset": 0})).unwrap();
    assert_eq!(class(&s).0, 0.0, "0 is on the line");
    for bad in [json!({"lineOffset": "above"}), json!({"lineOffset": [1]}), json!({"lineOffset": true})] {
        let mut p = bad.clone();
        p["layer"] = json!("Rivers");
        assert!(s.run("labels.placement", &p).is_err(), "{bad}");
    }
    // Kept with the project.
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "lineOffset": -6})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let reopened = new_session(serde_json::from_str(&text).unwrap());
    assert_eq!(class(&reopened), (-6.0, rustgis_map::LabelPlacement::Curved));
}

/// A line label fitted to its line (#2265): `fit` and the class's own abbreviations are set alone,
/// null clears them, junk is refused, and the project keeps them (unreadable ones read as none).
#[test]
fn line_labels_fit_their_line_with_a_word_list() {
    use rustgis_map::symbology::LabelFit;
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Rivers").unwrap().labels.default;
        (c.fit, c.abbreviations.clone())
    };
    assert_eq!(class(&s), (LabelFit::Off, Default::default()));
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "fit": "auto"})).unwrap();
    assert_eq!(class(&s).0, LabelFit::Auto);
    s.run("labels.placement", &json!({"layer": "Rivers", "abbreviations": {"Creek": "Cr.", "Córrego": "Cór."}})).unwrap();
    assert_eq!(class(&s).0, LabelFit::Auto, "a word list alone keeps fit");
    assert_eq!(class(&s).1.get("Córrego").map(String::as_str), Some("Cór."));
    for bad in [
        json!({"fit": "spread"}),
        json!({"fit": true}),
        json!({"abbreviations": ["Creek"]}),
        json!({"abbreviations": {"Creek": 3}}),
        json!({"abbreviations": {"Mill Creek": "M. Cr."}}),
        json!({"abbreviations": {"Creek": " "}}),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Rivers");
        assert!(s.run("labels.placement", &p).is_err(), "{bad}");
    }
    let text = serde_json::to_string(&s.project).unwrap();
    assert_eq!(class(&new_session(serde_json::from_str(&text).unwrap())), class(&s), "kept with the project");
    let mut damaged: Value = serde_json::from_str(&text).unwrap();
    let labels = &mut damaged["maps"][0]["layers"][0]["labels"];
    (labels["fit"], labels["abbreviations"]) = (json!("sideways"), json!({"Creek": 1, "Fork": "Fk.", "a b": "c"}));
    let loaded = Project::from_json(&damaged.to_string()).unwrap();
    let c = &loaded.maps[0].layers[0].labels.default;
    assert_eq!((c.fit, c.abbreviations.len()), (LabelFit::Off, 1), "{:?}", c.abbreviations);
    s.run("labels.placement", &json!({"layer": "Rivers", "fit": null, "abbreviations": null})).unwrap();
    assert_eq!(class(&s), (LabelFit::Off, Default::default()));
}

/// Opening a project says how many label classes it cut or dropped: a name over the length a
/// class keeps, a class with no name or the name of one before it, and the classes past the cap;
/// classes that read as written say nothing.
#[test]
fn opening_says_which_label_classes_it_cut_or_dropped() {
    let mut s = world();
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let said = |v: &Value| {
        let s = new_session(Project::from_json(&v.to_string()).unwrap());
        s.notices.iter().filter(|n| n.text.contains("label class")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    // Each notice's loss code, by a part of its text (#4599).
    let code = |v: &Value, part: &str| {
        let s = new_session(Project::from_json(&v.to_string()).unwrap());
        s.notices.iter().find(|n| n.text.contains(part)).and_then(|n| n.loss())
    };
    let clean: Value = serde_json::from_str(&text).unwrap();
    assert!(said(&clean).is_empty(), "{:?}", said(&clean));
    let mut damaged = clean.clone();
    let cities = damaged["maps"][0]["layers"].as_array_mut().unwrap().iter_mut().find(|l| l["name"] == "Cities").unwrap();
    let classes = cities["labels"]["classes"].as_array_mut().unwrap();
    let mut long = classes[0].clone();
    long["name"] = json!("x".repeat(101));
    let mut repeat = classes[0].clone();
    repeat["name"] = json!("BIG");
    classes.push(long);
    classes.push(repeat);
    let loaded = Project::from_json(&damaged.to_string()).unwrap();
    let kept = &loaded.maps[0].layer_by_name("Cities").unwrap().labels.classes;
    assert_eq!(kept.len(), 2, "the repeat is dropped");
    let notes = said(&damaged);
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("1 label class name(s) longer than 100 characters cut")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("1 label class(es) with no name, or the name of an earlier class")), "{notes:?}");
    assert_eq!(code(&damaged, "longer than 100 characters cut"), Some(rustgis_data::loss::LossCode::ChangedCut));
    assert_eq!(code(&damaged, "with no name, or the name of an earlier class"), Some(rustgis_data::loss::LossCode::ChangedRepaired));
    let classes =
        damaged["maps"][0]["layers"].as_array_mut().unwrap().iter_mut().find(|l| l["name"] == "Cities").unwrap()["labels"]["classes"]
            .as_array_mut()
            .unwrap();
    let template = classes[0].clone();
    classes.truncate(1);
    for i in 0..rustgis_map::symbology::MAX_LABEL_CLASSES + 2 {
        let mut c = template.clone();
        c["name"] = json!(format!("c{i}"));
        classes.push(c);
    }
    let notes = said(&damaged);
    assert!(notes.iter().any(|n| n.contains("3 label class(es) past the 64 a layer holds dropped")), "{notes:?}");
    assert_eq!(code(&damaged, "past the 64 a layer holds"), Some(rustgis_data::loss::LossCode::DroppedOverLimit));
}

/// Opening a project says how many label expressions it dropped for length: a reader keeps none
/// past the query bound, and the rest of the class still reads. The dropped expressions are a
/// counted loss, with its code.
#[test]
fn opening_says_which_label_expressions_it_dropped() {
    let project = Project::from_json(include_str!("../../../../schema/fixtures/label_expression_length.rgis")).unwrap();
    let layer = &project.maps[0].layers[0];
    assert!(layer.labels.default.by.is_empty(), "{:?}", layer.labels.default.by);
    assert_eq!(layer.labels.classes.len(), 2, "the named classes are kept");
    assert!(layer.labels.classes[0].by.is_empty(), "{:?}", layer.labels.classes[0].by);
    // 4,000 characters in 11,996 bytes: past the bound in bytes, not in characters, so kept.
    let wide = layer.labels.classes[1].by.text.as_deref().unwrap_or_default();
    assert_eq!((wide.chars().count(), wide.len()), (4000, 11996));
    let saved = serde_json::to_string(&project).unwrap();
    let s = new_session(project);
    let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("label expression")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("3 label expression(s) longer than 10000 characters dropped"), "{said:?}");
    assert!(said[0].text.ends_with("; shorten each to 10000 characters or fewer"), "{said:?}");
    assert_eq!(said[0].loss(), Some(rustgis_data::loss::LossCode::DroppedOverLimit));
    // A class the reader drops for another reason (here a repeated name) is said by that notice,
    // not counted again as an expression dropped for length.
    let mut repeated: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/label_expression_length.rgis")).unwrap();
    let classes = repeated["maps"][0]["layers"][0]["labels"]["classes"].as_array_mut().unwrap();
    let mut again = classes[0].clone();
    again["by"] = json!({"angle": "x".repeat(rustgis_data::query::MAX_LEN + 1)});
    classes.push(again);
    let s = new_session(Project::from_json(&repeated.to_string()).unwrap());
    let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("label expression")).collect();
    assert!(said.len() == 1 && said[0].text.contains("3 label expression(s)"), "{said:?}");
    // What was kept saves and reopens saying nothing: the expression within the bound is no loss.
    let s = new_session(Project::from_json(&saved).unwrap());
    assert!(!s.notices.iter().any(|n| n.text.contains("label expression")), "{:?}", s.notices);
    assert!(s.losses_given().is_empty(), "{:?}", s.losses_given());
}

/// A `LabelBy` also reads from a positional array: an over-long expression there is counted
/// as one, matching the reader's `serde_json::Value` form.
#[test]
fn opening_says_an_over_long_expression_in_a_positional_label_by() {
    let mut project: Value = serde_json::from_str(&serde_json::to_string(&world().project).unwrap()).unwrap();
    let long = "x".repeat(rustgis_data::query::MAX_LEN + 1);
    project["maps"][0]["layers"][0]["labels"]["by"] = json!([long, "1", null, null]);
    let s = new_session(Project::from_json(&project.to_string()).unwrap());
    let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("label expression")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].text.contains("1 label expression(s) longer than 10000 characters dropped"), "{said:?}");
    assert!(said[0].text.ends_with("; shorten each to 10000 characters or fewer"), "{said:?}");
    // A six-element array doesn't read as a class: it must not stop the project opening, and each
    // over-long expression the reader drops with it is counted, wherever it stands.
    project["maps"][0]["layers"][0]["labels"]["by"] = json!([long, "1", null, null, "extra", long]);
    let s = new_session(Project::from_json(&project.to_string()).unwrap());
    let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("label expression")).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|n| n.text.contains("2 label expression(s) longer than 10000 characters dropped")), "{said:?}");
    assert!(said.iter().any(|n| n.text.contains("2 label expression(s) in a list of more than 4 entries dropped")), "{said:?}");
    assert!(said.iter().any(|n| n.text.ends_with("; cut each list to 4 entries or fewer")), "{said:?}");
    // The loss-codes guide gives the same limits as these notices.
    let guide = include_str!("../../../../docs/user-guide/loss-codes.md").split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(guide.contains("shorten it to 10,000 characters or fewer, or cut its list to at most four entries"), "loss-codes.md");
    assert!(said.iter().all(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedOverLimit)), "{said:?}");
}

/// A positional `by` of more than four entries doesn't read as a class: the reader drops every
/// expression in it, the short ones too, and opening counts them (#4053). Four entries or fewer
/// read as written and say nothing; entries that hold no expression are no loss.
#[test]
fn opening_says_a_positional_label_by_of_more_than_four_entries_dropped_its_expressions() {
    let mut s = world();
    s.run("labels.class.add", &json!({"layer": "Cities", "name": "Big", "where": "pop_max > 5000000"})).unwrap();
    let base: Value = serde_json::from_str(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let cities = base["maps"][0]["layers"].as_array().unwrap().iter().position(|l| l["name"] == "Cities").unwrap();
    let said = |project: &Value| {
        let s = new_session(Project::from_json(&project.to_string()).unwrap());
        s.notices.iter().filter(|n| n.text.contains("label expression")).cloned().collect::<Vec<_>>()
    };
    let by_default = |by: Value| {
        let mut p = base.clone();
        p["maps"][0]["layers"][cities]["labels"]["by"] = by;
        p
    };
    let by_class = |by: Value| {
        let mut p = base.clone();
        p["maps"][0]["layers"][cities]["labels"]["classes"][0]["by"] = by;
        p
    };
    let code = Some(rustgis_data::loss::LossCode::DroppedOverLimit);
    // The Default class and a named class: each expression in the list is counted, wherever it stands.
    for project in
        [by_default(json!(["upper(name)", "12", null, "'red'", "extra"])), by_class(json!(["upper(name)", "12", null, "'red'", "extra"]))]
    {
        let notes = said(&project);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].text.contains("4 label expression(s) in a list of more than 4 entries dropped while opening the project"),
            "{notes:?}"
        );
        assert_eq!(notes[0].loss(), code);
    }
    let loaded = Project::from_json(&by_default(json!(["upper(name)", "12", null, "'red'", "extra"])).to_string()).unwrap();
    assert!(loaded.maps[0].layer_by_name("Cities").unwrap().labels.default.by.is_empty(), "the reader drops the list");
    // Four entries read as the class and say nothing; so does the object form.
    for fine in [json!(["a", "b", "c", "d"]), json!(["a", null, null, null]), json!({"text": "a", "angle": "45"})] {
        let project = by_default(fine.clone());
        assert!(said(&project).is_empty(), "{fine}: {:?}", said(&project));
        let loaded = Project::from_json(&project.to_string()).unwrap();
        assert_eq!(loaded.maps[0].layer_by_name("Cities").unwrap().labels.default.by.text.as_deref(), Some("a"), "{fine}");
    }
    // Five entries that hold no expression lose none.
    let none = by_default(json!(["", " ", null, 3, true]));
    assert!(said(&none).is_empty(), "{:?}", said(&none));
    // A class the reader drops as a repeat of Default's name is said by that notice, not counted here.
    let mut repeated = base.clone();
    let classes = repeated["maps"][0]["layers"][cities]["labels"]["classes"].as_array_mut().unwrap();
    let mut again = classes[0].clone();
    again["name"] = json!("BIG");
    again["by"] = json!(["a", "b", "c", "d", "e"]);
    classes.push(again);
    assert!(said(&repeated).is_empty(), "{:?}", said(&repeated));
    // A long list opens and is counted whole.
    let notes = said(&by_default(Value::Array((0..100_000).map(|i| json!(format!("f{i}"))).collect())));
    assert!(notes.len() == 1 && notes[0].text.contains("100000 label expression(s) in a list of more than 4 entries"), "{notes:?}");
}

/// A project whose label distance from the line is out of range or not a number says so on
/// opening, one notice with a count; in range, 0 or null says nothing (#1187).
#[test]
fn opening_a_project_says_when_a_line_label_distance_is_adjusted() {
    let said = |v: &Value| {
        let s = new_session(Project::from_json(&v.to_string()).unwrap());
        s.notices.iter().filter(|n| n.text.contains("label distance(s) from the line")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let clean: Value = serde_json::to_value(&world().project).unwrap();
    assert!(said(&clean).is_empty());
    for fine in [json!(4.5), json!(-200), json!(0), json!(null)] {
        let mut v = clean.clone();
        v["maps"][0]["layers"][0]["labels"]["line_offset"] = fine.clone();
        assert!(said(&v).is_empty(), "{fine}");
    }
    let mut damaged = clean.clone();
    damaged["maps"][0]["layers"][0]["labels"]["line_offset"] = json!(900);
    damaged["maps"][0]["layers"][1]["labels"]["line_offset"] = json!("above");
    let loaded = Project::from_json(&damaged.to_string()).unwrap();
    assert_eq!(loaded.maps[0].layers[0].labels.default.line_offset, 200.0);
    assert_eq!(loaded.maps[0].layers[1].labels.default.line_offset, 0.0);
    let notes = said(&damaged);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].ends_with("2 label distance(s) from the line out of range or not a number adjusted while opening the project"),
        "{notes:?}"
    );
    // A value changed to one RustGIS uses is `changed.repaired` (#4599).
    let s = new_session(Project::from_json(&damaged.to_string()).unwrap());
    let coded: Vec<_> = s.notices.iter().filter(|n| n.text.contains("label distance(s) from the line")).map(|n| n.loss()).collect();
    assert_eq!(coded, [Some(rustgis_data::loss::LossCode::ChangedRepaired)]);
}

/// A point label class tries the other places round its point when told to (#1011): alone it keeps
/// the position, junk is refused (in it or in the position) and so is turning it on for lines at a
/// position off them, it undoes, the project keeps it, and turning it on or off while the labels
/// are locked locks them again (the places they took no longer stand).
#[test]
fn labels_take_other_positions_round_points() {
    use rustgis_engine::render::View;
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Cities").unwrap().labels.default;
        (c.other_positions, c.placement)
    };
    let placement = class(&s).1;
    assert_eq!(class(&s), (false, placement));
    s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": true})).unwrap();
    assert_eq!(class(&s), (true, placement), "alone it keeps the position");
    s.run("edit.undo", &json!({})).unwrap();
    assert!(!class(&s).0, "undoes");
    for bad in [json!("yes"), json!(1), Value::Null] {
        assert!(s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": bad})).is_err(), "{bad}");
    }
    // A position that isn't a placement name is refused, not dropped for otherPositions; null is
    // none.
    for bad in [json!(123), json!(true), json!(["above"])] {
        assert!(s.run("labels.placement", &json!({"layer": "Cities", "position": bad, "otherPositions": true})).is_err(), "{bad}");
    }
    assert!(!class(&s).0);
    s.run("labels.placement", &json!({"layer": "Cities", "position": null, "otherPositions": false})).unwrap();
    assert_eq!(class(&s), (false, placement), "null is no position");
    // On is refused for a line off its line (along it, see
    // labels_take_other_positions_along_lines; polygons, labels_take_other_positions_in_polygons),
    // off taken anywhere.
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": true})).is_err());
    s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": false})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": true})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(new_session(serde_json::from_str(&text).unwrap()).map().layer_by_name("Cities").unwrap().labels.default.other_positions);
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    assert!(s.map().label_lock.is_some());
    s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": false})).unwrap();
    assert!(s.map().label_lock.is_none(), "turned off: locked again");
    s.run("labels.lock", &json!({"on": true})).unwrap();
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    assert!(s.map().label_lock.is_some());
    s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": true})).unwrap();
    assert!(s.map().label_lock.is_none(), "turned on: locked again");
}

/// Labels converted to annotation while they're locked (#4265): the lock taken before holds none
/// of the annotation's labels, so it would draw none. The labels are locked again where they're
/// placed next, the annotation's with them, and Lock stays on.
#[test]
fn converting_locked_labels_locks_the_annotations_labels_too() {
    use rustgis_engine::render::View;
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("labels.enable", &json!({"layer": cities, "on": true})).unwrap();
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    let held = |s: &Session, layer: u32| s.map().label_lock.as_ref().map(|lock| lock.iter().filter(|(k, _)| k.0 == layer).count());
    assert!(held(&s, cities).is_some_and(|n| n > 0), "the cities' labels are locked");
    let r = s.run("labels.convert", &json!({"layer": cities})).unwrap();
    let annotation = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().label_display.locked, "Lock stays on");
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    assert!(held(&s, annotation).is_some_and(|n| n > 0), "the annotation's labels are locked: {:?}", held(&s, annotation));
    assert_eq!(held(&s, cities), Some(0), "the cities' own labels are off");
}

/// Converted while labels are locked and paused (#4265): a paused frame places no label, so it
/// takes no lock; the first frame drawn after unpausing locks them, the annotation's and the other
/// layers' alike.
#[test]
fn converting_locked_labels_while_paused_locks_them_once_unpaused() {
    use rustgis_engine::render::View;
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    for layer in [cities, countries] {
        s.run("labels.enable", &json!({"layer": layer, "on": true})).unwrap();
    }
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    s.map_mut().label_display.paused = true;
    let annotation = s.run("labels.convert", &json!({"layer": cities})).unwrap()["layer"].as_u64().unwrap() as u32;
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    assert!(s.map().label_lock.is_none(), "no lock taken while paused: {:?}", s.map().label_lock.as_ref().map(Vec::len));
    s.map_mut().label_display.paused = false;
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    let held = |layer: u32| s.map().label_lock.as_ref().map_or(0, |lock| lock.iter().filter(|(k, _)| k.0 == layer).count());
    assert!(held(annotation) > 0 && held(countries) > 0, "annotation {}, countries {}", held(annotation), held(countries));
}

/// A polygon label class tries its pole of inaccessibility when told to (#3268): at any position
/// but curved, and without a guide. A refusal changes nothing, it undoes, the project keeps it, and
/// turning it on or off locks the labels again.
#[test]
fn labels_take_other_positions_in_polygons() {
    use rustgis_engine::render::View;
    let mut s = world();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let on = |s: &Session| s.map().layer(id).unwrap().labels.default.other_positions;
    assert!(!on(&s));
    s.run("labels.placement", &json!({"layer": id, "otherPositions": true})).unwrap();
    assert!(on(&s));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(!on(&s), "undoes");
    for position in ["center", "above", "parallel"] {
        s.run("labels.placement", &json!({"layer": id, "position": position, "otherPositions": true})).unwrap();
        s.run("labels.placement", &json!({"layer": id, "otherPositions": false})).unwrap();
    }
    s.run("labels.placement", &json!({"layer": id, "position": "auto"})).unwrap();
    assert!(s.run("labels.placement", &json!({"layer": id, "position": "curved", "otherPositions": true})).is_err());
    let guide = json!({"layer": "Rivers"});
    assert!(s.run("labels.placement", &json!({"layer": id, "guide": guide, "otherPositions": true})).is_err());
    let class = &s.map().layer(id).unwrap().labels.default;
    assert!(!class.other_positions && class.guide.is_none() && class.placement == rustgis_map::LabelPlacement::Auto, "nothing changes");
    for position in ["curved", "auto"] {
        s.run("labels.placement", &json!({"layer": id, "position": position, "otherPositions": false})).unwrap();
    }
    s.run("labels.placement", &json!({"layer": id, "otherPositions": true})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(on(&new_session(serde_json::from_str(&text).unwrap())));
    s.run("labels.enable", &json!({"layer": id, "on": true})).unwrap();
    let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    // A repeat does nothing on a polygon, so it keeps the lock.
    s.run("labels.lock", &json!({"on": true})).unwrap();
    rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    s.run("labels.placement", &json!({"layer": id, "repeat": 144})).unwrap();
    assert!(s.map().label_lock.is_some(), "a repeat moves no polygon label");
    for turn in [false, true] {
        s.run("labels.lock", &json!({"on": true})).unwrap();
        rustgis_engine::render::render(s.map_mut(), &v).unwrap();
        assert!(s.map().label_lock.is_some());
        s.run("labels.placement", &json!({"layer": id, "otherPositions": turn})).unwrap();
        assert!(s.map().label_lock.is_none(), "turned {turn}: locked again");
    }
}

/// A line label class tries other places along its line when told to (#1187): only placed parallel
/// or curved and without a repeat, judged on what the call leaves, in the class it names. A refusal
/// changes nothing, a later position or repeat keeps the flag, it undoes, the project keeps it, and
/// turning it on or off locks the labels again.
#[test]
fn labels_take_other_positions_along_lines() {
    use rustgis_map::LabelPlacement::{Above, Auto, Curved, Parallel};
    let mut s = world();
    let id = s.map().layer_by_name("Rivers").unwrap().id;
    let class = |s: &Session| {
        let c = &s.map().layer(id).unwrap().labels.default;
        (c.other_positions, c.placement, c.repeat)
    };
    assert_eq!(class(&s), (false, Auto, None));
    // Not at a position off the line, nor with a repeat: each refusal leaves all of the call undone.
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": true})).is_err());
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "position": "above", "otherPositions": true})).is_err());
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "repeat": 144, "otherPositions": true})).is_err());
    assert_eq!(class(&s), (false, Auto, None), "refused: nothing changes");
    // Along the line it's taken, the position given with it counting, and it undoes in one step.
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "otherPositions": true})).unwrap();
    assert_eq!(class(&s), (true, Curved, None));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(class(&s), (false, Auto, None), "undoes");
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "parallel"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": true})).unwrap();
    assert_eq!(class(&s), (true, Parallel, None), "alone it keeps the position");
    // Set on, a later position or repeat keeps it: it does nothing there, and is back on returning.
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "above"})).unwrap();
    assert_eq!(class(&s), (true, Above, None));
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": true})).is_err(), "still refused there");
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "repeat": 144})).unwrap();
    assert_eq!(class(&s), (true, Curved, Some(144.0)));
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": true})).is_err(), "a repeat is in the way");
    // A repeat taken away in the same call counts too.
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": null, "otherPositions": true})).unwrap();
    assert_eq!(class(&s), (true, Curved, None));
    for bad in [json!("yes"), json!(1), Value::Null] {
        assert!(s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": bad})).is_err(), "{bad}");
    }
    // Judged in the class named, not in Default; a class that isn't there is refused.
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "above", "otherPositions": false})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Rivers", "name": "Big"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Rivers", "class": "Big", "position": "curved", "otherPositions": true})).unwrap();
    let labels = &s.map().layer(id).unwrap().labels;
    assert!(labels.classes[0].other_positions && !labels.default.other_positions);
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": true})).is_err(), "Default is off the line");
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "class": "Nope", "otherPositions": true})).is_err());
    assert!(s.run("labels.placement", &json!({"layer": "Rivers", "class": 7, "otherPositions": true})).is_err());
    // The project keeps it.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(new_session(serde_json::from_str(&text).unwrap()).map().layer_by_name("Rivers").unwrap().labels.classes[0].other_positions);
    // Turned on or off, the labels are locked again, with the anchors of their places on the line.
    let key = (id, 0, 0, 0);
    for on in [false, true] {
        s.map_mut().label_lock = Some(vec![(key, rustgis_map::LockedPlace { place: 1, callout: None, lines: 0 })]);
        s.map_mut().label_lock_line_anchors.insert(key, Default::default());
        s.run("labels.placement", &json!({"layer": "Rivers", "class": "Big", "otherPositions": on})).unwrap();
        assert!(s.map().label_lock.is_none() && s.map().label_lock_line_anchors.is_empty(), "{on}: locked again");
    }
}

/// A line's label trying other places off its line has a place on each side, and a lock names the
/// side by the place's number (#1187): the other side, or a distance where there was none, locks
/// the labels again; another distance on the same side keeps the lock, as does any change while
/// the class tries no other places, or on points.
#[test]
fn a_lock_on_a_line_holds_while_its_labels_keep_their_side() {
    let mut s = world();
    let id = s.map().layer_by_name("Rivers").unwrap().id;
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "parallel", "otherPositions": true, "lineOffset": 4})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "otherPositions": true})).unwrap();
    // Locked, the label on the other side of its line; then `p` run.
    let held_after = |s: &mut Session, p: Value| {
        let key = (id, 0, 0, 0);
        s.map_mut().label_lock = Some(vec![(key, rustgis_map::LockedPlace { place: 1, callout: None, lines: 0 })]);
        s.map_mut().label_lock_line_anchors.insert(key, Default::default());
        s.run("labels.placement", &p).unwrap();
        s.map().label_lock.is_some()
    };
    assert!(held_after(&mut s, json!({"layer": "Rivers", "lineOffset": 6})), "the same side, farther");
    assert!(!held_after(&mut s, json!({"layer": "Rivers", "lineOffset": -4})), "the other side");
    assert!(!held_after(&mut s, json!({"layer": "Rivers", "lineOffset": 0})), "on the line");
    assert!(!held_after(&mut s, json!({"layer": "Rivers", "lineOffset": 4})), "off it again");
    assert!(held_after(&mut s, json!({"layer": "Cities", "lineOffset": 4})), "points have no side");
    s.run("labels.placement", &json!({"layer": "Rivers", "otherPositions": false})).unwrap();
    assert!(held_after(&mut s, json!({"layer": "Rivers", "lineOffset": -4})), "no other places: no other side");
}

/// A weight other than 5 saved in a task, a model's step or a script, or in a saved style, also
/// requires `label-weight`: an older reader would run the step, or apply the style, without the
/// weight, saying nothing (#2803). A weight of 5 or null needs nothing: that is what an older
/// reader keeps.
#[test]
fn saved_label_weights_are_required_by_name() {
    let s = world();
    let with_task = |params: Value| {
        let mut project = s.project.clone();
        project.tasks = vec![
            serde_json::from_value(
                json!({"name": "Weigh", "steps": [{"title": "Weigh", "command": "labels.placement", "params": params}]}),
            )
            .unwrap(),
        ];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    for weight in [json!(8), json!(0), json!("8"), json!(5.6)] {
        assert_eq!(with_task(json!({"layer": "Cities", "position": "above", "weight": weight})), Some(json!(["label-weight"])), "{weight}");
    }
    for nothing in [
        json!({"layer": "Cities", "weight": 5}),
        json!({"layer": "Cities", "weight": null}),
        json!({"layer": "Cities", "position": "above"}),
    ] {
        assert_eq!(with_task(nothing.clone()), None, "{nothing}");
    }
    // In a script, too.
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"weight\": 9}"});
    let mut project = s.project.clone();
    project.tasks = vec![
        serde_json::from_value(json!({"name": "Script", "steps": [{"title": "Run", "command": "script.run", "params": script}]})).unwrap(),
    ];
    assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["label-weight"]));
    // A saved style keeps the weight its layer had.
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "weight": 7})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "Heavy"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "weight": 5})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-weight"]));
}

/// A clearance other than 2 saved in a task, a model's step or a script, or in a saved style, also
/// requires `label-clearance`: an older reader would run the step, or apply the style, without
/// it, saying nothing (#2828). A clearance of 2 or null needs nothing: that is what an older
/// reader keeps.
#[test]
fn saved_label_clearances_are_required_by_name() {
    let s = world();
    let with_task = |params: Value| {
        let mut project = s.project.clone();
        project.tasks = vec![
            serde_json::from_value(
                json!({"name": "Clear", "steps": [{"title": "Clear", "command": "labels.placement", "params": params}]}),
            )
            .unwrap(),
        ];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    for clearance in [json!(8), json!(0), json!("8"), json!(2.5), json!(500)] {
        assert_eq!(
            with_task(json!({"layer": "Cities", "position": "above", "clearance": clearance})),
            Some(json!(["label-clearance"])),
            "{clearance}"
        );
    }
    for nothing in [
        json!({"layer": "Cities", "clearance": 2}),
        json!({"layer": "Cities", "clearance": null}),
        json!({"layer": "Cities", "position": "above"}),
    ] {
        assert_eq!(with_task(nothing.clone()), None, "{nothing}");
    }
    // In a script, too.
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"clearance\": 9}"});
    let mut project = s.project.clone();
    project.tasks = vec![
        serde_json::from_value(json!({"name": "Script", "steps": [{"title": "Run", "command": "script.run", "params": script}]})).unwrap(),
    ];
    assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["label-clearance"]));
    // A saved style keeps the clearance its layer had.
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "clearance": 7})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "Roomy"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "clearance": 2})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-clearance"]));
}

/// Removing duplicates saved in a task, a model's step or a script, or in a saved style, also
/// requires `label-duplicates`: an older reader would run the step, or apply the style, without
/// it, saying nothing (#2847). False or null needs nothing: that is what an older reader keeps.
#[test]
fn saved_label_duplicate_removal_is_required_by_name() {
    let s = world();
    let with_task = |params: Value| {
        let mut project = s.project.clone();
        project.tasks = vec![
            serde_json::from_value(
                json!({"name": "Dedupe", "steps": [{"title": "Dedupe", "command": "labels.placement", "params": params}]}),
            )
            .unwrap(),
        ];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    for within in [json!(200), json!("200"), json!(2.5), json!(0), json!(5000)] {
        assert_eq!(
            with_task(json!({"layer": "Cities", "position": "above", "removeDuplicates": within})),
            Some(json!(["label-duplicates"])),
            "{within}"
        );
    }
    for nothing in [
        json!({"layer": "Cities", "removeDuplicates": false}),
        json!({"layer": "Cities", "removeDuplicates": null}),
        json!({"layer": "Cities", "position": "above"}),
    ] {
        assert_eq!(with_task(nothing.clone()), None, "{nothing}");
    }
    // In a script, too.
    let script = json!({"script": "labels.placement {\"layer\": \"Cities\", \"removeDuplicates\": 90}"});
    let mut project = s.project.clone();
    project.tasks = vec![
        serde_json::from_value(json!({"name": "Script", "steps": [{"title": "Run", "command": "script.run", "params": script}]})).unwrap(),
    ];
    assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["label-duplicates"]));
    // A saved style keeps the setting its layer had.
    let mut s = world();
    s.run("labels.placement", &json!({"layer": "Cities", "removeDuplicates": 200})).unwrap();
    s.run("style.new", &json!({"layer": "Cities", "name": "Deduped"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "removeDuplicates": null})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["label-duplicates"]));
}

/// A label class takes an offset with its placement and a background with its text symbol; junk
/// is refused, numbers kept within their ranges, and each change undoes.
#[test]
fn labels_take_an_offset_and_a_background() {
    use rustgis_map::{LabelBackground, Rgba};
    let mut s = world();
    let class = |s: &Session| {
        let c = &s.map().layer_by_name("Cities").unwrap().labels.default;
        (c.placement, c.offset, c.background.clone())
    };
    let (placement, offset, background) = class(&s);
    assert_eq!((offset, background), ([0.0; 2], None));
    // An offset alone keeps the placement; both together set both.
    let mark = s.notice_mark();
    s.run("labels.placement", &json!({"layer": "Cities", "offset": [3, "-2.5"]})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("ignores")), "every key is read");
    assert_eq!((class(&s).0, class(&s).1), (placement, [3.0, -2.5]));
    s.run("labels.placement", &json!({"layer": "Cities", "position": "right", "offset": [1e9, -1e9]})).unwrap();
    assert_eq!((class(&s).0, class(&s).1), (rustgis_map::LabelPlacement::Right, [200.0, -200.0]));
    s.run("labels.placement", &json!({"layer": "Cities", "position": "below"})).unwrap();
    assert_eq!(class(&s).1, [200.0, -200.0], "a position alone keeps the offset");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(class(&s).0, rustgis_map::LabelPlacement::Right, "undoes");
    for bad in [json!({}), json!({"offset": "far"}), json!({"offset": [1]}), json!({"offset": [1, "x"]}), json!({"offset": null})] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        assert!(s.run("labels.placement", &p).is_err(), "{bad}");
    }
    // A background: on (the default's), parts set on it, off.
    s.run("labels.style", &json!({"layer": "Cities", "background": true})).unwrap();
    assert_eq!(class(&s).2, Some(LabelBackground::default()));
    let mark = s.notice_mark();
    let parts = json!({"fill": "#FFEE00", "stroke": "", "strokeWidth": 99, "padding": [2, "1"], "radius": -1});
    s.run("labels.style", &json!({"layer": "Cities", "background": parts})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("ignores")), "every key is read");
    let want = LabelBackground { fill: Some(Rgba::rgb(0xFF, 0xEE, 0)), stroke: None, stroke_width: 10.0, padding: [2.0, 1.0], radius: 0.0 };
    assert_eq!(class(&s).2, Some(want.clone()));
    s.run("labels.style", &json!({"layer": "Cities", "background": {"radius": 1e300}})).unwrap();
    assert_eq!(class(&s).2.map(|b| b.radius), Some(50.0), "past f32's range: the most");
    s.run("labels.style", &json!({"layer": "Cities", "background": {"radius": 3}})).unwrap();
    assert_eq!(class(&s).2, Some(LabelBackground { radius: 3.0, ..want.clone() }), "what isn't given is kept");
    s.run("labels.style", &json!({"layer": "Cities", "background": true})).unwrap();
    assert_eq!(class(&s).2.map(|b| b.radius), Some(3.0), "on again keeps it");
    s.run("labels.style", &json!({"layer": "Cities", "size": 12})).unwrap();
    assert!(class(&s).2.is_some(), "other settings leave it");
    s.run("labels.style", &json!({"layer": "Cities", "background": false})).unwrap();
    assert_eq!(class(&s).2, None);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(class(&s).2.is_some(), "undoes");
    s.run("labels.style", &json!({"layer": "Cities", "background": null})).unwrap();
    assert_eq!(class(&s).2, None);
    // Set on none, the parts go on the default's.
    s.run("labels.style", &json!({"layer": "Cities", "background": {"fill": ""}})).unwrap();
    assert_eq!(class(&s).2, Some(LabelBackground { fill: None, ..LabelBackground::default() }));
    for bad in [
        json!({"background": "box"}),
        json!({"background": 1}),
        json!({"background": {"fill": "pink"}}),
        json!({"background": {"stroke": 7}}),
        json!({"background": {"strokeWidth": "wide"}}),
        json!({"background": {"padding": 2}}),
        json!({"background": {"padding": [2]}}),
        json!({"background": {"radius": null}}),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        assert!(s.run("labels.style", &p).is_err(), "{bad}");
    }
    // The project keeps them.
    s.run("labels.placement", &json!({"layer": "Cities", "offset": [1, 2]})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let reopened = new_session(serde_json::from_str(&text).unwrap());
    assert_eq!(class(&reopened), class(&s));
}

/// A lock names the place round its point a label took by its number among its class's (#1011): a
/// class trying the others locks the labels again when its position changes, not when its offset
/// does; one that doesn't keeps the lock, as before.
#[test]
fn a_change_to_where_point_labels_go_locks_them_again() {
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let draw = |s: &mut Session| {
        let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    };
    draw(&mut s);
    s.run("labels.placement", &json!({"layer": "Cities", "position": "below"})).unwrap();
    assert!(s.map().label_lock.is_some(), "no class tries other places: the lock is kept");
    let id = s.map().layer_by_name("Cities").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().labels.default.other_positions = true;
    s.run("labels.placement", &json!({"layer": "Cities", "offset": [2, 2]})).unwrap();
    assert!(s.map().label_lock.is_some(), "an offset moves every place alike: the lock is kept");
    s.run("labels.placement", &json!({"layer": "Cities", "position": "above"})).unwrap();
    assert!(s.map().label_lock.is_none(), "another position: locked again");
    draw(&mut s);
    assert!(s.map().label_lock.is_some(), "locked on the next frame");
    // A style applied counts its classes' places too.
    s.run("style.new", &json!({"layer": "Cities", "name": "Above"})).unwrap();
    s.run("labels.placement", &json!({"layer": "Cities", "position": "below"})).unwrap();
    draw(&mut s);
    assert!(s.map().label_lock.is_some());
    s.run("style.apply", &json!({"layer": "Cities", "name": "Above"})).unwrap();
    assert!(s.map().label_lock.is_none(), "a style putting the labels elsewhere: locked again");
}

#[test]
fn changing_line_repeat_relocks_alternative_positions() {
    let mut s = world();
    let id = s.map().layer_by_name("Rivers").unwrap().id;
    let c = &mut s.map_mut().layer_mut(id).unwrap().labels.default;
    c.other_positions = true;
    c.placement = rustgis_map::LabelPlacement::Parallel;
    s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace { place: 1, callout: None, lines: 0 })]);
    s.run("labels.placement", &json!({"layer": "Rivers", "repeat": 144})).unwrap();
    assert!(s.map().label_lock.is_none());
}

/// A line class's flag counts for the lock only where it does something (#1187): set but off the
/// line or with a repeat it keeps the lock, as a class without it does; a change to or from the
/// places it has locks the labels again. A layer also holding points keeps its flag in effect.
#[test]
fn a_line_class_flag_with_no_effect_keeps_the_lock() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    let mut s = world();
    let id = s.map().layer_by_name("Rivers").unwrap().id;
    s.run("labels.placement", &json!({"layer": "Rivers", "position": "curved", "otherPositions": true})).unwrap();
    let held = |s: &mut Session, layer: u32, name: &str, change: Value| {
        s.map_mut().label_lock = Some(vec![((layer, 0, 0, 0), rustgis_map::LockedPlace { place: 1, callout: None, lines: 0 })]);
        let mut p = change;
        p["layer"] = json!(name);
        s.run("labels.placement", &p).unwrap();
        s.map().label_lock.is_some()
    };
    assert!(!held(&mut s, id, "Rivers", json!({"position": "parallel"})), "another place along the line");
    assert!(!held(&mut s, id, "Rivers", json!({"position": "above"})), "off the line: its places are gone");
    assert!(s.map().layer(id).unwrap().labels.default.other_positions, "the flag is kept");
    assert!(held(&mut s, id, "Rivers", json!({"position": "below"})), "off the line it does nothing");
    assert!(held(&mut s, id, "Rivers", json!({"repeat": 144})), "nor with a repeat added there");
    assert!(held(&mut s, id, "Rivers", json!({"position": "curved"})), "nor along the line with that repeat");
    assert!(!held(&mut s, id, "Rivers", json!({"repeat": null})), "the repeat gone, its places are back");
    // A layer of lines holding a point: the point's label goes round it at any position, so the
    // command takes the flag there and it counts for the lock.
    let mut d = Dataset::new("Mixed", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![rustgis_data::Value::Text("Spot".into())]);
    let mixed = s.map_mut().add_dataset(d);
    s.run("labels.placement", &json!({"layer": "Mixed", "position": "above", "otherPositions": true})).unwrap();
    assert!(!held(&mut s, mixed, "Mixed", json!({"position": "below"})), "its point's places change");
}

/// A lock names each label by its feature's id, not its row: deleting a feature (the rows after
/// it move up) neither shows a label left out when the lock was taken nor hides one placed (#1046).
#[test]
fn locked_labels_stay_with_their_features_when_rows_move() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::render::View;
    let mut s = world();
    // Three buoys on one spot of the South Atlantic: only the first one's label fits, the shortest
    // of those left (#4826).
    let mut d = Dataset::new("Buoys", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for name in ["Beta", "Alpha", "Gamma"] {
        d.push(Some(Geometry::Point(rustgis_geom::Coord::new(-20.0, -30.0))), vec![V::Text(name.into())]);
    }
    let id = s.map_mut().add_dataset(d);
    s.run("labels.enable", &json!({"layer": "Buoys", "on": true})).unwrap();
    let draw = |s: &mut Session| -> Vec<String> {
        let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        let labels = rustgis_engine::render::render(s.map_mut(), &v).unwrap().labels;
        labels.into_iter().map(|l| l.text).filter(|t| ["Alpha", "Beta", "Gamma"].contains(&t.as_str())).collect()
    };
    assert_eq!(draw(&mut s), ["Beta"]);
    s.run("labels.lock", &json!({"on": true})).unwrap();
    assert_eq!(draw(&mut s), ["Beta"]);
    s.map_mut().layer_mut(id).unwrap().selection = vec![0];
    s.run("edit.delete", &Value::Null).unwrap();
    assert!(draw(&mut s).is_empty(), "Alpha's label wasn't placed when the lock was taken");
    s.run("labels.lock", &json!({"on": false})).unwrap();
    assert_eq!(draw(&mut s), ["Alpha"], "unlocked, Alpha's fits");
    s.run("labels.lock", &json!({"on": true})).unwrap();
    assert_eq!(draw(&mut s), ["Alpha"], "and is locked in turn");
}

/// A feature added after locking has no label, even when it takes the id of a feature deleted
/// since: the lock's entry for that id goes with the feature, and undo brings it back (#1135).
#[test]
fn a_new_feature_doesnt_take_the_locked_label_of_a_deleted_one() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_engine::render::View;
    let mut s = world();
    let mut d = Dataset::new("Places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for (name, lon) in [("Alpha", -30.0), ("Gamma", 30.0)] {
        d.push(Some(Geometry::Point(rustgis_geom::Coord::new(lon, -40.0))), vec![V::Text(name.into())]);
    }
    // The full source id must survive lock placement, pruning and undo on wasm32 too.
    d.features.set_id(0, 1_u64 << 32);
    d.features.set_id(1, (1_u64 << 32) + 1);
    let id = s.map_mut().add_dataset(d);
    let gamma = s.map().layer(id).unwrap().dataset.features[1].id;
    s.run("labels.enable", &json!({"layer": "Places", "on": true})).unwrap();
    let draw = |s: &mut Session| -> Vec<String> {
        let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        let labels = rustgis_engine::render::render(s.map_mut(), &v).unwrap().labels;
        let mut texts: Vec<String> =
            labels.into_iter().map(|l| l.text).filter(|t| ["Alpha", "Alpha 2", "Gamma", "Delta"].contains(&t.as_str())).collect();
        texts.sort();
        texts
    };
    s.run("labels.lock", &json!({"on": true})).unwrap();
    assert_eq!(draw(&mut s), ["Alpha", "Gamma"]);

    // An edit keeps the feature's id, so its label stays locked.
    s.run("edit.setValue", &json!({"layer": "Places", "row": 0, "field": "name", "value": "Alpha 2"})).unwrap();
    assert_eq!(draw(&mut s), ["Alpha 2", "Gamma"]);

    s.map_mut().layer_mut(id).unwrap().selection = vec![1];
    s.run("edit.delete", &Value::Null).unwrap();
    let locked = |s: &Session| s.map().label_lock.as_ref().is_some_and(|k| k.iter().any(|((l, f, ..), _)| *l == id && *f == gamma));
    assert!(!locked(&s), "the lock's entry goes with the feature");
    let delta = json!({"layer": "Places", "geometry": {"type": "Point", "coordinates": [0.0, -40.0]}, "attributes": {"name": "Delta"}});
    s.run("edit.addFeature", &delta).unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.features[1].id, gamma, "the new feature takes the deleted one's id");
    assert_eq!(draw(&mut s), ["Alpha 2"], "and no label, as it wasn't placed when the lock was taken");

    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(locked(&s), "undoing the delete brings the entry back");
    assert_eq!(draw(&mut s), ["Alpha 2", "Gamma"]);

    s.run("edit.redo", &Value::Null).unwrap();
    assert!(!locked(&s), "redoing the delete takes it away again");
    assert_eq!(draw(&mut s), ["Alpha 2"]);
}

/// Deleting a feature removes its saved label move before its id can be reused; undo restores it.
#[test]
fn a_new_feature_doesnt_take_the_moved_label_of_a_deleted_one() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut s = new_session(Project::default());
    let mut data = Dataset::new("Sites", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    data.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![V::Text("Old".into())]);
    let layer = s.map_mut().add_dataset(data);
    s.run("labels.enable", &json!({"layer":layer,"on":true})).unwrap();
    s.run("labels.move", &json!({"layer":layer,"feature":1,"to":[1.0,1.0]})).unwrap();
    s.map_mut().layer_mut(layer).unwrap().selection = vec![0];
    s.run("edit.delete", &Value::Null).unwrap();
    assert!(s.map().layer(layer).unwrap().labels.default.moved.is_empty());
    s.run("edit.addFeature", &json!({"layer":layer,"geometry":{"type":"Point","coordinates":[0.0,0.0]},"attributes":{"name":"New"}}))
        .unwrap();
    assert_eq!(s.map().layer(layer).unwrap().dataset.features[0].id, 1);
    let view = rustgis_engine::render::View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let labels = rustgis_engine::render::render(s.map_mut(), &view).unwrap().labels;
    assert!(labels.iter().any(|l| l.text == "New" && !l.collide.pinned));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.map().layer(layer).unwrap().labels.default.moved_to(1), Some([1.0, 1.0]));
    s.run("edit.redo", &Value::Null).unwrap();
    assert!(s.map().layer(layer).unwrap().labels.default.moved.is_empty());
}

/// Opening a hand-edited project says once per kind what its repair removed, cut or renamed
/// (lists past their limit, repeated or built-in names, bad groups, an unusable projection or
/// tile address, extra attribute values); the sample saved and opened again says nothing.
#[test]
fn opening_projects_reports_repairs() {
    use rustgis_engine::project::MAX_ITEMS;
    use rustgis_map::tiles::{TileKind, TileLayer};
    let clean = serde_json::to_string(&sample::world_project()).unwrap();
    let reopened = new_session(Project::from_json(&clean).unwrap());
    assert!(reopened.notices.is_empty(), "{:?}", reopened.notices);
    let mut p = Project::from_json(&clean).unwrap();
    // A saved name equal to a translation key is still literal project data.
    p.name = "while opening the project".into();
    let m = &mut p.maps[0];
    m.projection = rustgis_map::Projection::Custom("no such projection".into());
    m.groups.push(rustgis_map::LayerGroup::new("No id"));
    m.tiles.push(TileLayer::new("Bad address", TileKind::Raster, "ftp://x/{z}"));
    m.layers[0].dataset.features.edit_rows(|rows| {
        rows[0].attrs.push(rustgis_data::Value::Text("extra".into()));
    });
    let layer = m.layers[0].name.clone();
    let mut v: Value = serde_json::to_value(&p).unwrap();
    v["data_stores"] = (0..=MAX_ITEMS).map(|i| json!({"name": format!("Store {i}"), "path": "/data"})).collect();
    v["notebooks"] = json!([{"name": "Tour"}, {"name": "tour"}]);
    v["ramps"] = json!([{"name": "Ember", "stops": ["#000000", "#ffffff"]}]);
    let opened = new_session(Project::from_json(&v.to_string()).unwrap());
    let said = |text: &str| opened.notices.iter().filter(|n| n.text.contains(text)).count();
    assert_eq!(said("while opening the project"), 7, "{:?}", opened.notices);
    for notice in &opened.notices {
        let translated = notice
            .translated(|key, args| {
                let key = if key == "while opening the project" { "pendant l'ouverture du projet" } else { key };
                args.iter().fold(key.to_string(), |text, (name, value)| text.replace(&format!("{{{name}}}"), value))
            })
            .unwrap();
        assert!(translated.starts_with("while opening the project: "), "the saved project name is never translated");
        assert!(translated.contains("pendant l'ouverture du projet"), "repair timing is translatable");
    }
    assert_eq!(said(&format!("1 data store(s) beyond the {MAX_ITEMS} of each a project holds removed")), 1);
    assert_eq!(said("renamed with a number while opening the project: 1 notebook(s)"), 1);
    assert_eq!(said("1 color ramp(s) named like a built-in ramp renamed with \" (custom)\""), 1);
    assert_eq!(said("1 layer group(s) with no id"), 1);
    assert_eq!(said("1 map(s) with a projection this version can't use drawn in Web Mercator"), 1);
    assert_eq!(said("1 tile layer(s) with an address that can't be used removed while opening the project (\"Bad address\")"), 1);
    assert_eq!(
        said(&format!(
            "1 feature(s) with more attribute values than their layer has fields lost the extra values while opening the project (in \"{layer}\")"
        )),
        1
    );
    // What was repaired is saved repaired: opened again, it says nothing.
    let again = new_session(Project::from_json(&serde_json::to_string(&opened.project).unwrap()).unwrap());
    assert!(again.notices.is_empty(), "{:?}", again.notices);
}

/// Content clamps and invalid group settings report their losses, then reopen quietly once repaired.
#[test]
fn opening_projects_reports_content_cuts_and_changed_group_settings() {
    let clean = serde_json::to_string(&Project::default()).unwrap();
    assert!(new_session(Project::from_json(&clean).unwrap()).notices.is_empty());
    let mut project = Project::default();
    let mut group = rustgis_map::LayerGroup::new("Broken parent");
    group.id = 7;
    group.parent = Some(999);
    group.transparency = 150.0;
    group.min_scale = Some(0.0);
    group.max_scale = Some(-1.0);
    project.maps[0].groups.push(group);
    let mut value = serde_json::to_value(project).unwrap();
    value["reports"] = json!([{
        "name": "Survey", "title": "t".repeat(501), "width": 3000,
        "where": format!("name = '{}'", "x".repeat(2000)),
        "fields": vec!["name"; 65]
    }]);
    value["presentations"] = json!([{"name": "Slides", "width": 3000, "pages": [{
        "title": "View", "notes": "n".repeat(20001), "seconds": 5,
        "kind": {"type": "blank", "text": "", "background": [255, 255, 255, 255]}
    }]}]);
    value["notebooks"] = json!([{"name": "Analysis", "cells": [{
        "kind": "code", "source": "s".repeat(200001), "output": "o".repeat(20001)
    }]}]);
    let opened = new_session(Project::from_json(&value.to_string()).unwrap());
    for message in [
        "2 report or presentation page-size, timing or map-view setting(s)",
        "4 report, presentation or notebook text field(s) shortened",
        "1 report filter(s) shortened to 2000 characters",
        "1 report field(s), group(s), statistic(s), section(s)",
        "3 group transparency or scale-range setting(s)",
        "1 group(s) with an invalid parent moved to the top level",
    ] {
        assert_eq!(opened.notices.iter().filter(|n| n.text.contains(message)).count(), 1, "{message}: {:?}", opened.notices);
    }
    assert_eq!(opened.project.reports[0].where_clause.chars().count(), 2000);
    assert_eq!(opened.project.reports[0].fields.len(), 64);
    assert_eq!(opened.project.notebooks[0].cells[0].output.as_ref().unwrap().len(), 20000);
    let group = &opened.map().groups[0];
    assert_eq!((group.parent, group.transparency, group.min_scale, group.max_scale), (None, 100.0, None, None));
    let again = new_session(Project::from_json(&serde_json::to_string(&opened.project).unwrap()).unwrap());
    assert!(again.notices.is_empty(), "{:?}", again.notices);
}

/// Standalone content imports publish clamp losses after success and leave clean imports quiet.
#[test]
fn imported_items_report_content_cuts() {
    for (command, clean, damaged) in [
        (
            "notebook.open",
            json!({"name": "Analysis", "cells": [{"kind": "code", "source": "", "output": "ok"}]}),
            json!({"name": "Analysis", "cells": [{"kind": "code", "source": "", "output": "o".repeat(20001)}]}),
        ),
        (
            "presentation.import",
            json!({"name": "Slides"}),
            json!({"name": "Slides", "pages": [{"title": "View", "notes": "n".repeat(20001), "seconds": 5,
                "kind": {"type": "blank", "text": "", "background": [255,255,255,255]}}]}),
        ),
        (
            "report.open",
            json!({"name": "Survey", "layer": "Countries"}),
            json!({"name": "Survey", "layer": "Countries", "title": "t".repeat(501), "where": "missing_column = 1",
                "fields": ["missing_column"], "groups": ["missing_group"], "stats": [{"field": "missing_stat", "kind": "sum"}],
                "sort": "missing_sort", "pictureField": "missing_picture", "attachmentsField": "missing_attachment",
                "chart": {"category": "missing_category"}}),
        ),
    ] {
        for (value, expected) in [(clean, 0), (damaged, 1)] {
            let mut s = new_session(sample::world_project());
            s.notices.clear();
            s.run(command, &json!({"text": value.to_string()})).unwrap();
            assert_eq!(
                s.notices.iter().filter(|n| n.text.contains("text field(s) shortened")).count(),
                expected,
                "{command}: {:?}",
                s.notices
            );
            if expected == 0 {
                assert!(s.notices.is_empty(), "{command}: {:?}", s.notices);
            }
            if command == "report.open" && expected == 1 {
                assert_eq!(s.notices.iter().filter(|n| n.text.contains("1 report filter that could not be read")).count(), 1);
                for text in [
                    "1 report column(s) missing",
                    "1 report grouping field(s) missing",
                    "1 report statistic(s)",
                    "4 report sort, picture, attachment or chart setting(s)",
                    "1 report column set(s) replaced",
                ] {
                    assert_eq!(s.notices.iter().filter(|n| n.text.contains(text)).count(), 1, "{text}: {:?}", s.notices);
                }
                let report = s.project.reports.last().unwrap();
                assert!(report.where_clause.is_empty() && report.groups.is_empty() && report.stats.is_empty());
                assert!(
                    report.sort.is_none() && report.picture_field.is_none() && report.attachments_field.is_none() && report.chart.is_none()
                );
                assert_eq!(
                    report.fields,
                    s.map().layer_by_name("Countries").unwrap().dataset.fields.iter().take(64).map(|f| f.name.clone()).collect::<Vec<_>>()
                );
                // The same fitting helper also runs after an existing report changes layer.
                let report = s.project.reports.last_mut().unwrap();
                report.fields = vec!["missing_again".into()];
                report.where_clause = "missing_again = 1".into();
                s.notices.clear();
                s.run("report.update", &json!({"layer": "Countries"})).unwrap();
                assert_eq!(s.notices.iter().filter(|n| n.text.contains("1 report column(s) missing")).count(), 1);
                assert_eq!(s.notices.iter().filter(|n| n.text.contains("1 report filter that could not be read")).count(), 1);
                s.notices.clear();
                s.run("report.update", &json!({"layer": "Countries"})).unwrap();
                assert!(s.notices.is_empty(), "a fitted report stays quiet: {:?}", s.notices);
            }
        }
    }
}

/// What repairing imported maps changed is said as done while importing them, not while opening or
/// checking the project: maps from a project file, and a single map file alike.
#[test]
fn imported_map_repairs_say_they_were_made_while_importing() {
    let mut p = Project::default();
    p.maps[0].groups.push(rustgis_map::LayerGroup::new("Broken group"));
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": serde_json::to_string(&p).unwrap()})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("layer group(s)")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("removed while importing the maps"), "{said:?}");
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": serde_json::to_string(&p.maps[0]).unwrap()})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("layer group(s)")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("removed while importing the map "), "{said:?}");
}

/// Map imports audit retained maps only, and a usable tile still reports discarded dated content.
#[test]
fn imported_maps_scope_repairs_and_tiles_report_content_cuts() {
    use rustgis_map::tiles::{TileKind, TileLayer};
    let mut p = Project::default();
    p.maps = (0..101)
        .map(|i| {
            let mut m = p.maps[0].clone();
            m.name = format!("Map {i}");
            m
        })
        .collect();
    p.maps[100].groups.push(rustgis_map::LayerGroup::new("Excluded broken group"));
    let mut s = new_session(Project::default());
    s.run("map.import", &json!({"text": serde_json::to_string(&p).unwrap()})).unwrap();
    assert_eq!(s.project.maps.len(), 101);
    assert!(!s.notices.iter().any(|n| n.text.contains("layer group(s)")), "{:?}", s.notices);
    assert_eq!(s.notices.iter().filter(|n| n.text.contains("1 map(s) beyond the import limit left out")).count(), 1);
    let mut p = Project::default();
    let mut tile = TileLayer::new("Dated", TileKind::Raster, "https://example.com/{z}/{x}/{y}.png");
    tile.time_url = Some("ftp://invalid/{date}".into());
    tile.time_urls = vec![(1.0, "https://example.com/one".into()), (1.0, "https://example.com/repeated".into())];
    p.maps[0].tiles.push(tile);
    let opened = new_session(Project::from_json(&serde_json::to_string(&p).unwrap()).unwrap());
    assert_eq!(opened.map().tiles.len(), 1);
    assert_eq!(
        opened.notices.iter().filter(|n| n.text.contains("2 invalid, repeated or excess dated tile address(es) removed")).count(),
        1,
        "{:?}",
        opened.notices
    );
    let again = new_session(Project::from_json(&serde_json::to_string(&opened.project).unwrap()).unwrap());
    assert!(again.notices.is_empty(), "{:?}", again.notices);
    let mut clean = new_session(Project::default());
    clean.run("map.addTiles", &json!({"url": "https://example.com/{z}/{x}/{y}.png"})).unwrap();
    assert!(clean.notices.is_empty(), "an omitted optional name is a default: {:?}", clean.notices);
    let mut capped = Project::default();
    capped.maps[0].tiles =
        vec![TileLayer::new("Clean", TileKind::Raster, "https://example.com/{z}/{x}/{y}.png"); rustgis_map::tiles::MAX_TILE_LAYERS];
    let mut excluded = capped.maps[0].tiles[0].clone();
    excluded.name = "Excluded dated tile".into();
    excluded.time_url = Some("ftp://invalid/{date}".into());
    capped.maps[0].tiles.push(excluded);
    let capped = new_session(Project::from_json(&serde_json::to_string(&capped).unwrap()).unwrap());
    assert_eq!(capped.map().tiles.len(), rustgis_map::tiles::MAX_TILE_LAYERS);
    assert_eq!(capped.notices.iter().filter(|n| n.text.contains("1 tile layer(s) beyond")).count(), 1);
    assert!(!capped.notices.iter().any(|n| n.text.contains("dated tile address(es)")), "{:?}", capped.notices);
}

/// Project opening reports discarded label settings once per kind; clean settings stay quiet.
#[test]
fn opening_projects_reports_moved_label_and_callout_adjustments() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    let mut project = Project::default();
    project.maps[0].add_dataset(Dataset::new("Sites", GeometryType::Point, vec![Field::new("name", FieldType::Text)]));
    project.maps[0].layers[0].labels.default.move_label(1, Some([2.0, 3.0]));
    project.styles.push(rustgis_engine::project::StyleItem {
        name: "Saved labels".into(),
        geometry: GeometryType::Point,
        renderer: project.maps[0].layers[0].renderer.clone(),
        labels: project.maps[0].layers[0].labels.clone(),
        transparency: 0.0,
        stroke_repairs: Default::default(),
        levels_unread: 0,
    });
    project.offline_areas.push(rustgis_engine::project::OfflineArea {
        id: String::new(),
        name: "Field copy".into(),
        map: "Map".into(),
        extent: rustgis_geom::Extent::new(-1.0, -1.0, 1.0, 1.0),
        created: 0.0,
        synced: 0.0,
        generation: String::new(),
        returned: Vec::new(),
        ids: Default::default(),
        conflicts: Default::default(),
        data: project.maps[0].clone(),
    });
    let clean = serde_json::to_string(&project).unwrap();
    let clean_session = new_session(Project::from_json(&clean).unwrap());
    assert!(clean_session.notices.is_empty());
    // Callouts written off (false, null or 0) are clean too.
    for off in [json!(false), json!(null), json!(0)] {
        let mut v: Value = serde_json::from_str(&clean).unwrap();
        v["maps"][0]["layers"][0]["labels"]["callout"] = off.clone();
        v["styles"][0]["labels"]["callout"] = off.clone();
        assert!(new_session(Project::from_json(&v.to_string()).unwrap()).notices.is_empty(), "{off}");
    }
    let mut damaged: Value = serde_json::from_str(&clean).unwrap();
    let labels = &mut damaged["maps"][0]["layers"][0]["labels"];
    labels["moved"] = json!([
        {"id":1,"at":[2.0,3.0]}, {"id":1,"at":[4.0,5.0]},
        {"id":-1,"at":[2.0,3.0]}, {"id":1.5,"at":[2.0,3.0]}, {"id":2,"at":[2.0,100.0]}
    ]);
    labels["callout"] = json!(900);
    labels["show_all"] = json!("yes");
    damaged["styles"][0]["labels"]["moved"] = json!("damaged");
    damaged["styles"][0]["labels"]["callout"] = json!(-1);
    let text = damaged.to_string();
    let loaded = Project::from_json(&text).unwrap();
    assert_eq!(loaded.maps[0].layers[0].labels.default.moved_to(1), Some([4.0, 5.0]));
    let startup = new_session(loaded);
    assert_eq!(startup.notices.len(), 3);
    assert!(startup.notices.iter().any(|n| n.text.contains("5 invalid, duplicate or excess moved-label")));
    assert!(startup.notices.iter().any(|n| n.text.contains("2 callout length setting(s) adjusted")));
    assert!(startup.notices.iter().any(|n| n.text.contains("1 \"show all labels\" setting(s)")));
    let mut opened = new_session(Project::default());
    opened.run("project.openText", &json!({"text":text})).unwrap();
    assert_eq!(opened.notices.iter().filter(|n| n.text.contains("while opening the project")).count(), 3);
    assert!(!serde_json::to_string(&opened.project).unwrap().contains("read_notices"));
    let mut excess: Value = serde_json::from_str(&clean).unwrap();
    excess["styles"][0]["labels"]["moved"] =
        Value::Array((0..=rustgis_map::symbology::MAX_MOVED_LABELS).map(|id| json!({"id":id,"at":[0.0,0.0]})).collect());
    let capped = new_session(Project::from_json(&excess.to_string()).unwrap());
    assert_eq!(capped.notices.len(), 1);
    assert!(capped.notices[0].text.contains("1 invalid, duplicate or excess moved-label"));
}

/// A style's saved label moves name the features of the layer it was made from: applied, the
/// layer keeps its own moves instead, and says what it left out; a style without moves is quiet.
#[test]
fn applying_a_style_keeps_the_layers_own_label_moves() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let ids: Vec<u64> = s.map().layer(id).unwrap().dataset.features.iter().take(2).map(|f| f.id).collect();
    let said = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("label move(s)")).count();
    s.run("style.new", &json!({"layer": id, "name": "Plain"})).unwrap();
    s.run("labels.move", &json!({"layer": id, "feature": ids[0], "to": [1, 1]})).unwrap();
    s.run("style.new", &json!({"layer": id, "name": "Moved"})).unwrap();
    s.run("labels.move", &json!({"layer": id, "feature": ids[0], "to": null})).unwrap();
    s.run("labels.move", &json!({"layer": id, "feature": ids[1], "to": [2, 2]})).unwrap();
    // A style that places the labels as they are keeps them locked, the layer's moves and all.
    s.run("style.new", &json!({"layer": id, "name": "Same"})).unwrap();
    s.map_mut().label_lock = Some(vec![((id, 0, 0, 0), rustgis_map::LockedPlace::default())]);
    s.run("style.apply", &json!({"layer": id, "name": "Same"})).unwrap();
    assert!(s.map().label_lock.is_some(), "placement unchanged keeps the lock");
    assert_eq!(s.map().layer(id).unwrap().labels.default.moved_to(ids[1]), Some([2.0, 2.0]));
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": id, "name": "Plain"})).unwrap();
    assert_eq!(said(&s, mark), 0, "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("style.apply", &json!({"layer": id, "name": "Moved"})).unwrap();
    let labels = &s.map().layer(id).unwrap().labels.default;
    assert_eq!((labels.moved_to(ids[0]), labels.moved_to(ids[1])), (None, Some([2.0, 2.0])));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("1 saved label move(s) in style Moved not applied")));
}

/// Styles: a name given past 200 characters is refused, not cut; a file's styles past the 1,000
/// one file adds, names cut to fit and styles a later one of the same name replaces are said, one
/// notice a kind with its count (#1972). Within the limits, nothing is said.
#[test]
fn styles_refuse_or_say_what_they_cut() {
    let mut s = world();
    let at = |n: usize| "é".repeat(n);
    let said = |s: &Session, mark: u64, what: &str| {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.starts_with(what)).collect::<Vec<_>>()
    };
    let id = s.map().layer_by_name("Cities").unwrap().id;
    // A name given: refused past 200 characters, nothing added; taken whole at 200.
    let styles = s.project.styles.len();
    let e = s.run("style.new", &json!({"layer": id, "name": at(201)})).unwrap_err();
    assert!(e.contains("201 characters") && e.contains("at most 200"), "{e}");
    assert_eq!(s.project.styles.len(), styles);
    assert_eq!(s.run("style.new", &json!({"layer": id, "name": at(200)})).unwrap()["style"], at(200));
    // No name, from a layer whose name is longer (an import's): its first 200, said, and the
    // answer gives the name kept.
    let long = format!("{}x", at(200));
    s.map_mut().layer_mut(id).unwrap().name = long.clone();
    let mark = s.notice_mark();
    let r = s.run("style.new", &json!({"layer": id})).unwrap();
    assert_eq!(r["style"], at(200));
    assert_eq!(said(&s, mark, "New Style"), ["New Style: the style takes the first 200 characters of the layer's name"]);
    s.map_mut().layer_mut(id).unwrap().name = "Cities".into();
    // A style file of 1,002: two of one name, one name past 200, and 999 others. The first 1,000
    // are read; the later twin replaces the earlier.
    s.run("style.new", &json!({"layer": id, "name": "Base"})).unwrap();
    let base = serde_json::to_value(s.project.styles.iter().find(|t| t.name == "Base").unwrap()).unwrap();
    let named = |name: &str| {
        let mut v = base.clone();
        v["name"] = json!(name);
        v
    };
    let mut file = vec![named("Twin"), named("twin"), named(&format!("{}y", at(200)))];
    file.extend((0..999).map(|i| named(&format!("S{i}"))));
    let mark = s.notice_mark();
    let r = s.run("style.add", &json!({"text": Value::Array(file).to_string()})).unwrap();
    // Twin and twin are one style; the 1,000 read hold 999 names.
    assert_eq!(r["added"], 999);
    assert!(s.project.styles.iter().any(|t| t.name == "twin") && !s.project.styles.iter().any(|t| t.name == "Twin"));
    assert!(s.project.styles.iter().any(|t| t.name == "S996") && !s.project.styles.iter().any(|t| t.name == "S997"));
    let mut notes = said(&s, mark, "Add Style");
    notes.sort();
    assert_eq!(
        notes,
        [
            "Add Style: 1 style name(s) cut to 200 characters",
            "Add Style: 1 style(s) replaced by a later one of the same name in the file",
            "Add Style: the first 1000 of the file's 1002 styles are added",
        ]
    );
    // A clean file says nothing.
    let mark = s.notice_mark();
    s.run("style.add", &json!({"text": json!([named("Clean")]).to_string()})).unwrap();
    assert!(said(&s, mark, "Add Style").is_empty());
    // Import Styles from a map file with two feature layers of one name: one style, said.
    let other =
        s.map().layers.iter().find(|l| !l.is_raster() && l.id != id && l.geometry_type() != rustgis_data::GeometryType::None).unwrap().id;
    s.map_mut().layer_mut(other).unwrap().name = "Cities".into();
    let map = serde_json::to_value(s.map()).unwrap();
    let mark = s.notice_mark();
    let r = s.run("style.import", &json!({"text": map.to_string()})).unwrap();
    let layers = s.map().layers.iter().filter(|l| !l.is_raster() && l.geometry_type() != rustgis_data::GeometryType::None).count();
    assert_eq!(r["imported"], layers - 1, "the two Cities are one style");
    assert_eq!(said(&s, mark, "Import Styles"), ["Import Styles: 1 style(s) replaced by a later one of the same name in the file"]);
}

/// A label class's name given past 100 characters is cut to them, as since #640, and the cut is
/// said with how much (#2122), when a class is added or renamed. At 100, trimmed, it's taken
/// whole, and nothing is said.
#[test]
fn a_label_class_name_over_100_characters_is_cut_and_said() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let at = |n: usize| "é".repeat(n);
    let cut = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().filter(|n| n.text.starts_with("Label Classes:")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let mark = s.notice_mark();
    assert_eq!(s.run("labels.class.add", &json!({"layer": id, "name": at(101)})).unwrap()["class"], at(100));
    let want = format!(
        "Label Classes: Cities: a label class's name takes at most 100 characters, so the name given (101) is cut to 100, kept as '{}'",
        at(100)
    );
    assert_eq!(cut(&s, mark), [want]);
    let b = "b".repeat(100);
    let mark = s.notice_mark();
    assert_eq!(s.run("labels.class.add", &json!({"layer": id, "name": format!("  {b}  ")})).unwrap()["class"], b);
    assert!(cut(&s, mark).is_empty(), "100 characters, trimmed, are taken whole");
    let mark = s.notice_mark();
    s.run("labels.class.rename", &json!({"layer": id, "class": at(100), "name": "c".repeat(101)})).unwrap();
    assert_eq!(cut(&s, mark).len(), 1, "a rename's cut is said too");
    let mark = s.notice_mark();
    s.run("labels.class.rename", &json!({"layer": id, "class": "c".repeat(100), "name": "Short"})).unwrap();
    assert!(cut(&s, mark).is_empty());
    let names: Vec<String> = s.map().layer(id).unwrap().labels.classes.iter().map(|c| c.name.clone()).collect();
    assert!(names.contains(&"Short".to_string()) && names.contains(&b), "{names:?}");
}

/// A project template keeps no features, so no saved label moves either, and says so.
#[test]
fn a_project_template_leaves_out_label_moves() {
    let dir = std::env::temp_dir().join(format!("rustgis-template-moves-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.rgis");
    let mut s = world();
    let mark = s.notice_mark();
    s.run("project.saveTemplate", &json!({"path": path})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("label move(s)")));
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let feature = s.map().layer(id).unwrap().dataset.features[0].id;
    s.run("labels.move", &json!({"layer": id, "feature": feature, "to": [1, 1]})).unwrap();
    // A style saved from the layer holds the move too.
    s.run("style.new", &json!({"layer": id, "name": "Moved"})).unwrap();
    let mark = s.notice_mark();
    s.run("project.saveTemplate", &json!({"path": path})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 saved label move(s) left out of the template")));
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(!saved.to_string().contains("\"moved\""));
    std::fs::remove_dir_all(&dir).ok();
}

/// A map file or layer file read on its own reports discarded label settings as a project does
/// (Import map, Import Styles, Add Layer File); clean files stay quiet.
#[test]
fn map_and_layer_files_report_label_setting_losses() {
    let s = world();
    let map = serde_json::to_value(s.map()).unwrap();
    let layer = serde_json::to_value(s.map().layer_by_name("Cities").unwrap()).unwrap();
    let damage = |labels: &mut Value| {
        labels["moved"] = json!("damaged");
        labels["callout"] = json!(900);
        labels["show_all"] = json!(3);
    };
    let mut bad_map = map.clone();
    let i = bad_map["layers"].as_array().unwrap().iter().position(|l| l["name"] == "Cities").unwrap();
    damage(&mut bad_map["layers"][i]["labels"]);
    let mut bad_layer = layer.clone();
    damage(&mut bad_layer["labels"]);
    let said = |cmd: &str, text: &Value| {
        let mut s = world();
        let mark = s.notice_mark();
        s.run(cmd, &json!({"text": text.to_string()})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("while opening the")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    for (cmd, clean, bad) in [
        ("map.import", &map, &bad_map),
        ("style.import", &map, &bad_map),
        ("style.import", &layer, &bad_layer),
        ("layer.addLayerFile", &layer, &bad_layer),
    ] {
        assert!(said(cmd, clean).is_empty(), "{cmd}: {:?}", said(cmd, clean));
        let notes = said(cmd, bad);
        assert_eq!(notes.len(), 3, "{cmd}: {notes:?}");
        assert!(notes.iter().any(|n| n.contains("1 invalid, duplicate or excess moved-label")), "{cmd}: {notes:?}");
        assert!(notes.iter().any(|n| n.contains("1 callout length")), "{cmd}: {notes:?}");
        assert!(notes.iter().any(|n| n.contains("1 \"show all labels\"")), "{cmd}: {notes:?}");
    }
}

/// Deleting one of a layer's locked features keeps the lock entry and line anchor of the other.
#[test]
fn a_deleted_feature_leaves_its_neighbours_lock_alone() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let mut s = new_session(Project::default());
    let mut d = Dataset::new("A", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for name in ["one", "two"] {
        d.push(Some(Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))), vec![V::Text(name.into())]);
    }
    let a = s.map_mut().add_dataset(d);
    let keys = [(a, 1, 0, 0), (a, 2, 0, 0)];
    s.map_mut().label_lock = Some(keys.map(|k| (k, Default::default())).to_vec());
    s.map_mut().label_lock_line_anchors = keys.map(|k| (k, Default::default())).into_iter().collect();
    // The feature ids the lock and the anchors name, each sorted.
    let ids = |s: &Session| {
        let mut lock: Vec<u64> = s.map().label_lock.iter().flatten().map(|((_, f, ..), _)| *f).collect();
        let mut anchors: Vec<u64> = s.map().label_lock_line_anchors.keys().map(|(_, f, ..)| *f).collect();
        lock.sort_unstable();
        anchors.sort_unstable();
        (lock, anchors)
    };
    s.map_mut().layer_mut(a).unwrap().selection = vec![0];
    s.run("edit.delete", &Value::Null).unwrap();
    assert_eq!(ids(&s), (vec![2], vec![2]));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(ids(&s), (vec![1, 2], vec![1, 2]));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(ids(&s), (vec![2], vec![2]));
}

/// A lock names each label by its class's place in the list: a change to the list (a class added,
/// moved or removed) locks the labels again on the next frame, a change within a class keeps the
/// lock (#732).
#[test]
fn a_change_to_the_label_classes_locks_the_labels_again() {
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("labels.enable", &json!({"layer": "Cities", "on": true})).unwrap();
    s.run("labels.lock", &json!({"on": true})).unwrap();
    let draw = |s: &mut Session| {
        let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    };
    draw(&mut s);
    assert!(s.map().label_lock.is_some());
    s.run("labels.style", &json!({"layer": "Cities", "size": 14})).unwrap();
    s.run("labels.class.update", &json!({"layer": "Cities", "visible": true})).unwrap();
    assert!(s.map().label_lock.is_some(), "a change within a class keeps the lock");
    for (id, p) in [
        ("labels.class.add", json!({"layer": "Cities", "name": "Big"})),
        ("labels.class.add", json!({"layer": "Cities", "name": "Small"})),
        ("labels.class.move", json!({"layer": "Cities", "class": "Small", "to": 0})),
        ("labels.class.remove", json!({"layer": "Cities", "class": "Big"})),
        ("labels.class.clear", json!({"layer": "Cities"})),
    ] {
        s.run(id, &p).unwrap();
        assert!(s.map().label_lock.is_none(), "{id} moves the classes: locked again");
        draw(&mut s);
        assert!(s.map().label_lock.is_some(), "{id}: locked on the next frame");
    }
}

/// Changes that affect collision placement discard the lock; a new class inherits styling,
/// but not feature-specific manual positions.
#[test]
fn label_collision_changes_refresh_locks_without_copying_moves() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let feature = s.map().layer(id).unwrap().dataset.features[0].id;
    for params in [json!({"showAll":true}), json!({"callout":true}), json!({"callout":false})] {
        s.map_mut().label_lock = Some(vec![((id, feature, 0, 0), Default::default())]);
        let mut p = params;
        p["layer"] = json!(id);
        s.run("labels.placement", &p).unwrap();
        assert!(s.map().label_lock.is_none(), "{p} changes collision placement");
    }
    s.run("labels.move", &json!({"layer":id,"feature":feature,"to":[1,1]})).unwrap();
    s.run("labels.class.add", &json!({"layer":id,"name":"New"})).unwrap();
    let labels = &s.map().layer(id).unwrap().labels;
    assert_eq!(labels.default.moved.len(), 1);
    assert!(labels.class("New").unwrap().moved.is_empty());
}

/// Label classes by command (#618): added from Default and checked before it, renamed, given
/// a clause, moved, styled and removed; refusals change nothing, and Default stays last.
#[test]
fn label_classes_by_command() {
    use rustgis_engine::map::LabelPlacement;
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.select", &json!({"layer": cities})).unwrap();
    let labels = |s: &Session| s.map().layer(cities).unwrap().labels.clone();
    let order = |s: &Session| labels(s).in_order().map(|c| c.name.clone()).collect::<Vec<_>>();
    assert_eq!(s.run("labels.class.add", &json!({"name": "Big", "where": "pop_max > 5000000"})).unwrap()["class"], "Big");
    s.run("labels.class.add", &json!({"name": " Medium ", "where": "pop_max > 1000000"})).unwrap();
    assert_eq!(order(&s), ["Big", "Medium", "Default"]);
    let l = labels(&s);
    assert_eq!((l.classes[0].size, l.classes[0].field.as_str()), (l.default.size, l.default.field.as_str()), "a class starts as Default");
    for bad in [
        json!({"name": "big"}),
        json!({"name": "default"}),
        json!({"name": "  "}),
        json!({"name": "X", "where": "(("}),
        json!({"name": "X", "where": "nope = 1"}),
        json!({"name": "X", "where": 5}),
        json!({"name": "X", "from": "Nope"}),
    ] {
        assert!(s.run("labels.class.add", &bad).is_err(), "{bad}");
    }
    assert!(s.run("labels.class.remove", &json!({"class": "Default"})).is_err(), "Default stays");
    assert!(s.run("labels.class.move", &json!({"class": "Default", "to": 0})).is_err(), "and stays last");
    assert!(s.run("labels.class.rename", &json!({"class": "Big", "name": "medium"})).is_err());
    assert!(s.run("labels.class.update", &json!({"class": "Big", "where": "(("})).is_err());
    assert!(s.run("labels.style", &json!({"class": "Nope", "size": 30})).is_err());
    // A class that isn't a name is refused, not taken for Default.
    for bad in [json!(3), json!("  "), json!(["Big"])] {
        assert!(s.run("labels.style", &json!({"class": bad, "size": 30})).is_err(), "{bad}");
        assert!(s.run("labels.class.add", &json!({"name": "X", "from": bad})).is_err(), "{bad}");
    }
    assert_eq!(labels(&s), l, "refusals change nothing");
    // A field for a class that isn't there turns nothing on; one for a class labels the layer.
    s.run("labels.enable", &json!({"on": false})).unwrap();
    assert!(s.run("labels.field", &json!({"class": "Nope", "field": "name"})).is_err());
    assert!(!labels(&s).enabled);
    s.run("labels.field", &json!({"class": "Big", "field": "name"})).unwrap();
    assert!(labels(&s).enabled && labels(&s).classes[0].field == "name");
    // The labels.* commands change the class named, Default when none is.
    s.run("labels.style", &json!({"class": "big", "size": 20, "bold": true})).unwrap();
    s.run("labels.placement", &json!({"class": "Big", "position": "right"})).unwrap();
    s.run("labels.scaleRange", &json!({"class": "Medium", "min": 10000000})).unwrap();
    s.run("labels.field", &json!({"class": "Medium", "field": "pop_max"})).unwrap();
    let l = labels(&s);
    assert_eq!((l.classes[0].size, l.classes[0].bold, l.classes[0].placement), (20.0, true, LabelPlacement::Right));
    assert_eq!((l.classes[1].min_scale, l.classes[1].field.as_str()), (Some(10_000_000.0), "pop_max"));
    assert!(l.default.size < 20.0 && l.default.field == "name", "Default is left as it was");
    // Renamed (Default too), moved, its clause cleared, hidden; each one undo step.
    s.run("labels.class.rename", &json!({"class": "Medium", "name": "Large"})).unwrap();
    s.run("labels.class.move", &json!({"class": "Large", "to": 0})).unwrap();
    s.run("labels.class.update", &json!({"class": "Big", "where": null, "visible": false})).unwrap();
    s.run("labels.class.rename", &json!({"class": "Default", "name": "Other"})).unwrap();
    assert_eq!(order(&s), ["Large", "Big", "Other"]);
    let l = labels(&s);
    assert_eq!((l.classes[1].where_.as_deref(), l.classes[1].visible), (None, false));
    s.run("edit.undo", &json!(null)).unwrap();
    assert_eq!(order(&s), ["Large", "Big", "Default"]);
    let info = s.run("info.project", &json!(null)).unwrap().to_string();
    assert!(info.contains("labelClasses") && info.contains("Large"), "info.project lists the classes");
    s.run("labels.class.remove", &json!({"class": "big"})).unwrap();
    assert_eq!(order(&s), ["Large", "Default"]);
    // Clear removes the rest, Default kept; again, with none left, it is no error (a script
    // that starts with it runs again).
    assert_eq!(s.run("labels.class.clear", &json!({})).unwrap()["removed"], 1);
    assert_eq!(order(&s), ["Default"]);
    assert_eq!(s.run("labels.class.clear", &json!({})).unwrap()["removed"], 0);
    // info.project lists the classes also for a Default alone that is hidden (or has a clause).
    let listed = |s: &mut Session| {
        let info = s.run("info.project", &json!(null)).unwrap();
        info["layers"].as_array().unwrap().iter().find(|l| l["name"] == "Cities").unwrap()["labelClasses"].clone()
    };
    assert!(listed(&mut s).is_null(), "a plain Default isn't listed");
    s.run("labels.class.update", &json!({"visible": false})).unwrap();
    assert_eq!(listed(&mut s)[0]["visible"], false);
    s.run("labels.class.update", &json!({"visible": true, "where": "pop_max > 0"})).unwrap();
    assert_eq!(listed(&mut s)[0]["where"], "pop_max > 0");
    s.run("labels.class.update", &json!({"where": null})).unwrap();
    // A long name is cut at 100 characters, and doesn't end in the space it was cut at.
    let long = format!("{} tail", "a".repeat(99));
    assert_eq!(s.run("labels.class.add", &json!({"name": long})).unwrap()["class"], "a".repeat(99));
}

/// Converting labels with classes keeps each class's features apart: the annotation has the same
/// classes, picking their points by a CLASS field (#618). Deleting a field a class labels with
/// moves it to another field and keeps the class.
#[test]
fn label_classes_convert_and_outlive_a_deleted_field() {
    let mut s = world();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    s.run("layer.select", &json!({"layer": cities})).unwrap();
    s.run("labels.enable", &json!({"on": true})).unwrap();
    s.run("labels.class.add", &json!({"name": "Big's", "where": "pop_max > 5000000"})).unwrap();
    s.run("labels.style", &json!({"class": "Big's", "size": 18})).unwrap();
    let big = rustgis_data::query::select("pop_max > 5000000", &s.map().layer(cities).unwrap().dataset).unwrap().len();
    assert!(big > 0);
    let r = s.run("labels.convert", &json!({})).unwrap();
    let a = s.map().layer(u32::try_from(r["layer"].as_u64().unwrap()).unwrap()).unwrap();
    let classes: Vec<_> = a.labels.in_order().map(|c| (c.name.clone(), c.where_.clone(), c.field.clone(), c.size)).collect();
    assert_eq!(classes[0], ("Big's".to_string(), Some(r#""CLASS" = 'Big''s'"#.to_string()), "TEXT".to_string(), 18.0));
    assert_eq!((classes[1].1.as_deref(), classes[1].2.as_str()), (Some(r#""CLASS" = 'Default'"#), "TEXT"), "Default picks its own");
    let picked = |w: &Option<String>| rustgis_data::query::select(w.as_deref().unwrap(), &a.dataset).unwrap().len();
    assert_eq!(picked(&classes[0].1), big, "the class's clause picks the points it labelled");
    // Default labels the big cities too (#732): each class gives them a point.
    assert_eq!(picked(&classes[1].1), a.dataset.features.len() - big);
    assert!(picked(&classes[1].1) > big, "Default labels every city, the big ones among them");
    // A deleted field: the class labels with Default's field, and is kept.
    s.run("layer.select", &json!({"layer": cities})).unwrap();
    s.run("labels.field", &json!({"class": "Big's", "field": "pop_max"})).unwrap();
    s.run("edit.deleteField", &json!({"layer": cities, "field": "pop_max"})).unwrap();
    let l = &s.map().layer(cities).unwrap().labels;
    assert_eq!(l.classes.len(), 1);
    assert_eq!(l.classes[0].field, l.default.field);
    assert!(l.default.field != "pop_max");
    assert!(l.enabled, "another class's field going leaves the labels on");
    // Default on a deleted field starts again on another, keeping its name, clause and visibility.
    assert_eq!(l.default.field, "name");
    s.run("labels.class.rename", &json!({"class": "Default", "name": "Rest"})).unwrap();
    s.run("labels.class.update", &json!({"where": "name <> 'x'", "visible": false})).unwrap();
    s.run("edit.deleteField", &json!({"layer": cities, "field": "name"})).unwrap();
    let l = &s.map().layer(cities).unwrap().labels;
    assert!(!l.enabled && l.default.field != "name", "Default's field going turns the labels off, as before classes");
    assert_eq!(
        (l.classes.len(), l.classes[0].field.as_str()),
        (1, l.default.field.as_str()),
        "the other classes are kept, on its new field"
    );
    assert_eq!((l.default.name.as_str(), l.default.visible, l.default.where_.as_deref()), ("Rest", false, Some("name <> 'x'")));
}

#[test]
fn graphics_draw_shapes_text_and_pictures() {
    use base64::Engine;
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 50.0, "scale": 20_000_000})).unwrap();
    // The first graphic makes a graphics layer.
    let r = s.run("graphics.add", &json!({"shape": "rectangle", "points": [[0, 45], [10, 55]], "fill": "#FF000040"})).unwrap();
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().graphics);
    for (shape, pts) in [
        ("circle", json!([[5, 50], [8, 50]])),
        ("ellipse", json!([[0, 40], [20, 48]])),
        ("line", json!([[0, 40], [5, 45], [10, 40]])),
        ("curve", json!([[0, 40], [5, 45], [10, 40]])),
        ("freehand", json!([[0, 40], [1, 41], [2, 40]])),
        ("polygon", json!([[0, 40], [5, 45], [10, 40]])),
        ("lasso", json!([[0, 40], [5, 45], [10, 40], [5, 38]])),
        ("point", json!([[2, 48]])),
    ] {
        s.run("graphics.add", &json!({"shape": shape, "points": pts})).unwrap_or_else(|e| panic!("{shape}: {e}"));
    }
    assert!(s.run("graphics.add", &json!({"shape": "polygon", "points": [[0, 0], [1, 1]]})).is_err());
    assert!(s.run("graphics.add", &json!({"shape": "rectangle", "points": [[0, 0], [0, 1]]})).is_err());
    assert!(s.run("graphics.add", &json!({"shape": "text", "points": [[0, 0]]})).is_err(), "text needs text");
    assert!(s.run("graphics.add", &json!({"shape": "blob", "points": [[0, 0]]})).is_err());
    assert!(s.run("graphics.add", &json!({"shape": "point", "points": [[0, 0]], "layer": "Cities"})).is_err(), "not a graphics layer");
    // Dynamic text expands when drawn.
    let text =
        s.run("graphics.add", &json!({"shape": "text", "points": [[10, 50]], "text": "{map} {scale}", "fontSize": 20})).unwrap()["row"]
            .clone();
    let view = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let r = rustgis_engine::render::render(s.map_mut(), &view).unwrap();
    assert!(
        r.labels.iter().any(|l| l.text.starts_with("World 1:") && l.size == 20.0),
        "{:?}",
        r.labels.iter().map(|l| &l.text).collect::<Vec<_>>()
    );
    // A picture: a 2×2 PNG.
    let mut png = tiny_skia::Pixmap::new(2, 2).unwrap();
    png.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let b64 = base64::engine::general_purpose::STANDARD.encode(png.encode_png().unwrap());
    s.run("graphics.add", &json!({"shape": "picture", "points": [[0, 45], [10, 55]], "image": b64})).unwrap();
    assert!(s.run("graphics.add", &json!({"shape": "picture", "points": [[0, 45], [10, 55]], "image": "bm90IGFuIGltYWdl"})).is_err());
    let v = View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let r = rustgis_engine::render::render(s.map_mut(), &v).unwrap();
    let (x, y) = v.to_screen(rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(5.0, 50.0)));
    let px = r.pixmap.pixel(x as u32, y as u32).unwrap();
    assert!(px.red() > 200 && px.green() < 60, "the picture covers its rectangle: {px:?}");
    // Restyle the selection; keep the tool.
    s.run("select.rows", &json!({"layer": id, "rows": [0]})).unwrap();
    s.run("graphics.style", &json!({"fill": "#00FF00", "width": 3})).unwrap();
    assert_eq!(rustgis_map::graphics::symbol(&s.map().layer(id).unwrap().dataset, 0).fill, rustgis_map::Rgba::rgb(0, 255, 0));
    assert!(s.run("graphics.style", &json!({})).is_err(), "nothing to change");
    s.run("graphics.style", &json!({"text": "not on a rectangle"})).unwrap();
    assert!(rustgis_map::graphics::label(&s.map().layer(id).unwrap().dataset, 0).is_none(), "text only goes on text graphics");
    // Edit one text graphic by layer and row (#420): the selected rectangle stays as it was, and
    // undo takes the edit back.
    s.run("graphics.edit", &json!({"layer": id, "row": text, "text": "Edited", "fontSize": 30})).unwrap();
    let row = text.as_u64().unwrap() as usize;
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!((rustgis_map::graphics::label(ds, row), rustgis_map::graphics::font_size(ds, row)), (Some("Edited"), 30.0));
    assert_eq!(rustgis_map::graphics::font_size(ds, 0), 14.0, "only the graphic named");
    // A size is kept within the range it is drawn at, so Edit Text shows what the map draws.
    s.run("graphics.edit", &json!({"layer": id, "row": text, "fontSize": 0})).unwrap();
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!(ds.value(row, ds.field_index("font_size").unwrap()), &rustgis_data::Value::Float(*rustgis_map::graphics::FONT_SIZE.start()));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!((rustgis_map::graphics::label(ds, row), rustgis_map::graphics::font_size(ds, row)), (Some("{map} {scale}"), 20.0));
    for bad in [
        json!({"layer": id, "row": text, "text": "  "}),
        json!({"layer": id, "row": 999, "text": "x"}),
        json!({"layer": id, "row": 0.5, "text": "x"}),
        json!({"layer": id, "text": "x"}),
        json!({"row": text, "text": "x"}),
        json!({"layer": null, "row": text, "text": "x"}),
        json!({"layer": id, "row": 0, "text": "not on a rectangle"}),
        json!({"layer": id, "row": text, "text": format!("{}x", " ".repeat(2000))}),
        json!({"layer": id, "row": text}),
        json!({"layer": "Cities", "row": 0, "text": "x"}),
    ] {
        assert!(s.run("graphics.edit", &bad).is_err(), "{bad}");
    }
    assert_eq!(rustgis_render::picture_size(&b64), Some((2, 2)));
    assert!(s.run("graphics.keepTool", &Value::Null).unwrap()["keepTool"].as_bool().unwrap());
    s.run("tool.set", &json!({"tool": "graphicRectangle"})).unwrap();
    assert_eq!(s.tool.code(), "graphicRectangle");
    // Graphics round-trip through a project file.
    let text = serde_json::to_string(&s.project).unwrap();
    let p: rustgis_engine::Project = serde_json::from_str(&text).unwrap();
    assert!(p.map().layer(id).unwrap().graphics);
    s.run("graphics.newLayer", &json!({"name": "Notes"})).unwrap();
    assert!(s.map().layer_by_name("Notes").unwrap().graphics);
}

#[test]
fn select_takes_only_drawn_features_of_selectable_layers() {
    let mut s = world();
    let selected = |s: &Session, layer: &str| s.map().layer_by_name(layer).map(|l| l.selection.clone()).unwrap_or_default();
    // A display filter shows only South America: a box over the world selects only what's drawn (#243).
    let filters = json!({"layer": "Countries", "filters": [{"name": "SA", "where": "continent = 'South America'"}]});
    s.run("layer.displayFilters", &filters).unwrap();
    let all = s.map().layer_by_name("Countries").unwrap().dataset.features.len();
    let r = s.run("select.byRect", &json!({"minLon": -180, "minLat": -85, "maxLon": 180, "maxLat": 85})).unwrap();
    let rows = selected(&s, "Countries");
    assert!(!rows.is_empty() && rows.len() < all, "{} of {all}", rows.len());
    let l = s.map().layer_by_name("Countries").unwrap();
    let continent = l.dataset.field_index("continent").unwrap();
    assert!(rows.iter().all(|r| l.dataset.value(*r, continent).to_string() == "South America"));
    assert!(r["selected"].as_u64().unwrap() >= rows.len() as u64);
    // A click on a hidden country selects nothing; on a drawn one, it.
    let r = s.run("select.atPoint", &json!({"lon": 2.35, "lat": 46.6, "tolerancePx": 0})).unwrap();
    assert!(r.is_null(), "{r}");
    assert!(selected(&s, "Countries").is_empty());
    s.run("select.atPoint", &json!({"lon": -51.0, "lat": -10.0, "tolerancePx": 0})).unwrap();
    assert_eq!(selected(&s, "Countries").len(), 1);
    // A layer that isn't selectable doesn't hide the selectable ones under it: Paris is in Cities,
    // above France in Countries.
    s.run("layer.displayFilters", &json!({"layer": "Countries", "filters": []})).unwrap();
    let paris = json!({"lon": 2.35, "lat": 48.85, "tolerancePx": 5});
    s.run("select.atPoint", &paris).unwrap();
    assert_eq!(selected(&s, "Cities").len(), 1);
    s.run("layer.selectable", &json!({"layer": "Cities", "on": false})).unwrap();
    s.run("select.atPoint", &paris).unwrap();
    assert!(selected(&s, "Cities").is_empty());
    assert_eq!(selected(&s, "Countries").len(), 1);
}

#[test]
fn zooms_to_a_layer_follow_its_definition_query() {
    let mut s = world();
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": "continent = 'South America'"})).unwrap();
    let in_south_america = |c: rustgis_geom::Coord| (-85.0..-30.0).contains(&c.x) && (-60.0..15.0).contains(&c.y);
    // The frame zooms to the countries drawn, not the whole dataset (#206).
    s.run("layout.new", &json!({"page": "a4", "orientation": "portrait", "template": "map"})).unwrap();
    s.run("layout.frameZoom", &json!({"to": "layer", "layer": "Countries"})).unwrap();
    let Some(rustgis_map::layout::ElementKind::MapFrame { center, scale, .. }) =
        s.project.layouts[0].first_frame().and_then(|id| s.project.layouts[0].element(id)).map(|e| e.kind.clone())
    else {
        panic!("no frame")
    };
    assert!(in_south_america(center), "{center:?}");
    assert!(scale < 150_000_000.0, "{scale}");
    // So does the map view.
    s.run("layer.zoomTo", &json!({"layer": "Countries"})).unwrap();
    assert!(in_south_america(s.map().center_lonlat()), "{:?}", s.map().center_lonlat());
    // A query no country passes leaves nothing to zoom to.
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": "continent = 'Atlantis'"})).unwrap();
    assert!(s.run("layer.zoomTo", &json!({"layer": "Countries"})).is_err());
    assert!(s.run("layout.frameZoom", &json!({"to": "layer", "layer": "Countries"})).is_err());
}

#[test]
fn layout_frames_print_site_plans_and_finds() {
    // Excavation plans at 1:20, finds at 1:1 and larger (#902): no longer held at 1:100.
    use rustgis_map::layout::{ElementKind, MIN_FRAME_SCALE};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let scale_of = |s: &Session| {
        let l = &s.project.layouts[0];
        match l.element(l.first_frame().unwrap_or_default()).map(|e| &e.kind) {
            Some(ElementKind::MapFrame { scale, .. }) => *scale,
            _ => panic!("no frame"),
        }
    };
    let id = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": id, "scale": 20})).unwrap();
    assert_eq!(scale_of(&s), 20.0);
    s.run("layout.update", &json!({"element": id, "scale": 0.1})).unwrap();
    assert_eq!(scale_of(&s), MIN_FRAME_SCALE, "no larger than 2:1");
    // A frame matched to a view at 1:1 is a site-scale frame too.
    s.run("map.goToXY", &json!({"lon": 10.746, "lat": 46.82, "scale": 1})).unwrap();
    s.run("layout.frameZoom", &json!({"to": "view"})).unwrap();
    assert!(scale_of(&s) < 100.0, "{}", scale_of(&s));
}

#[test]
fn layout_frames_turn_and_tilt() {
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    let frame_of = |s: &Session| {
        let l = &s.project.layouts[0];
        let id = l.first_frame().unwrap_or_default();
        match l.element(id).map(|e| e.kind.clone()) {
            Some(ElementKind::MapFrame { bearing, pitch, .. }) => (id, bearing, pitch),
            _ => panic!("no frame"),
        }
    };
    // A new frame shows the map view as it is, turned and tilted.
    s.run("map.setBearing", &json!({"bearing": 30})).unwrap();
    s.run("map.setPitch", &json!({"pitch": 50})).unwrap();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let (id, bearing, pitch) = frame_of(&s);
    assert_eq!((bearing, pitch), (30.0, 50.0));
    // Set on the frame, kept in range; a value that isn't a number changes nothing.
    s.run("layout.update", &json!({"element": id, "bearing": 400, "pitch": 200})).unwrap();
    assert_eq!(frame_of(&s), (id, 40.0, 85.0));
    assert!(s.run("layout.update", &json!({"element": id, "pitch": "steep", "bearing": 10})).is_err());
    assert_eq!(frame_of(&s), (id, 40.0, 85.0));
    // Zooming the frame to the view takes the view's bearing and pitch too.
    s.run("map.resetNorth", &json!({})).unwrap();
    s.run("layout.frameZoom", &json!({"to": "view"})).unwrap();
    assert_eq!(frame_of(&s), (id, 0.0, 0.0));
    // A flat frame saves as before; a tilted one draws differently, with its north arrow turned.
    let flat_json = serde_json::to_string(&s.project.layouts[0]).unwrap_or_default();
    assert!(!flat_json.contains("bearing") && !flat_json.contains("pitch"), "{flat_json}");
    s.run("layout.addElement", &json!({"kind": "northArrow", "frame": id})).unwrap();
    let info = rustgis_render::layout::PageInfo::default();
    let draw = |s: &mut Session| {
        rustgis_render::layout::render(&s.project.layouts[0].clone(), &mut s.project.maps, 48.0, &info).map(|p| p.data().to_vec())
    };
    let flat = draw(&mut s).expect("drawn");
    s.run("layout.update", &json!({"element": id, "bearing": 90, "pitch": 60})).unwrap();
    let tilted = draw(&mut s).expect("drawn");
    assert_ne!(flat, tilted);
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap_or_default();
    assert!(saved.contains("\"bearing\":90") && saved.contains("\"pitch\":60"), "{saved}");
}

#[test]
fn graduated_symbology_skips_a_current_text_field() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "income_grp"})).unwrap();

    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated"})).unwrap();
    let layer = s.map().layer_by_name("Countries").unwrap();
    let rustgis_map::Renderer::Graduated { field, .. } = &layer.renderer else { panic!("Graduated Colors renderer expected") };
    assert_ne!(field, "income_grp", "the text field from the previous renderer is not reused");
    assert!(layer.dataset.field_index(field).and_then(|i| layer.dataset.fields.get(i)).is_some_and(|f| f.ty.is_numeric()));
}

#[test]
fn symbology_chooses_fields_by_renderer_requirements() {
    let mut s = new_session(Project::default());
    s.run(
        "layer.addDataText",
        &json!({
            "fileName": "text-fields.geojson",
            "text": r#"{"type":"FeatureCollection","features":[
                {"type":"Feature","properties":{"g_id":"61259","g_name":"Liezen"},"geometry":{"type":"Point","coordinates":[14.24,47.57]}},
                {"type":"Feature","properties":{"g_id":"61260","g_name":"Graz"},"geometry":{"type":"Point","coordinates":[15.44,47.07]}}
            ]}"#
        }),
    )
    .unwrap();

    s.run("layer.symbology", &json!({"layer": "text-fields", "type": "unique"})).unwrap();
    let rustgis_map::Renderer::Unique { field, classes, .. } = &s.map().layer_by_name("text-fields").unwrap().renderer else {
        panic!("Unique Values renderer expected")
    };
    assert_eq!(field, "g_id");
    assert_eq!(classes.len(), 2);

    let before = s.map().layer_by_name("text-fields").unwrap().renderer.clone();
    let depth = s.undo_depth();
    let err = s.run("layer.symbology", &json!({"layer": "text-fields", "type": "graduated"})).unwrap_err();
    assert_eq!(err, "no numeric field is available for this symbology");
    assert_eq!(s.map().layer_by_name("text-fields").unwrap().renderer, before, "failed mode switch leaves current styling intact");
    assert_eq!(s.undo_depth(), depth, "failed mode switch adds no undo step");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_new_class_columns_are_reported_and_kept_for_geojson_export() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as Cell, raster::Crs, source::gpkg};
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let serial = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let directory = std::env::temp_dir().join(format!("rustgis-class-column-{}-{serial}", std::process::id()));
    std::fs::create_dir(&directory).unwrap();
    let _cleanup = Cleanup(directory.clone());
    let path = directory.join("annotations.gpkg");
    let mut ds = Dataset::new("annotations", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = vec![
        rustgis_geom::Coord::new(0., 0.),
        rustgis_geom::Coord::new(10., 0.),
        rustgis_geom::Coord::new(10., 10.),
        rustgis_geom::Coord::new(0., 0.),
    ];
    ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![Cell::Text("seed".into())]);
    gpkg::write_in(&ds, &path, Crs::from_epsg(3857).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    s.run("gpkg.addLayer", &json!({"path":path,"table":"annotations"})).unwrap();
    let id = s.active_layer.unwrap();
    s.run("edit.enable", &json!({"on":true})).unwrap();
    s.run("edit.addField", &json!({"name":"class","type":"text"})).unwrap();
    s.run("edit.setValue", &json!({"row":0,"field":"class","value":"box","classStyle":true})).unwrap();
    let mark = s.notice_mark();
    let answer = s.run("gpkg.saveEdits", &json!({})).unwrap();
    assert!(answer["skippedFields"].as_array().unwrap().iter().any(|v| v == "class"));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("class") && n.text.contains("no column")));
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.dataset.value(0, l.dataset.field_index("class").unwrap()), &Cell::Text("box".into()));
    let export = directory.join("annotations.geojson");
    s.run("share.exportLayer", &json!({"path":export})).unwrap();
    let exported: Value = serde_json::from_slice(&std::fs::read(export).unwrap()).unwrap();
    assert_eq!(exported["features"][0]["properties"]["class"], "box");
}

#[test]
fn class_style_create_appends_without_recolouring_and_preserves_no_fill() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    use rustgis_map::Renderer;
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(Dataset::new("Classes", GeometryType::Polygon, vec![Field::new("class", FieldType::Text)]));
    s.active_layer = Some(id);
    let create = |value: &str| json!({"field":"class","value":value,"create":true});
    let initial = s.map().layer(id).unwrap().renderer.clone();
    s.run("layer.classStyle", &create("car")).unwrap();
    s.run("layer.classStyle", &json!({"value":"car","color":"#F3B82064","outline":"#102030","label":"Cars"})).unwrap();
    let before = s.map().layer(id).unwrap().renderer.clone();
    let depth = s.undo_depth();
    s.run("layer.classStyle", &create("box")).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    let after = s.map().layer(id).unwrap().renderer.clone();
    let (
        Renderer::Unique { classes: old, other: old_other, class_labels: old_labels, .. },
        Renderer::Unique { classes, other, class_labels, .. },
    ) = (&before, &after)
    else {
        panic!("Unique Values expected")
    };
    assert_eq!(classes.len(), 2);
    assert_eq!(classes[0], old[0]);
    assert_eq!(other, old_other);
    assert_eq!(class_labels, old_labels);
    assert_ne!(classes[0].1.fill.hex(), classes[1].1.fill.hex());
    assert!(after.legend().iter().any(|entry| entry.label == "box"));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().renderer, before);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.map().layer(id).unwrap().renderer, after);
    s.run("layer.noFill", &json!({})).unwrap();
    s.run("layer.classStyle", &create("bird")).unwrap();
    let Renderer::Unique { classes, .. } = &s.map().layer(id).unwrap().renderer else { panic!() };
    assert!(classes.iter().all(|(_, symbol)| symbol.fill.a() == 0), "adding a class respects No Fill");
    assert!(classes.iter().all(|(_, symbol)| symbol.stroke.a() > 0));
    s.run("layer.restoreFill", &json!({})).unwrap();
    let Renderer::Unique { classes, other, .. } = &s.map().layer(id).unwrap().renderer else { panic!() };
    let Renderer::Unique { classes: old, other: old_other, .. } = after else { panic!() };
    assert_eq!(&classes[..2], old.as_slice());
    assert_eq!(other, &old_other);
    assert_eq!(classes[2].1.fill.a(), other.fill.a());
    let Renderer::Single(base) = initial else { panic!() };
    assert_eq!(old_other, base, "Single Symbol keeps its symbol for other values");
}

#[test]
fn class_style_create_validates_and_bounds_the_automatic_palette() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    let mut s = new_session(Project::default());
    let id = s.map_mut().add_dataset(Dataset::new("Classes", GeometryType::Polygon, vec![Field::new("class", FieldType::Text)]));
    s.active_layer = Some(id);
    for bad in [
        json!({"create":true,"value":"box"}),
        json!({"create":true,"field":"absent","value":"box"}),
        json!({"create":true,"field":"class","other":true}),
        json!({"create":true,"field":"class","value":"  "}),
        json!({"create":true,"field":"class","value":" box"}),
        json!({"create":true,"field":"class","value":"<nUll>"}),
        json!({"create":true,"field":"class","value":"类".repeat(257)}),
        json!({"create":"yes","field":"class","value":"box"}),
        json!({"create":true,"field":"class","value":"box","color":"bad"}),
        json!({"value":"box","color":"#123456"}),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let depth = s.undo_depth();
        assert!(s.run("layer.classStyle", &bad).is_err(), "{bad}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!(s.undo_depth(), depth);
    }
    for i in 0..64 {
        s.run("layer.classStyle", &json!({"create":true,"field":"class","value":format!("class{i}")})).unwrap();
    }
    s.run("layer.classStyle", &json!({"create":null,"field":null,"value":"class0","label":"First"})).unwrap();
    let before = s.map().layer(id).unwrap().renderer.clone();
    let rustgis_map::Renderer::Unique { classes, .. } = &before else { panic!() };
    assert_eq!(classes.iter().map(|(_, symbol)| symbol.fill.hex()).collect::<std::collections::BTreeSet<_>>().len(), 64);
    assert!(s.run("layer.classStyle", &json!({"create":true,"field":"class","value":"one too many"})).unwrap_err().contains("64"));
    assert_eq!(s.map().layer(id).unwrap().renderer, before);
    assert!(s.map().layer(id).unwrap().dataset.features.is_empty(), "class creation needs no feature scan");
}

#[test]
fn layer_class_style_edits_one_class() {
    // #314: one class's colour and legend label, by command (the Symbology pane runs the same).
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "income_grp"})).unwrap();
    let renderer = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.clone();
    let value = renderer(&s).legend().into_iter().next().unwrap().label;
    // Legend rows are sorted by label (#218), so a renamed class moves: find its row from its
    // value, not its label, so an edit landing on another class can't pass.
    let class = |s: &Session| {
        let r = renderer(s);
        let rustgis_map::Renderer::Unique { classes, .. } = &r else { panic!("unique renderer expected") };
        let i = classes.iter().position(|(k, _)| *k == value).unwrap();
        let row = r.class_order().into_iter().position(|o| o == i).unwrap();
        r.class_entries().into_iter().nth(row).unwrap()
    };
    let r = s.run("layer.classStyle", &json!({"layer": "Countries", "value": value, "color": "#123456", "label": "Rich"})).unwrap();
    assert_eq!(r["label"], "Rich");
    assert!(r["color"].as_str().is_some_and(|c| c.starts_with("#123456")), "{r}");
    assert_eq!(class(&s).label, "Rich");
    // The renamed class sorts to a new legend row and keeps its own colour there.
    assert!(class(&s).symbol.fill.hex().starts_with("#123456"), "{:?}", class(&s));
    // One undo step, as every command is.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(class(&s).label, value);
    s.run("edit.redo", &Value::Null).unwrap();
    let edited = class(&s);
    assert_eq!(edited.label, "Rich");
    // Applying the symbology again on the same field keeps the edit; a new scheme recolours
    // every class and keeps the label.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "income_grp"})).unwrap();
    assert_eq!(class(&s), edited);
    s.run("layer.ramp", &json!({"layer": "Countries", "ramp": "Ember"})).unwrap();
    assert_eq!(class(&s).label, "Rich");
    assert_ne!(class(&s).symbol, edited.symbol);
    // The fallback class.
    s.run("layer.classStyle", &json!({"layer": "Countries", "other": true, "label": "Rest"})).unwrap();
    assert_eq!(renderer(&s).legend().last().map(|e| e.label.clone()).as_deref(), Some("Rest"));
    // Refused: no such class, the wrong way to name one, two at once, or nothing to change.
    for bad in [
        json!({"layer": "Countries", "value": "Atlantis", "color": "#000000"}),
        json!({"layer": "Countries", "index": 0, "color": "#000000"}),
        json!({"layer": "Countries", "value": value, "other": true, "label": "x"}),
        json!({"layer": "Countries", "value": value}),
        json!({"layer": "Countries", "value": value, "color": "red"}),
        json!({"layer": "Countries", "value": value, "color": "#000000", "label": 5}),
        json!({"layer": "Countries", "value": value, "label": null}),
        json!({"layer": "Countries", "value": value, "label": "x", "color": 5}),
        json!({"layer": "Countries", "value": value, "label": "x", "outline": true}),
    ] {
        assert!(s.run("layer.classStyle", &bad).is_err(), "{bad}");
    }
    // A malformed index says what is wrong with it.
    for index in [json!(0.5), json!(-1), json!("first")] {
        let err = s.run("layer.classStyle", &json!({"layer": "Countries", "index": index, "label": "x"})).unwrap_err();
        assert!(err.contains("whole number"), "{index}: {err}");
    }
    // A numeric value names its class as the data prints it, whether sent as an integer or not.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "pop_est"})).unwrap();
    // A whole value among the first classes (the smallest, as they're in numeric order).
    let rustgis_map::Renderer::Unique { classes, .. } = renderer(&s) else { panic!("unique renderer expected") };
    let whole = classes.iter().find_map(|(k, _)| k.parse::<i64>().ok().filter(|n| *n > 1000)).unwrap();
    for v in [json!(whole), json!(whole as f64)] {
        let r = s.run("layer.classStyle", &json!({"layer": "Countries", "value": v, "label": "Brazil"})).unwrap();
        assert_eq!(r["label"], "Brazil", "{v}");
    }
    // Graduated Colors, by number: the label replaces the range.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 3})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "Countries", "index": 2, "label": "Most populous"})).unwrap();
    assert_eq!(renderer(&s).legend().get(2).map(|e| e.label.clone()).as_deref(), Some("Most populous"));
    assert!(s.run("layer.classStyle", &json!({"layer": "Countries", "index": 3, "label": "x"})).is_err());
}

/// `layer.groupClasses`: several Unique Values classes become one legend entry (#3308).
#[test]
fn layer_group_classes_makes_one_legend_entry() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let renderer = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.clone();
    let before = renderer(&s);
    let rows = before.legend().len();
    let r = s.run("layer.groupClasses", &json!({"layer": "Countries", "values": ["Asia", "Africa"]})).unwrap();
    assert_eq!(r, json!({"label": "Asia, Africa", "values": ["Asia", "Africa"]}));
    assert_eq!(renderer(&s).legend().len(), rows - 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(renderer(&s), before);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(renderer(&s).legend().len(), rows - 1);
    // The group is the classes' own looks and labels: a saved project keeps it.
    let saved = serde_json::to_string(s.map()).unwrap();
    let opened: rustgis_map::Map = serde_json::from_str(&saved).unwrap();
    assert_eq!(opened.layer_by_name("Countries").unwrap().renderer, renderer(&s));
    // Refused, with nothing changed.
    let grouped = renderer(&s);
    for bad in [
        json!({"layer": "Countries"}),
        json!({"layer": "Countries", "values": "Asia"}),
        json!({"layer": "Countries", "values": []}),
        json!({"layer": "Countries", "values": ["Europe"]}),
        json!({"layer": "Countries", "values": ["Europe", "Atlantis"]}),
        json!({"layer": "Countries", "values": ["Europe", true]}),
        json!({"layer": "Countries", "values": ["Europe", "Oceania"], "label": 5}),
    ] {
        assert!(s.run("layer.groupClasses", &bad).is_err(), "{bad}");
    }
    assert_eq!(renderer(&s), grouped);
    // Numbers name their classes as the data prints them.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "pop_est"})).unwrap();
    let rustgis_map::Renderer::Unique { classes, .. } = renderer(&s) else { panic!("unique renderer expected") };
    let whole: Vec<i64> = classes.iter().filter_map(|(k, _)| k.parse().ok()).take(2).collect();
    let r = s.run("layer.groupClasses", &json!({"layer": "Countries", "values": [whole[0], whole[1] as f64], "label": "Few"})).unwrap();
    assert_eq!(r["values"], json!([whole[0].to_string(), whole[1].to_string()]));
    // Only Unique Values has classes to group.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 3})).unwrap();
    assert!(s.run("layer.groupClasses", &json!({"layer": "Countries", "values": ["a", "b"]})).is_err());
}

/// `layer.orderClasses`: the classes keep the order given (#3319); one undo brings the sort back.
#[test]
fn layer_order_classes_keeps_the_order_given() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let renderer = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.clone();
    let legend = |s: &Session| renderer(s).legend().into_iter().map(|e| e.label).collect::<Vec<_>>();
    let before = legend(&s);
    assert_eq!(before[..2], ["Africa", "Antarctica"]);
    let r = s.run("layer.orderClasses", &json!({"layer": "Countries", "values": ["Oceania", "Atlantis", "Asia"]})).unwrap();
    assert_eq!(r["skipped"], json!(["Atlantis"]));
    assert_eq!(r["classes"].as_array().unwrap()[..3], [json!("Oceania"), json!("Asia"), json!("Africa")]);
    assert!(s.notices.iter().any(|n| n.text == "1 value(s) with no class skipped: 'Atlantis'"), "{:?}", s.notices);
    let ordered = legend(&s);
    assert_eq!(ordered[..3], ["Oceania", "Asia", "Africa"]);
    assert_eq!(ordered.last().map(String::as_str), Some("<all other values>"));
    // Saved with the project.
    let saved = serde_json::to_string(s.map()).unwrap();
    let opened: rustgis_map::Map = serde_json::from_str(&saved).unwrap();
    assert_eq!(opened.layer_by_name("Countries").unwrap().renderer, renderer(&s));
    // Classify again: the classes keep their places.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    assert_eq!(legend(&s), ordered);
    // One undo each.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(legend(&s), ordered);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(legend(&s), before);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(legend(&s), ordered);
    s.run("layer.orderClasses", &json!({"layer": "Countries", "by": "name"})).unwrap();
    assert_eq!(legend(&s), before);
    let rustgis_map::Renderer::Unique { keep_order, .. } = renderer(&s) else { panic!("unique renderer expected") };
    assert!(!keep_order);
    let sorted = renderer(&s);
    for bad in [
        json!({"layer": "Countries"}),
        json!({"layer": "Countries", "values": []}),
        json!({"layer": "Countries", "values": "Asia"}),
        json!({"layer": "Countries", "values": [true]}),
        json!({"layer": "Countries", "by": "count"}),
        json!({"layer": "Countries", "values": ["Asia"], "by": "name"}),
    ] {
        assert!(s.run("layer.orderClasses", &bad).is_err(), "{bad}");
    }
    assert_eq!(renderer(&s), sorted);
    // An opacity No Fill saved stays with its class.
    s.run("layer.classStyle", &json!({"layer": "Countries", "value": "Asia", "color": "#FF000080"})).unwrap();
    s.run("layer.noFill", &json!({"layer": "Countries"})).unwrap();
    s.run("layer.orderClasses", &json!({"layer": "Countries", "values": ["Oceania", "Asia"]})).unwrap();
    s.run("layer.restoreFill", &json!({"layer": "Countries"})).unwrap();
    let rustgis_map::Renderer::Unique { classes, .. } = renderer(&s) else { panic!("unique renderer expected") };
    let alpha = |v: &str| classes.iter().find(|c| c.0 == v).map(|c| c.1.fill.a());
    assert_eq!(alpha("Asia"), Some(0x80));
    assert_ne!(alpha("Oceania"), Some(0x80));
    // Only Unique Values has classes to order.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "graduated", "field": "pop_est", "classes": 3})).unwrap();
    assert!(s.run("layer.orderClasses", &json!({"layer": "Countries", "by": "name"})).is_err());
}

/// A call that names no class changes nothing: no order kept, no undo step (#3367 review).
#[test]
fn layer_order_classes_that_names_no_class_is_refused() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let renderer = |s: &Session| s.map().layer_by_name("Countries").unwrap().renderer.clone();
    let before = renderer(&s);
    let err = s.run("layer.orderClasses", &json!({"layer": "Countries", "values": ["Atlantis", "Lemuria"]})).unwrap_err();
    assert!(err.contains("'Atlantis'") && err.contains("'Lemuria'"), "{err}");
    assert_eq!(renderer(&s), before);
    // A `by` that isn't text is refused, beside values too.
    assert!(s.run("layer.orderClasses", &json!({"layer": "Countries", "values": ["Asia"], "by": 5})).is_err());
    assert_eq!(renderer(&s), before);
    // A value named twice is skipped once.
    s.run("layer.orderClasses", &json!({"layer": "Countries", "values": ["Asia", "Atlantis", "Atlantis"]})).unwrap();
    assert_eq!(s.notices.last().map(|n| n.text.matches("Atlantis").count()), Some(1));
    // Past five, the rest are counted, not named.
    let values: Vec<String> = std::iter::once("Asia".to_string()).chain((1..=8).map(|i| format!("Nowhere {i}"))).collect();
    s.run("layer.orderClasses", &json!({"layer": "Countries", "values": values})).unwrap();
    assert_eq!(
        s.notices.last().map(|n| n.text.as_str()),
        Some("8 value(s) with no class skipped: 'Nowhere 1', 'Nowhere 2', 'Nowhere 3', 'Nowhere 4', 'Nowhere 5' and 3 more")
    );
}

/// Grouping says how many classes lost strokes or fills of their own, shown or hidden by No Fill,
/// and nothing when none did.
#[test]
fn layer_group_classes_says_what_stacks_it_replaced() {
    for hidden in [false, true] {
        let mut s = world();
        s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
        let group = |s: &mut Session, values: Value| {
            s.notices.clear();
            s.run("layer.groupClasses", &json!({"layer": "Countries", "values": values})).unwrap();
            s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("strokes or fills")).collect::<Vec<_>>()
        };
        assert!(group(&mut s, json!(["Africa", "Asia"])).is_empty(), "colours are what a group changes");
        let red = json!([{"color": "#FF0000"}]);
        for value in ["Europe", "Oceania"] {
            s.run("layer.fillLayers", &json!({"layer": "Countries", "value": value, "fills": red})).unwrap();
        }
        if hidden {
            s.run("layer.noFill", &json!({"layer": "Countries"})).unwrap();
        }
        // The same fills on both: nothing is lost.
        assert!(group(&mut s, json!(["Europe", "Oceania"])).is_empty());
        let said = group(&mut s, json!(["Africa", "Europe", "Oceania"]));
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].starts_with("2 class(es)"), "{said:?}");
    }
}

/// Grouping says how many classes had a legend label of their own that the group's replaced, and
/// nothing when none did.
#[test]
fn layer_group_classes_says_what_labels_it_replaced() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let group = |s: &mut Session, values: Value, label: &str| {
        s.notices.clear();
        s.run("layer.groupClasses", &json!({"layer": "Countries", "values": values, "label": label})).unwrap();
        s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("legend label")).collect::<Vec<_>>()
    };
    assert!(group(&mut s, json!(["Africa", "Asia"]), "AA").is_empty(), "no class had a label of its own");
    // The same label again replaces nothing.
    assert!(group(&mut s, json!(["Africa", "Asia"]), "AA").is_empty());
    s.run("layer.classStyle", &json!({"layer": "Countries", "value": "Europe", "label": "Old world"})).unwrap();
    // Two of the group above and the one typed by hand; Oceania had none.
    let said = group(&mut s, json!(["Africa", "Asia", "Europe", "Oceania"]), "All");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("3 class(es)") && said[0].contains("'All'"), "{said:?}");
}

/// Grouping says how many classes had a symbol, or an opacity No Fill hid, other than the one
/// they took, and nothing when none did.
#[test]
fn layer_group_classes_says_what_symbols_it_replaced() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let group = |s: &mut Session| {
        s.notices.clear();
        s.run("layer.groupClasses", &json!({"layer": "Countries", "values": ["Africa", "Asia", "Europe"]})).unwrap();
        s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("took the symbol")).collect::<Vec<_>>()
    };
    let said = group(&mut s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("2 class(es)") && said[0].contains("'Africa'"), "{said:?}");
    assert!(group(&mut s).is_empty(), "they look alike already");
    // Only the opacity No Fill hid differs.
    s.run("layer.classStyle", &json!({"layer": "Countries", "value": "Asia", "color": "#3B7DD820"})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "Countries", "value": "Africa", "color": "#3B7DD880"})).unwrap();
    s.run("layer.classStyle", &json!({"layer": "Countries", "value": "Europe", "color": "#3B7DD880"})).unwrap();
    s.run("layer.noFill", &json!({"layer": "Countries"})).unwrap();
    let said = group(&mut s);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("1 class(es)"), "{said:?}");
}

/// A group's label past the longest a legend keeps says how much of it was cut, whether it was
/// given or made from the values.
#[test]
fn layer_group_classes_says_when_it_cuts_the_label() {
    let mut s = world();
    let (a, b) = ("a".repeat(150), "b".repeat(150));
    let text = format!("x,y,v\n1,2,{a}\n2,3,{b}\n");
    s.run("layer.addDataText", &json!({"fileName": "long.csv", "text": text, "x": "x", "y": "y"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "long", "type": "unique", "field": "v"})).unwrap();
    let group = |s: &mut Session, label: Option<String>| {
        s.notices.clear();
        let mut p = json!({"layer": "long", "values": [a, b]});
        if let Some(label) = label {
            p["label"] = json!(label);
        }
        s.run("layer.groupClasses", &p).unwrap();
        s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("was cut")).collect::<Vec<_>>()
    };
    // 150 + ", " + 150.
    let said = group(&mut s, None);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("102 characters were left out"), "{said:?}");
    let said = group(&mut s, Some("y".repeat(250)));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("50 characters were left out"), "{said:?}");
    assert!(group(&mut s, Some(" short ".into())).is_empty());
    // Control characters at the ends are spaces, trimmed before anything is cut.
    assert!(group(&mut s, Some(format!("{}A", "\0".repeat(201)))).is_empty());
    // A space left at the cut goes too: the label is shorter than the most, and the count says so.
    let said = group(&mut s, Some(format!("{} z", "y".repeat(199))));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("at most 200") && said[0].contains("2 characters were left out"), "{said:?}");
}

/// A group made while No Fill hides the fills comes back from Restore Fill with one opacity.
#[test]
fn layer_group_classes_under_no_fill_restores_one_opacity() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    let first = |s: &Session| {
        let r = &s.map().layer(id).unwrap().renderer;
        r.class_entries().into_iter().find(|e| e.label == "AA").unwrap().symbol.fill
    };
    s.run("layer.classStyle", &json!({"layer": id, "value": "Africa", "color": "#12345640"})).unwrap();
    // Fills of their own, hidden by No Fill: the group takes the first one's (none for Africa).
    s.run("layer.fillLayers", &json!({"layer": id, "value": "Asia", "fills": [{"color": "#FF0000"}]})).unwrap();
    s.run("layer.noFill", &json!({"layer": id})).unwrap();
    s.run("layer.groupClasses", &json!({"layer": id, "values": ["Africa", "Asia"], "label": "AA"})).unwrap();
    s.run("layer.restoreFill", &json!({"layer": id})).unwrap();
    assert_eq!(first(&s).a(), 0x40);
    let rows = |s: &Session, label: &str| {
        let legend = s.map().layer(id).unwrap().renderer.legend();
        legend.into_iter().filter(|e| e.label == label).collect::<Vec<_>>()
    };
    assert_eq!(rows(&s, "AA").len(), 1);
    assert!(rows(&s, "AA")[0].fills.is_empty());
    // And a first class with fills gives them to the rest.
    s.run("layer.fillLayers", &json!({"layer": id, "value": "Africa", "fills": [{"color": "#00FF00"}]})).unwrap();
    s.run("layer.noFill", &json!({"layer": id})).unwrap();
    s.run("layer.groupClasses", &json!({"layer": id, "values": ["Africa", "Europe"], "label": "AE"})).unwrap();
    s.run("layer.restoreFill", &json!({"layer": id})).unwrap();
    assert_eq!(rows(&s, "AE").len(), 1);
    assert_eq!(rows(&s, "AE")[0].fills.len(), 1);
}

/// Every entry of a repeated value, the first class's too, comes back from Restore Fill with the
/// group's one opacity.
#[test]
fn layer_group_classes_under_no_fill_covers_a_repeated_first_value() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    let id = s.map().layer_by_name("Countries").unwrap().id;
    // A value listed twice, as an imported style can bring it, each at an opacity of its own.
    let rustgis_map::Renderer::Unique { classes, .. } = &mut s.map_mut().layer_mut(id).unwrap().renderer else {
        panic!("unique renderer expected")
    };
    let mut twin = classes.iter().find(|(k, _)| k == "Africa").unwrap().clone();
    twin.1.fill = twin.1.fill.with_alpha(0x20);
    classes.push(twin);
    s.run("layer.noFill", &json!({"layer": id})).unwrap();
    s.run("layer.groupClasses", &json!({"layer": id, "values": ["Africa", "Asia"], "label": "AA"})).unwrap();
    // The twin counts with Asia: it lost an opacity of its own, whatever its value.
    assert!(
        s.notices.iter().any(|n| n.text.starts_with("2 class(es) took the symbol of 'Africa'")),
        "{:?}",
        s.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
    );
    s.run("layer.restoreFill", &json!({"layer": id})).unwrap();
    let legend = s.map().layer(id).unwrap().renderer.legend();
    assert_eq!(legend.iter().filter(|e| e.label == "AA").count(), 1, "{legend:?}");
}

#[test]
fn layout_legends_list_what_the_frame_draws() {
    // #207's repro: classes taken before the query (or from a style) name values no drawn country has.
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "income_grp"})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": "continent = 'South America'"})).unwrap();
    let l = s.map().layer_by_name("Countries").unwrap();
    let rustgis_map::Renderer::Unique { classes, .. } = &l.renderer else { panic!("unique renderer expected") };
    assert!(classes.len() > 2, "{classes:?}");
    let shown: Vec<String> = l.shown_legend(4e7).unwrap().into_iter().map(|e| e.label).collect();
    let mut drawn: Vec<String> = {
        let fi = l.dataset.field_index("income_grp").unwrap();
        l.visible_rows().iter().enumerate().filter(|(_, v)| **v).map(|(r, _)| l.dataset.value(r, fi).to_string()).collect()
    };
    drawn.sort();
    drawn.dedup();
    let mut sorted = shown.clone();
    sorted.sort();
    assert_eq!(sorted, drawn, "only the classes South America has, and no <all other values>");
    assert!(shown.len() < classes.len());
    // The legend element lists what its frame draws unless told to list every class.
    s.run("layout.new", &json!({"page": "a4", "orientation": "portrait", "template": "map"})).unwrap();
    let legend =
        |s: &Session| s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").map(|e| (e.id, e.kind.clone())).unwrap();
    let (id, kind) = legend(&s);
    assert!(matches!(kind, rustgis_map::layout::ElementKind::Legend { all_classes: false, .. }), "{kind:?}");
    s.run("layout.update", &json!({"element": id, "allClasses": true})).unwrap();
    assert!(matches!(legend(&s).1, rustgis_map::layout::ElementKind::Legend { all_classes: true, hide_other: false, .. }));
    // <all other values> can be left out on its own, in either mode.
    s.run("layout.update", &json!({"element": id, "hideOther": true})).unwrap();
    assert!(matches!(legend(&s).1, rustgis_map::layout::ElementKind::Legend { all_classes: true, hide_other: true, .. }));
    // Read like every other on/off parameter (`b`): a value that is neither a bool, 1 or 0 nor
    // text keeps the setting, and text other than true/yes/1/on turns it off.
    s.run("layout.update", &json!({"element": id, "hideOther": 5})).unwrap();
    assert!(matches!(legend(&s).1, rustgis_map::layout::ElementKind::Legend { hide_other: true, .. }), "a number keeps the setting");
    s.run("layout.update", &json!({"element": id, "hideOther": "off"})).unwrap();
    assert!(matches!(legend(&s).1, rustgis_map::layout::ElementKind::Legend { hide_other: false, .. }));
    let r = s.run("layout.addElement", &json!({"kind": "legend", "allClasses": true})).unwrap();
    let added = r["element"].as_u64().unwrap() as u32;
    let kind = s.project.layouts[0].element(added).map(|e| e.kind.clone()).unwrap();
    assert!(matches!(kind, rustgis_map::layout::ElementKind::Legend { all_classes: true, .. }), "{kind:?}");
    // Layouts saved before the option open with it off.
    let old: rustgis_map::layout::ElementKind = serde_json::from_str(r#"{"Legend":{"frame":1,"title":"L"}}"#).unwrap();
    assert!(matches!(old, rustgis_map::layout::ElementKind::Legend { all_classes: false, hide_other: false, .. }));
}

/// A map frame's grid can be a measured grid (#1008): eastings and northings in a projected
/// system its step apart in metres, with whole or short labels; a system that isn't projected, or
/// isn't one, is refused; a change of type starts its step afresh.
#[test]
fn a_frames_grid_can_be_a_measured_grid() {
    use rustgis_map::layout::{ElementKind, GridKind};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id;
    let grid = |s: &Session| match &s.project.layouts[0].element(frame).unwrap().kind {
        ElementKind::MapFrame { grid, .. } => grid.clone(),
        k => panic!("{k:?}"),
    };
    s.run("layout.addElement", &json!({"kind": "grid", "step": 15})).unwrap();
    assert_eq!(grid(&s).unwrap().step, 15.0);
    // Measured: the step in metres (a graticule's 15° isn't carried over), the system named.
    s.run("layout.update", &json!({"element": frame, "grid": {"type": "measured", "crs": " EPSG:25832 "}})).unwrap();
    let g = grid(&s).unwrap();
    assert_eq!((g.kind, g.step, g.crs.as_deref(), g.short), (GridKind::Measured, 0.0, Some("EPSG:25832"), false));
    s.run("layout.update", &json!({"element": frame, "grid": {"step": 1000, "short": true}})).unwrap();
    let g = grid(&s).unwrap();
    assert_eq!((g.step, g.short), (1000.0, true));
    // Steps in metres: from a metre to 10,000 km, 0 picks one; past 90 isn't a graticule's limit.
    for (step, want) in [(0.25, 1.0), (1e12, rustgis_map::layout::MAX_MEASURED_STEP), (-5.0, 0.0), (250_000.0, 250_000.0)] {
        s.run("layout.update", &json!({"element": frame, "grid": {"step": step}})).unwrap();
        assert_eq!(grid(&s).unwrap().step, want, "{step}");
    }
    // A system by WKT or PROJ string too; "" goes back to the map's (or the UTM zone).
    s.run("layout.update", &json!({"element": frame, "grid": {"crs": "+proj=utm +zone=33 +datum=WGS84 +units=m +no_defs"}})).unwrap();
    assert!(grid(&s).unwrap().crs.unwrap().starts_with("+proj=utm"));
    s.run("layout.update", &json!({"element": frame, "grid": {"crs": ""}})).unwrap();
    assert_eq!(grid(&s).unwrap().crs, None);
    let before = grid(&s);
    for bad in [
        json!({"type": "utm"}),
        json!({"crs": "EPSG:4326"}),
        json!({"crs": "EPSG:1"}),
        json!({"crs": "not a system"}),
        json!({"crs": 25832}),
        json!({"crs": format!("EPSG:25832 {}", "x".repeat(rustgis_map::layout::MAX_GRID_CRS))}),
    ] {
        assert!(s.run("layout.update", &json!({"element": frame, "grid": bad})).is_err(), "{bad}");
        let mut p = bad.clone();
        p["kind"] = json!("grid");
        assert!(s.run("layout.addElement", &p).is_err(), "{bad}");
    }
    assert_eq!(grid(&s), before, "a refusal changes nothing");
    // Back to a graticule: degrees again, the step starting afresh; kept with the project.
    s.run("layout.update", &json!({"element": frame, "grid": {"type": "measured", "crs": "EPSG:2056", "step": 500}})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let reopened = new_session(serde_json::from_str(&text).unwrap());
    assert_eq!(
        match &reopened.project.layouts[0].element(frame).unwrap().kind {
            ElementKind::MapFrame { grid, .. } => grid.clone(),
            _ => None,
        },
        grid(&s)
    );
    s.run("layout.update", &json!({"element": frame, "grid": {"type": "graticule"}})).unwrap();
    let g = grid(&s).unwrap();
    assert_eq!((g.kind, g.step), (GridKind::Graticule, 0.0));
    s.run("layout.update", &json!({"element": frame, "grid": {"step": 500}})).unwrap();
    assert_eq!(grid(&s).unwrap().step, 90.0, "a graticule's step is degrees");
    // It draws (a PNG of the page).
    let path = std::env::temp_dir().join(format!("rustgis-measured-{}.png", std::process::id()));
    s.run("layout.update", &json!({"element": frame, "grid": {"type": "measured", "step": 1000000}})).unwrap();
    s.run("layout.export", &json!({"path": path, "dpi": 72})).unwrap();
    assert!(std::fs::metadata(&path).is_ok_and(|m| m.len() > 1000));
    let _ = std::fs::remove_file(&path);
}

/// Grids, north arrows and scale bars take their cartographic options through commands (#327):
/// checked before anything changes, kept when other options change, and saved with the layout.
#[test]
fn layout_surrounds_take_cartographic_options() {
    use rustgis_map::Rgba;
    use rustgis_map::layout::{ArrowStyle, CoordFormat, ElementKind, GridEdges, GridStyle, ScaleBarStyle, ScaleUnits};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let find = |s: &Session, code: &str| s.project.layouts[0].elements.iter().find(|e| e.kind.code() == code).unwrap().clone();
    let frame = find(&s, "mapFrame").id;
    let grid = |s: &Session| match &s.project.layouts[0].element(frame).unwrap().kind {
        ElementKind::MapFrame { grid, .. } => grid.clone(),
        k => panic!("{k:?}"),
    };
    // A grid with ticks along the top and right edges, in degrees and minutes.
    s.run(
        "layout.addElement",
        &json!({"kind": "grid", "step": 0.5, "style": "ticks", "tickLength": 3, "format": "dms", "edges": ["top", "right"], "labelOrientation": "vertical"}),
    )
    .unwrap();
    let g = grid(&s).unwrap();
    assert_eq!((g.step, g.style, g.tick_length, g.format), (0.5, GridStyle::Ticks, 3.0, CoordFormat::Dms));
    assert_eq!(g.edges, GridEdges { top: true, bottom: false, left: false, right: true });
    // Adding it again changes only what is named; a bad value changes nothing.
    s.run("layout.addElement", &json!({"kind": "grid", "width": 1.5, "hemisphere": false})).unwrap();
    let g2 = grid(&s).unwrap();
    assert_eq!((g2.width, g2.hemisphere, g2.style, g2.step), (1.5, false, GridStyle::Ticks, 0.5));
    for bad in [json!({"style": "dotted"}), json!({"format": "utm"}), json!({"edges": ["middle"]}), json!({"labelOrientation": "diagonal"})]
    {
        let mut p = bad.clone();
        p["kind"] = json!("grid");
        assert!(s.run("layout.addElement", &p).is_err(), "{bad}");
        assert!(s.run("layout.update", &json!({"element": frame, "grid": bad})).is_err(), "{bad}");
    }
    assert_eq!(grid(&s).unwrap(), g2);
    // The frame's properties edit, remove and restore its grid; sizes are clamped.
    s.run("layout.update", &json!({"element": frame, "grid": {"style": "linesAndTicks", "tickLength": 1e9, "edges": "bottom, left"}}))
        .unwrap();
    let g3 = grid(&s).unwrap();
    assert_eq!((g3.style, g3.tick_length, g3.edges), (GridStyle::LinesAndTicks, rustgis_map::layout::MAX_TICK_MM, GridEdges::default()));
    s.run("layout.update", &json!({"element": frame, "grid": null})).unwrap();
    assert_eq!(grid(&s), Some(g3), "null is not set: the grid stays");
    s.run("layout.update", &json!({"element": frame, "grid": false})).unwrap();
    assert!(grid(&s).is_none());
    s.run("layout.update", &json!({"element": frame, "grid": true})).unwrap();
    assert_eq!(grid(&s), Some(rustgis_map::layout::Grid::default()));
    let arrow = find(&s, "northArrow").id;
    assert!(s.run("layout.update", &json!({"element": arrow, "grid": true})).is_err(), "only frames have grids");
    // North arrows: a style and colours.
    s.run("layout.update", &json!({"element": arrow, "style": "compass", "fill": "#AA0000"})).unwrap();
    assert!(matches!(
        find(&s, "northArrow").kind,
        ElementKind::NorthArrow { style: ArrowStyle::Compass, fill, outline, .. } if fill == Rgba::rgb(0xAA, 0, 0) && outline == Rgba::rgb(0x22, 0x22, 0x22)
    ));
    assert!(s.run("layout.update", &json!({"element": arrow, "style": "sundial"})).is_err());
    assert!(s.run("layout.update", &json!({"element": arrow, "outline": "red"})).is_err());
    assert!(matches!(find(&s, "northArrow").kind, ElementKind::NorthArrow { style: ArrowStyle::Compass, .. }));
    let star = s.run("layout.addElement", &json!({"kind": "northArrow", "style": "STAR"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(matches!(s.project.layouts[0].element(star).unwrap().kind, ElementKind::NorthArrow { style: ArrowStyle::Star, .. }));
    // Scale bars: units, divisions and a style; divisions out of range are refused, not held.
    let bar = find(&s, "scaleBar").id;
    let before = find(&s, "scaleBar").kind.clone();
    for divisions in [json!(99), json!(50), json!(0), json!(-3), json!(2.5)] {
        let err = s.run("layout.update", &json!({"element": bar, "units": "mi", "divisions": divisions})).unwrap_err();
        assert_eq!(err, "divisions is a whole number from 1 to 10", "{divisions}");
        assert_eq!(find(&s, "scaleBar").kind, before, "{divisions}: a refused update changes nothing");
    }
    s.run("layout.update", &json!({"element": bar, "units": "mi", "divisions": 10, "style": "stepped"})).unwrap();
    assert!(matches!(
        find(&s, "scaleBar").kind,
        ElementKind::ScaleBar { units: ScaleUnits::Miles, divisions: 10, style: ScaleBarStyle::Stepped, .. }
    ));
    s.run("layout.update", &json!({"element": bar, "divisions": "2"})).unwrap();
    assert!(matches!(find(&s, "scaleBar").kind, ElementKind::ScaleBar { units: ScaleUnits::Miles, divisions: 2, .. }));
    // Its colours: the lines and labels, and the alternating bar's light divisions; one given
    // leaves the other as it was.
    assert!(matches!(
        find(&s, "scaleBar").kind,
        ElementKind::ScaleBar { color, fill, .. } if color == Rgba::rgb(0x22, 0x22, 0x22) && fill == Rgba::rgb(0xFF, 0xFF, 0xFF)
    ));
    s.run("layout.update", &json!({"element": bar, "color": "#1F4E79"})).unwrap();
    s.run("layout.update", &json!({"element": bar, "fill": "#00000080"})).unwrap();
    assert!(matches!(find(&s, "scaleBar").kind, ElementKind::ScaleBar { fill, .. } if fill == Rgba::new(0, 0, 0, 0x80)));
    s.run("layout.update", &json!({"element": bar, "fill": "#FDE68A"})).unwrap();
    assert!(matches!(
        find(&s, "scaleBar").kind,
        ElementKind::ScaleBar { color, fill, divisions: 2, .. }
            if color == Rgba::rgb(0x1F, 0x4E, 0x79) && fill == Rgba::rgb(0xFD, 0xE6, 0x8A)
    ));
    let bad = [
        json!({"units": "parsecs"}),
        json!({"divisions": "many"}),
        json!({"style": "zigzag"}),
        json!({"color": "red"}),
        json!({"fill": "#12"}),
        json!({"fill": 5}),
        json!({"color": [255, 0, 0]}),
    ];
    for bad in bad {
        let mut p = bad.clone();
        p["element"] = json!(bar);
        assert!(s.run("layout.update", &p).is_err(), "{bad}");
    }
    // A text's colour is refused as anything but text, when updated as when added; null keeps it.
    let text = s.run("layout.addElement", &json!({"kind": "text", "text": "T", "color": "#1F4E79"})).unwrap();
    let text = text["element"].as_u64().unwrap() as u32;
    let text_color = |s: &Session| match &s.project.layouts[0].element(text).unwrap().kind {
        ElementKind::Text { color, .. } => *color,
        _ => panic!("a text"),
    };
    for bad in [json!(5), json!([255, 0, 0]), json!(true)] {
        assert!(s.run("layout.addElement", &json!({"kind": "text", "text": "U", "color": bad})).is_err(), "{bad}");
        assert!(s.run("layout.update", &json!({"element": text, "color": bad})).is_err(), "{bad}");
    }
    s.run("layout.update", &json!({"element": text, "color": null, "text": "V"})).unwrap();
    assert_eq!(text_color(&s), Rgba::rgb(0x1F, 0x4E, 0x79));
    s.run("layout.update", &json!({"element": text, "color": "#B91C1C"})).unwrap();
    assert_eq!(text_color(&s), Rgba::rgb(0xB9, 0x1C, 0x1C));
    let added = s.run("layout.addElement", &json!({"kind": "scaleBar", "units": "feet", "style": "line", "color": "#B91C1C"})).unwrap();
    let added = added["element"].as_u64().unwrap() as u32;
    assert!(matches!(
        s.project.layouts[0].element(added).unwrap().kind,
        ElementKind::ScaleBar { units: ScaleUnits::Feet, divisions: 4, style: ScaleBarStyle::Line, color, fill, .. }
            if color == Rgba::rgb(0xB9, 0x1C, 0x1C) && fill == Rgba::rgb(0xFF, 0xFF, 0xFF)
    ));
    // The page draws with them all, and they survive a save.
    let out = std::env::temp_dir().join(format!("rustgis-surrounds-{}.png", std::process::id()));
    s.run("layout.export", &json!({"path": out.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&out);
    let text = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let back: rustgis_map::layout::Layout = serde_json::from_str(&text).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

/// A text's block alignment, line spacing and case through layout.addElement and layout.update:
/// names and numbers checked before anything changes, refused for other elements, null leaving
/// them as they are, one undo step, saved with the layout.
#[test]
fn layout_texts_take_a_block_alignment_line_spacing_and_case() {
    use rustgis_map::layout::{ElementKind, TextCase, TextVAlign};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let title = s.project.layouts[0].elements.iter().find(|e| e.name == "Title").unwrap().id;
    let block = |s: &Session, id: u32| match &s.project.layouts[0].element(id).unwrap().kind {
        ElementKind::Text { valign, line_spacing, case, .. } => (*valign, *line_spacing, *case),
        k => panic!("{k:?}"),
    };
    let plain = (TextVAlign::Top, 1.0, TextCase::None);
    assert_eq!(block(&s, title), plain);
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": title, "valign": "middle", "lineSpacing": 1.5, "case": "upper"})).unwrap();
    let all = (TextVAlign::Middle, 1.5, TextCase::Upper);
    assert_eq!((block(&s, title), s.undo_depth()), (all, depth + 1));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(block(&s, title), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(block(&s, title), all);
    // Names in any case and with spaces, centre for middle; a number as text; the limits taken.
    s.run("layout.update", &json!({"element": title, "valign": " Bottom ", "lineSpacing": "2", "case": "LOWER"})).unwrap();
    assert_eq!(block(&s, title), (TextVAlign::Bottom, 2.0, TextCase::Lower));
    s.run("layout.update", &json!({"element": title, "valign": "centre", "lineSpacing": 0.5})).unwrap();
    assert_eq!(block(&s, title), (TextVAlign::Middle, 0.5, TextCase::Lower));
    s.run("layout.update", &json!({"element": title, "lineSpacing": 3})).unwrap();
    assert_eq!(block(&s, title), (TextVAlign::Middle, 3.0, TextCase::Lower));
    // Null leaves each as it is, as for wrap.
    s.run("layout.update", &json!({"element": title, "valign": null, "lineSpacing": null, "case": null})).unwrap();
    assert_eq!(block(&s, title), (TextVAlign::Middle, 3.0, TextCase::Lower));
    // A bad value changes nothing, not even the good values given with it.
    let before = block(&s, title);
    for bad in [
        json!({"valign": "baseline"}),
        json!({"valign": 2}),
        json!({"valign": true}),
        json!({"valign": ["top"]}),
        json!({"lineSpacing": 0.49}),
        json!({"lineSpacing": 3.01}),
        json!({"lineSpacing": -1}),
        json!({"lineSpacing": "wide"}),
        json!({"lineSpacing": "NaN"}),
        json!({"lineSpacing": "1e309"}),
        json!({"lineSpacing": {}}),
        json!({"case": "title"}),
        json!({"case": 1}),
        json!({"case": ""}),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(title);
        p["size"] = json!(30);
        p["case"] = p.get("case").cloned().unwrap_or(json!("upper"));
        assert!(s.run("layout.update", &p).is_err(), "{bad}");
        assert_eq!(block(&s, title), before, "{bad}");
        assert!(matches!(s.project.layouts[0].element(title).unwrap().kind, ElementKind::Text { size, .. } if size != 30.0), "{bad}");
    }
    // Added: text and dynamicText take them; a bad one adds nothing.
    let count = s.project.layouts[0].elements.len();
    for kind in ["text", "dynamicText"] {
        let id =
            s.run("layout.addElement", &json!({"kind": kind, "valign": "bottom", "lineSpacing": 1.25, "case": "upper"})).unwrap()["element"]
                .as_u64()
                .unwrap() as u32;
        assert_eq!(block(&s, id), (TextVAlign::Bottom, 1.25, TextCase::Upper), "{kind}");
    }
    assert!(s.run("layout.addElement", &json!({"kind": "text", "lineSpacing": 4})).is_err());
    assert!(s.run("layout.addElement", &json!({"kind": "text", "valign": "baseline"})).is_err());
    assert!(s.run("layout.addElement", &json!({"kind": "text", "case": "title"})).is_err());
    assert_eq!(s.project.layouts[0].elements.len(), count + 2);
    // Other kinds refuse them with one message; null is not refused there, as wrap's isn't.
    let bar = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "scaleBar").unwrap().id;
    for key in ["valign", "lineSpacing", "case"] {
        let value = if key == "lineSpacing" { json!(1.5) } else { json!("middle") };
        let err = s.run("layout.update", &json!({"element": bar, key: value})).unwrap_err().to_string();
        assert!(err.contains("only text elements take a vertical alignment, line spacing or case"), "{key}: {err}");
        let err = s.run("layout.addElement", &json!({"kind": "legend", key: value})).unwrap_err().to_string();
        assert!(err.contains("only text elements take"), "{key}: {err}");
        s.run("layout.update", &json!({"element": bar, key: null})).unwrap();
    }
    assert_eq!(s.project.layouts[0].elements.len(), count + 2);
    // Saved with the layout and read back.
    let back: rustgis_map::layout::Layout = serde_json::from_value(serde_json::to_value(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

/// A wider line spacing that leaves lines out of a text's box is said at once, a tighter one that
/// draws them all says nothing, and a case or a block alignment that moves ink past the page's
/// edge is said.
#[test]
fn layout_update_says_the_lines_a_wider_line_spacing_leaves_out() {
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" | ");
    let add = |s: &mut Session, p: Value| s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    let mark = s.notice_mark();
    let id = add(&mut s, json!({"kind": "text", "text": "one\ntwo\nthree\nfour\nfive", "size": 12, "x": 20, "y": 20, "w": 60, "h": 25}));
    assert_eq!(said(&s, mark), "", "all five lines fit");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "lineSpacing": 2})).unwrap();
    let wider = said(&s, mark);
    assert!(wider.contains("2 lines of the text") && wider.contains("don't fit its box"), "{wider}");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "lineSpacing": 1})).unwrap();
    assert_eq!(said(&s, mark), "", "back at the usual spacing they all fit");
    // Upper case widens an unwrapped line past the page's right edge: its box placed so the line
    // in lower case ends inside the page and in upper case past it.
    let words = "The Quick Brown Fox Jumps";
    let width = |s: &str| rustgis_engine::render::report::width_mm(s, 12.0, false);
    let (lower, upper) = (width(&words.to_lowercase()), width(&words.to_uppercase()));
    assert!(upper - lower > 4.0, "{lower} {upper}");
    let x = 297.0 - (lower + upper) / 2.0;
    let line = add(&mut s, json!({"kind": "text", "text": words, "size": 12, "x": x, "y": 100, "w": 10, "h": 10}));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": line, "case": "lower"})).unwrap();
    assert_eq!(said(&s, mark), "", "in lower case it is on the page");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": line, "case": "upper"})).unwrap();
    assert!(said(&s, mark).contains("runs off the page"), "{}", said(&s, mark));
    // At the top of a box reaching past the page's foot its line is on the page; at the bottom, not.
    let low = add(&mut s, json!({"kind": "text", "text": "Note", "size": 12, "x": 20, "y": 190, "w": 60, "h": 40}));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": low, "valign": "top"})).unwrap();
    assert_eq!(said(&s, mark), "", "at the top it is on the page");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": low, "valign": "bottom"})).unwrap();
    assert!(said(&s, mark).contains("runs off the page"), "{}", said(&s, mark));
}

/// A legend's fit and layer names through layout.addElement and layout.update: names checked
/// before anything changes, refused for other elements, null leaving them as they are, one undo
/// step, saved with the layout; up to six columns; `fit` read by kind, a scale bar keeping its own.
#[test]
fn layout_legends_take_a_fit_and_layer_names() {
    use rustgis_map::layout::{ElementKind, LayerNames, LegendFit, ScaleBarFit};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id;
    let bar = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "scaleBar").unwrap().id;
    let of = |s: &Session| match &s.project.layouts[0].element(legend).unwrap().kind {
        ElementKind::Legend { fit, show_layer_names, columns, .. } => (*fit, *show_layer_names, *columns),
        k => panic!("{k:?}"),
    };
    assert_eq!(of(&s), (LegendFit::Manual, LayerNames::Shown, 1));
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"element": legend, "fit": "adjustColumnsAndSize", "showLayerNames": false, "columns": 6})).unwrap();
    assert_eq!((of(&s), s.undo_depth()), ((LegendFit::AdjustColumnsAndSize, LayerNames::Hidden, 6), depth + 1));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(of(&s), (LegendFit::Manual, LayerNames::Shown, 1));
    s.run("edit.redo", &Value::Null).unwrap();
    s.run("layout.update", &json!({"element": legend, "fit": " ADJUSTSIZE "})).unwrap();
    assert_eq!(of(&s).0, LegendFit::AdjustSize);
    s.run("layout.update", &json!({"element": legend, "fit": null, "showLayerNames": null, "columns": null})).unwrap();
    assert_eq!(of(&s), (LegendFit::AdjustSize, LayerNames::Hidden, 6), "null leaves each as it is");
    // The defaults are given back by naming them.
    s.run("layout.update", &json!({"element": legend, "fit": "manual", "showLayerNames": true})).unwrap();
    assert_eq!(of(&s), (LegendFit::Manual, LayerNames::Shown, 6));
    s.run("layout.update", &json!({"element": legend, "fit": "adjustSize", "showLayerNames": false})).unwrap();
    // A bad value changes nothing, not even the good values given with it.
    let before = of(&s);
    for bad in [
        json!({"fit": "adjustFrame"}),
        json!({"fit": "adjustWidth"}),
        json!({"fit": 2}),
        json!({"fit": ["manual"]}),
        json!({"fit": ""}),
        json!({"showLayerNames": "false"}),
        json!({"showLayerNames": 0}),
        json!({"showLayerNames": {}}),
        json!({"columns": 7}),
        json!({"columns": 0}),
        json!({"columns": 2.5}),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(legend);
        p["title"] = json!("Changed");
        p["showNoData"] = json!(true);
        assert!(s.run("layout.update", &p).is_err(), "{bad}");
        assert_eq!(of(&s), before, "{bad}");
        assert!(
            matches!(&s.project.layouts[0].element(legend).unwrap().kind,
                ElementKind::Legend { title, show_no_data: false, .. } if title != "Changed"),
            "{bad}"
        );
    }
    let err = s.run("layout.update", &json!({"element": legend, "fit": "adjustWidth"})).unwrap_err().to_string();
    assert!(err.contains("fit is manual, adjustSize, adjustColumns or adjustColumnsAndSize"), "{err}");
    let err = s.run("layout.update", &json!({"element": legend, "showLayerNames": "no"})).unwrap_err().to_string();
    assert!(err.contains("showLayerNames is true or false"), "{err}");
    // The scale bar keeps its own fit; a legend's name there is refused as before.
    s.run("layout.update", &json!({"element": bar, "fit": "adjustWidth"})).unwrap();
    assert!(matches!(s.project.layouts[0].element(bar).unwrap().kind, ElementKind::ScaleBar { fit: ScaleBarFit::AdjustWidth, .. }));
    let err = s.run("layout.update", &json!({"element": bar, "fit": "adjustSize"})).unwrap_err().to_string();
    assert!(err.contains("fit is adjustDivisionValue, adjustDivision or adjustWidth"), "{err}");
    let err = s.run("layout.update", &json!({"element": bar, "showLayerNames": false})).unwrap_err().to_string();
    assert!(err.contains("only legends take showLayerNames"), "{err}");
    assert!(matches!(s.project.layouts[0].element(bar).unwrap().kind, ElementKind::ScaleBar { fit: ScaleBarFit::AdjustWidth, .. }));
    // Other kinds: fit and showLayerNames refused, null not.
    let title = s.project.layouts[0].elements.iter().find(|e| e.name == "Title").unwrap().id;
    let err = s.run("layout.update", &json!({"element": title, "fit": "adjustSize"})).unwrap_err().to_string();
    assert!(err.contains("only legends and scale bars take fit"), "{err}");
    let err = s.run("layout.update", &json!({"element": title, "showLayerNames": true})).unwrap_err().to_string();
    assert!(err.contains("only legends take showLayerNames"), "{err}");
    let err = s.run("layout.update", &json!({"element": title, "showLayerNames": 1})).unwrap_err().to_string();
    assert!(err.contains("showLayerNames is true or false"), "a wrong kind of value is said as such: {err}");
    s.run("layout.update", &json!({"element": title, "fit": null, "showLayerNames": null})).unwrap();
    let err = s.run("layout.addElement", &json!({"kind": "text", "fit": "manual"})).unwrap_err().to_string();
    assert!(err.contains("only legends and scale bars take fit"), "{err}");
    let err = s.run("layout.addElement", &json!({"kind": "northArrow", "showLayerNames": false})).unwrap_err().to_string();
    assert!(err.contains("only legends take showLayerNames"), "{err}");
    // Given beside a key the element does take, the refused one still changes nothing, the valid
    // one included: no element moved or added, no undo step.
    let (layout, depth) = (s.project.layouts[0].clone(), s.undo_depth());
    for (refused, said) in [
        (json!({"fit": "adjustSize"}), "only legends and scale bars take fit"),
        (json!({"showLayerNames": false}), "only legends take showLayerNames"),
    ] {
        let mut update = refused.clone();
        update["element"] = json!(title);
        update["x"] = json!(42);
        let err = s.run("layout.update", &update).unwrap_err().to_string();
        assert!(err.contains(said), "{update}: {err}");
        let mut added = refused.clone();
        added["kind"] = json!("text");
        added["x"] = json!(42);
        let err = s.run("layout.addElement", &added).unwrap_err().to_string();
        assert!(err.contains(said), "{added}: {err}");
        assert_eq!((&s.project.layouts[0], s.undo_depth()), (&layout, depth), "{refused}");
    }
    // Added: the legend takes them; a bad one adds nothing.
    let count = s.project.layouts[0].elements.len();
    let id = s.run("layout.addElement", &json!({"kind": "legend", "fit": "adjustColumns", "showLayerNames": false, "columns": 4})).unwrap()
        ["element"]
        .as_u64()
        .unwrap() as u32;
    assert!(matches!(
        s.project.layouts[0].element(id).unwrap().kind,
        ElementKind::Legend { fit: LegendFit::AdjustColumns, show_layer_names: LayerNames::Hidden, columns: 4, .. }
    ));
    let plain = s.run("layout.addElement", &json!({"kind": "legend", "fit": null, "showLayerNames": null})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    assert!(matches!(
        s.project.layouts[0].element(plain).unwrap().kind,
        ElementKind::Legend { fit: LegendFit::Manual, show_layer_names: LayerNames::Shown, columns: 1, .. }
    ));
    for bad in [
        json!({"kind": "legend", "fit": "shrink"}),
        json!({"kind": "legend", "showLayerNames": "true"}),
        json!({"kind": "scaleBar", "fit": "adjustColumns"}),
        json!({"kind": "colorbar", "fit": "adjustWidth"}),
    ] {
        assert!(s.run("layout.addElement", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.project.layouts[0].elements.len(), count + 2);
    let back: rustgis_map::layout::Layout = serde_json::from_value(serde_json::to_value(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

/// A legend title whose wrapped lines its box has no height for says how many are left out, when
/// the legend is added and when its title is set; a title that fits its box says nothing (#3129).
#[test]
fn a_legend_title_whose_lines_leave_its_box_is_said() {
    let said = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|n| n.contains("of the text")).collect()
    };
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    // A box as tall as one line of title, so the lines a long title wraps to past its first are left out.
    let h = rustgis_engine::render::layout::legend_title_mm(9.0) + 0.5;
    let long = "A very long legend title that is much wider than the legend itself";
    let mark = s.notice_mark();
    let added = json!({"kind": "legend", "allClasses": true, "columns": 1, "title": long, "x": 10, "y": 10, "w": 30.0, "h": h});
    let id = s.run("layout.addElement", &added).unwrap()["element"].clone();
    assert_eq!(said(&s, mark).len(), 1, "{:?}", said(&s, mark));
    assert!(said(&s, mark)[0].contains("drawn; make the box taller"), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "title": "Key"})).unwrap();
    assert_eq!(said(&s, mark), Vec::<String>::new());
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "title": long})).unwrap();
    assert_eq!(said(&s, mark).len(), 1, "{:?}", said(&s, mark));
}

/// A scale bar's details through layout.addElement and layout.update: names and numbers checked
/// before anything changes, refused for other elements, one undo step, saved with the layout.
#[test]
fn layout_scale_bars_take_their_details() {
    use rustgis_map::layout::{ElementKind, LAYOUT_TEXT_SIZE, SCALE_BAR_TEXT_PT, ScaleBarFit, ScaleLabelPosition, UnitLabelPosition};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let find = |s: &Session, code: &str| s.project.layouts[0].elements.iter().find(|e| e.kind.code() == code).unwrap().clone();
    let bar = find(&s, "scaleBar").id;
    let details = |s: &Session, id: u32| match &s.project.layouts[0].element(id).unwrap().kind {
        ElementKind::ScaleBar {
            subdivisions,
            divisions_before_zero,
            label_position,
            unit_label,
            unit_label_position,
            decimals,
            text_size,
            fit,
            ..
        } => {
            (*subdivisions, *divisions_before_zero, *label_position, unit_label.clone(), *unit_label_position, *decimals, *text_size, *fit)
        }
        k => panic!("{k:?}"),
    };
    let plain =
        (0, 0, ScaleLabelPosition::Above, None, UnitLabelPosition::AfterLabels, None, SCALE_BAR_TEXT_PT, ScaleBarFit::AdjustDivisionValue);
    assert_eq!(details(&s, bar), plain);
    s.run(
        "layout.update",
        &json!({"element": bar, "subdivisions": 3, "divisionsBeforeZero": 1, "labelPosition": "below", "unitLabel": "Feet",
            "unitLabelPosition": "afterBar", "decimals": 2, "textSize": 10.5, "fit": "adjustDivision"}),
    )
    .unwrap();
    let all = (
        3,
        1,
        ScaleLabelPosition::Below,
        Some("Feet".to_string()),
        UnitLabelPosition::AfterBar,
        Some(2),
        10.5,
        ScaleBarFit::AdjustDivision,
    );
    assert_eq!(details(&s, bar), all);
    // One undo step brings the whole bar back.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(details(&s, bar), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(details(&s, bar), all);
    // One changed keeps the others; names ignore case and spaces; a count may come as text.
    s.run("layout.update", &json!({"element": bar, "units": "feet", "textSize": 12, "fit": " AdjustWidth "})).unwrap();
    assert_eq!((details(&s, bar).6, details(&s, bar).7), (12.0, ScaleBarFit::AdjustWidth));
    // Null keeps a value, except a unit label's: the abbreviation again. "" prints none. 1 subdivision is none.
    s.run("layout.update", &json!({"element": bar, "decimals": null, "fit": null, "unitLabel": "", "subdivisions": 1})).unwrap();
    assert_eq!((details(&s, bar).0, details(&s, bar).3.clone(), details(&s, bar).5), (0, Some(String::new()), Some(2)));
    // Decimals as a chart's: "auto" gives each label the decimals it needs again; 0 is fixed.
    s.run("layout.update", &json!({"element": bar, "decimals": " Auto "})).unwrap();
    assert_eq!(details(&s, bar).5, None);
    s.run("layout.update", &json!({"element": bar, "decimals": 0})).unwrap();
    assert_eq!(details(&s, bar).5, Some(0));
    // A whole number as the counts take it: a numeric string or a float with no fraction.
    s.run("layout.update", &json!({"element": bar, "decimals": "2"})).unwrap();
    assert_eq!(details(&s, bar).5, Some(2));
    s.run("layout.update", &json!({"element": bar, "decimals": 1.0})).unwrap();
    assert_eq!(details(&s, bar).5, Some(1));
    s.run("layout.update", &json!({"element": bar, "decimals": 0})).unwrap();
    s.run("layout.update", &json!({"element": bar, "unitLabel": null})).unwrap();
    assert_eq!(details(&s, bar).3, None);
    // The limits themselves are taken.
    s.run(
        "layout.update",
        &json!({"element": bar, "subdivisions": 10, "divisionsBeforeZero": 2, "decimals": 3, "textSize": 4, "unitLabel": "x".repeat(100)}),
    )
    .unwrap();
    s.run("layout.update", &json!({"element": bar, "textSize": 100})).unwrap();
    assert_eq!(details(&s, bar).6, *LAYOUT_TEXT_SIZE.end());
    // Divisions and divisions before zero are at most ten together: refused past it, as given
    // together or against what the bar has (it has two before zero), and nothing changes.
    let before = details(&s, bar);
    for bad in [json!({"divisions": 10, "divisionsBeforeZero": 2}), json!({"divisions": 9})] {
        let mut p = bad.clone();
        p["element"] = json!(bar);
        let err = s.run("layout.update", &p).unwrap_err().to_string();
        assert!(err.contains("at most 10 together"), "{bad}: {err}");
        assert_eq!(details(&s, bar), before, "{bad}");
        assert!(matches!(find(&s, "scaleBar").kind, ElementKind::ScaleBar { divisions: 4, .. }), "{bad}");
    }
    let count = s.project.layouts[0].elements.len();
    assert!(s.run("layout.addElement", &json!({"kind": "scaleBar", "divisions": 10, "divisionsBeforeZero": 2})).is_err());
    assert_eq!(s.project.layouts[0].elements.len(), count);
    // Ten in all is taken, and so is a lower count against the same bar.
    s.run("layout.update", &json!({"element": bar, "divisions": 8, "divisionsBeforeZero": 2})).unwrap();
    assert!(matches!(find(&s, "scaleBar").kind, ElementKind::ScaleBar { divisions: 8, divisions_before_zero: 2, .. }));
    s.run("layout.update", &json!({"element": bar, "divisions": 4})).unwrap();
    // A bad value changes nothing, not even the good values given with it.
    let before = details(&s, bar);
    for bad in [
        json!({"subdivisions": 11}),
        json!({"subdivisions": -1}),
        json!({"subdivisions": 2.5}),
        json!({"subdivisions": "many"}),
        json!({"divisionsBeforeZero": 3}),
        json!({"divisionsBeforeZero": []}),
        json!({"decimals": 4}),
        json!({"decimals": -1}),
        json!({"decimals": 2.5}),
        json!({"decimals": "two"}),
        json!({"decimals": {}}),
        json!({"textSize": 3.9}),
        json!({"textSize": 100.1}),
        json!({"textSize": "12"}),
        json!({"textSize": "big"}),
        json!({"textSize": "1e309"}),
        json!({"labelPosition": "left"}),
        json!({"labelPosition": 7}),
        json!({"unitLabelPosition": "beside"}),
        json!({"unitLabel": 7}),
        json!({"unitLabel": ["ft"]}),
        json!({"unitLabel": "a\nb"}),
        json!({"unitLabel": "a\rb"}),
        json!({"unitLabel": "x".repeat(101)}),
        json!({"fit": "manual"}),
        json!({"fit": 3}),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(bar);
        p["divisions"] = json!(3);
        p["style"] = json!("line");
        assert!(s.run("layout.update", &p).is_err(), "{bad}");
        assert_eq!(details(&s, bar), before, "{bad}");
        assert!(
            matches!(
                find(&s, "scaleBar").kind,
                ElementKind::ScaleBar { divisions: 4, style: rustgis_map::layout::ScaleBarStyle::Alternating, .. }
            ),
            "{bad}"
        );
    }
    // Added with them; refused on adding when bad, or for another kind.
    let added = s
        .run(
            "layout.addElement",
            &json!({"kind": "scaleBar", "subdivisions": 2, "divisionsBeforeZero": 2, "labelPosition": "below",
                "unitLabel": "Kilometres", "unitLabelPosition": "above", "decimals": 1, "textSize": 9, "fit": "adjustWidth"}),
        )
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    assert_eq!(
        details(&s, added),
        (2, 2, ScaleLabelPosition::Below, Some("Kilometres".into()), UnitLabelPosition::Above, Some(1), 9.0, ScaleBarFit::AdjustWidth)
    );
    let count = s.project.layouts[0].elements.len();
    for bad in [
        json!({"kind": "scaleBar", "labelPosition": "middle"}),
        json!({"kind": "scaleBar", "decimals": 9}),
        json!({"kind": "northArrow", "decimals": 2}),
        json!({"kind": "legend", "unitLabel": "m"}),
        json!({"kind": "legend", "unitLabel": null}),
        json!({"kind": "text", "text": "T", "subdivisions": 2}),
        json!({"kind": "colorbar", "fit": "adjustWidth"}),
    ] {
        assert!(s.run("layout.addElement", &bad).is_err(), "{bad}");
        assert_eq!(s.project.layouts[0].elements.len(), count, "{bad}");
    }
    let arrow = find(&s, "northArrow").id;
    // A fit is a legend's too, so another kind is told both take it.
    for (bad, said) in
        [(json!({"unitLabel": null}), "only scale bars"), (json!({"fit": "adjustWidth"}), "only legends and scale bars take fit")]
    {
        let mut p = bad.clone();
        p["element"] = json!(arrow);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains(said), "{err}");
    }
    // Decimals, which a chart takes too, are refused for the other elements still.
    assert!(s.run("layout.update", &json!({"element": arrow, "decimals": 2})).is_err());
    // A locked bar takes no change, a null unit label included.
    s.run("layout.update", &json!({"element": bar, "locked": true})).unwrap();
    for p in [json!({"decimals": 1}), json!({"unitLabel": null})] {
        let mut p = p.clone();
        p["element"] = json!(bar);
        assert!(s.run("layout.update", &p).is_err(), "{p}");
    }
    s.run("layout.update", &json!({"element": bar, "locked": false})).unwrap();
    // The page draws with them, and they survive a save.
    let out = std::env::temp_dir().join(format!("rustgis-bar-details-{}.png", std::process::id()));
    s.run("layout.export", &json!({"path": out.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_file(&out);
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

/// A refusal names the keys the kind does take (#3393): a north arrow draws `fill` and
/// `outline`, a scale bar `color` and `fill`. Added and edited, the layouts unchanged after it.
#[test]
fn layout_refusals_name_the_keys_that_work() {
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let layouts = |s: &Session| serde_json::to_string(&s.project.layouts).unwrap();
    let find = |s: &Session, code: &str| s.project.layouts[0].elements.iter().find(|e| e.kind.code() == code).unwrap().id;
    let arrow_said = "a north arrow takes fill and outline, not color";
    let bar_said = "a scale bar takes color and fill, not outline";
    for (kind, key, said) in [("northArrow", "color", arrow_said), ("scaleBar", "outline", bar_said)] {
        let before = layouts(&s);
        let e = s.run("layout.addElement", &json!({"kind": kind, key: "#B91C1C"})).unwrap_err();
        assert_eq!(e, said);
        assert_eq!(layouts(&s), before);
        // null is not given.
        let mut p = json!({"kind": kind});
        p[key] = Value::Null;
        s.run("layout.addElement", &p).unwrap();
    }
    let (arrow, bar) = (find(&s, "northArrow"), find(&s, "scaleBar"));
    for (el, key, said) in [(arrow, "color", arrow_said), (bar, "outline", bar_said)] {
        let before = layouts(&s);
        let e = s.run("layout.update", &json!({"element": el, key: "#B91C1C", "name": "Renamed"})).unwrap_err();
        assert_eq!(e, said);
        assert_eq!(layouts(&s), before);
    }
}

/// A layout element refuses a colour, fill or outline its kind doesn't draw, before anything
/// changes: added and edited through commands, with the layouts unchanged after a refusal.
#[test]
fn layout_colours_are_refused_for_elements_without_them() {
    use rustgis_map::Rgba;
    use rustgis_map::layout::ElementKind;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let layouts = |s: &Session| serde_json::to_string(&s.project.layouts).unwrap();
    let find = |s: &Session, code: &str| s.project.layouts[0].elements.iter().find(|e| e.kind.code() == code).unwrap().id;
    let frame = find(&s, "mapFrame");
    let red = "#B91C1C";
    // Added: a kind without the colour is refused, nothing added; with it, it is applied.
    let refused = [
        ("northArrow", "color", "takes fill and outline, not color"),
        ("legend", "fill", "take a fill"),
        ("table", "fill", "take a fill"),
        // A text takes a fill and an outline (#3459), but not a colour as either.
        ("text", "fill", "a text's fill is \"solid\", \"none\", \"hatch\""),
        ("line", "fill", "take a fill"),
        ("grid", "fill", "take a fill"),
        ("legend", "outline", "take an outline"),
        ("scaleBar", "outline", "takes color and fill, not outline"),
        ("text", "outline", "a text's outline is {\"color\", \"width\"}"),
        ("line", "outline", "take an outline"),
        ("extentIndicator", "outline", "take an outline"),
    ];
    for (kind, key, said) in refused {
        let before = layouts(&s);
        let e = s.run("layout.addElement", &json!({"kind": kind, key: red})).unwrap_err();
        assert!(e.contains(said) && layouts(&s) == before, "{kind} {key}: {e}");
        // null is not given.
        let mut p = json!({"kind": kind});
        p[key] = Value::Null;
        let after = s.run("layout.addElement", &p);
        assert!(after.as_ref().err().is_none_or(|e| !e.contains("take a")), "{kind} {key} null: {after:?}");
    }
    let before = layouts(&s);
    let e = s.run("layout.addElement", &json!({"kind": "picture", "color": red})).unwrap_err();
    assert!(e.contains("take a color") && layouts(&s) == before, "{e}");
    for (kind, key) in [
        ("text", "color"),
        ("dynamicText", "color"),
        ("line", "color"),
        ("arrow", "color"),
        ("rectangle", "color"),
        ("ellipse", "color"),
        ("circle", "color"),
        ("grid", "color"),
        ("scaleBar", "color"),
        ("legend", "color"),
        ("colorbar", "color"),
        ("table", "color"),
        ("scaleBar", "fill"),
        ("northArrow", "fill"),
        ("northArrow", "outline"),
        ("rectangle", "fill"),
        ("rectangle", "outline"),
        ("ellipse", "fill"),
        ("circle", "outline"),
    ] {
        s.run("layout.addElement", &json!({"kind": kind, key: red})).unwrap_or_else(|e| panic!("{kind} {key}: {e}"));
    }
    // An extent indicator's colour is its frame's: the template has one map frame, so add another.
    let inset = s.run("layout.addFrame", &json!({"x": 150, "y": 150, "w": 40, "h": 40})).unwrap()["element"].as_u64().unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "color": red})).unwrap();
    let Some(ElementKind::MapFrame { extent_of, extent_color, .. }) = s.project.layouts[0].element(inset as u32).map(|e| &e.kind) else {
        panic!("the inset is a map frame")
    };
    assert_eq!((*extent_of, extent_color.hex()), (Some(frame), red.to_string()));
    // A rectangle's outline is its "outline", else its "color".
    let r =
        s.run("layout.addElement", &json!({"kind": "rectangle", "outline": "#112233", "color": red})).unwrap()["element"].as_u64().unwrap();
    let outline = |s: &Session, id: u64| match &s.project.layouts[0].element(id as u32).unwrap().kind {
        ElementKind::Rectangle { outline, .. } | ElementKind::Ellipse { outline, .. } => *outline,
        k => panic!("{k:?}"),
    };
    assert_eq!(outline(&s, r), Rgba::rgb(0x11, 0x22, 0x33));
    // Updated: the same, the element unchanged when refused.
    let legend = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap();
    let scale = find(&s, "scaleBar");
    let table = s.run("layout.addElement", &json!({"kind": "table"})).unwrap()["element"].as_u64().unwrap();
    for (el, key, said) in [
        (u64::from(frame), "color", "take a color"),
        (legend, "fill", "take a fill"),
        (table, "fill", "take a fill"),
        (legend, "outline", "take an outline"),
        (u64::from(frame), "outline", "take an outline"),
    ] {
        let before = layouts(&s);
        let e = s.run("layout.update", &json!({"element": el, key: red, "name": "Renamed"})).unwrap_err();
        assert!(e.contains(said) && layouts(&s) == before, "{el} {key}: {e}");
        s.run("layout.update", &json!({"element": el, key: null})).unwrap();
    }
    let arrow = find(&s, "northArrow");
    let e = s.run("layout.update", &json!({"element": arrow, "color": red})).unwrap_err();
    assert!(e.contains("takes fill and outline, not color"), "{e}");
    let scale = u64::from(scale);
    for (el, key) in [
        (u64::from(arrow), "fill"),
        (u64::from(arrow), "outline"),
        (r, "fill"),
        (r, "outline"),
        (r, "color"),
        (scale, "color"),
        (scale, "fill"),
    ] {
        s.run("layout.update", &json!({"element": el, key: red})).unwrap_or_else(|e| panic!("{el} {key}: {e}"));
    }
    let text = find(&s, "text");
    s.run("layout.update", &json!({"element": text, "color": red})).unwrap();
    let ElementKind::Text { color, .. } = &s.project.layouts[0].element(text).unwrap().kind else { panic!() };
    assert_eq!(*color, Rgba::rgb(0xB9, 0x1C, 0x1C));
    let e = s.run("layout.update", &json!({"element": text, "fill": red})).unwrap_err();
    assert!(e.contains("a text's fill is \"solid\", \"none\", \"hatch\""), "{e}");
}

/// Each sheet style the New Layout menu offers is one `layout.publication` takes, by its name.
#[test]
fn every_publication_style_in_the_menu_is_taken() {
    let mut s = world();
    for (style, _) in rustgis_engine::cmd::layout::PUBLICATION_STYLES {
        let r =
            s.run("layout.publication", &json!({"extent": [-46.8, -11.6, -38.5, -2.2], "profile": "a4-portrait", "style": style})).unwrap();
        assert_eq!(r["style"], *style);
    }
}

/// The defaults `layout.publication` exposes for the UI match what the command uses: every style
/// in `PUBLICATION_STYLES` has an opaque accent (unknown styles give `None`), omitted `author`
/// writes `PUBLICATION_DEFAULT_CREDIT`, and `MAX_PUBLICATION_TEXT` is the exact character limit.
#[test]
fn publication_defaults_match_the_command() {
    use rustgis_engine::cmd::layout::{MAX_PUBLICATION_TEXT, PUBLICATION_DEFAULT_CREDIT, PUBLICATION_STYLES, publication_style_accent};
    use rustgis_map::layout::ElementKind;

    for (style, _) in PUBLICATION_STYLES {
        let accent = publication_style_accent(style).unwrap_or_else(|| panic!("accent for {style}"));
        assert_eq!(accent.a(), 255, "{style} accent is opaque");
    }
    assert!(publication_style_accent("unknown").is_none());

    let mut s = world();
    let extent = json!([-46.8, -11.6, -38.5, -2.2]);
    // Banner paints its top band in the style's own accent when no accent is given.
    let banner_accent = publication_style_accent("banner").unwrap();
    s.run("layout.publication", &json!({"extent": extent, "profile": "a4-portrait", "style": "banner", "title": "Check"})).unwrap();
    let l = s.project.layouts.last().unwrap();
    assert!(
        l.elements.iter().any(|e| matches!(e.kind, ElementKind::Rectangle { fill, .. } if fill == banner_accent)),
        "banner band uses publication_style_accent(\"banner\")"
    );
    assert!(
        l.elements.iter().any(|e| matches!(&e.kind, ElementKind::Text { text, .. } if text == PUBLICATION_DEFAULT_CREDIT)),
        "omitted author uses PUBLICATION_DEFAULT_CREDIT"
    );

    let at_limit = "a".repeat(MAX_PUBLICATION_TEXT);
    assert!(s.run("layout.publication", &json!({"extent": extent, "profile": "a4-portrait", "note": at_limit})).is_ok());
    let over_limit = "a".repeat(MAX_PUBLICATION_TEXT + 1);
    let err = s.run("layout.publication", &json!({"extent": extent, "profile": "a4-portrait", "note": over_limit})).unwrap_err();
    assert!(err.contains(&MAX_PUBLICATION_TEXT.to_string()), "{err}");
}

/// A publication sheet's style (#682): `classic` (the default) as before; `banner` the title and
/// subtitle in a band of the accent colour across the top; `panel` the map at the left and a panel
/// at the right holding the title, the locator, the legend, the sources and the reference;
/// `editorial` the title large in serif and a column at the right with the note, the locator and
/// the legend; `modular` cards with rounded corners; `poster` the page in the accent colour.
///
/// A figure leaves a style to its caption; an unknown style or a bad accent is refused.
#[test]
fn publication_layouts_take_a_style() {
    use rustgis_map::layout::{ElementKind, FontFamily};
    let dir = std::env::temp_dir().join(format!("rustgis-styles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    let piaui = json!([-46.8, -11.6, -38.5, -2.2]);
    // On a portrait sheet (the arrangement is what is checked; the orientation chosen for an area
    // has its own check below).
    let texts = json!({"extent": piaui, "profile": "a4-portrait", "title": "PIAUÍ", "subtitle": "Greening and browning of the vegetation, 2001–2025",
        "sources": ["NDVI: MOD13Q1 v6.1", "Boundaries: IBGE"], "note": "Only the cells with a significant trend are coloured.",
        "headings": ["Sources", "Reference", "About this map"]});
    let make = |s: &mut Session, style: &str, extra: Value| {
        let mut p = texts.clone();
        p["style"] = json!(style);
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        let r = s.run("layout.publication", &p).unwrap();
        s.run("layout.export", &json!({"path": dir.join(format!("{style}.png")).display().to_string(), "dpi": 48})).unwrap();
        r
    };
    let inside = |a: &rustgis_map::layout::Element, b: &rustgis_map::layout::Element| {
        a.x >= b.x - 1e-6 && a.y >= b.y - 1e-6 && a.x + a.w <= b.x + b.w + 1e-6 && a.y + a.h <= b.y + b.h + 1e-6
    };
    // Classic, the default: no band, no panel.
    let r = s.run("layout.publication", &texts).unwrap();
    assert_eq!(r["style"], "classic");
    let l = s.project.layouts.last().unwrap();
    assert!(l.elements.iter().all(|e| !matches!(e.name.as_str(), "Banner" | "Panel Box" | "Column Rule")));
    // Banner: a band of the accent colour at the top, the title on it in white, the map under it.
    let r = make(&mut s, "banner", json!({"accent": "#123456"}));
    let l = s.project.layouts.last().unwrap();
    let named = |n: &str| l.elements.iter().find(|e| e.name == n).unwrap_or_else(|| panic!("no {n}: {r}"));
    let (band, title, frame) = (named("Banner"), named("Title"), named("Map Frame"));
    let ElementKind::Rectangle { fill, .. } = &band.kind else { panic!() };
    assert_eq!(*fill, rustgis_map::Rgba::rgb(0x12, 0x34, 0x56));
    let ElementKind::Text { color, .. } = &title.kind else { panic!() };
    assert_eq!(*color, rustgis_map::Rgba::rgb(0xFF, 0xFF, 0xFF));
    assert!(inside(title, band) && inside(named("Subtitle"), band) && frame.y >= band.y + band.h, "{r}");
    // Panel: the map at the left, the panel at the right holding the texts, the locator and the
    // legend; no boxed footer.
    // An area as tall as the map's narrow column (its frame filled, not cut): everything in the
    // panel.
    let tall = json!([-46.0, -34.0, -40.0, 4.0]);
    let r = make(&mut s, "panel", json!({"extent": tall}));
    let l = s.project.layouts.last().unwrap();
    let named = |n: &str| l.elements.iter().find(|e| e.name == n).unwrap_or_else(|| panic!("no {n}: {r}"));
    let (panel, frame) = (named("Panel Box"), named("Map Frame"));
    assert!(frame.x + frame.w <= panel.x, "the map left of the panel: {r}");
    for n in ["Title", "Subtitle", "Locator", "Legend Box", "Sources Heading", "Sources", "Reference"] {
        assert!(inside(named(n), panel), "{n} in the panel: {r}");
    }
    assert!(l.elements.iter().all(|e| e.name != "Sources Box"));
    // The legend under the locator, apart from it.
    assert!(named("Legend Box").y >= named("Locator").y + named("Locator").h, "{r}");
    let full = frame.h;
    // A less tall area (Piauí) on that narrow column: the frame cut to its shape (a seventh more of its
    // surroundings), the sources and reference boxed under the map, and all of it in the middle of
    // the page; the neatline still round the whole sheet.
    let r = make(&mut s, "panel", json!({}));
    let l = s.project.layouts.last().unwrap();
    let named = |n: &str| l.elements.iter().find(|e| e.name == n).unwrap_or_else(|| panic!("no {n}: {r}"));
    let (panel, frame, sources) = (named("Panel Box"), named("Map Frame"), named("Sources Box"));
    assert!(frame.h < 0.9 * full && (panel.h - frame.h).abs() < 1e-6, "{} of {full}: {r}", frame.h);
    assert!(sources.y >= frame.y + frame.h && inside(named("Legend Box"), panel), "{r}");
    let (top, bottom) = (frame.y, l.height - named("Author").y - named("Author").h);
    assert!((top - bottom).abs() < 1.0, "the content in the middle: {top} above, {bottom} below");
    let neat = named("Frame");
    assert!((neat.y + neat.h - (l.height - neat.y)).abs() < 1e-6, "the neatline round the sheet");
    // In landscape too, every style on any sheet: the panel at the right of a wide map.
    for style in ["banner", "panel", "editorial"] {
        let r = make(&mut s, style, json!({"profile": "a4-landscape"}));
        let l = s.project.layouts.last().unwrap();
        let frame = l.elements.iter().find(|e| e.name == "Map Frame").unwrap();
        assert!(frame.w > frame.h, "{style}: a wide map on a landscape sheet: {r}");
        if style != "banner" {
            assert!(
                l.elements.iter().filter(|e| e.name == "Locator" || e.name == "Legend Box").all(|e| e.x >= frame.x + frame.w),
                "{style}: {r}"
            );
            // The locator no larger than on a portrait sheet, though the column is wider.
            let locator = l.elements.iter().find(|e| e.name == "Locator").unwrap();
            assert!(locator.w <= 52.0 + 1e-6, "{style}: {}", locator.w);
        }
    }
    // No locator: the legend takes its place at the top of the panel's free room.
    let r = make(&mut s, "panel", json!({"locator": "none"}));
    let l = s.project.layouts.last().unwrap();
    assert!(l.elements.iter().all(|e| e.name != "Locator") && l.elements.iter().any(|e| e.name == "Legend Box"), "{r}");
    // Editorial: the title in serif in the accent colour, a column at the right with its heading,
    // the note, the locator and the legend.
    let r = make(&mut s, "editorial", json!({}));
    let l = s.project.layouts.last().unwrap();
    let named = |n: &str| l.elements.iter().find(|e| e.name == n).unwrap_or_else(|| panic!("no {n}: {r}"));
    let ElementKind::Text { font, color, .. } = &named("Title").kind else { panic!() };
    assert_eq!((*font, *color), (FontFamily::Serif, rustgis_map::Rgba::rgb(0x1F, 0x2D, 0x4D)));
    // Drawn in the sans where no serif is installed, said.
    let said = r["warnings"].to_string().contains("the editorial title and subtitle: no serif font");
    assert_eq!(said, !rustgis_engine::render::fonts::serif_available(), "{r}");
    let frame = named("Map Frame");
    for n in ["Column Heading", "Note", "Locator", "Legend Box"] {
        assert!(named(n).x >= frame.x + frame.w, "{n} right of the map: {r}");
    }
    // Modular: the map in a card drawn under it, the locator and the legend each in a card at the
    // right, the footer's boxes with rounded corners and no neatline.
    let radius = |e: &rustgis_map::layout::Element| match &e.kind {
        ElementKind::Rectangle { radius, .. } => *radius,
        _ => 0.0,
    };
    let r = make(&mut s, "modular", json!({}));
    let l = s.project.layouts.last().unwrap();
    let at = |n: &str| l.elements.iter().position(|e| e.name == n).unwrap_or_else(|| panic!("no {n}: {r}"));
    let named = |n: &str| &l.elements[at(n)];
    assert!(at("Map Card") < at("Map Frame") && inside(named("Map Frame"), named("Map Card")), "{r}");
    let frame = named("Map Frame");
    for n in ["Locator Card", "Locator", "Legend Box"] {
        assert!(named(n).x >= frame.x + frame.w, "{n} right of the map: {r}");
    }
    assert!(inside(named("Locator"), named("Locator Card")) && named("Legend Box").y >= named("Locator Card").y + named("Locator Card").h);
    assert!((named("Legend Box").w - named("Locator Card").w).abs() < 1e-6, "the two cards as wide: {r}");
    assert!(radius(named("Map Card")) > 0.0 && radius(named("Legend Box")) > 0.0 && radius(named("Sources Box")) > 0.0);
    assert!(l.elements.iter().all(|e| e.name != "Frame"));
    // Poster: the page in the accent colour under everything, the title in white, the map in a
    // light card, the footer in rounded blocks.
    let r = make(&mut s, "poster", json!({}));
    let l = s.project.layouts.last().unwrap();
    let at = |n: &str| l.elements.iter().position(|e| e.name == n).unwrap_or_else(|| panic!("no {n}: {r}"));
    let named = |n: &str| &l.elements[at(n)];
    let back = named("Background");
    assert_eq!((at("Background"), back.w, back.h), (0, l.width, l.height));
    let ElementKind::Rectangle { fill, .. } = &back.kind else { panic!() };
    assert_eq!(*fill, rustgis_map::Rgba::rgb(0x3A, 0x26, 0x18));
    let ElementKind::Text { color, .. } = &named("Title").kind else { panic!() };
    assert_eq!(*color, rustgis_map::Rgba::rgb(0xFF, 0xFF, 0xFF));
    assert!(at("Map Card") < at("Map Frame") && inside(named("Map Frame"), named("Map Card")) && radius(named("Sources Box")) > 0.0);
    assert!(l.elements.iter().all(|e| e.name != "Banner" && e.name != "Frame"));
    // A rectangle's rounded corners by hand: added, changed, kept when its colour changes, saved only
    // when rounded.
    let id = s.run("layout.addElement", &json!({"kind": "rectangle", "x": 10, "y": 10, "w": 40, "h": 20, "radius": 4})).unwrap()["element"]
        .clone();
    let rect = |s: &Session| s.project.layouts.last().unwrap().elements.iter().find(|e| json!(e.id) == id).unwrap().kind.clone();
    assert!(matches!(rect(&s), ElementKind::Rectangle { radius, .. } if radius == 4.0));
    s.run("layout.update", &json!({"element": id, "fill": "#FFFFFF"})).unwrap();
    assert!(matches!(rect(&s), ElementKind::Rectangle { radius, .. } if radius == 4.0));
    s.run("layout.update", &json!({"element": id, "radius": 0})).unwrap();
    assert!(!serde_json::to_string(&rect(&s)).unwrap().contains("radius"), "square corners aren't saved");
    assert!(s.run("layout.update", &json!({"element": id, "radius": -1})).is_err());
    assert!(s.run("layout.addElement", &json!({"kind": "rectangle", "radius": "x"})).is_err());
    // Anything but a rectangle refuses rounded corners, rather than taking them as applied.
    let n = s.project.layouts.last().unwrap().elements.len();
    let e = s.run("layout.addElement", &json!({"kind": "ellipse", "radius": 4})).unwrap_err();
    assert!(e.contains("only a rectangle rounds its corners") && s.project.layouts.last().unwrap().elements.len() == n, "{e}");
    let oval = s.run("layout.addElement", &json!({"kind": "circle"})).unwrap()["element"].clone();
    let e = s.run("layout.update", &json!({"element": oval, "radius": 4, "fill": "#FF0000"})).unwrap_err();
    assert!(e.contains("only a rectangle rounds its corners"), "{e}");
    let fill = |s: &Session| {
        s.project.layouts.last().unwrap().elements.iter().find(|e| json!(e.id) == oval).and_then(|e| match e.kind {
            ElementKind::Ellipse { fill, .. } => Some(fill),
            _ => None,
        })
    };
    assert!(fill(&s).is_some_and(|f| f != rustgis_map::Rgba::rgb(0xFF, 0, 0)), "an ellipse, unchanged");
    // A sheet given its size alone (or none) is turned to the area's shape: portrait for a tall
    // one, landscape for a wide one, the size kept; one given its orientation keeps it.
    let wide = json!([-75.0, -14.0, -35.0, -2.0]);
    for (p, want) in [
        (json!({"extent": piaui}), "a4-portrait"),
        (json!({"extent": wide}), "a4-landscape"),
        (json!({"extent": wide, "profile": "a3"}), "a3-landscape"),
        (json!({"extent": wide, "profile": "a4-portrait"}), "a4-portrait"),
        (json!({"extent": piaui, "profile": "a4-landscape"}), "a4-landscape"),
        // Every page size layout.new takes, by its id in any case (#2309).
        (json!({"extent": wide, "profile": "Tabloid"}), "tabloid-landscape"),
        (json!({"extent": piaui, "profile": "a0"}), "a0-portrait"),
        (json!({"extent": wide, "profile": " a5 "}), "a5-landscape"),
        (json!({"extent": piaui, "profile": "letter"}), "letter-portrait"),
    ] {
        let r = s.run("layout.publication", &p).unwrap();
        assert_eq!(r["profile"], want, "{p}");
        let l = s.project.layouts.last().unwrap();
        assert_eq!(l.width > l.height, want.ends_with("landscape"), "{p}");
    }
    // A figure leaves the style to its caption; refused: an unknown style, a bad accent, either not
    // given as text, and an unknown profile (its message naming the sizes turned to the area).
    let r = s.run("layout.publication", &json!({"extent": piaui, "profile": "figure-1col", "style": "banner"})).unwrap();
    assert!(r["warnings"].to_string().contains("style \\\"banner\\\""), "{r}");
    let before = s.project.layouts.len();
    for bad in [
        json!({"extent": piaui, "style": "magazine"}),
        json!({"extent": piaui, "style": "banner", "accent": "blue"}),
        json!({"extent": piaui, "style": 3}),
        json!({"extent": piaui, "accent": 7}),
        json!({"extent": piaui, "style": "poster", "accent": "#1F2D4D80"}),
    ] {
        assert!(s.run("layout.publication", &bad).is_err(), "{bad}");
    }
    let e = s.run("layout.publication", &json!({"extent": piaui, "profile": "b5"})).unwrap_err();
    assert!(e.contains("letter, legal, tabloid, a5, a4, a3, a2, a1, a0") && e.contains("a4-portrait"), "{e}");
    assert_eq!(s.project.layouts.len(), before);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A publication sheet's legend, scale bar and graticule labels follow its short side as its
/// title does (#2581, part 3): 9, 8 and 8 points on A4, four times that on A0; a figure keeps
/// them. A sheet off A4 is saved as needing `layout-text-size`, kept as it is when read again,
/// and its sized surrounds hold their text, also after the frame's scale changes.
#[test]
fn a_publication_sheets_surround_texts_follow_its_short_side() {
    use rustgis_map::layout::{ElementKind, GRID_LABEL_PT, LEGEND_TEXT_PT, SCALE_BAR_TEXT_PT};
    let mut s = world();
    let cases: [(&str, Option<&str>, f64); 8] = [
        ("a4-portrait", None, 1.0),
        ("a4-landscape", None, 1.0),
        ("figure-1col", None, 1.0),
        ("thesis-half", None, 1.0),
        ("letter-portrait", None, 215.9 / 210.0),
        ("a5-portrait", None, 148.0 / 210.0),
        ("a0-portrait", None, 841.0 / 210.0),
        ("a0-portrait", Some("panel"), 841.0 / 210.0),
    ];
    for (profile, style, k) in cases {
        let mut p = json!({"profile": profile, "extent": [-46.8, -11.6, -38.5, -2.2], "author": ""});
        if let Some(style) = style {
            p["style"] = json!(style);
        }
        let r = s.run("layout.publication", &p).unwrap_or_else(|e| panic!("{profile}: {e}"));
        let case = format!("{profile} {style:?}");
        assert!(!r["warnings"].to_string().contains("more than fits"), "{case}: {r}");
        let l = s.project.layouts.last().unwrap().clone();
        let kind = |name: &str| &l.elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("{case}: no {name}")).kind;
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        let ElementKind::Legend { text_size, .. } = kind("Legend") else { panic!("{case}: legend") };
        assert!(near(*text_size, LEGEND_TEXT_PT * k), "{case}: a {text_size} pt legend");
        let ElementKind::ScaleBar { text_size, .. } = kind("Scale Bar") else { panic!("{case}: scale bar") };
        assert!(near(*text_size, SCALE_BAR_TEXT_PT * k), "{case}: a {text_size} pt scale bar");
        let ElementKind::MapFrame { grid: Some(g), .. } = kind("Map Frame") else { panic!("{case}: grid") };
        assert!(near(g.label_size, GRID_LABEL_PT * k), "{case}: {} pt grid labels", g.label_size);
        // Saved: an A4 sheet or a figure needs nothing new; another sheet needs its text sizes
        // read, and comes back with them.
        let mut alone = Project::default();
        alone.maps = s.project.maps.clone();
        alone.layouts = vec![l.clone()];
        let saved = serde_json::to_value(&alone).unwrap();
        let sized = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-size")));
        assert_eq!(sized, k != 1.0, "{case}: {}", saved["requires"]);
        assert_eq!(Project::from_json(&saved.to_string()).unwrap().layouts, alone.layouts, "{case}");
        // Its legend's rows and its scale bar's labels fit their boxes, as measured for them.
        let info = rustgis_render::layout::PageInfo { page: 1, pages: 1, page_name: String::new() };
        let lost = rustgis_render::layout::text_losses(&l, &s.project.maps, 96.0, &info);
        assert!(!lost.iter().any(|t| t.name == "Legend" || t.name == "Scale Bar"), "{case}: {lost:?}");
    }
    // The A0 sheet's frame zoomed out: its scale bar's box is measured again for its labels.
    let frame = s.project.layouts.last().unwrap().elements.iter().find(|e| e.name == "Map Frame").unwrap().clone();
    let ElementKind::MapFrame { scale, .. } = frame.kind else { panic!("no map frame") };
    s.run("layout.update", &json!({"element": frame.id, "scale": scale * 3.0})).unwrap();
    let info = rustgis_render::layout::PageInfo { page: 1, pages: 1, page_name: String::new() };
    let l = s.project.layouts.last().unwrap();
    let lost = rustgis_render::layout::text_losses(l, &s.project.maps, 96.0, &info);
    assert!(!lost.iter().any(|t| t.name == "Scale Bar"), "{lost:?}");
    let bar = l.elements.iter().find(|e| e.name == "Scale Bar").unwrap();
    let ElementKind::ScaleBar { text_size, .. } = &bar.kind else { panic!("no scale bar") };
    assert!((text_size - SCALE_BAR_TEXT_PT * 841.0 / 210.0).abs() < 1e-9, "the bar keeps its size: {text_size}");
}

/// Every page size has its publication profiles: paper in either orientation (#2309),
/// slides once at their fixed landscape size (#3860), and none other.
#[test]
fn publication_sheets_follow_the_page_sizes() {
    use rustgis_engine::cmd::layout::PUBLICATION_PROFILES;
    let pages = rustgis_map::layout::PAGES;
    let mut sheets = 0;
    for (id, label, w, h) in pages {
        if rustgis_map::layout::is_slide_page(id) {
            let slide = PUBLICATION_PROFILES.iter().find(|p| p.id == *id).unwrap();
            assert!(slide.sheet);
            assert_eq!((slide.width, slide.height, slide.label), (*w, *h, *label));
            sheets += 1;
            continue;
        }
        sheets += 2;
        let sheet = |o: &str| PUBLICATION_PROFILES.iter().find(|p| p.id == format!("{id}-{o}")).unwrap_or_else(|| panic!("{id}-{o}"));
        let (portrait, landscape) = (sheet("portrait"), sheet("landscape"));
        assert!(portrait.sheet && landscape.sheet, "{id}");
        assert_eq!((portrait.width, portrait.height), (*w, *h), "{id}");
        assert_eq!((landscape.width, landscape.height), (*h, *w), "{id}");
        assert_eq!(portrait.label, format!("{label} portrait sheet"));
        assert_eq!(landscape.label, format!("{label} landscape sheet"));
    }
    assert_eq!(PUBLICATION_PROFILES.iter().filter(|p| p.sheet).count(), sheets);
    // Each sheet's surrounds, A4's sizes scaled by its short side, take a size a text size can
    // have, so none is brought into range when the project is read again (#2581).
    let range = rustgis_map::layout::LAYOUT_TEXT_SIZE;
    for (id, _, w, h) in pages {
        let k = if rustgis_map::layout::is_slide_page(id) { 1.5 } else { w.min(*h) / 210.0 };
        for pt in [rustgis_map::layout::LEGEND_TEXT_PT, rustgis_map::layout::SCALE_BAR_TEXT_PT, rustgis_map::layout::GRID_LABEL_PT] {
            assert!(range.contains(&(pt * k)), "{id}: {} pt", pt * k);
        }
    }
}

/// A publication of a map on the globe, with no extent, shows the globe seen whole (#2337): its
/// disc fills the frame, centred where the view looks, with no scale bar (true at its centre
/// only) and, by default, no locator (the same globe again); the legend sits off the globe. An
/// extent given, or a locator asked for, keep the sheet as on a flat map.
#[test]
fn a_publication_of_the_whole_globe_fills_its_frame() {
    use rustgis_map::layout::{ElementKind, PT_PER_MM, frame_camera};
    let mut s = world();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    // Looking at South America: the sheet's globe is centred there, not on 0°, 0°.
    s.run("map.goToXY", &json!({"lon": -60.0, "lat": -15.0})).unwrap();
    for profile in ["a4-portrait", "a4-landscape", "a5-portrait", "a0-landscape", "figure-2col"] {
        let r = s.run("layout.publication", &json!({"profile": profile, "title": "World"})).unwrap();
        let warnings: Vec<&str> = r["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        let l = s.project.layouts.last().unwrap();
        let named = |n: &str| l.elements.iter().find(|e| e.name == n);
        let frame = named("Map Frame").unwrap();
        let ElementKind::MapFrame { center, scale, .. } = &frame.kind else { panic!() };
        assert!((center.x + 60.0).abs() < 0.01 && (center.y + 15.0).abs() < 0.01, "{profile}: centred on the view, not {center:?}");
        // The disc spans most of the frame's shorter side, and fits in it.
        let (w, h) = (frame.w * PT_PER_MM, frame.h * PT_PER_MM);
        let cam = frame_camera(s.map(), *center, *scale, 0.0, 0.0);
        let across = 2.0 * rustgis_map::globe::Globe::new(&cam, w, h).disc_radius() / PT_PER_MM;
        let short = frame.w.min(frame.h);
        assert!(across > 0.75 * short && across < short, "{profile}: a disc {across:.0} mm across in {short:.0} mm (1:{scale})");
        assert!(named("Scale Bar").is_none() && named("Locator").is_none(), "{profile}");
        assert!(r.get("locator").is_some_and(Value::is_null), "{profile}");
        assert!(warnings.iter().any(|w| w.starts_with("no scale bar: the map shows the whole globe")), "{profile}: {warnings:?}");
        let sheet = !profile.starts_with("figure");
        assert_eq!(warnings.iter().any(|w| w.starts_with("no locator: the map shows the whole globe")), sheet, "{profile}: {warnings:?}");
        // On a sheet the legend sits off the globe, in the room around it: its box's nearest point
        // to the globe's centre is outside the disc. A square figure has no such room in its
        // corners; there the legend may sit on the open sea, as on a flat map, but never on
        // what the map draws.
        assert!(!warnings.iter().any(|w| w.contains("on what the map shows")), "{profile}: {warnings:?}");
        if let Some(legend) = named("Legend").filter(|_| sheet) {
            let (cx, cy) = (frame.x + frame.w / 2.0, frame.y + frame.h / 2.0);
            let (nx, ny) = (cx.clamp(legend.x, legend.x + legend.w), cy.clamp(legend.y, legend.y + legend.h));
            assert!((nx - cx).hypot(ny - cy) >= across / 2.0, "{profile}: the legend's corner at {nx:.0}, {ny:.0} is over the globe");
        }
    }
    // Looking at the Arctic, the globe is centred where the view looks there too (#3362), still
    // within the frame.
    s.run("map.goToXY", &json!({"lon": 20.0, "lat": 84.0})).unwrap();
    for profile in ["figure-1col", "a4-portrait"] {
        s.run("layout.publication", &json!({"profile": profile})).unwrap();
        let l = s.project.layouts.last().unwrap();
        let frame = l.elements.iter().find(|e| e.name == "Map Frame").unwrap();
        let ElementKind::MapFrame { center, scale, .. } = &frame.kind else { panic!() };
        let cam = frame_camera(s.map(), *center, *scale, 0.0, 0.0);
        let across = 2.0 * rustgis_map::globe::Globe::new(&cam, frame.w * PT_PER_MM, frame.h * PT_PER_MM).disc_radius() / PT_PER_MM;
        assert!(across < frame.w.min(frame.h), "{profile}: a disc {across:.0} mm across in {:.0} × {:.0} mm", frame.w, frame.h);
        assert!((center.x - 20.0).abs() < 1e-6 && (center.y - 84.0).abs() < 1e-6, "{profile}: {center:?}");
    }
    // A locator asked for still comes, and "none" asked for is no news; an extent given keeps
    // the scale bar and the locator.
    let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "locator": "none"})).unwrap();
    assert!(r.get("locator").is_some_and(Value::is_null) && !r["warnings"].to_string().contains("no locator"), "{}", r["warnings"]);
    let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "locator": "globe"})).unwrap();
    assert!(r["locator"].is_string());
    let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": [-46.8, -11.6, -38.5, -2.2]})).unwrap();
    let l = s.project.layouts.last().unwrap();
    assert!(r["locator"].is_string() && l.elements.iter().any(|e| e.name == "Scale Bar"));
    let warnings = r["warnings"].to_string();
    // Neither whole-globe notice (no scale bar, no locator).
    assert!(!warnings.contains("the map shows the whole globe"), "{warnings}");
}

/// A publication's globe locator near a pole shows the globe whole in its circle (#2337), centred
/// on the area there as anywhere (#3362). On a flat map with an Arctic extent, and on the globe
/// seen whole with a locator asked for.
#[test]
fn a_globe_locator_near_a_pole_fits_its_circle() {
    use rustgis_map::layout::{ElementKind, PT_PER_MM, frame_camera};
    let mut s = world();
    let fits = |s: &Session, case: &str| {
        let l = s.project.layouts.last().unwrap();
        let locator = l.elements.iter().find(|e| e.name == "Locator").unwrap_or_else(|| panic!("{case}: no locator"));
        let ElementKind::MapFrame { map, center, scale, .. } = &locator.kind else { panic!() };
        let m = s.project.maps.iter().find(|m| &m.name == map).unwrap();
        let cam = frame_camera(m, *center, *scale, 0.0, 0.0);
        let across = 2.0 * rustgis_map::globe::Globe::new(&cam, locator.w * PT_PER_MM, locator.h * PT_PER_MM).disc_radius() / PT_PER_MM;
        assert!(across <= locator.w.min(locator.h), "{case}: a disc {across:.0} mm across in a {:.0} mm circle", locator.w);
    };
    // The locator centred where the map frame is.
    let centred_with_the_map = |s: &Session, case: &str| {
        let l = s.project.layouts.last().unwrap();
        let centre = |n: &str| match l.elements.iter().find(|e| e.name == n).map(|e| &e.kind) {
            Some(ElementKind::MapFrame { center, .. }) => *center,
            _ => panic!("{case}: no {n}"),
        };
        assert_eq!(centre("Locator"), centre("Map Frame"), "{case}");
    };
    for (case, p) in [
        ("Svalbard on a flat map", json!({"profile": "a4-portrait", "extent": [10.0, 76.0, 30.0, 81.0]})),
        ("an 18 mm polar locator", json!({"profile": "figure-1col", "extent": [10.0, 83.0, 30.0, 84.0], "locator": "globe"})),
        ("north-east Brazil", json!({"profile": "a4-portrait", "extent": [-46.8, -11.6, -38.5, -2.2]})),
    ] {
        s.run("layout.publication", &p).unwrap();
        fits(&s, case);
        centred_with_the_map(&s, case);
    }
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    s.run("map.goToXY", &json!({"lon": 20.0, "lat": 84.0})).unwrap();
    s.run("layout.publication", &json!({"profile": "a4-portrait", "locator": "globe"})).unwrap();
    fits(&s, "the whole globe at 84° N");
    centred_with_the_map(&s, "the whole globe at 84° N");
}

/// `best` never wins by leaving the legend out (#1379): on sheets ever smaller, once classic's
/// locator leaves the legend under it no room, the default still keeps a legend, in an arrangement
/// that has room for it.
#[test]
fn best_keeps_the_legend_an_arrangement_would_leave_out() {
    let mut s = world();
    let piaui = json!([-46.8, -11.6, -38.5, -2.2]);
    let dropped = "the frame leaves the legend no room beside the locator";
    let mut checked = false;
    for n in 1..80 {
        let sources: Vec<String> = (0..n).map(|i| format!("Source {i}: a line long enough to take a line of its own")).collect();
        let p = json!({"profile": "a4-landscape", "extent": piaui, "sources": sources, "arrangement": "classic"});
        let Ok(r) = s.run("layout.publication", &p) else { break };
        if !r["warnings"].to_string().contains(dropped) {
            continue;
        }
        let best = s.run("layout.publication", &json!({"profile": "a4-landscape", "extent": piaui, "sources": sources})).unwrap();
        let l = s.project.layouts.last().unwrap();
        assert!(l.elements.iter().any(|e| e.name == "Legend Box"), "{n} lines: {best}");
        assert!(!best["warnings"].to_string().contains(dropped), "{n} lines: {best}");
        checked = true;
        break;
    }
    assert!(checked, "no sheet left classic's legend out");
}

/// A publication legend sized to its rows fits them: its box, less the padding, may come out a
/// rounding error short of the rows' width, which isn't "more than fits" (macOS CI, whose fonts
/// gave one such width). Layer names of many widths, so some land on a rounding error with any font.
#[test]
fn a_publication_legend_sized_to_its_rows_fits_them() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-fit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let names: Vec<String> = (0..300).map(|i| format!("{}{i}", &"WmilQxkaRb"[i % 10..])).collect();
    for name in &names {
        let path = dir.join(format!("{name}.geojson"));
        std::fs::write(
            &path,
            r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[4,4],[6,4],[6,6],[4,6],[4,4]]]}}]}"#,
        )
        .unwrap();
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        let r = s.run("layout.publication", &json!({"extent": [0, 0, 10, 10], "author": ""})).unwrap();
        assert!(!r["warnings"].to_string().contains("more than fits"), "{name}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A long legend takes the fewest columns that fit the largest rectangle the map leaves free: data
/// along the bottom of the frame leaves a wide band above it, too low for one column. Layers that
/// only outline their polygons don't take that room.
#[test]
fn a_publication_legend_takes_the_columns_that_fit_the_free_rectangle() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-free-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let polygon = |name: &str, [w, s, e, n]: [f64; 4]| {
        let path = dir.join(name);
        let json = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry":
            {"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]}}]});
        std::fs::write(&path, json.to_string()).unwrap();
        path.display().to_string()
    };
    let low = polygon("low.geojson", [0.0, 0.0, 10.0, 6.5]);
    let border = polygon("border.geojson", [1.0, 7.0, 9.0, 9.0]);
    let columns = |outline: bool| {
        let mut s = new_session(Project::default());
        for _ in 0..24 {
            s.run("layer.addData", &json!({"path": low})).unwrap();
        }
        if outline {
            s.run("layer.addData", &json!({"path": border})).unwrap();
            s.run("layer.color", &json!({"layer": "border", "color": "#00000000"})).unwrap();
        }
        let r = s
            .run("layout.publication", &json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"}))
            .unwrap();
        (r["legendColumns"].as_u64().unwrap(), s.map().layers.iter().all(|l| l.visible))
    };
    assert_eq!(columns(false), (2, true));
    assert_eq!(columns(true), (2, true), "the border doesn't count, and is shown again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `"colorbar": "none"` leaves a raster's colorbar out of a publication, and its room in the
/// legend's box with it: the box is the legend's height plus its padding (#1680). An unknown
/// choice is refused.
#[test]
fn a_publication_without_a_colorbar_sizes_the_legend_box_to_the_legend() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = new_session(Project::default());
    // A raster on a ramp (a classified one has its classes in the legend instead, #1679), over a
    // polygon layer the legend lists.
    let (w, h) = (20u32, 20u32);
    let z: Vec<f32> = (0..w * h).map(|i| (i % 4) as f32 + 1.0).collect();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 0.5, pixel_height: -0.5 };
    let r = Raster::new("classes", w, h, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Byte").unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "classes", rustgis_map::RasterLayer::from_bytes(r, "classes.tif".to_string(), bytes))
        .unwrap();
    s.run("raster.symbology", &json!({"type": "stretch"})).unwrap();
    let path = std::env::temp_dir().join(format!("rustgis-1680-{}.geojson", std::process::id()));
    std::fs::write(
        &path,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[4,4],[6,4],[6,6],[4,6],[4,4]]]}}]}"#,
    )
    .unwrap();
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let boxes = |s: &mut Session, p: Value| {
        let r = s.run("layout.publication", &p).unwrap();
        let l = s.project.layouts.last().unwrap();
        let el = |name: &str| l.elements.iter().find(|e| e.name == name).map(|e| e.h);
        (el("Legend Box"), el("Legend"), el("Colorbar"), r)
    };
    let base = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let (bx, legend, bar, r) = boxes(&mut s, base.clone());
    assert!(bar.is_some(), "{r}");
    assert!(bx.unwrap() > legend.unwrap() + 4.0 + 10.0, "room for the colorbar: {r}");
    let with_bar = bx.unwrap();
    let mut none = base.clone();
    none["colorbar"] = json!("none");
    let (bx, legend, bar, r) = boxes(&mut s, none);
    assert_eq!(bar, None, "{r}");
    assert!((bx.unwrap() - legend.unwrap() - 4.0).abs() < 1e-6, "{bx:?} {legend:?}: {r}");
    // A legend stretched to its box would pass the line above; the box itself is smaller.
    assert!(bx.unwrap() < with_bar, "{bx:?} against {with_bar}: {r}");
    let mut bad = base;
    bad["colorbar"] = json!("hidden");
    assert!(s.run("layout.publication", &bad).unwrap_err().contains("colorbar is"));
    let _ = std::fs::remove_file(&path);
}

/// A stretched raster on top still reading keeps its place: the publication gives no colorbar and
/// says why, rather than the scale of the stretched raster under it under its name; once read, it
/// gets the colorbar (#1679).
#[test]
fn a_publication_gives_no_colorbar_for_a_raster_still_reading() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut s = new_session(Project::default());
    for (name, k) in [("Profundidade", 2.0), ("Altitude", 1.5)] {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 0.5, pixel_height: -0.5 };
        let z: Vec<f32> = (0..400).map(|i| i as f32 * k).collect();
        let r = Raster::new(name, 20, 20, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let bytes = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes))
            .unwrap();
    }
    s.run("layer.move", &json!({"layer": "Altitude", "to": 99})).unwrap();
    let p = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let bar = |s: &Session| {
        s.project.layouts.last().unwrap().elements.iter().find_map(|e| match &e.kind {
            rustgis_map::layout::ElementKind::Colorbar { layer, .. } => Some(layer.clone()),
            _ => None,
        })
    };
    fn top(s: &mut Session) -> &mut rustgis_map::RasterLayer {
        s.map_mut().layers.iter_mut().find(|l| l.name == "Profundidade").and_then(|l| l.raster.as_mut()).unwrap()
    }
    let read = top(&mut s).data.take();
    let r = s.run("layout.publication", &p).unwrap();
    assert_eq!(bar(&s), None, "not the DEM's scale under its name: {r}");
    let still = "Profundidade is still reading, so its colour scale isn't known and the layout has no colorbar for it; add one with layout.addElement once it has read";
    assert!(r["warnings"].as_array().unwrap().iter().any(|w| w == still), "{r}");
    // Read: its colorbar, and nothing said.
    top(&mut s).data = read;
    let r = s.run("layout.publication", &p).unwrap();
    assert_eq!(bar(&s), Some(Some("Profundidade".to_string())), "{r}");
    assert!(!r["warnings"].to_string().contains("still reading"), "{r}");
}

/// A raster drawn by classes under a mask, with more cells than its masked statistics read: the
/// publication and a legend say its classes come from a sample; every class asked for (nothing
/// to sample) or no mask (the band's own statistics, read whole) says nothing (#1679).
#[test]
fn a_masked_raster_too_large_to_read_whole_says_its_classes_are_sampled() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_map::raster::{RasterMask, RasterRenderer};
    // 2049 × 2049 cells, over the 4,194,304 its masked statistics read whole.
    let n = 2049usize;
    let z: Vec<f32> = (0..n * n).map(|i| (1 + i * 4 / (n * n)) as f32).collect();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 10.0 / n as f64, pixel_height: -10.0 / n as f64 };
    let r = Raster::new("lc", n as u32, n as u32, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
    let mut rl = rustgis_map::RasterLayer::from_path(r, "lc.tif");
    let values = (1..=4u8).map(|v| (f64::from(v), rustgis_map::Rgba::rgb(v * 50, 120, 200))).collect();
    rl.style.renderer =
        RasterRenderer::UniqueValues { band: 0, ramp: rustgis_map::Ramp::Harbour, values, class_labels: Default::default() };
    rl.style.mask = RasterMask { values: vec![1.0], ..RasterMask::default() };
    let mut s = new_session(Project::default());
    rustgis_engine::cmd::raster::add_raster(&mut s, "Classes", rl).unwrap();
    let sampled = "1 raster(s) drawn by classes under a mask have more cells than their masked statistics read, so the legend lists the classes of a sample and may miss a rare one the map draws: Classes";
    let said = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("classes of a sample")).map(|n| n.text.clone()).collect()
    };
    let p = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let r = s.run("layout.publication", &p).unwrap();
    let warnings: Vec<String> = serde_json::from_value(r["warnings"].clone()).unwrap();
    assert_eq!(warnings.iter().filter(|w| w.contains("classes of a sample")).collect::<Vec<_>>(), [sampled], "{r}");
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(said(&s, mark), [sampled]);
    // Every class asked for: the renderer's classes, not a sample's.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "allClasses": true})).unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    // No mask: the band's own statistics, read whole.
    s.map_mut().layers[0].raster.as_mut().unwrap().style.mask = RasterMask::default();
    let r = s.run("layout.publication", &p).unwrap();
    assert!(!r["warnings"].to_string().contains("classes of a sample"), "{r}");
}

/// A moved frame is drawn at its own centre's ground scale (Web Mercator's changes with the
/// latitude), so the extent drawn there is where the search placed it: whole in the frame, under
/// its outline, north and south of the equator.
#[test]
fn a_publication_map_moved_off_its_latitude_draws_the_extent_where_it_was_placed() {
    use rustgis_geom::{Coord, Extent};
    let dir = std::env::temp_dir().join(format!("rustgis-move-latitude-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, fill, extent) in [
        ("north", [-30.0, 35.0, 70.0, 82.0], [10.0, 57.0, 30.0, 61.0]),
        ("south", [-75.0, -40.0, -25.0, 5.0], [-52.0, -23.0, -40.0, -19.0]),
    ] {
        let path = dir.join(format!("{name}.geojson"));
        let [w, s0, e, n] = fill;
        let ring = json!([[[w, s0], [e, s0], [e, n], [w, n], [w, s0]]]);
        let fc = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": ring}}]});
        std::fs::write(&path, fc.to_string()).unwrap();
        let mut s = new_session(Project::default());
        for _ in 0..30 {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        // A streamed column of points down the middle, every quarter degree.
        let lon = (extent[0] + extent[2]) / 2.0;
        let column: Vec<f64> = (0..).map(|i| s0 + 0.25 * f64::from(i)).take_while(|lat| *lat <= n).collect();
        let points = dir.join(format!("{name}_points.geojson"));
        let features: Vec<Value> = column
            .iter()
            .map(|lat| json!({"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [lon, lat]}}))
            .collect();
        std::fs::write(&points, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        s.run("layer.addData", &json!({"path": points.display().to_string(), "stream": true, "name": "Column"})).unwrap();
        let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "extent": extent, "author": "", "locator": "none"})).unwrap();
        // Both move far up or down, off the asked centre's latitude, and are veiled.
        assert!(r["mapShift"][1].as_f64().unwrap().abs() > 40.0 && r["veiled"] == json!(true), "{name}: moved up or down, veiled: {r}");
        let l = s.project.layouts.last().unwrap();
        let frame = l.elements.iter().find(|e| e.name == "Map Frame").unwrap();
        let rustgis_map::layout::ElementKind::MapFrame { center, scale, .. } = &frame.kind else {
            panic!("{name}: the Map Frame is no map frame")
        };
        let pt = rustgis_map::layout::PT_PER_MM;
        let cam = rustgis_map::layout::frame_camera(s.map(), *center, *scale, 0.0, 0.0);
        // Every streamed point the frame draws was read before the search drew it.
        let held: Vec<f64> = s
            .map()
            .layers
            .iter()
            .find(|l| l.name == "Column")
            .unwrap()
            .dataset
            .features
            .iter()
            .filter_map(|f| f.geometry.as_ref())
            .map(|g| g.extent().min_y)
            .collect();
        for lat in &column {
            let Some(m) = s.map().to_map(Coord::new(lon, *lat)) else { continue };
            let (_, sy) = cam.to_screen(m, frame.w * pt, frame.h * pt);
            if (0.0..=frame.h * pt).contains(&sy) {
                assert!(held.contains(lat), "{name}: the point at {lat}°, {:.1} mm down the frame, isn't read: {held:?}", sy / pt);
            }
        }
        // The extent's edges as the frame draws them, in mm on the page.
        let asked = Extent::new(extent[0], extent[1], extent[2], extent[3]);
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for i in 0..=32 {
            let t = f64::from(i) / 32.0;
            let (x, y) = (asked.min_x + asked.width() * t, asked.min_y + asked.height() * t);
            for c in [Coord::new(x, asked.min_y), Coord::new(x, asked.max_y), Coord::new(asked.min_x, y), Coord::new(asked.max_x, y)] {
                let Some(m) = s.map().to_map(c) else { continue };
                let (sx, sy) = cam.to_screen(m, frame.w * pt, frame.h * pt);
                (x0, y0, x1, y1) = (x0.min(sx / pt), y0.min(sy / pt), x1.max(sx / pt), y1.max(sy / pt));
            }
        }
        let drawn = (frame.x + x0, frame.y + y0, frame.x + x1, frame.y + y1);
        assert!(
            drawn.0 >= frame.x - 0.5
                && drawn.1 >= frame.y - 0.5
                && drawn.2 <= frame.x + frame.w + 0.5
                && drawn.3 <= frame.y + frame.h + 0.5,
            "{name}: the extent drawn at {drawn:?} isn't whole in the frame ({}, {}, {}, {}): {r}",
            frame.x,
            frame.y,
            frame.w,
            frame.h
        );
        // The outline follows the extent as drawn, but where the margins clip it.
        {
            let o = l.elements.iter().find(|e| e.name == "Extent Outline").unwrap_or_else(|| panic!("{name}: no Extent Outline: {r}"));
            let margin = 15.0;
            for (side, at, want, edge) in [
                ("left", o.x, drawn.0, frame.x),
                ("top", o.y, drawn.1, frame.y),
                ("right", o.x + o.w, drawn.2, frame.x + frame.w),
                ("bottom", o.y + o.h, drawn.3, frame.y + frame.h),
            ] {
                assert!(
                    (at - want).abs() <= 0.5 || (at - edge).abs() <= margin,
                    "{name}: the outline's {side} at {at:.1}, the extent's at {want:.1}: {r}"
                );
            }
        }
        eprintln!("{name}: shift {} veiled {} scale {}", r["mapShift"], r["veiled"], r["scale"]);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The move search draws the map wider than its frame, at the asked scale too, and a streamed
/// layer is read for all of that: read for the frame alone (half as wide again on each side, in
/// degrees), it misses what a move shows past that, as in Web Mercator far from the equator.
#[test]
fn a_publication_reads_streamed_layers_for_the_move_searchs_wide_drawing() {
    let dir = std::env::temp_dir().join(format!("rustgis-wide-read-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (fill, points) = (dir.join("fill.geojson"), dir.join("far.geojson"));
    let square = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry":
        {"type": "Polygon", "coordinates": [[[-20.0, 10.0], [60.0, 10.0], [60.0, 85.0], [-20.0, 85.0], [-20.0, 10.0]]]}}]});
    std::fs::write(&fill, square.to_string()).unwrap();
    let point = |lat: f64| json!({"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [20.0, lat]}});
    std::fs::write(&points, json!({"type": "FeatureCollection", "features": [point(60.0), point(17.0)]}).to_string()).unwrap();
    let mut s = new_session(Project::default());
    for _ in 0..30 {
        s.run("layer.addData", &json!({"path": fill.display().to_string()})).unwrap();
    }
    s.run("layer.addData", &json!({"path": points.display().to_string(), "stream": true, "name": "Far"})).unwrap();
    let p = json!({"profile": "a4-portrait", "extent": [0, 58, 40, 62], "author": "", "locator": "none", "veil": false});
    let r = s.run("layout.publication", &p).unwrap();
    let far = s.map().layers.iter().find(|l| l.name == "Far").unwrap();
    // The frame (180 × 243.5 mm at 1:16,000,000) is read down to 20°N; the wide drawing, with the
    // room to move the extent up, reaches about 13°N.
    let held: Vec<f64> = far.dataset.features.iter().filter_map(|f| f.geometry.as_ref()).map(|g| g.extent().min_y).collect();
    assert!(held.contains(&17.0), "the point at 17°N, in the wide drawing, is read: {held:?} {r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// With no room for any shape of the legend on either side of a centred map, the map moves towards
/// an edge, the asked extent still in the frame, and the legend takes the room that joins. With room
/// already, it stays centred.
#[test]
fn a_publication_map_moves_aside_for_a_legend_with_no_room() {
    let dir = std::env::temp_dir().join(format!("rustgis-map-shift-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a_layer_name.geojson");
    let json = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry":
        {"type": "Polygon", "coordinates": [[[0.0, 0.0], [15.0, 0.0], [15.0, 10.0], [0.0, 10.0], [0.0, 0.0]]]}}]});
    std::fs::write(&path, json.to_string()).unwrap();
    let mut checked = 0;
    let laid = |layers: usize, extent: Value| {
        let mut s = new_session(Project::default());
        for _ in 0..layers {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        let r =
            s.run("layout.publication", &json!({"profile": "a4-landscape", "extent": extent, "author": "", "locator": "none"})).unwrap();
        let said =
            r["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).find(|w| w.contains("in its frame")).map(String::from);
        (r["legendColumns"].as_u64().unwrap(), r["mapShift"][0].as_f64().unwrap(), r["mapShift"][1].as_f64().unwrap(), said)
    };
    let (_, x, y, said) = laid(3, json!([-5, -5, 20, 15]));
    assert_eq!((x, y), (0.0, 0.0), "a short legend has room");
    assert_eq!(said, None, "a map left centred isn't said to move");
    let (columns, x, y, said) = laid(30, json!([0, 0, 15, 10]));
    assert!(x.abs() > 5.0 && y == 0.0, "moved sideways: {x}, {y}");
    let said = said.expect("a move is said");
    assert!(said.contains(&format!("{:.0} mm {}", x.abs(), if x > 0.0 { "right" } else { "left" })), "{said}");
    assert_eq!(columns, 1, "one column beside the map");
    // A map running on past the extent: what is outside it is veiled, at the asked scale while the
    // frame leaves a band of it wide enough, and at a smaller one otherwise.
    let on_past = |extent: Value, veil: Value| {
        let mut s = new_session(Project::default());
        for _ in 0..12 {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        let p = json!({"profile": "a4-landscape", "extent": extent, "author": "", "locator": "none", "veil": veil});
        let r = s.run("layout.publication", &p).unwrap();
        let smaller = r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("the map is drawn at 1:"));
        let veils = r["elements"].as_array().unwrap().iter().filter(|e| e["name"].as_str().unwrap().starts_with("Veil")).count();
        assert_eq!(r["arrangement"] == "veil", r["veiled"].as_bool().unwrap(), "{r}");
        let said = r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains("outside the extent is veiled"));
        assert_eq!(said, r["veiled"].as_bool().unwrap(), "the veil is said, and only then: {r}");
        // The surrounds grouped in the veil's band left their corners, and "moved" names them.
        if r["veiled"] == json!(true) {
            assert!(!r["moved"].as_array().unwrap().is_empty(), "the grouped surrounds are named as moved: {r}");
        }
        (r["veiled"].as_bool().unwrap(), smaller, veils > 0, r["scale"].as_f64().unwrap())
    };
    let (veiled, smaller, veils, _) = on_past(json!([7, 4, 9, 6]), Value::Null);
    assert_eq!((veiled, smaller, veils), (true, false, true), "a narrow extent in a wide frame");
    let (veiled, smaller, veils, scale) = on_past(json!([5, 4, 8.7, 6]), Value::Null);
    assert_eq!((veiled, smaller, veils), (true, true, true), "an extent the frame's shape");
    // `"veil": false` keeps the map as it is drawn: no veil, and the scale it was asked at.
    let (veiled, smaller, veils, asked) = on_past(json!([5, 4, 8.7, 6]), json!(false));
    assert_eq!((veiled, smaller, veils), (false, false, false));
    assert!(asked < scale, "1:{asked} against the veil's 1:{scale}");
    assert!(on_past(json!([7, 4, 9, 6]), json!(true)).0, "true, as by default");
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let bad = s.run("layout.publication", &json!({"profile": "a4-landscape", "veil": "no"})).unwrap_err();
    assert!(bad.contains("veil is true or false"), "{bad}");
    // A figure labels only its left and bottom edges, so its margins differ side to side: a move
    // keeps the extent inside each side's own margin, off the graticule's labels, whatever the
    // other side's.
    for (profile, extent) in
        [("figure-2col", json!([7, 4, 9, 6])), ("figure-2col", json!([6, 4, 9, 6])), ("thesis-half", json!([7, 4, 9, 6]))]
    {
        let mut s = new_session(Project::default());
        for _ in 0..12 {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        let r = s.run("layout.publication", &json!({"profile": profile, "extent": extent, "author": ""})).unwrap();
        let l = s.project.layouts.last().unwrap();
        let el = |name: &str| l.elements.iter().find(|e| e.name == name).map(|e| (e.x, e.y, e.w, e.h));
        // An unveiled map has no outline of its extent; a veiled one has both.
        if r["veiled"] == json!(false) {
            assert!(el("Extent Outline").is_none(), "{profile} {extent}: an outline with no veil: {r}");
            continue;
        }
        let (Some(frame), Some(outline)) = (el("Map Frame"), el("Extent Outline")) else {
            panic!("{profile} {extent}: veiled, with no Map Frame or Extent Outline: {r}");
        };
        let (left, bottom) = (2.0 + 9.0, 2.0 + 6.0);
        assert!(outline.0 >= frame.0 + left - 0.5, "{profile} {extent}: {outline:?} in the left labels' room of {frame:?}: {r}");
        assert!(
            outline.1 + outline.3 <= frame.1 + frame.3 - bottom + 0.5,
            "{profile} {extent}: {outline:?} in the bottom labels' room: {r}"
        );
        // The veil stops at the graticule's labels, so they stay as dark as on an unveiled map.
        for veil in l.elements.iter().filter(|e| e.name.starts_with("Veil")) {
            assert!(
                veil.x >= frame.0 + left - 1e-6 && veil.y + veil.h <= frame.1 + frame.3 - bottom + 1e-6,
                "{profile}: {} over the labels: {:?} in {frame:?}",
                veil.name,
                (veil.x, veil.y, veil.w, veil.h)
            );
        }
        checked += 1;
    }
    assert_eq!(checked, 2, "both figures of the narrow extent are veiled");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_publication_legend_too_long_goes_into_columns() {
    use rustgis_map::layout::ElementKind;
    let dir = std::env::temp_dir().join(format!("rustgis-legend-columns-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.geojson");
    std::fs::write(
        &path,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[4,4],[6,4],[6,6],[4,6],[4,4]]]}}]}"#,
    )
    .unwrap();
    // Filling the frame below 60% of its height: a long legend in one column would cover it, and two
    // sit above it. A short one stays in one, whatever it covers.
    let low = dir.join("low.geojson");
    std::fs::write(
        &low,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[0,0],[10,0],[10,6],[0,6],[0,0]]]}}]}"#,
    )
    .unwrap();
    // Labels too long for two columns side by side: they close up, and it says so.
    let mut s = new_session(Project::default());
    for i in 0..60 {
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        s.run(
            "layer.rename",
            &json!({"layer": "a", "name": format!("{i} a layer's name long enough to take more than half of the frame's width")}),
        )
        .unwrap();
    }
    let r = s.run("layout.publication", &json!({"extent": [0, 0, 10, 10], "author": "", "locator": "none"})).unwrap();
    assert!(r["legendColumns"].as_u64().unwrap() > 1, "{r}");
    assert!(r["warnings"].to_string().contains("run into the next"), "{r}");
    for (layers, columns) in [(3, 1), (30, 2)] {
        let mut s = new_session(Project::default());
        for _ in 0..layers {
            s.run("layer.addData", &json!({"path": low.display().to_string()})).unwrap();
        }
        let r = s.run("layout.publication", &json!({"extent": [0, 0, 10, 10], "author": "", "locator": "none"})).unwrap();
        assert_eq!(r["legendColumns"], columns, "{layers} layers: {r}");
    }
    for (layers, columns, cut) in [(3, 1, false), (60, 3, false), (100, 3, false), (200, 3, true)] {
        let mut s = new_session(Project::default());
        for _ in 0..layers {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        let r = s.run("layout.publication", &json!({"extent": [0, 0, 10, 10], "author": "", "locator": "none"})).unwrap();
        assert_eq!(r["legendColumns"], columns, "{layers} layers: {r}");
        assert_eq!(r["warnings"].to_string().contains("more than fits"), cut, "{layers} layers: {r}");
        let l = s.project.layouts.last().unwrap();
        let legend = l.elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. })).unwrap();
        assert!(matches!(legend.kind, ElementKind::Legend { columns: c, .. } if c == columns), "{:?}", legend.kind);
        assert_eq!(serde_json::to_string(&legend.kind).unwrap().contains("columns"), columns > 1);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A legend that one column shows whole, in a free rectangle wider than the legend's usual box, stays
/// in one: a second column would only widen the box. A long one too, in a rectangle taller than that
/// box.
#[test]
fn a_publication_legend_that_fits_whole_stays_in_one_column() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-whole-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let polygon = |name: &str, [w, s, e, n]: [f64; 4]| {
        let path = dir.join(name);
        let json = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry":
            {"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]}}]});
        std::fs::write(&path, json.to_string()).unwrap();
        path.display().to_string()
    };
    let low = polygon("low.geojson", [0.0, 0.0, 10.0, 6.0]);
    let mut s = new_session(Project::default());
    for name in ["first", "second", "a layer's name long enough to take a little over the share of the frame's width a legend starts with"]
    {
        s.run("layer.addData", &json!({"path": low})).unwrap();
        s.run("layer.rename", &json!({"layer": "low", "name": name})).unwrap();
    }
    let p = json!({"profile": "a4-landscape", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let r = s.run("layout.publication", &p).unwrap();
    assert_eq!(r["legendColumns"], 1, "{r}");
    let l = s.project.layouts.last().unwrap();
    let legend = l.elements.iter().find(|e| e.name == "Legend Box").unwrap();
    let frame = l.element(l.first_frame().unwrap()).unwrap();
    assert!(legend.w > 0.45 * frame.w, "the whole of its width: {r}");
    assert!(!r["warnings"].to_string().contains("more than fits"), "{r}");

    let left = polygon("left.geojson", [0.0, 0.0, 3.0, 10.0]);
    let mut s = new_session(Project::default());
    for _ in 0..28 {
        s.run("layer.addData", &json!({"path": left})).unwrap();
    }
    let p = json!({"profile": "a4-landscape", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let r = s.run("layout.publication", &p).unwrap();
    assert_eq!(r["legendColumns"], 1, "{r}");
    let l = s.project.layouts.last().unwrap();
    let legend = l.elements.iter().find(|e| e.name == "Legend Box").unwrap();
    let frame = l.element(l.first_frame().unwrap()).unwrap();
    assert!(legend.h > 0.6 * frame.h, "the whole of its height: {r}");
    assert!(!r["warnings"].to_string().contains("more than fits"), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A legend left out isn't in any columns, whatever the frame leaves free.
#[test]
fn a_publication_legend_left_out_has_one_column() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-out-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.geojson");
    std::fs::write(
        &path,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[4.8,4.8],[5.2,4.8],[5.2,5.2],[4.8,5.2],[4.8,4.8]]]}}]}"#,
    )
    .unwrap();
    let mut checked = false;
    for layers in [6, 8, 10, 12, 16, 20, 30, 40, 80] {
        let mut s = new_session(Project::default());
        for _ in 0..layers {
            s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        }
        for n in 1..120 {
            let sources: Vec<String> = (0..n).map(|i| format!("Source {i}: a line long enough to take a line of its own")).collect();
            let p = json!({"profile": "a4-landscape", "extent": [0, 0, 10, 10], "sources": sources, "arrangement": "classic"});
            let Ok(r) = s.run("layout.publication", &p) else { break };
            if r["warnings"].to_string().contains("the frame leaves the legend no room beside the locator") {
                assert_eq!(r["legendColumns"], 1, "{layers} layers, {n} lines: {r}");
                checked = true;
            }
        }
    }
    assert!(checked, "no sheet left the legend out");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `"columns"` on a legend: given and changed, refused outside 1 to 6 and on anything else.
#[test]
fn a_legend_takes_columns_from_one_to_six() {
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let columns = |s: &Session, id: u64| match s.project.layouts[0].element(id as u32).map(|e| &e.kind) {
        Some(ElementKind::Legend { columns, .. }) => *columns,
        other => panic!("{other:?}"),
    };
    let added = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap();
    let id = added["element"].as_u64().unwrap();
    assert_eq!(columns(&s, id), 1);
    let two = s.run("layout.addElement", &json!({"kind": "legend", "columns": 2})).unwrap();
    assert_eq!(columns(&s, two["element"].as_u64().unwrap()), 2);
    s.run("layout.update", &json!({"element": id, "columns": 3})).unwrap();
    assert_eq!(columns(&s, id), 3);
    s.run("layout.update", &json!({"element": id, "title": "Key"})).unwrap();
    assert_eq!(columns(&s, id), 3, "another change leaves them");
    let six = s.run("layout.addElement", &json!({"kind": "legend", "columns": 6})).unwrap();
    assert_eq!(columns(&s, six["element"].as_u64().unwrap()), 6);
    for n in [4, 5, 6] {
        s.run("layout.update", &json!({"element": id, "columns": n})).unwrap();
        assert_eq!(columns(&s, id), n as usize);
    }
    s.run("layout.update", &json!({"element": id, "columns": 3})).unwrap();
    for bad in [json!(0), json!(7), json!(1.5), json!("2"), json!(-1)] {
        let err = s.run("layout.update", &json!({"element": id, "columns": bad})).unwrap_err();
        assert!(err.contains("columns is a whole number from 1 to 6"), "{bad}: {err}");
        let err = s.run("layout.addElement", &json!({"kind": "legend", "columns": bad})).unwrap_err();
        assert!(err.contains("columns is a whole number from 1 to 6"), "{bad}: {err}");
    }
    assert_eq!(columns(&s, id), 3);
    let err = s.run("layout.addElement", &json!({"kind": "northArrow", "columns": 2})).unwrap_err();
    assert!(err.contains("only legends"), "{err}");
    let arrow = s.run("layout.addElement", &json!({"kind": "northArrow"})).unwrap();
    let err = s.run("layout.update", &json!({"element": arrow["element"], "columns": 2})).unwrap_err();
    assert!(err.contains("only legends"), "{err}");
    let err = s.run("layout.update", &json!({"element": 999, "columns": 2})).unwrap_err();
    assert!(err.contains("no element 999"), "{err}");
    // A layout saved before them has one.
    let old: ElementKind = serde_json::from_str(r#"{"Legend":{"frame":1,"title":"L"}}"#).unwrap();
    assert!(matches!(old, ElementKind::Legend { columns: 1, .. }), "{old:?}");
    // A value out of range, from a file edited by hand, is saved as the nearest.
    for (given, kept) in [(0, 1), (5, 5), (999, 6)] {
        let mut l = s.project.layouts[0].clone();
        let Some(ElementKind::Legend { columns, .. }) = l.element_mut(id as u32).map(|e| &mut e.kind) else { panic!() };
        *columns = given;
        l.clamp();
        assert!(matches!(l.element(id as u32).map(|e| &e.kind), Some(ElementKind::Legend { columns, .. }) if *columns == kept), "{given}");
    }
}

/// A scale bar's unit label too long for its box is said when it is given: shortened with an
/// ellipsis to fit, as a cut text is; one that fits says nothing.
#[test]
fn a_scale_bars_unit_label_shortened_to_fit_is_said() {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let bar = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "scaleBar").unwrap().id;
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" | ");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "unitLabel": "Km"})).unwrap();
    assert_eq!(said(&s, mark), "", "a short unit label fits");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "unitLabel": "k".repeat(100)})).unwrap();
    assert!(said(&s, mark).contains("its unit label is shortened to fit"), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "unitLabel": null})).unwrap();
    assert_eq!(said(&s, mark), "", "the abbreviation is never shortened");
}

/// A layout file whose scale bar has a unit label past the 100 characters a command takes is read
/// with it cut, and the notice names a scale bar's unit label among what is cut.
#[test]
fn a_loaded_scale_bars_long_unit_label_is_cut_and_said() {
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let bar = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "scaleBar").unwrap().id;
    s.run("layout.update", &json!({"element": bar, "unitLabel": "Kilometres"})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-unit-label-cut-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("bar.rgislayout");
    s.run("layout.save", &json!({"path": file.display().to_string()})).unwrap();
    let mut text: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    let saved = text["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(bar)).unwrap();
    saved["kind"]["ScaleBar"]["unit_label"] = json!("k".repeat(150));
    let mark = s.notice_mark();
    s.run("layout.import", &json!({"text": text.to_string()})).unwrap();
    let cut: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("cut to their limits")).collect();
    assert_eq!(cut.len(), 1, "{cut:?}");
    assert!(cut[0].contains("1 layout element(s)") && cut[0].contains("scale bar unit labels"), "{}", cut[0]);
    assert!(matches!(
        s.project.layouts[1].element(bar).map(|e| &e.kind),
        Some(rustgis_map::layout::ElementKind::ScaleBar { unit_label: Some(l), .. }) if l.chars().count() == rustgis_map::layout::MAX_UNIT_LABEL_CHARS
    ));
    std::fs::remove_dir_all(&dir).ok();
}

/// A scale bar's `textSize` and a grid's `labelSize` (#2581): 8 points unless given, the edges 4
/// and 100 taken, `null` giving 8 back, refused out of range or as anything but a number with the
/// element keeping its own, refused on other elements (where `null` is let through), undone as any
/// change; other options leave them as they are.
#[test]
fn scale_bars_and_grids_take_a_label_size() {
    use rustgis_map::layout::{ElementKind, GRID_LABEL_PT, SCALE_BAR_TEXT_PT};
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let bar_size = |s: &Session, id: u64| match s.project.layouts[0].element(id as u32).map(|e| &e.kind) {
        Some(ElementKind::ScaleBar { text_size, .. }) => *text_size,
        other => panic!("{other:?}"),
    };
    let grid_size = |s: &Session| match s.project.layouts[0].element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { grid: Some(g), .. }) => g.label_size,
        other => panic!("{other:?}"),
    };
    let bar = s.run("layout.addElement", &json!({"kind": "scaleBar"})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(bar_size(&s, bar), SCALE_BAR_TEXT_PT);
    let big = s.run("layout.addElement", &json!({"kind": "scaleBar", "textSize": 16})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(bar_size(&s, big), 16.0);
    s.run("layout.update", &json!({"element": bar, "textSize": 12.5})).unwrap();
    assert_eq!(bar_size(&s, bar), 12.5);
    s.run("layout.update", &json!({"element": bar, "divisions": 2, "units": "miles"})).unwrap();
    assert_eq!(bar_size(&s, bar), 12.5, "other options leave it");
    for edge in [4.0, 100.0] {
        s.run("layout.update", &json!({"element": bar, "textSize": edge})).unwrap();
        assert_eq!(bar_size(&s, bar), edge);
    }
    s.run("layout.update", &json!({"element": bar, "textSize": null})).unwrap();
    assert_eq!(bar_size(&s, bar), SCALE_BAR_TEXT_PT, "null gives the default back");
    // Its labels' room (#2581): a box too short for them at 40 points is said, on the size and on
    // a resize; one that holds them, or the default, says nothing.
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" | ");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "textSize": 14})).unwrap();
    assert_eq!(said(&s, mark), "", "14 points fit its 12 mm box");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "textSize": 40})).unwrap();
    assert!(said(&s, mark).contains("its box is too small for its labels"), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "h": 60, "w": 150, "y": 20})).unwrap();
    assert_eq!(said(&s, mark), "", "a larger box holds them");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "h": 12})).unwrap();
    assert!(said(&s, mark).contains("its box is too small"), "{}", said(&s, mark));
    // Its frame drawn at another scale or zoomed changes its labels: a bar that doesn't fit is told
    // then too, and one that fits isn't.
    for change in
        [("layout.update", json!({"element": frame, "scale": 25_000_000.0})), ("layout.frameZoom", json!({"element": frame, "to": "view"}))]
    {
        let mark = s.notice_mark();
        s.run(change.0, &change.1).unwrap();
        assert!(said(&s, mark).contains("its box is too small"), "{change:?}: {}", said(&s, mark));
    }
    // Moved off the page's edge, its labels are told too; a locked bar takes no size, null too.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "x": 250})).unwrap();
    assert!(said(&s, mark).contains("runs off the page"), "{}", said(&s, mark));
    s.run("layout.update", &json!({"element": bar, "x": 10, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": bar, "textSize": null})).is_err());
    assert_eq!(bar_size(&s, bar), 40.0, "the locked bar keeps its size");
    s.run("layout.update", &json!({"element": bar, "locked": false})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": bar, "textSize": null})).unwrap();
    assert_eq!(said(&s, mark), "", "the default fits");
    for change in
        [("layout.update", json!({"element": frame, "scale": 30_000_000.0})), ("layout.frameZoom", json!({"element": frame, "to": "view"}))]
    {
        let mark = s.notice_mark();
        s.run(change.0, &change.1).unwrap();
        assert_eq!(said(&s, mark), "", "{change:?}");
    }
    // Two bars that don't fit are told in one notice, with their count and names.
    s.run("layout.update", &json!({"element": big, "textSize": 40, "h": 12})).unwrap();
    s.run("layout.update", &json!({"element": bar, "textSize": 40})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "scale": 25_000_000.0})).unwrap();
    assert!(said(&s, mark).starts_with("2 scale bars (") && !said(&s, mark).contains(" | "), "{}", said(&s, mark));
    // A bar without ink draws no labels and isn't measured; a colour that shows it is told.
    s.run("layout.update", &json!({"element": big, "textSize": 16})).unwrap();
    s.run("layout.update", &json!({"element": bar, "color": "#22222200"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "scale": 30_000_000.0})).unwrap();
    assert_eq!(said(&s, mark), "", "a bar without ink");
    s.run("layout.update", &json!({"element": bar, "color": "#222222"})).unwrap();
    assert!(said(&s, mark).contains("its box is too small"), "{}", said(&s, mark));
    s.run("layout.update", &json!({"element": bar, "textSize": null})).unwrap();

    s.run("layout.addElement", &json!({"kind": "grid", "frame": frame, "step": 10})).unwrap();
    assert_eq!(grid_size(&s), GRID_LABEL_PT);
    s.run("layout.addElement", &json!({"kind": "grid", "frame": frame, "labelSize": 14})).unwrap();
    assert_eq!(grid_size(&s), 14.0);
    s.run("layout.addElement", &json!({"kind": "grid", "frame": frame, "style": "ticks"})).unwrap();
    assert_eq!(grid_size(&s), 14.0, "options not given keep the grid's");
    s.run("layout.update", &json!({"element": frame, "grid": {"labelSize": 4}})).unwrap();
    assert_eq!(grid_size(&s), 4.0);
    s.run("layout.update", &json!({"element": frame, "grid": {"labelSize": 100}})).unwrap();
    assert_eq!(grid_size(&s), 100.0);
    s.run("layout.update", &json!({"element": frame, "grid": {"labelSize": null}})).unwrap();
    assert_eq!(grid_size(&s), GRID_LABEL_PT, "null gives the default back");

    for bad in [json!(3.9), json!(100.5), json!(1e6), json!("12"), json!(true), json!([8])] {
        let err = s.run("layout.update", &json!({"element": big, "textSize": bad})).unwrap_err();
        assert!(err.contains("textSize is a number of points, 4 to 100"), "{bad}: {err}");
        assert_eq!(bar_size(&s, big), 16.0, "{bad}");
        let err = s.run("layout.addElement", &json!({"kind": "scaleBar", "textSize": bad})).unwrap_err();
        assert!(err.contains("textSize is a number of points, 4 to 100"), "{bad}: {err}");
        let err = s.run("layout.update", &json!({"element": frame, "grid": {"labelSize": bad}})).unwrap_err();
        assert!(err.contains("labelSize is a number of points, 4 to 100"), "{bad}: {err}");
        let err = s.run("layout.addElement", &json!({"kind": "grid", "frame": frame, "labelSize": bad})).unwrap_err();
        assert!(err.contains("labelSize is a number of points, 4 to 100"), "{bad}: {err}");
        assert_eq!(grid_size(&s), GRID_LABEL_PT, "{bad}");
    }

    s.run("layout.update", &json!({"element": bar, "textSize": 20})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(bar_size(&s, bar), SCALE_BAR_TEXT_PT, "undone");
    s.run("layout.update", &json!({"element": frame, "grid": {"labelSize": 20}})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(grid_size(&s), GRID_LABEL_PT, "undone");

    // labelSize belongs to a grid's options: refused elsewhere unless null.
    let arrow = s.run("layout.addElement", &json!({"kind": "northArrow"})).unwrap();
    for (cmd, p) in [
        ("layout.addElement", json!({"kind": "scaleBar", "labelSize": 12})),
        ("layout.addElement", json!({"kind": "northArrow", "textSize": 12})),
        ("layout.update", json!({"element": arrow["element"], "textSize": 12})),
        ("layout.update", json!({"element": bar, "labelSize": 12})),
        ("layout.update", json!({"element": frame, "labelSize": 12})),
    ] {
        let err = s.run(cmd, &p).unwrap_err();
        assert!(
            err.contains("only legends, scale bars, tables and colorbars take textSize") || err.contains("only grids take labelSize"),
            "{p}: {err}"
        );
    }
    s.run("layout.addElement", &json!({"kind": "northArrow", "textSize": null, "labelSize": null})).unwrap();
    s.run("layout.update", &json!({"element": bar, "labelSize": null})).unwrap();
    assert_eq!(bar_size(&s, bar), SCALE_BAR_TEXT_PT);
}

/// `"textSize"` on a legend (#2581): given and changed, 4 to 100 points, null giving the default
/// back, refused out of that range, as anything but a number and on any other element (where
/// null is let through, as for `showNoData`); undone as any change; a size its box no longer
/// holds, or a box that no longer holds its size, says what it loses.
#[test]
fn a_legend_takes_a_text_size() {
    use rustgis_map::layout::{ElementKind, LEGEND_TEXT_PT};
    let dir = std::env::temp_dir().join(format!("rustgis-legend-text-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.geojson");
    std::fs::write(
        &path,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[4,4],[6,4],[6,6],[4,6],[4,4]]]}}]}"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    for _ in 0..4 {
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    }
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let size = |s: &Session, id: u64| match s.project.layouts[0].element(id as u32).map(|e| &e.kind) {
        Some(ElementKind::Legend { text_size, .. }) => *text_size,
        other => panic!("{other:?}"),
    };
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" | ");
    let mark = s.notice_mark();
    let added = s.run("layout.addElement", &json!({"kind": "legend", "x": 10, "y": 10, "w": 150, "h": 150})).unwrap();
    let id = added["element"].as_u64().unwrap();
    assert_eq!(size(&s, id), LEGEND_TEXT_PT);
    let big = s.run("layout.addElement", &json!({"kind": "legend", "textSize": 18, "x": 10, "y": 10, "w": 150, "h": 150})).unwrap();
    assert_eq!(size(&s, big["element"].as_u64().unwrap()), 18.0);
    assert_eq!(said(&s, mark), "", "a box that holds it says nothing");
    s.run("layout.update", &json!({"element": id, "textSize": 12.5})).unwrap();
    assert_eq!(size(&s, id), 12.5);
    s.run("layout.update", &json!({"element": id, "title": "Key"})).unwrap();
    assert_eq!(size(&s, id), 12.5, "another change leaves it");
    for edge in [4.0, 100.0] {
        s.run("layout.update", &json!({"element": id, "textSize": edge})).unwrap();
        assert_eq!(size(&s, id), edge);
    }
    s.run("layout.update", &json!({"element": id, "textSize": null})).unwrap();
    assert_eq!(size(&s, id), LEGEND_TEXT_PT, "null gives the default back");
    // Out of the range, or no number, it is refused, not drawn at another size, and the legend
    // keeps its own.
    for bad in [json!(3.9), json!(100.5), json!(1e6), json!("12"), json!(true), json!([9])] {
        let err = s.run("layout.update", &json!({"element": id, "textSize": bad})).unwrap_err();
        assert!(err.contains("textSize is a number of points, 4 to 100"), "{bad}: {err}");
        assert_eq!(size(&s, id), LEGEND_TEXT_PT, "{bad}");
        let err = s.run("layout.addElement", &json!({"kind": "legend", "textSize": bad})).unwrap_err();
        assert!(err.contains("textSize is a number of points, 4 to 100"), "{bad}: {err}");
    }
    s.run("layout.update", &json!({"element": id, "textSize": 20})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(size(&s, id), LEGEND_TEXT_PT, "undone");
    let arrow = s.run("layout.addElement", &json!({"kind": "northArrow"})).unwrap();
    let err = s.run("layout.addElement", &json!({"kind": "northArrow", "textSize": 12})).unwrap_err();
    assert!(err.contains("only legends, scale bars, tables and colorbars take textSize"), "{err}");
    let err = s.run("layout.update", &json!({"element": arrow["element"], "textSize": 12})).unwrap_err();
    assert!(err.contains("only legends, scale bars, tables and colorbars take textSize"), "{err}");
    // A null there is let through, as for showNoData: it asks for nothing.
    s.run("layout.addElement", &json!({"kind": "northArrow", "textSize": null})).unwrap();
    s.run("layout.update", &json!({"element": arrow["element"], "textSize": null})).unwrap();
    // A locked legend takes no size, and null counts as a change there too.
    s.run("layout.update", &json!({"element": id, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": id, "textSize": null})).is_err());
    s.run("layout.update", &json!({"element": id, "locked": false})).unwrap();
    // Grown past what its box holds, in one column, it says what it loses; and the measure is the
    // one it draws at: the same box holds the rows at 9 points.
    s.run("layout.update", &json!({"element": id, "w": 40, "h": 40})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "textSize": 40})).unwrap();
    assert!(said(&s, mark).contains("its last rows or the ends of long labels are left out"), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "textSize": 9})).unwrap();
    assert_eq!(said(&s, mark), "");
    // Added in a box too small for it: told whenever a text size is given, 9 included, as
    // `"columns"` is; given nothing, it says nothing, as before.
    for pt in [40, 9] {
        let mark = s.notice_mark();
        s.run("layout.addElement", &json!({"kind": "legend", "textSize": pt, "x": 10, "y": 10, "w": 5, "h": 5})).unwrap();
        assert!(said(&s, mark).contains("are left out"), "{pt} pt: {}", said(&s, mark));
    }
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "legend", "x": 10, "y": 10, "w": 5, "h": 5})).unwrap();
    assert_eq!(said(&s, mark), "", "nothing given, nothing said");
    // With a size of its own, a box made too small for it says so too, in one column; at the
    // default size a resize says nothing, as before.
    s.run("layout.update", &json!({"element": id, "w": 150, "h": 150})).unwrap();
    s.run("layout.update", &json!({"element": id, "textSize": 40})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "w": 40, "h": 40})).unwrap();
    assert!(said(&s, mark).contains("its last rows or the ends of long labels are left out"), "{}", said(&s, mark));
    s.run("layout.update", &json!({"element": id, "textSize": null, "w": 150, "h": 150})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "w": 40, "h": 40})).unwrap();
    assert_eq!(said(&s, mark), "", "a default legend is told on a resize only in columns");
    // `null` columns or missing-value row changes nothing and says nothing; a `null` text size gives
    // 9 points back and is told, as a new size is.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "columns": null, "showNoData": null})).unwrap();
    assert_eq!(said(&s, mark), "", "nothing changed, nothing said");
    s.run("layout.update", &json!({"element": id, "textSize": 40, "w": 150, "h": 150})).unwrap();
    s.run("layout.update", &json!({"element": id, "w": 5, "h": 5})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "textSize": null})).unwrap();
    assert!(said(&s, mark).contains("are left out"), "{}", said(&s, mark));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A legend given `"columns"` says when its box doesn't hold them, and only then.
#[test]
fn a_legends_columns_say_when_its_box_is_too_small() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-box-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.geojson");
    std::fs::write(
        &path,
        r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": [[[4,4],[6,4],[6,6],[4,6],[4,4]]]}}]}"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    for _ in 0..12 {
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    }
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>().join(" | ");
    // One big enough: nothing to say, added or changed.
    let mark = s.notice_mark();
    let added = s.run("layout.addElement", &json!({"kind": "legend", "columns": 2, "x": 10, "y": 10, "w": 150, "h": 150})).unwrap();
    let id = added["element"].as_u64().unwrap();
    s.run("layout.update", &json!({"element": id, "columns": 3})).unwrap();
    s.run("layout.update", &json!({"element": id, "columns": 1})).unwrap();
    assert_eq!(said(&s, mark), "");
    // Too short: its last rows are left out.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 15, "columns": 2})).unwrap();
    assert!(said(&s, mark).contains("its last rows are left out"), "{}", said(&s, mark));
    // Too narrow: its columns close up.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "w": 12, "h": 150, "columns": 3})).unwrap();
    assert!(said(&s, mark).contains("they close up"), "{}", said(&s, mark));
    // Added too small, in one column.
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "legend", "columns": 1, "x": 10, "y": 10, "w": 150, "h": 15})).unwrap();
    assert!(said(&s, mark).contains("its last rows or the ends of long labels are left out"), "{}", said(&s, mark));
    // No title leaves its rows the height it would take.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "w": 150, "h": 150, "title": "", "columns": 2})).unwrap();
    assert_eq!(said(&s, mark), "");
    // In columns, its box or what it lists changing without "columns": told, and told nothing when
    // it still fits or only moves.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 15})).unwrap();
    assert!(said(&s, mark).contains("its last rows are left out"), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "x": 20})).unwrap();
    assert_eq!(said(&s, mark), "");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "allClasses": true})).unwrap();
    assert!(said(&s, mark).contains("its last rows are left out"), "{}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 150})).unwrap();
    s.run("layout.update", &json!({"element": id, "hideOther": true})).unwrap();
    assert_eq!(said(&s, mark), "");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "w": 12})).unwrap();
    assert!(said(&s, mark).contains("they close up"), "{}", said(&s, mark));
    // In one column a change of its box says nothing, as before columns.
    s.run("layout.update", &json!({"element": id, "w": 150, "h": 150, "columns": 1})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 15})).unwrap();
    assert_eq!(said(&s, mark), "");
    // Nothing listed: nothing to lose, in a box shorter than its title too.
    let mut empty = new_session(Project::default());
    empty.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    empty.run("layout.new", &json!({"template": "map"})).unwrap();
    let mark = empty.notice_mark();
    let p = json!({"kind": "legend", "columns": 2, "exclude": ["a"], "x": 10, "y": 10, "w": 150, "h": 1});
    empty.run("layout.addElement", &p).unwrap();
    assert_eq!(said(&empty, mark), "");
    // A frame whose map is gone: said rather than left unchecked.
    s.project.maps[0].name = "Elsewhere".into();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "columns": 2})).unwrap();
    assert!(said(&s, mark).contains("shows no map of this project"), "{}", said(&s, mark));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A publication layout keys a raster theme with a colorbar: the topmost visible raster drawn on a
/// ramp gets one at the bottom of the legend's box; a map of vectors only gets none.
#[test]
fn a_publication_layouts_raster_gets_a_colorbar() {
    use rustgis_map::layout::ElementKind;
    let dir = std::env::temp_dir().join(format!("rustgis-colorbar-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tif = dir.join("ramp.tif");
    std::fs::write(&tif, rustgis_data::raster::cog::example(256, 128)).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": tif.display().to_string()})).unwrap();
    let r = s.run("layout.publication", &json!({"extent": [10, 45, 11, 46], "author": "", "locator": "none"})).unwrap();
    let l = s.project.layouts.last().unwrap();
    let named = |n: &str| l.elements.iter().find(|e| e.name == n);
    let (bar, then) = (named("Colorbar").unwrap_or_else(|| panic!("no colorbar: {r}")), named("Legend Box").unwrap());
    let ElementKind::Colorbar { layer, title, .. } = &bar.kind else { panic!() };
    assert_eq!((layer.as_deref(), title.as_str()), (Some("ramp"), "ramp"));
    assert!(
        bar.x >= then.x && bar.x + bar.w <= then.x + then.w + 1e-9 && bar.y + bar.h <= then.y + then.h + 1e-9,
        "inside the legend's box"
    );
    s.run("layout.export", &json!({"path": dir.join("colorbar.png").display().to_string(), "dpi": 72})).unwrap();
    // Smaller boxes (figures, a locator taking room): the colorbar stays wholly inside its box, never
    // above its top, and a box too small for it says so, not that legend rows were cut.
    for profile in ["figure-1col", "thesis-half", "a4-landscape"] {
        let r = s.run("layout.publication", &json!({"extent": [10, 45, 11, 46], "profile": profile, "locator": "globe"})).unwrap();
        let l = s.project.layouts.last().unwrap();
        let named = |n: &str| l.elements.iter().find(|e| e.name == n);
        let (Some(bar), Some(then)) = (named("Colorbar"), named("Legend Box")) else { continue };
        let inside = bar.x >= then.x - 1e-9
            && bar.y >= then.y - 1e-9
            && bar.x + bar.w <= then.x + then.w + 1e-9
            && bar.y + bar.h <= then.y + then.h + 1e-9;
        assert!(inside, "{profile}: the colorbar outside its box: {r}");
    }
    // Vectors only: no colorbar.
    let mut s = world();
    s.run("layout.publication", &json!({"extent": [10, 45, 11, 46]})).unwrap();
    assert!(s.project.layouts.last().unwrap().elements.iter().all(|e| e.name != "Colorbar"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A raster's long name as its colorbar's title stays in the legend's box (#2493). The box widens
/// for the title, up to the legend's cap (45% of the frame), and a longer title wraps there; a
/// figure's wraps within its 40 mm bar. The colorbar is taller by each line past the first. A
/// short name keeps the one line and the height it had. Fonts differ between systems, so whether
/// the name fits one line on A4 isn't asked: only that it wraps no sooner than at the cap.
#[test]
fn a_publications_colorbar_title_stays_in_the_legends_box() {
    use rustgis_render::layout::{COLORBAR_TITLE_PT, colorbar_title_lines, colorbar_title_width_mm, line_pitch_mm};
    let dir = std::env::temp_dir().join(format!("rustgis-2493-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tif = dir.join("chuva.tif");
    std::fs::write(&tif, rustgis_data::raster::cog::example(256, 128)).unwrap();
    let long = "Precipitação média mensal JAXA GSMaP (mm/mês), jan–mar 2025";
    // The colorbar, the legend's box and the map frame of a publication on `profile` of the raster
    // named `name`, and the command's answer.
    let publish = |name: &str, profile: &str| {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": tif.display().to_string(), "name": name})).unwrap();
        let p = json!({"extent": [10, 45, 11, 46], "profile": profile, "title": "Colorbar test", "author": "", "locator": "none"});
        let r = s.run("layout.publication", &p).unwrap();
        let l = s.project.layouts.last().unwrap();
        let named = |n: &str| l.elements.iter().find(|e| e.name == n).cloned().unwrap_or_else(|| panic!("{profile}: no {n}: {r}"));
        (named("Colorbar"), named("Legend Box"), named("Map Frame"), r)
    };
    // Whether the name wraps whatever the font: A5's and the figure's room is well under its width.
    for (profile, wraps) in [("a4-landscape", None), ("a5-portrait", Some(true)), ("figure-1col", Some(true))] {
        // A short name: one line, the colorbar's height as before.
        let (bar, short_box, _, r) = publish("chuva", profile);
        assert_eq!((colorbar_title_lines("chuva", bar.w).len(), bar.h), (1, 15.0), "{profile}: {r}");
        assert!(!r["warnings"].to_string().contains("colorbar"), "chuva on {profile}: {r}");
        let (bar, then, frame, r) = publish(long, profile);
        // The title's lines as the colorbar draws them, at its width.
        let lines = colorbar_title_lines(long, bar.w);
        let widest = lines.iter().map(|line| colorbar_title_width_mm(line)).fold(0.0, f64::max);
        let tall = 15.0 + (lines.len() - 1) as f64 * line_pitch_mm(COLORBAR_TITLE_PT);
        let inside = bar.x >= then.x - 1e-9
            && bar.y >= then.y - 1e-9
            && bar.x + bar.w <= then.x + then.w + 1e-9
            && bar.y + bar.h <= then.y + then.h + 1e-9;
        assert!(inside, "{profile}: the colorbar outside its box: {r}");
        assert!(widest <= bar.w + 0.01, "{profile}: {lines:?} wider than the colorbar's {} mm: {r}", bar.w);
        assert!(bar.h >= tall - 1e-9, "{profile}: {lines:?} need {tall} mm, the colorbar has {}: {r}", bar.h);
        if let Some(wraps) = wraps {
            assert_eq!(lines.len() > 1, wraps, "{profile}: {lines:?} in {} mm: {r}", bar.w);
        }
        // The title widens the box up to the legend's cap, never past it or the box a short name
        // gets (a figure's bar alone is wider than the cap), and wraps only once the box is there.
        let cap = frame.w * 0.45;
        assert!(then.w <= cap.max(short_box.w) + 1e-9, "{profile}: the box past the legend's cap: {r}");
        assert!(lines.len() == 1 || then.w >= cap - 1e-6, "{profile}: {lines:?} wrapped in a box {} mm wide, short of {cap}: {r}", then.w);
        if profile == "figure-1col" {
            assert!(bar.w <= 40.0 + 1e-9, "a figure's colorbar is at most 40 mm wide: {r}");
        }
        assert!(!r["warnings"].to_string().contains("colorbar"), "{profile}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Over the map a publication's legend box that doesn't fit whole in the room the map leaves free
/// is held to 60% of its frame's height, a raster's 200-character name as its colorbar's title
/// too: the title's lines past that are cut (and said), the map frame left where a short name
/// leaves it (#2638).
#[test]
fn a_publications_legend_box_over_the_map_keeps_to_60_percent_of_the_frame() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let tif = dir.join("rain.tif");
    std::fs::write(&tif, rustgis_data::raster::cog::example(256, 128)).unwrap();
    let parcels = dir.join("parcels.geojson");
    std::fs::write(
        &parcels,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[10.2,45.2],[10.8,45.2],[10.8,45.8],[10.2,45.2]]]}}]}"#,
    )
    .unwrap();
    let publish = |name: &str| {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": tif.display().to_string(), "name": name})).unwrap();
        s.run("layer.addData", &json!({"path": parcels.display().to_string()})).unwrap();
        let p = json!({"extent": [10, 45, 11, 46], "profile": "figure-1col", "author": "", "locator": "none"});
        let r = s.run("layout.publication", &p).unwrap();
        let l = s.project.layouts.last().unwrap();
        let named = |n: &str| l.elements.iter().find(|e| e.name == n).cloned().unwrap_or_else(|| panic!("no {n}: {r}"));
        (named("Legend Box"), named("Map Frame"), r)
    };
    let long: String = "Precipitação média mensal ".repeat(8).chars().take(200).collect();
    let (then, frame, r) = publish(&long);
    assert!(then.h <= frame.h * 0.6 + 1e-6, "a box {} mm tall over a frame {} mm tall: {r}", then.h, frame.h);
    let (_, short_frame, _) = publish("rain");
    assert_eq!((frame.x, frame.y, frame.w, frame.h), (short_frame.x, short_frame.y, short_frame.w, short_frame.h), "{r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A layout frame centred on a pole keeps that centre through `layout.import` and
/// `layout.update`, and says nothing on a polar map, where it's drawn there; on Web Mercator,
/// which can't show a pole, it says the frame is drawn at 85° (#2684).
#[test]
fn a_layout_frame_centred_on_a_pole_is_kept_and_said_where_it_cant_be_shown() {
    use rustgis_map::layout::ElementKind;
    // The issue's layout: one round frame on the South Pole.
    let layout = r#"{"name":"Polo","width":150,"height":150,"elements":[{"id":1,"name":"Mapa","x":5,"y":5,"w":140,"h":140,"visible":true,
 "kind":{"MapFrame":{"map":"Mapa","center":{"x":0.0,"y":-90.0},"scale":60000000.0,"shape":"Circle",
 "grid":{"step":10.0,"color":[0,0,0,255],"labels":false,"kind":"graticule","short":false},"extent_of":null}}}],
 "series":null,"next_id":2}"#;
    for (projection, said) in [(Some("EPSG:3031"), false), (None, true)] {
        let mut s = new_session(Project::default());
        s.run("map.new", &json!({"name": "Mapa"})).unwrap();
        if let Some(p) = projection {
            s.run("map.projection", &json!({"type": p})).unwrap();
        }
        let center = |s: &Session| match s.project.layouts.last().map(|l| &l.elements[0].kind) {
            Some(ElementKind::MapFrame { center, .. }) => center.y,
            _ => panic!("no frame"),
        };
        let told = |s: &Session, mark| {
            s.notices_since(mark).iter().filter(|n| n.text.contains("can't show") && n.text.contains("'Mapa' at latitude -85")).count() == 1
        };
        let mark = s.notice_mark();
        s.run("layout.import", &json!({"text": layout})).unwrap();
        assert_eq!(center(&s), -90.0, "{projection:?}: imported");
        assert_eq!(told(&s, mark), said, "{projection:?}: {:?}", s.notices_since(mark));
        // Moved away, then back onto the pole by its properties: each command says only its own.
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": 1, "center": [0, -60]})).unwrap();
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("can't show")), "{:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": 1, "center": [0, -90]})).unwrap();
        assert_eq!(center(&s), -90.0, "{projection:?}: updated");
        assert_eq!(told(&s, mark), said, "{projection:?}: {:?}", s.notices_since(mark));
        // A longitude past ±180° isn't a centre the projection can't show.
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": 1, "center": [300, -60]})).unwrap();
        assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("can't show")), "{:?}", s.notices_since(mark));
    }
    // Two pole frames in one layout on Web Mercator: one notice, counting both.
    let mut s = new_session(Project::default());
    s.run("map.new", &json!({"name": "Mapa"})).unwrap();
    let mut two: Value = serde_json::from_str(layout).unwrap();
    let mut second = two["elements"][0].clone();
    second["id"] = json!(2);
    second["name"] = json!("Norte");
    second["kind"]["MapFrame"]["center"]["y"] = json!(90.0);
    two["elements"].as_array_mut().unwrap().push(second);
    two["next_id"] = json!(3);
    let mark = s.notice_mark();
    s.run("layout.import", &json!({"text": two.to_string()})).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("can't show")).map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("2 map frame(s)") && said[0].contains("'Mapa' at latitude -85") && said[0].contains("'Norte' at latitude 85"),
        "{said:?}"
    );
}

/// Series page labels and dynamic text share the row-number fallback for null and blank names.
#[test]
fn map_series_empty_names_use_row_numbers() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value as V};
    use rustgis_engine::cmd::layout::{series_info, series_pages};
    use rustgis_render::layout::{PageInfo, expand};

    for (values, names) in [
        ([V::Text("A".into()), V::Null, V::Text(String::new())], ["A", "2", "3"]),
        ([V::Text(" A ".into()), V::Text(" \t\n\u{2003}".into()), V::Int(0)], [" A ", "2", "0"]),
        ([V::Text("<Null>".into()), V::Bool(false), V::Null], ["<Null>", "False", "3"]),
    ] {
        let mut data = Dataset::new("Index", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        for value in values {
            data.push(None, vec![value]);
        }
        let mut s = new_session(Project::default());
        s.map_mut().add_dataset(data);
        s.run("layout.new", &json!({"name": "Atlas"})).unwrap();
        s.run("layout.series", &json!({"layer": "Index", "nameField": "name"})).unwrap();
        assert_eq!(series_pages(&s, 0).unwrap().unwrap(), names);
        for (page, name) in names.iter().enumerate() {
            let info = series_info(&s, 0, page).unwrap().unwrap();
            assert_eq!(info, (3, name.to_string()), "the UI's current-page name agrees with the page list");
            let result = s.run("layout.seriesPage", &json!({"page": page})).unwrap();
            assert_eq!(result["name"], *name);
            let info = PageInfo { page: page + 1, pages: info.0, page_name: info.1 };
            assert_eq!(expand("{pageName}", &s.project.layouts[0], &info, None), *name);
        }
        // A removed name field uses the same fallback on every page.
        s.project.layouts[0].series.as_mut().unwrap().name_field = "missing".into();
        assert_eq!(series_pages(&s, 0).unwrap().unwrap(), ["1", "2", "3"]);
    }
}

#[test]
fn layouts_compose_export_and_round_trip() {
    use base64::Engine;
    let dir = std::env::temp_dir().join(format!("rustgis-layout-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 50.0, "scale": 20_000_000})).unwrap();
    let r = s.run("layout.new", &json!({"name": "Europe", "page": "a4", "orientation": "landscape"})).unwrap();
    assert_eq!(r["layout"], 0);
    assert_eq!(s.active_layout, Some(0));
    let l = &s.project.layouts[0];
    assert!((l.width - 297.0).abs() < 1e-9 && l.elements.len() == 6, "the map template adds a frame and five surrounds");
    let frame = l.first_frame().unwrap();
    // Frames, surrounds and the rest.
    for shape in ["circle", "ellipse", "polygon", "lasso"] {
        s.run("layout.addFrame", &json!({"shape": shape, "points": [[0, 0], [1, 0], [0.5, 1]]})).unwrap();
    }
    assert!(s.run("layout.addFrame", &json!({"shape": "polygon", "points": [[0, 0], [1, 0]]})).is_err());
    let mut png = tiny_skia::Pixmap::new(4, 4).unwrap();
    png.fill(tiny_skia::Color::from_rgba8(0, 128, 255, 255));
    let b64 = base64::engine::general_purpose::STANDARD.encode(png.encode_png().unwrap());
    for p in [
        json!({"kind": "table", "layer": "Countries", "rows": 5}),
        json!({"kind": "chart", "layer": "Countries", "field": "pop_est", "label": "name"}),
        json!({"kind": "rectangle"}),
        json!({"kind": "dynamicText", "text": "Page {page} of {pages} · {scale}"}),
        json!({"kind": "picture", "image": b64}),
        json!({"kind": "grid", "step": 10}),
    ] {
        s.run("layout.addElement", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
    }
    // A chart moved to a layer without its field charts that layer's first numeric field.
    let chart = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "chart").unwrap().id;
    s.run("layout.update", &json!({"element": chart, "layer": "Cities"})).unwrap();
    let Some(rustgis_map::layout::ElementKind::Chart { layer, field, .. }) = s.project.layouts[0].element(chart).map(|e| &e.kind) else {
        panic!()
    };
    let cities = &s.map().layer_by_name("Cities").unwrap().dataset;
    assert_eq!(layer, "Cities");
    assert!(cities.field_index(field).is_some_and(|i| cities.fields[i].ty.is_numeric()), "{field}");
    s.run("layout.update", &json!({"element": chart, "layer": "Countries", "field": "pop_est"})).unwrap();
    let inset = s.run("layout.addFrame", &json!({"shape": "rectangle", "x": 200, "y": 150, "w": 60, "h": 40})).unwrap()["element"]
        .as_u64()
        .unwrap();
    s.run("layout.update", &json!({"element": inset, "scale": 200_000_000})).unwrap();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame})).unwrap();
    assert!(s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": inset})).is_err());
    // Its colour and width (#213): red and 2 pt by default, set when added or later, and kept
    // through a save; `false` takes it away.
    let indicator = |s: &Session| match s.project.layouts[0].element(inset as u32).map(|e| &e.kind) {
        Some(rustgis_map::layout::ElementKind::MapFrame { extent_of, extent_color, extent_width, .. }) => {
            (*extent_of, extent_color.hex(), *extent_width)
        }
        _ => panic!("the inset is a map frame"),
    };
    assert_eq!(indicator(&s), (Some(frame), "#D01C1C".to_string(), 2.0));
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    assert!(!saved.contains("extent_color") && !saved.contains("extent_width"), "defaults aren't written");
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "color": "#1F4E9A", "width": 0.75}))
        .unwrap();
    assert_eq!(indicator(&s), (Some(frame), "#1F4E9A".to_string(), 0.75));
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("held to")), "a width within range says nothing");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": inset, "extentIndicator": {"width": 99}})).unwrap();
    assert_eq!(indicator(&s).2, rustgis_map::layout::MAX_INDICATOR_WIDTH, "clamped, and the colour kept");
    // Held to its limit, and said (#2639).
    assert!(
        s.notices_since(mark).iter().any(|n| n.text.starts_with("Element Properties: extent indicator width 99 held to")),
        "{:?}",
        s.notices_since(mark)
    );
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame, "width": 99})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.starts_with("Add Element: extent indicator width 99 held to")));
    assert_eq!(indicator(&s).1, "#1F4E9A");
    let saved: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert!(saved.element(inset as u32).is_some_and(
        |e| matches!(&e.kind, rustgis_map::layout::ElementKind::MapFrame { extent_color, .. } if extent_color.hex() == "#1F4E9A")
    ));
    assert!(s.run("layout.update", &json!({"element": inset, "extentIndicator": {"color": "blue-ish"}})).is_err());
    assert!(s.run("layout.update", &json!({"element": inset, "extentIndicator": 3})).is_err());
    // A value given but not a colour or a number is refused, naming it, and changes nothing.
    for (bad, field) in [(json!({"width": "wide"}), "width"), (json!({"color": 123}), "color")] {
        let err = s.run("layout.update", &json!({"element": inset, "extentIndicator": bad})).unwrap_err();
        assert!(err.starts_with(field), "{err}");
        let mut add = json!({"kind": "extentIndicator", "frame": inset, "of": frame});
        add[field] = bad[field].clone();
        assert!(s.run("layout.addElement", &add).is_err_and(|e| e.starts_with(field)));
    }
    assert_eq!((indicator(&s).1.as_str(), indicator(&s).2), ("#1F4E9A", rustgis_map::layout::MAX_INDICATOR_WIDTH));
    s.run("layout.update", &json!({"element": inset, "extentIndicator": false})).unwrap();
    assert_eq!(indicator(&s).0, None);
    let err = s.run("layout.update", &json!({"element": inset, "extentIndicator": {"color": "#000000"}})).unwrap_err();
    assert!(err.contains("no extent indicator"), "{err}");
    s.run("layout.addElement", &json!({"kind": "extentIndicator", "frame": inset, "of": frame})).unwrap();
    // A frame's first indicator takes the look it kept from the one removed.
    assert_eq!((indicator(&s).1.as_str(), indicator(&s).2), ("#1F4E9A", rustgis_map::layout::MAX_INDICATOR_WIDTH));
    // Its border (#2557): dark grey and 0.8 pt by default and not written, its colour and width
    // set apart, 0 for none, kept within range, and null giving the default back.
    let border = |s: &Session| match s.project.layouts[0].element(inset as u32).map(|e| &e.kind) {
        Some(rustgis_map::layout::ElementKind::MapFrame { border_color, border_width, .. }) => (border_color.hex(), *border_width),
        _ => panic!("the inset is a map frame"),
    };
    assert_eq!(border(&s), ("#303030".to_string(), 0.8));
    assert!(!serde_json::to_string(&s.project.layouts[0]).unwrap().contains("border_"), "the default isn't written");
    let said = s.notices.len();
    s.run("layout.update", &json!({"element": inset, "border": {"color": "#C8B89A"}})).unwrap();
    assert!(!s.notices.iter().skip(said).any(|n| n.text.contains("ignores")), "border is a key layout.update reads");
    assert_eq!(border(&s), ("#C8B89A".to_string(), 0.8), "the width kept");
    s.run("layout.update", &json!({"element": inset, "border": {"width": 0}})).unwrap();
    assert_eq!(border(&s), ("#C8B89A".to_string(), 0.0), "the colour kept");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": inset, "border": {"width": 99}})).unwrap();
    assert_eq!(border(&s).1, rustgis_map::layout::MAX_FRAME_BORDER_WIDTH);
    assert!(s.notices_since(mark).iter().any(|n| n.text.starts_with("Element Properties: border width 99 held to")));
    let saved: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(saved.element(inset as u32).map(|e| &e.kind), s.project.layouts[0].element(inset as u32).map(|e| &e.kind));
    for bad in [json!({"width": "thin"}), json!({"color": 123}), json!(3), json!(false)] {
        assert!(s.run("layout.update", &json!({"element": inset, "border": bad})).is_err(), "{bad}");
    }
    assert_eq!(border(&s), ("#C8B89A".to_string(), rustgis_map::layout::MAX_FRAME_BORDER_WIDTH), "a refused border changes nothing");
    let err = s.run("layout.update", &json!({"element": chart, "border": {"width": 1}})).unwrap_err();
    assert!(err.contains("only map frames"), "{err}");
    s.run("layout.update", &json!({"element": inset, "locked": true})).unwrap();
    assert!(s.run("layout.update", &json!({"element": inset, "border": null})).is_err(), "a locked frame keeps its border");
    s.run("layout.update", &json!({"element": inset, "locked": false, "border": null})).unwrap();
    assert_eq!(border(&s), ("#303030".to_string(), 0.8));
    assert!(s.run("layout.addElement", &json!({"kind": "sparkles"})).is_err());
    // A hairline rule keeps its height when added and when edited (#211).
    let rule = s.run("layout.addElement", &json!({"kind": "rectangle", "color": "#000000", "w": 136, "h": 0.15})).unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    assert_eq!(s.project.layouts[0].element(rule).map(|e| e.h), Some(0.15));
    s.run("layout.update", &json!({"element": rule, "h": 0.35})).unwrap();
    assert_eq!(s.project.layouts[0].element(rule).map(|e| e.h), Some(0.35));
    let err = s.run("layout.addElement", &json!({"kind": "rectangle", "h": 0})).unwrap_err();
    assert!(err.contains("more than 0"), "{err}");
    // Frame zooms and edits.
    s.run("layout.frameZoom", &json!({"element": frame, "to": "layer", "layer": "Lakes"})).unwrap();
    s.run("layout.update", &json!({"element": frame, "x": 12, "w": 180, "center": [10, 50]})).unwrap();
    assert!(s.run("layout.update", &json!({"element": 9999, "x": 1})).is_err());
    s.run("layout.update", &json!({"element": frame, "name": "Main map"})).unwrap();
    assert!(s.run("layout.update", &json!({"element": frame, "x": 99, "center": "Paris"})).is_err());
    assert!((s.project.layouts[0].element(frame).unwrap().x - 12.0).abs() < 1e-9, "a bad update changes nothing");
    let chart = s.project.layouts[0].elements.iter().find(|e| matches!(e.kind, rustgis_map::layout::ElementKind::Chart { .. })).unwrap().id;
    assert!(s.run("layout.update", &json!({"element": chart, "field": "no_such_field"})).is_err());
    assert!(s.run("layout.update", &json!({"element": chart, "layer": "Atlantis"})).is_err());
    s.run("layout.update", &json!({"element": chart, "field": "gdp_md"})).unwrap();
    assert_eq!(s.project.layouts[0].element(frame).unwrap().name, "Main map");
    // A map series over the lakes: one page each.
    let r = s.run("layout.series", &json!({"layer": "Lakes", "nameField": "name"})).unwrap();
    let pages = r["pages"].as_u64().unwrap();
    assert!(pages > 5);
    let next = s.run("layout.seriesPage", &json!({"page": "next"})).unwrap();
    assert_eq!(next["page"], 1);
    s.run("layout.seriesRefresh", &Value::Null).unwrap();
    // A manual zoom of the series frame survives exports.
    s.run("layout.update", &json!({"element": frame, "scale": 3_000_000})).unwrap();
    let scale_of = |s: &Session| match &s.project.layouts[0].element(frame).unwrap().kind {
        rustgis_map::layout::ElementKind::MapFrame { scale, .. } => *scale,
        _ => 0.0,
    };
    // Export PNG and a PDF of every page.
    let png_path = dir.join("europe.png");
    s.run("layout.export", &json!({"path": png_path.display().to_string(), "dpi": 72})).unwrap();
    let bytes = std::fs::read(&png_path).unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    let pdf_path = dir.join("europe.pdf");
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": pdf_path.display().to_string(), "dpi": 36})).unwrap();
    let pdf = std::fs::read(&pdf_path).unwrap();
    let count = format!("/Count {pages}");
    assert!(pdf.windows(count.len()).any(|w| w == count.as_bytes()), "one PDF page per series page");
    // Kept as vectors: its text in its fonts (#1815), no page a picture, and nothing too large.
    let has = |needle: &[u8]| pdf.windows(needle.len()).any(|w| w == needle);
    assert!(has(b"/Subtype /Type0") && has(b"/ToUnicode") && has(b"/Contents"));
    assert!(!has(b"/Im0 Do"), "no page is one picture");
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("as pictures, not vectors")));
    assert_eq!(s.project.layouts[0].series.as_ref().unwrap().page, 1, "the shown page is restored");
    assert_eq!(scale_of(&s), 3_000_000.0, "and so is the frame's zoom");
    // A format the export has no writer for is refused.
    assert!(s.run("layout.export", &json!({"path": dir.join("x.tiff").display().to_string()})).is_err());
    // Layout files.
    let file = dir.join("europe.rgislayout");
    s.run("layout.save", &json!({"path": file.display().to_string()})).unwrap();
    s.run("layout.import", &json!({"path": file.display().to_string()})).unwrap();
    assert_eq!(s.project.layouts.len(), 2);
    assert_eq!(s.project.layouts[1].name, "Europe 2");
    assert!(s.run("layout.import", &json!({"text": "{}"})).is_err());
    // Removing the frame removes its surrounds; undo brings them back.
    let before = s.project.layouts[1].elements.len();
    let first = s.project.layouts[1].first_frame().unwrap();
    s.run("layout.removeElement", &json!({"layout": 1, "element": first})).unwrap();
    assert!(s.project.layouts[1].elements.len() < before - 3);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.layouts[1].elements.len(), before);
    // Layouts are saved with the project.
    let text = serde_json::to_string(&s.project).unwrap();
    let p = rustgis_engine::Project::from_json(&text).unwrap();
    assert_eq!(p.layouts.len(), 2);
    let r = s.run("layout.rename", &json!({"name": "Europe 2", "newName": "europe"})).unwrap();
    assert_eq!(r["name"], "europe 2", "renaming keeps names unique");
    s.run("layout.rename", &json!({"name": "europe 2", "newName": "Europe 2"})).unwrap();
    s.run("layout.close", &Value::Null).unwrap();
    assert_eq!(s.active_layout, None);
    s.run("layout.remove", &json!({"name": "Europe 2"})).unwrap();
    assert_eq!(s.project.layouts.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn colour_ramps_from_qgis_gdal_and_gmt_files() {
    use rustgis_map::color::RampKind;
    let dir = std::env::temp_dir().join(format!("rustgis-palettes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |n: &str| dir.join(n).display().to_string();
    let mut s = world();
    // A GMT palette by path: named after the file, with the kind given.
    std::fs::write(path("relief.cpt"), "-100 0/0/255 0 255/255/255\n0 255/255/255 100 255/0/0\n").unwrap();
    let r = s.run("ramp.add", &json!({"path": path("relief.cpt"), "kind": "diverging"})).unwrap();
    assert_eq!(r["added"], json!(["relief"]));
    assert_eq!(s.project.ramps[0].kind(), RampKind::Diverging);
    // GDAL colour-relief text, as the web app passes a picked file: its bytes and name.
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode("0, 0, 0, 0, 255\n10, 255, 255, 255, 255\nnv, 0, 0, 0, 0\n");
    let r = s.run("ramp.add", &json!({"data": data, "file": "Grey.txt"})).unwrap();
    assert_eq!(r["added"], json!(["Grey"]));
    // A QGIS style as text, with the format named.
    let xml = r#"<!DOCTYPE qgis_style><qgis_style version="2"><colorramps><colorramp type="gradient" name="Q"><Option type="Map">
        <Option type="QString" name="color1" value="0,0,0,255"/><Option type="QString" name="color2" value="255,255,255,255"/>
        </Option></colorramp></colorramps></qgis_style>"#;
    s.run("ramp.add", &json!({"text": xml, "format": "qgis", "name": "From QGIS"})).unwrap();
    assert_eq!(s.project.ramps.iter().map(|r| r.name()).collect::<Vec<_>>(), ["relief", "Grey", "From QGIS"]);
    s.run("layer.ramp", &json!({"layer": "Countries", "ramp": "relief"})).unwrap();
    for bad in [
        json!({"text": xml, "format": "svg"}),
        json!({"text": xml, "kind": "round"}),
        json!({"text": r##"{"name": "Ember", "stops": ["#000000", "#ffffff"]}"##}),
    ] {
        assert!(s.run("ramp.add", &bad).is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn project_items_files_styles_packages_tasks_and_3d() {
    let dir = std::env::temp_dir().join(format!("rustgis-items-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = |n: &str| dir.join(n).display().to_string();
    let mut s = world();
    // Folder connections.
    s.run("project.addFolder", &json!({"path": dir.display().to_string()})).unwrap();
    assert!(s.run("project.addFolder", &json!({"path": path("missing")})).is_err());
    assert_eq!(s.run("project.connections", &Value::Null).unwrap()["folders"][0]["available"], true);
    // Map and layer files.
    s.run("map.save", &json!({"path": path("world.rgismap")})).unwrap();
    s.run("map.import", &json!({"path": path("world.rgismap")})).unwrap();
    assert_eq!(s.project.maps.len(), 2);
    assert_eq!(s.project.maps[1].name, "World (2)");
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "single", "color": "#AA00FF"})).ok();
    s.run("layer.save", &json!({"layer": "Cities", "path": path("cities.rgislyr")})).unwrap();
    let n = s.map().layers.len();
    s.run("layer.addData", &json!({"path": path("cities.rgislyr")})).unwrap();
    assert_eq!(s.map().layers.len(), n + 1);
    assert!(s.map().layer_by_name("Cities (2)").is_some());
    // Styles.
    s.run("style.new", &json!({"layer": "Countries", "name": "Choropleth"})).unwrap();
    s.run("style.save", &json!({"path": path("styles.rgisstyle")})).unwrap();
    s.run("style.remove", &json!({"name": "Choropleth"})).unwrap();
    s.run("style.add", &json!({"path": path("styles.rgisstyle")})).unwrap();
    assert!(s.run("style.apply", &json!({"name": "Choropleth", "layer": "Cities"})).is_err(), "polygon style on points");
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    s.run("style.apply", &json!({"name": "Choropleth", "layer": "Countries"})).unwrap();
    assert_eq!(s.map().layer_by_name("Countries").unwrap().renderer.kind_label(), "Graduated Colors");
    let r = s.run("style.import", &json!({"path": path("world.rgismap")})).unwrap();
    assert!(r["imported"].as_u64().unwrap() >= 4);
    // Templates keep the setup, not the features.
    s.run("project.saveTemplate", &json!({"path": path("atlas.rgistemplate")})).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.fromTemplate", &json!({"path": path("atlas.rgistemplate"), "name": "From template"})).unwrap();
    assert_eq!(t.project.name, "From template");
    assert!(t.map().layer_by_name("Countries").unwrap().dataset.features.is_empty());
    assert!(!t.project.styles.is_empty());
    // Packages open again.
    s.run("project.package", &json!({"path": path("atlas.rgispkg")})).unwrap();
    let mut o = new_session(Project::default());
    o.run("project.open", &json!({"path": path("atlas.rgispkg")})).unwrap();
    assert_eq!(o.project.maps.len(), 2);
    assert!(o.path.is_none(), "a package opens unsaved");
    // The desktop app's command line and a dropped file open it as a project too (#411).
    let pkg = path("atlas.rgispkg");
    assert_eq!(rustgis_engine::project::open_command(&pkg), "project.open");
    let mut d = new_session(Project::default());
    d.run(rustgis_engine::project::open_command(&pkg), &json!({"path": pkg})).unwrap();
    assert_eq!(d.project.maps.len(), 2);
    assert!(d.path.is_none(), "a package opens unsaved, so Save asks where to write a project");
    s.run("map.package", &json!({"path": path("world.rgismpk"), "mobile": true, "tolerance": 0.05})).unwrap();
    s.run("map.import", &json!({"path": path("world.rgismpk")})).unwrap();
    let full: usize = s.project.maps[0]
        .layer_by_name("Countries")
        .unwrap()
        .dataset
        .features
        .iter()
        .filter_map(|f| f.geometry.as_ref())
        .map(|g| g.coord_count())
        .sum();
    let mobile: usize = s
        .project
        .maps
        .last()
        .unwrap()
        .layer_by_name("Countries")
        .unwrap()
        .dataset
        .features
        .iter()
        .filter_map(|f| f.geometry.as_ref())
        .map(|g| g.coord_count())
        .sum();
    assert!(mobile < full, "mobile packages simplify: {mobile} < {full}");
    assert!(s.run("gp.package", &json!({"path": path("results.rgisgpk")})).is_err(), "no runs yet");
    s.run("map.activate", &json!({"name": "World"})).unwrap();
    s.run("gp.run", &json!({"tool": "buffer", "params": {"input": "Cities", "distance": 100}})).unwrap();
    s.run("gp.package", &json!({"path": path("results.rgisgpk")})).unwrap();
    let entries = rustgis_data::zip::read(&std::fs::read(path("results.rgisgpk")).unwrap()).unwrap();
    assert!(entries.iter().any(|(n, _)| n == "history.json") && entries.iter().any(|(n, _)| n.starts_with("results/")));
    // Layer templates.
    let id = s.run("layer.template", &json!({"template": "places"})).unwrap()["layer"].as_u64().unwrap() as u32;
    assert_eq!(s.map().layer(id).unwrap().dataset.fields.len(), 4);
    assert!(s.run("layer.template", &json!({"template": "unicorns"})).is_err());
    // Tasks.
    s.run("task.new", &json!({"name": "Explore", "steps": [{"title": "Zoom to Europe", "command": "map.goToXY", "params": {"lon": 10, "lat": 50, "scale": 20000000}}, {"title": "Select big countries", "command": "select.byAttributes", "params": {"layer": "Countries", "where": "pop_est > 50000000"}}]})).unwrap();
    assert!(s.run("task.new", &json!({"steps": [{"title": "x", "command": "no.such"}]})).is_err());
    let r = s.run("task.run", &json!({"task": "Explore"})).unwrap();
    assert_eq!(r["ran"].as_array().unwrap().len(), 2);
    assert!(s.map().selection_count() > 5);
    s.run("task.addStep", &json!({"task": "Explore", "title": "Clear", "command": "select.clear"})).unwrap();
    s.run("task.run", &json!({"task": "Explore", "step": 2})).unwrap();
    assert_eq!(s.map().selection_count(), 0);
    s.run("task.new", &json!({"name": "Replay", "fromHistory": true})).unwrap();
    assert!(s.item_trusted("task", "replay"), "history run in this session");
    // History that came with an opened project is someone else's.
    s.history_from_file = 1;
    s.run("task.new", &json!({"name": "Replay file", "fromHistory": true})).unwrap();
    assert!(!s.item_trusted("task", "replay file"));
    s.history_from_file = 0;
    assert_eq!(s.project.tasks.last().unwrap().steps.len(), 1);
    s.run("task.save", &json!({"task": "Explore", "path": path("explore.rgistask")})).unwrap();
    s.run("task.import", &json!({"path": path("explore.rgistask")})).unwrap();
    assert_eq!(s.project.tasks.last().unwrap().name, "Explore 2");
    // A task file may not touch files or run scripts.
    let sneaky =
        json!({"name": "Sneaky", "steps": [{"title": "Overwrite", "command": "share.exportMap", "params": {"path": path("x.png")}}]});
    assert!(s.run("task.import", &json!({"text": sneaky.to_string()})).is_err());
    let nested = json!({"name": "Nested", "steps": [{"title": "Run", "command": "script.run", "params": {"script": "map.zoomFull"}}]});
    assert!(s.run("task.import", &json!({"text": nested.to_string()})).is_err());
    // A task arriving inside a project file is vetted when it runs.
    s.project.tasks.push(rustgis_engine::project::Task {
        name: "From a file".into(),
        description: String::new(),
        steps: vec![rustgis_engine::project::TaskStep {
            title: "Export".into(),
            instructions: String::new(),
            command: "share.exportMap".into(),
            params: json!({"path": path("y.png")}),
        }],
    });
    assert!(s.run("task.run", &json!({"task": "From a file"})).is_err());
    assert!(!std::path::Path::new(&path("y.png")).exists());
    // A step naming a feature layer runs even when a raster is selected.
    s.run("task.new", &json!({"name": "Layered", "steps": [{"title": "Zoom", "command": "layer.zoomTo", "params": {"layer": "Lakes"}}]}))
        .unwrap();
    s.run("task.run", &json!({"task": "Layered"})).unwrap();
    // 3D export: polygons extruded by a field.
    s.run("share.export3d", &json!({"layer": "Countries", "path": path("countries.obj"), "heightField": "pop_est", "zScale": 0.00001}))
        .unwrap();
    let obj = std::fs::read_to_string(path("countries.obj")).unwrap();
    assert!(obj.lines().filter(|l| l.starts_with("v ")).count() > 1000 && obj.contains("\nf "));
    // Caps are triangles, and every face refers to a written vertex.
    let verts = obj.lines().filter(|l| l.starts_with("v ")).count();
    assert!(obj.lines().filter(|l| l.starts_with("f ")).all(|l| {
        let ids: Vec<usize> = l[2..].split_whitespace().map(|x| x.parse().unwrap()).collect();
        (3..=4).contains(&ids.len()) && ids.iter().all(|i| (1..=verts).contains(i))
    }));
    let (name, bytes) = rustgis_engine::cmd::items::item_bytes(&mut s, "obj", &json!({"layer": "Cities"})).unwrap();
    assert!(name.ends_with(".obj") && !bytes.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_coded_domain_refuses_codes_it_would_leave_out() {
    let mut s = world();
    s.run("layer.template", &json!({"template": "routes", "name": "Roads"})).unwrap();
    let domains = |s: &Session| s.map().layer_by_name("Roads").unwrap().design.domains.clone();
    let many: Vec<Value> = (0..10_001).map(|i| json!([format!("c{i}"), "C"])).collect();
    let err = s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": many})).unwrap_err();
    assert!(err.contains("at most 10000"), "{err}");
    let err = s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [["paved", "Paved"], "gravel"]})).unwrap_err();
    assert_eq!(err, "coded is a list of [code, description] pairs");
    let err = s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [["paved", "Paved", "extra"]]})).unwrap_err();
    assert_eq!(err, "coded is a list of [code, description] pairs");
    let err = s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [["paved", 5]]})).unwrap_err();
    assert_eq!(err, "coded: a description is text");
    let err =
        s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [[null, "None"], ["paved", "Paved"]]})).unwrap_err();
    assert_eq!(err, "coded: a code for 'surface' can't be empty or null");
    let err =
        s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [["", "None"], ["paved", "Paved"]]})).unwrap_err();
    assert_eq!(err, "coded: a code for 'surface' can't be empty or null");
    assert!(domains(&s).is_empty(), "a refused domain isn't set");
    s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [["paved", "Paved"], ["gravel", "Gravel"]]})).unwrap();
    match domains(&s).first().map(|d| &d.kind) {
        Some(rustgis_map::design::DomainKind::Coded(pairs)) => assert_eq!(pairs.len(), 2),
        other => panic!("{other:?}"),
    }
}

#[test]
fn contingent_values_refuse_more_combinations_than_they_hold() {
    let mut s = world();
    s.run("layer.template", &json!({"template": "routes", "name": "Roads"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Roads", "name": "kind", "type": "long"})).unwrap();
    let combos: Vec<Value> = (0..100_001).map(|i| json!([i, "paved"])).collect();
    let p = json!({"layer": "Roads", "name": "Big", "fields": ["kind", "surface"], "combos": combos});
    let err = s.run("data.contingentValues", &p).unwrap_err();
    assert!(err.starts_with("contingent values hold at most 100000 combinations, not 100001; "), "{err}");
    assert!(err.contains("data.attributeRule"), "{err}");
    assert!(s.map().layer_by_name("Roads").unwrap().design.contingent.is_empty(), "nothing is kept, not the first 100000");
    // At the limit, every combination is kept.
    let combos: Vec<Value> = (0..100_000).map(|i| json!([i, "paved"])).collect();
    s.run("data.contingentValues", &json!({"layer": "Roads", "name": "Big", "fields": ["kind", "surface"], "combos": combos})).unwrap();
    assert_eq!(s.map().layer_by_name("Roads").unwrap().design.contingent[0].combos.len(), 100_000);
}

#[test]
fn data_design_rules_hold_on_every_edit() {
    let mut s = world();
    s.run("layer.template", &json!({"template": "routes", "name": "Roads"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Roads", "name": "kind", "type": "long"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Roads", "name": "lanes", "type": "long"})).unwrap();
    // Domains.
    s.run("data.domain", &json!({"layer": "Roads", "field": "surface", "coded": [["paved", "Paved"], ["gravel", "Gravel"]]})).unwrap();
    s.run("data.domain", &json!({"layer": "Roads", "field": "lanes", "min": 1, "max": 8})).unwrap();
    assert!(s.run("data.domain", &json!({"layer": "Roads", "field": "name", "min": 1, "max": 2})).is_err(), "text takes coded values");
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [1, 1]]});
    s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"surface": "paved", "lanes": 2}})).unwrap();
    assert!(s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"surface": "ice"}})).is_err());
    assert!(s.run("edit.setValue", &json!({"layer": "Roads", "row": 0, "field": "lanes", "value": 12})).is_err());
    assert_eq!(s.map().layer_by_name("Roads").unwrap().dataset.features.len(), 1, "the failed edits were undone");
    // Subtypes fill defaults on new features.
    s.run("data.subtypes", &json!({"layer": "Roads", "field": "kind", "subtypes": [{"code": 1, "name": "Highway", "defaults": {"lanes": 4}}, {"code": 2, "name": "Street", "defaults": {"lanes": 1}}]})).unwrap();
    assert!(s.run("data.subtypes", &json!({"layer": "Roads", "field": "name", "subtypes": [{"code": 1, "name": "x"}]})).is_err());
    let r = s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"kind": 1}})).unwrap();
    let row = r["row"].as_u64().unwrap() as usize;
    let lanes = |s: &Session, row: usize| {
        let l = s.map().layer_by_name("Roads").unwrap();
        l.dataset.value(row, l.dataset.field_index("lanes").unwrap()).to_value()
    };
    assert_eq!(lanes(&s, row).as_f64(), Some(4.0));
    // Attribute rules: a calculation and a constraint.
    s.run(
        "data.attributeRule",
        &json!({"layer": "Roads", "name": "Length", "kind": "calculation", "field": "length_km", "expression": "lanes * 10"}),
    )
    .unwrap();
    s.run(
        "data.attributeRule",
        &json!({"layer": "Roads", "name": "Named highways", "kind": "constraint", "expression": "kind <> 1 OR name IS NOT NULL"}),
    )
    .unwrap();
    assert!(
        s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"kind": 1}})).is_err(),
        "highways need names"
    );
    let r = s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"kind": 1, "name": "A1"}})).unwrap();
    let row = r["row"].as_u64().unwrap() as usize;
    let l = s.map().layer_by_name("Roads").unwrap();
    assert_eq!(l.dataset.value(row, l.dataset.field_index("length_km").unwrap()).as_f64(), Some(40.0));
    assert!(s.run("data.attributeRule", &json!({"layer": "Roads", "name": "Bad", "kind": "constraint", "expression": "(("})).is_err());
    s.run("data.attributeRule", &json!({"layer": "Roads", "name": "Named highways", "remove": true})).unwrap();
    // Deleting a field a rule uses drops the rule, so editing isn't blocked.
    s.run("edit.addField", &json!({"layer": "Roads", "name": "temp", "type": "double"})).unwrap();
    s.run("data.attributeRule", &json!({"layer": "Roads", "name": "Temp", "kind": "constraint", "expression": "temp IS NULL OR temp > 0"}))
        .unwrap();
    let r = s.run("edit.deleteField", &json!({"layer": "Roads", "field": "temp"})).unwrap();
    assert_eq!(r["rulesRemoved"], 1);
    s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"kind": 2}})).unwrap();
    // Contingent values.
    s.run("data.contingentValues", &json!({"layer": "Roads", "name": "Surface by kind", "fields": ["kind", "surface"], "combos": [[1, "paved"], [2, "paved"], [2, "gravel"]]})).unwrap();
    assert!(
        s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"kind": 1, "surface": "gravel"}})).is_err()
    );
    s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "attributes": {"kind": 2, "surface": "gravel"}})).unwrap();
    // Templates.
    s.run("edit.template", &json!({"layer": "Roads", "name": "Gravel street", "defaults": {"kind": 2, "surface": "gravel"}})).unwrap();
    let r = s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "template": "Gravel street"})).unwrap();
    assert_eq!(lanes(&s, r["row"].as_u64().unwrap() as usize).as_f64(), Some(1.0), "template, then subtype defaults");
    // Archive and restore.
    s.run("data.archive", &json!({"layer": "Roads"})).unwrap();
    let t0 = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs_f64() - 0.001;
    let n = s.map().layer_by_name("Roads").unwrap().dataset.features.len();
    s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line, "template": "Gravel street"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "Roads", "row": 0, "field": "name", "value": "Main"})).unwrap();
    let h = s.run("data.archiveHistory", &json!({"layer": "Roads"})).unwrap();
    assert_eq!(h["edits"], 2);
    s.run("data.archiveRestore", &json!({"layer": "Roads", "time": t0})).unwrap();
    let l = s.map().layer_by_name("Roads").unwrap();
    assert_eq!(l.dataset.features.len(), n);
    assert!(l.dataset.value(0, l.dataset.field_index("name").unwrap()).is_null());
    // Edit status, and turning editing off.
    let st = s.run("edit.status", &Value::Null).unwrap();
    assert!(st["layers"].as_array().unwrap().iter().any(|l| l["layer"] == "Roads" && l["added"].as_u64().unwrap() >= 5));
    s.run("edit.enable", &json!({"on": false})).unwrap();
    assert!(s.run("edit.addFeature", &json!({"layer": "Roads", "geometry": line})).is_err());
    s.run("edit.enable", &json!({"on": true})).unwrap();
}

#[test]
fn split_refuses_a_line_with_a_latitude_past_the_poles() {
    let mut s = world();
    s.run("layer.template", &json!({"template": "lines", "name": "Paths"})).unwrap();
    let add = |s: &mut Session, coords: Value| {
        s.run("edit.addFeature", &json!({"layer": "Paths", "geometry": {"type": "LineString", "coordinates": coords}})).unwrap()
    };
    add(&mut s, json!([[0, 88], [5, 88]]));
    let bad = add(&mut s, json!([[0, 88], [0, 95], [10, 88]]))["row"].as_u64().unwrap() as usize;
    let before = s.map().layer_by_name("Paths").unwrap().dataset.features.clone();
    // Both lines are selected: the one past the pole is refused, and neither is split.
    s.run("select.rows", &json!({"layer": "Paths", "rows": [0, bad]})).unwrap();
    assert!(s.run("edit.split", &json!({"lon": 2, "lat": 88})).is_err());
    assert_eq!(s.map().layer_by_name("Paths").unwrap().dataset.features, before);
    // Without it, the same split works.
    s.run("select.rows", &json!({"layer": "Paths", "rows": [0]})).unwrap();
    s.run("edit.split", &json!({"lon": 2, "lat": 88})).unwrap();
    assert_eq!(s.map().layer_by_name("Paths").unwrap().dataset.features.len(), before.len() + 1);
}

/// A saved project's block is read back (the schema fixture `terrain_block.rgis`), its walls left
/// to the default, and one whose walls a polygon layer colours (`terrain_block_walls.rgis`).
#[test]
fn terrain_block_is_read_back_from_a_saved_project() {
    let saved = Project::from_json(include_str!("../../../../schema/fixtures/terrain_block.rgis")).unwrap();
    let block = saved.maps[0].view.terrain.as_ref().and_then(|t| t.block.clone());
    assert_eq!(
        block,
        Some(rustgis_map::view::TerrainBlock {
            extent: Some([-500_000.0, 1_500_000.0, 500_000.0, 2_500_000.0]),
            depth: Some(150.0),
            walls: rustgis_map::view::BLOCK_WALLS,
            walls_layer: None,
            walls_top: None,
            water: None,
            shape: rustgis_map::view::BlockShape::Box,
        })
    );
    // Its walls coloured by a polygon layer (`terrain_block_walls.rgis`), the layer kept by name.
    let saved = Project::from_json(include_str!("../../../../schema/fixtures/terrain_block_walls.rgis")).unwrap();
    let block = saved.maps[0].view.terrain.as_ref().and_then(|t| t.block.clone()).unwrap();
    assert_eq!((block.walls, block.walls_layer.as_deref()), (rustgis_map::Rgba::rgb(128, 96, 64), Some("geologia")));
    // A round one (#2318, `terrain_block_circle.rgis`), which names what it requires, and saves so.
    let saved = Project::from_json(include_str!("../../../../schema/fixtures/terrain_block_circle.rgis")).unwrap();
    let block = saved.maps[0].view.terrain.as_ref().and_then(|t| t.block.clone()).unwrap();
    assert_eq!(block.shape, rustgis_map::view::BlockShape::Circle { radius: Some(250_000.0) });
    assert_eq!(serde_json::to_value(&saved).unwrap()["requires"], json!(["terrain-block", "terrain-block-shape"]));
    // With the water in its walls (#2317, `terrain_block_water_v2.rgis`), which it requires.
    let saved = Project::from_json(include_str!("../../../../schema/fixtures/terrain_block_water_v2.rgis")).unwrap();
    let block = saved.maps[0].view.terrain.as_ref().and_then(|t| t.block.clone()).unwrap();
    assert_eq!(block.water, Some(rustgis_map::view::BlockWater { depth: Some(8.0), field: Some("prof".into()), bed: None }));
    let again = serde_json::to_value(&saved).unwrap();
    assert_eq!(again["requires"], json!(["terrain-block", "terrain-water", "terrain-block-water"]));
    // One cut to polygons (`terrain_block_polygon.rgis`), its layer and query kept by name.
    let saved = Project::from_json(include_str!("../../../../schema/fixtures/terrain_block_polygon.rgis")).unwrap();
    let block = saved.maps[0].view.terrain.as_ref().and_then(|t| t.block.clone()).unwrap();
    let shape = rustgis_map::view::BlockShape::Polygon { layer: "bacia".into(), filter: Some("nome = 'Rio Doce'".into()) };
    assert_eq!(block.shape, shape);
    assert_eq!(serde_json::to_value(&saved).unwrap()["requires"], json!(["terrain-block", "terrain-block-shape", "terrain-block-polygon"]));
}

/// #2605: `map.terrain`'s help names every key the block's parts and the water take, each in its
/// own part of the text, as the parser lists them when it refuses one it doesn't know (the walls'
/// object form of #2173 was missing); so do the errors for a block or water that isn't an object.
#[test]
fn terrain_help_names_every_block_key() {
    let mut s = new_session(Project::default());
    let help = s.registry.get("map.terrain").map(|c| c.params).unwrap();
    // The text between `from` and the next `to` after it.
    let part = |from: &str, to: &str| {
        let at = help.find(from).unwrap_or_else(|| panic!("no {from} in {help}"));
        let rest = &help[at..];
        rest[..rest.find(to).unwrap_or_else(|| panic!("no {to} after {from}"))].to_string()
    };
    // The keys an error lists at its end, "(a, b, c)".
    let listed = |e: &str| -> Vec<String> {
        let keys = e.rsplit_once('(').and_then(|(_, k)| k.strip_suffix(')')).unwrap_or_else(|| panic!("{e}"));
        keys.split(", ").map(str::to_string).collect()
    };
    for (params, from, to) in [
        (json!({"block": {"bogus": 1}}), r#""block"?:"#, ", or false to take it off"),
        (json!({"block": {"walls": {"bogus": 1}}}), r#""walls"?:"#, r#", "shape"?:"#),
        (json!({"block": {"walls": {"top": {"bogus": 1}}}}), r#""top"?:"#, ", or false}"),
        (json!({"block": {"shape": {"bogus": 1}}}), r#""shape"?:"#, r#", "radius"?:"#),
        (json!({"block": {"water": {"bogus": 1}}}), r#""water"?: the terrain's water"#, ", or false}"),
        (json!({"water": {"bogus": 1}}), r#""water"?: water bodies"#, ", or false to take it off"),
    ] {
        let e = s.run("map.terrain", &params).unwrap_err();
        let text = part(from, to);
        for k in listed(&e) {
            assert!(text.contains(&format!("\"{k}\"")), "{params}: the help's {from} part doesn't name \"{k}\": {text}");
        }
    }
    for (what, wrong) in [("block", json!({"block": {"bogus": 1}})), ("water", json!({"water": {"bogus": 1}}))] {
        let keys = listed(&s.run("map.terrain", &wrong).unwrap_err());
        let e = s.run("map.terrain", &json!({what: 3})).unwrap_err();
        assert_eq!(listed(e.split_once(", or false").map_or(e.as_str(), |(head, _)| head)), keys, "{e}");
    }
}

/// A viewshed whose rays cross ground with no data says how many cells it saw across it, taken as
/// hiding nothing, and, with bilinear heights, how many it saw with the nearest cell's height
/// beside it; one with data everywhere says neither (see
/// `analysis_workflows_models_scripts_and_raster_functions`).
#[test]
fn a_viewshed_says_what_ground_with_no_data_it_saw_across() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = world();
    // Flat ground with a column of no-data cells five cells east of the observer, and the same
    // with a high wall ten cells farther, hiding what lies beyond it.
    let gt = GeoTransform { origin_x: 10.0, origin_y: 45.04, pixel_width: 0.001, pixel_height: -0.001 };
    let mut dems = vec![];
    for (name, wall) in [("holes", 200.0), ("walled", 400.0)] {
        let z: Vec<f32> = (0..1600)
            .map(|i| match i % 40 {
                15 => -9999.0,
                25 => wall,
                _ => 200.0,
            })
            .collect();
        let r = Raster::new(name, 40, 40, vec![z], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
        s.run("layer.addDataBytes", &json!({"fileName": format!("{name}.tif"), "data": data})).unwrap();
        dems.push(s.map().layers.iter().rev().find(|l| l.is_raster() && l.name.starts_with(name)).unwrap().name.clone());
    }
    let run = |s: &mut Session, dem: &str, heights: &str| {
        s.run("analysis.viewshed", &json!({"layer": dem, "lon": 10.0105, "lat": 45.0205, "height": 2, "heights": heights})).unwrap()
    };
    for heights in ["nearest", "bilinear"] {
        // Only cells seen are counted: those the wall hides would stay hidden whatever the
        // missing ground is.
        let walled = run(&mut s, &dems[1], heights);
        let walled_across = walled["acrossNoData"].as_u64().unwrap();
        let mark = s.notice_mark();
        let v = run(&mut s, &dems[0], heights);
        let across = v["acrossNoData"].as_u64().unwrap();
        assert!(across > 100 && across <= v["visibleCells"].as_u64().unwrap(), "{heights}: {v}");
        assert!(walled_across > 0 && walled_across + 100 < across, "{heights}: {walled_across} of {across}");
        let said: Vec<&str> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
        assert!(
            said.iter().any(|t| t.contains(&format!("{across} cell(s) of the viewshed were seen across ground with no data"))),
            "{heights}: {said:?}"
        );
        let nearest = v["readNearest"].as_u64().unwrap();
        if heights == "nearest" {
            assert_eq!(nearest, 0);
        } else {
            assert!(nearest > 100, "{v}");
            assert!(
                said.iter().any(|t| t.contains(&format!("{nearest} cell(s) were worked out with the nearest cell's height"))),
                "{said:?}"
            );
        }
    }
}

/// A viewshed's radius: one past the raster's diagonal works out the same cells as none; text or
/// 0 is refused, naming it; on a raster round the Earth whose edge the radius reaches, the rays
/// not crossing its east–west edge are said: the ground across left out when the radius doesn't
/// reach the far edge's column, worked out the long way round when it does in every row it
/// reaches the near one, and partly when only near the observer's row; nothing said when the way
/// across the edge is no shorter than through the raster.
#[test]
fn a_viewshed_says_what_it_did_with_its_radius_and_the_seam() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = world();
    // Flat ground round the Earth, 2° a cell.
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 2.0, pixel_height: -2.0 };
    let r = Raster::new("globe", 180, 90, vec![vec![0.0; 180 * 90]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "globe.tif", "data": data})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let said = |s: &mut Session, p: Value| {
        let mark = s.notice_mark();
        s.run("analysis.viewshed", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let seam = "rays don't cross its east–west edge";
    // By the edge with no radius (the whole raster): the seam is said.
    let notes = said(&mut s, json!({"layer": dem, "lon": -179.0, "lat": 0.0}));
    assert!(notes.iter().any(|n| n.contains(seam) && n.ends_with("worked out the long way round")), "{notes:?}");
    // By the edge with a radius past the edge line but short of the cell across it (2° is about
    // 222 km there): nothing across it is within the radius, so nothing said.
    let notes = said(&mut s, json!({"layer": dem, "lon": -179.0, "lat": 0.0, "radius": 150_000}));
    assert!(notes.is_empty(), "{notes:?}");
    // Mid-way with a radius not reaching an edge: nothing said.
    let notes = said(&mut s, json!({"layer": dem, "lon": 0.0, "lat": 0.0, "radius": 50_000}));
    assert!(notes.is_empty(), "{notes:?}");
    // Given a radius reaching the near edge but not the far one, the ground across is left out.
    let notes = said(&mut s, json!({"layer": dem, "lon": -177.0, "lat": 0.0, "radius": 600_000}));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains(seam) && notes[0].ends_with("left out of the viewshed"), "{notes:?}");
    // A radius past the raster's diagonal works out the same cells as none, with nothing to say
    // about the radius.
    let visible = |s: &mut Session, p: Value| s.run("analysis.viewshed", &p).unwrap_or_else(|e| panic!("{p}: {e}"))["visibleCells"].clone();
    let (none, huge) = (json!({"layer": dem, "lon": 0.0, "lat": 0.0}), json!({"layer": dem, "lon": 0.0, "lat": 0.0, "radius": 1e12}));
    assert_eq!(visible(&mut s, none.clone()), visible(&mut s, huge.clone()));
    assert_eq!(said(&mut s, none), said(&mut s, huge));
    // A geographic coordinate system other than WGS 84, and a cell size stored rounded
    // (180 × 1.99999° = 359.9998°): still round the Earth.
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 1.99999, pixel_height: -2.0 };
    let r = Raster::new("nad83", 180, 90, vec![vec![0.0; 180 * 90]], gt, Crs::Epsg(4269), None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "nad83.tif", "data": data})).unwrap();
    let nad83 = s.map().layers.iter().find(|l| l.name.starts_with("nad83")).unwrap().name.clone();
    let notes = said(&mut s, json!({"layer": nad83, "lon": -179.0, "lat": 0.0}));
    assert!(notes.iter().any(|n| n.contains(seam)), "{notes:?}");
    // Stored from 0° to 360°, with its edge at 0°: the same.
    let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 2.0, pixel_height: -2.0 };
    let r = Raster::new("east", 180, 90, vec![vec![0.0; 180 * 90]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "east.tif", "data": data})).unwrap();
    let east = s.map().layers.iter().find(|l| l.name.starts_with("east")).unwrap().name.clone();
    let notes = said(&mut s, json!({"layer": east, "lon": 1.0, "lat": 0.0, "radius": 300_000}));
    assert!(notes.iter().any(|n| n.contains(seam) && n.ends_with("left out of the viewshed")), "{notes:?}");
    // Near the pole, with cells of 90° (100 km each, as `cell_size_m` measures them there): a
    // 350 km radius reaches the far column, so the ground across the edge is worked out through
    // the raster.
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 90.0, pixel_height: -1.0 };
    let r = Raster::new("cap", 4, 1, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "cap.tif", "data": data})).unwrap();
    let cap = s.map().layers.iter().find(|l| l.name.starts_with("cap")).unwrap().name.clone();
    let notes = said(&mut s, json!({"layer": cap, "lon": -170.0, "lat": 89.5, "radius": 350_000}));
    assert!(notes.iter().any(|n| n.contains(seam) && n.ends_with("worked out the long way round")), "{notes:?}");
    // A radius between 2 and 3 cells: its window takes in the far column,
    // but the far column's centre lies outside the radius, so the ground across is left out.
    let (cx, _) = s.map().layer_by_name(&cap).and_then(|l| l.raster.as_ref()?.data.as_ref().map(|r| r.cell_size_m())).unwrap();
    let notes = said(&mut s, json!({"layer": cap, "lon": -170.0, "lat": 89.5, "radius": 2.5 * cx}));
    assert!(notes.iter().any(|n| n.contains(seam) && n.ends_with("left out of the viewshed")), "{notes:?}");
    // Three rows of 0.1° there: a radius of three cells reaches the far column on the observer's
    // row only, so the ground across is worked out there and left out in the rows beside it;
    // three cells and three rows reach it in every row.
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 90.0, pixel_height: -0.1 };
    let r = Raster::new("rows", 4, 3, vec![vec![0.0; 12]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "rows.tif", "data": data})).unwrap();
    let rows = s.map().layers.iter().find(|l| l.name.starts_with("rows")).unwrap().name.clone();
    let (cx, cy) = s.map().layer_by_name(&rows).and_then(|l| l.raster.as_ref()?.data.as_ref().map(|r| r.cell_size_m())).unwrap();
    let notes = said(&mut s, json!({"layer": rows, "lon": -170.0, "lat": 89.95, "radius": 3.0 * cx + 1.0}));
    assert!(notes.iter().any(|n| n.contains(seam) && n.ends_with("near the observer's row and left out farther from it")), "{notes:?}");
    let notes = said(&mut s, json!({"layer": rows, "lon": -170.0, "lat": 89.95, "radius": (3.0 * cx).hypot(2.0 * cy) + 1.0}));
    assert!(notes.iter().any(|n| n.contains(seam) && n.ends_with("worked out the long way round")), "{notes:?}");
    // From the second column, the far column is the one across the edge, two cells away either
    // way: nothing is shorter across the edge, so nothing is said.
    let notes = said(&mut s, json!({"layer": rows, "lon": -45.0, "lat": 89.95, "radius": 2.0 * cx + 1.0}));
    assert!(notes.is_empty(), "{notes:?}");
    // Nor from the middle of an odd number of columns (2 of 5), each edge two cells away.
    let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 72.0, pixel_height: -0.1 };
    let r = Raster::new("odd", 5, 3, vec![vec![0.0; 15]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&r, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "odd.tif", "data": data})).unwrap();
    let odd = s.map().layers.iter().find(|l| l.name.starts_with("odd")).unwrap().name.clone();
    for p in [json!({"layer": odd, "lon": 0.0, "lat": 89.95}), json!({"layer": odd, "lon": 0.0, "lat": 89.95, "radius": 2.5 * cx})] {
        let notes = said(&mut s, p);
        assert!(notes.is_empty(), "{notes:?}");
    }
    for bad in [json!("500km"), json!(0), json!(-5), json!(true)] {
        let e = s.run("analysis.viewshed", &json!({"layer": dem, "lon": 0.0, "lat": 0.0, "radius": bad})).unwrap_err();
        assert_eq!(e, format!("radius must be a number of metres above 0, not {bad}"));
    }
}

/// An older RustGIS doesn't know the MGRS graticule (#1042 piece 8): a project showing it names
/// it among what it requires, so that reader refuses the project by name; other types need nothing.
#[test]
fn an_mgrs_graticule_is_required_by_name_in_the_saved_project() {
    let mut s = world();
    s.run("map.graticule", &json!({"on": true, "type": "utm"})).unwrap();
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
    s.run("map.graticule", &json!({"on": true, "type": "mgrs"})).unwrap();
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["graticule-mgrs"]));
    s.run("map.graticule", &json!({"type": "degrees"})).unwrap();
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
}

/// A saved task or script that sets whether the graticule is on top, or its color, names that among
/// what the project requires, so an older RustGIS refuses it rather than running it without the
/// key (and toggling the grid instead); one that sets neither names nothing.
#[test]
fn saved_graticule_settings_are_required_by_name() {
    let s = world();
    let with_task = |params: Value| {
        let mut project = s.project.clone();
        project.tasks = vec![
            serde_json::from_value(json!({"name": "Grid", "steps": [{"title": "Grid", "command": "map.graticule", "params": params}]}))
                .unwrap(),
        ];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(with_task(json!({"onTop": true})), Some(json!(["graticule-on-top"])));
    assert_eq!(with_task(json!({"color": "#ff000080"})), Some(json!(["graticule-color"])));
    assert_eq!(with_task(json!({"onTop": true, "color": "#000000"})), Some(json!(["graticule-on-top", "graticule-color"])));
    // Any value, null included: an older reader would toggle the grid where this one keeps it, even
    // for the defaults, and `onTop` reads "true" and 1 as true.
    for on_top in [json!(null), json!(false), json!("true"), json!(1)] {
        assert_eq!(with_task(json!({"onTop": on_top})), Some(json!(["graticule-on-top"])), "{on_top}");
    }
    for color in [json!(null), json!(""), json!(" ")] {
        assert_eq!(with_task(json!({"color": color})), Some(json!(["graticule-color"])), "{color}");
    }
    for nothing in [json!({"type": "utm"}), json!({"on": false})] {
        assert_eq!(with_task(nothing.clone()), None, "{nothing}");
    }
    // In a script, too.
    let mut project = s.project.clone();
    project.tasks = vec![
        serde_json::from_value(
            json!({"name": "Script", "steps": [{"title": "Run", "command": "script.run", "params": {"script": "map.graticule {\"onTop\": true}"}}]}),
        )
        .unwrap(),
    ];
    assert_eq!(serde_json::to_value(&project).unwrap()["requires"], json!(["graticule-on-top"]));
}

/// A saved command that switches the graticule to MGRS names the MGRS grid among what the project
/// requires, its type read as the command reads it; other types don't.
#[test]
fn saved_commands_switching_to_mgrs_require_it() {
    let s = world();
    let with_step = |command: &str, params: Value| {
        let mut project = s.project.clone();
        project.tasks = vec![
            serde_json::from_value(json!({"name": "Grid", "steps": [{"title": "Grid", "command": command, "params": params}]})).unwrap(),
        ];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    for mgrs in ["mgrs", " MGRS ", "Mgrs"] {
        assert_eq!(with_step("map.graticule", json!({"type": mgrs})), Some(json!(["graticule-mgrs"])), "{mgrs}");
    }
    for other in [json!("utm"), json!("degrees"), json!("measured"), json!("ups"), json!(null), json!(1)] {
        assert_eq!(with_step("map.graticule", json!({"type": other})), None, "{other}");
    }
    let script = |line: &str| with_step("script.run", json!({"script": line}));
    assert_eq!(script("map.graticule {\"type\": \"mgrs\"}"), Some(json!(["graticule-mgrs"])));
    assert_eq!(script("map.graticule {\"type\": \"utm\"}"), None);
}

/// The graticule's lines over the layers, and their color (#1042): set without showing or hiding
/// it, reset to the basemap's with null or "", refused (naming the value) when not a true/false or
/// a #RRGGBB/#RRGGBBAA color with nothing changed; a project names each among what it requires
/// only when a map uses it, and keeps them.
#[test]
fn the_graticule_goes_on_top_in_a_color_of_its_own() {
    let mut s = world();
    let on = s.map().graticule;
    let r = s.run("map.graticule", &json!({"onTop": true, "color": "#ff000080"})).unwrap();
    assert_eq!((r["on"].clone(), r["onTop"].clone(), r["color"].clone()), (json!(on), json!(true), json!("#FF000080")));
    assert_eq!(s.map().graticule_color, Some(rustgis_map::Rgba::new(255, 0, 0, 128)));
    let r = s.run("map.graticule", &json!({"color": "#00FF00"})).unwrap();
    assert_eq!((r["on"].clone(), r["onTop"].clone(), r["color"].clone()), (json!(on), json!(true), json!("#00FF00")));
    for (p, e) in [
        (json!({"onTop": "maybe"}), "onTop must be true or false, not \"maybe\""),
        (json!({"onTop": [1]}), "onTop must be true or false, not [1]"),
        (json!({"color": "red"}), "color must be #RRGGBB or #RRGGBBAA (\"\" or null for the basemap's), not \"red\""),
        (json!({"color": "#12345"}), "color must be #RRGGBB or #RRGGBBAA"),
        (json!({"color": 255}), "color must be #RRGGBB or #RRGGBBAA (\"\" or null for the basemap's), not 255"),
    ] {
        let got = s.run("map.graticule", &p).unwrap_err();
        assert!(got.starts_with(e), "{p}: {got}");
    }
    // Unchanged by the refusals.
    assert!(s.map().graticule_on_top);
    assert_eq!(s.map().graticule_color, Some(rustgis_map::Rgba::rgb(0, 255, 0)));
    assert_eq!(s.map().graticule_rgba(), rustgis_map::Rgba::rgb(0, 255, 0));
    // Saved, required by name, and back.
    let v = serde_json::to_value(&s.project).unwrap();
    assert_eq!(v["requires"], json!(["graticule-on-top", "graticule-color"]));
    let back = rustgis_engine::Project::from_json(&v.to_string()).unwrap();
    assert!(back.map().graticule_on_top);
    assert_eq!(back.map().graticule_color, Some(rustgis_map::Rgba::rgb(0, 255, 0)));
    // Reset: under the layers, in the basemap's color; neither saved nor required.
    let r = s.run("map.graticule", &json!({"onTop": false, "color": null})).unwrap();
    assert_eq!((r["onTop"].clone(), r["color"].clone()), (json!(false), json!(null)));
    s.run("map.graticule", &json!({"color": "#123456"})).unwrap();
    s.run("map.graticule", &json!({"color": " "})).unwrap();
    // `onTop: null` puts the default back too, without showing or hiding the grid.
    s.run("map.graticule", &json!({"onTop": true})).unwrap();
    let r = s.run("map.graticule", &json!({"onTop": null})).unwrap();
    assert_eq!((r["on"].clone(), r["onTop"].clone()), (json!(on), json!(false)));
    assert_eq!(s.map().graticule_color, None);
    assert_eq!(s.map().graticule_rgba(), s.map().palette().3);
    assert_eq!(s.map().graticule, on);
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(!text.contains("graticule_on_top") && !text.contains("graticule_color") && !text.contains("\"requires\""), "{text}");
    // An older reader that knows neither refuses such a project by name.
    let mut v = v;
    v["requires"] = json!(["graticule-on-top", "graticule-color", "graticule-later"]);
    let e = rustgis_engine::Project::from_json(&v.to_string()).unwrap_err();
    assert!(e.contains("graticule-later"), "{e}");
}

/// A suitability whose criteria score cells past the range of 32-bit floats says so once for the
/// run, with the total and each criterion that lost cells; criteria that fit say nothing of it.
#[test]
fn suitability_says_cells_past_the_range_of_32_bit_floats_once() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
    for name in ["a", "b"] {
        let r = Raster::new(name, 3, 1, vec![vec![1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes))
            .unwrap();
    }
    for (score, want) in [(1e40, Some("a, b: 6 cells past the range of 32-bit floats")), (5.0, None)] {
        let ranges = json!([[0, 10, score]]);
        let p = json!({"criteria": [{"layer": "a", "ranges": ranges, "weight": 1}, {"layer": "b", "ranges": ranges, "weight": 1}]});
        let mark = s.notice_mark();
        s.run("analysis.suitability", &p).unwrap();
        let past: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("32-bit floats")).map(|n| n.text.clone()).collect();
        match want {
            Some(start) => assert!(past.len() == 1 && past[0].starts_with(start), "{past:?}"),
            None => assert!(past.is_empty(), "{past:?}"),
        }
    }
}

/// Ranges whose ends are equal or reversed still match nothing; Raster Functions, a chain and a
/// suitability say which, and a result with no values, once per kind, also after a background run.
#[test]
fn remap_reports_empty_ranges_and_no_valid_cells() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
    let r = Raster::new("classes", 3, 1, vec![vec![20.0, 21.0, 22.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "classes", rustgis_map::RasterLayer::from_bytes(r, "classes.tif", bytes)).unwrap();
    for background in [false, true] {
        if background && cfg!(target_arch = "wasm32") {
            continue;
        }
        for command in ["raster.function", "raster.functionChain", "analysis.suitability"] {
            for (ranges, keep, expected, notices) in [
                (json!([[21, 21, 1], [23, 22, 2]]), false, vec![None, None, None], 2),
                (json!([[21, 21, 1]]), true, vec![Some(20.0), Some(21.0), Some(22.0)], 1),
                (json!([[21, 22, 1]]), false, vec![None, Some(1.0), None], 0),
                (json!([[30, 31, 1]]), false, vec![None, None, None], 1),
            ] {
                // Suitability always discards unmatched cells; it has no keep parameter.
                if keep && command == "analysis.suitability" {
                    continue;
                }
                let step = json!({"function": "remap", "ranges": ranges, "keep": keep});
                let mut p = match command {
                    "raster.functionChain" => json!({"layer": "classes", "steps": [step]}),
                    "analysis.suitability" => json!({"criteria": [{"layer": "classes", "ranges": ranges, "weight": 1}]}),
                    _ => {
                        let mut p = step;
                        p["layer"] = json!("classes");
                        p
                    }
                };
                let mark = s.notice_mark();
                #[cfg(not(target_arch = "wasm32"))]
                if background {
                    use rustgis_engine::cmd::workflows::{raster_land, raster_start};
                    let run = raster_start(&mut s, command, &p).unwrap();
                    let id = run.id;
                    let made = std::thread::spawn(move || run.run(&rustgis_analysis::control::Control::new())).join().unwrap().unwrap();
                    assert_eq!(raster_land(&mut s, id, made), Ok(true));
                    assert!(s.notices_since(mark).is_empty(), "delivered only when the result is added");
                    p["ran"] = json!(id);
                }
                let result = s.run(command, &p).unwrap();
                let layer = s.map().layer(result["layer"].as_u64().unwrap() as u32).unwrap();
                let r = layer.raster.as_ref().unwrap().data.as_ref().unwrap();
                let got: Vec<_> = r.bands[0].data.iter().map(|v| r.is_valid(*v).then_some(*v)).collect();
                assert_eq!(got, expected, "{command}, background={background}, {ranges}");
                let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect();
                assert_eq!(said.len(), notices, "{command}: {said:?}");
                if ranges[0][0] == ranges[0][1] {
                    assert!(said[0].contains("up to, but not including, its high end, so [21, 22] picks 21"), "{said:?}");
                    if ranges.as_array().unwrap().len() == 2 {
                        assert!(said[0].starts_with("2 remap ranges match nothing ([21, 21], [23, 22] in classes)"), "{said:?}");
                    } else {
                        assert!(said[0].starts_with("1 remap range matches nothing ([21, 21] in classes)"), "{said:?}");
                    }
                }
                if expected.iter().all(Option::is_none) {
                    let last = said.last().unwrap();
                    if command == "analysis.suitability" {
                        assert!(last.ends_with("no cell is scored by every criterion, so the result has no cells with values"), "{said:?}");
                    } else {
                        assert_eq!(*last, "classes: the remap left no cells with values", "{said:?}");
                    }
                }
            }
        }
    }
    // One notice of each kind however many remaps meet it: two empty steps in a chain.
    let mark = s.notice_mark();
    let chain = json!({"layer": "classes", "steps": [
        {"function": "remap", "ranges": [[20, 20, 1]], "keep": true},
        {"function": "remap", "ranges": [[21, 21, 1]], "keep": false},
    ]});
    s.run("raster.functionChain", &chain).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].starts_with("2 remap ranges match nothing ([20, 20], [21, 21] in classes)"), "{said:?}");
    // Criteria that each score some cells, but none in common, leave the overlay empty, and say so.
    let mark = s.notice_mark();
    let apart = json!({"criteria": [
        {"layer": "classes", "ranges": [[20, 21, 5]], "weight": 1},
        {"layer": "classes", "ranges": [[22, 23, 5]], "weight": 1},
    ], "name": "Apart"});
    s.run("analysis.suitability", &apart).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["Apart: no cell is scored by every criterion, so the result has no cells with values"]);
}

/// `model.new` refuses steps or a name given past their limits, rather than cutting them; from
/// the history, it says the runs it can't replay and a history longer than a model takes.
#[test]
fn model_new_refuses_or_says_what_it_leaves() {
    let mut s = world();
    let said = |s: &Session, mark: u64, what: &str| {
        s.notices_since(mark).iter().filter(|n| n.text.contains(what)).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let step = json!({"tool": "buffer", "params": {"input": "Cities", "distance": 1}});
    // Steps given: refused past 2,000, nothing added; taken at 2,000.
    let models = s.project.models.len();
    let e = s.run("model.new", &json!({"name": "Long", "steps": vec![step.clone(); 2001]})).unwrap_err();
    assert!(e.contains("steps has 2001 entries") && e.contains("at most 2000"), "{e}");
    assert_eq!(s.project.models.len(), models);
    let r = s.run("model.new", &json!({"name": "Long", "steps": vec![step.clone(); 2000]})).unwrap();
    assert_eq!(r["steps"], 2000);
    // A graph, steps or the history: one way to make a model. Two are refused, and nothing is added.
    let graph = json!({"nodes": [{"id": "i", "kind": "input", "layer": "Cities"}], "edges": []});
    let models = s.project.models.len();
    let e = s.run("model.new", &json!({"name": "Both", "graph": graph, "steps": [step.clone()]})).unwrap_err();
    assert!(e.contains("not more than one"), "{e}");
    let e = s.run("model.new", &json!({"name": "Both", "graph": graph, "fromHistory": true})).unwrap_err();
    assert!(e.contains("not more than one"), "{e}");
    let e = s.run("model.new", &json!({"name": "Both", "steps": [step.clone()], "fromHistory": true})).unwrap_err();
    assert!(e.contains("not more than one"), "{e}");
    assert_eq!(s.project.models.len(), models);
    // A name given: refused past 200 characters (é: two bytes, one character), taken at 200. The
    // same name again is told apart within the 200, and that is said.
    let at = |n: usize| "é".repeat(n);
    let e = s.run("model.new", &json!({"name": at(201), "steps": [step.clone()]})).unwrap_err();
    assert!(e.contains("201 characters") && e.contains("at most 200"), "{e}");
    assert_eq!(s.project.models.len(), models);
    assert_eq!(s.run("model.new", &json!({"name": at(200), "steps": [step.clone()]})).unwrap()["model"], at(200));
    let mark = s.notice_mark();
    let r = s.run("model.new", &json!({"name": at(200), "steps": [step.clone()]})).unwrap();
    assert_eq!(r["model"].as_str().map(|n| (n.chars().count(), n.ends_with(" 2"))), Some((200, true)), "{r}");
    assert_eq!(
        said(&s, mark, "Model Designer"),
        ["Model Designer: a model has that name already, so the name given is cut to 198 characters to fit \" 2\""]
    );
    let mark = s.notice_mark();
    s.run("model.new", &json!({"name": "Long", "steps": [step.clone()]})).unwrap();
    assert!(said(&s, mark, "Model Designer").is_empty(), "a short name only gains the suffix");
    // A cut that lands on a space keeps no space before the suffix: the name's 197 letters, then " 2".
    let spaced = format!("{} bc", "a".repeat(197));
    s.run("model.new", &json!({"name": spaced, "steps": [step.clone()]})).unwrap();
    let mark = s.notice_mark();
    let r = s.run("model.new", &json!({"name": spaced, "steps": [step.clone()]})).unwrap();
    assert_eq!(r["model"], format!("{} 2", "a".repeat(197)), "{r}");
    assert_eq!(said(&s, mark, "Model Designer").len(), 1, "the cut to 197 is said");
    // From the history: 2,006 runs, five with a tool that isn't available. The model replays the
    // first 2,000 of the 2,001 it can, in their order, and says both.
    let run = |i: usize| rustgis_engine::GpRecord {
        tool: "Buffer".into(),
        id: "buffer".into(),
        params: json!({"input": "Cities", "distance": i}),
        command: None,
        at: 0,
        ok: true,
        messages: Vec::new(),
        millis: 0,
        outputs: Vec::new(),
    };
    let mystery = |i: usize| rustgis_engine::GpRecord { tool: "Mystery".into(), id: "mystery".into(), ..run(i) };
    let history = |s: &Session, mark: u64| said(s, mark, "the history");
    s.project.gp_history = (0..2006).map(|i| if i % 400 == 7 { mystery(i) } else { run(i) }).collect();
    let mark = s.notice_mark();
    let r = s.run("model.new", &json!({"name": "Replay", "fromHistory": true})).unwrap();
    assert_eq!(r["steps"], 2000);
    let replay = s.project.models.iter().find(|m| m.name == "Replay").unwrap();
    assert_eq!(replay.steps[7].params["distance"], 8, "run 7 is left out");
    assert_eq!(
        history(&s, mark),
        [
            "Replay: 5 successful runs in the history use a tool that isn't available, so they're left out",
            "Replay: the model takes the first 2000 of the 2001 successful runs it can replay from the history",
        ]
    );
    // One it can't replay, within the limit: said in the singular, nothing cut.
    s.project.gp_history = (0..3).map(|i| if i == 1 { mystery(i) } else { run(i) }).collect();
    let mark = s.notice_mark();
    assert_eq!(s.run("model.new", &json!({"name": "Few", "fromHistory": true})).unwrap()["steps"], 2);
    assert_eq!(history(&s, mark), ["Few: 1 successful run in the history uses a tool that isn't available, so it's left out"]);
    // A null steps is none given: the history is replayed.
    assert_eq!(s.run("model.new", &json!({"name": "Few", "fromHistory": true, "steps": null})).unwrap()["steps"], 2);
    // A run left out that made a layer a later step reads: the step isn't wired to an older run's
    // output of that name, but reads the layer by its name, and that is said. Without the run left
    // out, the step is wired to the older run.
    let making = |i: usize, input: &str| rustgis_engine::GpRecord {
        params: json!({"input": input, "distance": i}),
        outputs: vec!["Made".to_string()],
        ..run(i)
    };
    s.project.gp_history =
        vec![making(0, "Cities"), rustgis_engine::GpRecord { tool: "Mystery".into(), ..making(1, "Cities") }, making(2, "Made")];
    let mark = s.notice_mark();
    s.run("model.new", &json!({"name": "Rewired", "fromHistory": true})).unwrap();
    let rewired = s.project.models.iter().find(|m| m.name == "Rewired").unwrap();
    assert_eq!(rewired.steps[1].params["input"], "Made", "not %1, the older run's output");
    assert_eq!(
        said(&s, mark, "Rewired:"),
        [
            "Rewired: 1 successful run in the history uses a tool that isn't available, so it's left out",
            "Rewired: 1 step(s) read a layer made by a run that's left out, so they read the project's layer of that name",
        ]
    );
    s.project.gp_history = vec![making(0, "Cities"), making(2, "Made")];
    let mark = s.notice_mark();
    s.run("model.new", &json!({"name": "Wired", "fromHistory": true})).unwrap();
    assert_eq!(s.project.models.iter().find(|m| m.name == "Wired").unwrap().steps[1].params["input"], "%1");
    assert!(said(&s, mark, "Wired:").is_empty());
    // A step past the 2,000 a model keeps that reads such a layer isn't counted: the model has
    // none.
    let mut long: Vec<rustgis_engine::GpRecord> = (0..2000).map(run).collect();
    long.push(rustgis_engine::GpRecord { tool: "Mystery".into(), ..making(2000, "Cities") });
    long.push(making(2001, "Made"));
    s.project.gp_history = long;
    let mark = s.notice_mark();
    assert_eq!(s.run("model.new", &json!({"name": "Late", "fromHistory": true})).unwrap()["steps"], 2000);
    assert_eq!(
        said(&s, mark, "Late:"),
        [
            "Late: 1 successful run in the history uses a tool that isn't available, so it's left out",
            "Late: the model takes the first 2000 of the 2001 successful runs it can replay from the history",
        ]
    );
    // A clean history of 2,000 runs: all replayed, nothing said.
    s.project.gp_history = (0..2000).map(run).collect();
    let mark = s.notice_mark();
    assert_eq!(s.run("model.new", &json!({"name": "Clean", "fromHistory": true})).unwrap()["steps"], 2000);
    assert!(history(&s, mark).is_empty());
}

/// A web link chart past its limits says what it leaves out, to whoever shares it and on its page
/// (#1947): links past a feature's 200, and features past the chart's 3,000. Within them,
/// nothing is said.
#[test]
fn a_link_chart_says_what_its_limits_leave_out() {
    let dir = std::env::temp_dir().join(format!("rustgis-link-chart-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = world();
    s.run("share.dataStore", &json!({"name": "out", "path": dir.to_str().unwrap()})).unwrap();
    use base64::Engine as _;
    let add = |s: &mut Session, file: &str, keys: &[String]| {
        let rows: String = keys.iter().enumerate().map(|(i, k)| format!("10,{},{k}\n", 45.0 + i as f64 * 0.0001)).collect();
        let csv = format!("lon,lat,key\n{rows}");
        s.run("layer.addDataBytes", &json!({"fileName": file, "data": base64::engine::general_purpose::STANDARD.encode(csv)})).unwrap();
    };
    let said = |s: &Session, mark: u64, name: &str| {
        s.notices_since(mark)
            .iter()
            .map(|n| n.text.clone())
            .filter(|t| t.starts_with(&format!("{name}: the link chart")))
            .collect::<Vec<_>>()
    };
    // (links, features) the page draws: a link and a node each carry a field of their own.
    let drawn = |name: &str| {
        let html = std::fs::read_to_string(dir.join(format!("{name}.html"))).unwrap();
        (html.matches("\"relationship\":").count(), html.matches("\"group\":").count(), html)
    };
    let limits = "a link chart takes at most 3000 features, 20000 links and 200 links from one feature in each relationship";
    // One feature related to 250: 200 links are drawn from it.
    add(&mut s, "fan_one.csv", &["k".to_string()]);
    add(&mut s, "fan_many.csv", &vec!["k".to_string(); 250]);
    s.run(
        "data.relate",
        &json!({"name": "Fan", "origin": "fan_one", "originKey": "key", "destination": "fan_many", "destinationKey": "key"}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("share.linkChart", &json!({"relationship": "Fan"})).unwrap();
    let (links, nodes, html) = drawn("Fan");
    assert_eq!((links, nodes), (200, 201));
    let shows = "201 of the 251 related features and 200 of the 250 links";
    assert_eq!(said(&s, mark, "Fan"), [format!("Fan: the link chart shows {shows}; {limits}")]);
    assert!(html.contains(&format!("Shows {shows}.")), "the page says it too");
    // Said last, after "Shared …", so the status bar, which shows the last notice, keeps it.
    assert!(s.notices.last().is_some_and(|n| n.text.starts_with("Fan: the link chart shows")), "{:?}", s.notices.last());
    // 3,001 pairs: the chart's 3,000 features are the first 1,500 pairs.
    let keys: Vec<String> = (0..3001).map(|i| format!("p{i}")).collect();
    add(&mut s, "pair_a.csv", &keys);
    add(&mut s, "pair_b.csv", &keys);
    s.run(
        "data.relate",
        &json!({"name": "Pairs", "origin": "pair_a", "originKey": "key", "destination": "pair_b", "destinationKey": "key"}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("share.linkChart", &json!({"relationship": "Pairs"})).unwrap();
    assert_eq!((drawn("Pairs").0, drawn("Pairs").1), (1500, 3000));
    assert_eq!(
        said(&s, mark, "Pairs"),
        [format!("Pairs: the link chart shows 3000 of the 6002 related features and 1500 of the 3001 links; {limits}")]
    );
    // Within the limits: one feature related to 200, all drawn, nothing said or shown.
    add(&mut s, "full_one.csv", &["f".to_string()]);
    add(&mut s, "full_many.csv", &vec!["f".to_string(); 200]);
    s.run(
        "data.relate",
        &json!({"name": "Full", "origin": "full_one", "originKey": "key", "destination": "full_many", "destinationKey": "key"}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("share.linkChart", &json!({"relationship": "Full"})).unwrap();
    let (links, nodes, html) = drawn("Full");
    assert_eq!((links, nodes), (200, 201));
    assert!(said(&s, mark, "Full").is_empty() && !html.contains("Shows "));
    // The 200 a feature takes counts links drawn, not destinations tried: with the chart at 2,999,
    // a feature whose first 200 destinations need room it hasn't got still draws its link to one
    // already in the chart. On a session of its own, so the relationships are only these three.
    let mut t = world();
    t.run("share.dataStore", &json!({"name": "out", "path": dir.to_str().unwrap()})).unwrap();
    let rows: String = (0..200).map(|i| format!("10,{},-,q\n", 45.0 + i as f64 * 0.0001)).collect();
    let csv = format!("lon,lat,key,key2\n{rows}10,46,x,q\n");
    t.run("layer.addDataBytes", &json!({"fileName": "past_d.csv", "data": base64::engine::general_purpose::STANDARD.encode(csv)})).unwrap();
    add(&mut t, "past_first.csv", &["x".to_string()]);
    let fill_one: Vec<String> = std::iter::once("s".to_string()).chain((0..1497).map(|i| format!("f{i}"))).collect();
    let fill_many: Vec<String> = ["s", "s"].iter().map(|k| k.to_string()).chain((0..1497).map(|i| format!("f{i}"))).collect();
    add(&mut t, "past_fill_one.csv", &fill_one);
    add(&mut t, "past_fill_many.csv", &fill_many);
    add(&mut t, "past_last.csv", &["q".to_string()]);
    for (name, origin, destination, key) in [
        ("First", "past_first", "past_d", "key"),
        ("Fill", "past_fill_one", "past_fill_many", "key"),
        ("Last", "past_last", "past_d", "key2"),
    ] {
        t.run(
            "data.relate",
            &json!({"name": name, "origin": origin, "originKey": "key", "destination": destination, "destinationKey": key}),
        )
        .unwrap();
    }
    t.run("share.linkChart", &json!({})).unwrap();
    // First draws 1 link (2 features), Fill 1,499 (2,997), and Last its one link to x (1 more).
    assert_eq!((drawn("Relationships").0, drawn("Relationships").1), (1501, 3000));
    // A feature related to itself is one end, not two: with the chart at 2,999, its link still
    // fits. On a session of its own, with First and Fill as above.
    let mut u = world();
    u.run("share.dataStore", &json!({"name": "out", "path": dir.to_str().unwrap()})).unwrap();
    add(&mut u, "self_first_a.csv", &["x".to_string()]);
    add(&mut u, "self_first_b.csv", &["x".to_string()]);
    add(&mut u, "past_fill_one.csv", &fill_one);
    add(&mut u, "past_fill_many.csv", &fill_many);
    add(&mut u, "past_self.csv", &["z".to_string()]);
    for (name, origin, destination) in
        [("First", "self_first_a", "self_first_b"), ("Fill", "past_fill_one", "past_fill_many"), ("Self", "past_self", "past_self")]
    {
        u.run(
            "data.relate",
            &json!({"name": name, "origin": origin, "originKey": "key", "destination": destination, "destinationKey": "key"}),
        )
        .unwrap();
    }
    u.run("share.linkChart", &json!({})).unwrap();
    // First draws 1 link (2 features), Fill 1,499 (2,997), and Self its feature's link to itself (1 more).
    assert_eq!((drawn("Relationships").0, drawn("Relationships").1), (1501, 3000));
    // A feature isn't drawn alone: one feature related to 2 (3 features), then pairs. After 1,498
    // pairs the chart holds 2,999, and a pair needs 2 more: the rest are left out whole, rather
    // than an origin drawn without its link.
    let odd_one: Vec<String> = std::iter::once("s".to_string()).chain((0..1500).map(|i| format!("o{i}"))).collect();
    let odd_many: Vec<String> = ["s", "s"].iter().map(|k| k.to_string()).chain((0..1500).map(|i| format!("o{i}"))).collect();
    add(&mut s, "odd_one.csv", &odd_one);
    add(&mut s, "odd_many.csv", &odd_many);
    s.run(
        "data.relate",
        &json!({"name": "Odd", "origin": "odd_one", "originKey": "key", "destination": "odd_many", "destinationKey": "key"}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("share.linkChart", &json!({"relationship": "Odd"})).unwrap();
    assert_eq!((drawn("Odd").0, drawn("Odd").1), (1500, 2999), "every feature drawn has a link");
    assert_eq!(
        said(&s, mark, "Odd"),
        [format!("Odd: the link chart shows 2999 of the 3003 related features and 1500 of the 1502 links; {limits}")]
    );
    // 101 features each related to the same 200: 20,200 links, each feature within its 200. The
    // chart's 20,000 links are the first 100 features'; the 101st has no room.
    add(&mut s, "mesh_one.csv", &vec!["m".to_string(); 101]);
    add(&mut s, "mesh_many.csv", &vec!["m".to_string(); 200]);
    s.run(
        "data.relate",
        &json!({"name": "Mesh", "origin": "mesh_one", "originKey": "key", "destination": "mesh_many", "destinationKey": "key"}),
    )
    .unwrap();
    let mark = s.notice_mark();
    s.run("share.linkChart", &json!({"relationship": "Mesh"})).unwrap();
    let (links, nodes, html) = drawn("Mesh");
    assert_eq!((links, nodes), (20_000, 300));
    let shows = "300 of the 301 related features and 20000 of the 20200 links";
    assert_eq!(said(&s, mark, "Mesh"), [format!("Mesh: the link chart shows {shows}; {limits}")]);
    assert!(html.contains(&format!("Shows {shows}.")));
    // A self-link needs one node, including the last available slot. Counting its endpoints
    // twice would stop at 2,999 even though all 3,000 features and links fit.
    let keys: Vec<String> = (0..3000).map(|i| format!("self{i}")).collect();
    add(&mut s, "self.csv", &keys);
    s.run("data.relate", &json!({"name": "Self", "origin": "self", "originKey": "key", "destination": "self", "destinationKey": "key"}))
        .unwrap();
    let mark = s.notice_mark();
    s.run("share.linkChart", &json!({"relationship": "Self"})).unwrap();
    let (links, nodes, html) = drawn("Self");
    assert_eq!((links, nodes), (3000, 3000));
    assert!(said(&s, mark, "Self").is_empty() && !html.contains("Shows "));
    let _ = std::fs::remove_dir_all(dir);
}

/// A scan that would span the globe in degrees is refused, and a long thin grid can't slip past
/// the size limit through its row buffers.
#[test]
fn a_warp_refuses_a_globe_in_degrees_and_bounds_its_memory() {
    use rustgis_analysis::georef::{self, Gcp, Kind};
    use rustgis_analysis::warp::{self, Options, Resampling};
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let (w, h) = (40u32, 40u32);
    let gt = GeoTransform { origin_x: 0.0, origin_y: 40.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("s", w, h, vec![vec![1.0; 1600]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    // A square of 2000 km centred on the pole, in polar stereographic (EPSG:3413).
    let gcps = |f: &dyn Fn(f64, f64) -> (f64, f64)| -> Vec<Gcp> {
        [(0.0, 0.0), (40.0, 0.0), (0.0, 40.0), (40.0, 40.0)]
            .iter()
            .map(|&(c, r)| {
                let (x, y) = f(c, r);
                Gcp { col: c, row: r, x, y, on: true }
            })
            .collect()
    };
    let fit = georef::fit(Kind::Affine, &gcps(&|c, r| (-1_000_000.0 + 50_000.0 * c, 1_000_000.0 - 50_000.0 * r))).unwrap();
    let o = |crs: Crs, points: Crs, cell| Options { crs, points_crs: points, resampling: Resampling::Nearest, cell, name: "o".into() };
    let polar = Crs::from_epsg(3413).unwrap();
    // In degrees the scan spans every longitude: refused, with a hint.
    let e = warp::warp(&r, &fit, &o(Crs::LonLat, polar, Some(0.05))).unwrap_err();
    assert!(e.contains("projected crs"), "{e}");
    // In Web Mercator it is placed (to its latitude limit), with the pole inside it.
    assert!(warp::warp(&r, &fit, &o(Crs::WebMercator, polar, Some(100_000.0))).is_ok());
    // A strip a billion metres long and a metre tall, from hostile points: past the most samples
    // any computer is allowed (rustgis_data::raster::SAMPLES_CEILING), its row buffers counted.
    let strip = georef::fit(Kind::Affine, &gcps(&|c, r| (500_000.0 + c * 2.5e7, 4_000_000.0 - r * 0.025))).unwrap();
    let utm13 = Crs::from_epsg(32613).unwrap();
    let e = warp::warp(&r, &strip, &o(utm13, utm13, Some(1.0))).unwrap_err();
    assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
    assert!(e.contains("larger cell size"), "{e}");
}

/// A scan opened from a PNG and warped onto its points has coordinates for real: the cell is the
/// fit's pixel on the ground, not the stand-in size it was laid over the view at; the pixels land
/// where the fit says; it can be exported; and the project reopens it where the warp put it, not
/// laid over the view again.
#[test]
fn a_scan_warped_onto_its_points_is_placed_for_real() {
    let dir = std::env::temp_dir().join(format!("rustgis-scan-warp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("plate.png");
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8, y as u8, 9])))
        .save_with_format(&png, image::ImageFormat::Png)
        .unwrap();
    let mut s = world();
    let r = s.run("layer.addData", &json!({"path": png.display().to_string()})).unwrap();
    assert_eq!(r["georeferenced"], false, "{r}");
    let laid = s.map().layer_by_name("plate").unwrap().raster.clone().unwrap();
    assert!(laid.placement.is_some());
    let stand_in = laid.data.as_ref().unwrap().transform.pixel_width;
    // 7.5 m a pixel in UTM 13N, from the scan's corners and two points inside it; the output's
    // system is the points'.
    let map = |c: f64, r: f64| (500_000.0 + 7.5 * c, 4_000_000.0 - 7.5 * r);
    let pts: Vec<Value> = [(0.0, 0.0), (40.0, 0.0), (0.0, 20.0), (40.0, 20.0), (20.0, 10.0), (10.0, 15.0)]
        .iter()
        .map(|&(c, r)| {
            let (x, y) = map(c, r);
            json!([c, r, x, y])
        })
        .collect();
    let v = s
        .run(
            "raster.georeference",
            &json!({"layer": "plate", "transform": "affine", "pointsCrs": 32613, "points": pts, "resampling": "nearest"}),
        )
        .unwrap();
    assert_eq!(v["crs"], "EPSG:32613", "{v}");
    let l = s.map().layer_by_name("plate").unwrap().raster.clone().unwrap();
    assert!(l.placement.is_none(), "no longer laid over the view");
    let out = l.data.clone().unwrap();
    assert!(out.georeferenced && out.crs.epsg() == 32613);
    assert!(
        (out.transform.pixel_width - 7.5).abs() < 1e-6 && (out.transform.pixel_height + 7.5).abs() < 1e-6 && (stand_in - 7.5).abs() > 0.5,
        "{:?}, laid at {stand_in}",
        out.transform
    );
    // Red is the column and green the row, so a pixel reads back where the fit puts it; the scan
    // had no alpha or no data, so it gains an opaque alpha band.
    assert_eq!(out.band_count(), 4);
    let (x, y) = map(10.5, 5.5);
    let (col, row) = out.transform.to_pixel(rustgis_geom::Coord { x, y });
    let (col, row) = (col.floor() as i64, row.floor() as i64);
    let px: Vec<Option<f32>> = (0..4).map(|b| out.value(b, col, row)).collect();
    assert_eq!(px, [Some(10.0), Some(5.0), Some(9.0), Some(255.0)], "cell {col},{row}");
    // Exporting is no longer refused.
    let tif = dir.join("plate.tif");
    s.run("share.exportRaster", &json!({"layer": "plate", "path": tif.display().to_string(), "cog": true})).unwrap();
    let back = rustgis_data::raster::read_path(&tif).unwrap();
    assert!(back.georeferenced && back.crs.epsg() == 32613 && back.transform == out.transform);
    // The project reopens it where the warp put it.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let again = t.map().layer_by_name("plate").unwrap().raster.as_ref().unwrap().data.clone().unwrap();
    assert!(again.georeferenced && again.transform == out.transform, "{:?} vs {:?}", again.transform, out.transform);
    std::fs::remove_dir_all(&dir).ok();
}

/// A one-in-one plane returns 45 degrees by default or 100 percent when requested, with its
/// unit kept through both function paths, GeoTIFF export and project reopening. A following
/// function clears that label. Geographic grids use the centre-latitude approximation and
/// zFactor scales rise in either unit; explicit degrees agrees with the default. Unrepresentable
/// percent values are errors with a cell count; degree output stays finite.
#[test]
fn slope_results_use_chosen_units() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    for (crs, cell, top, rise) in [(Crs::WebMercator, 10.0, 30.0, 10.0), (Crs::LonLat, 0.001, 60.0015, 55.66)] {
        for chain in [false, true] {
            for units in [None, Some("degrees"), Some("percent")] {
                let mut s = world();
                let gt = GeoTransform { origin_x: 0.0, origin_y: top, pixel_width: cell, pixel_height: -cell };
                let pixels = (0..9).map(|i| (i % 3) as f32 * rise).collect();
                let dem = Raster::new("plane", 3, 3, vec![pixels], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
                let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem, 0).unwrap());
                s.run("layer.addDataBytes", &json!({"fileName": "plane.tif", "data": data})).unwrap();
                let (cmd, mut params, mut expected) = if chain {
                    ("raster.functionChain", json!({"layer": "plane", "steps": [{"function": "slope"}], "name": "S"}), 45.0)
                } else {
                    (
                        "raster.function",
                        json!({"layer": "plane", "function": "slope", "zFactor": 0.5, "name": "S"}),
                        0.5_f64.atan().to_degrees(),
                    )
                };
                if let Some(units) = units {
                    if chain {
                        params["steps"][0]["units"] = json!(units);
                    } else {
                        params["units"] = json!(units);
                    }
                }
                let band_name = if units == Some("percent") {
                    expected = if chain { 100.0 } else { 50.0 };
                    "Slope (percent)"
                } else {
                    "Slope (degrees)"
                };
                let mut bad = params.clone();
                if chain {
                    bad["steps"][0]["units"] = json!("radians");
                } else {
                    bad["units"] = json!("radians");
                }
                assert!(s.run(cmd, &bad).unwrap_err().contains("slope units must be degrees or percent"));
                s.run(cmd, &params).unwrap();
                let info = s.run("raster.info", &json!({"layer": "S"})).unwrap();
                assert_eq!(info["bands"][0]["name"], band_name);
                let out = s.map().layer_by_name("S").unwrap().raster.as_ref().unwrap().data.as_ref().unwrap();
                assert!((f64::from(out.bands[0].data[4]) - expected).abs() < 1e-4, "{crs:?} {cmd} {units:?}");
                let back = geotiff::read(std::io::Cursor::new(geotiff::write(out, 0).unwrap()), "S").unwrap();
                assert_eq!(back.bands[0].name, band_name);
                let text = serde_json::to_string(&s.project).unwrap();
                let mut reopened = new_session(Project::default());
                reopened.run("project.openText", &json!({"text": text})).unwrap();
                assert_eq!(reopened.run("raster.info", &json!({"layer": "S"})).unwrap()["bands"][0]["name"], band_name);
                s.run(
                    "raster.functionChain",
                    &json!({"layer": "plane", "steps": [
                {"function": "slope", "units": units.unwrap_or("degrees")}, {"function": "threshold", "value": 75}
            ], "name": "mask"}),
                )
                .unwrap();
                assert_ne!(s.run("raster.info", &json!({"layer": "mask"})).unwrap()["bands"][0]["name"], band_name);
                let mask = s.map().layer_by_name("mask").unwrap().raster.as_ref().unwrap().data.as_ref().unwrap();
                assert_eq!(mask.bands[0].data[4], if units == Some("percent") { 1.0 } else { 0.0 });
            }
        }
    }
    // Finite elevations can overflow percent rise's Float32 storage while degrees stay finite.
    let mut s = world();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
    let pixels = (0..9).map(|i| (i % 3) as f32 * 1e37).collect();
    let dem = Raster::new("large", 3, 3, vec![pixels], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write(&dem, 0).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "large.tif", "data": data})).unwrap();
    s.run("raster.function", &json!({"layer": "large", "function": "slope", "name": "degrees"})).unwrap();
    let out = s.map().layer_by_name("degrees").unwrap().raster.as_ref().unwrap().data.as_ref().unwrap();
    assert_eq!(out.bands[0].data[4], 90.0);
    for (cmd, params) in [
        ("raster.function", json!({"layer": "large", "function": "slope", "units": "percent"})),
        ("raster.functionChain", json!({"layer": "large", "steps": [{"function": "slope", "units": "percent"}]})),
    ] {
        assert!(s.run(cmd, &params).unwrap_err().contains("9 percent slope cells exceed the Float32 range"));
    }
}

/// Mensuration measures the Earth on the WGS 84 ellipsoid, as the Measure tool does, so the same
/// points give the same numbers in both; another body keeps its sphere (#2568).
#[test]
#[expect(clippy::disallowed_methods, reason = "the test tells the ellipsoid's area from the sphere's")]
fn mensuration_measures_the_earth_on_the_ellipsoid() {
    use rustgis_geom::Coord;
    let mut s = world();
    let pts = [[10.0, 60.0], [11.0, 60.0], [11.0, 61.0], [10.0, 61.0]];
    let ring: Vec<Coord> = pts.iter().chain(pts.first()).map(|p| Coord::new(p[0], p[1])).collect();
    let line: Vec<Coord> = ring[..4].to_vec();
    let area = s.run("raster.measure", &json!({"kind": "area", "points": pts})).unwrap();
    let (perimeter, expected) = rustgis_geom::wgs84_ring_perimeter_area_m2(&ring);
    assert_eq!(area["squareMetres"].as_f64(), Some(expected), "{area}");
    assert_eq!(area["perimeterMetres"].as_f64(), Some(perimeter), "{area}");
    // At 60° the sphere is about half a percent away: the two must not agree by accident.
    let sphere = rustgis_geom::geodesic_ring_area_m2(&ring);
    assert!((expected / sphere - 1.0).abs() > 0.003, "{expected} {sphere}");
    let distance = s.run("raster.measure", &json!({"kind": "distance", "points": &pts[..]})).unwrap();
    assert_eq!(distance["metres"].as_f64(), Some(rustgis_geom::wgs84_length_m(&line)), "{distance}");
    // Over level ground the surface distance is the flat one; over a slope it is longer.
    {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 70.0, pixel_width: 0.5, pixel_height: -0.5 };
        for (name, z) in [("Level", vec![100.0f32; 1600]), ("Slope", (0..1600).map(|i| (i % 40) as f32 * 5000.0).collect())] {
            let dem = Raster::new(name, 40, 40, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let bytes = rustgis_data::raster::geotiff::write(&dem, 0).unwrap();
            rustgis_engine::cmd::raster::add_raster(&mut s, name, rustgis_map::RasterLayer::from_bytes(dem, format!("{name}.tif"), bytes))
                .unwrap();
        }
        let path = json!([[2.0, 60.0], [12.0, 60.0], [12.0, 55.0]]);
        let level = s.run("raster.measure", &json!({"layer": "Level", "kind": "distance", "points": path})).unwrap();
        let flat = level["metres"].as_f64().unwrap();
        assert!((level["surfaceMetres"].as_f64().unwrap() / flat - 1.0).abs() < 1e-9, "{level}");
        let slope = s.run("raster.measure", &json!({"layer": "Slope", "kind": "distance", "points": path})).unwrap();
        assert!(slope["surfaceMetres"].as_f64().unwrap() > flat * 1.001, "{slope}");
        // Every leg counts, even where the samples skip vertices (a zigzag of 998 short legs), and a
        // path across the antimeridian is its short way, as the flat length takes it.
        let zigzag: Vec<[f64; 2]> = (0..999).map(|i| [10.0 + 0.001 * (i % 2) as f64, 60.0]).collect();
        let dem = Raster::new(
            "Date line",
            40,
            40,
            vec![vec![100.0f32; 1600]],
            GeoTransform { origin_x: 170.0, origin_y: 10.0, ..gt },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        s.map_mut().add_raster("Date line", rustgis_map::RasterLayer::from_path(dem, "date_line.tif"));
        for (layer, path) in [("Level", json!(zigzag)), ("Date line", json!([[179.0, 0.0], [-179.0, 0.0]]))] {
            let m = s.run("raster.measure", &json!({"layer": layer, "kind": "distance", "points": path})).unwrap();
            assert!((m["surfaceMetres"].as_f64().unwrap() / m["metres"].as_f64().unwrap() - 1.0).abs() < 1e-9, "{m}");
        }
    }
    s.run("map.body", &json!({"name": "mars", "basemap": false})).unwrap();
    let k = rustgis_geom::Body::get("mars").ratio();
    let on_mars = s.run("raster.measure", &json!({"kind": "area", "points": pts})).unwrap();
    assert_eq!(on_mars["squareMetres"].as_f64(), Some(sphere * k * k), "{on_mars}");
}

#[test]
fn the_globe_has_stars_that_turn_off() {
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("map.viewMode", &json!({"mode": "global"})).unwrap();
    // The space in the corner, away from the globe.
    let corner = |s: &mut Session| {
        let v = View { width: 1200.0, height: 800.0, pixels_per_point: 1.0, camera: s.map().camera, sky: true };
        let pm = rustgis_engine::render::render(s.map_mut(), &v).unwrap().pixmap;
        let mut px = Vec::new();
        for y in 0..150 {
            for x in 0..150 {
                px.push(pm.pixel(x, y).map(|c| (c.red(), c.green(), c.blue())));
            }
        }
        px
    };
    let starry = corner(&mut s);
    assert!(s.map().view.effects.stars && starry.iter().any(|p| p != &starry[0]), "stars by default");
    s.run("map.effects", &json!({"stars": false})).unwrap();
    let plain = corner(&mut s);
    assert!(plain.iter().all(|p| p == &plain[0]), "plain space");
    // Saved with the project; a project from before stars has them.
    let p = rustgis_engine::Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
    assert!(!p.map().view.effects.stars);
    assert!(serde_json::from_str::<rustgis_map::view::ViewEffects>("{}").unwrap().stars);
    s.run("map.effects", &json!({"reset": true})).unwrap();
    assert!(corner(&mut s) == starry);
}

/// A publication's globe locator keeps the map's blank paper (#2532), so the space around its
/// disc is the page's colour too.
#[test]
fn a_globe_locator_keeps_the_blank_paper() {
    let mut s = world();
    s.run("map.basemap", &json!({"name": "blank", "color": "#F1EADF"})).unwrap();
    let r = s.run("layout.publication", &json!({"extent": [-46.8, -11.6, -38.5, -2.2]})).unwrap();
    let globe = r["locator"].as_str().unwrap().to_string();
    let m = s.project.maps.iter().find(|m| m.name == globe).unwrap();
    assert_eq!(m.blank_paper(), Some(rustgis_map::Rgba::rgb(0xF1, 0xEA, 0xDF)));
}

/// A layout's page colour (#2855): set by layout.page, opaque #RRGGBB only, white or null giving
/// the white page back; painted under every element in the PNG and SVG exports, kept by
/// duplicate, undone in one step, and written only when it isn't white.
#[test]
fn a_layouts_page_takes_a_colour() {
    let navy = rustgis_map::Rgba::rgb(0x0B, 0x1B, 0x2B);
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    let paper = |s: &Session| s.project.layouts.last().and_then(|l| l.paper);
    assert_eq!(s.run("layout.page", &json!({})).unwrap()["color"], Value::Null, "white unless given");
    let r = s.run("layout.page", &json!({"color": "#0B1B2B"})).unwrap();
    assert_eq!((r["color"].clone(), paper(&s)), (json!("#0B1B2B"), Some(navy)));
    s.run("layout.page", &json!({"orientation": "portrait"})).unwrap();
    assert_eq!(paper(&s), Some(navy), "a page change without color keeps it");
    // Painted under everything: a corner of the PNG and the SVG's page.
    let dir = std::env::temp_dir().join(format!("rustgis-page-colour-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("page.png");
    s.run("layout.export", &json!({"path": png.display().to_string(), "dpi": 72})).unwrap();
    let pm = rustgis_engine::render::decode_png(&std::fs::read(&png).unwrap()).unwrap();
    let corner = pm.pixel(3, 3).unwrap();
    assert_eq!((corner.red(), corner.green(), corner.blue()), (0x0B, 0x1B, 0x2B));
    let svg = dir.join("page.svg");
    s.run("layout.export", &json!({"path": svg.display().to_string()})).unwrap();
    let text = std::fs::read_to_string(&svg).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(text.contains(r##"fill="#0b1b2b"/>"##) && !text.contains(r##"fill="#ffffff"/>"##), "{text}");
    // Saved with the layout, and kept by a duplicate.
    let saved = serde_json::to_value(&s.project).unwrap();
    assert_eq!(saved["layouts"][0]["paper"], json!([0x0B, 0x1B, 0x2B, 255]));
    s.run("layout.duplicate", &json!({})).unwrap();
    assert_eq!(paper(&s), Some(navy));
    // Bad colours are refused and change nothing; translucent ones too (a page has nothing under it).
    for bad in [json!("#0B1B2B80"), json!("0B1B2B"), json!("#+B1B2B"), json!("navy"), json!(3)] {
        let e = s.run("layout.page", &json!({"color": bad})).unwrap_err();
        assert!(e.contains("#RRGGBB"), "{bad}: {e}");
        assert_eq!(paper(&s), Some(navy), "{bad}");
    }
    // White and null give the white page back, written as before (no key).
    s.run("layout.page", &json!({"color": "#ffffff"})).unwrap();
    assert_eq!(paper(&s), None, "white is the page's own");
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(paper(&s), Some(navy), "undone in one step");
    s.run("layout.page", &json!({"color": null})).unwrap();
    assert_eq!(paper(&s), None);
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["layouts"].as_array().unwrap().last().unwrap().get("paper").is_none());
}

/// An unknown basemap's refusal names the basemaps there are and changes neither the map nor
/// Undo (#3754); "none" means blank (#3742).
#[test]
fn an_unknown_basemap_names_the_available_basemaps_without_changing_the_map() {
    let mut s = new_session(Project::default());
    s.run("map.basemap", &json!({"name": "blank", "color": "#F1EADF"})).unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    let depth = s.undo_depth();
    for name in ["nope", "nothing"] {
        let error = s.run("map.basemap", &json!({"name": name})).unwrap_err();
        assert!(error.contains(&format!("unknown basemap '{name}'")), "{error}");
        for code in ["paper", "midnight", "ocean", "atlas", "blank"] {
            assert!(error.contains(code), "{error} should name {code}");
        }
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before);
        assert_eq!(s.undo_depth(), depth);
        assert!(error.ends_with("atlas or blank (\"none\" is blank)"), "{error}");
    }
    s.run("map.basemap", &json!({"name": "paper"})).unwrap();
    s.run("map.basemap", &json!({"name": "None"})).unwrap();
    assert_eq!(s.map().basemap, rustgis_map::Basemap::Blank);
}

/// A blank basemap's paper colour (#2532): kept until null or another basemap, opaque #RRGGBB only,
/// a warning (not an error) when given with another basemap, and drawn in a layout's map frame.
#[test]
fn a_blank_basemap_takes_a_paper_colour() {
    let cream = rustgis_map::Rgba::rgb(0xF1, 0xEA, 0xDF);
    let mut s = new_session(Project::default());
    s.map_mut().graticule = false;
    assert_eq!(s.run("map.basemap", &json!({"name": "blank", "color": "#F1EADF"})).unwrap(), Value::Null);
    assert_eq!(s.map().paper, Some(cream));
    assert_eq!(s.map().palette().0, cream);
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    assert_eq!(s.map().paper, Some(cream), "no color keeps it");
    for bad in [json!("#F1EADF80"), json!("F1EADF"), json!("#F1EA"), json!("#+F0000"), json!("cream"), json!(3)] {
        let e = s.run("map.basemap", &json!({"name": "blank", "color": bad})).unwrap_err();
        assert!(e.contains("#RRGGBB"), "{e}");
        assert_eq!(s.map().paper, Some(cream), "a refused colour changes nothing");
    }
    // A new map starts on the same basemap, its paper included.
    let first = s.project.active_map;
    s.run("map.new", &json!({"name": "Second"})).unwrap();
    assert_eq!((s.map().basemap, s.map().paper), (rustgis_map::Basemap::Blank, Some(cream)));
    s.project.active_map = first;
    // A layout's map frame on a cream page draws the cream paper, not a white box.
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({"x": 20, "y": 20, "w": 150, "h": 100})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-blank-paper-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("paper.png");
    s.run("layout.export", &json!({"path": path.display().to_string(), "dpi": 72})).unwrap();
    let pm = rustgis_engine::render::decode_png(&std::fs::read(&path).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    // 72 dpi: a point a pixel; 25 mm in from the page's corner lies inside the frame.
    let inside = pm.pixel(71, 71).unwrap();
    assert_eq!((inside.red(), inside.green(), inside.blue()), (0xF1, 0xEA, 0xDF));
    s.run("map.basemap", &json!({"name": "blank", "color": "#ffffff"})).unwrap();
    assert_eq!(s.map().paper, Some(rustgis_map::Rgba::rgb(255, 255, 255)), "explicit white is fixed paper");
    s.run("map.basemap", &json!({"name": "blank", "color": "#F1EADF"})).unwrap();
    s.run("map.basemap", &json!({"name": "blank", "color": null})).unwrap();
    assert_eq!(s.map().paper, None, "null: white again");
    s.run("map.basemap", &json!({"name": "blank", "color": "#F1EADF"})).unwrap();
    // Another basemap: no error, a warning, and the paper goes.
    let mark = s.notice_mark();
    let v = s.run("map.basemap", &json!({"name": "paper", "color": "#F1EADF"})).unwrap();
    assert!(v["warning"].as_str().is_some_and(|w| w.contains("blank basemap only")), "{v}");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("blank basemap only")));
    assert_eq!(s.map().basemap, rustgis_map::Basemap::Paper);
    assert_eq!(s.map().paper, None);
    s.run("map.basemap", &json!({"name": "blank"})).unwrap();
    assert_eq!(s.map().palette().0, rustgis_map::Rgba::rgb(0xFF, 0xFF, 0xFF), "back on blank: white");
    assert_eq!(s.run("map.basemap", &json!({"name": "ocean"})).unwrap(), Value::Null, "no color, no warning");
}

#[test]
fn exports_draw_the_globe_in_light_space() {
    // #352: the dark, starry space is the interactive view's; exports and layouts print a light
    // one, as globe insets on a light page need.
    let mut s = world();
    s.run("map.viewMode", &json!({"mode": "global"})).unwrap();
    let rgb = |pm: &tiny_skia::Pixmap, x: u32, y: u32| pm.pixel(x, y).map(|c| (c.red(), c.green(), c.blue())).unwrap();
    let corner = |s: &mut Session| {
        let png = rustgis_engine::cmd::share::map_png(s, Some(1200.0), Some(800.0), None).unwrap();
        let pm = rustgis_engine::render::decode_png(&png).unwrap();
        let px: Vec<_> = (0..100).flat_map(|y| (0..100).map(move |x| (x, y))).map(|(x, y)| rgb(&pm, x, y)).collect();
        px
    };
    let light = corner(&mut s);
    assert!(light.iter().all(|p| *p == (0xEC, 0xEF, 0xF3)), "light space without stars: {:?}", light[0]);
    // The Midnight basemap keeps a dark space, still without stars.
    s.run("map.basemap", &json!({"name": "midnight"})).unwrap();
    let dark = corner(&mut s);
    assert!(dark.iter().all(|p| *p == (0x08, 0x0B, 0x10)), "dark space without stars: {:?}", dark[0]);
    s.run("map.basemap", &json!({"name": "paper"})).unwrap();
    // A layout's map frame on the globe map: the space in its corner is light too.
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({"x": 20, "y": 20, "w": 150, "h": 150})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-globe-space-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("inset.png");
    s.run("layout.export", &json!({"path": path.display().to_string(), "dpi": 72})).unwrap();
    let pm = rustgis_engine::render::decode_png(&std::fs::read(&path).unwrap()).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    // 25 mm from the page's corner: 5 mm inside the frame's.
    let at = (25.0 * 72.0 / 25.4) as u32;
    assert_eq!(rgb(&pm, at, at), (0xEC, 0xEF, 0xF3), "a light space around the globe in the layout");
}

#[test]
fn view_effects_scene_and_navigation() {
    use rustgis_engine::render::View;
    let mut s = world();
    s.run("map.goToXY", &json!({"lon": 10.0, "lat": 48.0, "scale": 20_000_000})).unwrap();
    let png = |s: &mut Session| {
        let v = View { width: 300.0, height: 200.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        rustgis_engine::render::render(s.map_mut(), &v).unwrap().pixmap.data().to_vec()
    };
    let plain = png(&mut s);
    for p in [
        json!({"sunTime": 1_710_979_200.0}),
        json!({"weather": "fog"}),
        json!({"weather": "snow", "vignette": true, "edges": true}),
        json!({"tiltShift": true, "grain": true}),
        json!({"brightness": 20, "contrast": 10, "saturation": -50, "sepia": 30}),
    ] {
        s.run("map.effects", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert!(png(&mut s) != plain, "{p}");
    }
    assert!(s.run("map.effects", &json!({"weather": "hail"})).is_err());
    s.run("map.effects", &json!({"reset": true})).unwrap();
    assert!(png(&mut s) == plain, "reset restores the map");
    s.run("map.colorVision", &json!({"mode": "deuteranopia"})).unwrap();
    assert!(png(&mut s) != plain);
    // Exports aren't simulated.
    let export = rustgis_engine::cmd::share::map_png(&mut s, Some(300.0), Some(200.0), None).unwrap();
    s.run("map.colorVision", &json!({"mode": "normal"})).unwrap();
    assert!(export == rustgis_engine::cmd::share::map_png(&mut s, Some(300.0), Some(200.0), None).unwrap());
    s.run("map.drawingMode", &json!({"mode": "wireframe"})).unwrap();
    assert!(png(&mut s) != plain);
    s.run("map.drawingMode", &json!({"mode": "standard"})).unwrap();
    s.run("layer.priority", &json!({"layer": "Countries", "value": 5})).unwrap();
    assert!(png(&mut s) != plain, "countries now draw over the cities");
    s.run("layer.priority", &json!({"layer": "Countries", "value": 0})).unwrap();
    s.run("map.clipping", &json!({"mode": "distance", "distance": 500_000})).unwrap();
    assert!(png(&mut s) != plain);
    s.run("map.clipping", &json!({"mode": "none"})).unwrap();
    s.run("map.displayType", &json!({"mode": "speed"})).unwrap();
    assert!(png(&mut s) != plain, "no antialiasing");
    s.run("map.displayType", &json!({"mode": "quality"})).unwrap();
    assert!(png(&mut s) == plain);
    // Views and navigation.
    s.run("map.viewMode", &json!({"mode": "local"})).unwrap();
    assert!(s.map().projection.code().starts_with("local:"));
    let local = png(&mut s);
    // The local view is azimuthal equidistant, not Web Mercator under another name (#208).
    s.run("map.projection", &json!({"type": "mercator"})).unwrap();
    assert!(png(&mut s) != local, "a local view draws in its own projection");
    s.run("map.viewMode", &json!({"mode": "global"})).unwrap();
    assert!(s.map().projection.is_globe());
    s.run("map.navigation", &json!({"mode": "planar"})).unwrap();
    assert!(!s.map().projection.is_globe(), "planar navigation is flat");
    s.run("map.navigation", &json!({"mode": "firstPerson"})).unwrap();
    let before = s.map().center_lonlat();
    s.run("map.walk", &json!({"forward": 1})).unwrap();
    assert!(s.map().center_lonlat().y > before.y, "walking forward goes north");
    let cam = s.run("map.camera", &json!({"lon": 2.35, "lat": 48.85, "scale": 1_000_000})).unwrap();
    assert!((cam["lon"].as_f64().unwrap() - 2.35).abs() < 1e-6);
    assert!(s.run("map.navigator", &Value::Null).unwrap()["navigator"].as_bool().unwrap());
}

#[test]
fn panel_input_notices_are_not_repeated_after_a_download_retry() {
    let id = "eng-panel-retry-notice";
    let mut manifest: Value = serde_json::from_str(&rustgis_plugins::testing::panel_manifest(id)).unwrap();
    manifest["permissions"] = json!(["edit", "network"]);
    let host_call = json!({"op":"layer.addUrl","params":{"url":"https://x.org/panel.csv","name":"Panel download","x":"lon","y":"lat"}});
    let wasm = rustgis_plugins::testing::wasm_with_host_call(&host_call);
    assert!(!wasm.is_empty());
    let package = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.to_string().as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
    let mut session = world();
    let mark = session.notice_mark();
    let params = json!({"op":"layer.addUrl","params":{"url":"https://x.org/panel.csv","name":"Panel download","x":"lon","y":"lat"},"panel":{"span":[-5,40]}});
    session.run_leaving_downloads(&format!("plugin:{id}/f"), &params).unwrap();
    let asked = session.take_url_requests();
    assert_eq!(asked.len(), 1);
    let download = session.download_started_for(&asked[0]).unwrap();
    assert!(session.download_landed(download, b"name,lon,lat\nA,10,50\n".to_vec()));
    let mut add = asked[0].params().clone();
    add["id"] = json!(download);
    session.complete_download(download, &add).unwrap();
    let ran = session.poll_plugin_retries();
    assert_eq!(ran.len(), 1);
    assert!(ran[0].1.is_ok(), "{ran:?}");
    let notices = session.notices_since(mark).iter().filter(|notice| notice.text.contains("clamped or reordered")).collect::<Vec<_>>();
    assert_eq!(notices.len(), 1, "{notices:?}");
    rustgis_plugins::unload(id);
}

/// On the desktop window's thread a WebAssembly command with a long `timeout` runs without a clock
/// (its `timeout` is dropped there), so what stops a spinning one is its fuel: its error says so,
/// and doesn't claim the app's two minutes did.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_wasm_command_out_of_fuel_on_the_window_thread_is_not_blamed_on_the_two_minutes() {
    let id = "eng-fuel-window";
    let mut manifest: Value = serde_json::from_str(&rustgis_plugins::testing::manifest(id, &[])).unwrap();
    manifest["commands"][2]["timeout"] = json!(600);
    let wasm = rustgis_plugins::testing::wasm();
    let package = rustgis_plugins::testing::zip_of(&[("plugin.json", manifest.to_string().as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(rustgis_plugins::Package::from_zip(&package).unwrap(), "test").unwrap();
    for on_window_thread in [true, false] {
        let mut s = world();
        s.on_window_thread = on_window_thread;
        let e = s.run(&format!("plugin:{id}/s"), &json!({})).unwrap_err();
        assert!(e.contains("used its 500 million instructions and was stopped") && e.contains("layer.addUrl"), "{on_window_thread}: {e}");
        assert!(!e.contains("after 120 seconds") && !e.contains("on the command line"), "{on_window_thread}: {e}");
    }
    rustgis_plugins::unload(id);
}

/// A plugin updated with another panel declaration has its panel's kept state made again from
/// it, which loses what the state command set: the panel is marked for that command to run again,
/// as the panel in view does, and a refresh clears the mark and gives the plugin's values back
/// (#2550). A state made the first time isn't marked (opening the panel runs the command), nor is
/// one the same declaration keeps, nor a panel with no state command.
#[test]
fn an_updated_plugins_panel_is_marked_for_its_state_command() {
    use rustgis_plugins::{Package, testing};
    let id = "eng-panel-update";
    let with_items = |extra: &[Value], state: bool| {
        let mut m: Value = serde_json::from_str(&testing::panel_manifest(id)).unwrap();
        m["panel"]["items"].as_array_mut().unwrap().extend(extra.iter().cloned());
        if !state {
            m["panel"].as_object_mut().unwrap().remove("state");
        }
        let zip = testing::zip_of(&[("plugin.json", m.to_string().as_bytes()), ("plugin.wasm", &testing::wasm())]);
        rustgis_plugins::load(Package::from_zip(&zip).unwrap(), "test").unwrap();
    };
    let note = |text: &str| json!({"kind": "text", "id": "note", "label": "Note", "text": text});
    let mut s = world();
    with_items(&[], true);
    assert_eq!(s.plugin_panel(id).unwrap().slider("release"), 0);
    assert!(!s.take_panel_refresh(id), "a first state: opening the panel runs the command");
    let st = s.run("plugin.panel", &json!({"id": id, "refresh": true})).unwrap();
    assert_eq!(st["values"]["release"], 12);
    // The same declaration again keeps the state.
    with_items(&[], true);
    assert_eq!(s.plugin_panel(id).unwrap().slider("release"), 12);
    assert!(!s.take_panel_refresh(id), "the same declaration");
    // One more widget: the state starts again from the declaration, marked, once.
    with_items(&[note("First")], true);
    assert_eq!(s.plugin_panel(id).unwrap().slider("release"), 0, "made again from the declaration");
    assert!(s.take_panel_refresh(id), "marked for the state command");
    assert!(!s.take_panel_refresh(id), "asking clears it");
    // Marked by another update, a refresh runs the command, which clears the mark.
    with_items(&[note("Second")], true);
    assert!(s.plugin_panel(id).is_some());
    let st = s.run("plugin.panel", &json!({"id": id, "refresh": true})).unwrap();
    assert_eq!(st["values"]["release"], 12, "the state command's values are back");
    assert_eq!(st["items"]["selected"]["text"], "2025-12-18\nRelease 13192");
    assert!(!s.take_panel_refresh(id), "refreshed");
    // A panel with no state command has nothing to run again.
    with_items(&[note("Third")], false);
    assert!(s.plugin_panel(id).is_some());
    assert!(!s.take_panel_refresh(id), "no state command");
    rustgis_plugins::unload(id);
}

/// A pick's place reaches the plugin in degrees and in the map's coordinates, worked out by the
/// session from the map it was picked on, whatever was given for them.
#[test]
fn plugin_panel_picks_reach_the_plugin_in_the_maps_coordinates() {
    let mut s = world();
    let pkg = rustgis_plugins::Package::from_zip(&rustgis_plugins::testing::pick_package("eng-pick")).unwrap();
    rustgis_plugins::load(pkg, "test").unwrap();
    let near = |v: &Value, x: f64, tol: f64| v.as_f64().is_some_and(|v| (v - x).abs() < tol);
    // Web Mercator: the map's own clicks give only degrees; given map coordinates are replaced,
    // and said.
    let mark = s.notice_mark();
    let got = s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": -42.8, "lat": -5.09, "x": 1, "crs": "mine"}}})).unwrap();
    let said = |s: &Session, mark: u64, what: &str| s.notices_since(mark).iter().any(|n| n.text.contains(what) && n.text.contains("seed"));
    assert!(said(&s, mark, "replaced by the map's"), "{:?}", s.notices_since(mark));
    let seed = &got["panel"]["values"]["seed"];
    assert_eq!(got["panel"]["changed"], json!(["seed"]), "{got}");
    assert_eq!((seed["lon"].as_f64(), seed["lat"].as_f64(), seed["crs"].as_str()), (Some(-42.8), Some(-5.09), Some("EPSG:3857")), "{seed}");
    let m = rustgis_engine::geom::lonlat_to_merc(rustgis_engine::geom::Coord::new(-42.8, -5.09));
    assert!(near(&seed["x"], m.x, 1e-6) && near(&seed["y"], m.y, 1e-6), "{seed}");
    assert_eq!(s.plugin_panels["eng-pick"].values["seed"], *seed, "the panel keeps it");
    // The map's own coordinates given back, or degrees alone, are quiet.
    let mark = s.notice_mark();
    let again = json!({"panel": {"seed": seed.clone()}});
    s.run("plugin:eng-pick/q-grow", &again).unwrap();
    s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": -42.8, "lat": -5.09}}})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("pick(s)")), "{:?}", s.notices_since(mark));
    // A box: its degrees, and the box around it in the map's coordinates.
    let got = s.run("plugin:eng-pick/q", &json!({"panel": {"area": {"bbox": [-44, -6, -42, -4]}}})).unwrap();
    let area = &got["panel"]["values"]["area"];
    let (sw, ne) = (
        rustgis_engine::geom::lonlat_to_merc(rustgis_engine::geom::Coord::new(-44.0, -6.0)),
        rustgis_engine::geom::lonlat_to_merc(rustgis_engine::geom::Coord::new(-42.0, -4.0)),
    );
    let e = &area["extent"];
    assert!(near(&e[0], sw.x, 1e-3) && near(&e[1], sw.y, 1e-3) && near(&e[2], ne.x, 1e-3) && near(&e[3], ne.y, 1e-3), "{area}");
    assert_eq!(area["bbox"], json!([-44.0, -6.0, -42.0, -4.0]));
    assert_eq!(got["panel"]["values"]["seed"]["lon"], -42.8, "the other places go with it");
    // An EPSG projection names its code, the coordinates in its metres.
    s.run("map.projection", &json!({"type": "EPSG:31983"})).unwrap();
    let got = s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": -43.5, "lat": -5.09}}})).unwrap();
    let seed = &got["panel"]["values"]["seed"];
    assert_eq!(seed["crs"], "EPSG:31983", "{seed}");
    assert!(near(&seed["x"], 666_000.0, 5_000.0) && near(&seed["y"], 9_437_000.0, 5_000.0), "UTM 23S: {seed}");
    // A preset names its definition.
    s.run("map.projection", &json!({"type": "robinson"})).unwrap();
    let got = s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": 10, "lat": 20}}})).unwrap();
    let crs = got["panel"]["values"]["seed"]["crs"].as_str().unwrap_or_default().to_string();
    assert!(crs.starts_with("+proj=robin"), "{crs}");
    // A widget that runs nothing keeps its place for the next request, set by `plugin.panel`.
    let st = s.run("plugin.panel", &json!({"id": "eng-pick", "values": {"spot": {"lon": 10, "lat": 20}}})).unwrap();
    assert!(st["values"]["spot"]["x"].is_f64() && st["values"]["spot"]["crs"].is_string(), "{st}");
    // Junk never panics, leaves the places as they were, and is said.
    let before = s.plugin_panels["eng-pick"].values.clone();
    for junk in [json!({"seed": {"lon": 999, "lat": 0}}), json!({"area": {"bbox": "all"}}), json!({"seed": 7}), json!("x")] {
        let mark = s.notice_mark();
        let _ = s.run("plugin:eng-pick/q", &json!({"panel": junk}));
        assert_eq!(s.plugin_panels["eng-pick"].values, before);
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("not taken")), "said: {junk}");
    }
    let mark = s.notice_mark();
    let _ = s.run("plugin.panel", &json!({"id": "eng-pick", "values": {"spot": {"lon": 10, "lat": 999}}}));
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("not taken") && n.text.contains("spot")), "plugin.panel says it too");
    let mark = s.notice_mark();
    s.run("plugin.panel", &json!({"id": "eng-pick", "values": {"spot": {"lon": 10, "lat": 20, "crs": "mine"}}})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("replaced by the map's") && n.text.contains("spot")), "and the replacing");
    // The globe's map coordinates are Web Mercator's: past its latitudes they are at its edge,
    // and that is said.
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    let mark = s.notice_mark();
    let got = s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": 10, "lat": 89}}})).unwrap();
    assert_eq!(got["panel"]["values"]["seed"]["crs"], "EPSG:3857", "{got}");
    assert!(said(&s, mark, "85.05"), "{:?}", s.notices_since(mark));
    let mark = s.notice_mark();
    s.run("plugin:eng-pick/q", &json!({"panel": {"area": {"bbox": [0, 80, 10, 88]}}})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("85.05") && n.text.contains("area")), "a box too");
    let mark = s.notice_mark();
    s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": 10, "lat": 80}}})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("pick(s)")), "inside it, quiet: {:?}", s.notices_since(mark));
    // A plugin answering with the place held says nothing about it.
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("not taken")), "{:?}", s.notices_since(mark));
    // Another body's map: the place keeps only its degrees, and that is said.
    s.run("map.body", &json!({"name": "mars", "basemap": false})).unwrap();
    let mark = s.notice_mark();
    let got = s.run("plugin:eng-pick/q-grow", &json!({"panel": {"seed": {"lon": 10, "lat": 20, "x": 1}}})).unwrap();
    assert!(got["panel"]["values"]["seed"].get("x").is_none(), "{got}");
    assert!(said(&s, mark, "degrees only"), "{:?}", s.notices_since(mark));
    assert!(!said(&s, mark, "replaced"), "a given x left out, not replaced: {:?}", s.notices_since(mark));
    rustgis_plugins::unload("eng-pick");
}

#[test]
fn web_style_carries_the_layers_scale_limits_as_zooms() {
    let mut s = world();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let zooms = |s: &Session| {
        let style = rustgis_engine::cmd::sharing::web_style(s.map().layer(id).unwrap());
        style["layers"].as_array().unwrap().iter().map(|l| (l.get("minzoom").cloned(), l.get("maxzoom").cloned())).collect::<Vec<_>>()
    };
    // No limits, no keys.
    assert!(zooms(&s).iter().all(|(a, b)| a.is_none() && b.is_none()));
    let c = s.map().layer(id).unwrap().extent().center();
    // Ground metres per pixel at the layer's latitude, and the MapLibre zoom (512-pixel world).
    let zoom_of = |scale: f64| (2.0 * std::f64::consts::PI * 6_378_137.0 * c.y.to_radians().cos() / (512.0 * scale * 0.00028)).log2();
    let l = s.map_mut().layer_mut(id).unwrap();
    l.min_scale = Some(5_000_000.0);
    l.max_scale = Some(100_000.0);
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    let z = zooms(&s);
    // The label layer is limited like the symbols.
    assert!(z.len() >= 2, "{z:?}");
    for (min, max) in z {
        assert!((min.as_ref().unwrap().as_f64().unwrap() - zoom_of(5_000_000.0)).abs() < 1e-3, "{min:?}");
        assert!((max.as_ref().unwrap().as_f64().unwrap() - zoom_of(100_000.0)).abs() < 1e-3, "{max:?}");
    }
    // One limit gives one key; nonsense gives none.
    let l = s.map_mut().layer_mut(id).unwrap();
    l.max_scale = Some(f64::NAN);
    l.min_scale = Some(-1.0);
    assert!(zooms(&s).iter().all(|(a, b)| a.is_none() && b.is_none()));
    s.map_mut().layer_mut(id).unwrap().max_scale = Some(100_000.0);
    assert!(zooms(&s).iter().all(|(a, b)| a.is_none() && b.is_some()));
    // A hidden Default class labels nothing on the map, nor in the style.
    let labelled = |s: &Session| {
        let style = rustgis_engine::cmd::sharing::web_style(s.map().layer(id).unwrap());
        style["layers"].as_array().unwrap().iter().any(|l| l["type"] == "symbol")
    };
    assert!(labelled(&s));
    // The halo is the one the map draws: without its own colour, light behind dark text and dark
    // behind light; its own colour as it is, see-through included.
    let halo = |s: &Session| {
        let style = rustgis_engine::cmd::sharing::web_style(s.map().layer(id).unwrap());
        let label = style["layers"].as_array().unwrap().iter().find(|l| l["type"] == "symbol").cloned().unwrap();
        label["paint"]["text-halo-color"].as_str().unwrap().to_string()
    };
    let l = s.map_mut().layer_mut(id).unwrap();
    l.labels.default.color = rustgis_map::Rgba::rgb(0, 0, 0);
    l.labels.default.halo_color = None;
    assert_eq!(halo(&s), "rgba(255,255,255,0.882)");
    s.map_mut().layer_mut(id).unwrap().labels.default.color = rustgis_map::Rgba::rgb(255, 255, 255);
    assert_eq!(halo(&s), "rgba(20,22,26,0.824)");
    s.map_mut().layer_mut(id).unwrap().labels.default.halo_color = Some(rustgis_map::Rgba::new(255, 0, 0, 128));
    assert_eq!(halo(&s), "rgba(255,0,0,0.502)");
    // An offset in ems, as MapLibre has it; none without one.
    let offset = |s: &Session| {
        let style = rustgis_engine::cmd::sharing::web_style(s.map().layer(id).unwrap());
        let label = style["layers"].as_array().unwrap().iter().find(|l| l["type"] == "symbol").cloned().unwrap();
        label["layout"].get("text-offset").cloned()
    };
    assert_eq!(offset(&s), None);
    let c = &mut s.map_mut().layer_mut(id).unwrap().labels.default;
    (c.size, c.offset) = (10.0, [5.0, -2.5]);
    assert_eq!(offset(&s), Some(json!([0.5, -0.25])));
    s.map_mut().layer_mut(id).unwrap().labels.default.visible = false;
    assert!(!labelled(&s));
}

/// MapLibre map links: read with their bearing and pitch (or without), written back the same,
/// and junk refused without moving the map.
#[test]
fn map_links() {
    let mut s = world();
    let r = s.run("map.goToLink", &json!({"url": "https://example.com/map/#15.5/40.7484/-73.9857/30/60"})).unwrap();
    assert_eq!((r["bearing"].as_f64(), r["pitch"].as_f64()), (Some(30.0), Some(60.0)));
    let c = s.map().center_lonlat();
    assert!((c.x + 73.9857).abs() < 1e-6 && (c.y - 40.7484).abs() < 1e-6, "{c:?}");
    assert_eq!(s.run("map.link", &Value::Null).unwrap()["hash"], "#15.5/40.7484/-73.9857/30/60");
    // MapLibre's zoom 0 shows the world's 40,075 km across 512 pixels.
    s.run("map.goToLink", &json!({"url": "0/0/0"})).unwrap();
    let ground = s.map().camera.res * s.map().flat().ground_per_unit(s.map().camera.center);
    assert!((ground - 2.0 * std::f64::consts::PI * 6_378_137.0 / 512.0).abs() < 1.0, "{ground}");
    assert_eq!((s.map().camera.bearing, s.map().camera.pitch), (0.0, 0.0), "left out, they are zero");
    // A named hash among other parameters, and bearing without pitch.
    s.run("map.goToLink", &json!({"url": "https://example.com/#layers=a&map=4/10/20/-45"})).unwrap();
    assert_eq!(s.map().camera.bearing, -45.0);
    assert_eq!(s.run("map.link", &Value::Null).unwrap()["hash"], "#4/10/20/-45");
    // MapLibre's own `map=` before other parameters that look like positions.
    s.run("map.goToLink", &json!({"url": "#other=1/2/3&map=4/10/20"})).unwrap();
    assert_eq!(s.run("map.link", &Value::Null).unwrap()["hash"], "#4/10/20");
    // A view wider than zoom 0 gives a link that reads back; no "-0".
    s.map_mut().camera.res = rustgis_map::camera::MAX_RES;
    s.map_mut().camera.center = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(-1e-9, 0.0));
    let hash = s.run("map.link", &Value::Null).unwrap()["hash"].as_str().unwrap().to_string();
    assert_eq!(hash, "#0/0/0");
    s.run("map.goToLink", &json!({"url": hash})).unwrap();
    assert!(rustgis_engine::cmd::navigate::is_map_link("#map=4/10/20") && !rustgis_engine::cmd::navigate::is_map_link("#about"));
    let before = s.map().camera;
    for bad in [
        json!({"url": "https://example.com/#about"}),
        json!({"url": "https://example.com/?a=1/2/3"}),
        json!({"url": "map=1/2/3"}),
        json!({"url": "#4/95/0"}),
        json!({"url": "#4/0/200"}),
        json!({"url": "#99/0/0"}),
        json!({"url": "#4/0"}),
        json!({"url": "#4/0/0/1/2/3"}),
        json!({"url": "#NaN/0/0"}),
        json!({"url": "#inf/0/0"}),
        json!({"url": "#4/0/0/1e400"}),
        json!({"url": "/".repeat(100_000)}),
        json!({"url": format!("#4/0/0{}", "é".repeat(100_000))}),
        json!({"url": format!("{}#4/0/0", "€".repeat(2000))}),
        json!({"url": 3}),
        json!({}),
    ] {
        assert!(s.run("map.goToLink", &bad).is_err(), "{bad}");
    }
    assert_eq!(s.map().camera, before);
}

/// A web scene carries a camera at the map's viewpoint: straight down when the map is flat, and
/// from its bearing and pitch when it is turned and tilted.
#[test]
fn web_scene_camera() {
    let dir = std::env::temp_dir().join(format!("rustgis_scene_camera_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("scene.gltf").display().to_string();
    let mut s = world();
    s.view_size = (800.0, 600.0);
    let scene = |s: &mut Session| -> Value {
        s.run("share.webScene", &json!({"path": path})).unwrap();
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
    };
    // Where a node's camera looks (-z turned by its rotation) and its up (+y).
    let axes = |n: &Value| {
        let q: Vec<f64> = n["rotation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
        let turn = |v: [f64; 3]| {
            let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
            [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
        };
        (turn([0.0, 0.0, -1.0]), turn([0.0, 1.0, 0.0]))
    };
    let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-9);
    let g = scene(&mut s);
    let cam = g["nodes"].as_array().unwrap().iter().find(|n| n.get("camera").is_some()).unwrap().clone();
    assert_eq!(g["cameras"][0]["type"], "perspective");
    assert!((g["cameras"][0]["perspective"]["aspectRatio"].as_f64().unwrap() - 800.0 / 600.0).abs() < 1e-9);
    let (look, up) = axes(&cam);
    assert!(near(look, [0.0, -1.0, 0.0]) && near(up, [0.0, 0.0, -1.0]), "down, north up: {look:?} {up:?}");
    let t: Vec<f64> = cam["translation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    // As far up as the map's scale needs: 300 points of ground under half the field of view.
    let ground = s.map().camera.res * s.map().flat().ground_per_unit(s.map().camera.center);
    assert!(t[0].abs() < 1e-6 && t[2].abs() < 1e-6 && (t[1] - 300.0 * 3.0 * ground).abs() < 1e-3 * t[1], "{t:?}");
    // Facing east, tilted 60°: behind the centre to the west, looking east and down.
    s.run("map.setBearing", &json!({"bearing": 90})).unwrap();
    s.run("map.setPitch", &json!({"pitch": 60})).unwrap();
    let g = scene(&mut s);
    assert_eq!((g["extras"]["bearing"].as_f64(), g["extras"]["pitch"].as_f64()), (Some(90.0), Some(60.0)));
    let cam = g["nodes"].as_array().unwrap().iter().find(|n| n.get("camera").is_some()).unwrap().clone();
    let (look, _) = axes(&cam);
    let (s60, c60) = (60f64.to_radians().sin(), 60f64.to_radians().cos());
    assert!(near(look, [s60, -c60, 0.0]), "{look:?}");
    let t: Vec<f64> = cam["translation"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!(t[0] < 0.0 && t[1] > 0.0 && t[2].abs() < 1e-6 * t[1], "{t:?}");
    // The camera looks at the centre (the origin).
    let d = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
    assert!(near([-t[0] / d, -t[1] / d, -t[2] / d], look), "{t:?} {look:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn reloading_web_layers_clears_the_tile_cache() {
    use rustgis_engine::render::rustgis_tiles::cache;
    let mut s = world();
    let before = cache::generation();
    let r = s.run("map.reloadWebLayers", &Value::Null).unwrap();
    // Other tests share the cache, so the generation may have moved further.
    assert!(r["generation"].as_u64().unwrap() > before);
    // Parameters are ignored.
    s.run("map.reloadWebLayers", &json!({"junk": [1, null, "x"]})).unwrap();
}

/// A GDAL-only format (GeoJSON sequence), when GDAL is installed (skipped otherwise).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gdal_formats_open_when_gdal_is_installed() {
    if !rustgis_data::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rustgis-engine-gdal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let seq = dir.join("walk.geojsonl");
    std::fs::write(
        &seq,
        "{\"type\":\"Feature\",\"properties\":{\"name\":\"start\"},\"geometry\":{\"type\":\"Point\",\"coordinates\":[7,45]}}\n{\"type\":\"Feature\",\"properties\":{\"name\":\"end\"},\"geometry\":{\"type\":\"Point\",\"coordinates\":[7.1,45.1]}}\n",
    )
    .unwrap();
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": seq.display().to_string()})).unwrap();
    let l = s.map().layers.iter().find(|l| l.dataset.features.len() == 2).unwrap_or_else(|| panic!("{r}"));
    assert_eq!(l.dataset.source.as_deref(), Some(std::path::absolute(&seq).unwrap().display().to_string().as_str()));
    // Streamed, the layer remembers the original file.
    let r = s.run("layer.addData", &json!({"path": seq.display().to_string(), "stream": true})).unwrap();
    let id = r["layer"].as_u64().unwrap() as u32;
    assert!(s.map().layer(id).unwrap().source.as_ref().unwrap().gdal.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

/// Adding a file through GDAL says the Z or M values its conversion drops, counting only the
/// features that had them; a file without any says nothing (#2671). Skipped without GDAL.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gdal_import_says_the_z_and_m_values_it_drops() {
    if !rustgis_data::source::gdal::test_runs().unwrap() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("rustgis-engine-gdal-zm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (name, second, lossy) in [("survey", "[7.1,45.1,250]", true), ("flat", "[7.1,45.1]", false)] {
        let path = dir.join(format!("{name}.geojsonl"));
        std::fs::write(
            &path,
            format!(
                "{{\"type\":\"Feature\",\"properties\":{{}},\"geometry\":{{\"type\":\"Point\",\"coordinates\":[7,45]}}}}\n\
                 {{\"type\":\"Feature\",\"properties\":{{}},\"geometry\":{{\"type\":\"Point\",\"coordinates\":{second}}}}}\n"
            ),
        )
        .unwrap();
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
        let notices = s.notices_since(mark);
        let zm: Vec<_> = notices.iter().filter(|n| n.text.contains("Z or M")).collect();
        if lossy {
            assert_eq!(zm.len(), 1, "{notices:?}");
            assert!(zm[0].text.contains("Z or M coordinates on 1 source feature(s)"), "{}", zm[0].text);
            assert_eq!(zm[0].loss(), Some(rustgis_data::loss::LossCode::DroppedZm));
        } else {
            assert!(zm.is_empty(), "{notices:?}");
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// KML (with its styles), KMZ and GPX through the built-in readers: files on disk and uploads.
#[test]
fn kml_and_gpx_add_as_layers() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-kml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let kml = r##"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
<Style id="red"><LineStyle><color>ff0000ff</color><width>4</width></LineStyle></Style>
<Style id="blue"><LineStyle><color>ffff0000</color></LineStyle></Style>
<Placemark><name>a</name><styleUrl>#red</styleUrl><LineString><coordinates>7,45 8,46</coordinates></LineString></Placemark>
<Placemark><name>b</name><styleUrl>#blue</styleUrl><LineString><coordinates>7,46 8,45</coordinates></LineString></Placemark>
<Placemark><name>p</name><Point><coordinates>7.5,45.5</coordinates></Point></Placemark>
</Document></kml>"##;
    let path = dir.join("roads.kml");
    std::fs::write(&path, kml).unwrap();
    let mut s = new_session(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(listed["layers"], json!(["roads points", "roads lines"]));
    let r = s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(2), "{r}");
    let lines = s.map().layer_by_name("roads lines").unwrap();
    match &lines.renderer {
        rustgis_map::Renderer::Unique { field, classes, .. } => {
            assert_eq!(field, "style");
            let red = classes.iter().find(|(k, _)| k == "red").unwrap().1;
            assert_eq!((red.stroke, red.stroke_width), (rustgis_map::Rgba::new(255, 0, 0, 255), 4.0));
        }
        other => panic!("{other:?}"),
    }
    // One layer by name.
    let one = s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "lines"})).unwrap();
    assert_eq!(one["layers"].as_array().map(Vec::len), Some(1));
    assert!(s.run("layer.addData", &json!({"path": path.display().to_string(), "layer": "nope"})).is_err());
    // A KMZ upload (the web app).
    {
        use base64::Engine;
        let kmz = rustgis_data::zip::write(&[("doc.kml".to_string(), kml.as_bytes().to_vec())]).unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(kmz);
        let r = s.run("layer.addDataBytes", &json!({"fileName": "roads.kmz", "data": data})).unwrap();
        assert_eq!(r["layers"].as_array().map(Vec::len), Some(2), "{r}");
    }
    // GPX: waypoints, tracks and track points.
    let gpx = dir.join("walk.gpx");
    std::fs::write(
        &gpx,
        r#"<?xml version="1.0"?><gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1">
<wpt lat="45.0" lon="7.0"><name>start</name></wpt><wpt lat="45.1" lon="7.1"><name>end</name></wpt>
<trk><name>walk</name><trkseg><trkpt lat="45.0" lon="7.0"/><trkpt lat="45.05" lon="7.05"/><trkpt lat="45.1" lon="7.1"/></trkseg></trk></gpx>"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": gpx.display().to_string()})).unwrap();
    let entry = s.log.entries().last().unwrap();
    assert_eq!(entry.rustgis_version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
    assert_eq!(entry.inputs.len(), 1);
    assert_eq!(entry.inputs[0].path, gpx.display().to_string());
    assert!(entry.inputs[0].sha256.is_some());
    let names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
    for n in ["walk waypoints", "walk tracks", "walk track points"] {
        assert!(names.contains(&n.to_string()), "{names:?}");
    }
    assert_eq!(s.map().layer_by_name("walk waypoints").unwrap().dataset.features.len(), 2);
    let project = dir.join("p.rgis").display().to_string();
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    s.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(s.map().layers.len(), 3);
    let _ = std::fs::remove_dir_all(dir);
}

/// SQL queries and DuckDB databases through DuckDB, when it is installed; without it, both say
/// how to get it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn duckdb_queries_and_databases() {
    let mut s = new_session(Project::default());
    let query = "SELECT 'a' AS name, ST_Point(7, 45) AS geom UNION ALL SELECT 'b', ST_GeomFromText('LINESTRING(7 45, 8 46)')";
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        let e = s.run("layer.addSql", &json!({"sql": query})).unwrap_err();
        assert!(e.contains("need DuckDB"), "{e}");
        let e = s.run("layer.addData", &json!({"path": "/nowhere/x.duckdb"})).unwrap_err();
        assert!(e.contains("need DuckDB"), "{e}");
        return;
    }
    // A result mixing geometry types: a layer per type, its points on top (#1488).
    let r = s.run("layer.addSql", &json!({"sql": query, "name": "Trip"})).unwrap();
    let names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
    assert_eq!(names, vec!["Trip (points)", "Trip (lines)"], "{r}");
    let point = s.map().layer_by_name("Trip (points)").unwrap();
    assert_eq!(point.dataset.features[0].geometry, Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(7.0, 45.0))));
    let line = s.map().layer_by_name("Trip (lines)").unwrap();
    assert_eq!(line.dataset.geometry_type, rustgis_data::GeometryType::Polyline);
    assert_eq!(line.dataset.features[0].geometry.as_ref().unwrap().extent().center(), rustgis_data::Coord::new(7.5, 45.5));
    // Streamed, a layer remembers its query; a project never runs it again when the result is gone
    // (a project file is hostile input), and says how to.
    let r = s
        .run(
            "layer.addSql",
            &json!({"sql": "SELECT i AS id, ST_Point(i, i / 2) AS geom FROM range(50) t(i)", "name": "Pts", "stream": true}),
        )
        .unwrap();
    assert_eq!(r["features"], 50);
    let id = r["layer"].as_u64().unwrap() as u32;
    let src = s.map().layer(id).unwrap().source.clone().unwrap();
    let d = src.duckdb.clone().unwrap();
    assert!(d.sql.as_deref().is_some_and(|q| q.contains("range(50)")) && d.family == rustgis_data::source::Family::Points);
    let cached = src.path.clone().unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    std::fs::remove_file(&cached).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let l = t.map().layer_by_name("Pts").unwrap();
    let again = l.source.as_ref().unwrap();
    assert!(!again.is_open());
    assert!(again.error.as_deref().is_some_and(|e| e.contains("run the query again")), "{:?}", again.error);
    // Errors are DuckDB's, and nothing is added.
    let before = s.map().layers.len();
    assert!(s.run("layer.addSql", &json!({"sql": "SELECT 1 AS a"})).unwrap_err().contains("no geometry column"));
    assert!(s.run("layer.addSql", &json!({"sql": "SELECT * FROM nowhere"})).unwrap_err().contains("nowhere"));
    assert_eq!(s.map().layers.len(), before);

    // A database file: its geometry tables become layers, or the one named.
    let dir = std::env::temp_dir().join(format!("rustgis-engine-duckdb-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("places.duckdb");
    let ok = std::process::Command::new(rustgis_data::source::duckdb::program().unwrap())
        .arg(&db)
        .arg("-c")
        .arg("LOAD spatial; CREATE TABLE towns AS SELECT 'x' AS name, ST_Point(2.35, 48.85) AS geom; CREATE TABLE lakes AS SELECT ST_GeomFromText('POLYGON((6 46, 7 46, 7 47, 6 46))') AS geom; CREATE TABLE notes(t TEXT);")
        .status()
        .unwrap()
        .success();
    assert!(ok);
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": db.display().to_string()})).unwrap();
    let mut names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["lakes", "towns"], "{r}");
    assert_eq!(
        s.map().layer_by_name("towns").unwrap().dataset.source.as_deref(),
        Some(std::path::absolute(&db).unwrap().display().to_string().as_str())
    );
    let r = s.run("layer.addData", &json!({"path": db.display().to_string(), "layer": "towns", "stream": true, "name": "T"})).unwrap();
    let id = r["layer"].as_u64().unwrap() as u32;
    let src = s.map().layer(id).unwrap().source.clone().unwrap();
    assert_eq!(src.duckdb.as_ref().unwrap().table.as_deref(), Some("towns"));
    // A table is converted again when its result is gone.
    let text = serde_json::to_string(&s.project).unwrap();
    std::fs::remove_file(src.path.as_deref().unwrap()).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let again = t.map().layer_by_name("T").unwrap().source.as_ref().unwrap();
    assert!(again.is_open(), "{:?}", again.error);
    assert_eq!(again.info().and_then(|i| i.count), Some(1));
    assert!(s.run("layer.addData", &json!({"path": db.display().to_string(), "layer": "notes"})).is_err());
    // Its layers are listed without adding them.
    let listed = s.run("info.fileLayers", &json!({"path": db.display().to_string()})).unwrap();
    assert_eq!(listed, json!({"count": 2, "layers": ["lakes", "towns"]}));
    // The database commands take a DuckDB file too.
    let listed = s.run("info.databaseTables", &json!({"database": db.display().to_string()})).unwrap();
    assert_eq!(listed, json!({"count": 2, "layers": ["lakes", "towns"]}));
    let r = s.run("layer.addDatabase", &json!({"database": db.display().to_string(), "layer": "lakes", "name": "L"})).unwrap();
    assert_eq!(r["features"], 1);
    // A query over the database's tables.
    let r = s.run("layer.addSql", &json!({"sql": "SELECT * FROM towns", "database": db.display().to_string(), "name": "Q"})).unwrap();
    assert_eq!(r["features"], 1);
    // Projected coordinates that don't say their system are pointed out; "crs" converts them.
    let projected = "SELECT ST_Point(500000, 4200000) AS geom";
    s.run("layer.addSql", &json!({"sql": projected, "name": "Utm"})).unwrap();
    assert!(s.notices.iter().any(|n| n.error && n.text.starts_with("Utm: the data doesn't say its coordinate system")));
    let r = s.run("layer.addSql", &json!({"sql": projected, "name": "Utm2", "crs": "EPSG:32633"})).unwrap();
    let e = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().extent();
    assert!((e.min_x - 15.0).abs() < 0.01 && (e.min_y - 37.95).abs() < 0.05, "{e:?}");
    let _ = std::fs::remove_dir_all(dir);
}

/// PostgreSQL/PostGIS through DuckDB, when RUSTGIS_TEST_POSTGRES names a database with a
/// password (`postgres:host=… dbname=… user=… password=…`) holding a PostGIS table.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn postgres_databases() {
    let Ok(conn) = std::env::var("RUSTGIS_TEST_POSTGRES") else { return };
    if !rustgis_data::source::duckdb::test_runs().unwrap() {
        return;
    }
    let mut s = new_session(Project::default());
    let listed = s.run("info.databaseTables", &json!({"database": conn})).unwrap();
    let first = listed["layers"][0].as_str().unwrap().to_string();
    let r = s.run("layer.addDatabase", &json!({"database": conn, "layer": first, "name": "P", "stream": true})).unwrap();
    assert!(r["features"].as_u64().unwrap() > 0, "{r}");
    let id = r["layer"].as_u64().unwrap() as u32;
    let src = s.map().layer(id).unwrap().source.clone().unwrap();
    // The project names the connection without its password, and converts the table again.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("postgres:") && !text.contains("password"), "{text}");
    std::fs::remove_file(src.path.as_deref().unwrap()).unwrap();
    // A project never connects to its server on its own (it would hand over the user's
    // credentials to whatever host the file names): the layer says to add the table again.
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let again = t.map().layer_by_name("P").unwrap().source.as_ref().unwrap();
    assert!(!again.is_open() && again.error.as_deref().is_some_and(|e| e.contains("add it again")), "{:?}", again.error);
    // A query over the database's tables.
    let r = s.run("layer.addSql", &json!({"sql": format!("SELECT * FROM {first} LIMIT 3"), "database": conn, "name": "Q"})).unwrap();
    assert!(r["features"].as_u64().unwrap() <= 3, "{r}");
}

#[test]
fn pmtiles_archives_become_tile_layers() {
    let mut s = new_session(Project::default());
    // A file added as data is a tile layer of kind pmtiles (read when the map draws).
    let path = std::env::temp_dir().join("rustgis-test-archive.pmtiles");
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let t = &s.map().tiles[0];
    assert_eq!(t.kind, rustgis_map::TileKind::PmTiles);
    assert_eq!(t.name, "rustgis-test-archive");
    // A web address is guessed from its extension.
    s.run("map.addTiles", &json!({"url": "https://example.com/data/world.pmtiles"})).unwrap();
    assert!(s.map().tiles.iter().any(|t| t.kind == rustgis_map::TileKind::PmTiles && t.url.starts_with("https://")));
    // A relative path or another kind of file is refused.
    assert!(s.run("map.addTiles", &json!({"url": "world.pmtiles", "kind": "pmtiles"})).is_err());
    assert!(s.run("map.addTiles", &json!({"url": "/tmp/x.txt", "kind": "pmtiles"})).is_err());
    // A project keeps the layer.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(t.map().tiles.iter().filter(|x| x.kind == rustgis_map::TileKind::PmTiles).count(), 2);
}

/// Identify reports the features of a vector PMTiles archive under the point (topmost and
/// visible modes), with their tile and source layers; hidden layers and the selectable mode don't.
#[test]
fn identify_reports_vector_tile_features() {
    use rustgis_engine::render::rustgis_tiles::{mvt, pmtiles};
    let park = mvt::Feature {
        id: Some(3),
        kind: mvt::GeomKind::Polygon,
        geometry: vec![vec![[1024.0, 1024.0], [3072.0, 1024.0], [3072.0, 3072.0], [1024.0, 3072.0], [1024.0, 1024.0]]],
        props: vec![("name".into(), mvt::Value::String("Central".into())), ("visitors".into(), mvt::Value::Number(1200.0))],
    };
    let tile = mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "parks".into(), extent: 4096, features: vec![park] }] });
    let new = pmtiles::NewArchive {
        tile_type: pmtiles::TileType::Mvt,
        gzipped_tiles: false,
        bounds: [-180.0, -85.0, 180.0, 85.0],
        metadata: json!({"vector_layers": [{"id": "parks"}]}),
    };
    let dir = std::env::temp_dir().join(format!("rustgis-identify-tiles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("parks.pmtiles");
    std::fs::write(&path, pmtiles::write(vec![(0, 0, 0, tile)], &new).unwrap()).unwrap();

    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    // Zoom 0, the park in the middle of the world.
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = 2.0 * 20_037_508.342_789_244 / 256.0;
    let identify = |s: &mut Session, p: Value| {
        // The archive and its tile arrive in the background.
        for _ in 0..500 {
            let r = s.run("identify", &p).unwrap();
            if !r.is_null() {
                return r;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for vector tile identify results
        }
        Value::Null
    };
    let r = identify(&mut s, json!({"lon": 1.0, "lat": 1.0}));
    assert_eq!(r["tileLayer"], "parks", "{r}");
    assert_eq!(r["sourceLayer"], "parks");
    assert_eq!(r["layer"], "parks › parks");
    assert_eq!(r["attributes"]["name"], "Central");
    assert_eq!(r["attributes"]["visitors"], "1200");
    assert!(r.get("layerId").is_none(), "{r}");
    assert_eq!(r["results"].as_array().map(Vec::len), Some(1));
    // Outside the park, in the selectable mode, or hidden: nothing.
    assert!(s.run("identify", &json!({"lon": 150.0, "lat": -70.0})).unwrap().is_null());
    assert!(s.run("identify", &json!({"lon": 1.0, "lat": 1.0, "mode": "selectable"})).unwrap().is_null());
    s.run("map.setTiles", &json!({"index": 0, "visible": false})).unwrap();
    assert!(s.run("identify", &json!({"lon": 1.0, "lat": 1.0})).unwrap().is_null());
    // A basemap from the catalog isn't identified, unless picked in Layers with Selected in Layers.
    s.run("map.setTiles", &json!({"index": 0, "visible": true})).unwrap();
    (s.map_mut().tiles[0].id, s.map_mut().tiles[0].overlay) = ("parks-base".into(), false);
    assert!(s.run("identify", &json!({"lon": 1.0, "lat": 1.0})).unwrap().is_null());
    let at = json!({"lon": 1.0, "lat": 1.0, "mode": "selectedInContents"});
    assert!(s.run("identify", &at).unwrap().is_null(), "not picked");
    s.run("map.selectTiles", &json!({"index": 0})).unwrap();
    let r = s.run("identify", &at).unwrap();
    assert_eq!((&r["tileLayer"], &r["attributes"]["name"]), (&json!("parks"), &json!("Central")), "{r}");
    let _ = std::fs::remove_dir_all(dir);
}

/// Identify adds one plain notice per vector tile layer whose tiles near the point couldn't be
/// read, with the same reason text map export reports, while still listing features from other
/// tile layers and saying nothing for a good or empty tile (#4589).
#[test]
fn identify_notes_unreadable_vector_tile_under_point() {
    use rustgis_engine::render::rustgis_tiles::mvt;
    let dir = std::env::temp_dir().join(format!("rustgis-identify-bad-tile-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write_mbtiles = |name: &str, tile_bytes: &[u8]| {
        let path = dir.join(format!("{name}.mbtiles"));
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE metadata (name text, value text);
             CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
             INSERT INTO metadata VALUES ('format', 'pbf'), ('minzoom', '0'), ('maxzoom', '0'),
                 ('json', '{\"vector_layers\":[{\"id\":\"pts\"}]}');",
        )
        .unwrap();
        c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [tile_bytes]).unwrap();
        path
    };
    let good_tile = mvt::encode(&mvt::Tile {
        layers: vec![mvt::Layer {
            name: "pts".into(),
            extent: 4096,
            features: vec![mvt::Feature {
                id: Some(1),
                kind: mvt::GeomKind::Point,
                geometry: vec![vec![[2048.0, 2048.0]]],
                props: vec![("name".into(), mvt::Value::String("hello".into()))],
            }],
        }],
    });
    let good_path = write_mbtiles("good", &good_tile);
    let bad_path = write_mbtiles("bad", &[0u8; 64]);
    let zoom0 = 2.0 * 20_037_508.342_789_244 / 256.0;

    // Good tile: feature listed, no notice; empty part of the same tile: null, no notice.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": good_path.display().to_string(), "name": "good"})).unwrap();
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = zoom0;
    s.run("share.exportMap", &json!({"path": dir.join("good.png").display().to_string()})).unwrap();
    let mark = s.notice_mark();
    let found = s.run("identify", &json!({"lon": 0.0, "lat": 0.0, "tolerancePx": 10, "mode": "visible"})).unwrap();
    assert_eq!(found["tileLayer"], "good", "{found}");
    assert_eq!(found["attributes"]["name"], "hello", "{found}");
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    let empty = s.run("identify", &json!({"lon": 150.0, "lat": -70.0, "tolerancePx": 10, "mode": "visible"})).unwrap();
    assert!(empty.is_null(), "{empty}");
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));

    // Corrupt tile: share.exportMap reports "malformed field key", and identify emits one plain
    // notice naming the layer and the same reason, with no LossCode.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": bad_path.display().to_string(), "name": "bad"})).unwrap();
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = zoom0;
    let export_mark = s.notice_mark();
    s.run("share.exportMap", &json!({"path": dir.join("bad.png").display().to_string()})).unwrap();
    assert!(
        s.notices_since(export_mark).iter().any(|n| n.text.contains("bad:") && n.text.contains("tiles left out: malformed field key")),
        "{:?}",
        s.notices_since(export_mark)
    );
    let expected = "bad: 1 tile near the point couldn't be read (malformed field key), so features there may be missing";
    let mark = s.notice_mark();
    let res = s.run("identify", &json!({"lon": 0.0, "lat": 0.0, "tolerancePx": 10, "mode": "visible"})).unwrap();
    assert!(res.is_null(), "{res}");
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].text, expected);
    assert!(notices[0].loss().is_none(), "plain notice, not a LossCode: {:?}", notices[0]);
    assert!(!notices[0].error, "{:?}", notices[0]);
    assert!(notices[0].translated(|key, _| key.to_string()).is_some(), "translatable template: {:?}", notices[0]);

    // Good tile layer alongside corrupt tile layer: features from the good layer are still listed
    // beside the notice for the corrupt one (both visible and topmost when bad is on top).
    s.run("layer.addData", &json!({"path": good_path.display().to_string(), "name": "good"})).unwrap();
    // Put "bad" on top of "good" in draw order so topmost also checks "bad" before finding "good".
    s.map_mut().tiles.reverse();
    for mode in ["visible", "topmost"] {
        let mark = s.notice_mark();
        let res = s.run("identify", &json!({"lon": 0.0, "lat": 0.0, "tolerancePx": 10, "mode": mode})).unwrap();
        assert_eq!(res["tileLayer"], "good", "{mode}: {res}");
        assert_eq!(res["attributes"]["name"], "hello", "{mode}: {res}");
        let notices = s.notices_since(mark);
        assert_eq!(notices.len(), 1, "{mode}: {notices:?}");
        assert_eq!(notices[0].text, expected, "{mode}");
        assert!(notices[0].loss().is_none(), "{mode}: {:?}", notices[0]);
    }

    rustgis_data::mbtiles::close(&good_path);
    rustgis_data::mbtiles::close(&bad_path);
    let _ = std::fs::remove_dir_all(dir);
}

/// When the identify tolerance box spans a good tile and a corrupt neighbour tile in the same
/// vector tile layer, the good tile's features are still listed alongside the notice (#4589).
#[test]
fn identify_notes_corrupt_neighbour_tile_while_listing_good_tile_features() {
    use rustgis_engine::render::rustgis_tiles::mvt;
    let dir = std::env::temp_dir().join(format!("rustgis-identify-adj-tile-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("adjacent.mbtiles");
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "CREATE TABLE metadata (name text, value text);
         CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('format', 'pbf'), ('minzoom', '1'), ('maxzoom', '1'),
             ('json', '{\"vector_layers\":[{\"id\":\"pts\"}]}');",
    )
    .unwrap();
    // Zoom 1: tile (1, 0, 0) in XYZ is TMS row 1 (west of lon 0, northern hemisphere). Put a point
    // near its eastern edge, and put corrupt bytes in its eastern neighbour (1, 1, 0) -> TMS row 1.
    let good_tile = mvt::encode(&mvt::Tile {
        layers: vec![mvt::Layer {
            name: "pts".into(),
            extent: 4096,
            features: vec![mvt::Feature {
                id: Some(1),
                kind: mvt::GeomKind::Point,
                geometry: vec![vec![[4090.0, 2048.0]]],
                props: vec![("name".into(), mvt::Value::String("edge".into()))],
            }],
        }],
    });
    c.execute("INSERT INTO tiles VALUES (1, 0, 1, ?1)", [&good_tile[..]]).unwrap();
    c.execute("INSERT INTO tiles VALUES (1, 1, 1, ?1)", [&[0u8; 64][..]]).unwrap();
    drop(c);

    let half = 20_037_508.342_789_244;
    let m_per_px = half / 512.0 * 0.9;
    let lat = rustgis_geom::merc_to_lonlat(rustgis_geom::Coord::new(0.0, half / 2.0)).y;
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "name": "adjacent"})).unwrap();
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, lat);
    s.map_mut().camera.res = m_per_px;
    s.run("share.exportMap", &json!({"path": dir.join("adj.png").display().to_string()})).unwrap();

    let expected = "adjacent: 1 tile near the point couldn't be read (malformed field key), so features there may be missing";
    let mark = s.notice_mark();
    let res = s.run("identify", &json!({"lon": 0.0, "lat": lat, "tolerancePx": 10, "mode": "visible"})).unwrap();
    assert_eq!(res["tileLayer"], "adjacent", "{res}");
    assert_eq!(res["attributes"]["name"], "edge", "{res}");
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].text, expected);
    assert!(notices[0].loss().is_none(), "{:?}", notices[0]);
    assert!(!notices[0].error, "{:?}", notices[0]);

    // Zero tolerance on the tile boundary (lon 0 is the western edge of corrupt tile 1/1/0):
    // still checks that tile and emits its read-error notice.
    let mark = s.notice_mark();
    let zero = s.run("identify", &json!({"lon": 0.0, "lat": lat, "tolerancePx": 0, "mode": "visible"})).unwrap();
    assert!(zero.is_null(), "{zero}");
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].text, expected);

    // Well inside the good tile (corrupt neighbour outside tolerance box): no notice.
    let mark = s.notice_mark();
    let clean = s.run("identify", &json!({"lon": -90.0, "lat": lat, "tolerancePx": 10, "mode": "visible"})).unwrap();
    assert!(clean.is_null(), "{clean}");
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));

    rustgis_data::mbtiles::close(&path);
    let _ = std::fs::remove_dir_all(dir);
}

/// In visible mode, an upper vector tile layer that fills the 100-feature identify limit still
/// lets a corrupt lower vector tile layer emit its read-error notice; topmost mode still stops at
/// the upper layer (#4589).
#[test]
fn identify_notes_corrupt_lower_layer_after_upper_layer_fills_limit() {
    use rustgis_engine::render::rustgis_tiles::mvt;
    let dir = std::env::temp_dir().join(format!("rustgis-identify-limit-tile-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write_mbtiles = |name: &str, tile_bytes: &[u8]| {
        let path = dir.join(format!("{name}.mbtiles"));
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE metadata (name text, value text);
             CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
             INSERT INTO metadata VALUES ('format', 'pbf'), ('minzoom', '0'), ('maxzoom', '0'),
                 ('json', '{\"vector_layers\":[{\"id\":\"pts\"}]}');",
        )
        .unwrap();
        c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [tile_bytes]).unwrap();
        path
    };
    let limit = 100;
    let upper_tile = mvt::encode(&mvt::Tile {
        layers: vec![mvt::Layer {
            name: "pts".into(),
            extent: 4096,
            features: (0..limit)
                .map(|i| mvt::Feature {
                    id: Some(i as u64 + 1),
                    kind: mvt::GeomKind::Point,
                    geometry: vec![vec![[2048.0, 2048.0]]],
                    props: vec![("name".into(), mvt::Value::String(format!("p{i}")))],
                })
                .collect(),
        }],
    });
    let upper_path = write_mbtiles("upper", &upper_tile);
    let lower_path = write_mbtiles("lower", &[0u8; 64]);
    let zoom0 = 2.0 * 20_037_508.342_789_244 / 256.0;

    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": lower_path.display().to_string(), "name": "lower"})).unwrap();
    s.run("layer.addData", &json!({"path": upper_path.display().to_string(), "name": "upper"})).unwrap();
    if s.map().tiles[s.map().tiles_in_draw_order()[0]].name != "upper" {
        s.map_mut().tiles.reverse();
    }
    assert_eq!(s.map().tiles[s.map().tiles_in_draw_order()[0]].name, "upper");
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = zoom0;
    s.run("share.exportMap", &json!({"path": dir.join("limit.png").display().to_string()})).unwrap();

    let expected = "lower: 1 tile near the point couldn't be read (malformed field key), so features there may be missing";
    let mark = s.notice_mark();
    let res = s.run("identify", &json!({"lon": 0.0, "lat": 0.0, "tolerancePx": 10, "mode": "visible"})).unwrap();
    let results = res["results"].as_array().expect("visible mode lists all 100 features");
    assert_eq!(results.len(), limit);
    assert!(results.iter().all(|r| r["tileLayer"] == "upper"), "{results:?}");
    let notices = s.notices_since(mark);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].text, expected);
    assert!(notices[0].loss().is_none(), "{:?}", notices[0]);
    assert!(!notices[0].error, "{:?}", notices[0]);

    // Topmost stops at "upper" once it finds features, so "lower" is not checked.
    let mark = s.notice_mark();
    let top = s.run("identify", &json!({"lon": 0.0, "lat": 0.0, "tolerancePx": 10, "mode": "topmost"})).unwrap();
    let top_results = top["results"].as_array().expect("topmost mode lists upper's 100 features");
    assert_eq!(top_results.len(), limit);
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));

    rustgis_data::mbtiles::close(&upper_path);
    rustgis_data::mbtiles::close(&lower_path);
    let _ = std::fs::remove_dir_all(dir);
}

/// A vector tile archive draws shapes, not pictures: once it's read, `map.setTiles` refuses a
/// resampling it would ignore; one that can't be read says so, and a local picture archive takes
/// it as it's added (#2804).
#[test]
fn a_vector_archive_refuses_resampling() {
    use rustgis_engine::render::rustgis_tiles::{mvt, pmtiles};
    let road =
        mvt::Feature { id: None, kind: mvt::GeomKind::LineString, geometry: vec![vec![[0.0, 2048.0], [4096.0, 2048.0]]], props: vec![] };
    let tile = mvt::encode(&mvt::Tile { layers: vec![mvt::Layer { name: "roads".into(), extent: 4096, features: vec![road] }] });
    let new = pmtiles::NewArchive {
        tile_type: pmtiles::TileType::Mvt,
        gzipped_tiles: false,
        bounds: [-180.0, -85.0, 180.0, 85.0],
        metadata: json!({"vector_layers": [{"id": "roads"}]}),
    };
    let dir = std::env::temp_dir().join(format!("rustgis-vector-resampling-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("roads.pmtiles");
    std::fs::write(&path, pmtiles::write(vec![(0, 0, 0, tile)], &new).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    // The archive's header arrives in the background.
    for _ in 0..500 {
        if s.run("map.tiles", &json!({})).unwrap()[0].get("sourceLayers").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the archive's header is read on another thread
    }
    let err = s.run("map.setTiles", &json!({"index": 0, "resampling": "nearest"})).unwrap_err();
    assert!(err.contains("picture tiles"), "{err}");
    assert_eq!(s.map().tiles[0].resampling, rustgis_map::raster::Resampling::Bilinear);
    // One that can't be read says so.
    let missing = dir.join("missing.pmtiles").display().to_string();
    let err = s.run("map.addTiles", &json!({"url": missing, "kind": "pmtiles", "resampling": "nearest"})).unwrap_err();
    assert!(err.contains("couldn't be read"), "{err}");
    // A local archive of pictures takes it as it's added: its header is read first.
    let png = {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(4, 4, image::Rgba([90, 120, 60, 255])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    };
    let pictures = pmtiles::NewArchive {
        tile_type: pmtiles::TileType::Png,
        gzipped_tiles: false,
        bounds: [-180.0, -85.0, 180.0, 85.0],
        metadata: json!({}),
    };
    let imagery = dir.join("imagery.pmtiles");
    std::fs::write(&imagery, pmtiles::write(vec![(0, 0, 0, png)], &pictures).unwrap()).unwrap();
    let url = imagery.display().to_string();
    s.run("map.addTiles", &json!({"url": url, "kind": "pmtiles", "resampling": "nearest"})).unwrap();
    assert_eq!(s.map().tiles[0].resampling, rustgis_map::raster::Resampling::Nearest);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A vector archive's source layers are listed by `map.tiles`; one switched off with
/// `map.setTiles {hiddenLayers}` isn't identified, the setting undoes and is kept with the project,
/// and a bad list is refused without changing anything.
#[test]
fn tile_source_layers_can_be_hidden() {
    use rustgis_engine::render::rustgis_tiles::{mvt, pmtiles};
    let feature = |kind, geometry: Vec<Vec<[f32; 2]>>, name: &str| mvt::Feature {
        id: None,
        kind,
        geometry,
        props: vec![("name".into(), mvt::Value::String(name.into()))],
    };
    let park = feature(
        mvt::GeomKind::Polygon,
        vec![vec![[1024.0, 1024.0], [3072.0, 1024.0], [3072.0, 3072.0], [1024.0, 3072.0], [1024.0, 1024.0]]],
        "Central",
    );
    // Across the park, through the middle of the world.
    let road = feature(mvt::GeomKind::LineString, vec![vec![[0.0, 2048.0], [4096.0, 2048.0]]], "Equator Road");
    let layer = |name: &str, f| mvt::Layer { name: name.into(), extent: 4096, features: vec![f] };
    let tile = mvt::encode(&mvt::Tile { layers: vec![layer("parks", park), layer("roads", road)] });
    let new = pmtiles::NewArchive {
        tile_type: pmtiles::TileType::Mvt,
        gzipped_tiles: false,
        bounds: [-180.0, -85.0, 180.0, 85.0],
        // Names no tile layer keeps (empty, too long) and repeats don't use up the 256 listed, nor
        // push `roads` out of the archive's look: it is listed, drawn, identified and hidden.
        metadata: json!({"vector_layers": std::iter::repeat_n(json!({"id": "parks"}), 300)
            .chain((0..300).map(|i| json!({"id": format!("{}{i}", "x".repeat(300))})))
            .chain([json!({"id": ""}), json!({"id": "roads"})])
            .collect::<Vec<_>>()}),
    };
    let dir = std::env::temp_dir().join(format!("rustgis-tile-source-layers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("city.pmtiles");
    std::fs::write(&path, pmtiles::write(vec![(0, 0, 0, tile)], &new).unwrap()).unwrap();

    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    s.map_mut().camera.center = rustgis_geom::Coord::new(0.0, 0.0);
    s.map_mut().camera.res = 2.0 * 20_037_508.342_789_244 / 256.0;
    // The archive's header arrives in the background.
    let mut listed = Value::Null;
    for _ in 0..500 {
        listed = s.run("map.tiles", &json!({})).unwrap()[0].clone();
        if listed.get("sourceLayers").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for tile source metadata
    }
    assert_eq!(listed["sourceLayers"], json!(["parks", "roads"]), "{listed}");
    assert!(listed.get("hiddenLayers").is_none());
    let found = |s: &mut Session| -> Vec<String> {
        // The tile arrives in the background too.
        for _ in 0..500 {
            let r = s.run("identify", &json!({"lon": 1.0, "lat": 0.0, "mode": "visible"})).unwrap();
            if !r.is_null() {
                let mut names: Vec<String> =
                    r["results"].as_array().unwrap().iter().map(|x| x["sourceLayer"].as_str().unwrap_or_default().to_string()).collect();
                names.sort();
                return names;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: legacy polling for visible tile source names
        }
        Vec::new()
    };
    assert_eq!(found(&mut s), ["parks", "roads"]);
    s.run("map.setTiles", &json!({"index": 0, "hiddenLayers": ["parks"]})).unwrap();
    assert_eq!(s.map().tiles[0].hidden_layers, ["parks"]);
    assert_eq!(s.run("map.tiles", &json!({})).unwrap()[0]["hiddenLayers"], json!(["parks"]));
    assert_eq!(found(&mut s), ["roads"]);
    // Undone, the park is back; redone, it's hidden again.
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.map().tiles[0].hidden_layers.is_empty());
    assert_eq!(found(&mut s), ["parks", "roads"]);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(found(&mut s), ["roads"]);
    // Kept with the project.
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains(r#""hiddenLayers":["parks"]"#), "{text}");
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(reopened.map().tiles[0].hidden_layers, ["parks"]);
    // A damaged entry in a project is dropped, not fatal.
    let damaged = text.replace(r#""hiddenLayers":["parks"]"#, r#""hiddenLayers":[3,"parks",""]"#);
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text": damaged})).unwrap();
    assert_eq!(reopened.map().tiles[0].hidden_layers, ["parks"]);
    // Repeats don't use up the cap: each name counts once.
    let repeated = format!(r#""hiddenLayers":[{}"roads"]"#, r#""parks","#.repeat(300));
    let mut reopened = new_session(Project::default());
    reopened.run("project.openText", &json!({"text": text.replace(r#""hiddenLayers":["parks"]"#, &repeated)})).unwrap();
    assert_eq!(reopened.map().tiles[0].hidden_layers, ["parks", "roads"]);
    // Bad lists, and a raster layer's, are refused and change nothing.
    let too_many: Vec<String> = (0..=rustgis_map::tiles::MAX_SOURCE_LAYERS).map(|i| format!("l{i}")).collect();
    for bad in [json!("parks"), json!([1]), json!({"parks": true}), json!(too_many)] {
        assert!(s.run("map.setTiles", &json!({"index": 0, "hiddenLayers": bad, "opacity": 0.5})).is_err(), "{bad}");
    }
    assert_eq!((s.map().tiles[0].hidden_layers.clone(), s.map().tiles[0].opacity), (vec!["parks".to_string()], 1.0));
    s.run("map.addTiles", &json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Imagery"})).unwrap();
    assert!(s.run("map.setTiles", &json!({"name": "Imagery", "hiddenLayers": ["parks"]})).is_err());
    // Each name once; null shows them all again.
    s.run("map.setTiles", &json!({"name": "city", "hiddenLayers": ["roads", "parks", "roads"]})).unwrap();
    let city = s.map().tiles.iter().position(|t| t.name == "city").unwrap();
    assert_eq!(s.map().tiles[city].hidden_layers, ["parks", "roads"]);
    s.run("map.setTiles", &json!({"name": "city", "hiddenLayers": null})).unwrap();
    assert!(s.map().tiles[city].hidden_layers.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn explicit_tile_bounds_are_rejected_without_replacing_the_layer() {
    let mut s = new_session(Project::default());
    let url = "https://tiles.example.com/{z}/{x}/{y}.png";
    s.run("map.addTiles", &json!({"url": url, "name": "Coverage", "bounds": [5, 45, 15, 55]})).unwrap();
    let before = serde_json::to_value(&s.project).unwrap();
    for bounds in [
        json!([20, 0, 10, 10]),
        json!([0, 20, 10, 10]),
        json!([10, 0, 10, 10]),
        json!([0, 10, 10, 10]),
        json!([-181, 0, 10, 10]),
        json!([0, 0, 181, 10]),
        json!([0, -91, 10, 10]),
        json!([0, 0, 10, 91]),
        json!([0, 0, 1e300, 10]),
        json!([0, 0, 10]),
        json!([0, "south", 10, 10]),
        json!("not bounds"),
    ] {
        let r = s.run("map.addTiles", &json!({"url": url, "name": "Coverage", "bounds": bounds, "replace": true}));
        assert!(r.is_err(), "{bounds}: {r:?}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{bounds}");
    }
    let r = s.run("map.zoomToTiles", &json!({"name": "Coverage"})).unwrap();
    assert_eq!(r["bounds"], json!([5.0, 45.0, 15.0, 55.0]));
}

/// Bad optional coverage must not prevent loading the tiles or the rest of the project.
#[test]
fn malformed_saved_tile_bounds_do_not_prevent_opening_the_project() {
    let mut s = world();
    let url = "https://tiles.example.com/{z}/{x}/{y}.png";
    s.run("map.addTiles", &json!({"url": url, "name": "Coverage", "bounds": [5, 45, 15, 55], "opacity": 0.5})).unwrap();
    s.run("map.addTiles", &json!({"url": "https://other.example.com/{z}/{x}/{y}.png", "name": "Valid", "bounds": [1, 2, 3, 4]})).unwrap();
    let mut project = serde_json::to_value(&s.project).unwrap();
    let coverage = project["maps"][0]["tiles"].as_array().unwrap().iter().position(|t| t["name"] == "Coverage").unwrap();
    for bounds in [
        json!([0, 0, 10]),
        json!([0, 0, 10, 10, 20]),
        json!([0, "south", 10, 10]),
        json!([0, {"nested": [1, 2]}, 10, 10]),
        json!([[0], 0, 10, 10]),
        json!([]),
        json!({"nested": [1, 2]}),
        json!("x"),
        json!(true),
        json!(42),
        Value::Null,
        json!([20, 0, 10, 10]),
    ] {
        project["maps"][0]["tiles"][coverage]["bounds"] = bounds.clone();
        let loaded = Project::from_json(&project.to_string()).unwrap_or_else(|e| panic!("{bounds}: {e}"));
        let tile = loaded.map().tiles.iter().find(|t| t.name == "Coverage").unwrap();
        assert_eq!(tile.bounds, None, "{bounds}");
        assert_eq!((tile.url.as_str(), tile.opacity, tile.visible), (url, 0.5, true), "{bounds}");
        assert_eq!(loaded.map().tiles.iter().find(|t| t.name == "Valid").unwrap().bounds, Some([1.0, 2.0, 3.0, 4.0]));
        assert_eq!(
            loaded.map().layer_by_name("Countries").unwrap().dataset.features.len(),
            s.map().layer_by_name("Countries").unwrap().dataset.features.len()
        );
    }
    project["maps"][0]["tiles"][coverage].as_object_mut().unwrap().remove("bounds");
    let loaded = Project::from_json(&project.to_string()).unwrap();
    assert_eq!(loaded.map().tiles.iter().find(|t| t.name == "Coverage").unwrap().bounds, None);
}

/// An MBTiles archive added frames the map on its metadata bounds, as a PMTiles archive does, over
/// a map that already holds content too, unless it covers the whole world; Zoom To Tile Layer goes
/// there again and `"zoom"` is ignored, as it is for PMTiles.
#[test]
fn mbtiles_archives_frame_the_map_on_their_bounds() {
    use base64::Engine;
    let dir = std::env::temp_dir().join(format!("rustgis-mbtiles-frame-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut red = tiny_skia::Pixmap::new(256, 256).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let png = red.encode_png().unwrap();
    let write = |name: &str, bounds: Option<&str>| {
        let path = dir.join(name);
        let _ = std::fs::remove_file(&path);
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);",
        )
        .unwrap();
        c.execute("INSERT INTO metadata VALUES ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0')", []).unwrap();
        if let Some(b) = bounds {
            c.execute("INSERT INTO metadata VALUES ('bounds', ?1)", [b]).unwrap();
        }
        c.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [png.as_slice()]).unwrap();
        drop(c);
        path.display().to_string()
    };
    let center = |s: &Session| rustgis_geom::merc_to_lonlat(s.map().camera.center);
    let near_iceland = |s: &Session| {
        let c = center(s);
        assert!((c.x + 19.0).abs() < 0.5 && (c.y - 65.0).abs() < 1.5, "{c:?}");
    };
    let iceland = write("iceland.mbtiles", Some("-24.5,63.3,-13.5,66.6"));

    // Added as data on an empty map: framed on its bounds straight away (read natively).
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": iceland})).unwrap();
    assert!(s.style_view.is_none());
    near_iceland(&s);

    // A locked archive must not hold the UI thread: frame it after its metadata becomes ready.
    let locked = write("locked.mbtiles", Some("-24.5,63.3,-13.5,66.6"));
    let connection = rusqlite::Connection::open(&locked).unwrap();
    connection.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let mut delayed = new_session(Project::default());
    let start = std::time::Instant::now();
    let result = delayed.run("map.addTiles", &json!({"url":locked,"kind":"mbtiles"})).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "metadata wait exceeded its one-second bound");
    assert_eq!(result["zoomed"], false);
    assert!(delayed.style_view.is_some());
    delayed.run("map.setTiles", &json!({"index":0,"opacity":0.5,"visible":false,"rename":"Renamed archive","move":"bottom"})).unwrap();
    connection.execute_batch("ROLLBACK").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while delayed.style_view.is_some() {
        assert!(std::time::Instant::now() < deadline, "metadata never became ready");
        delayed.follow_style_view();
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for delayed archive framing
    }
    near_iceland(&delayed);

    // Switching to a duplicate with equal tiles and camera cannot consume the original's request.
    let copied = write("copied.mbtiles", Some("-24.5,63.3,-13.5,66.6"));
    let connection = rusqlite::Connection::open(&copied).unwrap();
    connection.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let mut switched = new_session(Project::default());
    switched.run("map.addTiles", &json!({"url":copied,"kind":"mbtiles"})).unwrap();
    assert!(switched.style_view.is_some());
    switched.run("map.duplicate", &json!({"name":"Copy"})).unwrap();
    let camera = switched.map().camera;
    // A catalog replacement of the same archive must not inherit an ID-less framing request.
    let mut catalog = new_session(Project::default());
    catalog.run("map.addTiles", &json!({"url":copied,"kind":"mbtiles"})).unwrap();
    assert!(catalog.style_view.is_some());
    catalog.run("map.addTiles", &json!({"url":copied,"kind":"mbtiles","id":"catalog-archive"})).unwrap();
    let catalog_camera = catalog.map().camera;
    connection.execute_batch("ROLLBACK").unwrap();
    assert!(!catalog.follow_style_view());
    assert!(catalog.style_view.is_none());
    assert_eq!(catalog.map().camera, catalog_camera);
    assert!(!switched.follow_style_view());
    assert!(switched.style_view.is_none());
    assert_eq!(switched.map().camera, camera);

    // A full metadata gate defers the ninth archive rather than losing its framing request.
    let mut locks = Vec::new();
    let mut saturated = String::new();
    for i in 0..9 {
        let path = write(&format!("busy-{i}.mbtiles"), Some("-24.5,63.3,-13.5,66.6"));
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(rustgis_render::rustgis_tiles::mbtiles::info_ready(&path, web_time::Duration::ZERO).unwrap().is_none());
        locks.push(conn);
        saturated = path;
    }
    let mut queued = new_session(Project::default());
    let result = queued.run("map.addTiles", &json!({"url": saturated, "kind":"mbtiles"})).unwrap();
    assert_eq!(result["zoomed"], false);
    assert!(queued.style_view.is_some());
    for conn in locks {
        conn.execute_batch("ROLLBACK").unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while queued.style_view.is_some() {
        assert!(std::time::Instant::now() < deadline, "queued archive never framed after capacity became available");
        queued.follow_style_view();
        std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: legacy polling for queued archive framing
    }
    near_iceland(&queued);

    // A newer requested view wins; the earlier slow archive must not move the camera later.
    let older = write("older.mbtiles", Some("-24.5,63.3,-13.5,66.6"));
    let conn = rusqlite::Connection::open(&older).unwrap();
    conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let mut latest = new_session(Project::default());
    let start = std::time::Instant::now();
    latest.run("layer.addData", &json!({"path":older})).unwrap();
    assert!(start.elapsed() < std::time::Duration::from_secs(2), "local Add Data shares the one-second header budget");
    assert!(latest.style_view.is_some());
    let newer = write("newer.mbtiles", Some("130,30,145,45"));
    latest.run("map.addTiles", &json!({"url":newer,"kind":"mbtiles"})).unwrap();
    let chosen = latest.map().camera;
    assert!(center(&latest).x > 130.0);
    conn.execute_batch("ROLLBACK").unwrap();
    latest.follow_style_view();
    assert!(latest.style_view.is_none());
    assert_eq!(latest.map().camera, chosen);

    // Over a map that holds content, the archive is still framed (see `follow_style_view`).
    let mut w = world();
    w.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    w.run("layer.addData", &json!({"path": iceland})).unwrap();
    near_iceland(&w);

    // The added base archive owns its framing, not an earlier same-URL overlay's bounds.
    w.run("map.addTiles", &json!({"url": iceland, "kind":"mbtiles", "overlay":true, "name":"Other look", "bounds":[130,30,145,45]}))
        .unwrap();
    w.run("layer.addData", &json!({"path":iceland})).unwrap();
    near_iceland(&w);

    // An archive decides for itself: `"zoom": false` doesn't stop it (documented in layer.addUrl).
    s.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    s.run("layer.addData", &json!({"path": iceland, "zoom": false})).unwrap();
    near_iceland(&s);

    // Zoom To Tile Layer reads the same metadata.
    s.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
    let r = s.run("map.zoomToTiles", &json!({"name": "iceland"})).unwrap();
    assert_eq!(r["bounds"][0].as_f64().map(|w| (w + 24.5).abs() < 1e-6), Some(true), "{r}");
    near_iceland(&s);

    // An upload's bytes are framed too.
    let b64 = base64::engine::general_purpose::STANDARD.encode(std::fs::read(dir.join("iceland.mbtiles")).unwrap());
    let mut u = new_session(Project::default());
    u.run("layer.addDataBytes", &json!({"fileName": "uploaded.mbtiles", "data": b64})).unwrap();
    near_iceland(&u);

    // The download result reports the archive's actual framing instead of looking only for feature layers.
    let mut downloaded = new_session(Project::default());
    let id = downloaded.download_started();
    assert!(downloaded.download_landed(id, std::fs::read(&iceland).unwrap()));
    let result =
        downloaded.run("layer.addDownload", &json!({"id": id, "url": "https://example.org/iceland.mbtiles", "zoom": true})).unwrap();
    near_iceland(&downloaded);
    assert_eq!(result["zoomed"], true);

    // A world archive, or one with no bounds, leaves the map where it is.
    for (name, bounds) in [("world.mbtiles", Some("-180,-85,180,85")), ("bare.mbtiles", None)] {
        let p = write(name, bounds);
        let mut w = new_session(Project::default());
        w.run("map.zoomToExtent", &json!({"extent": [0.0, 0.0, 10.0, 10.0]})).unwrap();
        let before = w.map().camera;
        let result = w.run("layer.addData", &json!({"path": p})).unwrap();
        assert_eq!(result["zoomed"], false, "{name}");
        assert_eq!(w.map().camera, before, "{name}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Delimited text in a projected system, by path, text and upload; WKT columns; bad options.
#[test]
fn delimited_text_with_a_coordinate_system() {
    use base64::Engine;
    let dir = std::env::temp_dir().join(format!("rustgis-csv-crs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("parks.tsv");
    std::fs::write(&path, "name\tX\tY\nCentral Park\t992000\t220000\n").unwrap();
    let p = path.display().to_string();
    let near_nyc = |s: &Session, id: &Value| {
        let e = s.map().layer(id.as_u64().unwrap() as u32).unwrap().extent();
        assert!((e.min_x + 73.96).abs() < 0.05 && (e.min_y - 40.78).abs() < 0.05, "{e:?}");
    };
    let mut s = new_session(Project::default());
    let r = s.run("layer.addData", &json!({"path": p, "crs": "EPSG:2263"})).unwrap();
    near_nyc(&s, &r["layer"]);
    let text = "id;east;north\n1;992000;220000\n";
    let r = s.run("layer.addDataText", &json!({"fileName": "a.csv", "text": text, "x": "east", "y": "north", "crs": "2263"})).unwrap();
    near_nyc(&s, &r["layer"]);
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let r = s
        .run("layer.addDataBytes", &json!({"fileName": "b.csv", "data": b64, "x": "east", "y": "north", "crs": "EPSG:2263", "name": "Up"}))
        .unwrap();
    near_nyc(&s, &r["layer"]);
    assert!(s.map().layer_by_name("Up").is_some());
    // Without options a WKT column is found; with a SRID it is placed.
    let r = s.run("layer.addDataText", &json!({"fileName": "w.csv", "text": "wkt,n\n\"SRID=2263;POINT (992000 220000)\",1\n"})).unwrap();
    near_nyc(&s, &r["layer"]);
    for (bad, why) in [
        (json!({"crs": "nowhere"}), "unknown system"),
        (json!({"x": "missing", "y": "north"}), "missing column"),
        (json!({"x": "east"}), "x without y"),
        (json!({"delimiter": ";;"}), "two-character delimiter"),
    ] {
        let mut q = json!({"fileName": "a.csv", "text": text});
        for (k, v) in bad.as_object().unwrap() {
            q[k] = v.clone();
        }
        assert!(s.run("layer.addDataText", &q).is_err(), "{why}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Where a command may not download itself (the browser), `layer.addUrl` leaves its request for
/// the front end: once per request, a few at a time (the next is refused, never one silently
/// dropped after it was promised), and taken once.
#[test]
fn url_requests_wait_for_the_front_end() {
    let mut s = new_session(Project::default());
    let p = json!({"url": "https://x.org/a.geojson", "name": "A", "zoom": true});
    assert_eq!(s.request_url(&p), Ok(json!({"pending": true, "url": "https://x.org/a.geojson"})));
    assert!(s.request_url(&p).is_ok());
    assert!(s.request_url(&json!({"url": "https://x.org/b.geojson"})).is_ok());
    // The same address read another way is another layer.
    assert!(s.request_url(&json!({"url": "https://x.org/a.geojson", "name": "A2"})).is_ok());
    let taken = s.take_url_requests();
    assert_eq!(taken.len(), 3, "the same request once");
    assert_eq!((taken[0].params()["name"].as_str(), taken[0].params()["zoom"].as_bool()), (Some("A"), Some(true)));
    assert_eq!(taken[1].params()["url"], "https://x.org/b.geojson");
    assert_eq!((taken[2].params()["url"].as_str(), taken[2].params()["name"].as_str()), (Some("https://x.org/a.geojson"), Some("A2")));
    assert!(s.take_url_requests().is_empty());
    drop(taken); // Abandoned opaque requests release their bounded unclaimed authority.
    for i in 0..16 {
        assert!(s.request_url(&json!({"url": format!("https://x.org/{i}")})).is_ok(), "{i}");
    }
    let refused = s.request_url(&json!({"url": "https://x.org/16"})).unwrap_err();
    assert!(refused.contains("16 downloads are already waiting"), "{refused}");
    assert!(s.request_url(&json!({"url": "https://x.org/3"})).is_ok(), "one already waiting is fine");
    let taken = s.take_url_requests();
    assert_eq!(taken.len(), 16, "a few at a time");
    assert_eq!(
        (taken[0].params()["url"].as_str(), taken[15].params()["url"].as_str()),
        (Some("https://x.org/0"), Some("https://x.org/15"))
    );
    drop(taken);
    assert!(s.request_url(&json!({"url": "https://x.org/16"})).is_ok(), "room again once abandoned");
}

#[test]
fn url_validation_keeps_its_reason_without_unescaped_query_tails() {
    let mut s = new_session(Project::default());
    for suffix in ["?token=hidden hidden-tail", "?%2574oken=hidden hidden-tail", "?custom=hidden hidden-tail", "#hidden hidden-tail"] {
        let url = format!("https://validation.example/data.tif{suffix}");
        let mark = s.notice_mark();
        let error = s.run("layer.addUrl", &json!({"url":url, "cellSize":10})).unwrap_err();
        assert!(error.contains("\"cellSize\" goes with \"bbox\""), "{error}");
        assert!(!error.contains("hidden"), "{error}");
        let notice = s.notices_since(mark).last().unwrap().text.clone();
        assert!(notice.contains("\"cellSize\" goes with \"bbox\"") && !notice.contains("hidden"), "{notice}");
        let clean = Session::redacted(&Session::redacted(&error).into_string());
        assert!(clean.as_str().contains("\"cellSize\" goes with \"bbox\"") && !clean.as_str().contains("hidden"), "{clean:?}");
    }
    let report = s.diagnostics.report(rustgis_data::diagnostics::Filter::All);
    assert!(report.contains("\"cellSize\" goes with \"bbox\"") && !report.contains("hidden"), "{report}");
}

/// A service's features keep the address they came from, and Copy Path gives it without its key.
#[test]
fn a_service_layers_address_is_copied_without_its_key() {
    let mut s = new_session(Project::default());
    let id = s.download_started();
    assert!(s.download_landed(id, br#"{"type": "Point", "coordinates": [1, 2]}"#.to_vec()));
    let url = "https://x.org/collections/a/items?f=json&api_key=SECRET";
    let r = s.run("layer.addDownload", &json!({"id": id, "url": url, "name": "Api", "service": true})).unwrap();
    let layer = r["layer"].as_u64().or_else(|| r["layers"][0].as_u64()).unwrap() as u32;
    assert_eq!(s.map().layer(layer).and_then(|l| l.dataset.source.as_deref()), Some(url));
    let mark = s.notice_mark();
    let copied = s.run("layer.copyPath", &json!({"layer": layer})).unwrap();
    let text = copied["text"].as_str().unwrap();
    assert!(text.starts_with("https://x.org/collections/a/items?") && !text.contains("SECRET"), "{text}");
    let said = |s: &Session| s.notices_since(mark).iter().filter(|n| n.text.contains("leaves out part")).count();
    assert_eq!(said(&s), 1, "the copied address says what it left out");
    // An address with nothing secret in it is copied as it is, with no notice.
    let id = s.download_started();
    assert!(s.download_landed(id, br#"{"type": "Point", "coordinates": [1, 2]}"#.to_vec()));
    let plain = "https://x.org/collections/b/items?f=json";
    let r = s.run("layer.addDownload", &json!({"id": id, "url": plain, "name": "Plain", "service": true})).unwrap();
    let layer = r["layer"].as_u64().or_else(|| r["layers"][0].as_u64()).unwrap() as u32;
    let mark = s.notice_mark();
    let copied = s.run("layer.copyPath", &json!({"layer": layer})).unwrap();
    assert_eq!(copied["text"], plain);
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("leaves out")), "{:?}", s.notices_since(mark));
}

/// The app's downloads land in the project they were started for, as bytes (no base64); one
/// whose project was closed meanwhile is dropped.
#[test]
fn downloads_land_in_their_own_project() {
    let mut s = new_session(Project::default());
    let id = s.download_started();
    assert!(s.download_landed(id, br#"{"type": "Point", "coordinates": [1, 2]}"#.to_vec()));
    let r = s.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/api?f=json", "name": "Api"})).unwrap();
    assert_eq!(r["features"], 1);
    assert!(s.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/a.geojson"})).is_err(), "used once");
    let late = s.download_started();
    s.run("project.new", &json!({})).unwrap();
    let notice_mark = s.notice_mark();
    assert!(!s.download_landed(late, b"{}".to_vec()), "another project is open now");
    assert!(s.notices_since(notice_mark).is_empty(), "a normal dropped download leaves its informational notice to the UI");
    let failed = s.download_started();
    s.download_failed(failed);
    let notice_mark = s.notice_mark();
    assert!(!s.download_landed(failed, b"{}".to_vec()));
    assert!(s.notices_since(notice_mark).is_empty(), "an already failed request is not a new delivery error");
    // A link's first file zooms the map to it, whatever the map held.
    let mut w = world();
    let id = w.download_started();
    assert!(w.download_landed(id, br#"{"type": "Point", "coordinates": [151.2, -33.9]}"#.to_vec()));
    w.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/sydney.geojson", "zoom": true})).unwrap();
    let c = rustgis_geom::merc_to_lonlat(w.map().camera.center);
    assert!((c.x - 151.2).abs() < 0.5 && (c.y + 33.9).abs() < 0.5, "{c:?}");
    // A file of several layers (a GPX's waypoints and track): the map frames them all.
    let gpx = br#"<gpx version="1.1" creator="t" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="10" lon="10"/><trk><trkseg><trkpt lat="20" lon="30"/><trkpt lat="21" lon="31"/></trkseg></trk></gpx>"#;
    let id = w.download_started();
    assert!(w.download_landed(id, gpx.to_vec()));
    let r = w.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/trip.gpx", "zoom": true})).unwrap();
    assert_eq!(r["zoomed"], true, "{r}");
    let c = rustgis_geom::merc_to_lonlat(w.map().camera.center);
    assert!(c.x > 15.0 && c.x < 26.0 && c.y > 10.0 && c.y < 21.0, "{c:?}");
    // Without "zoom" the map stays where it is.
    let id = w.download_started();
    assert!(w.download_landed(id, br#"{"type": "Point", "coordinates": [-70, -40]}"#.to_vec()));
    let r = w.run("layer.addDownload", &json!({"id": id, "url": "https://x.org/far.geojson"})).unwrap();
    assert!(r.get("zoomed").is_none());
    assert_eq!(rustgis_geom::merc_to_lonlat(w.map().camera.center), c);
}

/// Spreadsheets, GeoRSS, LandXML and encoded polylines through the commands.
#[test]
fn spreadsheets_feeds_landxml_and_polylines() {
    use base64::Engine;
    let dir = std::env::temp_dir().join(format!("rustgis-more-formats-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    // A workbook: the first sheet by default, another by "layer", with a coordinate system.
    let book = rustgis_data::sheets::xlsx(&[
        ("Places", &[&["name", "longitude", "latitude"], &["A", "10", "20"]]),
        ("Survey", &[&["id", "E", "N"], &["1", "992000", "220000"]]),
    ]);
    let path = dir.join("book.xlsx");
    std::fs::write(&path, &book).unwrap();
    let p = path.display().to_string();
    assert_eq!(s.run("info.fileLayers", &json!({"path": p})).unwrap()["layers"], json!(["Places", "Survey"]));
    let r = s.run("layer.addData", &json!({"path": p})).unwrap();
    assert_eq!(r["features"], 1);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&book);
    let r = s
        .run(
            "layer.addDataBytes",
            &json!({"fileName": "book.xlsx", "data": b64, "layer": "survey", "x": "E", "y": "N", "crs": "EPSG:2263"}),
        )
        .unwrap();
    let e = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap().extent();
    assert!((e.min_x + 73.96).abs() < 0.05, "{e:?}");
    assert!(s.run("layer.addData", &json!({"path": p, "layer": "nope"})).is_err());
    // Its columns, and a delimited file's, for Add Delimited Text.
    let c = s.run("info.fileColumns", &json!({"path": p, "layer": "Survey"})).unwrap();
    assert_eq!(c, json!({"columns": ["id", "E", "N"], "x": null, "y": null, "wkt": null, "delimiter": null}));
    let csv = dir.join("stops.csv");
    std::fs::write(&csv, "stop;Lon;Lat\nA;1;2\n").unwrap();
    let csv = csv.display().to_string();
    let c = s.run("info.fileColumns", &json!({"path": csv})).unwrap();
    assert_eq!(c, json!({"columns": ["stop", "Lon", "Lat"], "x": "Lon", "y": "Lat", "wkt": null, "delimiter": ";"}));
    let c = s.run("info.fileColumns", &json!({"path": csv, "delimiter": ","})).unwrap();
    assert_eq!(c["columns"], json!(["stop;Lon;Lat"]));
    assert!(s.run("info.fileColumns", &json!({"path": csv, "delimiter": ";;"})).is_err());
    assert!(s.run("info.fileColumns", &json!({"path": dir.join("missing.csv").display().to_string()})).is_err());
    // Only the start of delimited text is read: a character cut at its end isn't an error, and
    // bytes that aren't UTF-8 are read as Latin-1 (#1303), as the file is.
    let cut = rustgis_engine::cmd::layer::columns_of("t.csv", b"lon,lat,name\n1,2,\xc3", &json!({})).unwrap();
    assert_eq!(cut["x"], "lon");
    let latin1 = rustgis_engine::cmd::layer::columns_of("t.csv", b"lon;lat;munic\xedpio\n\xff;2;x\n", &json!({})).unwrap();
    assert_eq!(latin1["columns"], json!(["lon", "lat", "município"]));
    // A Latin-1 file with its x/y columns named, as a public source's CSV is added: read, with
    // a notice saying how.
    let cnes = dir.join("cnes.csv");
    std::fs::write(&cnes, b"NO_FANTASIA;NU_LATITUDE;NU_LONGITUDE\nPOSTO S\xc3O JOS\xc9;-5.09;-42.80\n").unwrap();
    s.notices.clear();
    let r = s
        .run("layer.addData", &json!({"path": cnes.display().to_string(), "x": "NU_LONGITUDE", "y": "NU_LATITUDE", "delimiter": ";"}))
        .unwrap();
    let l = s.map().layer(r["layer"].as_u64().unwrap() as u32).unwrap();
    assert_eq!(l.dataset.value(0, 0), &rustgis_data::Value::Text("POSTO SÃO JOSÉ".into()));
    assert!(s.notices.iter().any(|n| n.text.contains("Windows-1252")), "{:?}", s.notices);
    // A GeoRSS feed as plain .xml, by its contents.
    let feed = dir.join("quakes.xml");
    std::fs::write(&feed, r#"<rss xmlns:georss="http://www.georss.org/georss"><channel><item><title>Q</title><georss:point>45 -110</georss:point></item></channel></rss>"#).unwrap();
    s.run("layer.addData", &json!({"path": feed.display().to_string()})).unwrap();
    assert!(s.map().layer_by_name("quakes points").is_some());
    // LandXML without a coordinate system, given one.
    let lx = dir.join("site.landxml");
    std::fs::write(&lx, r#"<LandXML><CgPoints><CgPoint name="1">4649776 500000</CgPoint></CgPoints></LandXML>"#).unwrap();
    s.run("layer.addData", &json!({"path": lx.display().to_string(), "crs": "EPSG:32633"})).unwrap();
    let e = s.map().layer_by_name("site points").unwrap().extent();
    assert!((e.min_x - 15.0).abs() < 1e-6, "{e:?}");
    // Encoded polylines.
    let r = s
        .run("layer.addEncodedPolyline", &json!({"polyline": ["_p~iF~ps|U_ulLnnqC", "_p~iF~ps|U_ulLnnqC_mqNvxq`@"], "name": "Routes"}))
        .unwrap();
    assert_eq!(r["features"], 2);
    for bad in [json!({}), json!({"polyline": "_p~iF"}), json!({"polyline": "_p~iF~ps|U"}), json!({"polyline": "x", "precision": 99})] {
        assert!(s.run("layer.addEncodedPolyline", &bad).is_err(), "{bad}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A raster GDAL reads, added with a coordinate system: the project names the file and the
/// choice, and opens it again after the conversion cache is cleared. (Runs where GDAL is.)
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn gdal_rasters_reopen_with_their_choices() {
    // Found as the app finds it (the PATH, or RUSTGIS_GDAL_BIN).
    if !rustgis_data::raster::gdal::test_runs().unwrap() {
        return;
    }
    let translate = rustgis_data::source::gdal::program("gdal_translate").unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-gdal-reopen-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let asc = dir.join("g.asc");
    // UTM 33N coordinates and no .prj: the file doesn't say its system.
    std::fs::write(&asc, "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 4649776\ncellsize 100\n1 2\n3 4\n").unwrap();
    let img = dir.join("g.img");
    if !std::process::Command::new(&translate).args(["-q", "-of", "HFA"]).arg(&asc).arg(&img).status().is_ok_and(|s| s.success()) {
        return;
    }
    let mut s = new_session(Project::default());
    let p = img.display().to_string();
    assert!(s.run("layer.addData", &json!({"path": p})).is_err(), "no coordinate system, not lon/lat");
    s.run("layer.addData", &json!({"path": p, "crs": "EPSG:32633"})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    assert!(text.contains("\"crs\":\"EPSG:32633\""), "the choice is saved");
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    let l = t.map().layers.iter().find(|l| l.is_raster()).unwrap();
    assert!(l.raster.as_ref().is_some_and(|r| r.data.is_some()), "read again from the file");
    let _ = std::fs::remove_dir_all(dir);
}

/// Two CityJSON types that read the same once cut to a layer name are listed under distinct names,
/// and picking either adds only its own layer (#1375).
#[test]
fn cityjson_types_cut_to_one_name_are_picked_apart() {
    // 64: the characters of a type a layer name keeps (`citymodel::MAX_TYPE_IN_NAME`).
    let long = "+".to_string() + &"A".repeat(64);
    let object = |ty: String| json!({"type": ty, "geometry": [{"type": "MultiSurface", "lod": "1", "boundaries": [[[0, 1, 2]]]}]});
    let model = json!({
        "type": "CityJSON",
        "version": "2.0",
        "transform": {"scale": [1.0, 1.0, 1.0], "translate": [0.0, 0.0, 0.0]},
        "metadata": {"referenceSystem": "https://www.opengis.net/def/crs/EPSG/0/4326"},
        "vertices": [[0, 0, 0], [1, 0, 0], [1, 1, 0]],
        "CityObjects": {"a": object(format!("{long}x")), "b": object(format!("{long}y"))},
    })
    .to_string();
    let cut: String = long.chars().take(64).collect();
    let dir = std::env::temp_dir().join(format!("rustgis-cityjson-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m.city.json");
    std::fs::write(&path, &model).unwrap();
    let mut s = new_session(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": path.display().to_string()})).unwrap();
    let (first, second) = (format!("m {cut}"), format!("m {cut} (2)"));
    assert_eq!(listed["layers"], json!([first, second]));
    for (want, ty) in [(&first, format!("{long}x")), (&second, format!("{long}y"))] {
        let mut s = new_session(Project::default());
        s.run("layer.addDataText", &json!({"fileName": "m.city.json", "text": model, "layer": want})).unwrap();
        let added: Vec<_> = s.map().layers.iter().map(|l| l.name.clone()).collect();
        assert_eq!(added, [want.as_str()]);
        let layer = s.map().layer_by_name(want).unwrap();
        let at = layer.dataset.field_index("type").unwrap();
        assert_eq!(layer.dataset.features[0].attrs[at], rustgis_data::Value::Text(ty));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A CityJSON model through Add Data: a `.city.json` adds every layer, with the coordinate system
/// given when it names none; a `.json` adds its first and says what else it holds. Asked to stream,
/// neither is taken for GeoJSON.
#[test]
fn cityjson_layers_and_the_coordinate_system_given() {
    let dir = std::env::temp_dir().join(format!("rustgis-cityjson-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let object = |ty: &str| json!({"type": ty, "geometry": [{"type": "MultiSurface", "lod": "1", "boundaries": [[[0, 1, 2]]]}]});
    let mut model = json!({
        "type": "CityJSON",
        "version": "2.0",
        "transform": {"scale": [1.0, 1.0, 1.0], "translate": [0.0, 0.0, 0.0]},
        "vertices": [[85000, 447000, 0], [85100, 447000, 0], [85100, 447100, 0]],
        "CityObjects": {"a": object("Bridge"), "b": object("Road")},
    });
    let city = dir.join("model.city.json");
    std::fs::write(&city, model.to_string()).unwrap();
    let path = city.display().to_string();

    let mut s = new_session(Project::default());
    let e = s.run("layer.addData", &json!({"path": path})).unwrap_err();
    assert!(e.contains("names no coordinate system") && e.contains("crs"), "{e}");
    assert!(s.map().layer_by_name("model Bridge").is_none(), "not placed by a guess");

    for stream in [false, true] {
        let mut s = new_session(Project::default());
        s.run("layer.addData", &json!({"path": path, "crs": "EPSG:28992", "stream": stream})).unwrap();
        assert!(s.map().layer_by_name("model Bridge").is_some() && s.map().layer_by_name("model Road").is_some());
    }

    model["metadata"] = json!({"referenceSystem": "https://www.opengis.net/def/crs/EPSG/0/7415"});
    let plain = dir.join("plain.json");
    std::fs::write(&plain, model.to_string()).unwrap();
    for stream in [false, true] {
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": plain.display().to_string(), "stream": stream})).unwrap();
        assert!(s.map().layer_by_name("plain Bridge").is_some() && s.map().layer_by_name("plain Road").is_none());
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("it also holds plain Road")), "{:?}", s.notices_since(mark));
    }

    // In the coordinate system given, a `.json` adds all its layers too, over the one it names.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": plain.display().to_string(), "crs": "EPSG:28992"})).unwrap();
    assert!(s.map().layer_by_name("plain Bridge").is_some() && s.map().layer_by_name("plain Road").is_some());

    // As text, the same: one picked says what the file as a whole says, though the first layer has
    // gone. A GeoJSON named .json with a coordinate system given is still read as GeoJSON.
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let params = json!({"fileName": "text.city.json", "text": model.to_string(), "crs": "EPSG:28992", "layer": "Road"});
    s.run("layer.addDataText", &params).unwrap();
    assert!(s.map().layer_by_name("text Road").is_some() && s.map().layer_by_name("text Bridge").is_none());
    model["CityObjects"]["c"] = json!({"type": "Bridge", "geometry": [{"type": "Blob", "boundaries": []}]});
    let params = json!({"fileName": "said.city.json", "text": model.to_string(), "crs": "EPSG:28992", "layer": "Road"});
    s.run("layer.addDataText", &params).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("unknown types")), "{:?}", s.notices_since(mark));
    // The first layer's own notice stays with it: a line whose heights were dropped isn't the Road's.
    model["CityObjects"]["c"] = json!({"type": "Alley", "geometry": [{"type": "MultiLineString", "boundaries": [[0, 1]]}]});
    model["vertices"] = json!([[85000, 447000, 0], [85100, 447000, 9], [85100, 447100, 0]]);
    let mark = s.notice_mark();
    let params = json!({"fileName": "own.city.json", "text": model.to_string(), "crs": "EPSG:28992", "layer": "Road"});
    s.run("layer.addDataText", &params).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("Z or M")), "{:?}", s.notices_since(mark));

    // Its layers can be listed in the coordinate system given.
    let mut s = new_session(Project::default());
    assert!(s.run("info.fileLayers", &json!({"path": path})).unwrap_err().contains("names no coordinate system"));
    let listed = s.run("info.fileLayers", &json!({"path": path, "crs": "EPSG:28992"})).unwrap();
    assert_eq!(listed["layers"], json!(["model Bridge", "model Road"]));
    // Named .json, as Add Data adds it; a GeoJSON beside it is still one layer.
    let listed = s.run("info.fileLayers", &json!({"path": plain.display().to_string(), "crs": "EPSG:28992"})).unwrap();
    assert_eq!(listed["layers"], json!(["plain Bridge", "plain Road"]));
    let geojson = dir.join("points.json");
    std::fs::write(&geojson, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
    let listed = s.run("info.fileLayers", &json!({"path": geojson.display().to_string(), "crs": "EPSG:28992"})).unwrap();
    assert_eq!(listed["count"], 1);

    // Uploaded as .json, with a layer picked: only that layer.
    use base64::Engine;
    let mut s = new_session(Project::default());
    let data = base64::engine::general_purpose::STANDARD.encode(std::fs::read(&plain).unwrap());
    s.run("layer.addDataBytes", &json!({"fileName": "up.json", "data": data, "crs": "EPSG:28992", "layer": "Road"})).unwrap();
    assert!(s.map().layer_by_name("up Road").is_some() && s.map().layer_by_name("up Bridge").is_none());

    // A layer picked from a `.json` that names its system, with no `crs`: that layer, by every route.
    let plain_text = std::fs::read_to_string(&plain).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": plain.display().to_string(), "layer": "Road"})).unwrap();
    assert!(s.map().layer_by_name("plain Road").is_some() && s.map().layer_by_name("plain Bridge").is_none());
    s.run("layer.addDataText", &json!({"fileName": "t.json", "text": plain_text, "layer": "Road"})).unwrap();
    assert!(s.map().layer_by_name("t Road").is_some() && s.map().layer_by_name("t Bridge").is_none());
    s.run("layer.addDataBytes", &json!({"fileName": "b.json", "data": data, "layer": "Road"})).unwrap();
    assert!(s.map().layer_by_name("b Road").is_some() && s.map().layer_by_name("b Bridge").is_none());
    assert!(s.run("layer.addData", &json!({"path": plain.display().to_string(), "layer": "Canal"})).unwrap_err().contains("no layer"));
    // Listed as they are added, with no crs: the names a layer is picked by.
    let listed = s.run("info.fileLayers", &json!({"path": plain.display().to_string()})).unwrap();
    assert_eq!(listed["layers"], json!(["plain Bridge", "plain Road"]));

    // Zipped: a layer picked says what the model says, and the layers are listed as they're added.
    let mut zipped: Value = serde_json::from_str(&plain_text).unwrap();
    zipped["CityObjects"]["c"] = json!({"type": "Bridge", "geometry": [{"type": "Blob", "boundaries": []}]});
    let archive = dir.join("models.zip");
    let write_zip = |model: &Value| {
        let zip = rustgis_data::zip::write(&[("d/m.city.json".to_string(), model.to_string().into_bytes())]).unwrap();
        std::fs::write(&archive, zip).unwrap();
    };
    write_zip(&zipped);
    let zip_path = archive.display().to_string();
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": zip_path, "layer": "Road"})).unwrap();
    assert!(s.map().layer_by_name("m Road").is_some() && s.map().layer_by_name("m Bridge").is_none());
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("unknown types")), "{:?}", s.notices_since(mark));
    zipped["CityObjects"].as_object_mut().unwrap().remove("c");
    write_zip(&zipped);
    let mark = s.notice_mark();
    s.run("layer.addData", &json!({"path": zip_path, "layer": "Road", "name": "again"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("unknown types")), "{:?}", s.notices_since(mark));
    zipped.as_object_mut().unwrap().remove("metadata");
    write_zip(&zipped);
    assert!(s.run("info.fileLayers", &json!({"path": zip_path})).is_err(), "no system to place it by");
    let listed = s.run("info.fileLayers", &json!({"path": zip_path, "crs": "EPSG:28992"})).unwrap();
    assert_eq!(listed["layers"], json!(["m Bridge", "m Road"]));
    let _ = std::fs::remove_dir_all(dir);
}

/// A CityGML model through Add Data, as a CityJSON one: every layer, in the coordinate system given
/// when it names none, by path, text and zip; a layer picked keeps what the file as a whole says.
#[test]
fn citygml_layers_and_the_coordinate_system_given() {
    let dir = std::env::temp_dir().join(format!("rustgis-citygml-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let object = |ty: &str, x: u32| {
        format!(
            "<core:cityObjectMember><bldg:{ty}><bldg:lod1MultiSurface><gml:MultiSurface><gml:surfaceMember><gml:Polygon><gml:exterior>\
             <gml:LinearRing><gml:posList>{x} 447000 0 {} 447000 0 {} 447100 0 {x} 447000 0</gml:posList></gml:LinearRing>\
             </gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface></bldg:lod1MultiSurface></bldg:{ty}></core:cityObjectMember>",
            x + 100,
            x + 100
        )
    };
    let model = format!(
        r#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0" xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">{}{}<core:appearanceMember/></core:CityModel>"#,
        object("Building", 85000),
        object("BuildingPart", 86000)
    );
    let gml = dir.join("model.gml");
    std::fs::write(&gml, &model).unwrap();
    let path = gml.display().to_string();
    let both = |s: &Session, stem: &str| {
        (s.map().layer_by_name(&format!("{stem} Building")).is_some(), s.map().layer_by_name(&format!("{stem} BuildingPart")).is_some())
    };
    // Placed in the Netherlands, as EPSG:28992 puts (85000, 447000).
    let placed = |s: &Session, name: &str| {
        let e = s.map().layer_by_name(name).map(|l| l.dataset.lonlat_extent()).unwrap();
        assert!((4.0..5.0).contains(&e.min_x) && (51.5..52.5).contains(&e.min_y), "{name}: {e:?}");
    };

    let mut s = new_session(Project::default());
    let e = s.run("layer.addData", &json!({"path": path})).unwrap_err();
    assert!(e.contains("names no coordinate system") && e.contains("crs"), "{e}");
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path, "crs": "EPSG:28992"})).unwrap();
    assert_eq!(both(&s, "model"), (true, true));
    placed(&s, "model Building");

    // A layer picked, by path and as text: that layer, with the file's own notices.
    for pick in ["Building", "BuildingPart"] {
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        s.run("layer.addData", &json!({"path": path, "crs": "EPSG:28992", "layer": pick})).unwrap();
        let text = json!({"fileName": "text.gml", "text": model, "crs": "EPSG:28992", "layer": pick});
        s.run("layer.addDataText", &text).unwrap();
        assert!(s.map().layer_by_name(&format!("model {pick}")).is_some() && s.map().layer_by_name(&format!("text {pick}")).is_some());
        placed(&s, &format!("model {pick}"));
        placed(&s, &format!("text {pick}"));
        assert_eq!(s.map().layers.len(), 2, "only the layer picked");
        let said = s.notices_since(mark).iter().filter(|n| n.text.contains("appearances")).count();
        assert_eq!(said, 2, "{:?}", s.notices_since(mark));
    }

    // As text with no layer picked, every layer; named .xml, the same.
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "t.xml", "text": model, "crs": "EPSG:28992"})).unwrap();
    assert_eq!(both(&s, "t"), (true, true));
    placed(&s, "t Building");

    // Listed in the coordinate system given, and zipped.
    let mut s = new_session(Project::default());
    assert!(s.run("info.fileLayers", &json!({"path": path})).is_err(), "no system to place it by");
    let listed = s.run("info.fileLayers", &json!({"path": path, "crs": "EPSG:28992"})).unwrap();
    let mut layers: Vec<String> = serde_json::from_value(listed["layers"].clone()).unwrap();
    layers.sort();
    assert_eq!(layers, ["model Building", "model BuildingPart"]);
    let archive = dir.join("models.zip");
    std::fs::write(&archive, rustgis_data::zip::write(&[("d/m.gml".to_string(), model.clone().into_bytes())]).unwrap()).unwrap();
    s.run("layer.addData", &json!({"path": archive.display().to_string(), "crs": "EPSG:28992"})).unwrap();
    assert_eq!(both(&s, "m"), (true, true));
    placed(&s, "m Building");

    // A model naming its system: as text with no options, every layer; zipped with another system
    // given, the one it names.
    let named = model.replace("<gml:MultiSurface>", r#"<gml:MultiSurface srsName="EPSG:28992">"#);
    let mut s = new_session(Project::default());
    s.run("layer.addDataText", &json!({"fileName": "n.gml", "text": named})).unwrap();
    assert_eq!(both(&s, "n"), (true, true));
    placed(&s, "n Building");
    let archive = dir.join("named.zip");
    std::fs::write(&archive, rustgis_data::zip::write(&[("d/z.gml".to_string(), named.clone().into_bytes())]).unwrap()).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": archive.display().to_string(), "crs": "EPSG:3857"})).unwrap();
    assert_eq!(both(&s, "z"), (true, true));
    placed(&s, "z Building");
    let _ = std::fs::remove_dir_all(dir);
}

/// GML, MapInfo MIF/MID and TopoJSON through the commands, by path, text and zip.
#[test]
fn gml_mapinfo_and_topojson() {
    use base64::Engine;
    let dir = std::env::temp_dir().join(format!("rustgis-native-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    let gml = r#"<ogr:FeatureCollection xmlns:ogr="http://ogr.maptools.org/" xmlns:gml="http://www.opengis.net/gml">
<gml:featureMember><ogr:towns><ogr:geometryProperty><gml:Point srsName="EPSG:4326"><gml:coordinates>10,50</gml:coordinates></gml:Point></ogr:geometryProperty><ogr:name>A</ogr:name></ogr:towns></gml:featureMember>
</ogr:FeatureCollection>"#;
    s.run("layer.addDataText", &json!({"fileName": "towns.gml", "text": gml})).unwrap();
    assert_eq!(s.map().layer_by_name("towns").map(|l| l.dataset.features.len()), Some(1));
    // A MIF beside its MID, by path.
    let mif = "Version 300\nDelimiter \",\"\nCoordSys Earth Projection 1, 104\nColumns 1\n  name Char(10)\nData\nPoint 1 2\nPoint 3 4\n";
    std::fs::write(dir.join("sites.mif"), mif).unwrap();
    std::fs::write(dir.join("sites.mid"), "\"X\"\n\"Y\"\n").unwrap();
    s.run("layer.addData", &json!({"path": dir.join("sites.mif").display().to_string()})).unwrap();
    let l = s.map().layer_by_name("sites").unwrap();
    assert_eq!(l.dataset.features[1].attrs[0], rustgis_data::Value::Text("Y".into()));
    // Zipped together, uploaded.
    let zip =
        rustgis_data::zip::write(&[("a/sites2.mif".into(), mif.as_bytes().to_vec()), ("a/sites2.mid".into(), b"\"P\"\n\"Q\"\n".to_vec())])
            .unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(zip);
    s.run("layer.addDataBytes", &json!({"fileName": "mif.zip", "data": b64})).unwrap();
    assert_eq!(s.map().layer_by_name("sites2").unwrap().dataset.features[0].attrs[0], rustgis_data::Value::Text("P".into()));
    // TopoJSON, as .topojson and as .json.
    let topo = r#"{"type":"Topology","objects":{"pts":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[5,6],"properties":{"n":1}}]}},"arcs":[]}"#;
    s.run("layer.addDataText", &json!({"fileName": "a.topojson", "text": topo})).unwrap();
    s.run("layer.addDataText", &json!({"fileName": "b.json", "text": topo})).unwrap();
    assert!(s.map().layer_by_name("a").is_some() && s.map().layer_by_name("b").is_some());
    let _ = std::fs::remove_dir_all(dir);
}

/// Fields of the World's fields and density are two looks of one archive and stay side by side;
/// the fields again at another score threshold replace the earlier ones.
#[test]
fn fields_of_the_world_looks() {
    let mut s = new_session(Project::default());
    s.run("fieldsOfTheWorld.add", &json!({"year": 2024, "draw": "fields"})).unwrap();
    s.run("fieldsOfTheWorld.add", &json!({"year": 2024, "draw": "density"})).unwrap();
    s.run("fieldsOfTheWorld.add", &json!({"year": 2024, "draw": "fields", "minScore": 50})).unwrap();
    let names: Vec<&str> = s.map().tiles.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Fields of the World 2024 fields", "Fields of the World 2024 density"]);
    assert!(s.map().tiles[0].style_layers.contains("50"));
    // Both replaces the parts (not another overlay of the archive); a part then replaces both.
    let url = rustgis_engine::cmd::webdata::fields_url(2024);
    s.run("map.addTiles", &json!({"url": url, "kind": "pmtiles", "name": "My fields", "overlay": true})).unwrap();
    s.run("fieldsOfTheWorld.add", &json!({"year": 2024})).unwrap();
    assert_eq!(s.map().tiles.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Fields of the World 2024", "My fields"]);
    s.run("map.removeTiles", &json!({"name": "My fields"})).unwrap();
    s.run("fieldsOfTheWorld.add", &json!({"year": 2024, "draw": "density"})).unwrap();
    assert_eq!(s.map().tiles.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Fields of the World 2024 density"]);
}

/// Adding an OGC API collection the listing left out, as 3D Tiles (#1267), says why, not that the
/// document isn't GeoJSON.
#[test]
fn adding_a_collection_of_3d_tiles_says_why_it_is_left_out() {
    let mut s = new_session(Project::default());
    let url = "https://x.example.org/ogc/v1/collections";
    let doc = r#"{"collections": [{"id": "gebouwen", "title": "3D Tiles Gebouwen", "itemType": "feature", "links": [{"rel": "items", "type": "application/json+3dtiles", "href": "https://x.example.org/ogc/v1/collections/gebouwen/3dtiles?f=json"}]}]}"#;
    let e = s.run("service.add", &json!({"url": url, "text": doc, "layer": "Gebouwen"})).unwrap_err();
    assert!(e.contains("no layer 'Gebouwen': collection 'gebouwen' offers 3D Tiles, which RustGIS doesn't draw"), "{e}");
    let e = s.run("service.add", &json!({"url": url, "text": doc, "layer": "gebouwen_x"})).unwrap_err();
    assert!(e.ends_with("(service.layers lists them)"), "{e}");
}

/// A WMS layer added from its service takes its legends (the service's GetLegendGraphic, then
/// its style's picture); any tile layer can be given one, or several for their scales; they and
/// whether they show are kept with the project and undo; junk is refused.
#[test]
fn tile_layers_take_their_services_legends() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap>
<GetLegendGraphic><Format>image/png</Format></GetLegendGraphic></Request>
<Layer><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title>
<Style><Name>default</Name><LegendURL><Format>image/png</Format><OnlineResource xlink:href="https://maps.example.com/legends/roads.png"/></LegendURL></Style></Layer>
<Layer><Name>bare</Name><Title>Bare</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    let mut s = new_session(Project::default());
    s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS})).unwrap();
    let legends = |s: &Session, name: &str| {
        let t = s.map().tiles.iter().find(|t| t.name == name).unwrap();
        (t.legends.iter().map(|l| l.url.clone()).collect::<Vec<_>>(), t.expanded)
    };
    assert_eq!(
        legends(&s, "Roads"),
        (
            vec![
                "https://maps.example.com/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetLegendGraphic&LAYER=roads&FORMAT=image%2Fpng&SLD_VERSION=1.1.0"
                    .to_string(),
                "https://maps.example.com/legends/roads.png".to_string()
            ],
            false
        )
    );
    // Listed, and shown when expanded: what the pane shows, not an edit (as a layer's classes).
    let listed = s.run("map.tiles", &json!({})).unwrap();
    let roads = listed.as_array().unwrap().iter().find(|t| t["name"] == "Roads").unwrap().clone();
    assert_eq!(roads["legends"][1]["url"], "https://maps.example.com/legends/roads.png");
    assert_eq!(roads["expanded"], false);
    let steps = s.undo_depth();
    let dirty = s.dirty();
    s.run("map.expandTiles", &json!({"name": "Roads"})).unwrap();
    assert!(legends(&s, "Roads").1);
    assert_eq!((s.undo_depth(), s.dirty()), (steps, dirty), "no undo step, nothing to save");
    s.run("map.expandTiles", &json!({"name": "Roads", "on": true})).unwrap();
    assert!(legends(&s, "Roads").1, "on keeps it shown");
    s.run("map.expandTiles", &json!({"name": "Roads"})).unwrap();
    assert!(!legends(&s, "Roads").1, "toggles");
    s.run("map.expandTiles", &json!({"name": "Roads", "on": true})).unwrap();
    assert!(s.run("map.expandTiles", &json!({"name": "Nope"})).is_err());
    // A layer the service gives no legend has none, and none is listed.
    s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "bare", "text": WMS.replace("<GetLegendGraphic><Format>image/png</Format></GetLegendGraphic>", "")})).unwrap();
    assert_eq!(legends(&s, "Bare").0, Vec::<String>::new());
    let listed = s.run("map.tiles", &json!({})).unwrap();
    assert!(listed.as_array().unwrap().iter().find(|t| t["name"] == "Bare").unwrap().get("legends").is_none());
    // Given by hand: an address, or a list with scales; set again, or taken away.
    s.run(
        "map.addTiles",
        &json!({"url": "https://tiles.example.com/{z}/{x}/{y}.png", "name": "Topo", "legend": "https://tiles.example.com/legend.png"}),
    )
    .unwrap();
    assert_eq!(legends(&s, "Topo").0, ["https://tiles.example.com/legend.png"]);
    let scaled = json!(["https://t.example.com/near.png", {"url": "https://t.example.com/far.png", "minScale": "50000"}]);
    s.run("map.setTiles", &json!({"name": "Topo", "legend": scaled})).unwrap();
    let t = s.map().tiles.iter().find(|t| t.name == "Topo").unwrap();
    assert_eq!((t.legends.len(), t.legends[1].min_scale), (2, Some(50_000.0)));
    // Kept with the project.
    let text = serde_json::to_string(&s.project).unwrap();
    let reopened = new_session(serde_json::from_str(&text).unwrap());
    assert_eq!(legends(&reopened, "Roads"), legends(&s, "Roads"));
    assert_eq!(legends(&reopened, "Topo"), legends(&s, "Topo"));
    s.run("map.setTiles", &json!({"name": "Topo", "legend": null})).unwrap();
    assert_eq!(legends(&s, "Topo").0, Vec::<String>::new());
    for bad in [
        json!("file:///etc/legend.png"),
        json!(7),
        json!([{"url": 3}]),
        json!([{"href": "https://x.org/l.png"}]),
        json!((0..20).map(|i| format!("https://x.org/{i}.png")).collect::<Vec<_>>()),
    ] {
        assert!(s.run("map.setTiles", &json!({"name": "Topo", "legend": bad})).is_err(), "{bad}");
        assert!(s.run("map.addTiles", &json!({"url": "https://other.example.com/{z}/{x}/{y}.png", "legend": bad})).is_err(), "{bad}");
    }
    assert_eq!(legends(&s, "Topo").0, Vec::<String>::new(), "a refusal changes nothing");
}

/// A WMS layer that lost its times to the document's cap says so when it is added, and the time
/// slider's refusal says why (#1519).
#[test]
fn a_wms_layer_past_the_time_cap_says_its_times_are_left_out() {
    let times: Vec<String> = (0..1000).map(|i| (1000 + i).to_string()).collect();
    let children: String = (0..60).map(|i| format!("<Layer><Name>c{i}</Name><Title>C{i}</Title></Layer>")).collect();
    let wms = format!(
        r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability><Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Dimension name="time" units="ISO8601" default="1999">{}</Dimension>{children}</Layer></Capability></WMS_Capabilities>"#,
        times.join(",")
    );
    let mut s = new_session(Project::default());
    let url = "https://maps.example.com/wms";
    let mark = s.notice_mark();
    s.run("service.add", &json!({"url": url, "layer": "c0", "text": wms})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("times are left out")), "{:?}", s.notices_since(mark));
    // 50,000 times go to the first 50 layers.
    s.run("service.add", &json!({"url": url, "layer": "c55", "text": wms})).unwrap();
    let said = "C55: 1000 of its times are left out: RustGIS keeps at most 1000 for a layer and 50000 for one document's layers";
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{:?}", s.notices_since(mark));
    let e = s.run("service.add", &json!({"url": url, "layer": "c55", "text": wms, "time": "slider"})).unwrap_err();
    assert!(e.contains("its 1000 times are left out, past the 50000"), "{e}");
    // A layer with 1,100 times of its own loses 100 to its own cap, not the document's: the notice says so.
    let own: String = (0..1100).map(|i| (1000 + i).to_string()).collect::<Vec<_>>().join(",");
    let long = format!(
        r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Capability><Layer><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>long</Name><Title>Long</Title><Dimension name="time" units="ISO8601" default="1999">{own}</Dimension></Layer></Layer></Capability></WMS_Capabilities>"#
    );
    let mut own_cap = new_session(Project::default());
    let mark = own_cap.notice_mark();
    own_cap.run("service.add", &json!({"url": url, "layer": "long", "text": long})).unwrap();
    let said = "Long: 100 of its times are left out: RustGIS keeps at most 1000 for a layer and 50000 for one document's layers";
    assert!(own_cap.notices_since(mark).iter().any(|n| n.text == said), "{:?}", own_cap.notices_since(mark));
}

/// Identify asks a WMS layer what is at the point (GetFeatureInfo): the request from the
/// capabilities, the answer read as results; a project's layer, which doesn't keep the request,
/// reads its service's capabilities again; a layer that isn't queryable isn't asked.
#[test]
fn identify_asks_wms_layers() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>text/plain</Format><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/info?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS>
<Layer><Name>roads</Name><Title>Roads</Title></Layer>
<Layer queryable="0"><Name>relief</Name><Title>Relief</Title></Layer>
</Layer></Capability></WMS_Capabilities>"#;
    const ANSWER: &str = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "id": "roads.3", "properties": {"name": "Main St"}, "geometry": null}]}"#;
    let mut s = new_session(Project::default());
    let url = "https://maps.example.com/wms";
    s.run("service.add", &json!({"url": url, "layer": "relief", "text": WMS})).unwrap();
    s.run("service.add", &json!({"url": url, "layer": "roads", "text": WMS})).unwrap();
    s.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();
    let v = s.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap();
    let asks = v["featureInfo"].as_array().unwrap();
    assert_eq!(asks.len(), 1, "{v}");
    assert_eq!(asks[0]["tileLayer"], "Roads");
    // Topmost asks the highest layer that can be asked there: Relief isn't queryable.
    let top = s.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "topmost"})).unwrap();
    assert_eq!(top["featureInfo"], v["featureInfo"], "{top}");
    let request = asks[0]["url"].as_str().unwrap();
    assert!(
        request.starts_with("https://maps.example.com/info?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetFeatureInfo&LAYERS=roads&"),
        "{request}"
    );
    assert!(request.contains("&QUERY_LAYERS=roads&INFO_FORMAT=application%2Fgeo%2Bjson&") && request.contains("&I=50&J=50&"), "{request}");
    let r = s.run("identify.featureInfo", &json!({"layer": "Roads", "text": ANSWER})).unwrap();
    assert_eq!(r["results"][0]["layer"], "Roads › roads");
    assert_eq!(r["results"][0]["tileLayer"], "Roads");
    assert_eq!(r["results"][0]["attributes"]["name"], "Main St");
    let e = s.run(
        "identify.featureInfo",
        &json!({"layer": "Roads", "text": "<ServiceExceptionReport><ServiceException>bad</ServiceException></ServiceExceptionReport>"}),
    );
    assert!(e.unwrap_err().contains("bad"));
    assert!(s.run("identify.featureInfo", &json!({"layer": "nope", "text": ANSWER})).is_err());
    // A hidden layer isn't asked; nothing else is there, so identify finds nothing.
    s.run("map.setTiles", &json!({"name": "Roads", "visible": false})).unwrap();
    assert!(s.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap().is_null());
    s.run("map.setTiles", &json!({"name": "Roads", "visible": true})).unwrap();
    // The project file is as before: it doesn't keep the request.
    let project = serde_json::to_string(&s.project).unwrap();
    assert!(!project.contains("featureInfo") && !project.contains("GetFeatureInfo"));
    let mut reopened = new_session(serde_json::from_str(&project).unwrap());
    reopened.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();
    let v = reopened.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap();
    let asks = v["featureInfo"].as_array().unwrap();
    assert_eq!(asks.len(), 2, "{v}");
    assert!(
        asks.iter().all(|a| a["capabilities"] == "https://maps.example.com/wms?SERVICE=WMS&REQUEST=GetCapabilities&VERSION=1.3.0"),
        "{v}"
    );
    // With its service's capabilities, each knows its request (or that it isn't asked).
    let r = reopened
        .run("identify.featureInfo", &json!({"layer": "Roads", "lon": 8.5, "lat": 47.4, "capabilities": WMS, "request": true}))
        .unwrap();
    assert_eq!(r["url"].as_str(), Some(request));
    // The other layer from the same service learned from those capabilities that it isn't asked,
    // without reading them again.
    let v = reopened.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap();
    assert_eq!(v["featureInfo"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(v["featureInfo"][0]["tileLayer"], "Roads", "{v}");
    let r = reopened
        .run("identify.featureInfo", &json!({"layer": "Relief", "lon": 8.5, "lat": 47.4, "capabilities": WMS, "request": true}))
        .unwrap();
    assert_eq!(r, json!({"results": []}));
    let v = reopened.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap();
    assert_eq!(v["featureInfo"].as_array().map(Vec::len), Some(1), "{v}");
    // A selection mode asks none.
    let v = reopened.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "selectable"})).unwrap();
    assert!(v.is_null(), "{v}");
    // Answers and capabilities past the download limit are refused, naming the layer.
    let huge = "x".repeat(2 * rustgis_data::ogc::MAX_INFO_BYTES + 1);
    for key in ["text", "capabilities"] {
        let e = reopened.run("identify.featureInfo", &json!({"layer": "Roads", key: huge})).unwrap_err();
        assert!(e.starts_with("Roads: ") && e.contains("larger than"), "{e}");
    }
    // A WMS layer added by its address (not from the service, not an overlay) is asked too.
    let mut added = new_session(Project::default());
    let template = "https://maps.example.com/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=roads&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image/png";
    added.run("map.addTiles", &json!({"url": template, "name": "Mine"})).unwrap();
    added.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();
    let v = added.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap();
    assert_eq!(v["featureInfo"][0]["tileLayer"], "Mine", "{v}");
    // A service read from the internet (the app's record of its capabilities) whose
    // GetFeatureInfo points into the local network isn't asked, and says so; the same service
    // read on the local network, at the same public-looking kind of name, is asked there. Each
    // case its own names: the record is process-wide.
    for (host, web) in [("maps-web.example.com", true), ("maps-intranet.example.com", false)] {
        let local = WMS.replace("https://maps.example.com/info?", "http://192.168.1.5/info?").replace("maps.example.com", host);
        let url = format!("https://{host}/wms");
        if web {
            rustgis_engine::render::rustgis_tiles::cache::restrict_to_public(&rustgis_data::ogc::capabilities_url(&url, None));
        }
        let mut s = new_session(Project::default());
        s.run("service.add", &json!({"url": url, "layer": "roads", "text": local})).unwrap();
        s.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();
        let before = s.notice_mark();
        let v = s.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "visible"})).unwrap();
        let told: Vec<_> = s.notices_since(before).iter().map(|n| n.text.clone()).collect();
        let r = s.run("identify.featureInfo", &json!({"layer": "Roads", "lon": 8.5, "lat": 47.4, "request": true}));
        if web {
            assert!(v.is_null(), "{v}");
            assert!(
                told.len() == 1
                    && told[0].starts_with("Roads wasn't asked what is here: http://192.168.1.5/info")
                    && told[0].contains("local network"),
                "{told:?}"
            );
            let e = r.unwrap_err();
            assert!(e.starts_with("Roads: http://192.168.1.5/info") && e.contains("local network"), "{e}");
        } else {
            assert!(v["featureInfo"][0]["url"].as_str().is_some_and(|u| u.starts_with("http://192.168.1.5/info?")), "{v}");
            assert!(v["featureInfo"][0].get("public").is_none(), "{v}");
            assert!(told.is_empty(), "{told:?}");
            assert!(r.unwrap()["url"].as_str().is_some_and(|u| u.starts_with("http://192.168.1.5/info?")));
        }
    }
}

/// A WMS layer whose request reaches past it is said whichever layer identify reports: under
/// Topmost, a feature found over it is reported and the refusal said too.
#[test]
fn a_refused_wms_layer_is_said_under_topmost_too() {
    let host = "maps-topmost-web.example.com";
    let caps = format!(
        r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://{host}/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="http://192.168.21.5/info?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#
    );
    let url = format!("https://{host}/wms");
    rustgis_engine::render::rustgis_tiles::cache::restrict_to_public(&rustgis_data::ogc::capabilities_url(&url, None));
    let mut s = new_session(Project::default());
    s.run("service.add", &json!({"url": url, "layer": "roads", "text": caps})).unwrap();
    let points = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"Here"},"geometry":{"type":"Point","coordinates":[8.5,47.4]}}]}"#;
    s.run("layer.addDataText", &json!({"fileName": "here.geojson", "text": points})).unwrap();
    s.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();
    let mark = s.notice_mark();
    let v = s.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": "topmost", "tolerancePx": 8})).unwrap();
    assert_eq!(v["attributes"]["name"], "Here", "{v}");
    let told: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(told.iter().any(|t| t.starts_with("Roads wasn't asked what is here: http://192.168.21.5/info")), "{told:?}");
}

/// A tile layer picked in Layers (`map.selectTiles`, view state like `layer.select`) is the one
/// Selected in Layers identifies, whichever it is (a basemap too, which the other modes leave
/// out); it stays picked when moved, and a map layer made active ends the pick for good.
#[test]
fn selected_in_layers_asks_the_tile_layer_picked() {
    use rustgis_data::{Dataset, GeometryType};
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/geo+json</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/info?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>roads</Name><Title>Roads</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    let mut s = new_session(Project::default());
    s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "roads", "text": WMS})).unwrap();
    // A basemap from the catalog, of the same service.
    let base = "https://maps.example.com/wms?SERVICE=WMS&VERSION=1.3.0&REQUEST=GetMap&LAYERS=roads&STYLES=&CRS=EPSG:3857&BBOX={bbox-epsg-3857}&WIDTH=256&HEIGHT=256&FORMAT=image/png";
    s.run("map.addTiles", &json!({"url": base, "name": "Base", "id": "base-wms"})).unwrap();
    let points = s.map_mut().add_dataset(Dataset::new("Points", GeometryType::Point, vec![]));
    s.run("layer.select", &json!({"layer": points})).unwrap();
    s.run("map.goToXY", &json!({"lon": 8.5, "lat": 47.4, "scale": 10000})).unwrap();
    let identify = |s: &mut Session, mode: &str| s.run("identify", &json!({"lon": 8.5, "lat": 47.4, "mode": mode})).unwrap();
    let asked = |v: &Value| -> Vec<String> {
        v["featureInfo"].as_array().into_iter().flatten().map(|a| a["tileLayer"].as_str().unwrap_or_default().to_string()).collect()
    };
    // The active layer has nothing there, and no tile layer is asked; the visible mode leaves the
    // basemap out.
    assert!(identify(&mut s, "selectedInContents").is_null());
    assert_eq!(asked(&identify(&mut s, "visible")), ["Roads"]);

    let tiles = |s: &mut Session| s.run("map.tiles", &json!({})).unwrap();
    let at = |s: &mut Session, name: &str| tiles(s).as_array().unwrap().iter().position(|t| t["name"] == name).unwrap();
    let (steps, dirty) = (s.undo_depth(), s.dirty());
    s.run("map.selectTiles", &json!({"name": "Base"})).unwrap();
    assert_eq!((s.undo_depth(), s.dirty()), (steps, dirty), "no undo step, nothing to save");
    assert_eq!((s.active_layer, s.selected_tile()), (None, Some(at(&mut s, "Base"))));
    let listed = tiles(&mut s);
    let picked: Vec<_> = listed.as_array().unwrap().iter().filter(|t| t["selected"] == true).map(|t| t["name"].clone()).collect();
    assert_eq!(picked, [json!("Base")], "{listed}");
    let v = identify(&mut s, "selectedInContents");
    assert_eq!(asked(&v), ["Base"], "{v}");
    assert!(v.get("results").is_none(), "{v}");
    // Only Selected in Layers asks it alone.
    assert!(identify(&mut s, "selectable").is_null());
    assert_eq!(asked(&identify(&mut s, "visible")), ["Roads"]);

    // Picking another ends the first pick; moved, it stays picked.
    s.run("map.selectTiles", &json!({"name": "Roads"})).unwrap();
    assert_eq!(asked(&identify(&mut s, "selectedInContents")), ["Roads"]);
    let before = at(&mut s, "Roads");
    s.run("map.setTiles", &json!({"name": "Roads", "move": "bottom"})).unwrap();
    assert_ne!(at(&mut s, "Roads"), before, "moved");
    assert_eq!(s.selected_tile(), Some(at(&mut s, "Roads")));
    assert_eq!(s.map().tiles.iter().filter(|t| t.selected).count(), 1);
    assert!(s.run("map.selectTiles", &json!({"name": "Nope"})).is_err());
    assert!(s.run("map.selectTiles", &json!({})).is_err());
    // Undo and redo leave the pick as it is: picking isn't a step of theirs.
    s.run("map.setTiles", &json!({"name": "Base", "opacity": 0.5})).unwrap();
    s.run("map.selectTiles", &json!({"name": "Base"})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.map().tiles.iter().find(|t| t.name == "Base").map(|t| t.opacity), Some(1.0), "undone");
    assert_eq!(s.selected_tile(), Some(at(&mut s, "Base")));
    s.run("map.selectTiles", &json!({"name": "Roads"})).unwrap();
    s.run("edit.redo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.selected_tile(), Some(at(&mut s, "Roads")));
    assert_eq!(s.map().tiles.iter().filter(|t| t.selected).count(), 1);
    // Renamed and picked, then the rename undone: the one layer at its address stays picked.
    s.run("map.setTiles", &json!({"name": "Base", "rename": "Base 2"})).unwrap();
    s.run("map.selectTiles", &json!({"name": "Base 2"})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.selected_tile(), Some(at(&mut s, "Base")));
    // An overlay at the same address and of the same kind isn't taken for it: the role tells.
    s.run("map.addTiles", &json!({"url": base, "name": "Twin", "overlay": true})).unwrap();
    s.run("map.setTiles", &json!({"name": "Base", "rename": "Base 2"})).unwrap();
    s.run("map.selectTiles", &json!({"name": "Base 2"})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.selected_tile(), Some(at(&mut s, "Base")));
    s.run("map.selectTiles", &json!({"name": "Twin"})).unwrap();
    s.run("map.setTiles", &json!({"name": "Base", "opacity": 0.2})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.selected_tile(), Some(at(&mut s, "Twin")));
    // With the same name too.
    s.run("map.setTiles", &json!({"name": "Twin", "rename": "Base"})).unwrap();
    let base_layer = s.map().tiles.iter().position(|t| t.name == "Base" && !t.overlay);
    s.run("map.selectTiles", &json!({"index": base_layer})).unwrap();
    s.run("map.setTiles", &json!({"index": base_layer, "opacity": 0.3})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.selected_tile(), s.map().tiles.iter().position(|t| t.name == "Base" && !t.overlay));

    // A map layer made active ends it, and no active layer later brings it back.
    s.run("layer.select", &json!({"layer": points})).unwrap();
    assert_eq!(s.selected_tile(), None);
    s.run("layer.remove", &json!({"layer": points})).unwrap();
    assert_eq!((s.active_layer, s.selected_tile()), (None, None));
    assert!(identify(&mut s, "selectedInContents").is_null());
}

/// A service whose answer in one format is its error (swisstopo's MapServer fails to write GeoJSON
/// for some layers, its GML answers) is asked again in the next format it offers; once that one
/// answers, the layer keeps asking in it. Without the request or the point, after an error no
/// format changes, or with no format left, the error is told.
#[test]
fn identify_asks_again_in_the_next_format_after_the_services_error() {
    const WMS: &str = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms" xmlns:xlink="http://www.w3.org/1999/xlink">
<Service><Title>Test WMS</Title></Service>
<Capability><Request><GetMap><Format>image/png</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetMap>
<GetFeatureInfo><Format>application/json</Format><Format>application/json; subtype=geojson</Format><Format>application/vnd.ogc.gml</Format><DCPType><HTTP><Get><OnlineResource xlink:href="https://maps.example.com/wms?"/></Get></HTTP></DCPType></GetFeatureInfo></Request>
<Layer queryable="1"><Title>Root</Title><CRS>EPSG:3857</CRS><Layer><Name>lines</Name><Title>Lines</Title></Layer></Layer></Capability></WMS_Capabilities>"#;
    const FAILED: &str = r#"<?xml version='1.0' encoding="UTF-8" standalone="no" ?>
<ServiceExceptionReport version="1.3.0" xmlns="http://www.opengis.net/ogc"><ServiceException>msOGRWriteFromQuery(): General error message.</ServiceException></ServiceExceptionReport>"#;
    const GML: &str = r#"<msGMLOutput xmlns:gml="http://www.opengis.net/gml"><thrust_layer><gml:name>thrust</gml:name><thrust_feature><kind_desc>Thrust</kind_desc></thrust_feature></thrust_layer></msGMLOutput>"#;
    let added = || {
        let mut s = new_session(Project::default());
        s.run("service.add", &json!({"url": "https://maps.example.com/wms", "layer": "lines", "text": WMS})).unwrap();
        s.run("map.goToXY", &json!({"lon": 8.73, "lat": 47.5, "scale": 10000})).unwrap();
        s
    };
    let ask = |s: &mut Session| {
        let v = s.run("identify", &json!({"lon": 8.73, "lat": 47.5, "mode": "visible"})).unwrap();
        v["featureInfo"][0]["url"].as_str().unwrap().to_string()
    };
    let answer = |text: &str, url: &str| json!({"layer": "Lines", "text": text, "url": url, "lon": 8.73, "lat": 47.5});
    let mut s = added();
    let first = ask(&mut s);
    assert!(first.contains("&INFO_FORMAT=application%2Fjson&"), "{first}");
    // Without the request or the point, the error is told as before.
    let e = s.run("identify.featureInfo", &json!({"layer": "Lines", "text": FAILED})).unwrap_err();
    assert!(e.starts_with("Lines: the service answered with an error: msOGRWriteFromQuery()"), "{e}");
    assert!(s.run("identify.featureInfo", &json!({"layer": "Lines", "text": FAILED, "url": first})).is_err());
    // With them, the request in GML (GeoJSON's other name is left out too); the layer keeps its
    // own until GML answers, so the same error again leads to GML again.
    let r = s.run("identify.featureInfo", &answer(FAILED, &first)).unwrap();
    let gml = r["url"].as_str().unwrap().to_string();
    assert!(gml.contains("&INFO_FORMAT=application%2Fvnd.ogc.gml&"), "{r}");
    assert_eq!(r["tileLayer"], "Lines");
    assert_eq!(ask(&mut s), first);
    assert_eq!(s.run("identify.featureInfo", &answer(FAILED, &first)).unwrap()["url"], gml.as_str());
    let r = s.run("identify.featureInfo", &answer(GML, &gml)).unwrap();
    assert_eq!(r["results"][0]["layer"], "Lines › thrust", "{r}");
    assert_eq!(r["results"][0]["attributes"]["kind_desc"], "Thrust");
    assert_eq!(ask(&mut s), gml);
    // The last format's error is told, and the layer keeps asking in it; a late GeoJSON answer
    // doesn't bring it back.
    let e = s.run("identify.featureInfo", &answer(FAILED, &gml)).unwrap_err();
    assert!(e.contains("msOGRWriteFromQuery()"), "{e}");
    s.run("identify.featureInfo", &answer(GML, &first)).unwrap();
    assert_eq!(ask(&mut s), gml);
    // An error no format changes, or an answer that isn't the service's error, isn't retried.
    let mut t = added();
    let not_queryable =
        r#"<ServiceExceptionReport><ServiceException code="LayerNotQueryable">no</ServiceException></ServiceExceptionReport>"#;
    assert!(t.run("identify.featureInfo", &answer(not_queryable, &first)).is_err());
    assert!(t.run("identify.featureInfo", &answer("{oops", &first)).is_err());
    assert_eq!(ask(&mut t), first);
    // The project file is as before.
    let project = serde_json::to_string(&s.project).unwrap();
    assert!(!project.contains("featureInfo") && !project.contains("vnd.ogc.gml"));
}

/// What Add Data From URL offers under Advanced for an address, and the request a plugin's
/// command leaves to the app, which reads it as a service's.
#[test]
fn an_address_that_can_be_paged_offers_reading_every_page() {
    use rustgis_engine::cmd::layer::{paged_params, url_options};
    let keys = |url: &str| url_options(url).iter().map(|o| o.key).collect::<Vec<_>>();
    assert_eq!(keys("https://x.org/arcgis/rest/services/A/FeatureServer/2/query?f=pbf"), ["allPages"]);
    assert_eq!(keys("https://x.org/collections/a/items"), ["allPages"]);
    assert!(keys("https://x.org/a.geojson").is_empty() && keys("").is_empty());
    let asked = |p: Value| paged_params(&p).get("service").cloned();
    assert_eq!(asked(json!({"allPages": true})), Some(json!(true)));
    assert_eq!(asked(json!({"allPages": true, "service": false})), Some(json!(true)));
    assert_eq!(asked(json!({"allPages": false})), None);
    assert_eq!(asked(json!({"url": "x"})), None);
    // A command that leaves the download to the app asks it for a service's read.
    let mut s = new_session(Project::default());
    s.run_leaving_downloads("layer.addUrl", &json!({"url": "https://x.org/collections/a/items", "allPages": true})).unwrap();
    assert_eq!(s.take_url_requests()[0].params()["service"], json!(true));
}

/// Add Data From URL offers opening a JPEG's address as a scan under Advanced, by the
/// address's file name (#3682): other pictures without coordinates open as scans anyway.
#[test]
fn a_jpeg_address_offers_opening_it_as_a_scan() {
    use rustgis_engine::cmd::layer::url_options;
    let offered = |url: &str| url_options(url).into_iter().map(|o| (o.key, o.value)).collect::<Vec<_>>();
    for url in ["https://x.org/a.jpg", " https://x.org/maps/A.JPEG ", "https://x.org/a.jpg?width=1920#top"] {
        assert_eq!(offered(url), [("as", json!("scan"))], "{url}");
    }
    for url in [
        "https://x.org/a.png",
        "https://x.org/a.tif",
        "https://x.org/a.geojson",
        "https://x.org/photo",
        "https://x.org/{date:YYYY}.jpg",
        "https://a.jpg",
        "",
    ] {
        assert_eq!(offered(url), [], "{url}");
    }
    assert_eq!(offered("https://x.org/collections/a/items"), [("allPages", json!(true))]);
}

/// A service download the app read off the frame is drawn as its ArcGIS description's
/// `drawingInfo` says when it is added, given with it; without `service` it is left alone (#2080).
#[test]
fn a_service_download_is_added_with_the_drawing_info_given() {
    let answer = r#"{"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"A": 1},
        "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}}]}"#;
    let drawing = json!({"renderer": {"type": "simple", "symbol": {"type": "esriSFS", "style": "esriSFSDiagonalCross", "color": [0, 92, 230, 255],
        "outline": {"type": "esriSLS", "style": "esriSLSSolid", "color": [255, 255, 255, 255], "width": 2}}}});
    let mut s = new_session(Project::default());
    for (name, service) in [("Zones", true), ("Not a service", false)] {
        let id = s.download_started();
        assert!(s.download_landed(id, answer.as_bytes().to_vec()));
        let url =
            if service { "https://x.org/arcgis/rest/services/Z/FeatureServer/0/query?f=geojson" } else { "https://x.org/zones.geojson" };
        let mut p = json!({"id": id, "url": url, "name": name, "drawingInfo": drawing});
        if service {
            p["service"] = json!(true);
        }
        s.run("layer.addDownload", &p).unwrap();
    }
    let zones = s.map().layer_by_name("Zones").unwrap();
    let rustgis_map::Renderer::Single(sym) = zones.renderer else { panic!("{:?}", zones.renderer) };
    assert_eq!(
        (sym.fill, sym.stroke, sym.stroke_width),
        (rustgis_map::Rgba::rgb(0, 92, 230), rustgis_map::Rgba::rgb(255, 255, 255), (2.0 * 96.0 / 72.0) as f32)
    );
    let texts: Vec<_> = s.notices.iter().map(|n| n.text.as_str()).collect();
    assert!(texts.contains(&"Zones: the service's symbology came in, except: hatched fills, drawn solid"), "{texts:?}");
    let other = s.map().layer_by_name("Not a service").unwrap();
    let rustgis_map::Renderer::Single(sym) = &other.renderer else { panic!("{:?}", other.renderer) };
    assert!(sym.default_seed(other.geometry_type()).is_some(), "RustGIS's own symbol: {sym:?}");
}

/// A unique-value renderer with no default symbol draws nothing for the values it doesn't list, as
/// ArcGIS draws it: that is said, but as no loss, so a strict run doesn't stop on a style drawn as
/// it is; one drawn otherwise (a hatch drawn solid) is a coded loss (#4456).
#[test]
fn only_what_a_service_layer_draws_otherwise_is_a_loss() {
    let answer = r#"{"type": "FeatureCollection", "features": [
        {"type": "Feature", "properties": {"KIND": "a"}, "geometry": {"type": "Polygon", "coordinates": [[[0, 0], [1, 0], [1, 1], [0, 0]]]}},
        {"type": "Feature", "properties": {"KIND": "b"}, "geometry": {"type": "Polygon", "coordinates": [[[2, 0], [3, 0], [3, 1], [2, 0]]]}}]}"#;
    let fill = |style: &str| json!({"type": "esriSFS", "style": style, "color": [0, 92, 230, 255]});
    let code = Some(rustgis_data::loss::LossCode::ApproximatedServiceStyle);
    let mut s = new_session(Project::default());
    for (name, style) in [("Kinds", "esriSFSSolid"), ("Hatched", "esriSFSCross")] {
        let drawing =
            json!({"renderer": {"type": "uniqueValue", "field1": "KIND", "uniqueValueInfos": [{"value": "a", "symbol": fill(style)}]}});
        let id = s.download_started();
        assert!(s.download_landed(id, answer.as_bytes().to_vec()));
        let url = format!("https://x.org/arcgis/rest/services/{name}/FeatureServer/0/query?f=geojson");
        s.run("layer.addDownload", &json!({"id": id, "url": url, "name": name, "service": true, "drawingInfo": drawing})).unwrap();
    }
    let of = |name: &str| {
        s.notices.iter().filter(|n| n.text.starts_with(&format!("{name}: "))).map(|n| (n.text.as_str(), n.loss())).collect::<Vec<_>>()
    };
    let unlisted = "the service's symbology came in, with features of values it doesn't list, not drawn, as ArcGIS draws them";
    assert_eq!(of("Kinds"), [(format!("Kinds: {unlisted}").as_str(), None)]);
    assert_eq!(
        of("Hatched"),
        [
            ("Hatched: the service's symbology came in, except: hatched fills, drawn solid", code),
            (format!("Hatched: {unlisted}").as_str(), None)
        ]
    );
}

/// `service.layers` with `filter` searches every layer read, not only the first 2000 it lists, and
/// counts the matches (#1577: IBGE's WFS has 10,186 types, in an order that changes).
#[test]
fn a_filter_searches_past_the_listing() {
    let types: String = (1..=2500)
        .map(|i| {
            let title = if (2101..=2103).contains(&i) { format!("Solos do Brasil {i}") } else { format!("Tipo {i}") };
            format!("<FeatureType><Name>t:{i}</Name><Title>{title}</Title></FeatureType>")
        })
        .collect();
    let caps = format!(r#"<WFS_Capabilities version="2.0.0"><FeatureTypeList>{types}</FeatureTypeList></WFS_Capabilities>"#);
    let url = "https://wfs.example.org/wfs";
    let mut s = new_session(Project::default());
    let names = |v: &Value| v["layers"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    // Without a filter, as before: the first 2000, and no count of matches.
    let all = s.run("service.layers", &json!({"url": url, "text": caps})).unwrap();
    assert_eq!((&all["count"], &all["total"]), (&json!(2000), &json!(2500)));
    assert!(all.get("matched").is_none());
    // Words in the title or the name, in any case, all of them: past the listing too.
    let found = s.run("service.layers", &json!({"url": url, "text": caps, "filter": "  BRASIL solos "})).unwrap();
    assert_eq!(names(&found), ["t:2101", "t:2102", "t:2103"]);
    assert_eq!((&found["count"], &found["matched"], &found["total"]), (&json!(3), &json!(3), &json!(2500)));
    assert!(found.get("listedNote").is_none() && found["notes"].as_array().unwrap().is_empty(), "{found}");
    assert_eq!(found["layers"][0]["source_url"], all["layers"][0]["source_url"]);
    assert_eq!(names(&s.run("service.layers", &json!({"url": url, "text": caps, "filter": "t:2500"})).unwrap()), ["t:2500"]);
    let none = s.run("service.layers", &json!({"url": url, "text": caps, "filter": "solos nada"})).unwrap();
    assert_eq!((&none["count"], &none["matched"]), (&json!(0), &json!(0)));
    // More matches than a listing holds: the first 2000, said, with how many match.
    let many = s.run("service.layers", &json!({"url": url, "text": caps, "filter": "tipo"})).unwrap();
    assert_eq!((&many["count"], &many["matched"], &many["total"]), (&json!(2000), &json!(2497), &json!(2500)));
    assert_eq!(many["listedNote"], "only the first 2000 of 2497 matching layers are listed; service.add takes any of them by name");
    // A blank filter is none.
    assert!(s.run("service.layers", &json!({"url": url, "text": caps, "filter": "  "})).unwrap().get("matched").is_none());
}

/// A search reads again the documents a listing read, so it doesn't say again what reading them
/// says: Add From Service searches once per pause in typing, and the notices would repeat (#1577).
/// The answer's notes still say it.
#[test]
fn a_search_does_not_repeat_the_listings_notice() {
    // A landing page whose collections link doesn't get the address's token: one withheld.
    let url = "https://collections.invalid/root?f=json&token=RGSYNTH_search";
    let landing = r#"{"links":[{"rel":"data","type":"application/json","href":"/catalog?f=json"}]}"#;
    let collections: Vec<Value> = (1..=3)
        .map(|i| json!({"id": format!("c{i}"), "title": format!("C {i}"), "links": [{"rel": "items", "type": "application/geo+json", "href": format!("https://collections.invalid/collections/c{i}/items")}]}))
        .collect();
    let documents = json!([{"url": "https://collections.invalid/catalog?f=json", "text": json!({"collections": collections}).to_string()}]);
    let mut s = new_session(Project::default());
    let withheld = |s: &Session, mark| s.notices_since(mark).iter().filter(|n| n.text.contains("didn't get its keys")).count();
    let said = |v: &Value| v["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("didn't get its keys"));
    let mark = s.notice_mark();
    let p = json!({"url": url, "type": "ogcapi", "text": landing, "documents": documents});
    let listing = s.run("service.layers", &p).unwrap();
    assert_eq!(withheld(&s, mark), 1, "{:?}", s.notices_since(mark));
    assert!(said(&listing), "{listing}");
    for filter in ["c 1", "c 2", "c"] {
        let mut p = p.clone();
        p["filter"] = json!(filter);
        let found = s.run("service.layers", &p).unwrap();
        assert!(found["matched"].as_u64().unwrap() > 0 && said(&found), "{found}");
    }
    assert_eq!(withheld(&s, mark), 1, "{:?}", s.notices_since(mark));
    // A word given many times is looked for once, with the same answer.
    let mut many = p.clone();
    many["filter"] = json!(vec!["c"; 50_000].join(" ") + " 2");
    let found = s.run("service.layers", &many).unwrap();
    assert_eq!(found["matched"], 1, "{found}");
    // A filter that isn't text is refused, not ignored.
    for filter in [json!(["c"]), json!(5)] {
        let mut p = p.clone();
        p["filter"] = filter;
        assert!(s.run("service.layers", &p).unwrap_err().contains("filter must be text"));
    }
}

/// A layer past what RustGIS reads of a document is refused for that reason, not as absent.
#[test]
fn a_layer_past_the_read_limit_is_refused_saying_so() {
    let wfs: String = (1..=100_001).map(|i| format!("<FeatureType><Name>t:{i}</Name></FeatureType>")).collect();
    let wfs = format!(r#"<WFS_Capabilities version="2.0.0"><FeatureTypeList>{wfs}</FeatureTypeList></WFS_Capabilities>"#);
    let mut s = new_session(Project::default());
    let url = "https://wfs.example.org/wfs";
    let listed = s.run("service.layers", &json!({"url": url, "text": wfs})).unwrap();
    assert_eq!(listed["count"], 2000);
    // The dialog's heading and Connect's summary count those read, saying there are more.
    assert_eq!((&listed["total"], &listed["atLeast"]), (&json!(100_000), &json!(true)));
    assert_eq!(
        listed["notes"],
        json!([
            "RustGIS reads at most 100000 feature types from one document: 1 left out",
            "only the first 2000 of the 100000 layers read are listed; service.add takes any of them by name",
        ])
    );
    let e = s.run("service.add", &json!({"url": url, "layer": "t:100001", "text": wfs})).unwrap_err();
    assert!(
        e.contains(
            "no layer 't:100001' (service.layers lists the first 2000 of the 100000 layers read; RustGIS reads at most 100000 feature types"
        ),
        "{e}"
    );

    let wcs: String = (1..=100_001).map(|i| format!("<CoverageSummary><CoverageId>c{i}</CoverageId></CoverageSummary>")).collect();
    let wcs = format!("<Capabilities><Contents>{wcs}</Contents></Capabilities>");
    let p = json!({"url": "https://wcs.example.org/wcs", "layer": "c100001", "text": wcs, "bbox": "full"});
    let e = s.run("service.coverage", &p).unwrap_err();
    assert!(
        e.contains(
            "no coverage 'c100001' (service.layers lists the first 2000 of the 100000 layers read; RustGIS reads at most 100000 coverages"
        ),
        "{e}"
    );

    // All under one parent, as a service's layers often are: this takes minutes if each looks
    // through its siblings. (Its last layer is the one past the limit.)
    let wms: String = (1..=100_001).map(|i| format!("<Layer><Name>t{i}</Name></Layer>")).collect();
    let wms = format!(
        r#"<WMS_Capabilities version="1.3.0"><Capability><Layer><CRS>EPSG:3857</CRS>{wms}</Layer></Capability></WMS_Capabilities>"#
    );
    let e = s.run("service.add", &json!({"url": "https://wms.example.org/wms", "layer": "t100001", "text": wms})).unwrap_err();
    assert!(e.contains("from one document: 1 left out"), "{e}");
    s.run("service.add", &json!({"url": "https://wms.example.org/wms", "layer": "t1", "text": wms})).unwrap();

    // Many boxes on the parent they share: this too takes minutes if each looks through them.
    let boxes = r#"<BoundingBox CRS="EPSG:4326" minx="1" miny="1" maxx="2" maxy="2"/>"#.repeat(50_000);
    let wms: String = (1..=50_000).map(|i| format!("<Layer><Name>t{i}</Name></Layer>")).collect();
    let wms = format!(
        r#"<WMS_Capabilities version="1.3.0"><Capability><Layer><CRS>EPSG:3857</CRS><CRS>EPSG:4326</CRS>{boxes}{wms}</Layer></Capability></WMS_Capabilities>"#
    );
    let listed = s.run("service.layers", &json!({"url": "https://wms.example.org/wms", "text": wms})).unwrap();
    assert_eq!(listed["count"], 2000);

    // An ArcGIS service is read as far as it is listed.
    let layers: Vec<Value> = (1..=2001).map(|i| json!({"id": i, "name": format!("l{i}")})).collect();
    let url = "https://gis.example.org/arcgis/rest/services/P/FeatureServer";
    let p = json!({"url": url, "layer": "l2001", "text": json!({"layers": layers}).to_string()});
    let e = s.run("service.add", &p).unwrap_err();
    assert!(
        e.contains("no layer 'l2001' (service.layers lists those read; RustGIS reads at most 2000 layers from one document: 1 left out)"),
        "{e}"
    );
}

/// An area across the antimeridian isn't asked for, so the whole catalogue is searched, and the
/// answer says so; an area on one side says nothing of it.
#[test]
fn a_catalogue_area_across_the_antimeridian_is_said_to_be_left_out() {
    const PAGE: &str = r#"<csw:GetRecordsResponse xmlns:csw="http://www.opengis.net/cat/csw/2.0.2"><csw:SearchResults numberOfRecordsMatched="443" nextRecord="21"/></csw:GetRecordsResponse>"#;
    let mut s = new_session(Project::default());
    let search = |s: &mut Session, area: Value| {
        s.run("catalog.search", &json!({"url": "https://cat.example.org/csw", "query": "solos", "bbox": area, "text": PAGE})).unwrap()
    };
    let v = search(&mut s, json!([170, -20, -170, -10]));
    assert!(!v["request"].as_str().unwrap_or_default().contains("BoundingBox"), "{v}");
    assert_eq!((v.get("bboxCrs"), &v["notes"]), (None, &json!([rustgis_engine::cmd::service::AREA_ACROSS_ANTIMERIDIAN])), "{v}");
    let v = search(&mut s, json!([-43, -21, -42, -20]));
    assert!(v["request"].as_str().unwrap_or_default().contains("BoundingBox") && v.get("notes").is_none(), "{v}");
}

/// A KMZ's ground overlays become raster layers kept in the project; a KML whose picture is a web
/// address or outside its folder says so.
#[test]
fn kml_ground_overlays_become_rasters() {
    use base64::Engine;
    let mut red = tiny_skia::Pixmap::new(8, 8).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let doc = r#"<kml xmlns="http://www.opengis.net/kml/2.2"><Document>
<Placemark><name>P</name><Point><coordinates>10.5,40.5</coordinates></Point></Placemark>
<GroundOverlay><name>Red</name><Icon><href>files/red.png</href></Icon><LatLonBox><north>41</north><south>40</south><east>11</east><west>10</west><rotation>10</rotation></LatLonBox></GroundOverlay>
<GroundOverlay><name>Quad</name><Icon><href>files/red.png</href></Icon></GroundOverlay>
</Document></kml>"#;
    let kmz = rustgis_data::zip::write(&[("doc.kml".into(), doc.as_bytes().to_vec()), ("files/red.png".into(), red.encode_png().unwrap())])
        .unwrap();
    let mut s = new_session(Project::default());
    let b64 = base64::engine::general_purpose::STANDARD.encode(&kmz);
    let r = s.run("layer.addDataBytes", &json!({"fileName": "site.kmz", "data": b64})).unwrap();
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(2), "{r}");
    let overlay = s.map().layer_by_name("Red").unwrap();
    assert!(overlay.raster.as_ref().is_some_and(|r| r.data.is_some()));
    assert!(s.notices.iter().any(|n| n.text.contains("1 ground overlays without a picture or a box")));
    // The project keeps the picture.
    let text = serde_json::to_string(&s.project).unwrap();
    let mut t = new_session(Project::default());
    t.run("project.openText", &json!({"text": text})).unwrap();
    assert!(t.map().layer_by_name("Red").and_then(|l| l.raster.as_ref()).is_some_and(|r| r.data.is_some()));
    // A KML of overlays only, whose pictures aren't readable from where it is.
    let dir = std::env::temp_dir().join(format!("rustgis-overlay-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let only = r#"<kml><GroundOverlay><name>Far</name><Icon><href>../secret.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
<GroundOverlay><name>Web</name><Icon><href>https://example.com/x.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
<GroundOverlay><name>Here</name><Icon><href>red.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
<GroundOverlay><name>Folder</name><Icon><href>folder.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
<GroundOverlay><name>Gone</name><Icon><href>gone.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
<GroundOverlay><name>Through</name><Icon><href>red.png/x.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></kml>"#;
    std::fs::write(dir.join("o.kml"), only).unwrap();
    std::fs::create_dir_all(dir.join("folder.png")).unwrap();
    std::fs::write(dir.join("red.png"), red.encode_png().unwrap()).unwrap();
    let mut u = new_session(Project::default());
    u.run("layer.addData", &json!({"path": dir.join("o.kml").display().to_string()})).unwrap();
    assert!(u.map().layer_by_name("Here").is_some());
    assert!(u.map().layer_by_name("Far").is_none() && u.map().layer_by_name("Web").is_none());
    assert!(u.notices.iter().any(|n| n.text.contains("Far (its picture ../secret.png isn't in the file or beside it)")));
    for name in ["Folder", "Gone", "Through"] {
        assert!(u.map().layer_by_name(name).is_none(), "{name}");
    }
    // A picture beside it that can't be read says why, not that it's missing.
    assert!(u.notices.iter().any(|n| n.text.contains("Folder (its picture folder.png can't be read:") && n.text.contains("isn't a file")));
    assert!(!u.notices.iter().any(|n| n.text.contains("folder.png isn't in the file")));
    // One missing beside it (or under a file named as a folder) is said to be missing.
    for name in ["Gone (its picture gone.png", "Through (its picture red.png/x.png"] {
        assert!(u.notices.iter().any(|n| n.text.contains(&format!("{name} isn't in the file or beside it)"))), "{name}: {:?}", u.notices);
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pmtiles_from_network_shares_are_refused() {
    let mut s = new_session(Project::default());
    for p in [r"\\attacker\share\x.pmtiles", "//attacker/share/x.pmtiles", "file://attacker/share/x.pmtiles"] {
        assert!(s.run("map.addTiles", &json!({"url": p, "kind": "pmtiles"})).is_err(), "{p}");
    }
    assert!(rustgis_engine::render::rustgis_tiles::pmtiles::check_local(r"\\attacker\share\x.pmtiles").is_err());
    assert!(rustgis_engine::render::rustgis_tiles::pmtiles::check_local("/data/x.pmtiles").is_ok());
}

/// A GeoPackage with more feature tables than are added at once says which were left out, in the
/// result and in a notice (issue #85); `info.fileLayers` lists them all.
#[test]
fn geopackage_table_cap_is_reported() {
    let dir = std::env::temp_dir().join(format!("rustgis-gpkg-cap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("many.gpkg");
    let _ = std::fs::remove_file(&path);
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER, definition TEXT, description TEXT);
         INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84', 4326, 'EPSG', 4326, '', '');
         CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT, description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
         CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z TINYINT, m TINYINT);",
    )
    .unwrap();
    let mut blob = b"GP\x00\x01".to_vec();
    blob.extend_from_slice(&4326i32.to_le_bytes());
    blob.extend(rustgis_data::wkb::encode(&rustgis_data::Geometry::Point(rustgis_data::Coord::new(2.35, 48.85))));
    for i in 1..=34 {
        let t = format!("t_{i:02}");
        c.execute_batch(&format!(
            "INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('{t}', 'features', 4326);
             INSERT INTO gpkg_geometry_columns VALUES ('{t}', 'geom', 'POINT', 4326, 0, 0);
             CREATE TABLE {t} (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom BLOB);"
        ))
        .unwrap();
        c.execute(&format!("INSERT INTO {t} (geom) VALUES (?1)"), [&blob]).unwrap();
    }
    drop(c);
    let p = path.display().to_string();

    let mut s = new_session(Project::default());
    let listed = s.run("info.fileLayers", &json!({"path": p})).unwrap();
    assert_eq!(listed["count"], 34);
    assert_eq!(listed["layers"][33], "t_34");

    let mark = s.notice_mark();
    let r = s.run("layer.addData", &json!({"path": p})).unwrap();
    assert_eq!(r["layers"].as_array().map(Vec::len), Some(32));
    assert_eq!(r["tables"], 34);
    assert_eq!(r["skipped"], json!(["t_33", "t_34"]));
    assert_eq!(r["skippedCount"], 2);
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("first 32 of 34 tables")), "{said:?}");
    // A table past the cap is added by name.
    let one = s.run("layer.addData", &json!({"path": p, "layer": "t_34"})).unwrap();
    assert!(one.get("skipped").is_none());
    assert_eq!(s.map().layers.len(), 33);
    // The pure-Rust reader the web app lists an upload's tables with sees them all.
    let listed =
        rustgis_data::source::gpkg_mem::layers(rustgis_data::source::Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()))).unwrap();
    assert_eq!(listed.len(), 34);
    assert!(s.run("info.fileLayers", &json!({"path": dir.join("none.geojson").display().to_string()})).is_err());
    let notes = dir.join("notes.rgis");
    std::fs::write(&notes, "{}").unwrap();
    assert!(s.run("info.fileLayers", &json!({"path": notes.display().to_string()})).is_err(), "not a data file");
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn geopackage_catalog_is_required_for_empty_layer_lists() {
    let dir = std::env::temp_dir().join(format!("rustgis-gpkg-empty-list-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("plain.gpkg");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE notes(value TEXT)").unwrap();
    drop(conn);
    for valid in [false, true] {
        if valid {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE gpkg_contents(table_name TEXT,data_type TEXT)").unwrap();
        }
        let mut session = new_session(Project::default());
        let result = session.run("info.fileLayers", &json!({"path":path}));
        let shared = rustgis_data::source::Shared(std::sync::Arc::new(std::fs::read(&path).unwrap()));
        let uploaded = rustgis_data::source::gpkg_mem::layers(shared);
        if valid {
            assert_eq!(result.unwrap()["count"], 0);
            assert!(uploaded.unwrap().is_empty());
        } else {
            assert!(result.is_err_and(|error| error.to_string().contains("not a GeoPackage")));
            assert!(uploaded.is_err_and(|error| error.to_string().contains("not a GeoPackage")));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn ambiguous_polar_areas_are_refused_before_attributes_or_joins_are_written() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let bad = vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)];
    let world = vec![c(-180.0, -90.0), c(180.0, -90.0), c(180.0, 90.0), c(-180.0, 90.0)];
    let mut polar = Dataset::new("Polar", GeometryType::Polygon, vec![Field::new("area", FieldType::Double)]);
    polar.push(Some(Geometry::Polygon(vec![vec![bad.clone()]])), vec![Value::Float(12.0)]);
    polar.push(Some(Geometry::Polygon(vec![vec![world, bad]])), vec![Value::Float(24.0)]);
    let clean_ring = vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)];
    polar.push(Some(Geometry::Polygon(vec![vec![clean_ring.clone()]])), vec![Value::Float(36.0)]);
    let mut clean = Dataset::new("Clean", GeometryType::Polygon, vec![Field::new("area", FieldType::Double)]);
    clean.push(Some(Geometry::Polygon(vec![vec![clean_ring]])), vec![Value::Float(0.0)]);
    let mut s = new_session(Project::default());
    s.map_mut().add_dataset(polar);
    s.map_mut().add_dataset(clean);
    for (command, params) in [
        ("edit.calculateField", json!({"layer":"Polar", "field":"area", "expression":"$area"})),
        (
            "edit.calculateGeometry",
            json!({"layer":"Polar", "field":"area", "property":"area", "unit":"m2", "scope":"all", "overwrite":true}),
        ),
        ("gp.run", json!({"tool":"calculateGeometry", "params":{"input":"Polar"}})),
        ("gp.run", json!({"tool":"spatialJoin", "params":{"target":"Polar", "join":"Clean", "match":"Largest overlap"}})),
        ("gp.run", json!({"tool":"spatialJoin", "params":{"target":"Clean", "join":"Polar", "match":"Largest overlap"}})),
    ] {
        let error = s.run(command, &params).unwrap_err().to_string();
        assert!(error.contains("Polar") && error.contains("2 ring(s) in 2 feature(s)") && error.contains("area is ambiguous"), "{error}");
        let layer = s.map().layer_by_name("Polar").unwrap();
        assert_eq!(layer.dataset.fields.len(), 1);
        assert_eq!(layer.dataset.value(0, 0), &Value::Float(12.0));
        assert_eq!(layer.dataset.value(1, 0), &Value::Float(24.0));
        assert_eq!(s.map().layers.len(), 2);
    }
    // The same operations still work for ordinary polygons.
    s.run("edit.calculateField", &json!({"layer":"Clean", "field":"area", "expression":"$area"})).unwrap();
    assert!(s.map().layer_by_name("Clean").unwrap().dataset.value(0, 0).as_f64().is_some_and(|area| area > 0.0));
    s.run("gp.run", &json!({"tool":"calculateGeometry", "params":{"input":"Clean"}})).unwrap();
    s.run("gp.run", &json!({"tool":"spatialJoin", "params":{"target":"Clean", "join":"Clean", "match":"Largest overlap"}})).unwrap();
    // Attribute-table calculations and joins honor a selection of clean features.
    let polar_id = s.map().layer_by_name("Polar").unwrap().id;
    s.map_mut().layer_mut(polar_id).unwrap().selection = vec![2];
    s.run(
        "edit.calculateGeometry",
        &json!({"layer":"Polar", "field":"area", "property":"area", "unit":"m2", "scope":"selected", "overwrite":true}),
    )
    .unwrap();
    let layer = s.map().layer_by_name("Polar").unwrap();
    assert_eq!(layer.dataset.value(0, 0), &Value::Float(12.0));
    assert_eq!(layer.dataset.value(1, 0), &Value::Float(24.0));
    assert!(layer.dataset.value(2, 0).as_f64().is_some_and(|area| area > 1e9));
    for (target, join) in [("Clean", "Polar"), ("Polar", "Clean")] {
        s.run("gp.run", &json!({"tool":"spatialJoin", "params":{"target":target, "join":join, "match":"Largest overlap"}})).unwrap();
    }
}

#[test]
fn tabulate_intersection_refuses_ambiguous_input_denominators() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let mut bad = Dataset::new("Bad zone", GeometryType::Polygon, vec![Field::new("zone", FieldType::Integer)]);
    bad.push(
        Some(Geometry::Polygon(vec![vec![vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]]])),
        vec![Value::Int(1)],
    );
    let mut clean = Dataset::new("Clean class", GeometryType::Polygon, vec![Field::new("zone", FieldType::Integer)]);
    clean.push(
        Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)]]])),
        vec![Value::Int(1)],
    );
    let mut session = new_session(Project::default());
    session.map_mut().add_dataset(bad);
    session.map_mut().add_dataset(clean);
    for (zones, classes) in [("Bad zone", "Clean class"), ("Clean class", "Bad zone")] {
        let result =
            session.run("gp.run", &json!({"tool":"tabulateIntersection","params":{"zones":zones,"zoneFields":"zone","classes":classes}}));
        let shown = format!("{result:?}");
        assert!(
            result.is_err_and(|e| e.to_string().contains("1 ring(s) in 1 feature(s)")),
            "ambiguous input must be refused before coverage percentages: {shown}"
        );
        assert_eq!(session.map().layers.len(), 2);
    }
}

#[test]
fn area_stored_expressions_keep_clean_rows_and_report_unavailable_values() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let c = Coord::new;
    let clean = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]]);
    let mut data =
        Dataset::new("Stored area", GeometryType::Polygon, vec![Field::new("n", FieldType::Double), Field::new("extra", FieldType::Text)]);
    data.push(Some(clean.clone()), vec![Value::Float(1.0), Value::Text("x".into())]);
    data.push(Some(clean), vec![Value::Float(2.0), Value::Text("x".into())]);
    let mut setup = new_session(Project::default());
    let id = setup.map_mut().add_dataset(data);
    setup
        .run("data.attributeRule", &json!({"layer":"Stored area","name":"area","kind":"calculation","field":"n","expression":"$area"}))
        .unwrap();
    let layer = setup.map_mut().layer_mut(id).unwrap();
    layer.definition_query = Some("$area > 0 AND n = 1".into());
    layer.symbol_by.size = Some("$area".into());
    layer.labels.default.by.text = Some("$area".into());
    let clean_session = new_session(setup.project.clone());
    assert!(!clean_session.notices.iter().any(|notice| notice.text.contains("area is ambiguous")));
    setup.map_mut().layer_mut(id).unwrap().dataset.features.edit_rows(|rows| {
        rows[1].geometry = Some(Geometry::Polygon(vec![vec![vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]]]));
    });
    let mut session = new_session(setup.project.clone());
    let layer = session.map().layer(id).unwrap();
    assert_eq!(layer.visible_rows(), [true, false]);
    assert!(!layer.styler(None).is_plain());
    let labels = rustgis_map::label_by::LabelExprs::new(&layer.labels.default.by, &layer.dataset, None).unwrap();
    assert!(labels.has_text() && labels.text(&layer.dataset, 0).flatten().is_some());
    assert_eq!(session.notices.iter().filter(|notice| notice.text.contains("1 ring(s) in 1 feature(s)")).count(), 1);
    session.run("edit.deleteField", &json!({"layer":"Stored area","field":"extra"})).unwrap();
    let layer = session.map().layer(id).unwrap();
    assert!(layer.definition_query.is_some());
    assert_eq!(layer.design.rules.len(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn streamed_non_local_source_error_remains_unsaid_for_its_own_reporting() {
    use rustgis_map::source::SourceLayer;

    let mut session = new_session(Project::default());
    let mut source = SourceLayer::default();
    source.path = Some("https://example.invalid/sites.fgb".into());
    source.error = Some("the server refused the read".into());
    assert!(source.linked_file().is_none());
    let id = session.map_mut().add_streamed("Remote sites", source);
    let mark = session.notice_mark();
    for _ in 0..2 {
        session.notice_landed_rasters();
    }
    assert!(session.notices_since(mark).is_empty());
    // Local-file notices must leave the failure available to the remote source's reporter.
    let source = session.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap();
    assert_eq!(source.error_unsaid().as_deref(), Some("the server refused the read"));
    assert!(source.error_unsaid().is_none());
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn streamed_source_recovery_between_notice_passes_reports_the_same_failure_again() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    use rustgis_engine::render;
    use rustgis_map::source::SourceLayer;

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rustgis-source-recovery-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut data = Dataset::new("sites", GeometryType::Point, vec![]);
    data.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    for ext in ["fgb", "shp"] {
        let path = dir.join(format!("sites.{ext}"));
        let parked = dir.join(format!("moved.{ext}"));
        rustgis_data::io::write_path(&data, &path).unwrap();
        let source = SourceLayer::from_path(path.to_string_lossy(), None, rustgis_data::source::open_path(&path, None).unwrap());
        let mut session = new_session(Project::default());
        let id = session.map_mut().add_streamed("Survey sites", source);
        let view = render::View { width: 120.0, height: 90.0, pixels_per_point: 1.0, camera: session.map().camera, sky: false };
        assert!(render::render_png(session.map_mut(), &view).is_ok());
        let mark = session.notice_mark();
        let mut first_error = None;
        for step in 0..3 {
            if step == 1 {
                std::fs::rename(&parked, &path).unwrap();
            } else {
                std::fs::rename(&path, &parked).unwrap();
            }
            if ext == "fgb" {
                session.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().reset();
            }
            // Complete Shapefile reads happen on a render copy; window reads land on the layer.
            // Its window stays cached so adopting the complete traversal keeps the owning rows.
            let result = if ext == "shp" {
                let mut copy = session.map().clone();
                let result = render::render_png(&mut copy, &view);
                session.map_mut().adopt_caches(&copy);
                result
            } else {
                render::render_png(session.map_mut(), &view)
            };
            let error = session.map().layer(id).unwrap().source.as_ref().unwrap().error.clone();
            if step == 1 {
                assert!(result.is_ok(), "{ext}: {result:?}");
                assert!(error.is_none(), "{ext}: {error:?}");
                // No notice pass sees the successful read before the identical failure returns.
                continue;
            }
            assert!(error.is_some(), "{ext}: {result:?}");
            if step == 0 {
                first_error = error;
            } else {
                assert_eq!(error, first_error, "the failure must be identical");
            }
            session.notice_landed_rasters();
            session.notice_landed_rasters();
            let notices: Vec<_> = session.notices_since(mark).iter().filter(|n| n.error && n.text.contains("Survey sites")).collect();
            assert_eq!(notices.len(), if step == 0 { 1 } else { 2 }, "{ext}: {notices:?}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn missing_read_in_place_file_names_layer_and_path_once() {
    use rustgis_analysis::control::Control;
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    use rustgis_engine::{
        cmd::exports::{export_land, export_start},
        render,
    };
    use rustgis_map::source::SourceLayer;

    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rustgis-missing-source-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut data = Dataset::new("sites", GeometryType::Point, vec![]);
    data.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    // Both command-line dispatch and the app's worker must report a successful export's gap
    // immediately for each output, without relying on a later screen frame.
    let check_exports = |saved: &str, missing: bool, path: &std::path::Path, other: &std::path::Path| {
        for background in [false, true] {
            for (command, file) in [
                ("share.exportMap", "map.png"),
                ("share.exportMap", "map.tif"),
                ("layout.export", "page.png"),
                ("layout.export", "page.pdf"),
                ("layout.export", "page.svg"),
            ] {
                let mut session = new_session(serde_json::from_str(saved).unwrap());
                for attempt in 0..2 {
                    let mark = session.notice_mark();
                    let output = dir.join(format!("missing-{missing}-background-{background}-attempt-{attempt}-{file}"));
                    assert!(!output.exists(), "each export must create a new output: {}", output.display());
                    let params = json!({"path": output, "width": 160, "height": 120, "dpi": 48});
                    if background {
                        let run = export_start(&mut session, command, &params).unwrap();
                        let started = run.started();
                        export_land(&mut session, started, run.run(&Control::new())).unwrap();
                    } else {
                        session.run(command, &params).unwrap();
                    }
                    assert!(output.is_file(), "{command} did not write {}", output.display());
                    let notices: Vec<_> = session.notices_since(mark).iter().filter(|n| n.text.contains("Survey sites")).collect();
                    assert_eq!(notices.len(), usize::from(missing), "{command} {file} background={background}: {notices:?}");
                    if missing {
                        assert!(notices[0].error);
                        assert!(notices[0].text.contains(output.to_str().unwrap()), "{notices:?}");
                        for detail in [
                            "2 linked layers",
                            "Boundary sites",
                            path.to_str().unwrap(),
                            other.to_str().unwrap(),
                            "moved or deleted",
                            "Repair Data Source",
                        ] {
                            assert!(notices[0].text.contains(detail), "missing {detail:?} in {notices:?}");
                        }
                        assert_eq!(notices[0].text.matches("Repair Data Source").count(), 1);
                    }
                    session.notice_landed_rasters();
                    assert_eq!(
                        session.notices_since(mark).iter().filter(|n| n.text.contains("Survey sites")).count(),
                        usize::from(missing),
                        "screen redraw must not repeat the export's failure"
                    );
                }
            }
        }
    };
    for ext in ["shp", "fgb", "parquet", "gpkg"] {
        let path = dir.join(format!("sites.{ext}"));
        rustgis_data::io::write_path(&data, &path).unwrap();
        let mut session = new_session(Project::default());
        let source = SourceLayer::from_path(path.to_string_lossy(), None, rustgis_data::source::open_path(&path, None).unwrap());
        let id = session.map_mut().add_streamed("Survey sites", source);
        // A moved folder can break several links at once: one counted notice names both.
        let other = dir.join("boundaries.fgb");
        if ext == "fgb" {
            rustgis_data::io::write_path(&data, &other).unwrap();
            let source = SourceLayer::from_path(other.to_string_lossy(), None, rustgis_data::source::open_path(&other, None).unwrap());
            session.map_mut().add_streamed("Boundary sites", source);
        }
        let view = render::View { width: 160.0, height: 120.0, pixels_per_point: 1.0, camera: session.map().camera, sky: false };
        let mark = session.notice_mark();
        assert!(render::render_png(session.map_mut(), &view).is_ok(), "{ext}: intact file");
        session.notice_landed_rasters();
        assert!(session.notices_since(mark).is_empty(), "{:?}", session.notices_since(mark));
        if ext == "fgb" {
            session.run("layout.new", &json!({"template": "map"})).unwrap();
        }
        let saved = serde_json::to_string(&session.project).unwrap();
        if ext == "fgb" {
            check_exports(&saved, false, &path, &other);
        }
        // Discard the cached window so the next view must read the file again.
        for layer in &mut session.map_mut().layers {
            layer.source.as_mut().unwrap().reset();
        }
        // GeoParquet and GeoPackage retain open file handles: deleting their paths need not
        // interrupt a live reader, but reopening must still report the missing file.
        let mut sessions = if matches!(ext, "parquet" | "gpkg") {
            drop(session);
            Vec::new()
        } else {
            vec![session]
        };
        sessions.push(new_session(serde_json::from_str(&saved).unwrap()));
        std::fs::remove_file(&path).unwrap();
        if ext == "fgb" {
            std::fs::remove_file(&other).unwrap();
        }
        for mut session in sessions {
            let result = render::render_png(session.map_mut(), &view);
            let layer = session.map().layer(id).unwrap();
            let error = format!("{}: {}", layer.name, layer.source.as_ref().unwrap().read_error().unwrap());
            if ext == "shp" {
                // The Shapefile reader already refuses a partial drawing; preserve
                // the named source error at the archive/revision finalizer.
                assert_eq!(result.unwrap_err(), error);
            } else {
                assert!(result.is_ok(), "a failed window source is omitted: {result:?}");
            }
            for detail in ["Survey sites", path.to_str().unwrap(), "moved or deleted", "Repair Data Source"] {
                assert!(error.contains(detail), "missing {detail:?} in {error:?}");
            }
            let mark = session.notice_mark();
            for _ in 0..3 {
                // The screen draws a copy and adopts its errors before the frame's notices.
                let mut worker = session.map().clone();
                let _ = render::render(&mut worker, &view);
                session.map_mut().adopt_caches(&worker);
                session.notice_landed_rasters();
            }
            let notices: Vec<_> = session.notices_since(mark).iter().filter(|n| n.error).collect();
            assert_eq!(notices.len(), 1, "{ext}: {notices:?}");
            for detail in ["Survey sites", path.to_str().unwrap(), "moved or deleted", "Repair Data Source"] {
                assert!(notices[0].text.contains(detail), "{ext}: missing {detail:?} in {notices:?}");
            }
            assert_eq!(notices[0].text.matches("Repair Data Source").count(), 1);
            if ext == "fgb" {
                for detail in ["2 linked layers", "Boundary sites", other.to_str().unwrap()] {
                    assert!(notices[0].text.contains(detail), "missing {detail:?} in {notices:?}");
                }
            }
        }
        if ext == "fgb" {
            check_exports(&saved, true, &path, &other);
            // More broken links than the notice displays still count, and all are marked said.
            let mut folder = new_session(serde_json::from_str(&saved).unwrap());
            let source = folder.map().layer(id).unwrap().source.clone().unwrap();
            for i in 0..5 {
                folder.map_mut().add_streamed(format!("Other sites {i}"), source.clone());
            }
            assert!(render::render_png(folder.map_mut(), &view).is_ok());
            let mark = folder.notice_mark();
            for _ in 0..3 {
                folder.notice_landed_rasters();
            }
            let notices: Vec<_> = folder.notices_since(mark).iter().filter(|n| n.error).collect();
            assert_eq!(notices.len(), 1, "{notices:?}");
            assert_eq!(rustgis_data::error::ErrorCode::from_message(&notices[0].text), Some(rustgis_data::error::ErrorCode::FileNotFound));
            assert!(notices[0].text.starts_with("[error.file-not-found] 7 linked layers"), "{notices:?}");
            assert!(notices[0].text.contains("2 more"), "{notices:?}");
            assert_eq!(notices[0].text.matches("Repair Data Source").count(), 1);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A replacement source must keep the field a heat map weighs by, as a number (#882 piece 8b).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn repair_source_checks_the_heat_map_weight() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let point = || Some(Geometry::Point(Coord::new(8.5, 47.4)));
    let mut data = Dataset::new("Visits", GeometryType::Point, vec![Field::new("visits", FieldType::Double)]);
    data.push(point(), vec![Value::Float(3.0)]);
    let mut session = new_session(Project::default());
    let id = session.map_mut().add_dataset(data);
    session.run("layer.aggregation", &json!({"layer":id, "shape":"heatmap", "weight":"visits"})).unwrap();
    let layer = session.map_mut().layer_mut(id).unwrap();
    layer.labels.default.field.clear();
    let dir = std::env::temp_dir().join(format!("rustgis-heat-repair-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let old = dir.join("old.fgb");
    std::fs::write(&old, rustgis_data::source::fgb::write(&layer.dataset).unwrap()).unwrap();
    let handle = rustgis_data::source::open_path(&old, None).unwrap();
    layer.source = Some(rustgis_map::source::SourceLayer::from_path(old.display().to_string(), None, handle));
    let mut without = Dataset::new("Visits", GeometryType::Point, vec![]);
    without.push(point(), vec![]);
    let mut text = Dataset::new("Visits", GeometryType::Point, vec![Field::new("visits", FieldType::Text)]);
    text.push(point(), vec![Value::Text("many".into())]);
    for (name, replacement, expected) in [
        ("without", without, "has no field visits, which Visits's heat map weight reads"),
        ("text", text, "field visits must remain numeric for Visits's heat map weight"),
    ] {
        let new = dir.join(format!("{name}.fgb"));
        std::fs::write(&new, rustgis_data::source::fgb::write(&replacement).unwrap()).unwrap();
        let error = session.run("layer.repairSource", &json!({"layer":id,"path":new})).unwrap_err();
        assert!(error.contains(expected), "{name}: {error}");
    }
    // An expression of the field is held to the same.
    session.run("layer.aggregation", &json!({"layer":id, "shape":"heatmap", "weight":"visits * 2"})).unwrap();
    let error = session.run("layer.repairSource", &json!({"layer":id,"path":dir.join("text.fgb")})).unwrap_err();
    assert!(error.contains("field visits must remain numeric"), "{error}");
    let error = session.run("layer.repairSource", &json!({"layer":id,"path":dir.join("without.fgb")})).unwrap_err();
    assert!(error.contains("has no field visits, which Visits's heat map weight reads"), "{error}");
    std::fs::remove_dir_all(dir).ok();
}

/// Deleting the field a size mapping reads removes the mapping and says so; undo brings it back.
#[test]
fn deleting_a_field_clears_a_size_mapping_reading_it() {
    let mut s = world();
    let sized = |s: &Session| s.map().layer_by_name("Cities").and_then(|l| l.size_by.clone());
    s.run("layer.symbology", &json!({"layer": "Cities", "type": "unique", "field": "name"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "mag", "type": "double"})).unwrap();
    s.run("layer.sizeBy", &json!({"layer": "Cities", "field": "mag", "min": 0, "max": 10})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "MAG"})).unwrap();
    assert!(sized(&s).is_none());
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("sized by")).map(|n| n.text.clone()).collect();
    assert_eq!(said, ["Cities: its markers were sized by the deleted field mag, so they keep their class sizes"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(sized(&s).map(|b| b.field), Some("mag".into()));
}

#[test]
fn deleting_a_field_clears_the_label_expressions_reading_it() {
    // #2147: a label class's expressions by feature stopped reading a deleted field without a
    // word, the saved project kept them, and Default starting again lost the ones left.
    let mut s = world();
    let about = |s: &Session, mark: u64, word: &str| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains(word)).map(|n| n.text.clone()).collect()
    };
    let labels = |s: &Session| s.map().layer_by_name("Countries").map(|l| l.labels.clone()).unwrap();
    for f in ["tag", "aside"] {
        s.run("edit.addField", &json!({"layer": "Countries", "name": f, "type": "double"})).unwrap();
    }
    s.run("labels.by", &json!({"layer": "Countries", "size": "tag / 10 + 8", "color": "'red'"})).unwrap();
    s.run("labels.class.add", &json!({"layer": "Countries", "name": "Big", "where": "name = 'x'"})).unwrap();
    s.run("labels.by", &json!({"layer": "Countries", "class": "Big", "text": "name || tag", "angle": "TAG"})).unwrap();
    // A field no expression reads goes without a word about the labels.
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "aside"})).unwrap();
    assert_eq!(about(&s, mark, "label"), Vec::<String>::new());
    // Those reading the field go, in every class, the others stay; said once, naming each.
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "tag"})).unwrap();
    let got = labels(&s);
    assert_eq!((got.default.by.size.as_deref(), got.default.by.color.as_deref()), (None, Some("'red'")));
    let big = &got.classes[0].by;
    assert_eq!((big.text.as_ref(), big.size.as_ref(), big.angle.as_ref(), big.color.as_deref()), (None, None, None, Some("'red'")));
    assert_eq!(
        about(&s, mark, "label"),
        ["Countries: its label expressions read the deleted field tag, so they are removed: Default's size; Big's text, size and angle"]
    );
    let saved = serde_json::to_string(&got).unwrap();
    let reopened: rustgis_map::Labeling = serde_json::from_str(&saved).unwrap();
    assert_eq!(reopened, got, "the saved label expressions stay cleared");
    // Undo brings the field and the expressions back.
    s.run("edit.undo", &Value::Null).unwrap();
    let got = labels(&s);
    assert_eq!((got.default.by.size.as_deref(), got.classes[0].by.angle.as_deref()), (Some("tag / 10 + 8"), Some("TAG")));
    // One part of one class.
    s.run("labels.class.remove", &json!({"layer": "Countries", "class": "Big"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "tag"})).unwrap();
    assert_eq!(
        about(&s, mark, "label"),
        ["Countries: its label class Default's size expression read the deleted field tag, so it is removed"]
    );
    // Default on the field, its text reading it too: the text goes, Default starts again on a
    // name-like field keeping the expressions left, and the labels are turned off, said.
    s.run("edit.addField", &json!({"layer": "Countries", "name": "label", "type": "text"})).unwrap();
    s.run("labels.field", &json!({"layer": "Countries", "field": "label"})).unwrap();
    s.run("labels.by", &json!({"layer": "Countries", "text": "upper(label)"})).unwrap();
    assert!(labels(&s).enabled);
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "label"})).unwrap();
    let got = labels(&s);
    assert!(!got.enabled);
    assert_eq!((got.default.by.text, got.default.by.color.as_deref()), (None, Some("'red'")));
    let said = about(&s, mark, "label");
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(said[0], "Countries: its label class Default's text expression read the deleted field label, so it is removed");
    let start =
        format!("Countries: its label class Default labelled the deleted field label, so it starts again on field {}", got.default.field);
    assert_eq!(said[1], format!("{start} with the default text symbol, and the labels are turned off"));
    s.run("edit.undo", &Value::Null).unwrap();
    let got = labels(&s);
    assert!(got.enabled);
    assert_eq!((got.default.field.as_str(), got.default.by.text.as_deref()), ("label", Some("upper(label)")));
    // Labels off: a class set up is still said to start again, with nothing turned off.
    s.run("labels.enable", &json!({"layer": "Countries", "on": false})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "label"})).unwrap();
    let field = labels(&s).default.field;
    assert_eq!(
        about(&s, mark, "starts again"),
        [format!(
            "Countries: its label class Default labelled the deleted field label, so it starts again on field {field} with the default text symbol"
        )]
    );
}

#[test]
fn deleting_a_field_clears_the_extrusion_marker_rotation_and_symbol_expressions_reading_it() {
    // #2081: the extrusion's height and base, the marker rotation and the symbol's expressions
    // by feature stopped reading a deleted field without a word, and the saved project kept its
    // name for a field added later.
    let mut s = world();
    let x = |s: &Session| s.map().layer_by_name("Countries").and_then(|l| l.extrusion.clone()).unwrap();
    let about = |s: &Session, mark: u64, word: &str| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains(word)).map(|n| n.text.clone()).collect()
    };
    for f in ["tall", "low", "both", "spare"] {
        s.run("edit.addField", &json!({"layer": "Countries", "name": f, "type": "double"})).unwrap();
    }
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "field", "field": "tall", "factor": 2})).unwrap();
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": "low", "base": 5})).unwrap();
    let height = x(&s).height;
    // A field the extrusion doesn't read goes without a word about it.
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "spare"})).unwrap();
    assert_eq!((x(&s).field.as_deref(), x(&s).base_field.as_deref()), (Some("tall"), Some("low")));
    assert_eq!(about(&s, mark, "extrusion"), Vec::<String>::new());
    // A refused deletion changes nothing and says nothing about the extrusion.
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": "low is null"})).unwrap();
    let mark = s.notice_mark();
    assert!(s.run("edit.deleteField", &json!({"layer": "Countries", "field": "low"})).is_err());
    assert_eq!(x(&s).base_field.as_deref(), Some("low"));
    assert_eq!(about(&s, mark, "extrusion"), Vec::<String>::new());
    s.run("layer.definitionQuery", &json!({"layer": "Countries", "where": ""})).unwrap();
    // The base's field (named in another case): the base goes back to its constant, the height
    // keeps its field, said once.
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "LOW"})).unwrap();
    let got = x(&s);
    assert_eq!((got.base_field.as_deref(), got.base, got.field.as_deref(), got.factor), (None, 5.0, Some("tall"), 2.0));
    assert_eq!(about(&s, mark, "extrusion"), ["Countries: its extrusion's base read the deleted field low, so it uses its constant base"]);
    // Undo brings the field and the base's reference back.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(x(&s).base_field.as_deref(), Some("low"));
    // The height's field: the height goes back to its constant.
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "tall"})).unwrap();
    let got = x(&s);
    assert_eq!((got.field.as_deref(), got.height, got.base_field.as_deref()), (None, height, Some("low")));
    assert_eq!(
        about(&s, mark, "extrusion"),
        ["Countries: its extrusion's height read the deleted field tall, so it uses its constant height"]
    );
    // Both on one field: both cleared, one notice naming both, and the saved extrusion forgets it.
    s.run("layer.extrusion", &json!({"layer": "Countries", "type": "field", "field": "both"})).unwrap();
    s.run("layer.extrusionBase", &json!({"layer": "Countries", "field": "both"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "both"})).unwrap();
    let got = x(&s);
    assert_eq!((got.field.as_deref(), got.base_field.as_deref()), (None, None));
    assert_eq!(
        about(&s, mark, "extrusion"),
        ["Countries: its extrusion's height and base read the deleted field both, so it uses its constant height and base"]
    );
    let saved = serde_json::to_string(&got).unwrap();
    assert!(!saved.contains("\"both\""), "{saved}");
    // The marker rotation: one on another field stays; one on the field (set in another case) goes.
    let r = |s: &Session| s.map().layer_by_name("Cities").and_then(|l| l.marker_rotation.clone());
    for f in ["angle", "other"] {
        s.run("edit.addField", &json!({"layer": "Cities", "name": f, "type": "double"})).unwrap();
    }
    s.run("layer.markerRotation", &json!({"layer": "Cities", "field": "ANGLE", "counterclockwise": true})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "other"})).unwrap();
    assert!(r(&s).is_some());
    assert_eq!(about(&s, mark, "markers"), Vec::<String>::new());
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "angle"})).unwrap();
    assert!(r(&s).is_none());
    assert_eq!(about(&s, mark, "markers"), ["Cities: its markers turned by the deleted field angle, so they are no longer turned"]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(r(&s).map(|r| (r.field, r.counterclockwise)), Some(("ANGLE".to_string(), true)));
    // The symbol's expressions by feature: those reading the field go, the others stay (one that
    // read no field, one that named a field already gone); said once per layer, naming each.
    let by = |s: &Session, layer: &str| s.map().layer_by_name(layer).map(|l| l.symbol_by.clone()).unwrap();
    s.run("edit.addField", &json!({"layer": "Countries", "name": "shade", "type": "double"})).unwrap();
    s.run("layer.symbolBy", &json!({"layer": "Countries", "fill": "CASE WHEN shade > 1 THEN 'red' ELSE 'blue' END", "strokeWidth": "2"}))
        .unwrap();
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    s.map_mut().layer_mut(countries).unwrap().symbol_by.stroke = Some("CASE WHEN ghost > 1 THEN 'red' ELSE 'blue' END".into());
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": "shade"})).unwrap();
    let got = by(&s, "Countries");
    assert_eq!((got.fill, got.stroke_width.as_deref()), (None, Some("2")));
    assert!(got.stroke.is_some_and(|t| t.contains("ghost")), "an expression that read nothing before stays");
    assert_eq!(
        about(&s, mark, "expression"),
        ["Countries: its symbol's fill colour expression read the deleted field shade, so it is removed"]
    );
    for f in ["turn", "aside"] {
        s.run("edit.addField", &json!({"layer": "Cities", "name": f, "type": "double"})).unwrap();
    }
    s.run("layer.symbolBy", &json!({"layer": "Cities", "size": "turn / 10 + 4", "fill": "'red'", "angle": "TURN"})).unwrap();
    s.run("layer.symbolBy", &json!({"layer": "Cities", "stroke": "CASE WHEN turn > 1 THEN 'black' ELSE 'white' END"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "aside"})).unwrap();
    assert_eq!(about(&s, mark, "expression"), Vec::<String>::new());
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "turn"})).unwrap();
    let got = by(&s, "Cities");
    assert_eq!((got.size, got.fill.as_deref(), got.stroke, got.angle), (None, Some("'red'"), None, None));
    assert_eq!(
        about(&s, mark, "expression"),
        ["Cities: its symbol's size, outline colour and angle expressions read the deleted field turn, so they are removed"]
    );
    s.run("edit.undo", &Value::Null).unwrap();
    let got = by(&s, "Cities");
    assert_eq!((got.size.as_deref(), got.angle.as_deref()), (Some("turn / 10 + 4"), Some("TURN")));
    // Two fields named the same but for case: `pop` reads the first, which deleting `Pop` removes.
    // Its text would still parse, reading the second, so it is judged by the field it read.
    s.run("layer.addDataText", &json!({"fileName": "twins.csv", "text": "lon,lat,Pop,pop\n1,2,5,0\n3,4,0,5\n"})).unwrap();
    s.run("layer.symbolBy", &json!({"layer": "twins", "size": "pop * 2"})).unwrap();
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "twins", "field": "Pop"})).unwrap();
    assert_eq!(by(&s, "twins").size, None);
    assert_eq!(about(&s, mark, "expression"), ["twins: its symbol's size expression read the deleted field Pop, so it is removed"]);
}

/// Extruding several layers whose diagrams the extrusion hides says so once, with how many more
/// layers it holds for; layers without a diagram say nothing (#2160).
#[test]
fn extruding_several_layers_gives_one_notice_for_their_hidden_diagrams() {
    let mut s = world();
    let square = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"h": 10, "k": 2},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}}]}"#;
    for name in ["A", "B", "C"] {
        s.run("layer.addDataText", &json!({"fileName": format!("{name}.geojson"), "text": square, "name": name})).unwrap();
    }
    let hidden = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("its diagram doesn't show")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    // No diagram: nothing to say.
    let mark = s.notice_mark();
    s.run("layer.extrusion", &json!({"layer": ["A", "B", "C"], "type": "field", "field": "h"})).unwrap();
    assert!(hidden(&s, mark).is_empty(), "{:?}", hidden(&s, mark));
    for (name, n) in [("A", 0), ("B", 1), ("C", 2)] {
        s.run("layer.diagram", &json!({"layer": name, "kind": "pie", "fields": ["h", "k"]})).unwrap();
        let mark = s.notice_mark();
        let layers: Vec<&str> = ["A", "B", "C"][..=n].to_vec();
        s.run("layer.extrusion", &json!({"layer": layers, "type": "field", "field": "h"})).unwrap();
        let said = hidden(&s, mark);
        assert_eq!(said.len(), 1, "one notice: {said:?}");
        let more = match n {
            0 => None,
            1 => Some("(and 1 more layer like it)"),
            _ => Some("(and 2 more layers like it)"),
        };
        assert!(said[0].starts_with("Layer 'A'"), "{said:?}");
        match more {
            Some(m) => assert!(said[0].ends_with(m), "{said:?}"),
            None => assert!(!said[0].contains("more layer"), "{said:?}"),
        }
    }
}

#[test]
fn area_stale_calculation_targets_do_not_block_edits() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_map::design::{AttributeRule, RuleKind};
    let c = Coord::new;
    let mut data = Dataset::new("Stale area", GeometryType::Polygon, vec![Field::new("value", FieldType::Double)]);
    data.push(
        Some(Geometry::Polygon(vec![vec![vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]]])),
        vec![Value::Float(1.0)],
    );
    let mut session = new_session(Project::default());
    let id = session.map_mut().add_dataset(data);
    session.map_mut().layer_mut(id).unwrap().design.rules.push(AttributeRule {
        name: "stale".into(),
        kind: RuleKind::Calculation,
        field: "gone".into(),
        expression: "$area".into(),
    });
    session.run("edit.setValue", &json!({"layer":"Stale area","row":0,"field":"value","value":2})).unwrap();
    session.map_mut().layer_mut(id).unwrap().design.rules.push(AttributeRule {
        name: "constraint".into(),
        kind: RuleKind::Constraint,
        field: String::new(),
        expression: "$area > 0".into(),
    });
    assert!(session.run("edit.setValue", &json!({"layer":"Stale area","row":0,"field":"value","value":3})).is_err());
    assert_eq!(session.map().layer(id).unwrap().dataset.value(0, 0), &Value::Float(2.0));
}

#[test]
fn area_archive_restore_cannot_invalidate_a_saved_filter() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let c = Coord::new;
    let mut data = Dataset::new("Archived area", GeometryType::Polygon, vec![]);
    data.push(Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]])), vec![]);
    let mut session = new_session(Project::default());
    let id = session.map_mut().add_dataset(data);
    let layer = session.map_mut().layer_mut(id).unwrap();
    let clean = layer.dataset.features[0].clone();
    let mut bad = clean.clone();
    bad.geometry = Some(Geometry::Polygon(vec![vec![vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)]]]));
    layer.design.archive =
        Some(vec![rustgis_map::design::ArchiveEntry { time: 10.0, id: clean.id, before: Some(bad), after: Some(clean.clone()) }]);
    layer.definition_query = Some("$area > 0".into());
    let result = session.run("data.archiveRestore", &json!({"layer":"Archived area","time":0}));
    assert!(result.is_err_and(|error| error.to_string().contains("area is ambiguous")));
    assert_eq!(session.map().layer(id).unwrap().dataset.features[0], clean);
}
