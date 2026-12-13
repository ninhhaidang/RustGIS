//! A layout table's fields, text size and header (#3409), and what its box leaves out (#3416).

use super::*;

/// A map layout with a table of Countries; the table's element id.
fn tabled() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries"})).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored table `id`, as the project saves it.
fn table(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Table"].clone()
}

/// Two field names of Countries, the second before the first.
fn two_fields(s: &Session) -> [String; 2] {
    let ds = &s.map().layer_by_name("Countries").unwrap().dataset;
    [ds.fields[1].name.clone(), ds.fields[0].name.clone()]
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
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
fn a_table_without_the_new_options_saves_none_of_them() {
    let (mut s, id) = tabled();
    let stored = table(&s, id);
    for key in ["fields", "text_size", "header"] {
        assert!(stored.get(key).is_none(), "{key}: {stored}");
    }
    // On the map view: an open layout is the project's own requirement (#3446).
    s.run("layout.close", &Value::Null).unwrap();
    assert!(serde_json::to_value(&s.project).unwrap().get("requires").is_none());
}

#[test]
fn a_table_added_with_fields_keeps_them_in_the_order_given_by_their_own_names() {
    let (mut s, _) = tabled();
    let [b, a] = two_fields(&s);
    let given = json!([b.to_uppercase(), a.to_lowercase()]);
    let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "fields": given})).unwrap();
    assert_eq!(table(&s, out["element"].as_u64().unwrap())["fields"], json!([b, a]));
}

#[test]
fn a_field_the_layer_does_not_have_or_named_twice_is_refused() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    for (fields, said) in
        [(json!([b, "nope"]), "no field 'nope'"), (json!([b, b]), "twice"), (json!([b.to_lowercase(), b.to_uppercase()]), "twice")]
    {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "fields": fields}), said);
        refused(&mut s, "layout.update", json!({"element": id, "fields": fields}), said);
    }
}

/// A field removed after the table chose it keeps its column through later changes of the list;
/// a name the table doesn't hold is still refused (#3409).
#[test]
fn a_field_the_table_holds_stays_in_a_new_list_after_the_layer_loses_it() {
    let (mut s, id) = tabled();
    let [b, a] = two_fields(&s);
    update(&mut s, id, json!({"fields": [b, a]})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": b})).unwrap();
    update(&mut s, id, json!({"fields": [a, b]})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([a, b]));
    // Only as the table spells it, once, and no other name the layer lacks.
    for (fields, said) in [(json!([a, b.to_uppercase()]), "no field"), (json!([b, b]), "twice"), (json!([b, "nope"]), "no field 'nope'")] {
        refused(&mut s, "layout.update", json!({"element": id, "fields": fields}), said);
    }
    // A new table, or another layer, holds no such name.
    refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "fields": [b]}), "no field");
    refused(&mut s, "layout.update", json!({"element": id, "layer": "Cities", "fields": [b]}), "no field");
    update(&mut s, id, json!({"fields": [a]})).unwrap();
    refused(&mut s, "layout.update", json!({"element": id, "fields": [a, b]}), "no field");
}

/// A field added under another case isn't the one a table lost: its column stays as it is, as it
/// is drawn, while a name the table doesn't hold is still read in any case (#3409).
#[test]
fn a_lost_column_is_not_given_to_a_field_of_another_case() {
    let (mut s, id) = tabled();
    let [b, a] = two_fields(&s);
    update(&mut s, id, json!({"fields": [b, a]})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": b})).unwrap();
    let other = b.to_uppercase();
    s.run("edit.addField", &json!({"layer": "Countries", "name": other, "type": "text"})).unwrap();
    update(&mut s, id, json!({"fields": [a, b]})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([a, b]));
    update(&mut s, id, json!({"fields": [b, other]})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([b, other]));
    update(&mut s, id, json!({"fields": [a.to_uppercase()]})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([a]));
}

#[test]
fn fields_of_the_wrong_type_are_refused() {
    let (mut s, id) = tabled();
    for fields in [json!("NAME"), json!(3), json!(true), json!({}), json!([1]), json!([null])] {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "fields": fields}), "fields is ");
        refused(&mut s, "layout.update", json!({"element": id, "fields": fields}), "fields is ");
    }
}

#[test]
fn an_empty_list_gives_every_field_and_null_leaves_them() {
    let (mut s, id) = tabled();
    for fields in [json!([]), Value::Null] {
        let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "fields": fields})).unwrap();
        assert!(table(&s, out["element"].as_u64().unwrap()).get("fields").is_none());
    }
    let [b, _] = two_fields(&s);
    update(&mut s, id, json!({"fields": [b]})).unwrap();
    update(&mut s, id, json!({"fields": null, "rows": 3})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([b]));
    update(&mut s, id, json!({"fields": []})).unwrap();
    assert!(table(&s, id).get("fields").is_none());
}

#[test]
fn another_layer_drops_the_fields_unless_it_comes_with_its_own() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.fields[0].name.clone();
    update(&mut s, id, json!({"fields": [b]})).unwrap();
    // The same layer named again keeps them.
    update(&mut s, id, json!({"layer": "countries"})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([b]));
    update(&mut s, id, json!({"layer": "Cities"})).unwrap();
    assert!(table(&s, id).get("fields").is_none());
    update(&mut s, id, json!({"layer": "Countries", "fields": [b]})).unwrap();
    update(&mut s, id, json!({"layer": "Cities", "fields": [cities]})).unwrap();
    assert_eq!(table(&s, id)["fields"], json!([cities]));
    // Read against the new layer: one only the old layer has is refused.
    refused(&mut s, "layout.update", json!({"element": id, "layer": "Countries", "fields": ["nope"]}), "no field 'nope'");
}

