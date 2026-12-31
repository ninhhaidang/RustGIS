//! A layout chart's notices on export, and in a box too small to draw it (#3156).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};

const COLUMNS: &str = "the chart's labels and values leave its columns no height: it draws as a placeholder until its box is taller";
const THIN: &str = "the chart is too small for its bars: some draw under 1 pt until its box is larger";

/// A layout "Charts" over a map with the points layer "Shops": `region` (E, N, S), `kind` and `n`.
fn shops() -> Session {
    isolate();
    let mut s = new_session(sample::world_project());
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
    let mut again = new_session(serde_json::from_value(serde_json::to_value(&s.project).unwrap()).unwrap());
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

/// Bars left out past the chart's limit are dropped features, so strict callers see the loss.
#[test]
fn bars_left_out_carry_their_loss_code() {
    use rustgis_data::loss::LossCode;
    let mut s = shops();
    let mark = s.notice_mark();
    chart(&mut s, json!({"bars": 2}));
    let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(losses[0].0.contains("1 left out") && losses[0].1 == Some(LossCode::DroppedFeature), "{losses:?}");
}

/// Bars clipped at a fixed maximum lose chart shape, so strict callers see the loss.
#[test]
fn bars_drawn_short_carry_their_loss_code() {
    use rustgis_data::loss::LossCode;
    let mut s = shops();
    let mark = s.notice_mark();
    chart(&mut s, json!({"max": 0.5}));
    let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!(losses.len(), 1, "{losses:?}");
    assert!(losses[0].0.contains("drawn to the end of its bars' room") && losses[0].1 == Some(LossCode::DroppedChartShape), "{losses:?}");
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
    assert_eq!(said.len(), 1, "{said:?}");
    let named = |id: u64| format!("\"{}\" ({id})", s.project.layouts[0].element(id as u32).unwrap().name);
    let listed: Vec<_> = ids[..10].iter().map(|id| named(*id)).collect();
    let want = format!("12 charts ({} and 2 more): the chart draws 2 of 3 bars", listed.join(", "));
    assert!(said[0].starts_with(&want), "{said:?}");
    assert!(said[0].contains(&format!("Chart {}: the chart draws 1 of 3 bars", named(other))), "{said:?}");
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
        rustgis_engine::cmd::layout::layout_png(&mut s, 0, 36.0, region).unwrap();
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
    let mut again = new_session(serde_json::from_value(serde_json::to_value(&s.project).unwrap()).unwrap());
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
        assert!(refused.contains("form is \"bars\", \"treemap\" or \"range\""), "{bad}: {refused}");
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

/// A layout "Ranges" over a map with the points layer "Biomes": `name`, `mar` and `sep`, one row
/// with only `mar` and one with neither (#5314).
fn biomes() -> Session {
    isolate();
    let mut s = new_session(sample::world_project());
    let fields = vec![Field::new("name", FieldType::Text), Field::new("mar", FieldType::Double), Field::new("sep", FieldType::Double)];
    let mut ds = Dataset::new("Biomes", GeometryType::Point, fields);
    let n = |v: Option<f64>| v.map_or(Data::Null, Data::Float);
    for (name, mar, sep) in [("A", Some(0.8), Some(0.4)), ("B", Some(0.6), Some(0.7)), ("C", Some(0.5), None), ("D", None, None)] {
        ds.push(Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))), vec![Data::Text(name.into()), n(mar), n(sep)]);
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Ranges"})).unwrap();
    s
}

