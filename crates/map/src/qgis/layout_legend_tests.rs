//! A QGIS layout's legends (piece 12b of #882), written in the shapes QGIS 4.4 writes them: the
//! layers they list, their classes, their look, and what a RustGIS legend draws otherwise.

use super::*;
use crate::layout::{ElementKind, MAX_LEGEND_COLUMNS};

fn read(text: &str, report: &mut Report) -> Project {
    super::read_project(text, "/data/proj", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report).unwrap()
}

fn said(report: &Report, part: &str) -> bool {
    report.notes.iter().any(|n| n.text.contains(part))
}

/// A renderer's symbols `0` and `1`: red and blue markers.
const SYMBOLS: &str = r#"<symbols><symbol name="0" type="marker" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" type="QString" value="255,0,0,255"/><Option name="size" type="QString" value="3"/></Option></layer></symbol><symbol name="1" type="marker" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" type="QString" value="0,0,255,255"/><Option name="size" type="QString" value="3"/></Option></layer></symbol></symbols>"#;

/// The layout notes (not the layers' own).
fn layout_notes(report: &Report) -> Vec<&str> {
    report.notes.iter().map(|n| n.text.as_str()).filter(|t| t.contains("print layouts'")).collect()
}

/// A project of three memory layers (Places, Roads, and Parks, hidden when `hidden`) and a page
/// with a map `{m}` and `items`.
fn project(hidden: bool, items: &str) -> String {
    let layer = |id: &str, name: &str, geom: &str| {
        format!(
            r#"<maplayer type="vector" geometry="{geom}"><id>{id}</id><layername>{name}</layername><datasource>{geom}?crs=EPSG:2056</datasource><provider>memory</provider></maplayer>"#
        )
    };
    let parks = if hidden { "Qt::Unchecked" } else { "Qt::Checked" };
    format!(
        r#"<qgis version="4.4.0"><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
        <layer-tree-group><layer-tree-layer id="places_1" name="Places" checked="Qt::Checked"/><layer-tree-layer id="roads_1" name="Roads" checked="Qt::Checked"/><layer-tree-layer id="parks_1" name="Parks" checked="{parks}"/></layer-tree-group>
        <projectlayers>{}{}{}</projectlayers>
        <Layouts><Layout name="L"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/></PageCollection>
        <LayoutItem type="65639" uuid="{{m}}" position="10,10,mm" size="150,100,mm"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/></LayoutItem>
        {items}</Layout></Layouts></qgis>"#,
        layer("places_1", "Places", "Point"),
        layer("roads_1", "Roads", "LineString"),
        layer("parks_1", "Parks", "Polygon")
    )
}

/// A legend of map `{m}` with these attributes and children, 40 × 50 mm.
fn legend(attrs: &str, children: &str) -> String {
    format!(
        r#"<LayoutItem type="65642" map_uuid="{{m}}" title="Key" position="170,10,mm" size="40,50,mm" columnCount="1" symbolWidth="7" symbolHeight="4" boxSpace="2" columnSpace="2" titleAlignment="1" wrapChar="" splitLayer="0" equalColumnWidth="0" resizeToContents="1" {attrs}>{children}</LayoutItem>"#
    )
}

/// QGIS's default styles, the rows' at `size` and `color`.
fn styles(size: f64, color: &str) -> String {
    let style = |name: &str, pt: f64, c: &str| {
        format!(
            r#"<style name="{name}"><text-style fontFamily="Sans Serif" fontSize="{pt}" fontSizeUnit="Point" fontWeight="400" textColor="{c}"/></style>"#
        )
    };
    format!(
        "<styles>{}{}{}{}</styles>",
        style("title", 16.0, "0,0,0,255"),
        style("group", 14.0, "0,0,0,255"),
        style("subgroup", 12.0, "0,0,0,255"),
        style("symbolLabel", size, color)
    )
}

fn legend_of(p: &Project) -> Option<(&crate::layout::Element, u32)> {
    let l = &p.layouts[0].layout;
    Some((l.elements.iter().find(|e| matches!(e.kind, ElementKind::Legend { .. }))?, l.first_frame()?))
}