#[test]
fn dropping_the_fields_for_another_layer_is_said() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.fields[0].name.clone();
    let said = |s: &Session, mark: u64| s.notices_since(mark).iter().any(|n| n.text.contains("shows every field"));
    let counted = format!("Table Frame ({id}) shows every field of Countries: its 1 chosen field(s) belonged to Cities");
    // Nothing chosen, the same layer, or new fields given: nothing is dropped.
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Cities"})).unwrap();
    update(&mut s, id, json!({"layer": "Countries", "fields": [b]})).unwrap();
    update(&mut s, id, json!({"layer": "countries"})).unwrap();
    update(&mut s, id, json!({"layer": "Cities", "fields": [cities]})).unwrap();
    assert!(!said(&s, mark));
    update(&mut s, id, json!({"layer": "Countries"})).unwrap();
    assert!(said(&s, mark));
    assert!(
        s.notices_since(mark).iter().any(|n| n.text.contains(&counted)),
        "{:?}",
        s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>()
    );
}

#[test]
fn a_text_size_is_kept_within_4_to_100_points_and_null_gives_8_back() {
    let (mut s, id) = tabled();
    for size in [4.0, 14.0, 100.0] {
        update(&mut s, id, json!({"textSize": size})).unwrap();
        assert_eq!(table(&s, id)["text_size"], json!(size));
    }
    update(&mut s, id, json!({"textSize": null})).unwrap();
    assert!(table(&s, id).get("text_size").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "textSize": 12})).unwrap();
    assert_eq!(table(&s, out["element"].as_u64().unwrap())["text_size"], json!(12.0));
    for size in [json!(3.9), json!(101), json!(0), json!(-8), json!("big"), json!(true), json!([])] {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "textSize": size}), "textSize is ");
        refused(&mut s, "layout.update", json!({"element": id, "textSize": size}), "textSize is ");
    }
}

#[test]
fn a_header_is_true_or_false() {
    let (mut s, id) = tabled();
    update(&mut s, id, json!({"header": false})).unwrap();
    assert_eq!(table(&s, id)["header"], json!(false));
    update(&mut s, id, json!({"header": null, "rows": 3})).unwrap();
    assert_eq!(table(&s, id)["header"], json!(false));
    update(&mut s, id, json!({"header": true})).unwrap();
    assert!(table(&s, id).get("header").is_none());
    let out = s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "header": false})).unwrap();
    assert_eq!(table(&s, out["element"].as_u64().unwrap())["header"], json!(false));
    for header in [json!("no thanks"), json!(2), json!([])] {
        refused(&mut s, "layout.addElement", json!({"kind": "table", "layer": "Countries", "header": header}), "header ");
        refused(&mut s, "layout.update", json!({"element": id, "header": header}), "header ");
    }
}

#[test]
fn only_tables_take_fields_and_a_header() {
    let (mut s, _) = tabled();
    let other = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].clone();
    for (key, value) in [("fields", json!(["NAME"])), ("header", json!(false))] {
        let mut add = json!({"kind": "legend"});
        add[key] = value.clone();
        refused(&mut s, "layout.addElement", add, "only tables take");
        let mut change = json!({"element": other});
        change[key] = value;
        refused(&mut s, "layout.update", change, "only tables take");
    }
}

#[test]
fn undo_redo_and_a_reopened_project_keep_the_options() {
    let (mut s, id) = tabled();
    let plain = table(&s, id);
    let [b, a] = two_fields(&s);
    update(&mut s, id, json!({"fields": [b, a], "textSize": 14, "header": false})).unwrap();
    let set = table(&s, id);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(table(&s, id), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(table(&s, id), set);
    let saved = serde_json::to_value(&s.project).unwrap();
    let requires = saved["requires"].as_array().unwrap();
    assert!(requires.contains(&json!("layout-table-look")), "{requires:?}");
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&reopened.layouts).unwrap(), saved["layouts"]);
}

const ADVICE: &str = "make it larger, reduce its text size, or show fewer rows or fields";

/// A layout "Tables" over a map with "Parcels" (4 fields, 20 rows) and "Few" (2 fields, 5 rows).
/// At 8 points a column is 23.8 mm wide and a row 4.5 mm high.
fn parcels() -> Session {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};
    let mut s = crate::common::new_session(sample::world_project());
    for (name, fields, rows) in [("Parcels", 4, 20), ("Few", 2, 5)] {
        let fields: Vec<Field> = (1..=fields).map(|i| Field::new(format!("f{i}"), FieldType::Integer)).collect();
        let width = fields.len();
        let mut ds = Dataset::new(name, GeometryType::Point, fields);
        for n in 0..rows {
            ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Int(n); width]);
        }
        s.map_mut().add_dataset(ds);
    }
    s.run("layout.new", &json!({"name": "Tables"})).unwrap();
    s
}

/// What running `command` with `p` says of tables cut by their boxes.
fn cut_said(s: &mut Session, command: &str, p: Value) -> Vec<String> {
    let mark = s.notice_mark();
    s.run(command, &p).unwrap();
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("box shows") || t.contains("show only part")).collect()
}

