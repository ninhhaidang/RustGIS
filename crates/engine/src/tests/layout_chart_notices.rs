//! A layout chart's notices on export, and in a box too small to draw it (#3156).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};

const COLUMNS: &str = "the chart's labels and values leave its columns no height: it draws as a placeholder until its box is taller";
const THIN: &str = "the chart is too small for its bars: some draw under 1 pt until its box is larger";

/// A layout "Charts" over a map with the points layer "Shops": `region` (E, N, S), `kind` and `n`.
fn shops() -> Session {
    let mut s = Session::new(sample::world_project());
    let mut ds = Dataset::new(
        "Shops",
        GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("n", FieldType::Double)],
    );
    for (region, kind) in [("E", "city"), ("E", "town"), ("N", "town"), ("S", "town")] {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![Data::Text(region.into()), Data::Text(kind.into()), Data::Float(1.0)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Charts"})).unwrap();
    s
}

/// Adds a chart of Shops summed by region, with `extra` keys; its element id.
fn chart(s: &mut Session, extra: Value) -> u64 {
    let mut p = json!({"kind": "chart", "layer": "Shops", "field": "n", "group": "region"});
    if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        p.extend(e.clone());
    }
    s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap()
}

/// What running `command` with `p` says.
fn said(s: &mut Session, command: &str, p: Value) -> Vec<String> {
    let mark = s.notice_mark();
    s.run(command, &p).unwrap();
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// What exporting the layout to a file of `ext` says of its charts.
fn exported(s: &mut Session, ext: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("rustgis-3156-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("page.{ext}"));
    let mut all = said(s, "layout.export", json!({"path": path, "dpi": 36}));
    std::fs::remove_dir_all(&dir).unwrap();
    all.retain(|t| t.contains("chart"));
    all
}

/// What the export says of the chart `id`'s `note`.
fn of(s: &Session, id: u64, note: &str) -> String {
    let name = &s.project.layouts[0].element(id as u32).unwrap().name;
    format!("Chart \"{name}\" ({id}): {note}")
}

#[test]
fn an_export_says_what_each_chart_leaves_out() {
    let mut s = shops();
    let id = chart(&mut s, json!({"bars": 2}));
    let want =
        of(&s, id, "the chart draws 2 of 3 bars: 1 left out (\"bars\" draws up to 100, \"other\": true gathers the rest in an Other bar)");
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(exported(&mut s, ext), std::slice::from_ref(&want), "{ext}");
    }
    // A project opened again says it too: nothing is kept from adding the chart.
    let mut again = Session::new(serde_json::from_value(serde_json::to_value(&s.project).unwrap()).unwrap());
    assert_eq!(exported(&mut again, "png"), [want]);
}

#[test]
fn an_export_reads_the_layer_as_it_is_now() {
    let mut s = shops();
    let id = chart(&mut s, json!({}));
    assert!(exported(&mut s, "png").is_empty(), "nothing lost, nothing said");
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Shops").unwrap();
    layer.dataset.push(
        Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
        vec![Data::Text("N".into()), Data::Text("town".into()), Data::Null],
    );
    let want = of(&s, id, "1 feature of Shops with no number in n left out of the chart");
    assert_eq!(exported(&mut s, "png"), [want]);
}

#[test]
fn a_map_series_export_says_a_pages_losses_once() {
    let mut s = shops();
    s.run("layout.series", &json!({"layer": "Shops", "nameField": "region"})).unwrap();
    // On page 2 alone, East's city and town take different colours.
    s.map_mut().layers.iter_mut().find(|l| l.name == "Shops").unwrap().symbol_by.fill =
        Some("CASE WHEN @page_number = 2 AND kind = 'city' THEN '#ff0000' ELSE '#0000ff' END".into());
    let id = chart(&mut s, json!({"classes": true}));
    let want = of(&s, id, "1 bar keeps the chart's bar colour: its features have several colours on the map");
    assert!(exported(&mut s, "png").is_empty(), "page 1 has one colour");
    assert_eq!(exported(&mut s, "pdf"), [want]);
    // The same loss on every page is said once.
    s.run("layout.update", &json!({"element": id, "classes": false, "bars": 2})).unwrap();
    let said = exported(&mut s, "pdf");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("draws 2 of 3 bars"), "{said:?}");
}