/// A range (#5314) is added with its second field and drawn in every export, its ends in their
/// colours; it says the rows it leaves out with one value or none, and a row past its maximum. It
/// is refused without a second field, with one that isn't a number or counting; the keys it
/// doesn't read are named, kept for bars, and bars keep its own keys; without its second field it
/// is drawn as bars again, and says so.
#[test]
fn a_range_draws_two_fields_and_says_what_it_leaves_out() {
    let mut s = biomes();
    let p = json!({"kind": "chart", "layer": "Biomes", "field": "mar", "field2": "sep", "label": "name", "form": "range",
                   "values": true, "endColors": ["#FF0000", "#0000FF"], "w": 120, "h": 60});
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    // The rows and features it leaves out are one loss, with its code, so `--strict` sees it.
    let t: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    let one = "1 row of the chart left out: has a value in only one of mar and sep";
    let neither = "1 feature of Biomes with no number in either mar or sep left out of the chart";
    let left_out = format!("{one}; {neither}");
    assert_eq!(t, [(left_out.clone(), Some(rustgis_data::loss::LossCode::DroppedFeature))]);
    // A row past its maximum isn't drawn in full: a loss of its shape.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "max": 0.75})).unwrap();
    let past = "1 row of the chart runs past its maximum of 0.75: drawn to the end of its scale";
    let t: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert!(t.contains(&(past.to_string(), Some(rustgis_data::loss::LossCode::DroppedChartShape))), "{t:?}");
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(exported(&mut s, ext), [of(&s, id, &left_out), of(&s, id, past)], "{ext}");
    }
    // Its ends are drawn in their colours, through the same path as every other shape.
    let dir = std::env::temp_dir().join(format!("rustgis-5314-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("range.svg");
    s.run("layout.export", &json!({"path": path})).unwrap();
    let svg = std::fs::read_to_string(&path).unwrap().to_lowercase();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(svg.contains("#ff0000") && svg.contains("#0000ff"), "both ends");
    // Refused without a second field, with one that isn't a number, or counting.
    let base = json!({"kind": "chart", "layer": "Biomes", "field": "mar", "form": "range"});
    let refused = s.run("layout.addElement", &base).unwrap_err();
    assert!(refused.contains("can't be drawn as a range: it has no second field (field2)"), "{refused}");
    let mut text = base.clone();
    text["field2"] = json!("name");
    assert!(s.run("layout.addElement", &text).unwrap_err().contains("'name' isn't a numeric field"));
    let mut count = text.clone();
    (count["field2"], count["group"], count["statistic"]) = (json!("sep"), json!("name"), json!("count"));
    assert!(s.run("layout.addElement", &count).unwrap_err().contains("a count of each group's features is the same"));
    for bad in [json!(["#FF0000"]), json!("#FF0000"), json!(["#FF0000", 3])] {
        assert!(
            s.run("layout.update", &json!({"element": id, "endColors": bad})).unwrap_err().contains("endColors is two colours"),
            "{bad}"
        );
    }
    // What it doesn't read is named and kept, and a range's own keys are kept on bars.
    let t = said(&mut s, "layout.update", json!({"element": id, "other": true, "mirror": true}));
    assert!(t.iter().any(|t| t == "a range doesn't read other, mirror: kept for when the chart is drawn as bars"), "{t:?}");
    let t = said(&mut s, "layout.update", json!({"element": id, "field2": ""}));
    let again = "the chart is drawn as bars again, no longer as a range: it has no second field (field2) to draw each row to, \
                 nor a group whose least and greatest values to draw";
    let as_bars = [
        again,
        "1 feature of Biomes with no number in mar left out of the chart",
        "1 bar of the chart runs past its maximum of 0.75: drawn to the end of its bars' room",
    ];
    assert_eq!(t, as_bars, "nothing said of a field2 taken away");
    // Added with no second field, it says only what bars leave out.
    let blank = json!({"kind": "chart", "layer": "Biomes", "field": "mar", "field2": ""});
    assert_eq!(said(&mut s, "layout.addElement", blank), ["1 feature of Biomes with no number in mar left out of the chart"]);
    let t = said(&mut s, "layout.update", json!({"element": id, "endColors": null, "field2": "sep"}));
    assert!(t.iter().any(|t| t == "only a range reads field2: kept for when the chart is drawn as one"), "{t:?}");
    s.run("layout.update", &json!({"element": id, "form": "range"})).unwrap();
    let kind = &s.project.layouts[0].element(id as u32).unwrap().kind;
    assert!(matches!(kind, rustgis_map::layout::ElementKind::Chart { end_colors: None, .. }) && kind.chart_uses_range());
    assert_eq!(kind.chart_form(), Some(rustgis_map::layout::ChartForm::Range));
}

/// A range's scale (#5314) runs between a minimum and maximum of any two numbers, and its key takes
/// names for its ends: each is refused when it isn't one, said when it isn't read or a row runs past
/// it, and kept on bars; a name too wide is a loss. A maximum not above 0 goes with its second field.
#[test]
fn a_range_takes_a_minimum_a_maximum_and_names_for_its_ends() {
    use rustgis_data::loss::LossCode;
    use rustgis_map::layout::ElementKind;
    let mut s = biomes();
    let p = json!({"kind": "chart", "layer": "Biomes", "field": "mar", "field2": "sep", "form": "range", "orientation": "vertical",
                   "min": 0.5, "max": 1, "endNames": ["March", ""], "w": 120, "h": 60});
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    let t: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    let past = "1 row of the chart runs past its minimum of 0.5: drawn to the start of its scale";
    assert!(t.contains(&(past.to_string(), Some(LossCode::DroppedChartShape))), "{t:?}");
    let kind = |s: &Session| s.project.layouts[0].element(id as u32).unwrap().kind.clone();
    assert_eq!(kind(&s).chart_end_names(), Some(["March".to_string(), "sep".to_string()]));
    let look = kind(&s).chart_look().unwrap();
    assert_eq!((look.min, look.max, look.orientation), (Some(0.5), Some(1.0), rustgis_map::layout::Orientation::Vertical));
    // One it doesn't take is said, and its scale is its rows' own.
    let t = said(&mut s, "layout.update", json!({"element": id, "min": "auto", "max": -3}));
    assert!(
        t.iter().any(|t| t == "the chart's maximum of -3 isn't above its smallest value, 0.4: its scale ends at its rows' own"),
        "{t:?}"
    );
    let t = said(&mut s, "layout.update", json!({"element": id, "min": 2, "max": null}));
    assert!(
        t.iter().any(|t| t == "the chart's minimum of 2 isn't below its largest value, 0.8: its scale starts at its rows' own"),
        "{t:?}"
    );
    // Both ends past its values are taken together; one let go, by null too, leaves the other alone.
    let alone = "the chart's minimum of 2 isn't below its largest value, 0.8: its scale starts at its rows' own";
    let t = said(&mut s, "layout.update", json!({"element": id, "min": 2, "max": 3}));
    assert!(!t.iter().any(|t| t == alone), "{t:?}");
    let t = said(&mut s, "layout.update", json!({"element": id, "max": null}));
    assert!(t.iter().any(|t| t == alone), "{t:?}");
    for (bad, why) in [
        (json!({"max": 1}), "a range's min is below its max: 2 isn't below 1"),
        (json!({"min": "low"}), "min is a number"),
        (json!({"max": "high"}), "max is a number, or"),
        (json!({"endNames": ["March"]}), "endNames is two texts"),
        (json!({"endNames": ["March", 9]}), "endNames is two texts"),
        (json!({"endNames": ["x".repeat(101), ""]}), "endNames"),
    ] {
        let mut p = bad.clone();
        p["element"] = json!(id);
        let refused = s.run("layout.update", &p).unwrap_err();
        assert!(refused.contains(why), "{bad}: {refused}");
    }
    // A name too wide for the chart is cut in its key, a loss.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "min": null, "endNames": ["W".repeat(100), "sep"], "w": 40})).unwrap();
    let cut = "1 name of the chart's key is cut short with \"…\" to its width, until the chart is wider or the names shorter";
    let t: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert!(t.iter().any(|(t, c)| t.contains(cut) && *c == Some(LossCode::DroppedChartShape)), "{t:?}");
    // Kept on bars, where a notice says so; a maximum below 0 only a range draws to.
    s.run("layout.update", &json!({"element": id, "min": -9, "max": -1})).unwrap();
    s.run("layout.update", &json!({"element": id, "form": "bars"})).unwrap();
    let t = said(&mut s, "layout.update", json!({"element": id, "min": -8, "endNames": ["a", "b"]}));
    assert!(t.iter().any(|t| t == "only a range reads endNames, min: kept for when the chart is drawn as one"), "{t:?}");
    assert!(s.run("layout.update", &json!({"element": id, "max": -1})).unwrap_err().contains("max is a number above 0"));
    assert!(matches!(kind(&s), ElementKind::Chart { min: Some(-8.0), max: Some(-1.0), .. }));
    let t = said(&mut s, "layout.update", json!({"element": id, "field2": ""}));
    let gone = "the chart no longer ends at its maximum of -1: only a range's scale ends at one not above 0";
    assert!(t.iter().any(|t| t == gone), "{t:?}");
    s.run("layout.update", &json!({"element": id, "min": null, "endNames": null})).unwrap();
    assert!(!kind(&s).chart_uses_range() && matches!(kind(&s), ElementKind::Chart { max: None, .. }));
    // Only charts take the names; a profile keeps a `min` of its own.
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap();
    assert!(s.run("layout.update", &json!({"element": rect, "endNames": ["a", "b"]})).unwrap_err().contains("only charts"));
}

/// Grouped without a second field, a range (#5314) draws each group's least and greatest value: it
/// says what they leave out and that it reads no statistic, takes a maximum below 0, and is refused
/// for a field that isn't a number, which a count charts. Only a range orders by difference.
#[test]
fn a_range_of_one_grouped_field_says_what_it_reads() {
    use rustgis_map::layout::{ChartForm, ChartOrder, ElementKind};
    let mut s = biomes();
    let p = json!({"kind": "chart", "layer": "Biomes", "field": "mar", "group": "name", "form": "range", "order": "difference"});
    let t = said(&mut s, "layout.addElement", p);
    assert_eq!(t, ["1 feature of Biomes with no number in mar left out of the minimum and maximum of mar"]);
    let id = u64::from(s.project.layouts[0].elements.last().unwrap().id);
    let kind = |s: &Session| s.project.layouts[0].element(id as u32).unwrap().kind.clone();
    assert_eq!(kind(&s).chart_form(), Some(ChartForm::Range));
    let t = said(&mut s, "layout.update", json!({"element": id, "statistic": "count"}));
    let unread = "a range with no field2 draws each group's least and greatest value: its statistic is kept for when it has one";
    assert!(t.iter().any(|t| t == unread), "{t:?}");
    // A blank field2, from a hand-edited file, is as none.
    let set = |s: &mut Session, to: Option<&str>| {
        if let ElementKind::Chart { field2, .. } = &mut s.project.layouts[0].elements.last_mut().unwrap().kind {
            *field2 = to.map(String::from);
        }
    };
    set(&mut s, Some(" "));
    let t = said(&mut s, "layout.update", json!({"element": id, "endNames": ["Least", ""], "max": 5}));
    assert_eq!(t, ["1 feature of Biomes with no number in mar left out of the minimum and maximum of mar"]);
    set(&mut s, None);
    // A field2 can't come while it counts; with a mean it draws the means of both, and without it
    // again the groups' own least and greatest values.
    let counting = s.run("layout.update", &json!({"element": id, "field2": "sep", "form": "range"})).unwrap_err();
    assert!(counting.contains("a count of each group's features is the same for both its fields"), "{counting}");
    s.run("layout.update", &json!({"element": id, "field2": "sep", "statistic": "mean"})).unwrap();
    assert_eq!(kind(&s).chart_title().as_deref(), Some("Mean of mar and sep by name"));
    s.run("layout.update", &json!({"element": id, "field2": "", "max": -1})).unwrap();
    assert_eq!(kind(&s).chart_title().as_deref(), Some("Minimum and maximum of mar by name"));
    assert!(matches!(kind(&s), ElementKind::Chart { max: Some(-1.0), form: ChartForm::Range, .. }));
    // As bars its maximum below 0 is let go, and said; the order is kept, and said.
    let t = said(&mut s, "layout.update", json!({"element": id, "form": "bars"}));
    assert!(t.iter().any(|t| t.starts_with("the chart no longer ends at its maximum of -1")), "{t:?}");
    assert!(matches!(kind(&s), ElementKind::Chart { max: None, form: ChartForm::Bars, .. }));
    let t = said(&mut s, "layout.update", json!({"element": id, "order": "difference"}));
    let kept = "only a range orders by difference: bars go largest first, and the order is kept for when the chart is drawn as one";
    assert!(t.iter().any(|t| t == kept), "{t:?}");
    assert!(matches!(kind(&s), ElementKind::Chart { order: ChartOrder::Difference, .. }));
    assert!(s.run("layout.update", &json!({"element": id, "order": "gap"})).unwrap_err().contains("category, layer or difference"));
    // A count charts names; their least and greatest have no number.
    s.run("layout.update", &json!({"element": id, "statistic": "count", "field": "name"})).unwrap();
    let texts = s.run("layout.update", &json!({"element": id, "form": "range"})).unwrap_err();
    assert!(texts.contains("'name' isn't a numeric field"), "{texts}");
    assert_eq!(kind(&s).chart_form(), Some(ChartForm::Bars), "left as it was");
}

/// Grouped, a range (#5314) says the features each field's statistic leaves out, not the chart,
/// and its rows past a number's range; a second field gone from its layer draws it as bars and
/// says so, as does a stale second field kept on bars when it is made a range again.
#[test]
fn a_grouped_range_says_each_fields_losses_and_a_second_field_gone() {
    isolate();
    let mut s = new_session(sample::world_project());
    let fields =
        ["zone", "mar", "sep", "huge"].iter().map(|f| Field::new(*f, if *f == "zone" { FieldType::Text } else { FieldType::Double }));
    let mut ds = Dataset::new("Zones", GeometryType::Point, fields.collect());
    let n = |v: Option<f64>| v.map_or(Data::Null, Data::Float);
    for (zone, mar, sep, huge) in
        [("x", Some(1.0), Some(2.0), f64::MAX), ("x", Some(3.0), None, f64::MAX), ("y", None, None, 1.0), ("y", Some(4.0), Some(5.0), 2.0)]
    {
        ds.push(
            Some(Geometry::Point(rustgis_data::Coord::new(0.0, 0.0))),
            vec![Data::Text(zone.into()), n(mar), n(sep), Data::Float(huge)],
        );
    }
    s.map_mut().add_dataset(ds);
    s.run("layout.new", &json!({"name": "Zones"})).unwrap();
    let p = json!({"kind": "chart", "layer": "Zones", "field": "mar", "field2": "sep", "group": "zone", "statistic": "mean",
                   "form": "range", "w": 120, "h": 60});
    use rustgis_data::loss::LossCode;
    let coded = |s: &mut Session, command: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(command, &p).unwrap();
        s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect::<Vec<_>>()
    };
    let t = coded(&mut s, "layout.addElement", p.clone());
    let (mar, sep) = (
        "1 feature of Zones with no number in mar left out of the mean of mar",
        "2 features of Zones with no number in sep left out of the mean of sep",
    );
    assert_eq!(t, [(format!("{mar}; {sep}"), Some(LossCode::DroppedFeature))]);
    let mut sum = p.clone();
    (sum["field"], sum["statistic"]) = (json!("huge"), json!("sum"));
    let t = coded(&mut s, "layout.addElement", sum);
    let past = "1 row of the chart left out: its statistic is past a number's range";
    // Joined with the other features it leaves out, of the same code.
    assert!(t.iter().any(|(t, c)| t.contains(past) && *c == Some(LossCode::DroppedFeature)), "{t:?}");
    // Past its limit of rows, those left out are a loss too, said with the others of their code.
    let one_row = json!({"kind": "chart", "layer": "Zones", "field": "mar", "field2": "sep", "form": "range", "bars": 1});
    let t = coded(&mut s, "layout.addElement", one_row);
    let limit = "the chart draws 1 of 2 rows: 1 left out (\"bars\" draws up to 100)";
    assert!(t.iter().any(|(t, c)| t.starts_with(limit) && *c == Some(LossCode::DroppedFeature)), "{t:?}");
    // Its second field gone from the layer, it is drawn as bars and says so; a stale one kept on
    // bars made a range again says so too.
    let ungrouped = json!({"kind": "chart", "layer": "Zones", "field": "mar", "field2": "sep", "form": "range"});
    let id = s.run("layout.addElement", &ungrouped).unwrap()["element"].as_u64().unwrap();
    s.run("layout.update", &json!({"element": id, "form": "bars"})).unwrap();
    // A treemap keeping a second field reads it as a treemap still once it is gone.
    let treemap = json!({"kind": "chart", "layer": "Zones", "field": "mar", "field2": "sep", "form": "treemap"});
    let tm = s.run("layout.addElement", &treemap).unwrap()["element"].as_u64().unwrap();
    s.run("edit.deleteField", &json!({"layer": "Zones", "field": "sep"})).unwrap();
    let t = said(&mut s, "layout.update", json!({"element": tm, "orientation": "vertical"}));
    assert!(t.iter().any(|t| t.starts_with("a treemap doesn't read orientation")), "{t:?}");
    s.run("layout.removeElement", &json!({"element": tm})).unwrap();
    let t = coded(&mut s, "layout.update", json!({"element": id, "form": "range"}));
    let gone = "the chart is drawn as bars, not as a range: Zones has no field 'sep' to draw each row to";
    assert!(t.iter().any(|(t, c)| t == gone && *c == Some(LossCode::DroppedChartShape)), "{t:?}");
    // Drawn as bars, it reads its orientation: no notice says a range doesn't.
    let t = said(&mut s, "layout.update", json!({"element": id, "orientation": "vertical"}));
    assert!(!t.iter().any(|t| t.contains("doesn't read")), "{t:?}");
    // Its maximum below 0 is a range's: its bars take their own, and none is said to run past it.
    let t = said(&mut s, "layout.update", json!({"element": id, "max": -1}));
    assert!(t.iter().any(|t| t == gone) && !t.iter().any(|t| t.contains("past its maximum")), "{t:?}");
    let e = exported(&mut s, "png");
    // Said on export too, joined with the other charts whose field2 is gone.
    assert!(e.iter().any(|t| t.starts_with("4 charts") && t.ends_with(gone)), "{e:?}");
}