/// Adds a table of Parcels asking 20 rows in a box of `w` by `h` mm, with `extra` keys; its id
/// and what adding it says.
fn added(s: &mut Session, w: f64, h: f64, extra: Value) -> (u64, Vec<String>) {
    let mut p = json!({"kind": "table", "layer": "Parcels", "rows": 20, "x": 10, "y": 10, "w": w, "h": h});
    if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        p.extend(e.clone());
    }
    let said = cut_said(s, "layout.addElement", p);
    let id = s.project.layouts[0].elements.last().unwrap().id;
    (u64::from(id), said)
}

/// What is said of the one table `id`, which shows `shown`.
fn cut(s: &Session, id: u64, shown: &str) -> String {
    let name = &s.project.layouts[0].element(id as u32).unwrap().name;
    format!("Table \"{name}\" ({id}): its box shows {shown}; {ADVICE}")
}

/// A temporary directory of this thread's, removed however the test ends.
struct Dir(std::path::PathBuf);

impl Dir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-3416-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// What exporting the layout to a file of `ext` says of its tables.
fn table_exported(s: &mut Session, ext: &str) -> Vec<String> {
    let dir = Dir::new("export");
    cut_said(s, "layout.export", json!({"path": dir.0.join(format!("page.{ext}")), "dpi": 36}))
}

/// What a report "R" drawing each of `layouts` as a page after its own says of tables, exported
/// to a file of `ext`.
fn reported(s: &mut Session, layouts: &[&str], ext: &str) -> Vec<String> {
    s.run("report.new", &json!({"layer": "Few", "name": "R"})).unwrap();
    for layout in layouts {
        s.run("report.existingTemplate", &json!({"report": "R", "layout": layout, "end": true})).unwrap();
    }
    let dir = Dir::new("report");
    cut_said(s, "report.export", json!({"report": "R", "path": dir.0.join(format!("r.{ext}")), "dpi": 36}))
}

/// `said` of the table `id`, as a report says it: naming its layout.
fn in_layout(said: &str, id: u64, layout: &str) -> String {
    said.replace(&format!("({id}):"), &format!("({id}) in \"{layout}\":"))
}

#[test]
fn a_table_whose_box_holds_what_it_asks_for_says_nothing() {
    let mut s = parcels();
    let (id, said) = added(&mut s, 100.0, 100.0, json!({}));
    assert!(said.is_empty(), "{said:?}");
    assert!(cut_said(&mut s, "layout.update", json!({"element": id, "textSize": 7})).is_empty());
    assert!(table_exported(&mut s, "png").is_empty());
    // Rows the layer hasn't are not left out.
    let (_, said) = added(&mut s, 100.0, 42.0, json!({"layer": "Few"}));
    assert!(said.is_empty(), "{said:?}");
}

#[test]
fn a_table_added_says_the_rows_and_columns_its_box_leaves_out() {
    let mut s = parcels();
    for (w, h, extra, shown) in [
        (100.0, 42.0, json!({}), "8 of 20 rows"),
        (60.0, 100.0, json!({}), "2 of 4 columns"),
        (60.0, 100.0, json!({"fields": ["f4", "f3", "f2"]}), "2 of 3 columns"),
        (60.0, 42.0, json!({}), "8 of 20 rows and 2 of 4 columns"),
        (100.0, 42.0, json!({"header": false}), "9 of 20 rows"),
        (100.0, 42.0, json!({"textSize": 14}), "4 of 20 rows and 2 of 4 columns"),
        (100.0, 3.0, json!({}), "0 of 20 rows"),
    ] {
        let (id, said) = added(&mut s, w, h, extra.clone());
        assert_eq!(said, [cut(&s, id, shown)], "{w}x{h} {extra}");
    }
}

#[test]
fn a_change_that_moves_what_fits_says_it_and_another_does_not() {
    let mut s = parcels();
    let (id, _) = added(&mut s, 100.0, 100.0, json!({"layer": "Few"}));
    let update = |s: &mut Session, mut p: Value| {
        p["element"] = json!(id);
        cut_said(s, "layout.update", p)
    };
    assert_eq!(update(&mut s, json!({"h": 20})), [cut(&s, id, "3 of 5 rows")]);
    assert_eq!(update(&mut s, json!({"w": 30})), [cut(&s, id, "3 of 5 rows and 1 of 2 columns")]);
    for quiet in [json!({"color": "#112233"}), json!({"name": "Totals"}), json!({"x": 12, "y": 12})] {
        assert!(update(&mut s, quiet.clone()).is_empty(), "{quiet}");
    }
    assert!(update(&mut s, json!({"w": 100, "h": 100})).is_empty());
    assert_eq!(update(&mut s, json!({"w": 60, "layer": "Parcels"})), [cut(&s, id, "2 of 4 columns")]);
    assert_eq!(update(&mut s, json!({"h": 42})), [cut(&s, id, "8 of 20 rows and 2 of 4 columns")]);
    assert_eq!(update(&mut s, json!({"rows": 3})), [cut(&s, id, "2 of 4 columns")]);
    assert!(update(&mut s, json!({"fields": ["f1"]})).is_empty());
    assert_eq!(update(&mut s, json!({"textSize": 100})).len(), 1);
    assert!(update(&mut s, json!({"textSize": 8})).is_empty());
    assert_eq!(update(&mut s, json!({"h": 3, "header": true})), [cut(&s, id, "0 of 3 rows")]);
}