#[test]
fn an_export_names_charts_with_the_same_notice_in_one() {
    let mut s = shops();
    let ids: Vec<_> = (0..12).map(|_| chart(&mut s, json!({"bars": 2}))).collect();
    let other = chart(&mut s, json!({"bars": 1}));
    let said = exported(&mut s, "png");
    assert_eq!(said.len(), 2, "{said:?}");
    let named = |id: u64| format!("\"{}\" ({id})", s.project.layouts[0].element(id as u32).unwrap().name);
    let listed: Vec<_> = ids[..10].iter().map(|id| named(*id)).collect();
    let want = format!("12 charts ({} and 2 more): the chart draws 2 of 3 bars", listed.join(", "));
    assert!(said[0].starts_with(&want), "{said:?}");
    assert!(said[1].starts_with(&format!("Chart {}: the chart draws 1 of 3 bars", named(other))), "{said:?}");
}

#[test]
fn an_export_says_nothing_of_a_chart_it_does_not_draw() {
    let mut s = shops();
    let id = chart(&mut s, json!({"bars": 2}));
    s.run("layout.update", &json!({"element": id, "visible": false})).unwrap();
    assert!(exported(&mut s, "png").is_empty(), "hidden");
    s.run("layout.update", &json!({"element": id, "visible": true})).unwrap();
    s.run("layer.remove", &json!({"layer": "Shops"})).unwrap();
    assert!(exported(&mut s, "png").is_empty(), "its layer is gone");
}

/// The assistant's view of a layout says what exporting it says, of the charts in the region it
/// shows alone when it shows one.
#[test]
fn a_view_of_the_layout_says_the_notices_of_the_charts_it_shows() {
    let mut s = shops();
    let id = chart(&mut s, json!({"bars": 2, "x": 10, "y": 10, "w": 60, "h": 40}));
    let mut viewed = |region| {
        let mark = s.notice_mark();
        crate::cmd::layout::layout_png(&mut s, 0, 36.0, region).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("chart")).collect::<Vec<_>>()
    };
    for region in [None, Some([0.0, 0.0, 40.0, 30.0])] {
        let said = viewed(region);
        assert!(said.len() == 1 && said[0].contains(&format!("({id}): the chart draws 2 of 3 bars")), "{region:?}: {said:?}");
    }
    assert!(viewed(Some([150.0, 100.0, 40.0, 30.0])).is_empty(), "a region without it");
}

#[test]
fn a_chart_of_columns_without_height_says_so() {
    let mut s = shops();
    // 10 mm high: its title, a line of labels and one of values leave the columns nothing.
    let small = 10.0;
    let mark = s.notice_mark();
    let id = chart(&mut s, json!({"orientation": "vertical", "values": true, "h": small}));
    let added: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(added.iter().any(|t| t == COLUMNS), "added: {added:?}");
    let want = of(&s, id, COLUMNS);
    assert_eq!(exported(&mut s, "png"), [want]);
    let taller = said(&mut s, "layout.update", json!({"element": id, "h": 60}));
    assert!(!taller.iter().any(|t| t == COLUMNS), "{taller:?}");
    let resized = said(&mut s, "layout.update", json!({"element": id, "h": small}));
    assert!(resized.iter().any(|t| t == COLUMNS), "resized: {resized:?}");
    let moved = said(&mut s, "layout.update", json!({"element": id, "x": 20}));
    assert!(!moved.iter().any(|t| t == COLUMNS), "moved: {moved:?}");
}

#[test]
fn a_chart_with_bars_under_a_point_says_so() {
    let mut s = shops();
    let id = chart(&mut s, json!({"h": 60, "w": 80}));
    assert!(exported(&mut s, "png").is_empty(), "room enough");
    for (key, value) in [("h", 5.0), ("w", 1.0)] {
        s.run("layout.update", &json!({"element": id, "h": 60, "w": 80})).unwrap();
        let resized = said(&mut s, "layout.update", json!({"element": id, key: value}));
        assert!(resized.iter().any(|t| t == THIN), "{key}: {resized:?}");
        let want = of(&s, id, THIN);
        assert_eq!(exported(&mut s, "svg"), [want], "{key}");
    }
}

/// A report "R" over Shops that draws each of `layouts` as a page after its own pages.
fn report(s: &mut Session, layouts: &[&str]) {
    s.run("report.new", &json!({"layer": "Shops", "name": "R"})).unwrap();
    for layout in layouts {
        s.run("report.existingTemplate", &json!({"report": "R", "layout": layout, "end": true})).unwrap();
    }
}