/// A legend following the project's layers lists every class of all of them, showing its map's
/// frame, at its rows' size and colour, with nothing said.
#[test]
fn a_legend_of_the_projects_layers_comes_in_showing_its_maps_frame() {
    let mut report = Report::default();
    let p = read(&project(false, &legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "40,40,120,255"))), &mut report);
    let (e, frame) = legend_of(&p).unwrap();
    let ElementKind::Legend { frame: f, title, all_classes, exclude, layer_order, columns, text_size, color, labels, .. } = &e.kind else {
        panic!("not a legend")
    };
    assert_eq!((*f, title.as_str(), *all_classes, *columns), (frame, "Key", true, 1));
    assert!(exclude.is_empty() && layer_order.is_empty() && labels.is_empty());
    assert!((text_size - 12.0).abs() < 1e-9);
    assert_eq!(*color, Some(Rgba::rgb(40, 40, 120)));
    assert!((e.w - 40.0).abs() < 1e-9 && (e.h - 50.0).abs() < 1e-9);
    assert!(layout_notes(&report).is_empty(), "{:?}", report.notes);
}

/// A legend filtered by its map's content lists what the map draws, as RustGIS's does.
#[test]
fn a_legend_filtered_by_its_map_lists_what_it_draws() {
    let p = read(
        &project(false, &legend(r#"syncMode="AllProjectLayers" legendFilterByMap="1""#, &styles(12.0, "0,0,0,255"))),
        &mut Report::default(),
    );
    assert!(matches!(legend_of(&p).unwrap().0.kind, ElementKind::Legend { all_classes: false, .. }));
}

/// A legend's own list of layers gives their order, the project's others left out, and their own
/// names; its groups are listed flat and its classes' own labels shown as the layers', said.
#[test]
fn a_legends_own_list_gives_its_layers_and_names() {
    let tree = r#"<layer-tree-group>
        <layer-tree-layer id="roads_1" name="Main roads" checked="Qt::Checked"/>
        <layer-tree-group name="Points" checked="Qt::Checked">
          <layer-tree-layer id="places_1" name="Places" checked="Qt::Checked"><customproperties><Option type="Map"><Option name="legend/title-label" type="QString" value="Towns"/><Option name="legend/label-0" type="QString" value="Big"/></Option></customproperties></layer-tree-layer>
        </layer-tree-group>
      </layer-tree-group>"#;
    let mut report = Report::default();
    let p = read(&project(false, &legend("", &(styles(12.0, "0,0,0,255") + tree))), &mut report);
    let ElementKind::Legend { all_classes, exclude, layer_order, labels, .. } = &legend_of(&p).unwrap().0.kind else {
        panic!("not a legend")
    };
    assert!(*all_classes);
    assert_eq!(layer_order, &["Roads", "Places"]);
    assert_eq!(exclude, &["Parks"]);
    assert_eq!(labels.get("Roads").map(String::as_str), Some("Main roads"));
    assert_eq!(labels.get("Places").map(String::as_str), Some("Towns"));
    assert_eq!(
        layout_notes(&report),
        [
            "its print layouts' legends' groups, their layers listed on their own (1)",
            "its print layouts' legends' own labels for their layers' classes, showing the layers' (1)"
        ]
    );
}

/// A legend listing a layer the map hides says so (RustGIS's lists what the map shows); one whose
/// own list leaves it out doesn't.
#[test]
fn a_legend_listing_a_hidden_layer_is_said() {
    let mut report = Report::default();
    read(&project(true, &legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255"))), &mut report);
    assert!(said(&report, "legends listing layers the map hides, which a RustGIS legend leaves out (1)"), "{:?}", report.notes);
    let tree = r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Roads" checked="Qt::Checked"/></layer-tree-group>"#;
    let mut report = Report::default();
    read(&project(true, &legend("", &(styles(12.0, "0,0,0,255") + tree))), &mut report);
    assert!(layout_notes(&report).is_empty(), "{:?}", report.notes);
}

/// A legend naming no map shows the first frame on its page; one on a page without a map is left
/// out, said as only that.
#[test]
fn a_legend_naming_no_map_shows_the_pages_first_frame() {
    let item = legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")).replace(r#"map_uuid="{m}""#, r#"map_uuid="""#);
    let mut report = Report::default();
    let p = read(&project(false, &item), &mut report);
    let (e, frame) = legend_of(&p).unwrap();
    assert!(matches!(e.kind, ElementKind::Legend { frame: f, .. } if f == frame));
    assert!(layout_notes(&report).is_empty(), "{:?}", report.notes);
    // A page without a map (its item one of another kind).
    let no_map = project(false, &item).replace(r#"type="65639""#, r#"type="99999""#);
    let mut report = Report::default();
    let p = read(&no_map, &mut report);
    assert!(legend_of(&p).is_none());
    assert!(said(&report, "scale bars, north arrows and legends whose map isn't on their page, or is left out (1)"), "{:?}", report.notes);
}

/// A legend QGIS hasn't sized yet (it sizes one to its content as it draws it) is given room for a
/// row a layer, said.
#[test]
fn an_unsized_legend_is_given_room() {
    let item = legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")).replace(r#"size="40,50,mm""#, r#"size="0,0,mm""#);
    let mut report = Report::default();
    let p = read(&project(false, &item), &mut report);
    let (e, _) = legend_of(&p).unwrap();
    assert!(e.w >= 50.0 && e.h > 10.0, "{e:?}");
    assert_eq!(
        layout_notes(&report),
        ["its print layouts' legends sized to their content that QGIS hasn't sized yet, given room for a row a layer (1)"]
    );
}

/// A legend's columns past RustGIS's, its text styles and spacing of its own, are said.
#[test]
fn a_legends_settings_past_rustgis_are_said() {
    let item = legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255").replace(r#"fontSize="16""#, r#"fontSize="22""#))
        .replace(r#"columnCount="1""#, r#"columnCount="9""#)
        .replace(r#"wrapChar="""#, r#"wrapChar="|""#);
    let mut report = Report::default();
    let p = read(&project(false, &item), &mut report);
    assert!(matches!(legend_of(&p).unwrap().0.kind, ElementKind::Legend { columns, .. } if columns == MAX_LEGEND_COLUMNS));
    for part in [
        "legends' columns brought within RustGIS's (1 to 6) (1)",
        "legends' title, group and layer texts in sizes, faces or fonts of their own, in RustGIS's proportion to their rows (1)",
        "legends' spacing, alignment, wrapping, symbol size limits, even columns or atlas filter, as RustGIS draws a legend (1)",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
}

/// A legend's `<all other values>` row is shown only where a layer drawn by categories has one;
/// where some have it and others don't, it is shown for all, said.
#[test]
fn a_legends_other_values_row_follows_qgis() {
    let categorized = |id: &str, name: &str, values: &[&str]| {
        let cats: String = values.iter().map(|v| format!(r#"<category value="{v}" label="{v}" symbol="0" render="true"/>"#)).collect();
        format!(
            r#"<maplayer type="vector" geometry="Point"><id>{id}</id><layername>{name}</layername><datasource>Point?crs=EPSG:2056&amp;field=kind:string</datasource><provider>memory</provider><renderer-v2 type="categorizedSymbol" attr="kind"><categories>{cats}</categories>{SYMBOLS}</renderer-v2></maplayer>"#
        )
    };
    let with_layers = |layers: &str| {
        project(false, &legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")))
            .replace("<projectlayers>", &format!("<projectlayers>{layers}"))
    };
    let other = |p: &Project| match legend_of(p).unwrap().0.kind {
        ElementKind::Legend { hide_other, .. } => !hide_other,
        _ => false,
    };
    let mut report = Report::default();
    assert!(!other(&read(&with_layers(&categorized("c1", "Kinds", &["a", "b"])), &mut report)));
    assert!(!said(&report, "all other values"), "{:?}", report.notes);
    let mut report = Report::default();
    assert!(other(&read(&with_layers(&categorized("c1", "Kinds", &["a", ""])), &mut report)));
    assert!(!said(&report, "all other values"), "{:?}", report.notes);
    let both = categorized("c1", "Kinds", &["a", ""]) + &categorized("c2", "Sorts", &["x", "y"]);
    let mut report = Report::default();
    assert!(other(&read(&with_layers(&both), &mut report)));
    assert!(said(&report, "some with one for all other values and some without, showing that row for all (1)"), "{:?}", report.notes);
}

/// The corpus's legends, as QGIS 4.4 wrote them: each shows the map's frame; the project's layers
/// with every class, its own list (a layer renamed, another left out, two columns), and what the
/// map draws.
#[test]
fn the_corpus_legends_come_in() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("layout-legends.qgs")).unwrap();
    let mut report = Report::default();
    let p = super::read_project(&text, &root.to_string_lossy(), &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    let l = &p.layouts[0].layout;
    let frame = l.first_frame().unwrap();
    let legend = |title: &str| {
        l.elements.iter().find_map(|e| match &e.kind {
            ElementKind::Legend { title: t, frame: f, all_classes, layer_order, exclude, labels, columns, hide_other, .. }
                if t == title =>
            {
                assert_eq!(*f, frame);
                assert!(*hide_other, "{title}: no layer has a category for all other values");
                Some((*all_classes, layer_order.clone(), exclude.clone(), labels.clone(), *columns))
            }
            _ => None,
        })
    };
    let (all, order, exclude, _, columns) = legend("All layers").unwrap();
    assert!(all && order.is_empty() && exclude.is_empty() && columns == 1);
    let (all, order, exclude, labels, columns) = legend("Own list").unwrap();
    assert!(all);
    assert_eq!(order, ["points", "lines"]);
    assert_eq!(exclude, ["polygons"]);
    assert_eq!(labels.get("lines").map(String::as_str), Some("Paths"));
    assert_eq!(columns, 2);
    let (all, ..) = legend("On the map").unwrap();
    assert!(!all);
    // Only its two columns, kept whole in QGIS, evened here.
    assert_eq!(
        layout_notes(&report),
        ["its print layouts' legends in several columns keeping each layer whole, their columns evened, a layer split between them (1)"]
    );
}

/// A categorized layer inside a cluster, and a rule-based layer, draw all other values where QGIS
/// has a category for them or an ELSE rule: the row shown then, and hidden otherwise.
#[test]
fn other_values_follow_rules_and_wrapped_renderers() {
    let rules = |id: &str, name: &str, with_else: bool| {
        let else_rule = if with_else { r#"<rule key="2" filter="ELSE" label="Rest" symbol="1"/>"# } else { "" };
        format!(
            r#"<maplayer type="vector" geometry="Point"><id>{id}</id><layername>{name}</layername><datasource>Point?crs=EPSG:2056&amp;field=kind:string</datasource><provider>memory</provider><renderer-v2 type="RuleRenderer"><rules key="r"><rule key="1" filter="&quot;kind&quot; = 'a'" symbol="0"/>{else_rule}</rules>{SYMBOLS}</renderer-v2></maplayer>"#
        )
    };
    let wrapped = format!(
        r#"<maplayer type="vector" geometry="Point"><id>w1</id><layername>Clustered</layername><datasource>Point?crs=EPSG:2056&amp;field=kind:string</datasource><provider>memory</provider><renderer-v2 type="pointCluster"><renderer-v2 type="categorizedSymbol" attr="kind"><categories><category value="a" label="a" symbol="0" render="true"/><category value="" label="rest" symbol="1" render="true"/></categories>{SYMBOLS}</renderer-v2></renderer-v2></maplayer>"#
    );
    let with_layers = |layers: &str| {
        project(false, &legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")))
            .replace("<projectlayers>", &format!("<projectlayers>{layers}"))
    };
    let shows_other = |text: &str, report: &mut Report| match legend_of(&read(text, report)).unwrap().0.kind {
        ElementKind::Legend { hide_other, .. } => !hide_other,
        _ => false,
    };
    let mut report = Report::default();
    assert!(shows_other(&with_layers(&rules("r1", "Ruled", true)), &mut report));
    assert!(!said(&report, "all other values"), "{:?}", report.notes);
    assert!(!shows_other(&with_layers(&rules("r1", "Ruled", false)), &mut Report::default()));
    assert!(shows_other(&with_layers(&wrapped), &mut Report::default()));
    let mut report = Report::default();
    assert!(shows_other(&with_layers(&(rules("r1", "Ruled", false) + &wrapped)), &mut report));
    assert!(said(&report, "showing that row for all (1)"), "{:?}", report.notes);
}

/// A legend filtered by its map lists none of the layers the map hides, as RustGIS's: nothing
/// said; one of a map on another page shows its page's first map and lists every class, said.
#[test]
fn filtered_and_far_legends() {
    let mut report = Report::default();
    read(&project(true, &legend(r#"syncMode="AllProjectLayers" legendFilterByMap="1""#, &styles(12.0, "0,0,0,255"))), &mut report);
    assert!(layout_notes(&report).is_empty(), "{:?}", report.notes);
    let far = legend(r#"syncMode="AllProjectLayers" legendFilterByMap="1""#, &styles(12.0, "0,0,0,255"))
        .replace(r#"map_uuid="{m}""#, r#"map_uuid="{elsewhere}""#);
    let mut report = Report::default();
    let p = read(&project(false, &far), &mut report);
    let (e, frame) = legend_of(&p).unwrap();
    assert!(matches!(e.kind, ElementKind::Legend { frame: f, all_classes: true, .. } if f == frame));
    assert_eq!(
        layout_notes(&report),
        ["its print layouts' legends of a map not on their page (or not read), showing their page's first map (1)"]
    );
}

/// A legend's own rows for a layer (classes left out or reordered), and one of two layers of a
/// name, are said; a plain entry isn't.
#[test]
fn own_rows_and_shared_names_are_said() {
    let entry = |id: &str, extra: &str| {
        format!(
            r#"<layer-tree-layer id="{id}" name="x" checked="Qt::Checked" legend_exp="" patch_size="-1,-1" legend_split_behavior="0">{extra}</layer-tree-layer>"#
        )
    };
    let ordered =
        r#"<customproperties><Option type="Map"><Option name="legend/node-order" type="QString" value="1,0"/></Option></customproperties>"#;
    let one = |tree: &str, text: String| {
        let mut report = Report::default();
        read(&text.replace("TREE", tree), &mut report);
        layout_notes(&report).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let base = || project(false, &legend("", &(styles(12.0, "0,0,0,255") + "<layer-tree-group>TREE</layer-tree-group>")));
    assert!(!one(&entry("roads_1", ""), base()).iter().any(|n| n.contains("rows of its own")));
    assert!(one(&entry("roads_1", ordered), base()).iter().any(|n| n.contains("rows of its own")));
    // Two layers named Roads: one listed, the other not.
    let twins = base().replace(r#"<layername>Parks</layername>"#, r#"<layername>roads</layername>"#);
    let notes = one(&entry("roads_1", ""), twins);
    assert!(notes.iter().any(|n| n.contains("listing one of two layers of a name")), "{notes:?}");
}

/// A legend's text size, symbol size and title past RustGIS's are brought within it, said.
#[test]
fn a_legends_sizes_past_rustgis_are_said() {
    let long = "T".repeat(300);
    let item = legend(r#"syncMode="AllProjectLayers" symbolWidth="200""#, &styles(150.0, "0,0,0,255"))
        .replace(r#"symbolWidth="7" "#, "")
        .replace(r#"title="Key""#, &format!(r#"title="{long}""#));
    let mut report = Report::default();
    let p = read(&project(false, &item), &mut report);
    let ElementKind::Legend { text_size, title, .. } = &legend_of(&p).unwrap().0.kind else { panic!("not a legend") };
    assert!((text_size - 100.0).abs() < 1e-9);
    assert_eq!(title.chars().count(), crate::layout::MAX_LEGEND_LABEL_CHARS);
    for part in [
        "legends' text sizes outside 4 to 100 pt, drawn at the nearest (1)",
        "legends' symbol sizes brought within RustGIS's (1)",
        "legends' titles and layer labels longer than 200 characters, cut there (1)",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
}

/// An ELSE rule under a rule with a filter is a class of the import, not all other values: no
/// `<all other values>` row.
#[test]
fn a_nested_else_rule_is_no_other_values_row() {
    let nested = format!(
        r#"<maplayer type="vector" geometry="Point"><id>n1</id><layername>Nested</layername><datasource>Point?crs=EPSG:2056&amp;field=kind:string</datasource><provider>memory</provider><renderer-v2 type="RuleRenderer"><rules key="r"><rule key="1" filter="&quot;kind&quot; = 'a'"><rule key="2" filter="&quot;x&quot; = 1" symbol="0"/><rule key="3" filter="ELSE" symbol="1"/></rule></rules>{SYMBOLS}</renderer-v2></maplayer>"#
    );
    let text = project(false, &legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")))
        .replace("<projectlayers>", &format!("<projectlayers>{nested}"));
    let p = read(&text, &mut Report::default());
    assert!(matches!(legend_of(&p).unwrap().0.kind, ElementKind::Legend { hide_other: true, .. }));
}

/// Each of a layer's own legend settings is said; a legend listing the map's visible layers says
/// nothing of a hidden one; one in several columns of single rows says no split; a filtered
/// legend naming no map lists every class.
#[test]
fn own_settings_visible_layers_columns_and_no_map() {
    let notes = |text: String| {
        let mut report = Report::default();
        read(&text, &mut report);
        layout_notes(&report).into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    for attr in [r#"legend_exp="upper(@layer_name)""#, r#"patch_size="10,5""#, r#"legend_split_behavior="1""#] {
        let tree = format!(r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Roads" {attr}/></layer-tree-group>"#);
        let n = notes(project(false, &legend("", &(styles(12.0, "0,0,0,255") + &tree))));
        assert!(n.iter().any(|t| t.contains("rows of its own")), "{attr}: {n:?}");
    }
    let visible = notes(project(true, &legend(r#"syncMode="VisibleLayers""#, &styles(12.0, "0,0,0,255"))));
    assert!(visible.is_empty(), "{visible:?}");
    let columns = legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")).replace(r#"columnCount="1""#, r#"columnCount="2""#);
    let n = notes(project(false, &columns));
    assert!(!n.iter().any(|t| t.contains("several columns")), "{n:?}");
    let no_map = legend(r#"syncMode="AllProjectLayers" legendFilterByMap="1""#, &styles(12.0, "0,0,0,255"))
        .replace(r#"map_uuid="{m}""#, r#"map_uuid="""#);
    let p = read(&project(false, &no_map), &mut Report::default());
    assert!(matches!(legend_of(&p).unwrap().0.kind, ElementKind::Legend { all_classes: true, .. }));
}

/// A legend's own list naming one of two layers of a name leaves neither out (RustGIS names
/// them as one), said; the main annotation layer, which a QGIS legend never lists, is left out.
#[test]
fn shared_names_and_the_annotation_layer() {
    let tree = r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Roads"/></layer-tree-group>"#;
    let text = project(false, &legend("", &(styles(12.0, "0,0,0,255") + tree)))
        .replace("<layername>Parks</layername>", "<layername>ROADS</layername>")
        .replace("</projectlayers>", r#"</projectlayers><main-annotation-layer><items><item type="pointtext" text="note" x="2697050" y="1261850" enabled="1"><pointTextFormat><text-style fontSize="10" fontSizeUnit="Point" textColor="0,0,0,255"/></pointTextFormat></item></items></main-annotation-layer>"#);
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let ElementKind::Legend { exclude, .. } = &legend_of(&p).unwrap().0.kind else { panic!("not a legend") };
    assert!(!exclude.iter().any(|e| e.eq_ignore_ascii_case("roads")), "{exclude:?}");
    assert!(exclude.iter().any(|e| e == "Places"), "{exclude:?}");
    assert!(p.main_annotations.is_some());
    assert!(exclude.iter().any(|e| e == "Annotations"), "{exclude:?}");
    assert!(said(&report, "legends listing one of two layers of a name, which RustGIS's legend lists both of (1)"), "{:?}", report.notes);
}

/// A legend's own list past the entries the layer tree reader takes is cut there, said.
#[test]
fn a_legends_list_past_the_readers_is_said() {
    let entries: String = (0..4001).map(|_| r#"<layer-tree-group name="g"/>"#).collect();
    let tree = format!("<layer-tree-group>{entries}</layer-tree-group>");
    let mut report = Report::default();
    read(&project(false, &legend("", &(styles(12.0, "0,0,0,255") + &tree))), &mut report);
    assert!(
        said(&report, "legends' lists of layers past the 1000 a legend keeps, or past the entries an import reads, cut there (1)"),
        "{:?}",
        report.notes
    );
}

/// A category for all other values with a transparent or switched-off symbol still has its row
/// in QGIS's legend: shown.
#[test]
fn a_transparent_or_switched_off_catch_all_keeps_its_row() {
    for category in
        [r#"<category value="" label="rest" symbol="9" render="true"/>"#, r#"<category value="" label="rest" symbol="0" render="false"/>"#]
    {
        let symbols = SYMBOLS.replace("</symbols>", r#"<symbol name="9" type="marker" alpha="0"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" type="QString" value="0,0,0,0"/></Option></layer></symbol></symbols>"#);
        let ml = format!(
            r#"<maplayer type="vector" geometry="Point"><id>c1</id><layername>Kinds</layername><datasource>Point?crs=EPSG:2056&amp;field=kind:string</datasource><provider>memory</provider><renderer-v2 type="categorizedSymbol" attr="kind"><categories><category value="a" label="a" symbol="0" render="true"/>{category}</categories>{symbols}</renderer-v2></maplayer>"#
        );
        let text = project(false, &legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")))
            .replace("<projectlayers>", &format!("<projectlayers>{ml}"));
        let p = read(&text, &mut Report::default());
        assert!(matches!(legend_of(&p).unwrap().0.kind, ElementKind::Legend { hide_other: false, .. }), "{category}");
    }
}

/// Two listed layers of one name can't both keep their own names in a RustGIS legend: the first
/// kept, said.
#[test]
fn two_labels_for_one_name_keep_the_first() {
    let tree =
        r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Main"/><layer-tree-layer id="parks_1" name="Other"/></layer-tree-group>"#;
    let text = project(false, &legend("", &(styles(12.0, "0,0,0,255") + tree)))
        .replace("<layername>Parks</layername>", "<layername>Roads</layername>");
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let ElementKind::Legend { labels, .. } = &legend_of(&p).unwrap().0.kind else { panic!("not a legend") };
    assert_eq!(labels.get("Roads").map(String::as_str), Some("Main"));
    assert!(
        said(&report, "legends' own names for a layer sharing its name with another they name, the first kept (1)"),
        "{:?}",
        report.notes
    );
}

/// A legend naming no map on a page whose map has no id shows that map.
#[test]
fn a_mapless_legend_finds_a_map_without_an_id() {
    let item = legend(r#"syncMode="AllProjectLayers""#, &styles(12.0, "0,0,0,255")).replace(r#"map_uuid="{m}""#, r#"map_uuid="""#);
    let text = project(false, &item).replace(r#"uuid="{m}""#, "");
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let (e, frame) = legend_of(&p).unwrap();
    assert!(matches!(e.kind, ElementKind::Legend { frame: f, .. } if f == frame));
}

/// A legend whose map a full layout leaves out shows its page's first map, every class listed,
/// said.
#[test]
fn a_legend_whose_map_is_left_out_shows_the_first() {
    let mut items = String::new();
    for i in 0..498 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    let named = legend(r#"syncMode="AllProjectLayers" legendFilterByMap="1" zValue="3""#, &styles(12.0, "0,0,0,255"))
        .replace(r#"map_uuid="{m}""#, r#"map_uuid="{b}""#);
    items.push_str(&named);
    items.push_str(r#"<LayoutItem type="65639" uuid="{b}" zValue="4" position="170,100,mm" size="50,50,mm"><Extent xmin="0" ymin="0" xmax="1" ymax="1"/></LayoutItem>"#);
    let mut report = Report::default();
    let p = read(&project(false, &items), &mut report);
    let (e, frame) = legend_of(&p).unwrap();
    assert!(matches!(e.kind, ElementKind::Legend { frame: f, all_classes: true, .. } if f == frame));
    assert!(said(&report, "legends of a map not on their page (or not read), showing their page's first map (1)"), "{:?}", report.notes);
    assert!(said(&report, "elements past the 500 a layout keeps (1)"), "{:?}", report.notes);
}

/// The layer names all of an import's legends keep are bounded: legends past it are left out,
/// said as only that.
#[test]
fn legends_past_the_names_an_import_keeps_are_left_out() {
    let layers: String = (0..300).map(|i| format!(r#"<maplayer type="vector" geometry="Point"><id>l{i}</id><layername>L{i}</layername><datasource>Point?crs=EPSG:2056</datasource><provider>memory</provider></maplayer>"#)).collect();
    let tree = r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Roads"/></layer-tree-group>"#;
    let one = legend("", &(styles(12.0, "0,0,0,255") + tree));
    let items = one.repeat(400);
    let text = project(false, &items).replace("<projectlayers>", &format!("<projectlayers>{layers}"));
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let kept = p.layouts[0].layout.elements.iter().filter(|e| matches!(e.kind, ElementKind::Legend { .. })).count();
    // Each keeps 303 names (302 left out, 1 in order).
    assert_eq!(kept, super::layout::legend_names_limit() / 303);
    assert!(said(&report, &format!("legends past the 100000 layer names an import's legends keep ({})", 400 - kept)), "{:?}", report.notes);
}

/// A layer of a name shown under that name, then another of it with its own: the first's text is
/// what RustGIS shows for both, the second's said.
#[test]
fn a_plain_name_first_keeps_its_text() {
    let tree =
        r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Roads"/><layer-tree-layer id="parks_1" name="Main"/></layer-tree-group>"#;
    let text = project(false, &legend("", &(styles(12.0, "0,0,0,255") + tree)))
        .replace("<layername>Parks</layername>", "<layername>Roads</layername>");
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let ElementKind::Legend { labels, .. } = &legend_of(&p).unwrap().0.kind else { panic!("not a legend") };
    assert!(labels.is_empty(), "{labels:?}");
    assert!(said(&report, "the first kept (1)"), "{:?}", report.notes);
}

/// A legend listing two layers of one name, both under that name, orders it once: nothing cut by
/// the layout, nothing said.
#[test]
fn two_layers_of_one_name_are_ordered_once() {
    let tree = r#"<layer-tree-group><layer-tree-layer id="roads_1" name="Roads"/><layer-tree-layer id="parks_1" name="Roads"/></layer-tree-group>"#;
    let text = project(false, &legend("", &(styles(12.0, "0,0,0,255") + tree)))
        .replace("<layername>Parks</layername>", "<layername>Roads</layername>");
    let mut report = Report::default();
    let mut p = read(&text, &mut report);
    let ElementKind::Legend { layer_order, .. } = &legend_of(&p).unwrap().0.kind else { panic!("not a legend") };
    assert_eq!(layer_order, &["Roads"]);
    // Both shown under their name, as QGIS shows them: nothing to say.
    assert!(layout_notes(&report).is_empty(), "{:?}", report.notes);
    // The layout keeps it as it is: nothing to cut.
    let repairs = p.layouts[0].layout.clamp();
    assert_eq!(repairs.elements_cut, 0);
}

/// A layer the map hides decides nothing of what a legend shows: its category for all other
/// values doesn't show the row for the layers shown.
#[test]
fn a_hidden_layers_catch_all_shows_no_row() {
    let ml = |id: &str, name: &str, cats: &str| {
        format!(
            r#"<maplayer type="vector" geometry="Point"><id>{id}</id><layername>{name}</layername><datasource>Point?crs=EPSG:2056&amp;field=kind:string</datasource><provider>memory</provider><renderer-v2 type="categorizedSymbol" attr="kind"><categories>{cats}</categories>{SYMBOLS}</renderer-v2></maplayer>"#
        )
    };
    let shown = ml("c1", "Kinds", r#"<category value="a" label="a" symbol="0" render="true"/>"#);
    let hidden = ml(
        "c2",
        "Hidden",
        r#"<category value="a" label="a" symbol="0" render="true"/><category value="" label="rest" symbol="1" render="true"/>"#,
    );
    let text = project(false, &legend(r#"syncMode="AllProjectLayers" legendFilterByMap="1""#, &styles(12.0, "0,0,0,255")))
        .replace("<projectlayers>", &format!("<projectlayers>{shown}{hidden}"))
        .replace(
            "</layer-tree-group>",
            r#"<layer-tree-layer id="c1" checked="Qt::Checked"/><layer-tree-layer id="c2" checked="Qt::Unchecked"/></layer-tree-group>"#,
        );
    let mut report = Report::default();
    let p = read(&text, &mut report);
    assert!(matches!(legend_of(&p).unwrap().0.kind, ElementKind::Legend { hide_other: true, .. }));
    assert!(!said(&report, "all other values"), "{:?}", report.notes);
}

/// A turned legend comes in turned, in the box QGIS saves for it, with nothing said.
#[test]
fn a_turned_legend_keeps_its_turn() {
    let turned = legend(r#"syncMode="AllProjectLayers" itemRotation="90""#, &styles(12.0, "0,0,0,255"));
    let mut report = Report::default();
    let p = read(&project(false, &turned), &mut report);
    let (e, _) = legend_of(&p).unwrap();
    assert!((e.rotation() - 90.0).abs() < 1e-9, "{}", e.rotation());
    assert!(layout_notes(&report).is_empty(), "{:?}", report.notes);
}

/// One QGIS hasn't sized yet is given room, and turned keeps its top left corner where QGIS
/// saves it.
#[test]
fn a_turned_legend_without_a_size_keeps_its_corner() {
    let turned = legend(r#"syncMode="AllProjectLayers" itemRotation="90""#, &styles(12.0, "0,0,0,255"))
        .replace(r#"size="40,50,mm""#, r#"size="0,0,mm""#);
    let p = read(&project(false, &turned), &mut Report::default());
    let (e, _) = legend_of(&p).unwrap();
    assert!((e.rotation() - 90.0).abs() < 1e-9 && e.w >= 50.0 && e.h > 1.0, "{} {} {}", e.rotation(), e.w, e.h);
    // Turned 90, its top left corner is its bounds' top right.
    let (x, y, w, _) = e.bounds();
    assert!((x + w - 170.0).abs() < 1e-6 && (y - 10.0).abs() < 1e-6, "{} {y}", x + w);
    // One saved wider than an element can be is cut to 5 m, its corner kept.
    let wide = turned.replace(r#"size="0,0,mm""#, r#"size="6000,0,mm""#);
    let mut report = Report::default();
    let p = read(&project(false, &wide), &mut report);
    let (e, _) = legend_of(&p).unwrap();
    assert!((e.w - 5000.0).abs() < 1e-9, "{}", e.w);
    assert!(said(&report, "items larger than 5 m a side, cut to it (1)"), "{:?}", report.notes);
    let (x, y, w, _) = e.bounds();
    assert!((x + w - 170.0).abs() < 1e-6 && (y - 10.0).abs() < 1e-6, "{} {y}", x + w);
}
