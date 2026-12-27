//! A legend's headings (#5196): given and taken off as one undo step, saved only when set, refused
//! when wrong, following a renamed layer, and saying what they name that the legend doesn't show.

use super::*;

/// A layout whose legend lists Countries by continent and Rivers in one symbol.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The legend's saved headings.
fn headings(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["headings"].clone()
}

/// What the notices of `s` say of headings.
fn said(s: &Session) -> Vec<String> {
    s.notices.iter().map(|n| n.text.clone()).filter(|t| t.contains("headings")).collect()
}

#[test]
fn headings_are_given_undone_taken_off_and_follow_a_renamed_layer() {
    let (mut s, legend) = laid_out();
    assert_eq!(headings(&s, legend), Value::Null);
    let depth = s.undo_depth();
    let given = json!([{"text": "Old World", "classes": {" countries ": ["Europe", "Africa"]}}, {"text": "Water", "layers": ["rivers"]}]);
    s.run("layout.update", &json!({"element": legend, "headings": given})).unwrap();
    // Kept under the layers' names as the map spells them; the classes in the order given.
    let kept = json!([{"text": "Old World", "classes": {"Countries": ["Europe", "Africa"]}}, {"text": "Water", "layers": ["Rivers"]}]);
    assert_eq!(headings(&s, legend), kept);
    assert!(said(&s).is_empty(), "{:?}", s.notices);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(headings(&s, legend), Value::Null);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(headings(&s, legend), kept);
    // The project saved requires a reader that knows them.
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-headings"))), "{}", saved["requires"]);
    // A renamed layer keeps its place under its heading.
    s.run("layer.rename", &json!({"layer": "Rivers", "name": "Streams"})).unwrap();
    assert_eq!(headings(&s, legend)[1], json!({"text": "Water", "layers": ["Streams"]}));
    // `null` leaves them; `[]` takes them off.
    s.run("layout.update", &json!({"element": legend, "headings": null})).unwrap();
    assert_eq!(headings(&s, legend)[0]["text"], "Old World");
    s.run("layout.update", &json!({"element": legend, "headings": []})).unwrap();
    assert_eq!(headings(&s, legend), Value::Null);
    // A legend can be added with them.
    s.run("layout.addElement", &json!({"kind": "legend", "headings": [{"text": "Land", "layers": ["Countries"]}]})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(headings(&s, added), json!([{"text": "Land", "layers": ["Countries"]}]));
}

/// Wrong types, blank or long texts, too many headings, what the map hasn't, names given twice and
/// what sets the columns otherwise are refused, changing nothing; another element is refused them.
#[test]
fn wrong_headings_are_refused() {
    let (mut s, legend) = laid_out();
    let long = "x".repeat(201);
    let many: Vec<Value> = (0..101).map(|i| json!({"text": format!("H{i}")})).collect();
    for (given, says) in [
        (json!({"text": "A"}), "headings is a list of"),
        (json!([null]), "headings is a list of"),
        (json!([{"text": 1e20}]), "headings is a list of"),
        (json!([{"text": false}]), "headings is a list of"),
        (json!([{"text": "A", "layers": "Rivers"}]), "headings is a list of"),
        (json!([{"text": "A", "classes": {"Countries": "Africa"}}]), "headings is a list of"),
        (json!([{"text": "A", "classDetails": {}}]), "headings is a list of"),
        (json!([{"text": "  "}]), "a text that isn't blank"),
        (json!([{"text": "A"}]), "the legend's heading 'A' names no layer or class to put under it"),
        (json!([{"text": "A", "layers": [], "classes": {"Countries": []}}]), "'A' names no layer or class"),
        (json!([{"text": "A", "layers": null, "classes": null}]), "'A' names no layer or class"),
        (json!([{"text": long}]), "at most 200 characters"),
        (json!(many), "at most 100 headings (101 given)"),
        (json!([{"text": "A", "layers": ["Nowhere"]}]), "no layer 'Nowhere'"),
        (json!([{"text": "A", "classes": {"Countries": ["Atlantis"]}}]), "'Countries' lists no class 'Atlantis'"),
        (json!([{"text": "A", "classes": {"Rivers": ["x"]}}]), "'Rivers' has no classes"),
        (json!([{"text": "A", "layers": ["Rivers"]}, {"text": "B", "layers": ["RIVERS"]}]), "headings name layer 'Rivers' twice"),
        (json!([{"text": "A", "classes": {"Countries": ["Asia"]}}, {"text": "B", "classes": {"Countries": ["Asia"]}}]), "twice"),
    ] {
        let err = s.run("layout.update", &json!({"element": legend, "headings": given})).unwrap_err();
        assert!(err.to_string().contains(says), "{given}: {err}");
        assert_eq!(headings(&s, legend), Value::Null);
    }
    let one = json!([{"text": "A", "layers": ["Countries"]}]);
    let err = s.run("layout.update", &json!({"element": legend, "headings": one, "oneRow": true})).unwrap_err();
    assert!(err.to_string().contains("headings lay the legend's blocks in its columns"), "{err}");
    s.run("layout.update", &json!({"element": legend, "headings": one})).unwrap();
    let err = s.run("layout.update", &json!({"element": legend, "columnBreaks": ["Rivers"]})).unwrap_err();
    assert!(err.to_string().contains("headings lay the legend's blocks in its columns"), "{err}");
    let text = s.project.layouts[0].elements.iter().find(|e| e.kind.code() != "legend").unwrap().id;
    let err = s.run("layout.update", &json!({"element": text, "headings": one})).unwrap_err();
    assert!(err.to_string().contains("only legends take headings"), "{err}");
    let err = s.run("layout.addElement", &json!({"kind": "text", "text": "T", "headings": []})).unwrap_err();
    assert!(err.to_string().contains("only legends take headings"), "{err}");
}

/// What a heading names that the legend doesn't show under it (a layer it leaves out, a class it
/// hides) is said, not dropped unsaid; headings over what it shows say nothing.
#[test]
fn a_heading_naming_what_the_legend_does_not_show_is_said() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "exclude": ["Rivers"], "hiddenClasses": {"Countries": ["Asia"]}})).unwrap();
    s.notices.clear();
    let given = json!([{"text": "Water", "layers": ["Rivers"]}, {"text": "East", "classes": {"Countries": ["Asia", "Africa"]}}]);
    s.run("layout.update", &json!({"element": legend, "headings": given})).unwrap();
    assert_eq!(
        said(&s),
        [
            "the legend's headings name what it doesn't show under them, so they leave it out: \"Water\": layer 'Rivers'; \"East\": class 'Asia' of 'Countries'"
        ]
    );
    // Said again when what the legend shows changes, and no more once it shows them.
    s.notices.clear();
    s.run("layout.update", &json!({"element": legend, "exclude": [], "hiddenClasses": {}})).unwrap();
    assert!(said(&s).is_empty(), "{:?}", s.notices);
}