/// Removed however the test ends.
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// What exporting the report "R" to a file of `ext` says of charts.
fn reported(s: &mut Session, ext: &str) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("rustgis-3166-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = Dir(dir);
    let path = dir.0.join(format!("report.{ext}"));
    let mut all = said(s, "report.export", json!({"report": "R", "path": path, "dpi": 36}));
    all.retain(|t| t.contains("chart"));
    all
}

/// What a report says of the chart `id` of the layout `li`'s `note`.
fn of_page(s: &Session, li: usize, id: u64, note: &str) -> String {
    let layout = &s.project.layouts[li];
    let name = &layout.element(id as u32).unwrap().name;
    format!("Chart \"{name}\" ({id}) in \"{}\": {note}", layout.name)
}

const TWO_OF_THREE: &str =
    "the chart draws 2 of 3 bars: 1 left out (\"bars\" draws up to 100, \"other\": true gathers the rest in an Other bar)";

#[test]
fn a_report_says_what_the_charts_of_its_layout_pages_leave_out() {
    let mut s = shops();
    let id = chart(&mut s, json!({"bars": 2}));
    // The same layout twice: said once.
    report(&mut s, &["Charts", "Charts"]);
    let want = of_page(&s, 0, id, TWO_OF_THREE);
    assert_eq!(reported(&mut s, "pdf"), std::slice::from_ref(&want));
    // A project opened again says it too.
    let mut again = Session::new(serde_json::from_value(serde_json::to_value(&s.project).unwrap()).unwrap());
    assert_eq!(reported(&mut again, "pdf"), std::slice::from_ref(&want));
    // The layout's own export names no layout.
    assert_eq!(exported(&mut s, "pdf"), [of(&s, id, TWO_OF_THREE)]);
}

#[test]
fn a_report_image_says_the_charts_of_its_first_page_alone() {
    let mut s = shops();
    let id = chart(&mut s, json!({"bars": 2}));
    report(&mut s, &["Charts"]);
    assert!(reported(&mut s, "png").is_empty(), "the layout is not on the first page");
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Charts"})).unwrap();
    assert_eq!(reported(&mut s, "png"), [of_page(&s, 0, id, TWO_OF_THREE)]);
}

#[test]
fn a_report_names_charts_of_two_layouts_with_the_same_notice_in_one() {
    let mut s = shops();
    let first = chart(&mut s, json!({"bars": 2}));
    s.run("layout.new", &json!({"name": "More"})).unwrap();
    let second = chart(&mut s, json!({"layout": 1, "bars": 2}));
    assert_eq!(first, second, "each layout numbers its own elements");
    report(&mut s, &["Charts", "More"]);
    let named = |li: usize| {
        let name = &s.project.layouts[li].element(first as u32).unwrap().name;
        format!("\"{name}\" ({first}) in \"{}\"", s.project.layouts[li].name)
    };
    let want = format!("2 charts ({}, {}): {TWO_OF_THREE}", named(0), named(1));
    assert_eq!(reported(&mut s, "pdf"), [want]);
}

#[test]
fn a_report_says_a_chart_box_too_small_for_it() {
    let mut s = shops();
    let id = chart(&mut s, json!({"orientation": "vertical", "values": true, "h": 10}));
    report(&mut s, &["Charts"]);
    assert_eq!(reported(&mut s, "pdf"), [of_page(&s, 0, id, COLUMNS)]);
}

#[test]
fn a_report_says_nothing_of_charts_with_no_losses_or_with_no_layout_page() {
    let mut s = shops();
    let id = chart(&mut s, json!({}));
    report(&mut s, &[]);
    assert!(reported(&mut s, "pdf").is_empty(), "no layout page");
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Charts"})).unwrap();
    assert!(reported(&mut s, "pdf").is_empty(), "nothing lost");
    s.run("layout.update", &json!({"element": id, "bars": 2, "visible": false})).unwrap();
    assert!(reported(&mut s, "pdf").is_empty(), "hidden");
}