#[test]
fn a_table_that_draws_nothing_of_its_box_says_nothing() {
    let mut s = parcels();
    // Off the page.
    let (_, said) = added(&mut s, 60.0, 42.0, json!({"x": 2000}));
    assert!(said.is_empty(), "{said:?}");
    // Hidden.
    let (id, _) = added(&mut s, 60.0, 42.0, json!({}));
    s.run("layout.update", &json!({"element": id, "visible": false})).unwrap();
    assert!(table_exported(&mut s, "png").is_empty());
    // Shown again, it is cut.
    s.run("layout.update", &json!({"element": id, "visible": true})).unwrap();
    assert_eq!(table_exported(&mut s, "png").len(), 1);
    // Its layer gone: a placeholder.
    let layer = s.map().layer_by_name("Parcels").unwrap().id;
    s.map_mut().layers.retain(|l| l.id != layer);
    assert!(table_exported(&mut s, "png").is_empty());
}

#[test]
fn an_export_says_the_tables_cut_in_one_notice() {
    let mut s = parcels();
    let (a, _) = added(&mut s, 100.0, 42.0, json!({}));
    let one = cut(&s, a, "8 of 20 rows");
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(table_exported(&mut s, ext), std::slice::from_ref(&one), "{ext}");
    }
    let (b, _) = added(&mut s, 60.0, 100.0, json!({"y": 100}));
    let name = |id: u64| s.project.layouts[0].element(id as u32).unwrap().name.clone();
    let both = format!(
        "2 tables show only part of what they are asked to: \"{}\" ({a}) 8 of 20 rows; \"{}\" ({b}) 2 of 4 columns; make them larger, reduce their text size, or show fewer rows or fields",
        name(a),
        name(b)
    );
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(table_exported(&mut s, ext), std::slice::from_ref(&both), "{ext}");
    }
}

#[test]
fn a_region_says_the_tables_it_shows_alone() {
    let mut s = parcels();
    let (id, _) = added(&mut s, 100.0, 42.0, json!({}));
    let one = cut(&s, id, "8 of 20 rows");
    for (region, want) in [([0.0, 0.0, 50.0, 30.0], vec![one]), ([150.0, 150.0, 40.0, 40.0], vec![])] {
        let mark = s.notice_mark();
        rustgis_engine::cmd::layout::layout_png(&mut s, 0, 36.0, Some(region)).unwrap();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("box shows")).collect();
        assert_eq!(said, want, "{region:?}");
    }
}

#[test]
fn a_map_series_says_a_cut_table_once() {
    let mut s = parcels();
    let (id, _) = added(&mut s, 100.0, 42.0, json!({}));
    s.run("layout.series", &json!({"layer": "Few", "nameField": "f1"})).unwrap();
    assert_eq!(table_exported(&mut s, "pdf"), [cut(&s, id, "8 of 20 rows")]);
}

#[test]
fn a_report_says_the_tables_cut_on_its_layout_pages() {
    let mut s = parcels();
    let (id, _) = added(&mut s, 100.0, 42.0, json!({}));
    let said = reported(&mut s, &["Tables", "Tables"], "pdf");
    assert_eq!(said, [format!("The report: {}", in_layout(&cut(&s, id, "8 of 20 rows"), id, "Tables"))]);
}

#[test]
fn a_report_says_the_tables_cut_on_several_layouts_in_one_notice() {
    let mut s = parcels();
    let (first, _) = added(&mut s, 100.0, 42.0, json!({}));
    s.run("layout.new", &json!({"name": "More"})).unwrap();
    s.run("layout.addElement", &json!({"layout": 1, "kind": "table", "layer": "Parcels", "rows": 20, "w": 60, "h": 100})).unwrap();
    let second = s.project.layouts[1].elements.last().unwrap().id;
    let said = reported(&mut s, &["Tables", "More"], "pdf");
    let name = |li: usize, id: u32| s.project.layouts[li].element(id).unwrap().name.clone();
    let want = format!(
        "The report: 2 tables show only part of what they are asked to: \"{}\" ({first}) in \"Tables\" 8 of 20 rows; \"{}\" ({second}) in \"More\" 2 of 4 columns; make them larger, reduce their text size, or show fewer rows or fields",
        name(0, first as u32),
        name(1, second)
    );
    assert_eq!(said, [want]);
}