/// Sets the legend's headings as a saved file could hold them, names gone stale included.
fn set_headings(s: &mut Session, legend: u64, list: Vec<rustgis_map::layout::LegendHeading>) {
    let e = s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == legend);
    if let Some(rustgis_map::layout::ElementKind::Legend { headings, .. }) = e.map(|e| &mut e.kind) {
        headings.list = list;
    }
}

/// A heading of `text` over `layers`.
fn over(text: &str, layers: &[&str]) -> rustgis_map::layout::LegendHeading {
    rustgis_map::layout::LegendHeading { text: text.into(), layers: layers.iter().map(|l| l.to_string()).collect(), ..Default::default() }
}

/// A name the headings hold that no longer matches (its class gone with a change of style, its layer
/// not in the map) doesn't block an edit of the rest, as the Format pane's Remove makes: it is kept
/// and said. A name not held already is still checked.
#[test]
fn a_name_gone_stale_is_kept_and_does_not_block_taking_a_heading_off() {
    let (mut s, legend) = laid_out();
    let given = json!([{"text": "East", "classes": {"Countries": ["Asia"]}}, {"text": "Water", "layers": ["Rivers"]}]);
    s.run("layout.update", &json!({"element": legend, "headings": given})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "single"})).unwrap();
    s.notices.clear();
    let east = given[0].clone();
    s.run("layout.update", &json!({"element": legend, "headings": [east.clone()]})).unwrap();
    assert_eq!(headings(&s, legend), json!([{"text": "East", "classes": {"Countries": ["Asia"]}}]));
    assert_eq!(
        said(&s),
        ["the legend's headings name what it doesn't show under them, so they leave it out: \"East\": class 'Asia' of 'Countries'"]
    );
    let west = json!({"text": "West", "classes": {"Countries": ["Europe"]}});
    let err = s.run("layout.update", &json!({"element": legend, "headings": [east, west]})).unwrap_err();
    assert!(err.to_string().contains("'Countries' has no classes"), "{err}");
    // A layer the map hasn't, held already, is kept under a heading renamed.
    set_headings(&mut s, legend, vec![over("Gone", &["Atlantis"]), over("Water", &["Rivers"])]);
    let renamed = json!([{"text": "Lost", "layers": ["Atlantis"]}, {"text": "Water", "layers": ["Rivers"]}]);
    s.run("layout.update", &json!({"element": legend, "headings": renamed})).unwrap();
    assert_eq!(headings(&s, legend), renamed);
    let err = s.run("layout.update", &json!({"element": legend, "headings": [{"text": "New", "layers": ["Lemuria"]}]})).unwrap_err();
    assert!(err.to_string().contains("no layer 'Lemuria'"), "{err}");
}