/// The form of a chart (#2860): a treemap set and taken back, refused where its boxes wouldn't add
/// up (grouped, taking a mean), drawn as bars again when its statistic becomes one, and a form it
/// doesn't know refused; the keys a treemap doesn't read are named, kept for its bars.
#[test]
fn a_charts_form_is_set_refused_and_let_go() {
    use rustgis_map::layout::{ChartForm, ElementKind};
    let mut s = shops();
    let form = |s: &Session, id: u64| match s.project.layouts[0].element(id as u32).map(|e| &e.kind) {
        Some(ElementKind::Chart { form, .. }) => *form,
        _ => panic!("a chart"),
    };
    let tree = chart(&mut s, json!({"form": "treemap"}));
    assert_eq!(form(&s, tree), ChartForm::Treemap);
    let p = json!({"kind": "chart", "layer": "Shops", "field": "n", "group": "region", "statistic": "mean", "form": "treemap"});
    let refused = s.run("layout.addElement", &p).unwrap_err();
    assert!(refused.contains("can't be drawn as a treemap"), "{refused}");
    for bad in [json!("pie"), json!(3), json!(true)] {
        let refused = s.run("layout.update", &json!({"element": tree, "form": bad})).unwrap_err();
        assert!(refused.contains("form is \"bars\" or \"treemap\""), "{bad}: {refused}");
    }
    // Taking a mean, it is drawn as bars again, and says so.
    let t = said(&mut s, "layout.update", json!({"element": tree, "statistic": "mean"}));
    assert!(t.iter().any(|t| t.contains("drawn as bars again, no longer as a treemap")), "{t:?}");
    assert_eq!(form(&s, tree), ChartForm::Bars);
    let refused = s.run("layout.update", &json!({"element": tree, "form": "treemap"})).unwrap_err();
    assert!(refused.contains("can't be drawn as a treemap"), "{refused}");
    // Summing again it takes it, its layer unread for its form alone.
    s.run("layout.update", &json!({"element": tree, "statistic": "sum", "form": "treemap"})).unwrap();
    assert_eq!(form(&s, tree), ChartForm::Treemap);
    let t = said(&mut s, "layout.update", json!({"element": tree, "order": "ascending", "mirror": true}));
    assert!(t.iter().any(|t| t == "a treemap doesn't read order, mirror: kept for when the chart is drawn as bars"), "{t:?}");
    let t = said(&mut s, "layout.update", json!({"element": tree, "values": true}));
    assert!(!t.iter().any(|t| t.contains("doesn't read")), "{t:?}");
    let t = said(&mut s, "layout.update", json!({"element": tree, "form": "bars", "order": "layer"}));
    assert!(!t.iter().any(|t| t.contains("doesn't read")), "{t:?}");
    assert_eq!(form(&s, tree), ChartForm::Bars);
    // Undo gives it its treemap back.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(form(&s, tree), ChartForm::Treemap);
    // Added with a key it doesn't read, it says so too.
    let mark = s.notice_mark();
    chart(&mut s, json!({"form": "treemap", "stack": "kind"}));
    let t: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(t.iter().any(|t| t.contains("a treemap doesn't read stack")), "{t:?}");
    // Only charts take a form.
    s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap();
    let rect = s.project.layouts[0].elements.last().unwrap().id;
    assert!(s.run("layout.update", &json!({"element": rect, "form": "treemap"})).unwrap_err().contains("only charts"));
    assert!(
        s.run("layout.addElement", &json!({"kind": "table", "layer": "Shops", "form": "treemap"})).unwrap_err().contains("only charts")
    );
    s.run("layout.update", &json!({"element": rect, "form": null})).unwrap();
}

/// What a treemap's key, under its boxes, says of a chart too small for it (#2860 part 2).
const KEY: &str = "the chart's key, which names its boxes too small for their text, leaves its boxes no room: it draws as a placeholder until its box is larger";