/// Parcels read in place: its table lists the rows the page's frame read, so an export counts them
/// once it has drawn.
#[test]
fn an_export_counts_a_layer_read_in_place_after_drawing_it() {
    let features: Vec<Value> = (0..20)
        .map(|n| json!({"type": "Feature", "properties": {"f1": n}, "geometry": {"type": "Point", "coordinates": [f64::from(n), 0.0]}}))
        .collect();
    let dir = Dir::new("streamed");
    let data = dir.0.join("streamed.geojson");
    std::fs::write(&data, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
    for ext in ["png", "pdf", "svg", "report.pdf", "report.png", "region"] {
        let mut s = parcels();
        s.run("layer.addData", &json!({"path": data.display().to_string(), "stream": true, "name": "Streamed"})).unwrap();
        // Nothing read yet, so nothing to count.
        let (id, said) = added(&mut s, 100.0, 42.0, json!({"layer": "Streamed"}));
        assert!(said.is_empty(), "{ext}: {said:?}");
        let one = cut(&s, id, "8 of 20 rows");
        let (said, want) = match ext {
            "region" => {
                let mark = s.notice_mark();
                rustgis_engine::cmd::layout::layout_png(&mut s, 0, 36.0, Some([0.0, 0.0, 50.0, 30.0])).unwrap();
                let said = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("box shows")).collect();
                (said, one)
            }
            "report.pdf" => (reported(&mut s, &["Tables"], "pdf"), format!("The report: {}", in_layout(&one, id, "Tables"))),
            "report.png" => {
                s.run("report.new", &json!({"layer": "Few", "name": "R"})).unwrap();
                s.run("report.existingTemplate", &json!({"report": "R", "layout": "Tables"})).unwrap();
                let said = cut_said(&mut s, "report.export", json!({"report": "R", "path": dir.0.join("first.png"), "dpi": 36}));
                (said, format!("The report: {}", in_layout(&one, id, "Tables")))
            }
            _ => (table_exported(&mut s, ext), one),
        };
        assert_eq!(said, [want], "{ext}");
    }
}

/// What exporting to `ext` says of a table whose layer is read in place (#3449).
fn in_place_said(s: &mut Session, ext: &str) -> Vec<String> {
    let dir = Dir::new("in-place");
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": dir.0.join(format!("page.{ext}")), "dpi": 36})).unwrap();
    s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("read in place")).collect()
}