/// The notices since `mark` that speak of a rename.
fn renames_said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().filter(|n| n.text.contains("renamed")).map(|n| n.text.clone()).collect()
}

/// Renamed onto a name another layer bears, a layer's places under headings are dropped, as its
/// class labels are, and said; a heading left naming nothing is taken off, and said, so taking
/// another heading off still works. Renamed while another layer keeps its old name, its place is
/// copied, unless the headings would pass their limit of names, which is said.
#[test]
fn a_renamed_layer_meeting_another_layer_or_the_limit_is_said() {
    let (mut s, legend) = laid_out();
    let given = json!([
        {"text": "Water", "layers": ["Rivers"]},
        {"text": "Towns", "layers": ["Cities"]},
        {"text": "Land", "layers": ["Countries"]}
    ]);
    s.run("layout.update", &json!({"element": legend, "headings": given})).unwrap();
    let cities = s.map().layer_by_name("Cities").unwrap().id;
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Rivers"})).unwrap();
    assert_eq!(headings(&s, legend), json!([{"text": "Water", "layers": ["Rivers"]}, {"text": "Land", "layers": ["Countries"]}]));
    assert_eq!(
        renames_said(&s, mark),
        [
            "'Cities', renamed 'Rivers', lost its place under its heading in 1 legend(s): another layer is called 'Rivers' or a heading names it already, and a legend's headings name layers by name",
            "'Cities', renamed 'Rivers', left 1 legend heading(s) naming nothing, so they were taken off"
        ]
    );
    let lossy = |n: &crate::Notice| !n.text.contains("renamed") || n.loss() == Some(rustgis_data::loss::LossCode::DroppedLegendSetting);
    assert!(s.notices_since(mark).iter().all(lossy), "{:?}", s.notices_since(mark));
    // The Format pane's Remove sends the rest: it goes through.
    s.run("layout.update", &json!({"element": legend, "headings": [{"text": "Water", "layers": ["Rivers"]}]})).unwrap();
    // Two layers called Rivers now: renaming one copies the other's place beside it.
    s.run("layer.rename", &json!({"layer": cities, "name": "Streams"})).unwrap();
    assert_eq!(headings(&s, legend)[0], json!({"text": "Water", "layers": ["Rivers", "Streams"]}));
    s.run("layer.rename", &json!({"layer": cities, "name": "Rivers"})).unwrap();
    assert_eq!(headings(&s, legend)[0], json!({"text": "Water", "layers": ["Rivers"]}));
    // At the limit, no copy, and that is said.
    let mut names: Vec<String> = (1..rustgis_map::layout::MAX_LEGEND_LABELS).map(|i| format!("x{i}")).collect();
    names.insert(0, "Rivers".into());
    let full = rustgis_map::layout::LegendHeading { text: "Water".into(), layers: names.clone(), ..Default::default() };
    set_headings(&mut s, legend, vec![full]);
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": cities, "name": "Streams"})).unwrap();
    assert_eq!(headings(&s, legend)[0]["layers"], json!(names));
    assert_eq!(
        renames_said(&s, mark),
        [
            "'Rivers', renamed 'Streams', did not get its place under a heading in 1 legend(s): the legend's headings would pass their limit of 1000 layers and classes"
        ]
    );
}