/// A treemap says how many bars get no box (zero or below), and when its title or key leaves its
/// boxes no room, when added, resized and exported (#2860); a clean one says neither.
#[test]
fn a_treemap_says_what_it_leaves_out() {
    let mut s = shops();
    let mark = s.notice_mark();
    let clean = chart(&mut s, json!({"form": "treemap", "title": ""}));
    s.run("layout.update", &json!({"element": clean, "w": 80, "h": 60})).unwrap();
    let t: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(!t.iter().any(|t| t.contains("box")), "{t:?}");
    assert!(!exported(&mut s, "png").iter().any(|t| t.contains("box")));
    // Regions summing to zero and below.
    let mut ds =
        Dataset::new("Sites", GeometryType::Point, vec![Field::new("region", FieldType::Text), Field::new("n", FieldType::Double)]);
    for (region, n) in [("A", 5.0), ("B", 0.0), ("C", -1.0), ("C", -2.0), ("D", 3.0)] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text(region.into()), Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    const NO_BOX: &str = "2 bars of the chart get no box: their values are zero or below, with no area";
    let p = json!({"kind": "chart", "layer": "Sites", "field": "n", "group": "region", "form": "treemap", "w": 80, "h": 60});
    let t = said(&mut s, "layout.addElement", p);
    assert!(t.iter().any(|t| t == NO_BOX), "{t:?}");
    let sites = s.project.layouts[0].elements.last().unwrap().id as u64;
    // Drawn as bars, they are bars.
    let t = said(&mut s, "layout.update", json!({"element": sites, "form": "bars"}));
    assert!(!t.iter().any(|t| t.contains("no box")), "{t:?}");
    let t = said(&mut s, "layout.update", json!({"element": sites, "form": "treemap"}));
    assert!(t.iter().any(|t| t == NO_BOX), "{t:?}");
    // Too short for its title and a line of boxes: resized, it says so, as a loss with its code.
    let mark = s.notice_mark();
    // 4 mm (about 15.1 layout units) is shorter than the 16-unit title alone, whatever the name's
    // glyph widths.
    s.run("layout.update", &json!({"element": sites, "w": 8, "h": 4})).unwrap();
    let head = "the chart's title leaves its boxes no room: it draws as a placeholder until its box is taller";
    let t: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert!(t.iter().any(|(t, c)| t == head && *c == Some(rustgis_data::loss::LossCode::DroppedChartShape)), "{t:?}");
    // Without its title, its boxes are too small for their names, which its key gives under them
    // (#2860 part 2); in so small a box the key leaves them no room, which it says, as a loss.
    let t = said(&mut s, "layout.update", json!({"element": sites, "title": ""}));
    assert!(t.iter().any(|t| t == KEY), "{t:?}");
    assert!(!t.iter().any(|t| t == head), "{t:?}");
    let all = exported(&mut s, "png");
    // Both losses of the chart in one notice.
    let one = all.iter().filter(|t| t.starts_with(&of(&s, sites, ""))).collect::<Vec<_>>();
    assert!(one.len() == 1 && one[0].contains(NO_BOX) && one[0].contains(KEY), "{all:?}");
    assert!(!all.iter().any(|t| t.contains(&format!("({clean})"))), "the clean one isn't named: {all:?}");
}

/// A treemap stored where it can't be drawn as one (a hand-edited file: grouped, taking a mean) is
/// drawn as bars, and the chart says so when exported (#2860).
#[test]
fn a_stored_treemap_drawn_as_bars_says_so() {
    use rustgis_map::layout::{ChartForm, ElementKind};
    let mut s = shops();
    let id = chart(&mut s, json!({"statistic": "mean"}));
    let clean = exported(&mut s, "png");
    assert!(!clean.iter().any(|t| t.contains("drawn as bars")), "{clean:?}");
    if let Some(ElementKind::Chart { form, .. }) =
        s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == id).map(|e| &mut e.kind)
    {
        *form = ChartForm::Treemap;
    }
    let all = exported(&mut s, "png");
    let note = "the chart is drawn as bars, not as a treemap: its shapes add up to the whole, which a mean, least or greatest of each group's features doesn't";
    assert!(all.iter().any(|t| t == &of(&s, id, note)), "{all:?}");
}