/// A table of a layer read in place lists the rows its frame read, so adding it, an export and a
/// report say so, once; a layer held whole says nothing, and neither does one loaded whole.
#[test]
fn a_table_of_a_layer_read_in_place_says_it_lists_only_the_rows_in_view() {
    let features: Vec<Value> = (0..20)
        .map(|n| json!({"type": "Feature", "properties": {"f1": n}, "geometry": {"type": "Point", "coordinates": [f64::from(n), 0.0]}}))
        .collect();
    let dir = Dir::new("in-place-data");
    let data = dir.0.join("streamed.geojson");
    std::fs::write(&data, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
    let mut s = parcels();
    s.run("layer.addData", &json!({"path": data.display().to_string(), "stream": true, "name": "Streamed"})).unwrap();
    let say = |s: &mut Session, command: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(command, &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("read in place")).collect::<Vec<_>>()
    };
    let table = |layer: &str| json!({"kind": "table", "layer": layer, "rows": 20, "x": 10, "y": 10, "w": 100, "h": 100});
    let held = say(&mut s, "layout.addElement", table("Parcels"));
    assert!(held.is_empty(), "{held:?}");
    // Nothing is read yet, so adding it says it lists only what is loaded.
    say(&mut s, "layout.addElement", table("Streamed"));
    let id = s.project.layouts[0].elements.last().unwrap().id;
    let name = s.project.layouts[0].element(id).unwrap().name.clone();
    let one = format!(
        "Table \"{name}\" ({id}): its layer \"Streamed\" is read in place, so it lists only the rows its map frame has read for its view; use Load All Features (layer.loadAll) to list every row"
    );
    // The default frame reads all 20 rows: the layer holds the whole source, so it says nothing.
    assert!(in_place_said(&mut s, "png").is_empty());
    // The frame looks at one corner of the layer.
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "center": [0.0, 0.0], "scale": 1000})).unwrap();
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(in_place_said(&mut s, ext), std::slice::from_ref(&one), "{ext}");
    }
    // Changing it now, after a page has been drawn, says it as well.
    assert_eq!(say(&mut s, "layout.update", json!({"element": id, "rows": 19})), std::slice::from_ref(&one));
    s.run("report.new", &json!({"layer": "Few", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Tables", "end": true})).unwrap();
    let mark = s.notice_mark();
    s.run("report.export", &json!({"report": "R", "path": dir.0.join("r.pdf"), "dpi": 36})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("read in place")).collect();
    assert_eq!(said, [format!("The report: {}", in_layout(&one, u64::from(id), "Tables"))]);
    // Loaded whole, it is a layer like any other.
    s.run("layer.loadAll", &json!({"layer": "Streamed"})).unwrap();
    assert!(in_place_said(&mut s, "png").is_empty());
}

/// A map series counts a table over all its pages: its layer is read in place on the first, where
/// the frame looks at a corner of it, and the table box-cuts on the second, where the frame holds the
/// whole layer, so the series says both.
#[test]
fn a_map_series_says_a_layer_read_in_place_on_a_later_page_beside_a_cut_on_the_first() {
    let dir = Dir::new("series-in-place");
    let points: Vec<Value> = (0..20)
        .map(|n| json!({"type": "Feature", "properties": {"f1": n}, "geometry": {"type": "Point", "coordinates": [f64::from(n), 0.0]}}))
        .collect();
    let square = |name: &str, r: f64| {
        let ring = json!([[-r, -r], [r, -r], [r, r], [-r, r], [-r, -r]]);
        json!({"type": "Feature", "properties": {"f1": name}, "geometry": {"type": "Polygon", "coordinates": [ring]}})
    };
    let write = |name: &str, features: Vec<Value>| {
        let path = dir.0.join(name);
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        path.display().to_string()
    };
    let mut s = parcels();
    let streamed = write("streamed.geojson", points);
    s.run("layer.addData", &json!({"path": streamed, "stream": true, "name": "Streamed"})).unwrap();
    // The first page's polygon holds only the first point, the second's every point.
    let pages = write("pages.geojson", vec![square("corner", 0.01), square("all", 40.0)]);
    s.run("layer.addData", &json!({"path": pages, "name": "Pages"})).unwrap();
    let (id, _) = added(&mut s, 100.0, 42.0, json!({"layer": "Streamed"}));
    s.run("layout.series", &json!({"layer": "Pages", "nameField": "f1"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": dir.0.join("series.pdf"), "dpi": 36})).unwrap();
    use rustgis_data::loss::LossCode;
    let said: Vec<String> = s
        .notices_since(mark)
        .iter()
        .filter_map(|n| {
            let expected = if n.text.contains("box shows") {
                LossCode::ChangedCut
            } else if n.text.contains("read in place") {
                LossCode::DroppedFeature
            } else {
                return None;
            };
            assert_eq!(n.loss(), Some(expected), "{}", n.text);
            Some(n.text.clone())
        })
        .collect();
    let name = s.project.layouts[0].element(id as u32).unwrap().name.clone();
    assert_eq!(
        said,
        [
            cut(&s, id, "8 of 20 rows"),
            format!(
                "Table \"{name}\" ({id}): its layer \"Streamed\" is read in place, so it lists only the rows its map frame has read for its view; use Load All Features (layer.loadAll) to list every row"
            )
        ]
    );
}

/// The selected rows of layer `name`, set as given.
fn select(s: &mut Session, name: &str, rows: &[usize]) {
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == name).unwrap();
    layer.selection = rows.to_vec();
}

#[test]
fn a_table_is_sorted_by_a_field_kept_by_its_own_name() {
    let (mut s, id) = tabled();
    let [b, a] = two_fields(&s);
    update(&mut s, id, json!({"sort": b.to_uppercase(), "descending": true, "selectedOnly": true})).unwrap();
    let stored = table(&s, id);
    assert_eq!((&stored["sort"], &stored["descending"], &stored["selected_only"]), (&json!(b), &json!(true), &json!(true)));
    // Null leaves the switches; it takes the sort away.
    update(&mut s, id, json!({"descending": null, "selectedOnly": null, "rows": 3})).unwrap();
    assert_eq!(table(&s, id)["sort"], json!(b));
    update(&mut s, id, json!({"sort": null})).unwrap();
    assert!(table(&s, id).get("sort").is_none());
    assert_eq!(table(&s, id)["descending"], json!(true));
    update(&mut s, id, json!({"descending": false, "selectedOnly": false})).unwrap();
    let stored = table(&s, id);
    for key in ["sort", "descending", "selected_only"] {
        assert!(stored.get(key).is_none(), "{key}: {stored}");
    }
    let out = s
        .run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "sort": a, "descending": true, "selectedOnly": true}))
        .unwrap();
    let added = table(&s, out["element"].as_u64().unwrap());
    assert_eq!((&added["sort"], &added["descending"], &added["selected_only"]), (&json!(a), &json!(true), &json!(true)));
}

#[test]
fn a_sort_or_a_row_switch_of_the_wrong_kind_is_refused() {
    let (mut s, id) = tabled();
    for (key, value, said) in [
        ("sort", json!("nope"), "no field 'nope'"),
        ("sort", json!(""), "no field ''"),
        ("sort", json!(3), "sort is "),
        ("sort", json!(["f1"]), "sort is "),
        ("descending", json!("sideways"), "descending must be"),
        ("descending", json!(2), "descending must be"),
        ("selectedOnly", json!("some"), "selectedOnly must be"),
        ("selectedOnly", json!([]), "selectedOnly must be"),
    ] {
        let mut add = json!({"kind": "table", "layer": "Countries"});
        add[key] = value.clone();
        refused(&mut s, "layout.addElement", add, said);
        let mut change = json!({"element": id});
        change[key] = value;
        refused(&mut s, "layout.update", change, said);
    }
}

#[test]
fn only_tables_take_a_sort_and_selected_rows() {
    let (mut s, _) = tabled();
    let other = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].clone();
    for (key, value) in [("sort", json!("NAME")), ("descending", json!(true)), ("selectedOnly", json!(true)), ("inFrameOnly", json!(true))]
    {
        let mut add = json!({"kind": "legend"});
        add[key] = value.clone();
        refused(&mut s, "layout.addElement", add, "only tables take");
        let mut change = json!({"element": other});
        change[key] = value;
        refused(&mut s, "layout.update", change, "only tables take");
    }
}

#[test]
fn another_layer_drops_the_sort_unless_it_comes_with_its_own_and_says_so() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    let cities = s.map().layer_by_name("Cities").unwrap().dataset.fields[0].name.clone();
    let said = |s: &Session, mark: u64| {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("no longer sorted")).collect::<Vec<_>>()
    };
    update(&mut s, id, json!({"sort": b})).unwrap();
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "countries"})).unwrap();
    assert_eq!(table(&s, id)["sort"], json!(b));
    assert!(said(&s, mark).is_empty());
    update(&mut s, id, json!({"layer": "Cities"})).unwrap();
    assert!(table(&s, id).get("sort").is_none());
    assert_eq!(said(&s, mark), [format!("Update Element: Table Frame ({id}) is no longer sorted: {b} was a field of Countries")]);
    // A sort of the new layer is read against it, and nothing is said.
    update(&mut s, id, json!({"layer": "Countries", "sort": b})).unwrap();
    let mark = s.notice_mark();
    update(&mut s, id, json!({"layer": "Cities", "sort": cities.to_uppercase()})).unwrap();
    assert_eq!(table(&s, id)["sort"], json!(cities));
    assert!(said(&s, mark).is_empty());
    refused(&mut s, "layout.update", json!({"element": id, "layer": "Countries", "sort": "nope"}), "no field 'nope'");
}