/// A heading's classes of a layer under two spellings of its name all follow a rename; onto a name
/// a heading names already, they are dropped and said; a removed layer's heading naming nothing
/// else goes, and that is said.
#[test]
fn a_renamed_layers_classes_follow_under_every_spelling_or_are_said() {
    let (mut s, legend) = laid_out();
    let mut both = over("Old World", &[]);
    both.classes.insert("Countries".into(), vec!["Asia".into()]);
    both.classes.insert("countries".into(), vec!["Europe".into(), "Asia".into()]);
    set_headings(&mut s, legend, vec![both.clone(), over("Water", &["Rivers"])]);
    let countries = s.map().layer_by_name("Countries").unwrap().id;
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": countries, "name": "Lands"})).unwrap();
    assert_eq!(headings(&s, legend)[0], json!({"text": "Old World", "classes": {"Lands": ["Asia", "Europe"]}}));
    assert!(renames_said(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    // A heading names the new name already (a layer gone from the map): the classes are dropped.
    set_headings(&mut s, legend, vec![both, over("Water", &["Rivers"]), over("Elsewhere", &["Realms"])]);
    s.run("layer.rename", &json!({"layer": countries, "name": "Countries"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.rename", &json!({"layer": countries, "name": "Realms"})).unwrap();
    assert_eq!(headings(&s, legend), json!([{"text": "Water", "layers": ["Rivers"]}, {"text": "Elsewhere", "layers": ["Realms"]}]));
    assert_eq!(
        renames_said(&s, mark),
        [
            "'Countries', renamed 'Realms', lost its place under its heading in 1 legend(s): another layer is called 'Realms' or a heading names it already, and a legend's headings name layers by name",
            "'Countries', renamed 'Realms', left 1 legend heading(s) naming nothing, so they were taken off"
        ]
    );
    // Removed, a layer's heading that named nothing else goes, and that is said.
    let rivers = s.map().layer_by_name("Rivers").unwrap().id;
    let mark = s.notice_mark();
    s.run("layer.remove", &json!({"layer": rivers})).unwrap();
    assert_eq!(headings(&s, legend), json!([{"text": "Elsewhere", "layers": ["Realms"]}]));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("heading")).collect();
    assert_eq!(said, ["'Rivers', removed, left 1 legend heading(s) naming nothing, so they were taken off"]);
}

/// A tile layer another basemap takes the place of leaves its headings as one removed does, said;
/// a name the map still has keeps its place (#5196).
#[test]
fn a_replaced_tile_layers_heading_goes_as_a_removed_ones_does() {
    let tile = |name: &str, path: &str| json!({"name": name, "url": format!("http://127.0.0.1:9/{path}/{{z}}/{{x}}/{{y}}.png"), "kind": "raster", "replace": true});
    for (id, params) in [
        ("map.addTiles", tile("New", "new")),
        ("map.basemap", json!({"name": "blank"})),
        ("map.body", json!({"name": "moon", "keep": true})),
    ] {
        let (mut s, legend) = laid_out();
        s.run("map.addTiles", &tile("Old", "old")).unwrap();
        // One of a body's own basemaps goes when the map turns to another body.
        let mars = rustgis_map::planets::basemaps_of("mars").next().unwrap();
        if id == "map.body" {
            s.map_mut().tiles[0].id = mars.id.into();
        }
        set_headings(&mut s, legend, vec![over("Imagery", &["Old"]), over("Water", &["Rivers"])]);
        // Replaced by one of its name, it keeps its heading.
        if id == "map.addTiles" {
            s.run("map.addTiles", &tile("Old", "other")).unwrap();
            assert_eq!(headings(&s, legend).as_array().unwrap().len(), 2);
        }
        let mark = s.notice_mark();
        s.run(id, &params).unwrap();
        assert!(s.map().tiles.iter().all(|t| t.name != "Old"), "{id}");
        assert_eq!(headings(&s, legend), json!([{"text": "Water", "layers": ["Rivers"]}]), "{id}");
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("heading")).collect();
        assert_eq!(said, ["'Old', removed, left 1 legend heading(s) naming nothing, so they were taken off"], "{id}");
    }
}

/// Headings taken off name no layer: with the legend's map gone, the command's inputs and the
/// command itself still go through.
#[test]
fn headings_are_taken_off_a_legend_whose_map_is_gone() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "headings": [{"text": "Water", "layers": ["Rivers"]}]})).unwrap();
    for e in &mut s.project.layouts[0].elements {
        if let rustgis_map::layout::ElementKind::MapFrame { map, .. } = &mut e.kind {
            *map = "Gone".into();
        }
    }
    let p = json!({"element": legend, "headings": []});
    let spec = crate::cmd::all().into_iter().find(|c| c.id == "layout.update").unwrap();
    let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
    assert_eq!(inputs.state["selectors"]["headings"], json!([]));
    assert!(inputs.layers.is_empty(), "{:?}", inputs.layers);
    s.run("layout.update", &p).unwrap();
    assert_eq!(headings(&s, legend), Value::Null);
}