/// A treemap's losses carry their code (#2860), so `--strict`, Python and MCP see them: the bars
/// with no box and the boxes with no room for their name, when added and when exported. Its other
/// notices, and a clean chart's, carry none; an edit that doesn't touch the form of a stored
/// treemap it can't draw leaves it stored, without saying it is drawn as bars "again".
#[test]
fn a_treemaps_losses_carry_their_code() {
    use rustgis_data::loss::LossCode;
    use rustgis_map::layout::{ChartForm, ElementKind};
    let coded = |s: &Session, mark: u64| -> Vec<(String, Option<LossCode>)> {
        s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect()
    };
    let mut s = shops();
    let mut ds =
        Dataset::new("Sites", GeometryType::Point, vec![Field::new("region", FieldType::Text), Field::new("n", FieldType::Double)]);
    for (region, n) in [("A", 5.0), ("B", 0.0), ("D", 3.0)] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text(region.into()), Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    let mark = s.notice_mark();
    // 4 mm (about 15.1 layout units) is taller than one bare line (about 14.0) but shorter than a
    // line and the 2-unit key gap (about 16.0), so even narrow names need the key.
    let p = json!({"kind": "chart", "layer": "Sites", "field": "n", "group": "region", "form": "treemap", "title": "", "w": 8, "h": 4});
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    let t = coded(&s, mark);
    assert!(t.iter().any(|(t, c)| t.contains("gets no box") && *c == Some(LossCode::DroppedChartShape)), "{t:?}");
    assert!(t.iter().any(|(t, c)| t.contains(KEY) && *c == Some(LossCode::DroppedChartShape)), "{t:?}");
    let mark = s.notice_mark();
    exported(&mut s, "png");
    let t = coded(&s, mark);
    // One coded notice for the chart, naming both of its losses.
    let losses: Vec<_> = t.iter().filter(|(_, c)| *c == Some(LossCode::DroppedChartShape)).collect();
    assert!(losses.len() == 1 && losses[0].0.contains("gets no box") && losses[0].0.contains(KEY), "{t:?}");
    // A box under a point across is drawn wider than its share, and says so with the code.
    let mut ds = Dataset::new("Wide", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [10000.0, 1.0] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "chart", "layer": "Wide", "field": "n", "form": "treemap", "title": "", "w": 60, "h": 40}))
        .unwrap();
    let t = coded(&s, mark);
    let thin = "1 box of the chart is drawn under 1 pt across, not to its share, until the chart is larger";
    assert!(t.iter().any(|(t, c)| t.contains(thin) && *c == Some(LossCode::DroppedChartShape)), "{t:?}");
    // A clean treemap and bars say no coded loss.
    let mark = s.notice_mark();
    chart(&mut s, json!({"form": "treemap", "title": "", "w": 80, "h": 60}));
    chart(&mut s, json!({}));
    assert!(coded(&s, mark).iter().all(|(_, c)| c.is_none()), "{:?}", coded(&s, mark));
    // A stored treemap it can't draw is kept by an edit that doesn't touch its form.
    let mean = chart(&mut s, json!({"statistic": "mean"}));
    if let Some(ElementKind::Chart { form, .. }) =
        s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == mean).map(|e| &mut e.kind)
    {
        *form = ChartForm::Treemap;
    }
    let t = said(&mut s, "layout.update", json!({"element": mean, "values": true}));
    assert!(!t.iter().any(|t| t.contains("again")), "{t:?}");
    // Drawn as bars, it reads the keys only bars read: none is said to be unread.
    let t = said(&mut s, "layout.update", json!({"element": mean, "order": "ascending", "mirror": true}));
    assert!(!t.iter().any(|t| t.contains("doesn't read")), "{t:?}");
    let stored = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == mean).map(|e| e.kind.clone());
    assert!(matches!(stored, Some(ElementKind::Chart { form: ChartForm::Treemap, .. })), "{stored:?}");
    // A treemap it could draw, turned to a mean, is drawn as bars again, and says so.
    let t = said(&mut s, "layout.update", json!({"element": id, "statistic": "mean"}));
    assert!(t.iter().any(|t| t.contains("drawn as bars again")), "{t:?}");
}

/// An export says a treemap's losses in one coded notice however many charts have them, each named
/// with its own counts (#2860).
#[test]
fn an_export_says_each_kind_of_treemap_loss_once() {
    use rustgis_data::loss::LossCode;
    let mut s = shops();
    let mut ds =
        Dataset::new("Sites", GeometryType::Point, vec![Field::new("region", FieldType::Text), Field::new("n", FieldType::Double)]);
    for (region, n) in [("A", 5.0), ("B", 0.0), ("C", -1.0), ("D", 3.0)] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text(region.into()), Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    let add = |s: &mut Session, extra: Value| {
        let mut p = json!({"kind": "chart", "layer": "Sites", "field": "n", "group": "region", "form": "treemap", "w": 80, "h": 60});
        if let (Some(p), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap()
    };
    let one = add(&mut s, json!({}));
    let two = add(&mut s, json!({"bars": 3}));
    let mark = s.notice_mark();
    exported(&mut s, "png");
    let coded: Vec<_> =
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedChartShape)).map(|n| n.text.clone()).collect();
    assert_eq!(coded.len(), 1, "{coded:?}");
    assert!(coded[0].contains(&format!("({one})")) && coded[0].contains(&format!("({two})")), "{coded:?}");
}