/// A sort field removed afterwards stays as stored, and the table can still be changed.
#[test]
fn a_sort_field_the_layer_loses_stays_until_changed() {
    let (mut s, id) = tabled();
    let [b, _] = two_fields(&s);
    update(&mut s, id, json!({"sort": b})).unwrap();
    s.run("edit.deleteField", &json!({"layer": "Countries", "field": b})).unwrap();
    update(&mut s, id, json!({"rows": 3})).unwrap();
    assert_eq!(table(&s, id)["sort"], json!(b));
    // Given again as stored, it is kept, as a column's name is.
    update(&mut s, id, json!({"sort": b})).unwrap();
    assert_eq!(table(&s, id)["sort"], json!(b));
    refused(&mut s, "layout.update", json!({"element": id, "sort": b.to_uppercase()}), "no field");
}

#[test]
fn undo_redo_and_a_reopened_project_keep_the_sort_and_the_row_switches() {
    let (mut s, id) = tabled();
    let plain = table(&s, id);
    let [b, _] = two_fields(&s);
    update(&mut s, id, json!({"sort": b, "descending": true, "selectedOnly": true})).unwrap();
    let set = table(&s, id);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(table(&s, id), plain);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(table(&s, id), set);
    let saved = serde_json::to_value(&s.project).unwrap();
    let requires = saved["requires"].as_array().unwrap();
    assert!(requires.contains(&json!("layout-table-rows")), "{requires:?}");
    assert!(!requires.contains(&json!("layout-table-look")), "{requires:?}");
    let reopened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&reopened.layouts).unwrap(), saved["layouts"]);
}

#[test]
fn selected_rows_alone_are_counted_as_asked_for() {
    let mut s = parcels();
    // No selection: no rows asked for, so nothing cut.
    let (id, said) = added(&mut s, 100.0, 42.0, json!({"selectedOnly": true}));
    assert!(said.is_empty(), "{said:?}");
    select(&mut s, "Parcels", &[7, 2]);
    assert!(table_exported(&mut s, "png").is_empty());
    assert_eq!(cut_said(&mut s, "layout.update", json!({"element": id, "h": 10})), [cut(&s, id, "1 of 2 rows")]);
    // Turned off, all twenty are asked for again.
    assert_eq!(cut_said(&mut s, "layout.update", json!({"element": id, "selectedOnly": false})), [cut(&s, id, "1 of 20 rows")]);
}

/// What `command` with `p` says of tables whose sort field is gone.
fn unsorted_said(s: &mut Session, command: &str, p: Value) -> Vec<String> {
    let mark = s.notice_mark();
    s.run(command, &p).unwrap();
    s.notices_since(mark)
        .iter()
        .filter_map(|notice| {
            let missing_sort = notice.text.contains("no longer");
            assert_eq!(notice.loss() == Some(rustgis_data::loss::LossCode::ChangedRepaired), missing_sort, "{}", notice.text);
            missing_sort.then(|| notice.text.clone())
        })
        .collect()
}

/// A table sorted by a field its layer then loses draws in the layer's order: a change to it, an
/// export and a report say so (#3409), and say nothing while the field is there.
#[test]
fn a_lost_sort_field_is_said_by_changes_exports_and_reports() {
    let mut s = parcels();
    let (id, _) = added(&mut s, 100.0, 100.0, json!({"rows": 5, "sort": "f2"}));
    let dir = Dir::new("unsorted");
    let export =
        |s: &mut Session, ext: &str| unsorted_said(s, "layout.export", json!({"path": dir.0.join(format!("page.{ext}")), "dpi": 36}));
    let report = |s: &mut Session| unsorted_said(s, "report.export", json!({"report": "R", "path": dir.0.join("r.pdf"), "dpi": 36}));
    s.run("report.new", &json!({"layer": "Few", "name": "R"})).unwrap();
    for _ in 0..2 {
        s.run("report.existingTemplate", &json!({"report": "R", "layout": "Tables", "end": true})).unwrap();
    }
    assert!(export(&mut s, "png").is_empty() && report(&mut s).is_empty());
    assert!(unsorted_said(&mut s, "layout.update", json!({"element": id, "rows": 4})).is_empty());
    s.run("edit.deleteField", &json!({"layer": "Parcels", "field": "f2"})).unwrap();
    let name = s.project.layouts[0].element(id as u32).unwrap().name.clone();
    let one = format!(
        "Table \"{name}\" ({id}): its layer no longer has the field \"f2\" it sorts by, so its rows come in the layer's order; choose another field to sort by, or none"
    );
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(export(&mut s, ext), std::slice::from_ref(&one), "{ext}");
    }
    assert_eq!(report(&mut s), [format!("The report: {}", in_layout(&one, id, "Tables"))]);
    assert_eq!(unsorted_said(&mut s, "layout.update", json!({"element": id, "rows": 3})), std::slice::from_ref(&one));
    // Whatever changes the rows it lists says it.
    for change in [json!({"descending": true}), json!({"selectedOnly": false}), json!({"sort": "f2"}), json!({"fields": ["f1"]})] {
        let mut p = change.clone();
        p["element"] = json!(id);
        let said = unsorted_said(&mut s, "layout.update", p);
        // The same field named again is held, as a lost column's name is.
        assert_eq!(said, std::slice::from_ref(&one), "{change}");
    }
    // Two of them, in one notice; cut as well, each kind says its own.
    let (other, _) = added(&mut s, 100.0, 100.0, json!({"rows": 3, "sort": "f3", "y": 110}));
    s.run("edit.deleteField", &json!({"layer": "Parcels", "field": "f3"})).unwrap();
    let second = s.project.layouts[0].element(other as u32).unwrap().name.clone();
    let both = format!(
        "2 tables sort by a field their layer no longer has, so their rows come in the layer's order: \"{name}\" ({id}) by \"f2\"; \"{second}\" ({other}) by \"f3\"; choose another field to sort each by, or none"
    );
    assert_eq!(export(&mut s, "png"), [both]);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": other, "h": 9})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("box shows")).count(), 1, "{said:?}");
    assert_eq!(said.iter().filter(|t| t.contains("no longer")).count(), 1, "{said:?}");
    // Sorted by a field it has, or by none, there is nothing to say.
    assert!(unsorted_said(&mut s, "layout.update", json!({"element": id, "sort": "f1"})).is_empty());
    assert!(unsorted_said(&mut s, "layout.update", json!({"element": other, "sort": null})).is_empty());
    assert!(export(&mut s, "png").is_empty());
}