/// A legend with headings says what they name that it doesn't show when what it lists changes; a
/// move or a change of its look says nothing of headings, as a legend without them doesn't.
#[test]
fn a_legend_with_headings_says_what_they_cannot_show_when_what_it_lists_changes() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "exclude": ["Rivers"]})).unwrap();
    s.notices.clear();
    s.run("layout.update", &json!({"element": legend, "x": 12})).unwrap();
    assert!(said(&s).is_empty(), "{:?}", s.notices);
    s.run("layout.update", &json!({"element": legend, "headings": [{"text": "Water", "layers": ["Rivers"]}]})).unwrap();
    let unshown = ["the legend's headings name what it doesn't show under them, so they leave it out: \"Water\": layer 'Rivers'"];
    for change in [json!({"x": 20}), json!({"name": "Key"}), json!({"color": "#336699"}), json!({"visible": true})] {
        s.notices.clear();
        let mut p = change.clone();
        p["element"] = json!(legend);
        s.run("layout.update", &p).unwrap();
        assert!(said(&s).is_empty(), "{change}: {:?}", s.notices);
    }
    for change in [json!({"exclude": ["Rivers", "Cities"]}), json!({"hideOther": true}), json!({"hiddenClasses": {"Countries": ["Asia"]}})]
    {
        s.notices.clear();
        let mut p = change.clone();
        p["element"] = json!(legend);
        s.run("layout.update", &p).unwrap();
        assert!(said(&s).iter().any(|t| t.starts_with(unshown[0])), "{change}: {:?}", s.notices);
    }
}