/// A treemap's boxes too small for their text are named in its key under them, which loses nothing
/// (#2860 part 2); a key line wider than the chart is cut short, said as a loss with its count.
#[test]
fn a_treemaps_key_names_its_small_boxes_and_says_the_lines_it_cuts() {
    use rustgis_data::loss::LossCode;
    let mut s = shops();
    let mut ds =
        Dataset::new("Classes", GeometryType::Point, vec![Field::new("class", FieldType::Text), Field::new("n", FieldType::Double)]);
    for (i, n) in [400.0, 200.0, 100.0, 50.0, 20.0, 10.0, 5.0, 2.0].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text(format!("Class {i}")), Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    let p = json!({"kind": "chart", "layer": "Classes", "field": "n", "group": "class", "form": "treemap", "values": true, "percent": true, "title": "", "w": 60, "h": 60});
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    let coded = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedChartShape)).map(|n| n.text.clone()).collect()
    };
    assert!(coded(&s, mark).is_empty(), "{:?}", coded(&s, mark));
    // So narrow its key's lines are cut: said, with their count, as a loss.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "w": 9, "h": 120})).unwrap();
    let t = coded(&s, mark);
    assert!(t.iter().any(|t| t.contains("of the chart's key") && t.contains("cut short")), "{t:?}");
}

/// A treemap's Other box adds only the values above zero of the bars it gathers (#2860 part 2): the
/// chart says how many gathered bars have no area and how much they leave out of its figure.
#[test]
fn a_treemaps_other_box_says_what_it_leaves_out() {
    let mut s = shops();
    let mut ds = Dataset::new("Gathered", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [10.0, 5.0, -3.0] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    let p = json!({"kind": "chart", "layer": "Gathered", "field": "n", "form": "treemap", "bars": 2, "other": true, "w": 80, "h": 60});
    let t = said(&mut s, "layout.addElement", p);
    let note = "1 bar of the chart gets no box: its value is zero or below, with no area; 1 of them, gathered in its Other box below zero, leaves -3 out of it, which adds only the values above zero";
    assert!(t.iter().any(|t| t == note), "{t:?}");
    // A zero gathered with them has no area too, but leaves nothing out; a value below zero that
    // rounds to 0 is written with an exponent.
    let mut ds = Dataset::new("Zeros", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for n in [10.0, 5.0, 0.0, -0.001] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Float(n)]);
    }
    s.map_mut().add_dataset(ds);
    let p = json!({"kind": "chart", "layer": "Zeros", "field": "n", "form": "treemap", "bars": 2, "other": true, "w": 80, "h": 60});
    let t = said(&mut s, "layout.addElement", p);
    let note = "2 bars of the chart get no box: their values are zero or below, with no area; 1 of them, gathered in its Other box below zero, leaves -1.000e-3 out of it, which adds only the values above zero";
    assert!(t.iter().any(|t| t == note), "{t:?}");
    // As bars, Other is the net sum and nothing is left out.
    let id = s.project.layouts[0].elements.last().unwrap().id as u64;
    let t = said(&mut s, "layout.update", json!({"element": id, "form": "bars"}));
    assert!(!t.iter().any(|t| t.contains("leaves")), "{t:?}");
}

/// `percent` writes a treemap's values as shares (#2860 part 2): a chart that doesn't read it
/// keeps it and says so (bars, or values off); one that does says nothing of it.
#[test]
fn percent_is_said_where_it_isnt_read() {
    let mut s = shops();
    let bars = chart(&mut s, json!({"values": true}));
    let t = said(&mut s, "layout.update", json!({"element": bars, "percent": true}));
    assert!(t.iter().any(|t| t.contains("bars don't write their values as shares")), "{t:?}");
    let tm = chart(&mut s, json!({"form": "treemap", "title": "", "w": 80, "h": 60}));
    let t = said(&mut s, "layout.update", json!({"element": tm, "percent": true}));
    assert!(t.iter().any(|t| t.contains("only with values on")), "{t:?}");
    let t = said(&mut s, "layout.update", json!({"element": tm, "values": true, "percent": true}));
    assert!(!t.iter().any(|t| t.contains("percent")), "{t:?}");
    let kept = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == bars).map(|e| e.kind.chart_uses_percent());
    assert_eq!(kept, Some(true), "kept on bars");
    assert!(s.run("layout.update", &json!({"element": tm, "percent": [1]})).unwrap_err().contains("percent must be true or false"));
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap();
    assert!(s.run("layout.update", &json!({"element": rect, "percent": true})).unwrap_err().contains("only charts"));
}