/// "In map frame only" lists what the table's frame shows, and nothing else (#3409).
#[test]
fn a_table_lists_only_what_its_map_frame_shows() {
    let (mut s, id) = tabled();
    let layer = s.map().layer_by_name("Countries").unwrap();
    let all = layer.dataset.features.len();
    let frame = table(&s, id)["frame"].as_u64().unwrap();
    // Over western Europe at a scale that leaves most of the world outside the frame.
    update(&mut s, frame, json!({"center": [2.0, 47.0], "scale": 20_000_000})).unwrap();
    update(&mut s, id, json!({"rows": 1000, "inFrameOnly": true})).unwrap();
    assert_eq!(table(&s, id)["in_frame_only"], json!(true));
    let listed = |s: &Session| {
        let cut = rustgis_render::layout::tables_cut(&s.project.layouts[0], &s.project.maps, 300.0);
        cut.iter().find(|t| u64::from(t.id) == id).unwrap().rows.1
    };
    let seen = listed(&s);
    assert!(seen > 0 && seen < all / 2, "{seen} of {all}");
    // With "selected only" too, the selected features the frame shows: France and not Japan.
    let ds = &s.map().layer_by_name("Countries").unwrap().dataset;
    let name = ds.fields.iter().position(|f| f.name.eq_ignore_ascii_case("name")).unwrap();
    let rows: Vec<usize> = (0..all).filter(|row| ["France", "Japan"].contains(&ds.value(*row, name).to_string().as_str())).collect();
    assert_eq!(rows.len(), 2);
    select(&mut s, "Countries", &rows);
    update(&mut s, id, json!({"selectedOnly": true})).unwrap();
    assert_eq!(listed(&s), 1);
    update(&mut s, id, json!({"selectedOnly": false})).unwrap();
    update(&mut s, id, json!({"inFrameOnly": false})).unwrap();
    assert!(table(&s, id).get("in_frame_only").is_none());
    assert_eq!(listed(&s), all);
    for (value, said) in [(json!("some"), "inFrameOnly must be"), (json!([]), "inFrameOnly must be")] {
        refused(&mut s, "layout.update", json!({"element": id, "inFrameOnly": value}), said);
    }
}

/// The rows a frame shows are found by projecting the layer, so no command waits to count them:
/// the export says what the box leaves out (#3409).
#[test]
fn an_in_frame_tables_rows_are_counted_at_export_not_by_the_command() {
    let (mut s, id) = tabled();
    let mark = s.notice_mark();
    update(&mut s, id, json!({"rows": 1000, "inFrameOnly": true})).unwrap();
    // What a notice says its box shows, before its advice.
    let rows =
        |said: &str| said.split_once("box shows ").is_some_and(|(_, shown)| shown.split(';').next().unwrap_or_default().contains("rows"));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(!said.iter().any(|t| rows(t)), "{said:?}");
    let exported = table_exported(&mut s, "png");
    assert!(exported.iter().any(|t| rows(t)), "{exported:?}");
}

/// Saved `layout.addElement` commands need the in-frame capability only with the switch on (#3409).
#[test]
fn a_saved_table_command_names_the_in_frame_capability_only_when_on() {
    for (on, required) in [(true, true), (false, false)] {
        let (mut s, _) = tabled();
        s.run("layout.addElement", &json!({"kind": "table", "layer": "Countries", "inFrameOnly": on})).unwrap();
        s.run("layout.close", &Value::Null).unwrap();
        let saved = serde_json::to_value(&s.project).unwrap();
        assert_eq!(saved["requires"].to_string().contains("layout-table-in-frame"), required, "{saved}");
    }
}