/// With its frame's map gone, a legend lists nothing: a change to what it lists says every name its
/// headings hold, a move nothing.
#[test]
fn a_legend_whose_map_is_gone_says_its_headings_names_when_what_it_lists_changes() {
    let (mut s, legend) = laid_out();
    let given = json!([{"text": "Water", "layers": ["Rivers"]}, {"text": "East", "classes": {"Countries": ["Asia"]}}]);
    s.run("layout.update", &json!({"element": legend, "headings": given})).unwrap();
    for e in &mut s.project.layouts[0].elements {
        if let rustgis_map::layout::ElementKind::MapFrame { map, .. } = &mut e.kind {
            *map = "Gone".into();
        }
    }
    s.notices.clear();
    s.run("layout.update", &json!({"element": legend, "x": 20})).unwrap();
    assert!(said(&s).is_empty(), "{:?}", s.notices);
    s.run("layout.update", &json!({"element": legend, "hideOther": true})).unwrap();
    assert_eq!(
        said(&s),
        [
            "the legend's headings name what it doesn't show under them, so they leave it out: \"Water\": layer 'Rivers'; \"East\": class 'Asia' of 'Countries'"
        ]
    );
}

/// A layer renamed under a heading to another spelling of its name keeps its place there, unsaid.
#[test]
fn a_layer_respelt_under_a_heading_keeps_its_place_unsaid() {
    let (mut s, legend) = laid_out();
    s.run("layout.update", &json!({"element": legend, "headings": [{"text": "Water", "layers": ["Rivers"]}]})).unwrap();
    s.notices.clear();
    s.run("layer.rename", &json!({"layer": "Rivers", "name": "rivers"})).unwrap();
    assert!(said(&s).is_empty(), "{:?}", s.notices);
    assert!(!s.notices.iter().any(|n| n.text.contains("lost its place")), "{:?}", s.notices);
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    let rustgis_map::layout::ElementKind::Legend { headings, .. } = &e.kind else { panic!("not a legend") };
    assert!(headings.list[0].layers.iter().any(|n| n.eq_ignore_ascii_case("rivers")), "{:?}", headings.list);
}

/// The layers the headings name are inputs of the command that gives them: what an approval binds.
#[test]
fn the_layers_headings_name_are_the_commands_inputs() {
    let (s, legend) = laid_out();
    let named = |n: &str| (s.map().instance_id(), s.map().layer_by_name(n).unwrap().id);
    let given = json!([{"text": "Water", "layers": ["Rivers"]}, {"text": "East", "classes": {"Countries": ["Asia"]}}]);
    for (id, p) in [
        ("layout.addElement", json!({"kind": "legend", "headings": given})),
        ("layout.update", json!({"element": legend, "headings": given})),
    ] {
        let spec = crate::cmd::all().into_iter().find(|c| c.id == id).unwrap();
        let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
        for layer in ["Rivers", "Countries"] {
            assert!(inputs.layers.contains(&named(layer)), "{id} {layer}: {:?}", inputs.layers);
        }
        assert!(!inputs.layers.contains(&named("Cities")), "{id}: {:?}", inputs.layers);
        assert_eq!(inputs.state["selectors"]["headings"][1]["classes"], json!({"Countries": ["Asia"]}), "{id}");
    }
}

/// A file read in place whose whole read fails, as a broken file's would.
struct Broken {
    info: rustgis_data::source::SourceInfo,
    /// How many times its whole read was tried.
    reads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl rustgis_data::source::FeatureSource for Broken {
    fn info(&self) -> &rustgis_data::source::SourceInfo {
        &self.info
    }
    fn read(&self, _: &rustgis_data::source::Request) -> rustgis_data::Result<rustgis_data::source::Batch> {
        Ok(Default::default())
    }
    fn streams_chunks(&self) -> bool {
        true
    }
    fn visits_chunks(&self) -> bool {
        true
    }
    fn visit_chunks(
        &self,
        _: Option<rustgis_data::Extent>,
        _: usize,
        _: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<rustgis_data::source::Batch> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Err(rustgis_data::DataError::Format("the file broke off".into()))
    }
}

/// Adds a layer read in place whose file breaks off, and counts the times it is read.
fn add_broken(s: &mut Session) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
    let reads = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let info = rustgis_data::source::SourceInfo {
        name: "parcels".into(),
        format: "test",
        geometry_type: rustgis_data::GeometryType::Point,
        fields: Vec::new(),
        extent: rustgis_data::Extent::new(-10.0, -10.0, 10.0, 10.0),
        count: Some(4),
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let source = rustgis_map::source::SourceLayer::from_path("parcels.shp", None, Box::new(Broken { info, reads: reads.clone() }));
    s.map_mut().add_streamed("Parcels", source);
    reads
}

/// A legend of default settings doesn't read a layer read in place when it is added or resized, on
/// the window's thread; one given what sets its fit does, as before.
#[test]
fn a_default_legend_added_or_resized_reads_no_layer_in_place() {
    let (mut s, _) = laid_out();
    let reads = add_broken(&mut s);
    let read = || reads.load(std::sync::atomic::Ordering::Relaxed);
    let before = read();
    let legend = s.run("layout.addElement", &json!({"kind": "legend", "h": 10})).unwrap()["element"].clone();
    s.run("layout.update", &json!({"element": legend, "h": 12})).unwrap();
    assert_eq!(read(), before);
    s.run("layout.update", &json!({"element": legend, "columns": 1})).unwrap();
    assert!(read() > before);
}

/// A change to what it lists, not its fit, doesn't measure a legend with headings, yet a source it
/// can't read through to say what they don't show is said, as the fit's own check says it. A move
/// reads nothing and says nothing.
#[test]
fn a_legend_with_headings_says_when_a_source_cannot_be_read_on_a_change_to_what_it_lists() {
    let (mut s, legend) = laid_out();
    let reads = add_broken(&mut s);
    s.run("layout.update", &json!({"element": legend, "headings": [{"text": "Water", "layers": ["Rivers"]}]})).unwrap();
    let unchecked = "a layer's source couldn't be read through, so the legend's fit in its box wasn't checked; exporting says why";
    s.notices.clear();
    let before = reads.load(std::sync::atomic::Ordering::Relaxed);
    s.run("layout.update", &json!({"element": legend, "x": 20})).unwrap();
    assert!(!s.notices.iter().any(|n| n.text == unchecked), "{:?}", s.notices);
    assert_eq!(reads.load(std::sync::atomic::Ordering::Relaxed), before);
    s.run("layout.update", &json!({"element": legend, "hiddenClasses": {"Countries": ["Asia"]}})).unwrap();
    assert!(s.notices.iter().any(|n| n.text == unchecked), "{:?}", s.notices);
}

/// No headings given to a new legend name no layer: with its frame's map gone, the command's
/// inputs still go through, as taking them off an existing legend does.
#[test]
fn a_legend_added_with_no_headings_needs_no_map() {
    let (mut s, _) = laid_out();
    for e in &mut s.project.layouts[0].elements {
        if let rustgis_map::layout::ElementKind::MapFrame { map, .. } = &mut e.kind {
            *map = "Gone".into();
        }
    }
    let spec = crate::cmd::all().into_iter().find(|c| c.id == "layout.addElement").unwrap();
    let p = json!({"kind": "legend", "headings": []});
    let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
    assert_eq!(inputs.state["selectors"]["headings"], json!([]));
    assert!(inputs.layers.is_empty(), "{:?}", inputs.layers);
}

/// Headings naming far more layers than their limit are refused at the name past it, not after
/// each name is looked up among the others.
#[test]
fn headings_naming_far_past_their_limit_are_refused_at_the_limit() {
    let (mut s, legend) = laid_out();
    let max = rustgis_map::layout::MAX_LEGEND_LABELS;
    // Held already, as a saved file could hold them, the first names past the limit pass the map.
    let held: Vec<String> = (0..=max).map(|i| format!("x{i}")).collect();
    set_headings(&mut s, legend, vec![over("Held", &held.iter().map(String::as_str).collect::<Vec<_>>())]);
    let names: Vec<String> = (0..200_000).map(|i| format!("x{i}")).collect();
    let err = s.run("layout.update", &json!({"element": legend, "headings": [{"text": "Many", "layers": names}]})).unwrap_err();
    assert!(err.to_string().contains(&format!("a legend's headings name at most {max} layers and classes")), "{err}");
}
