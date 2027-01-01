//! A small QGIS project and style, written by hand in the shapes QGIS writes them.

use super::*;
use crate::layout::TextAlign;
use crate::symbology::{Glyph, LabelPlacement, LineCap, LineMark, Marker, Placements};

/// [`super::read_project`] given no image file (the tests of raster image markers give theirs).
fn read_project(text: &str, dir: &str, report: &mut Report) -> Result<Project, String> {
    super::read_project(text, dir, &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report)
}

/// [`super::read_style`] given no image file and no folder.
fn read_style(text: &str, layer: &str, report: &mut Report) -> Result<Style, String> {
    super::read_style(text, layer, "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report)
}

const PROJECT: &str = r#"<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>
<qgis projectname="Towns" version="3.42.0-Münster">
  <title>Towns</title>
  <projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
  <layer-tree-group>
    <layer-tree-layer id="towns_1" checked="Qt::Checked" name="Towns"/>
    <layer-tree-group name="Base" checked="Qt::Unchecked">
      <layer-tree-layer id="roads_1" checked="Qt::Checked" name="Roads"/>
    </layer-tree-group>
    <layer-tree-layer id="land_1" checked="Qt::Checked" name="Land"/>
  </layer-tree-group>
  <mapcanvas name="theMapCanvas">
    <extent><xmin>2690000</xmin><ymin>1250000</ymin><xmax>2700000</xmax><ymax>1260000</ymax></extent>
  </mapcanvas>
  <projectlayers>
    <maplayer type="vector" hasScaleBasedVisibilityFlag="1" minScale="100000" maxScale="1000" labelsEnabled="1">
      <id>land_1</id>
      <datasource>./data/base.gpkg|layername=land|subset="kind" &lt;&gt; 'sea'</datasource>
      <layername>Land</layername>
      <srs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></srs>
      <provider encoding="UTF-8">ogr</provider>
      <renderer-v2 type="graduatedSymbol" attr="pop" referencescale="25000">
        <ranges>
          <range lower="0" upper="100" symbol="0" label="few" render="true"/>
          <range lower="100" upper="1000" symbol="1" label="many" render="true"/>
        </ranges>
        <symbols>
          <symbol type="fill" name="0" alpha="1"><layer class="SimpleFill" enabled="1" pass="0">
            <Option type="Map"><Option name="color" type="QString" value="200,220,180,255,rgb:0.78,0.86,0.7,1"/><Option name="style" type="QString" value="solid"/>
            <Option name="outline_color" type="QString" value="0,0,0,255"/><Option name="outline_width" type="QString" value="0.5"/><Option name="outline_width_unit" type="QString" value="MM"/></Option>
          </layer></symbol>
          <symbol type="fill" name="1" alpha="0.5"><layer class="LinePatternFill" enabled="1">
            <Option type="Map"><Option name="distance" value="2"/></Option>
            <symbol type="line" name="@1@0" alpha="1"><layer class="SimpleLine" enabled="1"><prop k="line_color" v="0,0,255,255"/><prop k="line_width" v="0.2"/></layer></symbol>
          </layer></symbol>
        </symbols>
      </renderer-v2>
      <layerOpacity>0.75</layerOpacity>
      <blendMode>6</blendMode>
      <labeling type="simple">
        <settings><text-style fieldName="name" fontSize="12" fontSizeUnit="Point" textColor="20,40,60,255" namedStyle="Bold Italic" fontFamily="Liberation Sans Narrow">
          <text-buffer bufferDraw="1"/></text-style><placement placement="1" quadOffset="2"/></settings>
      </labeling>
    </maplayer>
    <maplayer type="vector" labelsEnabled="1">
      <id>roads_1</id>
      <datasource>/abs/roads.shp</datasource>
      <layername>Roads</layername>
      <provider>ogr</provider>
      <renderer-v2 type="categorizedSymbol" attr="&quot;class&quot;" symbollevels="1">
        <categories>
          <category value="motorway" symbol="0" label="Motorway" render="true"/>
          <category value="track" symbol="1" label="track" render="false"/>
          <category value="" symbol="2" label="other" render="true"/>
        </categories>
        <symbols>
          <symbol type="line" name="0" alpha="1">
            <layer class="SimpleLine" enabled="1" pass="0"><prop k="line_color" v="90,40,20,255"/><prop k="line_width" v="1.2"/><prop k="capstyle" v="flat"/></layer>
            <layer class="SimpleLine" enabled="1" pass="3"><prop k="line_color" v="240,140,40,255"/><prop k="line_width" v="0.8"/><prop k="use_custom_dash" v="1"/></layer>
          </symbol>
          <symbol type="line" name="1" alpha="1"><layer class="SimpleLine" enabled="1"><prop k="line_color" v="0,0,0,255"/></layer></symbol>
          <symbol type="line" name="2" alpha="1"><layer class="MarkerLine" enabled="1"/></symbol>
        </symbols>
      </renderer-v2>
      <labeling type="rule-based">
        <rules key="root">
          <rule key="a" filter="&quot;class&quot; = 'motorway'" description="Motorways">
            <settings><text-style fieldName="ref" fontSize="9"/><placement placement="3"/></settings>
          </rule>
          <rule key="p" filter="&quot;lanes&quot; &gt; 1">
            <rule key="b" filter="ELSE" description="Rest" scalemaxdenom="50000">
              <settings><text-style fieldName="name" fontSize="7"/><placement placement="2"/></settings>
            </rule>
            <rule key="c" filter="&quot;kind&quot; = 'x'"><settings><text-style fieldName="name" fontSize="7"/></settings></rule>
            <rule key="off" filter="upper(&quot;kind&quot;) = 'X'" description="Switched off" active="0"><settings><text-style fieldName="name"/></settings></rule>
          </rule>
          <rule key="d" filter="length(&quot;name&quot;) &gt; 3"><settings><text-style fieldName="name"/></settings></rule>
        </rules>
      </labeling>
    </maplayer>
    <maplayer type="vector">
      <id>towns_1</id>
      <datasource>type=xyz&amp;url=https://tile.example.org/%7Bz%7D/%7Bx%7D/%7By%7D.png&amp;zmax=19</datasource>
      <layername>Towns</layername>
      <provider>wms</provider>
      <renderer-v2 type="RuleRenderer">
        <rules key="r">
          <rule key="1" filter="&quot;rank&quot; IN (1, 2)" symbol="0"/>
          <rule key="2" filter="ELSE" symbol="1"/>
        </rules>
        <symbols>
          <symbol type="marker" name="0" alpha="1"><layer class="SimpleMarker" enabled="1"><prop k="name" v="star"/><prop k="color" v="200,0,0,255"/><prop k="size" v="4"/></layer></symbol>
          <symbol type="marker" name="1" alpha="1"><layer class="FontMarker" enabled="1"><prop k="color" v="0,0,0,255"/><prop k="chr" v="A"/></layer></symbol>
        </symbols>
      </renderer-v2>
    </maplayer>
  </projectlayers>
</qgis>"#;

#[test]
fn a_project_reads_into_layers_in_tree_order_with_their_styles() {
    let mut report = Report::default();
    let p = read_project(PROJECT, "/maps", &mut report).unwrap();
    assert_eq!(p.title, "Towns");
    assert_eq!(p.crs.as_deref(), Some("EPSG:2056"));
    assert_eq!(p.extent, Some([2_690_000.0, 1_250_000.0, 2_700_000.0, 1_260_000.0]));
    let names: Vec<&str> = p.layers.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(names, ["Towns", "Roads", "Land"], "top first");
    let visible: Vec<bool> = p.layers.iter().map(|l| l.visible).collect();
    assert_eq!(visible, [true, false, true], "Roads is in an unchecked group");
    // A heat map radius in map units is in the project's units, as QGIS draws it.
    assert!(p.layers.iter().all(|l| l.style.heat_units.as_deref() == Some("EPSG:2056")));

    // Land: a GeoPackage table, filtered; graduated; opacity, blending, scales, reference scale.
    let land = &p.layers[2];
    assert_eq!(
        land.source,
        Source::File {
            path: "/maps/data/base.gpkg".into(),
            layer: Some("land".into()),
            subset: Some("\"kind\" <> 'sea'".into()),
            ignored: Vec::new()
        }
    );
    assert_eq!(land.definition_query.as_deref(), Some("\"kind\" <> 'sea'"));
    assert_eq!(land.crs.as_deref(), Some("EPSG:2056"));
    let s = &land.style;
    assert_eq!((s.transparency, s.blend), (Some(25.0), Some(Blend::Multiply)));
    let (min, max) = (s.min_scale.flatten().unwrap(), s.max_scale.flatten().unwrap());
    assert!((min - 100_000.0 * QGIS_SCALE).abs() < 1e-6 && (max - 1000.0 * QGIS_SCALE).abs() < 1e-6);
    assert!((s.reference_scale.unwrap() - 25_000.0 * QGIS_SCALE).abs() < 1e-6);
    let Some(Renderer::Graduated { field, breaks, symbols, min, class_labels, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!((field.as_str(), breaks.as_slice(), *min), ("pop", &[100.0, 1000.0][..], 0.0));
    assert_eq!(symbols[0].fill, Rgba::rgb(200, 220, 180));
    assert!((symbols[0].stroke_width - 0.5 * 96.0 / 25.4).abs() < 1e-4, "0.5 mm in points");
    // The pattern fill: a tint of its line colour, at the symbol's alpha too.
    assert_eq!((symbols[1].fill.b(), symbols[1].fill.a()), (255, 45));
    assert_eq!(class_labels.get(&1).map(String::as_str), Some("many"));
    let labels = s.labels.as_ref().unwrap();
    let d = &labels.default;
    assert!(labels.enabled && labels.classes.is_empty());
    assert_eq!((d.field.as_str(), d.size, d.bold, d.italic, d.halo), ("name", 12.0, true, true, true));
    assert_eq!((d.color, d.placement), (Rgba::rgb(20, 40, 60), LabelPlacement::AboveRight));
    assert_eq!(d.font.as_deref(), Some("Liberation Sans Narrow"), "QGIS's font family");

    // Roads: categories with stacked strokes in levels, a hidden one and the rest.
    let roads = &p.layers[1];
    assert_eq!(roads.source, Source::File { path: "/abs/roads.shp".into(), layer: None, subset: None, ignored: Vec::new() });
    let s = &roads.style;
    assert_eq!((s.stroke_levels, s.line_strokes.as_deref()), (Some(true), Some(&[][..])));
    let Some(Renderer::Unique { field, classes, class_strokes, class_labels, other, .. }) = &s.renderer else { panic!() };
    assert_eq!(field, "class");
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["motorway", "track"]);
    assert_eq!(classes[1].1.stroke.a(), 0, "not rendered: hidden");
    assert_eq!(other.stroke.a(), 0, "a marker line only: nothing RustGIS draws");
    let motorway = &class_strokes["motorway"];
    assert_eq!(motorway.len(), 2);
    assert_eq!((motorway[0].cap, motorway[0].level, motorway[1].level), (LineCap::Butt, Some(0), Some(3)));
    assert_eq!(class_labels.get("motorway").map(String::as_str), Some("Motorway"));
    // Labels: a class per rule; the else rule takes what its sibling doesn't, under its parent.
    let l = s.labels.as_ref().unwrap();
    assert!(!l.default.visible);
    let by = |n: &str| l.classes.iter().find(|c| c.name == n).unwrap();
    assert_eq!((by("Motorways").where_.as_deref(), by("Motorways").placement), (Some("\"class\" = 'motorway'"), LabelPlacement::Curved));
    let rest = by("Rest");
    assert_eq!(rest.where_.as_deref(), Some("(\"lanes\" > 1) AND (NOT coalesce(((\"kind\" = 'x')), FALSE))"));
    assert_eq!(rest.placement, LabelPlacement::Parallel);
    assert!((rest.min_scale.unwrap() - 50_000.0 * QGIS_SCALE).abs() < 1e-6);
    // A filter with a function is kept for the expression language (checked against the layer's
    // fields where the layer is added).
    assert_eq!(l.classes.len(), 4);
    assert_eq!(l.classes[3].where_.as_deref(), Some("length(\"name\") > 3"));

    // Towns: XYZ tiles as the source; rules on one field read as categories.
    let towns = &p.layers[0];
    assert_eq!(
        towns.source,
        Source::Xyz { url: "https://tile.example.org/{z}/{x}/{y}.png".into(), zmin: None, zmax: Some(19), vector: false, style: None }
    );
    let Some(Renderer::Unique { field, classes, other, .. }) = &towns.style.renderer else { panic!() };
    assert_eq!((field.as_str(), classes.len()), ("rank", 2));
    assert_eq!((classes[0].1.marker, classes[0].1.fill), (Marker::Star, Rgba::rgb(200, 0, 0)));
    // A font marker: its character (of no named family: the label font's).
    assert_eq!((other.marker, other.fill), (Marker::Char(Glyph::new('A', "")), Rgba::rgb(0, 0, 0)));

    // What didn't carry over is said, once for each thing.
    let said =
        |layer: &str, kind: NoteKind, part: &str| report.notes.iter().any(|n| n.layer == layer && n.kind == kind && n.text.contains(part));
    // Its second class's line pattern fill: hatch lines of its blue line, 2 mm apart, at QGIS's
    // 45°, half see-through as the symbol is; read, not noted.
    assert!(!said("Land", NoteKind::Approximated, "line pattern"));
    assert!(said("Land", NoteKind::Approximated, "letter case"));
    let Some(Renderer::Graduated { class_fills, .. }) = &land.style.renderer else { panic!() };
    let hatch = class_fills.get(&1).and_then(|f| f.first()).copied().unwrap();
    assert_eq!(hatch.color, Some(Rgba::new(0, 0, 255, 128)));
    let crate::fills::FillPattern::Hatch { angle, spacing, .. } = hatch.pattern else { panic!("{hatch:?}") };
    assert!(angle == 45.0 && (spacing - 2.0 * 96.0 / 25.4).abs() < 1e-3, "{hatch:?}");
    assert!(!class_fills.contains_key(&0), "a plain colour is the symbol's fill, as before");
    assert!(said("Land", NoteKind::Approximated, "above the last"), "values outside the ranges are noted");
    // A QGIS font family is the label class's font, drawn in it where it's installed.
    assert!(!said("Land", NoteKind::Approximated, "Liberation Sans Narrow"), "no longer approximated");
    assert!(said("Roads", NoteKind::Approximated, "dashed"));
    // A marker line without the symbol it places draws nothing, in QGIS too: nothing to say.
    assert!(!said("Roads", NoteKind::Skipped, "markers"));
    assert!(!said("Roads", NoteKind::Skipped, "length("));
    assert!(!report.notes.iter().any(|n| n.layer == "Towns" && n.text.contains("font markers")), "drawn as characters: {:?}", report.notes);
    // A switched-off label rule is never drawn, so its filter isn't noted.
    assert!(!report.notes.iter().any(|n| n.text.contains("Switched off")), "{:?}", report.notes);
}

#[test]
fn a_style_file_reads_in_either_settings_format() {
    // QGIS before 3.26 writes a symbol layer's settings as <prop k v>, after as <Option>.
    let qml = |settings: &str| {
        format!(
            r#"<!DOCTYPE qgis><qgis version="3.10"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1"><layer class="SimpleLine" enabled="1">{settings}</layer></symbol></symbols></renderer-v2></qgis>"#
        )
    };
    for settings in [
        r#"<prop k="line_color" v="10,20,30,255"/><prop k="line_width" v="2"/><prop k="line_width_unit" v="Pixel"/>"#,
        r#"<Option type="Map"><Option name="line_color" value="10,20,30,255"/><Option name="line_width" value="2"/><Option name="line_width_unit" value="Pixel"/></Option>"#,
    ] {
        let mut report = Report::default();
        let s = read_style(&qml(settings), "Rivers", &mut report).unwrap();
        let Some(Renderer::Single(sym)) = s.renderer else { panic!() };
        assert_eq!((sym.stroke, sym.stroke_width), (Rgba::rgb(10, 20, 30), 2.0));
        assert_eq!(s.line_strokes.as_deref(), Some(&[][..]), "one plain line: no stack");
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }
    // Applied to a layer: its parts only.
    let mut layer = crate::Layer::new(1, rustgis_data::Dataset::new("r", rustgis_data::GeometryType::Polyline, vec![]));
    layer.transparency = 40.0;
    let s = read_style(&qml(r#"<prop k="line_color" v="1,2,3,255"/>"#), "r", &mut Report::default()).unwrap();
    s.apply(&mut layer);
    assert_eq!((layer.transparency, matches!(layer.renderer, Renderer::Single(_))), (40.0, true));
}

#[test]
fn hostile_files_are_refused_or_bounded() {
    let mut r = Report::default();
    assert!(read_project("not xml", "", &mut r).is_err());
    assert!(read_project("<other/>", "", &mut r).is_err());
    assert!(read_style("<qgis><renderer-v2 type=\"x\"", "", &mut r).is_err());
    // An entity expansion bomb: no DTD is read.
    let bomb = r#"<!DOCTYPE qgis [<!ENTITY a "aaaaaaaaaa"><!ENTITY b "&a;&a;&a;&a;&a;&a;&a;&a;">]><qgis><title>&b;</title></qgis>"#;
    assert!(read_project(bomb, "", &mut r).is_err());
    // Rules nested past any sensible depth, and nonsense values: read without a crash.
    let deep = format!(
        r#"<qgis><renderer-v2 type="RuleRenderer" referencescale="-5"><rules>{}{}</rules><symbols/></renderer-v2><layerOpacity>NaN</layerOpacity></qgis>"#,
        "<rule filter=\"a = 1\">".repeat(200),
        "</rule>".repeat(200)
    );
    let s = read_style(&deep, "x", &mut r).unwrap();
    assert_eq!((s.reference_scale, s.transparency), (None, None));
    // The same note many times is kept once, counted.
    let mut r = Report::default();
    for _ in 0..10_000 {
        r.skipped("a", "the same");
    }
    assert_eq!((r.notes.len(), r.notes[0].count), (1, 10_000));
    // Many different notes stop at the cap; the ones kept still count their repeats, each in its
    // own place (layer, kind and text all tell notes apart).
    for i in 0..(MAX_NOTES + 500) {
        r.approximated("a", format!("note {i}"));
    }
    // Those past it are counted in a closing note of their kind, after the kept ones.
    assert_eq!(r.notes.len(), MAX_NOTES + 1);
    let last = r.notes.last().unwrap();
    assert_eq!((last.text.as_str(), last.kind, last.layer.as_str()), ("501 more note(s) not listed", NoteKind::Approximated, ""));
    r.approximated("a", "note 7");
    r.approximated("b", "note 7");
    r.skipped("a", "note 7");
    let at = r.notes.iter().position(|n| n.text == "note 7").unwrap();
    assert_eq!((r.notes[at].count, r.notes[at].kind), (2, NoteKind::Approximated));
    assert!(!r.notes.iter().any(|n| n.layer == "b"), "past the cap, a new note isn't kept");
    // "b"'s approximation joins the approximated closing note; the skipped one has its own.
    let closing = |kind| r.notes.iter().rev().take(2).find(|n| n.kind == kind).map(|n| (n.text.clone(), n.count));
    assert_eq!(closing(NoteKind::Approximated), Some(("502 more note(s) not listed".to_string(), 502)));
    assert_eq!(closing(NoteKind::Skipped), Some(("1 more note(s) not listed".to_string(), 1)));
    assert_eq!(r.notes.len(), MAX_NOTES + 2);
    // A note withdrawn below the cap moves the closing notes up; a later overflow still finds its
    // kind's one closing note.
    for i in 9..12 {
        r.forget("a", NoteKind::Approximated, &format!("note {i}"));
    }
    r.approximated("a", "fresh below the cap");
    r.approximated("a", "past the cap again");
    let closers = r.notes.iter().filter(|n| n.text.ends_with(" more note(s) not listed")).count();
    assert_eq!(closers, 2, "one closing note a kind");
    let approximated = r.notes.iter().find(|n| n.kind == NoteKind::Approximated && n.text.ends_with(" more note(s) not listed"));
    assert_eq!(approximated.map(|n| (n.text.as_str(), n.count)), Some(("503 more note(s) not listed", 503)));
    // A note withdrawn past the cap comes out of its closing note; with its last one, the closing
    // note goes (a coded one too).
    r.forget("a", NoteKind::Approximated, "past the cap again");
    let approximated = r.notes.iter().find(|n| n.kind == NoteKind::Approximated && n.text.ends_with(" more note(s) not listed"));
    assert_eq!(approximated.map(|n| (n.text.as_str(), n.count)), Some(("502 more note(s) not listed", 502)));
    let code = rustgis_data::loss::LossCode::DroppedStyleEffect;
    r.lost("a", NoteKind::Skipped, code, "a coded one past the cap");
    assert!(r.notes.iter().any(|n| n.loss == Some(code) && n.text == "1 more note(s) not listed"));
    r.forget_coded("a", NoteKind::Skipped, Some(code), "a coded one past the cap");
    assert!(!r.notes.iter().any(|n| n.loss == Some(code)), "{:?}", r.notes.last());
    // One never said past the cap (or said for another layer) takes nothing away.
    r.forget("b", NoteKind::Approximated, "past the cap once more");
    r.forget("a", NoteKind::Approximated, "never said");
    r.approximated("a", "past the cap once more");
    let approximated = r.notes.iter().find(|n| n.kind == NoteKind::Approximated && n.text.ends_with(" more note(s) not listed"));
    assert_eq!(approximated.map(|n| n.count), Some(503), "the closing note is still found");
    let mut few = Report::default();
    few.skipped("a", "one");
    assert!(!few.notes.iter().any(|n| n.text.contains("not listed")), "under the cap, nothing is counted apart");
}

/// A provisional note said past the cap is withdrawn from its closing note however many other
/// notes came past the cap before it, and after its report is merged into another (#4378).
#[test]
fn a_note_past_many_past_the_cap_can_be_withdrawn() {
    let closing = |r: &Report| r.notes.iter().find(|n| n.text.ends_with(" more note(s) not listed")).map(|n| (n.text.clone(), n.count));
    let mut r = Report::default();
    // The cap, then as many different notes again past it, then the provisional one.
    for i in 0..(2 * MAX_NOTES) {
        r.approximated("a", format!("note {i}"));
    }
    r.approximated("a", "provisional");
    assert_eq!(closing(&r), Some((format!("{} more note(s) not listed", MAX_NOTES + 1), MAX_NOTES + 1)));
    r.forget("a", NoteKind::Approximated, "provisional");
    assert_eq!(closing(&r), Some((format!("{MAX_NOTES} more note(s) not listed"), MAX_NOTES)));
    // Withdrawn once, it takes nothing more away.
    r.forget("a", NoteKind::Approximated, "provisional");
    assert_eq!(closing(&r).map(|c| c.1), Some(MAX_NOTES));
    // Merged into another report, the notes past the cap are that layer's and can be withdrawn.
    let mut other = Report::default();
    for i in 0..MAX_NOTES {
        other.skipped("x", format!("note {i}"));
    }
    other.skipped("x", "provisional");
    let mut merged = Report::default();
    merged.merge_as("print layouts", &other);
    assert_eq!(closing(&merged).map(|c| c.1), Some(1));
    merged.forget("x", NoteKind::Skipped, "provisional");
    assert_eq!(closing(&merged).map(|c| c.1), Some(1), "under its old layer it isn't found");
    merged.forget("print layouts", NoteKind::Skipped, "provisional");
    assert_eq!(closing(&merged), None, "the closing note goes with its last note");
    // A style remembers its own picture loss even past the cap, and withdraws that occurrence,
    // including after renaming from its file's base name to the layer's name.
    let mut pictures = Report::default();
    for i in 0..MAX_NOTES {
        pictures.approximated("other", format!("note {i}"));
    }
    let loss = rustgis_data::loss::LossCode::DroppedMarkerPicture;
    let twice = format!("{0}{0}", svg_marker("missing.svg", ""));
    let style = read_style(&marker_qml("1", &twice), "stem", &mut pictures).unwrap();
    assert!(pictures.images.is_empty(), "temporary image cache is cleared after parsing");
    assert_eq!(style.picture_notes.values().copied().collect::<Vec<_>>(), [2], "kept once, with its count");
    assert!(pictures.notes.iter().any(|n| n.loss == Some(loss)));
    pictures.rename_layer("stem", "places");
    style.not_pictured("places", &mut pictures);
    assert!(!pictures.notes.iter().any(|n| n.loss == Some(loss)), "{:?}", pictures.notes.last());
    // When the same note appears both past the cap and (after a withdrawal frees a slot) in the
    // listed notes, withdrawing a style's count removes the listed entry and the remainder from past.
    let mut split = Report::default();
    for i in 0..MAX_NOTES {
        split.approximated("other", format!("note {i}"));
    }
    let first = read_style(&marker_qml("1", &twice), "places", &mut split).unwrap();
    // Free two slots (the closing note plus one listed note drop `notes.len()` below `MAX_NOTES`).
    split.forget("other", NoteKind::Approximated, "note 0");
    split.forget("other", NoteKind::Approximated, "note 1");
    let second = read_style(&marker_qml("1", &svg_marker("missing.svg", "")), "places", &mut split).unwrap();
    first.not_pictured("places", &mut split);
    second.not_pictured("places", &mut split);
    assert!(!split.notes.iter().any(|n| n.loss == Some(loss)), "{:?}", split.notes.last());
    // A report that never reached the cap has no closing note, and withdrawing changes nothing.
    let mut few = Report::default();
    few.approximated("a", "provisional");
    few.forget("a", NoteKind::Approximated, "never said");
    assert_eq!((few.notes.len(), closing(&few)), (1, None));
}

/// Past [`MAX_PAST`] remembered notes, a further one stays counted when withdrawn (more, never
/// fewer); one remembered before is still withdrawn.
#[test]
fn notes_past_the_remembered_ones_stay_counted() {
    let count = |r: &Report| r.notes.iter().find(|n| n.text.ends_with(" more note(s) not listed")).map(|n| n.count);
    let mut r = Report::default();
    for i in 0..(MAX_NOTES + MAX_PAST) {
        r.approximated("a", format!("note {i}"));
    }
    r.approximated("a", "after");
    assert_eq!(count(&r), Some(MAX_PAST + 1));
    r.forget("a", NoteKind::Approximated, "after");
    assert_eq!(count(&r), Some(MAX_PAST + 1), "not remembered, it stays counted");
    r.forget("a", NoteKind::Approximated, &format!("note {MAX_NOTES}"));
    assert_eq!(count(&r), Some(MAX_PAST), "a remembered one is withdrawn");
}

#[test]
fn paths_on_a_drive_are_told_apart_from_absolute_ones() {
    for p in ["C:roads.gpkg", "d:data\\x.shp", "C:"] {
        assert!(is_drive_relative(p) && !is_relative(p), "{p}");
    }
    for p in ["C:/gis/roads.gpkg", "C:\\gis\\roads.gpkg", "/srv/x.shp", "https://x.org/a.geojson"] {
        assert!(!is_drive_relative(p) && !is_relative(p), "{p}");
    }
    assert!(is_relative("./data/x.shp") && is_relative("data/x.shp") && !is_drive_relative("data/x.shp"));
}

#[test]
fn merged_categories_and_dashes_carry_over() {
    // QGIS 4 writes a category of several values as <val>s; an empty value is all the others.
    let qml = r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind">
      <categories>
        <category value="a" symbol="0" render="true"/>
        <category label="c or d" symbol="1" render="true"><val type="string" value="c"/><val type="string" value="d"/></category>
        <category value="" symbol="2" label="other" render="true"/>
      </categories>
      <symbols>
        <symbol type="line" name="0" alpha="1"><layer class="SimpleLine" enabled="1"><Option type="Map">
          <Option name="line_color" value="10,0,0,255"/><Option name="line_width" value="1"/><Option name="capstyle" value="flat"/>
          <Option name="use_custom_dash" value="1"/><Option name="customdash" value="2.5;0.5;0"/><Option name="customdash_unit" value="MM"/></Option></layer></symbol>
        <symbol type="line" name="1" alpha="1"><layer class="SimpleLine" enabled="1"><Option type="Map">
          <Option name="line_color" value="20,0,0,255"/><Option name="line_width" value="3"/><Option name="line_width_unit" value="Pixel"/><Option name="line_style" value="dot"/></Option></layer></symbol>
        <symbol type="line" name="2" alpha="1"><layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="30,0,0,255"/></Option></layer></symbol>
      </symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    let s = read_style(qml, "Paths", &mut report).unwrap();
    let Some(Renderer::Unique { classes, class_strokes, class_labels, other, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    let values: Vec<&str> = classes.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(values, ["a", "c", "d"], "both values of the merged category, not \"all others\"");
    let listed: Vec<String> = s.renderer.as_ref().unwrap().legend().into_iter().map(|e| e.label).collect();
    // (The rest keeps the label the style gives it.)
    assert_eq!(listed, ["a", "c or d", "other"], "one legend row for the merged category");
    assert_eq!((classes[1].1.stroke, classes[2].1.stroke), (Rgba::rgb(20, 0, 0), Rgba::rgb(20, 0, 0)));
    assert_eq!(other.stroke, Rgba::rgb(30, 0, 0));
    assert_eq!(class_labels.get("c").map(String::as_str), Some("c or d"));
    // A custom dash in millimetres (its odd trailing step of nothing dropped); Qt's dots in widths.
    let mm = 96.0 / 25.4;
    let dash = class_strokes["a"][0].dash.unwrap();
    assert_eq!(dash.steps().len(), 2);
    assert!((dash.steps()[0] - 2.5 * mm).abs() < 1e-3 && (dash.steps()[1] - 0.5 * mm).abs() < 1e-3, "{:?}", dash.steps());
    assert_eq!(class_strokes["c"][0].dash.unwrap().steps(), &[3.0, 6.0]);
    assert!(!report.notes.iter().any(|n| n.text.contains("dash")), "{:?}", report.notes);
}

/// Pattern fills as stacked fills: a simple fill's hatched brushes as Qt draws them, line and point
/// pattern fills in their units, several fills bottom first; one plain colour stays the symbol's
/// fill alone, as before; a class's fills go with its class.
#[test]
fn pattern_fills_carry_over_as_stacked_fills() {
    use crate::fills::{FillLayer, FillPattern};
    let qml = |layers: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1">{layers}</symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let read = |layers: &str| {
        let mut report = Report::default();
        let s = read_style(&qml(layers), "Fields", &mut report).unwrap();
        (s.fill_layers.unwrap_or_default(), s.renderer, report)
    };
    let simple = |style: &str| {
        format!(
            r#"<layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" value="255,0,0,255"/><Option name="style" value="{style}"/><Option name="outline_style" value="no"/></Option></layer>"#
        )
    };
    // One colour: the symbol's fill, no stack, as before.
    let (fills, renderer, _) = read(&simple("solid"));
    assert!(fills.is_empty());
    assert!(matches!(renderer, Some(Renderer::Single(s)) if s.fill == Rgba::rgb(255, 0, 0)));
    // Qt's hatched brushes: 8 points apart, the diagonals 8 along a row; b_diagonal rises.
    let angles = |style: &str| -> Vec<(f32, f32)> {
        read(&simple(style))
            .0
            .iter()
            .map(|f| match f.pattern {
                FillPattern::Hatch { angle, spacing, .. } => (angle, (spacing * 100.0).round() / 100.0),
                _ => (-1.0, 0.0),
            })
            .collect()
    };
    assert_eq!(angles("horizontal"), [(0.0, 8.0)]);
    assert_eq!(angles("vertical"), [(90.0, 8.0)]);
    assert_eq!(angles("b_diagonal"), [(45.0, 5.66)]);
    assert_eq!(angles("f_diagonal"), [(135.0, 5.66)]);
    assert_eq!(angles("cross"), [(0.0, 8.0), (90.0, 8.0)]);
    assert_eq!(angles("diagonal_x"), [(45.0, 5.66), (135.0, 5.66)]);
    let (fills, _, report) = read(&simple("dense4"));
    assert!(fills.is_empty(), "a dense dot brush is a tint, one colour: {fills:?}");
    assert!(report.notes.iter().any(|n| n.text.contains("dense dots")), "{:?}", report.notes);
    // SMV25's point pattern: blue dots 0.7 mm apart, the marker its sub-symbol's, over a fill.
    let dots = r#"<layer class="PointPatternFill" enabled="1"><Option type="Map"><Option name="distance_x" value="0.7"/><Option name="distance_x_unit" value="MM"/>
        <Option name="distance_y" value="0.7"/><Option name="distance_y_unit" value="MM"/><Option name="displacement_x" value="0.35"/><Option name="displacement_x_unit" value="MM"/></Option>
        <symbol type="marker" name="@0@1" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="circle"/><Option name="color" value="0,0,255,255"/>
        <Option name="size" value="0.2"/><Option name="size_unit" value="MM"/><Option name="outline_style" value="no"/></Option></layer></symbol></layer>"#;
    let (fills, renderer, report) = read(&format!("{}{dots}", simple("solid")));
    assert_eq!(fills.len(), 2, "{fills:?}");
    assert_eq!(fills[0], FillLayer { level: None, color: Some(Rgba::rgb(255, 0, 0)), pattern: FillPattern::Solid }, "bottom first");
    let mm = |v: f32| v * 96.0 / 25.4;
    let FillPattern::Dots { size, spacing, displacement, outline, .. } = fills[1].pattern else { panic!("{fills:?}") };
    assert_eq!(fills[1].color, Some(Rgba::rgb(0, 0, 255)));
    assert!((size - mm(0.2)).abs() < 1e-3 && (spacing[0] - mm(0.7)).abs() < 1e-3 && (displacement[0] - mm(0.35)).abs() < 1e-3, "{fills:?}");
    assert_eq!(outline, None);
    assert!(!report.notes.iter().any(|n| n.text.contains("point pattern")), "read, not noted: {:?}", report.notes);
    assert!(matches!(renderer, Some(Renderer::Single(s)) if s.fill == Rgba::rgb(0, 0, 255).with_alpha(s.fill.a())), "{renderer:?}");
    // A line pattern in its units, with its line's colour and width.
    let lines = r#"<layer class="LinePatternFill" enabled="1"><Option type="Map"><Option name="lineangle" value="30"/><Option name="distance" value="1"/><Option name="distance_unit" value="MM"/>
        <Option name="offset" value="0.5"/><Option name="offset_unit" value="MM"/></Option>
        <symbol type="line" name="@0@0" alpha="1"><layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="0,128,0,255"/><Option name="line_width" value="0.3"/></Option></layer></symbol></layer>"#;
    let (fills, ..) = read(lines);
    assert_eq!(fills.len(), 1, "a pattern alone is a stack of one");
    let FillPattern::Hatch { angle, spacing, width, offset } = fills[0].pattern else { panic!("{fills:?}") };
    assert_eq!(fills[0].color, Some(Rgba::rgb(0, 128, 0)));
    assert!(
        angle == 30.0 && (spacing - mm(1.0)).abs() < 1e-3 && (width - mm(0.3)).abs() < 1e-3 && (offset - mm(0.5)).abs() < 1e-3,
        "{fills:?}"
    );
    // QGIS 3 saves the angle as `angle` (QGIS 2 as `lineangle`).
    let (fills, ..) = read(&lines.replace("lineangle", "angle").replace("\"30\"", "\"90\""));
    assert!(matches!(fills[0].pattern, FillPattern::Hatch { angle: 90.0, .. }), "{fills:?}");
    // Two colours stacked: both, the top one over the bottom.
    let half = r#"<layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" value="0,0,0,64"/><Option name="style" value="solid"/></Option></layer>"#;
    let (fills, ..) = read(&format!("{}{half}", simple("solid")));
    assert_eq!(fills.iter().map(|f| f.color).collect::<Vec<_>>(), [Some(Rgba::rgb(255, 0, 0)), Some(Rgba::new(0, 0, 0, 64))]);
    // In classes: a categorized layer's class with a hatch has fills of its own.
    let cat = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind"><categories><category value="a" symbol="0" render="true"/><category value="b" symbol="1" render="true"/></categories>
        <symbols><symbol type="fill" name="0" alpha="1">{}</symbol><symbol type="fill" name="1" alpha="1">{}</symbol></symbols></renderer-v2></qgis>"#,
        simple("solid"),
        simple("cross")
    );
    let mut report = Report::default();
    let s = read_style(&cat, "Fields", &mut report).unwrap();
    let Some(Renderer::Unique { class_fills, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(class_fills.keys().collect::<Vec<_>>(), ["b"]);
    assert_eq!(class_fills["b"].len(), 2);
    assert_eq!(s.fill_layers, Some(Vec::new()), "the layer's own: none");
}

#[test]
fn a_labels_buffer_and_letter_spacing_carry_over_in_their_units() {
    let qml = |text: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1"><layer class="SimpleLine" enabled="1"/></symbol></symbols></renderer-v2>
            <labeling type="simple"><settings>{text}</settings></labeling></qgis>"#
        )
    };
    let read = |text: &str| {
        let mut report = Report::default();
        let s = read_style(&qml(text), "Water", &mut report).unwrap();
        (s.labels.unwrap().default, report)
    };
    // SMV25's: 0.5 mm of white, letters 0.5 pt apart.
    let (c, report) = read(
        r#"<text-style fieldName="name" fontSize="9" fontSizeUnit="Point" fontLetterSpacing="0.5">
        <text-buffer bufferDraw="1" bufferSize="0.5" bufferSizeUnits="MM" bufferColor="255,255,255,255,rgb:1,1,1,1" bufferOpacity="1" bufferJoinStyle="128"/></text-style>"#,
    );
    assert!(c.halo && c.halo_color == Some(Rgba::rgb(255, 255, 255)) && c.spacing == 0.5, "{c:?}");
    assert!((c.halo_width.unwrap() - 0.5 * 72.0 / 25.4).abs() < 1e-4, "{:?}", c.halo_width);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Half see-through yellow, in points; spacing in the size's millimetres; corners not round.
    let (c, report) = read(
        r#"<text-style fieldName="name" fontSize="3" fontSizeUnit="MM" fontLetterSpacing="1">
        <text-buffer bufferDraw="1" bufferSize="2" bufferSizeUnits="Point" bufferColor="255,238,0,255" bufferOpacity="0.5" bufferJoinStyle="64" bufferBlendMode="13"/></text-style>"#,
    );
    assert_eq!((c.halo_color, c.halo_width), (Some(Rgba::new(255, 238, 0, 128)), Some(2.0)));
    assert!((c.spacing - 72.0 / 25.4).abs() < 1e-4, "{}", c.spacing);
    assert!(report.notes.iter().any(|n| n.text.contains("drawn round")), "{:?}", report.notes);
    assert!(report.notes.iter().any(|n| n.text.contains("blended")), "{:?}", report.notes);
    // A buffer that says nothing: QGIS's own, 1 mm of white; one switched off: no halo at all.
    let (c, _) = read(r#"<text-style fieldName="name"><text-buffer bufferDraw="1"/></text-style>"#);
    assert_eq!(c.halo_color, Some(Rgba::rgb(255, 255, 255)));
    assert!((c.halo_width.unwrap() - 72.0 / 25.4).abs() < 1e-4);
    let (c, _) = read(r#"<text-style fieldName="name" fontLetterSpacing="junk"><text-buffer bufferDraw="0" bufferSize="3"/></text-style>"#);
    assert_eq!((c.halo, c.halo_color, c.halo_width, c.spacing), (false, None, None, 0.0));
    // Crafted sizes stay within RustGIS's ranges.
    let (c, _) =
        read(r#"<text-style fieldName="name" fontLetterSpacing="1e30"><text-buffer bufferDraw="1" bufferSize="1e30"/></text-style>"#);
    assert_eq!((c.halo_width, c.spacing), (Some(10.0), 50.0));
}

#[test]
fn a_labels_background_and_offset_carry_over_in_their_units() {
    let qml = |settings: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2>
            <labeling type="simple"><settings>{settings}</settings></labeling></qgis>"#
        )
    };
    let read = |settings: &str| {
        let mut report = Report::default();
        let s = read_style(&qml(settings), "Roads", &mut report).unwrap();
        (s.labels.unwrap().default, report)
    };
    let mm = |v: f32| v * 72.0 / 25.4;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    // SMV25's road numbers: a white box with a dark outline from its fill symbol (a marker symbol
    // beside it is for marker backgrounds), padded in millimetres, its corners rounded.
    let (c, report) = read(
        r#"<text-style fieldName="nr"><background shapeDraw="1" shapeType="0" shapeSizeType="0" shapeSizeX="0.4304" shapeSizeY="0.0988" shapeSizeUnit="MM"
            shapeRadiiX="0.25" shapeRadiiY="0.25" shapeRadiiUnit="MM" shapeFillColor="255,255,255,255" shapeBorderColor="38,38,38,255" shapeBorderWidth="0.0988"
            shapeBorderWidthUnit="MM" shapeOffsetX="0" shapeOffsetY="0" shapeRotation="0" shapeOpacity="1" shapeJoinStyle="64" shapeBlendMode="0">
            <symbol type="marker" name="markerSymbol" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" value="232,113,141,255"/></Option></layer></symbol>
            <symbol type="fill" name="fillSymbol" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" value="250,250,250,255,rgb:1,1,1,1"/>
              <Option name="outline_color" value="38,38,38,255"/><Option name="outline_style" value="solid"/><Option name="outline_width" value="0.1"/>
              <Option name="outline_width_unit" value="MM"/><Option name="style" value="solid"/></Option></layer></symbol>
          </background></text-style><placement placement="2"/>"#,
    );
    let b = c.background.unwrap();
    assert_eq!((b.fill, b.stroke), (Some(Rgba::rgb(250, 250, 250)), Some(Rgba::rgb(38, 38, 38))));
    assert!(
        near(b.stroke_width, mm(0.1)) && near(b.padding[0], mm(0.4304)) && near(b.padding[1], mm(0.0988)) && near(b.radius, mm(0.25)),
        "{b:?}"
    );
    assert_eq!(c.offset, [0.0; 2]);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Without a fill symbol (older files): its colours, half see-through; no outline width, no
    // outline; padding in points; an ellipse drawn as a rectangle, and what else it can't do noted.
    let (c, report) = read(
        r#"<text-style fieldName="nr"><background shapeDraw="1" shapeType="2" shapeSizeX="2" shapeSizeY="1" shapeSizeUnit="Point" shapeFillColor="0,0,255,255"
            shapeBorderColor="0,0,0,255" shapeBorderWidth="0" shapeOpacity="0.5" shapeOffsetX="1" shapeRotation="30" shapeBlendMode="6"/></text-style>"#,
    );
    let b = c.background.unwrap();
    assert_eq!((b.fill, b.stroke, b.padding, b.radius), (Some(Rgba::new(0, 0, 255, 128)), None, [2.0, 1.0], 0.0));
    for part in ["drawn as rectangles", "moved off their text", "turned on their own", "blended"] {
        assert!(report.notes.iter().any(|n| n.text.contains(part)), "{part}: {:?}", report.notes);
    }
    // Corners rounded by a share of its size (QGIS's `Percentage`): square, and said so.
    let (c, report) = read(
        r#"<text-style fieldName="nr"><background shapeDraw="1" shapeRadiiX="10" shapeRadiiY="10" shapeRadiiUnit="Percentage"/></text-style>"#,
    );
    assert_eq!(c.background.map(|b| b.radius), Some(0.0));
    assert!(report.notes.iter().any(|n| n.text.contains("drawn square")), "{:?}", report.notes);
    assert!(!report.notes.iter().any(|n| n.text.contains("map units")), "{:?}", report.notes);
    // A fixed size, a picture, one switched off, a symbol filled otherwise.
    let (c, report) =
        read(r#"<text-style fieldName="nr"><background shapeDraw="1" shapeSizeType="1" shapeSizeX="20" shapeSizeY="10"/></text-style>"#);
    assert_eq!(c.background.map(|b| b.padding), Some([0.0; 2]));
    assert!(report.notes.iter().any(|n| n.text.contains("size of their own")), "{:?}", report.notes);
    let (c, report) = read(r#"<text-style fieldName="nr"><background shapeDraw="1" shapeType="4" shapeSVGFile="x.svg"/></text-style>"#);
    assert!(c.background.is_none() && report.notes.iter().any(|n| n.text.contains("SVG pictures")), "{:?}", report.notes);
    let (c, _) = read(r#"<text-style fieldName="nr"><background shapeDraw="0" shapeType="0"/></text-style>"#);
    assert!(c.background.is_none());
    let (c, report) = read(
        r#"<text-style fieldName="nr"><background shapeDraw="1" shapeFillColor="1,2,3,255"><symbol type="fill" name="f" alpha="1"><layer class="GradientFill" enabled="1"/></symbol></background></text-style>"#,
    );
    assert_eq!(c.background.and_then(|b| b.fill), Some(Rgba::rgb(1, 2, 3)));
    assert!(report.notes.iter().any(|n| n.text.contains("patterns or gradients")), "{:?}", report.notes);
    // Crafted sizes stay within RustGIS's ranges.
    let (c, _) = read(
        r#"<text-style fieldName="nr"><background shapeDraw="1" shapeSizeX="1e30" shapeSizeY="-5" shapeBorderWidth="1e30" shapeRadiiX="1e30" shapeRadiiY="1e30"/></text-style>"#,
    );
    let b = c.background.unwrap();
    assert_eq!((b.padding, b.stroke_width, b.radius), ([50.0, 0.0], 10.0, 50.0));

    // An offset from the point, in its units (down is positive, as QGIS has it); the distance
    // QGIS doesn't use there isn't noted.
    let (c, report) =
        read(r#"<text-style fieldName="nr"/><placement placement="1" quadOffset="2" xOffset="2" yOffset="-1" offsetUnits="MM" dist="3"/>"#);
    assert_eq!(c.placement, LabelPlacement::AboveRight);
    assert!(near(c.offset[0], mm(2.0)) && near(c.offset[1], mm(-1.0)), "{:?}", c.offset);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let (c, _) = read(r#"<text-style fieldName="nr"/><placement placement="1" xOffset="1e30" yOffset="4" offsetUnits="Point"/>"#);
    assert_eq!(c.offset, [200.0, 4.0]);
    // An offset QGIS doesn't use (a label along a line) isn't read.
    let (c, _) = read(r#"<text-style fieldName="nr"/><placement placement="2" xOffset="2" yOffset="2"/>"#);
    assert_eq!(c.offset, [0.0; 2]);
    // A style doesn't say what its layer holds: a distance round its features is noted.
    let (c, report) = read(r#"<text-style fieldName="nr"/><placement placement="0" dist="1.5" distUnits="MM"/>"#);
    assert_eq!(c.offset, [0.0; 2]);
    assert!(report.notes.iter().any(|n| n.text.contains("label distances")), "{:?}", report.notes);

    // In a project, a point layer's distance round its points: the label (above them) that far up,
    // noted, as QGIS puts it out diagonally.
    let qgs = |geometry: &str| {
        format!(
            r#"<qgis version="4.2.3"><projectlayers><maplayer type="vector" geometry="{geometry}" labelsEnabled="1"><id>p</id><datasource>/d/p.shp</datasource><layername>P</layername><provider>ogr</provider>
            <labeling type="simple"><settings><text-style fieldName="nr"/><placement placement="6" dist="1.5" distUnits="MM"/></settings></labeling></maplayer></projectlayers></qgis>"#
        )
    };
    let mut report = Report::default();
    let p = read_project(&qgs("Point"), "", &mut report).unwrap();
    let c = &p.layers[0].style.labels.as_ref().unwrap().default;
    assert!(c.offset[0] == 0.0 && near(c.offset[1], -mm(1.5)), "{:?}", c.offset);
    assert!(report.notes.iter().any(|n| n.text == "label distances round points, moved straight up"), "{:?}", report.notes);
    let mut report = Report::default();
    let p = read_project(&qgs("Polygon"), "", &mut report).unwrap();
    assert_eq!(p.layers[0].style.labels.as_ref().unwrap().default.offset, [0.0; 2]);
    assert!(report.notes.iter().any(|n| n.text.contains("label distances")), "{:?}", report.notes);
}

#[test]
fn a_labels_wrapping_and_repeat_carry_over() {
    let read = |settings: &str| {
        let qml = format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1"><layer class="SimpleLine" enabled="1"/></symbol></symbols></renderer-v2>
            <labeling type="simple"><settings><text-style fieldName="name"/>{settings}</settings></labeling></qgis>"#
        );
        let mut report = Report::default();
        let s = read_style(&qml, "Roads", &mut report).unwrap();
        (s.labels.unwrap().default, report)
    };
    // The corpus's: a space as the wrap character, ten characters a line, centred lines.
    let (c, report) = read(
        r#"<text-format wrapChar=" " autoWrapLength="10" useMaxLineLengthForAutoWrap="1" multilineAlign="1"/><placement placement="2"/>"#,
    );
    assert_eq!((c.wrap_char.as_deref(), c.wrap_length, c.line_align), (Some(" "), 10, TextAlign::Center));
    assert_eq!(c.wrap("Ober Winterthur"), "Ober\nWinterthur");
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Lines following the placement: right-aligned left of the feature, left-aligned right of it.
    let follow =
        |quad: &str| read(&format!(r#"<text-format multilineAlign="3"/><placement placement="1" quadOffset="{quad}"/>"#)).0.line_align;
    assert_eq!((follow("3"), follow("5"), follow("4")), (TextAlign::Right, TextAlign::Left, TextAlign::Center));
    // Without a `<text-format>` too, as QGIS defaults to following the placement.
    assert_eq!(read(r#"<placement placement="1" quadOffset="3"/>"#).0.line_align, TextAlign::Right);
    // A shortest line length, and justified lines: as near as RustGIS draws them, and noted.
    let (c, report) = read(r#"<text-format autoWrapLength="1e9" useMaxLineLengthForAutoWrap="0" multilineAlign="4"/>"#);
    assert_eq!((c.wrap_length, c.line_align), (crate::symbology::MAX_WRAP_LENGTH, TextAlign::Center));
    for part in ["shortest line length", "justified"] {
        assert!(report.notes.iter().any(|n| n.text.contains(part)), "{part}: {:?}", report.notes);
    }
    // A repeat along curved labels, in millimetres (the corpus's 30 mm); none for labels off lines.
    let (c, _) = read(r#"<placement placement="3" repeatDistance="30" repeatDistanceUnits="MM"/>"#);
    assert!(c.repeat.is_some_and(|r| (r - 30.0 * 72.0 / 25.4).abs() < 1e-3), "{:?}", c.repeat);
    let (c, report) = read(r#"<placement placement="1" repeatDistance="30"/>"#);
    assert_eq!(c.repeat, None);
    assert!(report.notes.is_empty(), "QGIS repeats no label off a line: {:?}", report.notes);
    // Within RustGIS's range; one of no number is none.
    let (c, _) = read(r#"<placement placement="2" repeatDistance="0.001" repeatDistanceUnits="Point"/>"#);
    assert_eq!(c.repeat, Some(10.0));
    let (c, _) = read(r#"<placement placement="2" repeatDistance="lots"/>"#);
    assert_eq!(c.repeat, None);
    // A unit saved before QGIS 3, as a number: 0 points, else millimetres.
    let (c, _) = read(r#"<placement placement="2" repeatDistance="30" repeatDistanceUnit="0"/>"#);
    assert_eq!(c.repeat, Some(30.0));
    let (c, _) = read(r#"<placement placement="2" repeatDistance="30" repeatDistanceUnit="1"/>"#);
    assert!(c.repeat.is_some_and(|r| (r - 30.0 * 72.0 / 25.4).abs() < 1e-3), "{:?}", c.repeat);
    // An overrun along a line, in its units; 0, QGIS's default, and labels off lines set none.
    let (c, _) = read(r#"<placement placement="2" overrunDistance="5" overrunDistanceUnit="MM"/>"#);
    assert!(c.overrun.is_some_and(|o| (o - 5.0 * 72.0 / 25.4).abs() < 1e-3), "{:?}", c.overrun);
    assert_eq!(read(r#"<placement placement="2" overrunDistance="0"/>"#).0.overrun, None);
    // Lines labelled otherwise use it in QGIS, not here, and that is said; horizontal ones use
    // none. Past RustGIS's range it is held, and said.
    let (c, report) = read(r#"<placement placement="1" overrunDistance="5"/>"#);
    assert_eq!(c.overrun, None);
    assert!(report.notes.iter().any(|n| n.text.contains("overrun distances off parallel and curved")), "{:?}", report.notes);
    // A style file names its geometry apart: a point's (0) uses none, so nothing is said.
    let qml = r#"<qgis version="4.2.3"><labeling type="simple"><settings><text-style fieldName="name"/>
        <placement placement="1" overrunDistance="5"/></settings></labeling><layerGeometryType>0</layerGeometryType></qgis>"#;
    let mut report = Report::default();
    assert!(read_style(qml, "Towns", &mut report).unwrap().labels.is_some());
    assert!(!report.notes.iter().any(|n| n.text.contains("overrun")), "{:?}", report.notes);
    // A distance that overflows when turned into points is held like any other past 200.
    let (c, report) = read(r#"<placement placement="2" overrunDistance="1e308"/>"#);
    assert_eq!(c.overrun, Some(200.0));
    assert!(report.notes.iter().any(|n| n.text.contains("held to 200")), "{:?}", report.notes);
    let (c, report) = read(r#"<placement placement="4" overrunDistance="5"/>"#);
    assert_eq!(c.overrun, None);
    assert!(!report.notes.iter().any(|n| n.text.contains("overrun")), "{:?}", report.notes);
    let (c, report) = read(r#"<placement placement="2" overrunDistance="100" overrunDistanceUnit="MM"/>"#);
    assert_eq!(c.overrun, Some(200.0));
    assert!(report.notes.iter().any(|n| n.text.contains("overrun distances past 200 points")), "{:?}", report.notes);
    let (_, report) = read(r#"<placement placement="2" overrunDistance="5" overrunDistanceUnit="MM"/>"#);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Round polygons RustGIS labels once, and says so.
    let (c, report) = read(r#"<placement placement="7" repeatDistance="30"/>"#);
    assert_eq!(c.repeat, None);
    assert!(report.notes.iter().any(|n| n.text.contains("repeated round polygons")), "{:?}", report.notes);
    let qgs = r#"<qgis version="4.2.3"><projectlayers><maplayer type="vector" geometry="Polygon" labelsEnabled="1"><id>p</id><datasource>/d/p.shp</datasource><layername>P</layername><provider>ogr</provider>
        <labeling type="simple"><settings><text-style fieldName="nr"/><placement placement="2" repeatDistance="30" overrunDistance="5"/></settings></labeling></maplayer></projectlayers></qgis>"#;
    let mut report = Report::default();
    let p = read_project(qgs, "", &mut report).unwrap();
    assert_eq!(p.layers[0].style.labels.as_ref().unwrap().default.repeat, None);
    assert_eq!(p.layers[0].style.labels.as_ref().unwrap().default.overrun, None, "a polygon's outline");
    assert!(!report.notes.iter().any(|n| n.text.contains("overrun")), "QGIS uses none on a polygon: {:?}", report.notes);
    assert!(report.notes.iter().any(|n| n.text.contains("repeated round polygons")), "{:?}", report.notes);
    // A placement QGIS doesn't repeat (horizontal, inside the polygon) keeps the distance unused:
    // not noted.
    let mut report = Report::default();
    read_project(&qgs.replace(r#"placement="2""#, r#"placement="4""#), "", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("repeated round polygons")), "{:?}", report.notes);
}

#[test]
fn files_of_qgis_1_and_2_read_by_their_old_names() {
    // Before QGIS 3: no layer tree but a legend, the canvas's coordinate system, scale limits named
    // the other way round, opacity as transparency, and QGIS 2's names for line and fill settings.
    let qgs = r#"<qgis projectname="" version="2.14.6-Essen"><title>Old</title>
      <mapcanvas><units>meters</units><extent><xmin>0</xmin><ymin>0</ymin><xmax>10</xmax><ymax>10</ymax></extent>
        <destinationsrs><spatialrefsys><authid>EPSG:21781</authid></spatialrefsys></destinationsrs></mapcanvas>
      <legend updateDrawingOrder="true">
        <legendlayer checked="Qt::Checked" name="roads"><filegroup><legendlayerfile layerid="roads1" visible="1"/></filegroup></legendlayer>
        <legendgroup checked="Qt::Unchecked" name="base">
          <legendlayer checked="Qt::Checked" name="land"><filegroup><legendlayerfile layerid="land1" visible="1"/></filegroup></legendlayer>
        </legendgroup>
      </legend>
      <projectlayers>
        <maplayer type="vector" minimumScale="1000" maximumScale="50000" hasScaleBasedVisibilityFlag="1">
          <id>land1</id><datasource>/d/land.shp</datasource><layername>land</layername><provider>ogr</provider>
          <renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1" outputUnit="MM"><layer class="SimpleFill" pass="0" locked="0">
            <prop k="color" v="200,200,150,255"/><prop k="color_border" v="10,20,30,255"/><prop k="style" v="solid"/><prop k="style_border" v="dash"/><prop k="width_border" v="0.5"/>
          </layer></symbol></symbols></renderer-v2>
          <layerTransparency>40</layerTransparency>
          <customproperties><property key="labeling/enabled" value="true"/><property key="labeling/fieldName" value="name"/></customproperties>
        </maplayer>
        <maplayer type="vector">
          <id>roads1</id><datasource>/d/roads.shp</datasource><layername>roads</layername><provider>ogr</provider>
          <renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1" outputUnit="Pixel"><layer class="SimpleLine" pass="0" locked="0">
            <prop k="color" v="40,40,40,255"/><prop k="width" v="2"/><prop k="penstyle" v="dash"/><prop k="capstyle" v="flat"/>
          </layer></symbol></symbols></renderer-v2>
          <transparencyLevelInt>255</transparencyLevelInt>
        </maplayer>
      </projectlayers></qgis>"#;
    let mut report = Report::default();
    let p = read_project(qgs, "", &mut report).unwrap();
    assert_eq!(p.crs.as_deref(), Some("EPSG:21781"), "the canvas's");
    let names: Vec<(&str, bool)> = p.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect();
    assert_eq!(names, [("roads", true), ("land", false)], "the legend's order; land's group is unchecked");
    assert!(!report.notes.iter().any(|n| n.text.contains("layer order")), "the legend's own order: {:?}", report.notes);
    // A legend keeping a drawing order of its own: noted, as it isn't read.
    let own = qgs
        .replace(r#"<legend updateDrawingOrder="true">"#, r#"<legend updateDrawingOrder="false">"#)
        .replace(r#"name="land">"#, r#"name="land" drawingOrder="0">"#);
    let mut own_report = Report::default();
    read_project(&own, "", &mut own_report).unwrap();
    assert!(own_report.notes.iter().any(|n| n.text.contains("set apart from the legend")), "{:?}", own_report.notes);
    let base = p.groups.iter().map(|g| (g.name.as_str(), g.checked, g.expanded)).collect::<Vec<_>>();
    assert_eq!(base, [("base", false, true)], "the legend's group");
    assert_eq!((p.layers[1].group, p.layers[1].checked), (Some(0), true));
    let (roads, land) = (&p.layers[0].style, &p.layers[1].style);
    // maximumScale was the out-beyond limit, minimumScale the in-beyond.
    let (min, max) = (land.min_scale.flatten().unwrap(), land.max_scale.flatten().unwrap());
    assert!((min - 50_000.0 * QGIS_SCALE).abs() < 1e-6 && (max - 1000.0 * QGIS_SCALE).abs() < 1e-6);
    assert_eq!((land.transparency, roads.transparency), (Some(40.0), Some(0.0)));
    let Some(Renderer::Single(fill)) = &land.renderer else { panic!() };
    assert_eq!((fill.fill, fill.stroke), (Rgba::rgb(200, 200, 150), Rgba::rgb(10, 20, 30)));
    assert!((fill.stroke_width - 0.5 * 96.0 / 25.4).abs() < 1e-4);
    // The line, in the symbol's unit (pixels), dashed as Qt dashes: 4 and 2 widths.
    let Some(Renderer::Single(line)) = &roads.renderer else { panic!() };
    assert_eq!((line.stroke, line.stroke_width), (Rgba::rgb(40, 40, 40), 2.0));
    let strokes = roads.line_strokes.as_deref().unwrap();
    assert_eq!((strokes.len(), strokes[0].dash.map(|d| d.steps().to_vec())), (1, Some(vec![8.0, 4.0])));
    let said = |layer: &str, part: &str| report.notes.iter().any(|n| n.layer == layer && n.text.contains(part));
    assert!(said("land", "dashed polygon outlines"));
    assert!(said("land", "format of QGIS 2"));
}

#[test]
fn what_rustgis_has_no_place_for_is_noted() {
    let effect = r#"<effect enabled="1" type="effectStack"><effect type="drawSource"><Option type="Map"><Option name="enabled" value="1"/></Option></effect>
        <effect type="innerShadow"><Option type="Map"><Option name="enabled" value="1"/></Option></effect></effect>"#;
    let plain = r#"<effect enabled="1" type="effectStack"><effect type="drawSource"><Option type="Map"><Option name="enabled" value="1"/></Option></effect>
        <effect type="outerGlow"><Option type="Map"><Option name="enabled" value="0"/></Option></effect></effect>"#;
    let qgs = format!(
        r#"<qgis version="3.42.0">
      <projectlayers>
        <maplayer type="vector" labelsEnabled="1"><id>a</id><datasource>/d/a.shp</datasource><layername>A</layername><provider>ogr</provider>
          <temporal enabled="1" mode="1" startField="day"/>
          <map-layer-style-manager current="default"><map-layer-style name="default"/><map-layer-style name="night"/></map-layer-style-manager>
          <vectorjoins><join joinLayerId="b"/></vectorjoins>
          <expressionfields><field name="twice" expression="&quot;v&quot; * 2"/></expressionfields>
          <SingleCategoryDiagramRenderer diagramType="Pie"><DiagramCategory enabled="1"/></SingleCategoryDiagramRenderer>
          <renderer-v2 type="singleSymbol" enableorderby="1">{effect}<symbols><symbol type="marker" name="0" alpha="1">
            <layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" value="1,2,3,255"/></Option>{plain}</layer></symbol></symbols></renderer-v2>
          <labeling type="simple"><settings calloutType="simple">
            <text-style fieldName="name"><text-buffer bufferDraw="1" bufferSize="1" bufferColor="255,255,255,255"/></text-style>
            <text-format wrapChar="" autoWrapLength="12"/>
            <placement placement="2" dist="2" xOffset="1" yOffset="0" repeatDistance="0" priority="8"/>
            <dd_properties><Option type="Map"><Option name="properties" type="Map"><Option name="Size" type="Map"><Option name="active" value="true"/><Option name="field" value="size"/></Option></Option></Option></dd_properties>
            <callout type="simple"><Option type="Map"><Option name="enabled" value="1"/></Option></callout>
          </settings></labeling>
        </maplayer>
      </projectlayers>
      <main-annotation-layer><items><item type="pointtext"/><item type="linetext"/></items></main-annotation-layer>
      <Annotations><TextAnnotationItem/></Annotations>
      <Layouts><Layout name="One"/></Layouts>
      <Bookmarks><Bookmark name="Here"/></Bookmarks>
      <visibility-presets><visibility-preset name="Only points"/></visibility-presets>
      <relations><relation id="r"/></relations>
    </qgis>"#
    );
    let mut report = Report::default();
    let p = read_project(&qgs, "", &mut report).unwrap();
    // Its layout comes in (an empty A4 page: it has no pages of its own).
    assert_eq!(p.layouts.len(), 1);
    let said = |layer: &str, part: &str| report.notes.iter().any(|n| n.layer == layer && n.text.contains(part));
    for part in [
        "annotations of QGIS's older kind (1",
        "bookmarks whose place doesn't read (1: Here)",
        "map themes (1)",
        "relations that name no layers or fields (1: r)",
    ] {
        assert!(said("", part), "{part}: {:?}", report.notes);
    }
    // The main annotation layer's items, placed nowhere, are noted on it.
    assert!(said("Annotations", "2 annotations whose geometry doesn't read"), "{:?}", report.notes);
    for part in [
        "other styles (night)",
        "joins",
        "virtual fields",
        "diagrams",
        "order-by",
        "draw effects",
        "label distances",
        "label priorities",
        "callouts",
        "data-defined label settings",
    ] {
        assert!(said("A", part), "{part}: {:?}", report.notes);
    }
    // The renderer's effect is noted once; the symbol layer's, only plain drawing, isn't an effect.
    assert_eq!(report.notes.iter().find(|n| n.text.contains("draw effects")).map(|n| n.count), Some(1));
    // Wrapping and repeats along lines are read now, not noted.
    assert!(!said("A", "wrapped") && !said("A", "repeated"), "{:?}", report.notes);
    // Its time by a date field is read now, not noted.
    assert!(!said("A", "time settings"), "{:?}", report.notes);
    assert_eq!(p.layers.iter().find(|l| l.name == "A").and_then(|l| l.style.time.as_deref()), Some("day"));
}

/// A corpus style, read for a layer named "polygons".
fn corpus_style(file: &str) -> (Style, Report) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml").join(file);
    let mut report = Report::default();
    let s = read_style(&std::fs::read_to_string(path).unwrap(), "polygons", &mut report).unwrap();
    (s, report)
}

/// QGIS's drop shadow and outer glow carry over as the layer's shadow and glow (#882 piece 9a):
/// the renderer's as they are, a symbol layer's under the whole layer, noted; sizes in
/// millimetres as points, QGIS's angle clockwise from up, its blur and glow spread scaled to draw
/// as QGIS 4.4.0 draws them. The effects RustGIS hasn't are noted,
/// and a style without any takes the layer's off.
#[test]
fn drop_shadows_and_outer_glows_carry_over_as_the_layers() {
    let texts = |r: &Report| r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    // The corpus's drop shadow on its fill layer, alone in its stack: 2 mm at 135°, blurred 2.645 mm.
    let (s, report) = corpus_style("effect-dropShadow.qml");
    let sh = s.shadow.flatten().expect("a shadow");
    let d = 2.0 * 96.0 / 25.4;
    assert!(near(sh.dx, d * std::f64::consts::FRAC_1_SQRT_2) && near(sh.dy, sh.dx), "{sh:?}");
    assert!(near(sh.blur, 1.5 * 2.645 * 96.0 / 25.4) && sh.opacity == 1.0 && sh.color == Rgba::rgb(0, 0, 0), "{sh:?}");
    assert_eq!(s.glow, Some(None));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("drawn under the whole layer")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("no Source effect with it")), "{t:?}");
    assert!(!t.iter().any(|t| t.contains("draw effects")), "{t:?}");

    // The outer glow: white, half opaque, spread 2 mm.
    let (s, _) = corpus_style("effect-outerGlow.qml");
    let g = s.glow.flatten().expect("a glow");
    assert!(near(g.spread, d / 2.0) && g.opacity == 0.5 && g.color == Rgba::rgb(255, 255, 255), "{g:?}");
    assert_eq!(s.shadow, Some(None));

    // As QGIS's dialog makes them, the source drawn after: the renderer's shadow, 1.5 mm to the
    // right, 60% opaque, read as it is (only its Multiply said, drawn normally); a symbol layer's
    // blue glow under the whole layer.
    let (s, report) = corpus_style("effect-renderer-dropShadow-source.qml");
    let sh = s.shadow.flatten().expect("a shadow");
    assert!(near(sh.dx, 1.5 * 96.0 / 25.4) && near(sh.dy, 0.0) && near(sh.opacity, 0.6), "{sh:?}");
    assert_eq!(texts(&report), ["drop shadows' blending modes, drawn as RustGIS blends them"]);
    let (s, report) = corpus_style("effect-outerGlow-source.qml");
    let g = s.glow.flatten().expect("a glow");
    assert!(near(g.spread, 0.5 * 96.0 / 25.4) && g.color == Rgba::rgb(0, 0, 255), "{g:?}");
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("drawn under the whole layer")) && !t.iter().any(|t| t.contains("no Source")), "{t:?}");

    // An inner glow is noted, and leaves the layer neither shadow nor glow.
    let (s, report) = corpus_style("effect-innerGlow.qml");
    assert_eq!((s.shadow, s.glow), (Some(None), Some(None)));
    assert!(texts(&report).iter().any(|t| t == "draw effects RustGIS hasn't: inner glows"), "{:?}", texts(&report));

    // The renderer's own, drawn with its source as QGIS's dialog makes it, is the layer's as it
    // is; a symbol layer's glow, which the renderer hasn't, is the layer's glow.
    let stack = |inner: &str| {
        format!(
            r#"<effect enabled="1" type="effectStack">{inner}<effect type="drawSource"><Option type="Map"><Option name="enabled" value="1"/></Option></effect></effect>"#
        )
    };
    let shadow = r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="offset_distance" value="4"/><Option name="offset_unit" value="Point"/><Option name="offset_angle" value="90"/><Option name="blur_level" value="0"/><Option name="opacity" value="0.25"/><Option name="color" value="10,20,30,255"/></Option></effect>"#;
    let glow = r#"<effect type="outerGlow"><Option type="Map"><Option name="enabled" value="1"/><Option name="color_type" value="1"/><Option name="color1" value="0,0,255,255"/><Option name="spread" value="1"/><Option name="spread_unit" value="Pixel"/></Option></effect>"#;
    let qml = |renderer: &str, layer: &str| {
        format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{renderer}<symbols><symbol type="fill" name="0" alpha="1">
            <layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" value="1,2,3,255"/></Option>{layer}</layer></symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let mut report = Report::default();
    let s = read_style(&qml(&stack(shadow), &stack(glow)), "polygons", &mut report).unwrap();
    let sh = s.shadow.flatten().unwrap();
    assert!(near(sh.dx, 4.0 * 96.0 / 72.0) && near(sh.dy, 0.0) && sh.blur == 0.0 && sh.opacity == 0.25, "{sh:?}");
    assert_eq!(sh.color, Rgba::rgb(10, 20, 30));
    assert!(s.glow.flatten().is_some(), "the symbol layer's glow, the renderer having none");
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("under the whole layer")) && !t.iter().any(|t| t.contains("besides the layer's own")), "{t:?}");
    assert!(!t.iter().any(|t| t.contains("no Source")), "{t:?}");
    // A glow coloured by a ramp takes its first colour, said.
    let mut report = Report::default();
    let s = read_style(&qml(&stack(glow), ""), "polygons", &mut report).unwrap();
    let g = s.glow.flatten().unwrap();
    assert_eq!((g.color, g.spread), (Rgba::rgb(0, 0, 255), 0.5));
    assert!(texts(&report).iter().any(|t| t.contains("ramp, drawn in its first colour")));

    // Applied, they are the layer's; a style without any takes them off.
    let mut l = polygons_in(rustgis_data::raster::Crs::Epsg(2056));
    s.apply(&mut l);
    assert_eq!((l.shadow, l.glow), (None, Some(g)));
    corpus_style("effect-dropShadow.qml").0.apply(&mut l);
    assert!(l.shadow.is_some() && l.glow.is_none());
    corpus_style("effect-drawSource.qml").0.apply(&mut l);
    assert_eq!((l.shadow, l.glow), (None, None));
    // A heat map style, which sets no renderer of RustGIS's, takes them off too.
    let mut p = points_in(rustgis_data::raster::Crs::Epsg(2056));
    p.shadow = Some(crate::effects::DropShadow::default());
    let (heat, _) = corpus_style("renderer-heatmapRenderer.qml");
    assert!(heat.heat.is_some() && heat.renderer.is_none(), "{heat:?}");
    heat.apply(&mut p);
    assert_eq!((p.shadow, p.glow), (None, None));
}

/// A shadow and a glow are each the outermost one QGIS gives: a glow alone on a wrapper renderer
/// or on the renderer leaves the shadow inside it, or a symbol layer's, the layer's. An
/// annotation's or a layout item's symbol says its shadow is left out.
#[test]
fn a_shadow_and_a_glow_are_each_taken_where_qgis_gives_one() {
    let texts = |r: &Report| r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let on = r#"<Option type="Map"><Option name="enabled" value="1"/></Option>"#;
    let stack = |inner: &str| format!(r#"<effect enabled="1" type="effectStack">{inner}<effect type="drawSource">{on}</effect></effect>"#);
    let shadow = stack(&format!(r#"<effect type="dropShadow">{on}</effect>"#));
    let glow = stack(&format!(r#"<effect type="outerGlow">{on}</effect>"#));
    let symbol = |kind: &str, class: &str, fx: &str| {
        format!(
            r#"<symbols><symbol type="{kind}" name="0" alpha="1"><layer class="{class}" enabled="1"><Option type="Map"><Option name="color" value="1,2,3,255"/></Option>{fx}</layer></symbol></symbols>"#
        )
    };
    // A point cluster renderer with a glow, round a single symbol with a shadow.
    let inner = format!(r#"<renderer-v2 type="singleSymbol">{shadow}{}</renderer-v2>"#, symbol("marker", "SimpleMarker", ""));
    let qml = format!(r#"<qgis version="4.4.0"><renderer-v2 type="pointCluster" tolerance="3">{glow}{inner}</renderer-v2></qgis>"#);
    let mut report = Report::default();
    let s = read_style(&qml, "points", &mut report).unwrap();
    assert!(s.shadow.flatten().is_some() && s.glow.flatten().is_some(), "{:?} {:?}", s.shadow, s.glow);
    assert!(!texts(&report).iter().any(|t| t.contains("left out") && t.contains("glow")), "{:?}", texts(&report));
    // The cluster's own symbol (RustGIS draws its own circle): its shadow is said, coded; one without
    // effects says nothing.
    for (fx, said) in [(shadow.as_str(), true), ("", false)] {
        let centre = format!(
            r#"<symbol type="marker" name="centerSymbol" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"/>{fx}</layer></symbol>"#
        );
        let qml = format!(r#"<qgis version="4.4.0"><renderer-v2 type="pointCluster" tolerance="3">{inner}{centre}</renderer-v2></qgis>"#);
        let mut report = Report::default();
        read_style(&qml, "points", &mut report).unwrap();
        let coded = report.notes.iter().any(|n| {
            n.text.contains("point cluster renderer's own symbol") && n.loss == Some(rustgis_data::loss::LossCode::DroppedStyleEffect)
        });
        assert_eq!(coded, said, "{:?}", report.notes);
        // Where the clusters don't go on (a layer that isn't of points), it is taken back.
        let mut report = Report::default();
        let s = read_style(&qml, "points", &mut report).unwrap();
        s.not_grouped("points", &mut report);
        assert!(!report.notes.iter().any(|n| n.text.contains("renderer's own symbol")), "{:?}", report.notes);
    }
    // The renderer's glow and a symbol layer's shadow: both, the shadow under the whole layer.
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{glow}{}</renderer-v2></qgis>"#,
        symbol("fill", "SimpleFill", &shadow)
    );
    let mut report = Report::default();
    let s = read_style(&qml, "polygons", &mut report).unwrap();
    assert!(s.shadow.flatten().is_some() && s.glow.flatten().is_some(), "{:?} {:?}", s.shadow, s.glow);
    let t = texts(&report);
    assert!(
        t.iter().any(|t| t.contains("drawn under the whole layer")) && !t.iter().any(|t| t.contains("besides the layer's own")),
        "{t:?}"
    );
    // A shadow in one symbol layer and a glow in another: both, nothing said to differ.
    let two = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1">
        <layer class="SimpleFill" enabled="1"><Option type="Map"/>{shadow}</layer><layer class="SimpleFill" enabled="1"><Option type="Map"/>{glow}</layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    let s = read_style(&two, "polygons", &mut report).unwrap();
    assert!(s.shadow.flatten().is_some() && s.glow.flatten().is_some());
    assert!(!texts(&report).iter().any(|t| t.contains("different shadows")), "{:?}", texts(&report));
    // The same shadow on both: the symbol layer's is left out, said.
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{shadow}{}</renderer-v2></qgis>"#,
        symbol("fill", "SimpleFill", &shadow)
    );
    let mut report = Report::default();
    read_style(&qml, "polygons", &mut report).unwrap();
    assert!(texts(&report).iter().any(|t| t.contains("besides the layer's own")), "{:?}", texts(&report));

    // A renderer's effect saved on its own (no stack, no `enabled` attribute) is read; its blur from
    // before blurs had a unit is pixels, which QGIS reads as millimetres times 0.2645.
    let lone = r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="blur_level" value="10"/></Option></effect>"#;
    let qml = format!(
        r#"<qgis version="2.18.0"><renderer-v2 type="singleSymbol">{lone}{}</renderer-v2></qgis>"#,
        symbol("fill", "SimpleFill", "")
    );
    let mut report = Report::default();
    let s = read_style(&qml, "polygons", &mut report).unwrap();
    let sh = s.shadow.flatten().expect("the lone shadow");
    assert!((sh.blur - 1.5 * 2.645 * 96.0 / 25.4).abs() < 1e-3, "{sh:?}");
    // A graduated renderer by an expression keeps its first range's symbol: a shadow of a range
    // left out isn't the layer's.
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="graduatedSymbol" attr="value * 2"><ranges><range lower="0" upper="1" symbol="0" render="true"/><range lower="1" upper="2" symbol="1" render="true"/></ranges>
        <symbols><symbol type="fill" name="0" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"/></layer></symbol>
        <symbol type="fill" name="1" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"/>{shadow}</layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    let s = read_style(&qml, "polygons", &mut report).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(_))), "{:?}", s.renderer);
    assert_eq!((s.shadow, s.glow), (Some(None), Some(None)));

    // So does a rule-based renderer drawn with its first rule's symbol, its rules too many to
    // class by: a later rule's shadow isn't the layer's.
    let mut rules = String::new();
    for i in 0..202 {
        let sy = if i == 1 { "1" } else { "0" };
        rules.push_str(&format!(r#"<rule key="r{i}" symbol="{sy}" filter="&quot;value&quot; &gt; {i}"/>"#));
    }
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="RuleRenderer"><rules key="root">{rules}</rules>
        <symbols><symbol type="fill" name="0" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"/></layer></symbol>
        <symbol type="fill" name="1" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"/>{shadow}</layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    let s = read_style(&qml, "polygons", &mut report).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(_))), "{:?} {:?}", s.renderer, texts(&report));
    assert_eq!((s.shadow, s.glow), (Some(None), Some(None)));

    // An SVG fill's own symbol, read for its colour only: a blur, which RustGIS has none of, is
    // said.
    let blur = stack(&format!(r#"<effect type="blur">{on}</effect>"#));
    let svg = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1"><layer class="SVGFill" enabled="1"><Option type="Map"/>
        <symbol type="line" name="@0@0" alpha="1"><layer class="SimpleLine" enabled="1"><Option type="Map"/>{blur}</layer></symbol></layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    read_style(&svg, "polygons", &mut report).unwrap();
    assert!(texts(&report).iter().any(|t| t.contains("draw effects RustGIS hasn't: blurs")), "{:?}", texts(&report));
    // Its shadow is said too, a plain one says nothing.
    for (fx, said) in [(shadow.as_str(), true), ("", false)] {
        let svg = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1"><layer class="SVGFill" enabled="1"><Option type="Map"/>
            <symbol type="line" name="@0@0" alpha="1"><layer class="SimpleLine" enabled="1"><Option type="Map"/>{fx}</layer></symbol></layer></symbol></symbols></renderer-v2></qgis>"#
        );
        let mut report = Report::default();
        read_style(&svg, "polygons", &mut report).unwrap();
        assert_eq!(texts(&report).iter().any(|t| t.contains("of a pattern fill's lines or markers")), said, "{:?}", texts(&report));
    }

    // Each draw-effect note carries its loss code; a shadow that only changes the next effect
    // (QGIS's draw mode 0) is said as left out.
    let modifier = stack(
        r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="draw_mode" value="0"/></Option></effect>"#,
    );
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{modifier}{}</renderer-v2></qgis>"#,
        symbol("fill", "SimpleFill", &glow)
    );
    let mut report = Report::default();
    let s = read_style(&qml, "polygons", &mut report).unwrap();
    assert!(s.shadow.flatten().is_none() && s.glow.flatten().is_some(), "{:?} {:?}", s.shadow, s.glow);
    let coded = |code: rustgis_data::loss::LossCode, text: &str| report.notes.iter().any(|n| n.loss == Some(code) && n.text.contains(text));
    assert!(coded(rustgis_data::loss::LossCode::DroppedStyleEffect, "only change the next effect"), "{:?}", report.notes);
    assert!(coded(rustgis_data::loss::LossCode::ApproximatedStyleEffect, "drawn under the whole layer"), "{:?}", report.notes);
    assert!(
        report
            .notes
            .iter()
            .filter(|n| n.text.contains("shadow") || n.text.contains("glow") || n.text.contains("draw effects"))
            .all(|n| n.loss.is_some()),
        "{:?}",
        report.notes
    );

    // A shadow's own Multiply is said (RustGIS draws it normally, beneath the layer), Normal isn't;
    // an offset in map units is said with the effects' code.
    for (mode, said) in
        [(r#"<Option name="blend_mode" value="13"/>"#, true), ("", true), (r#"<Option name="blend_mode" value="0"/>"#, false)]
    {
        let fx = stack(&format!(
            r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/>{mode}<Option name="offset_unit" value="MapUnit"/></Option></effect>"#
        ));
        let qml = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol" referencescale="25000">{fx}{}</renderer-v2></qgis>"#,
            symbol("fill", "SimpleFill", "")
        );
        let mut report = Report::default();
        read_style(&qml, "polygons", &mut report).unwrap();
        assert_eq!(texts(&report).iter().any(|t| t.contains("blending modes")), said, "{:?}", texts(&report));
        assert!(
            report.notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedStyleEffect)
                && n.text.starts_with("a shadow's or glow's sizes in map units")),
            "{:?}",
            report.notes
        );
    }
    // A setting that is there but doesn't read is said, drawn at QGIS's default; a switched-off
    // stack inside the stack is passed over, not said as one RustGIS hasn't.
    for (bad, said) in
        [(r#"<Option name="offset_distance" value="x"/>"#, true), (r#"<Option name="color" value="nope"/>"#, true), ("", false)]
    {
        let fx = stack(&format!(
            r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="blend_mode" value="0"/>{bad}</Option></effect><effect enabled="0" type="effectStack">{shadow}</effect>"#
        ));
        let qml = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{fx}{}</renderer-v2></qgis>"#,
            symbol("fill", "SimpleFill", "")
        );
        let mut report = Report::default();
        let s = read_style(&qml, "polygons", &mut report).unwrap();
        assert!(s.shadow.flatten().is_some());
        let t = texts(&report);
        assert_eq!(t.iter().any(|t| t.contains("settings that don't read")), said, "{t:?}");
        assert!(!t.iter().any(|t| t.contains("stacks inside a stack")), "{t:?}");
    }
    // An opacity that doesn't read gives way to a transparency, as QGIS reads them; still said.
    let fx = stack(
        r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="opacity" value="bad"/><Option name="transparency" value="0.75"/></Option></effect>"#,
    );
    let qml =
        format!(r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{fx}{}</renderer-v2></qgis>"#, symbol("fill", "SimpleFill", ""));
    let mut report = Report::default();
    let s = read_style(&qml, "polygons", &mut report).unwrap();
    let sh = s.shadow.flatten().expect("a shadow");
    assert!((sh.opacity - 0.25).abs() < 1e-9, "{sh:?}");
    assert!(texts(&report).iter().any(|t| t.contains("settings that don't read")), "{:?}", texts(&report));
    // An opacity outside 0 to 1 is drawn at its nearest, said; one within it isn't.
    for (value, said) in [("1.5", true), ("-0.2", true), ("0.5", false)] {
        let fx = stack(&format!(
            r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="blend_mode" value="0"/><Option name="opacity" value="{value}"/></Option></effect>"#
        ));
        let qml = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{fx}{}</renderer-v2></qgis>"#,
            symbol("fill", "SimpleFill", "")
        );
        let mut report = Report::default();
        let s = read_style(&qml, "polygons", &mut report).unwrap();
        let sh = s.shadow.flatten().expect("a shadow");
        assert!((0.0..=1.0).contains(&sh.opacity), "{sh:?}");
        assert_eq!(texts(&report).iter().any(|t| t.contains("opacity outside 0 to 1")), said, "{value}: {:?}", texts(&report));
    }
    // The renderer's shadow, and two different ones in its symbol layers: those are left out, not
    // said to be drawn as the first.
    let other = stack(
        r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="offset_distance" value="5"/></Option></effect>"#,
    );
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol">{shadow}<symbols><symbol type="fill" name="0" alpha="1">
        <layer class="SimpleFill" enabled="1"><Option type="Map"/>{shadow}</layer><layer class="SimpleFill" enabled="1"><Option type="Map"/>{other}</layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    read_style(&qml, "polygons", &mut report).unwrap();
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("besides the layer's own")) && !t.iter().any(|t| t.contains("all drawn as the first")), "{t:?}");
    // Without the renderer's, the first is drawn and the difference said.
    let qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1">
        <layer class="SimpleFill" enabled="1"><Option type="Map"/>{shadow}</layer><layer class="SimpleFill" enabled="1"><Option type="Map"/>{other}</layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    read_style(&qml, "polygons", &mut report).unwrap();
    assert!(texts(&report).iter().any(|t| t.contains("all drawn as the first")), "{:?}", texts(&report));

    // A symbol of its own, as an annotation's or a layout item's: its shadow is said, a plain one
    // says nothing.
    let bare = format!(r#"<effect type="dropShadow">{on}</effect>"#);
    for (fx, said) in [(shadow.as_str(), true), (bare.as_str(), true), ("", false)] {
        let xml = format!(
            r#"<symbol type="fill" name="0" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"/>{fx}</layer></symbol>"#
        );
        let doc = roxmltree::Document::parse(&xml).unwrap();
        let mut report = Report::default();
        symbol::read_alone(doc.root_element(), "Notes", &mut report);
        assert_eq!(texts(&report).iter().any(|t| t.contains("drop shadows and outer glows of annotations")), said, "{:?}", texts(&report));
        // How it would be drawn isn't said of one left out.
        assert!(!texts(&report).iter().any(|t| t.contains("drawn with them") || t.contains("drawn under them")), "{:?}", texts(&report));
    }
}

/// A raster style file with `renderer` as its renderer and `pipe` after it in the pipe.
fn raster_qml(renderer: &str, pipe: &str) -> String {
    format!(
        r#"<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'><qgis version="4.2.3" layerType="Raster"><pipe>{renderer}{pipe}</pipe><blendMode>0</blendMode></qgis>"#
    )
}

#[test]
fn raster_renderers_read_as_rustgis_raster_styles() {
    use crate::raster::{RasterRenderer, Resampling, Stretch};
    let read = |renderer: &str, pipe: &str| {
        let mut report = Report::default();
        let s = read_style(&raster_qml(renderer, pipe), "R", &mut report).unwrap();
        (s, report)
    };
    // Pseudocolour, interpolated (SMV25's rock): a ramp from transparent white to grey over 0 to 1.
    let (s, report) = read(
        r##"<rasterrenderer type="singlebandpseudocolor" band="1" opacity="0.5" alphaBand="-1"><rastershader>
          <colorrampshader colorRampType="INTERPOLATED" clip="0" minimumValue="0" maximumValue="1">
            <item value="0" color="#ffffff" alpha="0" label="0"/><item value="1" color="#3f3f3f" alpha="255" label="1"/>
          </colorrampshader></rastershader></rasterrenderer>"##,
        r#"<brightnesscontrast brightness="51" contrast="-10" gamma="2"/><huesaturation saturation="0" grayscaleMode="0" colorizeOn="0" invertColors="0"/>
           <provider><resampling enabled="true" zoomedInResamplingMethod="bilinear" zoomedOutResamplingMethod="nearestNeighbour"/></provider>"#,
    );
    let r = s.raster.unwrap();
    let RasterRenderer::Stretch { band: 0, ramp, invert: false, .. } = &r.renderer else { panic!("{:?}", r.renderer) };
    assert_eq!((ramp.at(0.0).a(), ramp.at(1.0)), (0, Rgba::rgb(0x3f, 0x3f, 0x3f)));
    assert_eq!(r.stretch, Stretch::custom(0.0, 1.0));
    assert_eq!((r.brightness, r.contrast, r.gamma, r.resampling), (20.0, -10.0, 2.0, Resampling::Bilinear));
    assert_eq!(s.transparency, Some(50.0));
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // Discrete: classes up to each entry's value, the last open-ended; values outside clipped.
    let (s, _) = read(
        r##"<rasterrenderer type="singlebandpseudocolor" band="2"><rastershader><colorrampshader colorRampType="DISCRETE" clip="1" minimumValue="400" maximumValue="600">
            <item value="450" color="#ff0000"/><item value="500" color="#00ff00"/><item value="inf" color="#0000ff"/></colorrampshader></rastershader></rasterrenderer>"##,
        "",
    );
    let r = s.raster.unwrap();
    let RasterRenderer::Classify { band: 1, ramp, breaks, .. } = &r.renderer else { panic!("{:?}", r.renderer) };
    assert_eq!((breaks.len(), breaks[0], breaks[1]), (3, 450.0, 500.0));
    assert!(breaks[2].is_finite() && breaks[2] > 1e30, "inf kept as a number a project can hold");
    assert_eq!((ramp.pick(0, 3), ramp.pick(2, 3)), (Rgba::rgb(255, 0, 0), Rgba::rgb(0, 0, 255)));
    assert_eq!((r.mask.min, r.mask.max), (Some(400.0), Some(600.0)));

    // Exact and paletted: a colour per value, sorted; class labels are kept (#889).
    for renderer in [
        r##"<rasterrenderer type="singlebandpseudocolor" band="1"><rastershader><colorrampshader colorRampType="EXACT">
            <item value="7" color="#00ff00" label="Forest"/><item value="3" color="#ff0000" label="Water"/></colorrampshader></rastershader></rasterrenderer>"##,
        r##"<rasterrenderer type="paletted" band="1"><colorPalette><paletteEntry value="7" color="#00ff00" alpha="255" label="Forest"/><paletteEntry value="3" color="#ff0000" alpha="255" label="Water"/></colorPalette></rasterrenderer>"##,
    ] {
        let (s, report) = read(renderer, "");
        let r = s.raster.unwrap();
        let RasterRenderer::UniqueValues { band: 0, values, .. } = &r.renderer else { panic!("{:?}", r.renderer) };
        assert_eq!(values, &[(3.0, Rgba::rgb(255, 0, 0)), (7.0, Rgba::rgb(0, 255, 0))]);
        assert_eq!(r.renderer.class_label_for_value(3.0), Some("Water"));
        assert_eq!(r.renderer.class_label_for_value(7.0), Some("Forest"));
        assert!(report.notes.is_empty(), "clean labels give no notice: {:?}", report.notes);
    }

    // Interpolated ramps drop custom labels with a notice, while default numeric labels give none;
    // discrete, exact and paletted labels past MAX_LABEL are cut and reported with ChangedCut.
    let (s, report) = read(
        r##"<rasterrenderer type="singlebandpseudocolor" band="1"><rastershader><colorrampshader colorRampType="INTERPOLATED">
            <item value="0" color="#000000" label="Sea level"/><item value="100" color="#ffffff" label="Peak"/></colorrampshader></rastershader></rasterrenderer>"##,
        "",
    );
    assert!(matches!(s.raster.unwrap().renderer, RasterRenderer::Stretch { .. }));
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    assert_eq!(report.notes[0].kind, NoteKind::Skipped);
    assert!(report.notes[0].text.contains("2 interpolated colour ramp label"), "{:?}", report.notes);

    let long = "a".repeat(crate::symbology::MAX_LABEL + 25);
    let ok_len = "b".repeat(crate::symbology::MAX_LABEL);
    for (name, xml) in [
        (
            "EXACT",
            format!(
                r##"<rasterrenderer type="singlebandpseudocolor" band="1"><rastershader><colorrampshader colorRampType="EXACT">
                <item value="1" color="#ff0000" label="{long}"/><item value="2" color="#00ff00" label="{ok_len}"/></colorrampshader></rastershader></rasterrenderer>"##
            ),
        ),
        (
            "DISCRETE",
            format!(
                r##"<rasterrenderer type="singlebandpseudocolor" band="1"><rastershader><colorrampshader colorRampType="DISCRETE">
                <item value="10" color="#ff0000" label="{long}"/><item value="20" color="#00ff00" label="{ok_len}"/></colorrampshader></rastershader></rasterrenderer>"##
            ),
        ),
        (
            "paletted",
            format!(
                r##"<rasterrenderer type="paletted" band="1"><colorPalette><paletteEntry value="1" color="#ff0000" alpha="255" label="{long}"/><paletteEntry value="2" color="#00ff00" alpha="255" label="{ok_len}"/></colorPalette></rasterrenderer>"##
            ),
        ),
    ] {
        let (s, report) = read(&xml, "");
        let r = s.raster.unwrap();
        let kept = match &r.renderer {
            RasterRenderer::UniqueValues { .. } => r.renderer.class_label_for_value(1.0).unwrap(),
            RasterRenderer::Classify { .. } => r.renderer.class_label_for_index(0).unwrap(),
            other => panic!("{name}: unexpected {other:?}"),
        };
        assert_eq!(kept.chars().count(), crate::symbology::MAX_LABEL, "{name}");
        assert_eq!(report.notes.len(), 1, "{name}: {:?}", report.notes);
        assert_eq!(report.notes[0].loss, Some(rustgis_data::loss::LossCode::ChangedCut), "{name}: {:?}", report.notes);
        assert!(report.notes[0].text.contains("1 raster class label(s) cut"), "{name}: {:?}", report.notes);
    }
    let (_, clean_discrete) = read(
        &format!(
            r##"<rasterrenderer type="singlebandpseudocolor" band="1"><rastershader><colorrampshader colorRampType="DISCRETE">
            <item value="10" color="#ff0000" label="{ok_len}"/></colorrampshader></rastershader></rasterrenderer>"##
        ),
        "",
    );
    assert!(clean_discrete.notes.is_empty(), "labels within MAX_LABEL give no notice: {:?}", clean_discrete.notes);

    // Grey: black to white, stretched to its enhancement's bounds; a value made transparent and
    // a user no-data value hide those values.
    let gray = r#"<rasterrenderer type="singlebandgray" grayBand="1" gradient="BlackToWhite"><rasterTransparency><singleValuePixelList>
          <pixelListEntry min="-9999" max="-9999" percentTransparent="100"/><pixelListEntry min="1" max="5" percentTransparent="50"/></singleValuePixelList></rasterTransparency>
          <contrastEnhancement><minValue>10</minValue><maxValue>200</maxValue><algorithm>StretchToMinimumMaximum</algorithm></contrastEnhancement></rasterrenderer>"#;
    let qml = raster_qml(gray, "").replace(
        "</qgis>",
        r#"<noData><noDataList bandNo="1" useSrcNoData="1"><noDataRange min="0" max="0"/></noDataList></noData></qgis>"#,
    );
    let mut report = Report::default();
    let r = read_style(&qml, "R", &mut report).unwrap().raster.unwrap();
    let RasterRenderer::Stretch { ramp, .. } = &r.renderer else { panic!() };
    assert_eq!((ramp.at(0.0), ramp.at(1.0)), (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 255, 255)));
    assert_eq!(r.stretch, Stretch::custom(10.0, 200.0));
    assert_eq!(r.mask.values, [-9999.0, 0.0]);
    assert!(report.notes.iter().any(|n| n.text.contains("in part")), "{:?}", report.notes);

    // Multiband: RGB from 1-based bands, a stretch per band; a canvas-wide cut follows the view.
    let (s, _) = read(
        r#"<rasterrenderer type="multibandcolor" redBand="3" greenBand="2" blueBand="1">
          <redContrastEnhancement><minValue>1</minValue><maxValue>2</maxValue><algorithm>StretchToMinimumMaximum</algorithm></redContrastEnhancement>
          <greenContrastEnhancement><minValue>3</minValue><maxValue>4</maxValue><algorithm>StretchToMinimumMaximum</algorithm></greenContrastEnhancement>
          <blueContrastEnhancement><minValue>5</minValue><maxValue>6</maxValue><algorithm>StretchToMinimumMaximum</algorithm></blueContrastEnhancement></rasterrenderer>"#,
        "",
    );
    let r = s.raster.unwrap();
    assert_eq!(r.renderer, RasterRenderer::Rgb { red: 2, green: 1, blue: 0 });
    assert_eq!(r.stretch, Stretch::custom_bands([[1.0, 2.0], [3.0, 4.0], [5.0, 6.0]]));
    let (s, _) = read(
        r#"<rasterrenderer type="singlebandgray" grayBand="1"><minMaxOrigin><limits>CumulativeCut</limits><extent>UpdatedCanvas</extent><cumulativeCutLower>0.02</cumulativeCutLower><cumulativeCutUpper>0.98</cumulativeCutUpper></minMaxOrigin>
          <contrastEnhancement><minValue>10</minValue><maxValue>200</maxValue><algorithm>StretchToMinimumMaximum</algorithm></contrastEnhancement></rasterrenderer>"#,
        "",
    );
    let r = s.raster.unwrap();
    assert!(
        r.dra && matches!(r.stretch, Stretch::PercentClip { low, high } if (low - 2.0).abs() < 1e-9 && (high - 2.0).abs() < 1e-9),
        "{r:?}"
    );

    // Hillshade as shaded relief; hue and saturation and contours are noted.
    let (s, report) = read(
        r#"<rasterrenderer type="hillshade" band="1" azimuth="300" angle="35" zfactor="2" multidirection="0"/>"#,
        r#"<huesaturation saturation="-30" grayscaleMode="0" colorizeOn="0" invertColors="0"/>"#,
    );
    assert_eq!(
        s.raster.unwrap().renderer,
        RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 300.0,
            altitude: 35.0,
            z_factor: 2.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        }
    );
    assert!(report.notes.iter().any(|n| n.text.contains("saturation")));
    let (s, report) = read(r#"<rasterrenderer type="contour" band="1"/>"#, "");
    assert!(s.raster.is_none() && report.notes.iter().any(|n| n.text.contains("contour")));
    // Nonsense bands and values: nothing, without a crash, and noted.
    for bad in [r#"<rasterrenderer type="singlebandgray" grayBand="0"/>"#, r#"<rasterrenderer type="paletted" band="99999999999"/>"#] {
        let (s, report) = read(bad, "");
        assert!(s.raster.is_none() && report.notes.iter().any(|n| n.text.contains("couldn't read")), "{bad}: {report:?}");
    }
}

/// A raster's brightness, contrast, gamma, cumulative cut or deviations past what RustGIS takes is
/// drawn as the nearest it does, and noted with both values and a loss code, as a file's are; at
/// the ends of the ranges nothing is.
#[test]
fn raster_settings_past_rustgis_ranges_are_noted() {
    use crate::raster::Stretch;
    let read = |origin: &str, pipe: &str| {
        let gray = format!(
            r#"<rasterrenderer type="singlebandgray" grayBand="1"><minMaxOrigin><extent>UpdatedCanvas</extent>{origin}</minMaxOrigin>
              <contrastEnhancement><minValue>10</minValue><maxValue>200</maxValue><algorithm>StretchToMinimumMaximum</algorithm></contrastEnhancement></rasterrenderer>"#
        );
        let mut report = Report::default();
        let s = read_style(&raster_qml(&gray, pipe), "R", &mut report).unwrap().raster.unwrap();
        let notes: Vec<_> = report.notes.into_iter().map(|n| (n.kind, n.loss, n.text)).collect();
        (s, notes)
    };
    let cut = |lower: &str, upper: &str| {
        format!(
            "<limits>CumulativeCut</limits><cumulativeCutLower>{lower}</cumulativeCutLower><cumulativeCutUpper>{upper}</cumulativeCutUpper>"
        )
    };
    let deviations = |n: &str| format!("<limits>StdDev</limits><stdDevFactor>{n}</stdDevFactor>");
    let enhanced = |b: &str, c: &str, g: &str| format!(r#"<brightnesscontrast brightness="{b}" contrast="{c}" gamma="{g}"/>"#);
    let noted =
        |texts: &[&str]| texts.iter().map(|t| (NoteKind::Approximated, Some(LossCode::ChangedRepaired), t.to_string())).collect::<Vec<_>>();

    let (s, notes) = read(&cut("0.6", "0.98"), &enhanced("300", "-101", "20"));
    assert_eq!((s.brightness, s.contrast, s.gamma), (100.0, -100.0, 10.0));
    assert!(matches!(s.stretch, Stretch::PercentClip { low: 49.0, high } if (high - 2.0).abs() < 1e-9), "{:?}", s.stretch);
    assert_eq!(
        notes,
        noted(&[
            "its raster brightness of 300, drawn as 255",
            "its raster contrast of -101, drawn as -100",
            "its raster gamma of 20, drawn as 10",
            "its raster cumulative cut from 0.6 to 0.98, drawn from 0.49 to 0.98",
        ])
    );
    let (s, notes) = read(&deviations("12"), "");
    assert_eq!(s.stretch, Stretch::StandardDeviation { n: 10.0 });
    assert_eq!(notes, noted(&["its raster stretch of 12 standard deviations, drawn as 10"]));
    for (origin, pipe) in [
        (cut("0", "1"), enhanced("255", "100", "10")),
        (cut("0.49", "0.51"), enhanced("-255", "-100", "0.1")),
        (deviations("0.1"), String::new()),
        (deviations("10"), String::new()),
    ] {
        let (mut s, notes) = read(&origin, &pipe);
        assert_eq!(notes, [], "{origin} {pipe}");
        assert_eq!(s.bring_into_range(), [], "{origin} {pipe}: it opens again as it is");
    }
}

/// `singlebandcolordata` (web tiles and pre-coloured RGBA rasters) leaves the layer in RustGIS's
/// default look with no note, while still reading opacity and noting pipe/renderer adjustments
/// RustGIS doesn't apply there; unknown renderers stay noted as skipped.
#[test]
fn singlebandcolordata_is_not_a_loss_and_notes_unapplied_pipe_settings() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    for file in ["provider-xyz.qgs", "provider-wms.qgs", "provider-arcgismapserver.qgs"] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let mut report = Report::default();
        let p = read_project(&text, "/p/qgs", &mut report).unwrap();
        assert_eq!(p.layers.len(), 1, "{file}");
        assert!(p.layers[0].style.raster.is_none(), "{file}");
        assert_eq!(p.layers[0].style.transparency, None, "{file}: opacity 1 stays default opaque");
        assert!(
            !report.notes.iter().any(|n| n.text.contains("singlebandcolordata") || n.text.contains("raster colouring")),
            "{file}: {:?}",
            report.notes
        );
        assert!(report.notes.is_empty(), "{file}: {:?}", report.notes);
    }
    // Opacity on `singlebandcolordata` still carries over with no note.
    let xyz = std::fs::read_to_string(root.join("provider-xyz.qgs")).unwrap();
    let mut report = Report::default();
    let p = read_project(
        &xyz.replace(r#"opacity="1" type="singlebandcolordata""#, r#"opacity="0.4" type="singlebandcolordata""#),
        "/p/qgs",
        &mut report,
    )
    .unwrap();
    assert_eq!(p.layers[0].style.transparency, Some(60.0));
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    let tile_qgs = |renderer: &str, pipe: &str, extra: &str| {
        format!(
            r#"<qgis version="3.42.0"><projectlayers><maplayer type="raster">
              <id>osm</id><layername>OSM</layername><provider>wms</provider>
              <datasource>type=xyz&amp;url=https://tile.openstreetmap.org/%7Bz%7D/%7Bx%7D/%7By%7D.png&amp;zmax=19&amp;zmin=0</datasource>
              <pipe>{renderer}{pipe}</pipe>{extra}</maplayer></projectlayers></qgis>"#
        )
    };
    let read_tile = |renderer: &str, pipe: &str, extra: &str| {
        let mut report = Report::default();
        let p = read_project(&tile_qgs(renderer, pipe, extra), "", &mut report).unwrap();
        (p.layers.into_iter().next().unwrap(), report)
    };

    // Clean tile layer with opacity and neutral pipe settings: no notes.
    let (l, report) = read_tile(
        r#"<rasterrenderer type="singlebandcolordata" opacity="0.75" alphaBand="-1" band="1"/>"#,
        r#"<brightnesscontrast brightness="0" contrast="0" gamma="1"/>
           <huesaturation saturation="0" grayscaleMode="0" colorizeOn="0" invertColors="0"/>
           <provider><resampling enabled="false" zoomedInResamplingMethod="nearestNeighbour"/></provider>"#,
        "",
    );
    assert!(l.style.raster.is_none());
    assert_eq!(l.style.transparency, Some(25.0));
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // Pipe and renderer adjustments RustGIS doesn't draw on `singlebandcolordata` are still noted.
    for (renderer, pipe, extra, expected) in [
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<brightnesscontrast brightness="51" contrast="0" gamma="1"/>"#,
            "",
            "brightness, contrast and gamma",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<brightnesscontrast brightness="0" contrast="-15" gamma="1"/>"#,
            "",
            "brightness, contrast and gamma",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<brightnesscontrast brightness="0" contrast="0" gamma="1.5"/>"#,
            "",
            "brightness, contrast and gamma",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<huesaturation saturation="-30" grayscaleMode="0" colorizeOn="0" invertColors="0"/>"#,
            "",
            "hue and saturation",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<provider><resampling enabled="true" zoomedInResamplingMethod="bilinear"/></provider>"#,
            "",
            "resampling",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<provider><resampling enabled="true" zoomedInResamplingMethod="nearestNeighbour" zoomedOutResamplingMethod="bilinear"/></provider>"#,
            "",
            "resampling",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            r#"<rasterresampler zoomedOutResampler="bilinear"/>"#,
            "",
            "resampling",
        ),
        (r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="2" band="1"/>"#, "", "", "a raster band as its transparency"),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"><rasterTransparency><singleValuePixelList>
              <pixelListEntry min="0" max="0" percentTransparent="100"/></singleValuePixelList></rasterTransparency></rasterrenderer>"#,
            "",
            "",
            "transparent pixel values",
        ),
        (
            r#"<rasterrenderer type="singlebandcolordata" opacity="1" alphaBand="-1" band="1"/>"#,
            "",
            r#"<noData><noDataList bandNo="1" useSrcNoData="0"><noDataRange min="0" max="0"/></noDataList></noData>"#,
            "values set as no data",
        ),
    ] {
        let (l, report) = read_tile(renderer, pipe, extra);
        assert!(l.style.raster.is_none());
        assert!(
            report.notes.iter().any(|n| n.kind == NoteKind::Approximated && n.text.contains(expected)),
            "{expected}: {:?}",
            report.notes
        );
        assert!(
            !report.notes.iter().any(|n| n.text.contains("singlebandcolordata") || n.text.contains("raster colouring")),
            "{expected}: {:?}",
            report.notes
        );
    }

    // An unknown renderer name still reports as skipped (left out).
    let (l, report) = read_tile(r#"<rasterrenderer type="madeup" opacity="1" alphaBand="-1" band="1"/>"#, "", "");
    assert!(l.style.raster.is_none());
    assert!(
        report.notes.iter().any(|n| n.kind == NoteKind::Skipped && n.text == "its raster colouring (madeup renderer)"),
        "{:?}",
        report.notes
    );
}

/// QGIS's annotation items come in as graphics, in z order, with their look; what RustGIS draws
/// differently or not at all is noted.
#[test]
fn annotations_carry_over_as_graphics() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("annotations-styled.qgs")).unwrap();
    let mut report = Report::default();
    let project = read_project(&text, "/p/qgs", &mut report).unwrap();
    let layer = project.layers.iter().find(|l| l.kind == "annotation").unwrap();
    assert_eq!((layer.name.as_str(), layer.crs.as_deref()), ("styled annotations", Some("EPSG:2056")));
    let kinds: Vec<&str> = layer.annotations.iter().map(|a| a.graphic.kind).collect();
    // The polygon (z -1) first, the bold text (z 5) last; the box of the centred text under it.
    assert_eq!(kinds.first(), Some(&"polygon"), "{kinds:?}");
    assert_eq!(layer.annotations.last().and_then(|a| a.graphic.text.as_deref()), Some("right, bold, red"));
    // Switched off and SVG: left out.
    let texts: Vec<&str> = layer.annotations.iter().filter_map(|a| a.graphic.text.as_deref()).collect();
    assert!(!texts.contains(&"switched off"), "{texts:?}");
    assert!(texts.contains(&"html text"), "HTML read as plain text: {texts:?}");
    assert_eq!(kinds.iter().filter(|k| **k == "picture").count(), 1, "{kinds:?}");

    let bold = layer.annotations.last().unwrap().graphic.clone();
    assert!(bold.bold && !bold.italic, "{bold:?}");
    assert_eq!((bold.fill, bold.align, bold.font_size), (Some(Rgba::rgb(200, 0, 0)), Some(TextAlign::Right), Some(14.0)));
    assert_eq!(bold.geometry, rustgis_data::Geometry::Point(rustgis_geom::Coord::new(2697000.0, 1261800.0)));
    let italic = layer.annotations.iter().find(|a| a.graphic.text.as_deref() == Some("turned, italic")).unwrap();
    // 4 mm in typographic points.
    assert!(italic.graphic.italic && !italic.graphic.bold && (italic.graphic.font_size.unwrap() - 4.0 * 72.0 / 25.4).abs() < 1e-3);
    let square = layer.annotations.iter().find(|a| a.graphic.kind == "point" && a.graphic.fill == Some(Rgba::rgb(255, 0, 0))).unwrap();
    assert!((square.graphic.size.unwrap() - 4.0 * 96.0 / 25.4).abs() < 1e-3, "{square:?}");
    let line = layer.annotations.iter().find(|a| a.graphic.outline == Some(Rgba::rgb(0, 0, 255))).unwrap();
    assert_eq!(line.graphic.kind, "line");
    let Some(rustgis_data::Geometry::Polygon(rings)) = layer.annotations.first().map(|a| &a.graphic.geometry) else { panic!() };
    assert_eq!(rings[0].len(), 2, "the hole is kept");
    // The centred text's box: its background with its frame's outline, under the text.
    let at = layer.annotations.iter().position(|a| a.graphic.text.as_deref() == Some("centred in a box")).unwrap();
    let boxed = &layer.annotations[at - 1].graphic;
    assert_eq!((boxed.kind, boxed.fill, boxed.outline), ("rectangle", Some(Rgba::rgb(255, 255, 180)), Some(Rgba::rgb(200, 0, 0))));
    // The picture: its file from the project's folder, fitted keeping its aspect; its frame over it.
    let pic = layer.annotations.iter().position(|a| a.picture.is_some()).unwrap();
    assert_eq!(layer.annotations[pic].picture.as_deref(), Some("/p/qgs/../data/picture.png"));
    assert!(layer.annotations[pic].keep_aspect);
    assert_eq!(layer.annotations[pic + 1].graphic.kind, "rectangle");
    // The main annotation layer, over the others.
    let main = project.main_annotations.as_ref().unwrap();
    assert_eq!((main.name.as_str(), main.annotations.len()), ("Annotations", 1));

    let said = |part: &str| report.notes.iter().any(|n| n.layer == "styled annotations" && n.text.contains(part));
    for part in [
        "a switched-off annotation",
        "an SVG picture annotation",
        "4 text annotations, centred on their points",
        "a turned text annotation, drawn level",
        "a text annotation in HTML",
        "sized at a reference scale",
        "a text along a line, drawn level",
        "a rectangle text aligned to a side of its box",
        "a rectangle text of a fixed size",
        "marker annotation of another shape, drawn as a circle",
        "symbol of dashes",
        "text annotations in DejaVu Sans",
        "rectangle texts, drawn on their own lines rather than wrapped",
    ] {
        assert!(said(part), "{part}: {:#?}", report.notes);
    }
}

/// An annotation's line symbol of an arrow line is drawn as the arrow's body, in one colour.
#[test]
fn an_annotations_arrow_line_is_drawn_as_its_body() {
    // The styled annotations' first line, its simple line swapped for an arrow line with no outline.
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("annotations-styled.qgs")).unwrap();
    let start = text.find(r#"<layer class="SimpleLine" enabled="1" id="{29d5d8ec"#).unwrap();
    let end = start + text[start..].find("</layer>").unwrap() + "</layer>".len();
    let arrow = format!(
        r#"<layer class="ArrowLine" enabled="1" pass="0"><Option type="Map"><Option name="arrow_width" value="2"/><Option name="arrow_start_width" value="1"/></Option>{}</layer>"#,
        arrow_fill("1", "200,100,0,255", "0,0,0,255", "0.3", "no")
    );
    let text = format!("{}{arrow}{}", &text[..start], &text[end..]);
    let mut report = Report::default();
    let project = read_project(&text, "/p/qgs", &mut report).unwrap();
    let layer = project.layers.iter().find(|l| l.kind == "annotation").unwrap();
    let line = layer.annotations.iter().find(|a| a.graphic.outline == Some(Rgba::rgb(200, 100, 0))).unwrap();
    assert_eq!(line.graphic.kind, "line");
    // Its widest body (2 mm), not its outline's width, which it hasn't.
    assert!((line.graphic.width.unwrap() - 2.0 * 96.0 / 25.4).abs() < 1e-3, "{line:?}");
    // The fixture's one other plain symbol is said; the arrow isn't counted with it.
    assert!(report.notes.iter().any(|n| n.text.starts_with("an annotation's symbol of dashes, offsets, patterns")), "{:?}", report.notes);
    // Said as an arrow alone (not also as a plain symbol): its heads left out, with its code.
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.text.contains("symbol with an arrow line, drawn as one plain line in its top layer's colour and width")
                && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedArrowLine)),
        "{:?}",
        report.notes
    );
    // A body wider than a graphic's line goes is cut to it when it becomes one, said.
    let wide = text.replace(r#"<Option name="arrow_width" value="2"/>"#, r#"<Option name="arrow_width" value="25"/>"#);
    let mut report = Report::default();
    let project = read_project(&wide, "/p/qgs", &mut report).unwrap();
    let layer = project.layers.iter().find(|l| l.kind == "annotation").unwrap();
    let line = layer.annotations.iter().find(|a| a.graphic.outline == Some(Rgba::rgb(200, 100, 0))).unwrap();
    assert!(crate::graphics::cut(&line.graphic), "{line:?}");
    assert!(report.notes.iter().any(|n| n.kind == NoteKind::Approximated && n.text.contains("line larger")), "{:?}", report.notes);
    // An arrow with an offset, which the graphic's line hasn't, is said by the same one note (the
    // plain note stays the fixture's one other symbol's: the arrow isn't counted in it).
    let offset = text
        .replace(r#"<Option name="arrow_width" value="2"/>"#, r#"<Option name="arrow_width" value="2"/><Option name="offset" value="1"/>"#);
    let mut report = Report::default();
    read_project(&offset, "/p/qgs", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.starts_with("an annotation's symbol of dashes, offsets")), "{:?}", report.notes);
    assert!(
        report.notes.iter().any(|n| n.text.contains("without heads, outline, offset, dashes, markers or the layers under it")),
        "{:?}",
        report.notes
    );
}

/// A point text without an alignment (a file from before QGIS wrote one) is left aligned, as
/// QGIS reads it; a picture naming no file and a huge font are noted.
#[test]
fn annotation_defaults_and_limits() {
    let qgs = r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>N</layername><items>
        <item type="pointtext" text="old" x="1" y="2"/>
        <item type="pointtext" text="huge" x="1" y="2"><pointTextFormat><text-style fontSize="900" fontSizeUnit="Point"/></pointTextFormat></item>
        <item type="picture" path="" xMin="0" yMin="0" xMax="1" yMax="1"/>
      </items></maplayer></projectlayers></qgis>"#;
    let mut report = Report::default();
    let p = read_project(qgs, "", &mut report).unwrap();
    let a = &p.layers[0].annotations;
    assert_eq!(a[0].graphic.align, Some(TextAlign::Left));
    let said = |part: &str| report.notes.iter().any(|n| n.text.contains(part));
    assert!(said("a picture annotation that names no picture"), "{:?}", report.notes);
    assert!(said("an annotation with a text longer, a font"), "{:?}", report.notes);
}

/// An HTML text's tags are dropped (and its head, as QGIS's editor writes it), but a `<` that
/// opens no tag (`a < b`, or one never closed) is kept as text, with what follows it; white
/// space and entities are read as HTML reads them.
#[test]
fn html_annotation_texts_keep_a_lone_less_than() {
    for (html, plain) in [
        ("<b>a</b> &lt; b", "a < b"),
        ("x < 3 and y > 2", "x < 3 and y > 2"),
        ("1 <2 <b>bold</b>", "1 <2 bold"),
        ("left<br>right", "left\nright"),
        ("never closed <b", "never closed <b"),
        // As QGIS's text editor writes it (Qt's `toHtml`): the head and its style aren't text,
        // the source's line breaks and indents are white space, paragraphs are lines.
        (
            "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 4.0//EN\" \"http://www.w3.org/TR/REC-html40/strict.dtd\">\n<html><head><meta name=\"qrichtext\" content=\"1\" /><style type=\"text/css\">\np, li { white-space: pre-wrap; }\n</style></head><body style=\" font-family:'Sans'; font-size:10pt;\">\n<p style=\" margin-top:0px;\">Hello   <b>bold</b></p>\n<p style=\" margin-top:0px;\">World &#233;&#xE9;&nbsp;!</p></body></html>",
            "Hello bold\nWorld éé !",
        ),
        ("&unknown; &amp;lt;", "&unknown; &lt;"),
        // Qt's empty paragraph is one blank line; blocks left open still break lines; table cells
        // stay apart; a comment holding a `>` is dropped; a control character isn't text.
        ("<p>a</p>\n<p style=\"-qt-paragraph-type:empty;\"><br /></p>\n<p>b</p>", "a\n\nb"),
        ("<p>one<p>two<ul><li>x<li>y</ul>", "one\ntwo\nx\ny"),
        ("<table><tr><td>a</td><td>b</td></tr></table>", "a b"),
        ("a<!-- x > y -->b", "ab"),
        ("bell&#7;&#+65;&#0;", "bell&#7;&#+65;&#0;"),
    ] {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>N</layername><items>
        <item type="pointtext" text="{}" x="1" y="2"><pointTextFormat><text-style allowHtml="1"/></pointTextFormat></item>
      </items></maplayer></projectlayers></qgis>"#,
            html.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\n', "&#10;")
        );
        let mut report = Report::default();
        let p = read_project(&qgs, "", &mut report).unwrap();
        assert_eq!(p.layers[0].annotations[0].graphic.text.as_deref(), Some(plain), "{html}");
    }
    // Many a `<` with no `>` after it: read in linear time (a quadratic scan of 200,000 would
    // take minutes), each kept.
    // As many an `&` with no `;`.
    for lone in ["<".repeat(200_000), "&".repeat(200_000)] {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>N</layername><items>
        <item type="pointtext" text="{}" x="1" y="2"><pointTextFormat><text-style allowHtml="1"/></pointTextFormat></item>
      </items></maplayer></projectlayers></qgis>"#,
            lone.replace('&', "&amp;").replace('<', "&lt;")
        );
        let started = std::time::Instant::now();
        let p = read_project(&qgs, "", &mut Report::default()).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        assert_eq!(p.layers[0].annotations[0].graphic.text.as_ref().map(String::len), Some(200_000));
    }
}

/// What `push` clamps, `cut` says it cuts (and so the import notes it): a negative width or size,
/// and letter spacing outside its range, as well as the limits above.
#[test]
fn graphics_cut_counts_every_clamp() {
    let point = rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0));
    let with = |f: &dyn Fn(&mut crate::graphics::Graphic)| {
        let mut g = crate::graphics::Graphic::new("point", point.clone());
        f(&mut g);
        crate::graphics::cut(&g)
    };
    assert!(!with(&|g| g.width = Some(2.0)));
    assert!(with(&|g| g.width = Some(-1.0)));
    assert!(with(&|g| g.size = Some(-0.5)));
    assert!(with(&|g| g.letter_spacing = 60.0));
    assert!(with(&|g| g.letter_spacing = -60.0));
    assert!(!with(&|g| g.letter_spacing = 2.0));
    assert!(with(&|g| g.letter_spacing = f32::INFINITY));
    assert!(with(&|g| g.letter_spacing = f32::NAN));
}

/// QGIS 4 (on Qt 6) weighs fonts from 100 to 1000, QGIS 3 from 0 to 99: a normal weight in
/// either isn't bold.
#[test]
fn font_weights_read_on_both_scales() {
    for (weight, bold) in [("50", false), ("75", true), ("400", false), ("600", true), ("700", true)] {
        let qml = format!(
            r#"<qgis><labeling type="simple"><settings><text-style fieldName="name" fontWeight="{weight}"/></settings></labeling></qgis>"#
        );
        let mut report = Report::default();
        let s = read_style(&qml, "layer", &mut report).unwrap();
        assert_eq!(s.labels.unwrap().default.bold, bold, "weight {weight}");
    }
}

/// Every generated style and project in `testdata/qgis` reads, each project with its layers.
#[test]
fn every_corpus_file_reads() {
    const PASSWORD: &str = "qgis-corpus-private-password-73194";
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis");
    let files = |dir: &str, extensions: &[&str]| {
        let mut paths: Vec<_> = std::fs::read_dir(root.join(dir)).unwrap().map(|e| e.unwrap().path()).collect();
        paths.retain(|path| path.is_file() && path.extension().and_then(|e| e.to_str()).is_some_and(|e| extensions.contains(&e)));
        paths.sort();
        paths
    };
    // Pin the corpus sizes so a regeneration cannot silently drop fixtures.
    let styles = files("generated/qml", &["qml"]);
    assert_eq!(styles.len(), 143, "style corpus changed: {styles:?}");
    // Raster image markers' files are found from the style's folder and the project's.
    let mut read = |source: &str, _: Option<&SvgColours>| {
        use base64::Engine;
        let b64 = match source.strip_prefix("base64:") {
            Some(b64) => b64.to_string(),
            None => base64::engine::general_purpose::STANDARD.encode(std::fs::read(source).map_err(|_| (super::IMAGE_UNOPENED, false))?),
        };
        Ok((b64, 0.5, false))
    };
    for path in &styles {
        let text = std::fs::read_to_string(path).unwrap();
        let dir = path.parent().unwrap().to_string_lossy().to_string();
        let mut report = Report::default();
        super::read_style(&text, "layer", &dir, &mut read, &mut report).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        // A note coded as drawn otherwise is of that kind, so the import's summary counts it as
        // the log does.
        for n in report.notes.iter().filter(|n| n.loss.is_some_and(|c| c.spec().kind == rustgis_data::loss::LossKind::Approximated)) {
            assert_eq!(n.kind, NoteKind::Approximated, "{}: {n:?}", path.display());
        }
        // By the file's name: the checkout's own folders may contain anything.
        let name = path.file_name().unwrap().to_string_lossy();
        if name.starts_with("symbol-raster-marker-") {
            assert!(
                !report.notes.iter().any(|n| n.text.starts_with("raster image markers whose")),
                "{}: {:?}",
                path.display(),
                report.notes
            );
        }
        // SVG markers draw their file; QGIS's own library's are circles, and say why.
        if name.starts_with("symbol-svg-marker-") {
            let circles: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).filter(|n| n.starts_with("SVG markers")).collect();
            let expected: &[&str] = if name == "symbol-svg-marker-library.qml" { &[SVG_LIBRARY] } else { &[] };
            assert_eq!(circles, expected, "{}", path.display());
        }
    }
    let projects = files("generated/qgs", &["qgs", "qgz"]);
    assert_eq!(projects.len(), 44, "project corpus changed: {projects:?}");
    for path in &projects {
        let bytes = std::fs::read(path).unwrap();
        let text = if path.extension().is_some_and(|e| e == "qgz") {
            let entries = rustgis_data::zip::read_matching_within(&bytes, |n| n.ends_with(".qgs"), 64 << 20).unwrap();
            String::from_utf8(entries.into_iter().next().unwrap().1).unwrap()
        } else {
            String::from_utf8(bytes).unwrap()
        };
        // The worktree path itself may contain "secret"; use a distinct credential sentinel.
        let text = text.replace("password='secret'", &format!("password='{PASSWORD}'"));
        let dir = path.parent().unwrap().to_string_lossy().to_string();
        let mut report = Report::default();
        let project = super::read_project(&text, &dir, &mut read, &mut report).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(!report.notes.iter().any(|n| n.text.starts_with("raster image markers whose")), "{}: {:?}", path.display(), report.notes);
        assert!(!project.layers.is_empty(), "{}: no layers", path.display());
        if path.file_name().unwrap() == "svg-markers.qgs" {
            let mut circles: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).filter(|n| n.starts_with("SVG markers")).collect();
            circles.sort_unstable();
            circles.dedup();
            assert_eq!(circles, [SVG_LIBRARY], "{:?}", report.notes);
        }
        // The PostGIS and SQL Server projects' made-up password reaches neither the layers nor the notes.
        assert!(!format!("{project:?} {report:?}").contains(PASSWORD), "{}: the password came through", path.display());
    }
}

#[test]
fn marker_and_hashed_lines_carry_over_as_strokes_of_marks() {
    // As SMV25 writes them: a line (offset to the left), then marks at its ends in three layers (a
    // picture, a triangle and a font character, offset), then QGIS 2's hash marks at an interval.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols>
      <symbol type="line" name="0" alpha="1">
        <layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="0,0,0,255"/><Option name="line_width" value="0.5"/>
          <Option name="offset" value="-0.5"/></Option></layer>
        <layer class="MarkerLine" enabled="1" pass="2"><Option type="Map">
          <Option name="placements" value="FirstVertex|LastVertex"/><Option name="rotate" value="1"/><Option name="interval" value="3"/>
          <Option name="offset" value="0.5"/><Option name="offset_unit" value="MM"/><Option name="average_angle_length" value="4"/></Option>
          <symbol type="marker" name="@0@1" alpha="0.5">
            <layer class="SvgMarker" enabled="1"><Option type="Map"><Option name="name" value="arrow.svg"/>
              <Option name="color" value="242,242,242,255"/><Option name="size" value="1"/><Option name="offset" value="0.12,-0.35"/><Option name="offset_unit" value="MM"/></Option></layer>
            <layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="triangle"/><Option name="color" value="0,136,208,255"/>
              <Option name="outline_color" value="0,0,0,255"/><Option name="outline_width" value="0.2"/><Option name="size" value="2"/><Option name="angle" value="90"/></Option></layer>
            <layer class="FontMarker" enabled="1"><Option type="Map"><Option name="chr" value="{"/><Option name="font" value="DKM_Symbole"/>
              <Option name="color" value="0,0,0,255"/><Option name="size" value="1"/></Option></layer>
          </symbol>
        </layer>
        <layer class="HashLine" enabled="1"><prop k="placement" v="interval"/><prop k="interval" v="2"/><prop k="interval_unit" v="MM"/>
          <prop k="hash_length" v="3"/><prop k="hash_angle" v="30"/><prop k="rotate" v="0"/>
          <symbol type="line" name="@0@2" alpha="1"><layer class="SimpleLine" enabled="1"><prop k="line_color" v="0,0,255,255"/><prop k="line_width" v="0.3"/></layer></symbol>
        </layer>
      </symbol></symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    let s = read_style(qml, "Rail", &mut report).unwrap();
    let strokes = s.line_strokes.unwrap();
    let mm = 96.0 / 25.4;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    assert_eq!(strokes.len(), 5, "{strokes:?}");
    assert!(strokes[0].markers.is_none());
    // An offset to the left stays to the left (it used to be taken as none).
    assert!(near(strokes[0].offset, -0.5 * mm), "{:?}", strokes[0]);

    // The picture: a circle in its colour (the symbol's opacity on it), offset along and across.
    let (pic, m) = (strokes[1], strokes[1].markers.unwrap());
    assert_eq!((m.mark, m.at), (LineMark::Marker(Marker::Circle), Placements::FIRST.with(Placements::LAST)));
    assert_eq!(pic.color, Some(Rgba::new(242, 242, 242, 128)));
    assert!(near(m.offset_along, 0.12 * mm) && near(pic.offset, (0.5 - 0.35) * mm), "{pic:?}");
    assert!(near(m.size, mm) && near(m.average_angle, 4.0 * mm) && m.rotate && m.outline.is_none());
    // The average angle's length in its own unit, `average_angle_unit` (4 pixels, not 4 mm).
    let px = qml.replace(
        r#"<Option name="average_angle_length" value="4"/>"#,
        r#"<Option name="average_angle_length" value="4"/><Option name="average_angle_unit" value="Pixel"/>"#,
    );
    let m = read_style(&px, "Rail", &mut Report::default()).unwrap().line_strokes.unwrap()[1].markers.unwrap();
    assert!(m.average_angle > 0.0 && m.average_angle < 2.0 * mm, "4 pixels: {}", m.average_angle);
    assert_eq!(pic.level, Some(2));

    // The triangle: its outline, its angle, offset only by the line's.
    let (tri, m) = (strokes[2], strokes[2].markers.unwrap());
    assert_eq!((m.mark, m.angle, m.outline), (LineMark::Marker(Marker::Triangle), 90.0, Some(Rgba::new(0, 0, 0, 128))));
    assert!(near(tri.width.unwrap(), 0.2 * mm) && near(tri.offset, 0.5 * mm) && near(m.size, 2.0 * mm));

    // The font character: its family's, in its colour, of its size.
    let (chr, m) = (strokes[3], strokes[3].markers.unwrap());
    assert_eq!(m.mark, LineMark::Marker(Marker::Char(Glyph::new('{', "DKM_Symbole"))));
    assert_eq!(chr.color, Some(Rgba::new(0, 0, 0, 128)));
    assert!(near(m.size, mm) && near(chr.offset, 0.5 * mm), "{chr:?}");

    // QGIS 2's hash marks: upright, at their angle, the line's colour and width.
    let (hash, m) = (strokes[4], strokes[4].markers.unwrap());
    assert_eq!((m.mark, m.at, m.rotate, m.angle), (LineMark::Hash, Placements::INTERVAL, false, 30.0));
    assert_eq!(hash.color, Some(Rgba::rgb(0, 0, 255)));
    assert!(near(m.interval, 2.0 * mm) && near(m.size, 3.0 * mm) && near(hash.width.unwrap(), 0.3 * mm));

    // Only the picture isn't drawn as QGIS draws it.
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    assert!(report.notes.iter().any(|n| n.kind == NoteKind::Approximated && n.text.contains("SVG markers")), "{:?}", report.notes);

    // A placement on curves is drawn at the vertices; one QGIS adds later is left out, and said.
    let other = qml.replace("FirstVertex|LastVertex", "CurvePoint|SomethingNew");
    let mut report = Report::default();
    let s = read_style(&other, "Rail", &mut report).unwrap();
    assert_eq!(s.line_strokes.unwrap()[1].markers.unwrap().at, Placements::VERTICES);
    let said = |kind: NoteKind, part: &str| report.notes.iter().any(|n| n.kind == kind && n.text.contains(part));
    assert!(said(NoteKind::Approximated, "curve points") && said(NoteKind::Skipped, "\"somethingnew\""), "{:?}", report.notes);
}

/// A line style of one arrow line, its settings `arrow` (QGIS's `Option`s) and its fill symbol's
/// layers `fill`, as QGIS 4.4.0 saves them.
fn arrow_qml(line_alpha: &str, arrow: &str, fill: &str) -> String {
    format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols>
      <symbol type="line" name="0" alpha="{line_alpha}">
        <layer class="ArrowLine" enabled="1" pass="0"><Option type="Map">{arrow}</Option>{fill}</layer>
      </symbol></symbols></renderer-v2></qgis>"#
    )
}

/// A simple fill of colour `color`, outlined in `outline` `width` mm wide (`style`), in a fill
/// symbol of opacity `alpha`.
fn arrow_fill(alpha: &str, color: &str, outline: &str, width: &str, style: &str) -> String {
    format!(
        r#"<symbol type="fill" name="@0@0" alpha="{alpha}"><layer class="SimpleFill" enabled="1" pass="0"><Option type="Map">
          <Option name="color" type="QString" value="{color}"/><Option name="style" type="QString" value="solid"/>
          <Option name="outline_color" type="QString" value="{outline}"/><Option name="outline_style" type="QString" value="{style}"/>
          <Option name="outline_width" type="QString" value="{width}"/><Option name="outline_width_unit" type="QString" value="MM"/>
        </Option></layer></symbol>"#
    )
}

#[test]
fn arrow_lines_carry_over_as_arrows() {
    use crate::symbology::{ArrowHalf, ArrowHeads, LineArrow};
    let mm = 96.0 / 25.4;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let read = |qml: &str| {
        let mut report = Report::default();
        let strokes = read_style(qml, "Flows", &mut report).unwrap().line_strokes.unwrap_or_default();
        (strokes, report)
    };
    let said = |report: &Report, kind: NoteKind, part: &str| report.notes.iter().any(|n| n.kind == kind && n.text.contains(part));
    // As QGIS 4.4.0 saves its case B with an offset: heads at both ends, the left half, straight,
    // one arrow per part, every size in its own unit.
    let settings = r#"<Option name="arrow_start_width" type="QString" value="1"/><Option name="arrow_start_width_unit" type="QString" value="MM"/>
        <Option name="arrow_type" type="QString" value="1"/><Option name="arrow_width" type="QString" value="2"/>
        <Option name="arrow_width_unit" type="QString" value="MM"/><Option name="head_length" type="QString" value="3"/>
        <Option name="head_length_unit" type="QString" value="MM"/><Option name="head_thickness" type="QString" value="12"/>
        <Option name="head_thickness_unit" type="QString" value="Point"/><Option name="head_type" type="QString" value="2"/>
        <Option name="is_curved" type="QString" value="0"/><Option name="is_repeated" type="QString" value="0"/>
        <Option name="offset" type="QString" value="-1.5"/><Option name="offset_unit" type="QString" value="MM"/>
        <Option name="ring_filter" type="QString" value="0"/>"#;
    let (strokes, report) =
        read(&arrow_qml("1", settings, &arrow_fill("1", "21,101,192,255,rgb:0.08,0.4,0.75,1", "0,0,0,255", "0.2", "solid")));
    assert_eq!(strokes.len(), 1, "{strokes:?}");
    let (s, a) = (strokes[0], strokes[0].arrow.unwrap());
    assert_eq!((a.heads, a.half, a.curved, a.per_segment), (ArrowHeads::Both, ArrowHalf::Left, false, false));
    assert!(near(a.start_width, mm) && near(a.end_width, 2.0 * mm) && near(a.head_length, 3.0 * mm), "{a:?}");
    // 12 points: QGIS's points are 1/72 inch.
    assert!(near(a.head_thickness, 12.0 * 96.0 / 72.0), "{a:?}");
    assert_eq!((s.color, a.outline), (Some(Rgba::rgb(21, 101, 192)), Some(Rgba::rgb(0, 0, 0))));
    assert!(near(s.width.unwrap(), 0.2 * mm) && near(s.offset, -1.5 * mm), "{s:?}");
    assert!(s.markers.is_none() && s.dash.is_none());
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // Settings QGIS leaves out take a new QGIS arrow's; the line's and its fill's opacity fade
    // both colours; an outline that isn't drawn is none.
    let (strokes, report) = read(&arrow_qml("0.5", "", &arrow_fill("0.5", "255,0,0,255", "0,0,255,255", "0.3", "no")));
    let (s, a) = (strokes[0], strokes[0].arrow.unwrap());
    assert_eq!(a, LineArrow::default());
    assert_eq!((s.color, s.offset), (Some(Rgba::new(255, 0, 0, 64)), 0.0));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let (strokes, _) = read(&arrow_qml("0.5", "", &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")));
    assert_eq!(strokes[0].arrow.unwrap().outline, Some(Rgba::new(0, 0, 255, 128)));

    // A hairline outline (no width) is a point wide; sizes past RustGIS's are its largest: said.
    let big =
        r#"<Option name="head_length" value="50"/><Option name="head_length_unit" value="MM"/><Option name="arrow_width" value="-1"/>"#;
    let (strokes, report) = read(&arrow_qml("1", big, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0", "solid")));
    let (s, a) = (strokes[0], strokes[0].arrow.unwrap());
    assert_eq!((s.width, a.outline), (Some(1.0), Some(Rgba::rgb(0, 0, 255))));
    assert_eq!((a.head_length, a.end_width), (crate::symbology::MAX_ARROW_SIZE, 0.0));
    assert!(said(&report, NoteKind::Approximated, "hairline outlines of arrow lines"), "{:?}", report.notes);
    assert!(said(&report, NoteKind::Approximated, "arrow line widths and heads outside 0 to 100 points"), "{:?}", report.notes);
    // Each with its loss code, so `--strict`, Python and MCP see it.
    assert!(report.notes.iter().all(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedArrowLine)), "{:?}", report.notes);
    // A negative length alone is said too, as is one too large to turn into points.
    let odd = r#"<Option name="arrow_width" value="-1"/><Option name="head_length" value="1e308"/><Option name="head_type" value="7"/>"#;
    let (strokes, report) = read(&arrow_qml("1", odd, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")));
    let a = strokes[0].arrow.unwrap();
    assert_eq!((a.end_width, a.head_length, a.heads), (0.0, crate::symbology::MAX_ARROW_SIZE, ArrowHeads::End));
    assert!(said(&report, NoteKind::Approximated, "arrow line widths and heads outside 0 to 100 points"), "{:?}", report.notes);
    assert!(said(&report, NoteKind::Approximated, "heads of a kind RustGIS doesn't read (7)"), "{:?}", report.notes);
    // A long unread value is quoted in part.
    let long = format!(r#"<Option name="arrow_type" value="{}"/>"#, "x".repeat(500));
    let (_, report) = read(&arrow_qml("1", &long, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")));
    assert!(said(&report, NoteKind::Approximated, &format!("({}…), drawn whole", "x".repeat(16))), "{:?}", report.notes);
    // As are curve and repeat settings that don't read: taken as on, QGIS's default.
    let (strokes, report) = read(&arrow_qml(
        "1",
        r#"<Option name="is_curved" value="abc"/><Option name="is_repeated" value="true"/>"#,
        &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid"),
    ));
    let a = strokes[0].arrow.unwrap();
    assert!(a.curved && a.per_segment, "{a:?}");
    assert!(said(&report, NoteKind::Approximated, "curve or repeat settings RustGIS doesn't read (abc)"), "{:?}", report.notes);
    assert_eq!(report.notes.len(), 1, "{:?}", report.notes);
    // An outline wider, or an offset further, than any stroke goes is drawn at that limit, as it
    // would read back from a saved project: said.
    let far = r#"<Option name="offset" value="-80"/><Option name="offset_unit" value="MM"/>"#;
    let (strokes, report) = read(&arrow_qml("1", far, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "60", "solid")));
    assert_eq!((strokes[0].width, strokes[0].offset), (Some(crate::symbology::MAX_STROKE_WIDTH), -crate::symbology::MAX_STROKE_OFFSET));
    assert!(said(&report, NoteKind::Approximated, "outlines wider than 50 points, drawn 50 wide"), "{:?}", report.notes);
    assert!(said(&report, NoteKind::Approximated, "offsets past 100 points, drawn 100 points to their side"), "{:?}", report.notes);
    // An offset too large to turn into points is past the limit, not none; an outline width too
    // large to turn isn't used (here, a hairline), said.
    let huge = r#"<Option name="offset" value="-1e308"/><Option name="offset_unit" value="MM"/>"#;
    let (strokes, report) = read(&arrow_qml("1", huge, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "1e308", "solid")));
    assert_eq!((strokes[0].width, strokes[0].offset), (Some(1.0), -crate::symbology::MAX_STROKE_OFFSET));
    assert!(
        said(&report, NoteKind::Approximated, "outline widths too large or not a number")
            && said(&report, NoteKind::Approximated, "offsets past"),
        "{:?}",
        report.notes
    );
    // So is one too large for a float either way, one not a number (`NaN`, `abc`), a simple line's in the fill
    // symbol, or a transparent layer's below a shown hairline (which stays a hairline).
    let infinite = arrow_fill("1", "255,0,0,255", "0,0,255,255", "1e400", "solid");
    let below = arrow_fill("1", "255,0,0,255", "0,0,255,255", "-1e400", "solid");
    let nan = arrow_fill("1", "255,0,0,255", "0,0,255,255", "NaN", "solid");
    let text = arrow_fill("1", "255,0,0,255", "0,0,255,255", "abc", "solid");
    let line = arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid").replace(
        "<layer class=\"SimpleFill\"",
        "<layer class=\"SimpleLine\" enabled=\"1\"><Option type=\"Map\"><Option name=\"line_width\" value=\"1e308\"/></Option></layer><layer class=\"SimpleFill\"",
    );
    let hidden = arrow_fill("1", "255,0,0,255", "0,0,255,255", "0", "solid").replace(
        "<layer class=\"SimpleFill\"",
        "<layer class=\"SimpleFill\" enabled=\"1\"><Option type=\"Map\"><Option name=\"outline_color\" value=\"0,0,0,0\"/><Option name=\"outline_width\" value=\"1e308\"/></Option></layer><layer class=\"SimpleFill\"",
    );
    for fill in [&infinite, &below, &nan, &text, &line, &hidden] {
        let (strokes, report) = read(&arrow_qml("1", "", fill));
        assert!(strokes[0].width.is_some_and(|w| w < 1.2), "{strokes:?}");
        assert!(said(&report, NoteKind::Approximated, "outline widths too large or not a number"), "{:?}", report.notes);
    }
    assert_eq!(read(&arrow_qml("1", "", &hidden)).0[0].width, Some(1.0));
    // An offset that isn't a number is none, said.
    let (strokes, report) =
        read(&arrow_qml("1", r#"<Option name="offset" value="abc"/>"#, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")));
    assert_eq!(strokes[0].offset, 0.0);
    assert!(said(&report, NoteKind::Approximated, "offsets that don't read as a number"), "{:?}", report.notes);
    // As is one too large for a float, which reads as infinite.
    let past = r#"<Option name="offset" value="-1e400"/><Option name="head_length" value="1e400"/>"#;
    let (strokes, report) = read(&arrow_qml("1", past, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")));
    assert_eq!(
        (strokes[0].offset, strokes[0].arrow.unwrap().head_length),
        (-crate::symbology::MAX_STROKE_OFFSET, crate::symbology::MAX_ARROW_SIZE)
    );
    assert!(
        said(&report, NoteKind::Approximated, "offsets past") && !said(&report, NoteKind::Approximated, "don't read"),
        "{:?}",
        report.notes
    );
    // A shown outline of no width is a hairline, whatever width a layer whose outline is off has.
    let two = arrow_fill("1", "255,0,0,255", "0,0,255,255", "0", "solid").replace(
        "<layer class=\"SimpleFill\"",
        "<layer class=\"SimpleFill\" enabled=\"1\"><Option type=\"Map\"><Option name=\"outline_style\" value=\"no\"/><Option name=\"outline_width\" value=\"0.26\"/></Option></layer><layer class=\"SimpleFill\"",
    );
    let (strokes, report) = read(&arrow_qml("1", "", &two));
    assert_eq!(strokes[0].width, Some(1.0));
    assert!(said(&report, NoteKind::Approximated, "filled with a pattern or several layers"), "{:?}", report.notes);
    assert!(
        said(&report, NoteKind::Approximated, "hairline") && !said(&report, NoteKind::Approximated, "outlines wider"),
        "{:?}",
        report.notes
    );
    // Only the limit passed is said: the offset alone, the outline alone.
    let (_, report) = read(&arrow_qml("1", far, &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")));
    assert!(!said(&report, NoteKind::Approximated, "outlines wider than"), "{:?}", report.notes);
    assert!(said(&report, NoteKind::Approximated, "offsets past"), "{:?}", report.notes);
    let (_, report) = read(&arrow_qml("1", "", &arrow_fill("1", "255,0,0,255", "0,0,255,255", "60", "solid")));
    assert!(
        said(&report, NoteKind::Approximated, "outlines wider than") && !said(&report, NoteKind::Approximated, "offsets past"),
        "{:?}",
        report.notes
    );
    // A length that isn't a number takes a new QGIS arrow's, said.
    let (strokes, report) = read(&arrow_qml(
        "1",
        r#"<Option name="head_length" value="abc"/>"#,
        &arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid"),
    ));
    assert_eq!(strokes[0].arrow.unwrap().head_length, LineArrow::default().head_length);
    assert!(said(&report, NoteKind::Approximated, "don't read as a number"), "{:?}", report.notes);
    assert!(!said(&report, NoteKind::Approximated, "widths and heads outside"), "{:?}", report.notes);

    // An arrow line as a line pattern fill's line: a hatch as wide as its body, said.
    let fill = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1">
        <layer class="LinePatternFill" enabled="1"><Option type="Map"><Option name="distance" value="5"/></Option>
          <symbol type="line" name="@0@0" alpha="1"><layer class="ArrowLine" enabled="1"><Option type="Map"><Option name="arrow_width" value="2"/></Option>{}</layer></symbol>
        </layer></symbol></symbols></renderer-v2></qgis>"#,
        arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "no")
    );
    let mut report = Report::default();
    let fills = read_style(&fill, "Areas", &mut report).unwrap().fill_layers.unwrap_or_default();
    let hatch = fills.iter().find_map(|f| match f.pattern {
        crate::fills::FillPattern::Hatch { width, .. } => Some((f.color, width)),
        _ => None,
    });
    let (color, width) = hatch.unwrap_or_else(|| panic!("{fills:?}"));
    assert_eq!(color, Some(Rgba::rgb(255, 0, 0)));
    assert!(near(width, 2.0 * mm), "{width}");
    assert!(said(&report, NoteKind::Approximated, "arrow lines in line pattern fills"), "{:?}", report.notes);
    assert!(said(&report, NoteKind::Approximated, "without heads or outline"), "{:?}", report.notes);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.text.contains("without heads") && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedArrowLine)),
        "{:?}",
        report.notes
    );
    // A body wider than a hatch goes: the widest hatch, as the note says.
    let wide = fill.replace(r#"<Option name="arrow_width" value="2"/>"#, r#"<Option name="arrow_width" value="25"/>"#);
    let fills = read_style(&wide, "Areas", &mut Report::default()).unwrap().fill_layers.unwrap_or_default();
    assert!(
        fills.iter().any(|f| matches!(f.pattern, crate::fills::FillPattern::Hatch { width, .. } if width == crate::fills::MAX_HATCH_WIDTH)),
        "{fills:?}"
    );

    // A pattern fill is filled in its colour; an arrow line without its fill symbol is left out.
    let hatched = arrow_fill("1", "255,0,0,255", "0,0,255,255", "0.3", "solid")
        .replace(r#"<Option name="style" type="QString" value="solid"/>"#, r#"<Option name="style" type="QString" value="b_diagonal"/>"#);
    let (strokes, report) = read(&arrow_qml("1", "", &hatched));
    assert!(strokes[0].arrow.is_some());
    assert!(said(&report, NoteKind::Approximated, "arrow lines filled with a pattern"), "{:?}", report.notes);
    let (strokes, report) = read(&arrow_qml("1", "", ""));
    assert!(strokes.is_empty(), "{strokes:?}");
    assert!(said(&report, NoteKind::Skipped, "arrow lines without their fill symbol"), "{:?}", report.notes);
    assert!(report.notes.iter().all(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedArrowLine)), "{:?}", report.notes);
}

/// Symbols inside symbols, nested past any real file (arrow lines in line pattern fills, or fill
/// symbols in line pattern fills), are read to a depth and left out past it, said, so the reading
/// stays well within a thread's stack.
#[test]
fn symbols_nested_past_a_depth_are_left_out_not_overflowing() {
    for (open, close) in [
        (
            r#"<layer class="LinePatternFill" enabled="1"><symbol type="line" name="l" alpha="1"><layer class="ArrowLine" enabled="1"><symbol type="fill" name="f" alpha="1">"#,
            "</symbol></layer></symbol></layer>",
        ),
        (r#"<layer class="LinePatternFill" enabled="1"><symbol type="fill" name="f" alpha="1">"#, "</symbol></layer>"),
    ] {
        // Under the 256 elements a document may nest at all.
        let deep = 200 / open.matches('<').count();
        let qml = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
            open.repeat(deep),
            close.repeat(deep)
        );
        let mut report = Report::default();
        let read = read_style(&qml, "Deep", &mut report);
        assert!(read.is_ok(), "{:?}", read.err());
        assert!(
            report.notes.iter().any(|n| n.text.contains("symbols nested deeper than 64 elements")
                && n.loss == Some(rustgis_data::loss::LossCode::DroppedSymbolLayers)),
            "{:?}",
            report.notes
        );
    }
}

#[test]
fn a_font_marker_without_its_character_draws_qgiss_a_and_escaped_ones_are_decoded() {
    let props = |chr: Option<&str>| -> Vec<(String, String)> {
        chr.map(|c| vec![("chr".to_string(), c.to_string()), ("font".to_string(), "DKM_Symbole".to_string())]).unwrap_or_default()
    };
    let char_of = |chr: Option<&str>| match symbol::font_char(&props(chr), "Signs", &mut Report::default()) {
        Some(Marker::Char(g)) => g.ch,
        other => panic!("{other:?}"),
    };
    // QGIS draws its default `A` for a font marker with no character or an empty one.
    assert_eq!((char_of(None), char_of(Some(""))), ('A', 'A'));
    // It saves some characters as their code between two `~!_#!#_!~`.
    assert_eq!(char_of(Some("~!_#!#_!~1~!_#!#_!~")), '\u{1}');
    assert_eq!(char_of(Some("~!_#!#_!~10~!_#!#_!~x")), '\n');
    // A broken escape is read as it is.
    assert_eq!((char_of(Some("~!_#!#_!~1")), char_of(Some("~!_#!#_!~x~!_#!#_!~"))), ('~', '~'));
    assert_eq!(char_of(Some("@")), '@');
}

#[test]
fn marker_symbols_of_several_layers_carry_over_as_marks_turned_by_their_field() {
    // SMV25's signs: a white character under a coloured one, the symbol turned by `- "WINKEL"`;
    // then a square anchored at its top left, offset, at an angle.
    let dd = |expr: &str| {
        format!(
            r#"<data_defined_properties><Option type="Map"><Option value="" type="QString" name="name"/><Option type="Map" name="properties">
            <Option type="Map" name="angle"><Option value="true" type="bool" name="active"/><Option value="{expr}" type="QString" name="expression"/>
            <Option value="3" type="int" name="type"/></Option></Option><Option value="collection" type="QString" name="type"/></Option></data_defined_properties>"#
        )
    };
    let font = |chr: &str, color: &str, size: &str| {
        format!(
            r#"<layer class="FontMarker" enabled="1"><Option type="Map"><Option name="chr" value="{chr}"/><Option name="font" value="DKM_Symbole"/>
            <Option name="color" value="{color}"/><Option name="size" value="{size}"/><Option name="size_unit" value="MM"/>
            <Option name="horizontal_anchor_point" value="1"/><Option name="vertical_anchor_point" value="1"/></Option>{}</layer>"#,
            dd("- &quot;WINKEL&quot;")
        )
    };
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
        font(";", "255,255,255,255", "0.9"),
        font("L", "0,136,208,255", "1")
    );
    let mut report = Report::default();
    let s = read_style(&qml, "Signs", &mut report).unwrap();
    let mm = 96.0 / 25.4;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let marks = s.line_strokes.clone().unwrap();
    assert_eq!(marks.len(), 2, "{marks:?}");
    let (under, over) = (marks[0].markers.unwrap(), marks[1].markers.unwrap());
    assert_eq!(under.mark, LineMark::Marker(Marker::Char(Glyph::new(';', "DKM_Symbole"))));
    assert_eq!(marks[0].color, Some(Rgba::rgb(255, 255, 255)));
    assert_eq!(over.mark, LineMark::Marker(Marker::Char(Glyph::new('L', "DKM_Symbole"))));
    assert!(near(under.size, 0.9 * mm) && near(over.size, mm) && under.rotate && over.rotate, "they turn");
    // The top layer is the symbol (the legend's).
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!() };
    assert_eq!((sym.marker, sym.fill), (Marker::Char(Glyph::new('L', "DKM_Symbole")), Rgba::rgb(0, 136, 208)));
    assert_eq!(s.marker_rotation, Some(Some(crate::symbology::MarkerRotation { field: "WINKEL".into(), counterclockwise: true })));
    assert!(!report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);
    // Applied to a point layer, its markers turn.
    let mut layer = crate::Layer::new(1, rustgis_data::Dataset::new("signs", rustgis_data::GeometryType::Point, vec![]));
    s.apply(&mut layer);
    assert_eq!(layer.marker_rotation.as_ref().map(|r| r.field.as_str()), Some("WINKEL"));
    assert_eq!(layer.line_strokes.len(), 2);

    // A square anchored at its top left, offset and at an angle: one mark, shifted by half its size.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
      <layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="square"/><Option name="color" value="0,0,0,255"/>
        <Option name="size" value="4"/><Option name="offset" value="1,-2"/><Option name="offset_unit" value="MM"/><Option name="angle" value="30"/>
        <Option name="horizontal_anchor_point" value="0"/><Option name="vertical_anchor_point" value="0"/></Option></layer>
      </symbol></symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    let s = read_style(qml, "Signs", &mut report).unwrap();
    let marks = s.line_strokes.unwrap();
    let m = marks[0].markers.unwrap();
    assert_eq!(marks.len(), 1);
    assert!(near(m.offset_along, 3.0 * mm) && near(marks[0].offset, 0.0) && m.angle == 30.0, "{marks:?}");
    assert_eq!(s.marker_rotation, Some(None), "not turned by a field");
    assert!(!report.notes.iter().any(|n| n.text.contains("turned markers")), "{:?}", report.notes);

    // One plain layer stays the symbol alone, as before.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
      <layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="star"/><Option name="color" value="200,0,0,255"/></Option></layer>
      </symbol></symbols></renderer-v2></qgis>"#;
    let s = read_style(qml, "Signs", &mut Report::default()).unwrap();
    assert_eq!(s.line_strokes, Some(Vec::new()));
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!() };
    assert_eq!(sym.marker, Marker::Star);

    // An angle from any other expression turns the markers by that expression.
    let other = qml.replace("</layer>", &format!("{}</layer>", dd("&quot;A&quot; * 2")));
    let mut report = Report::default();
    let s = read_style(&other, "Signs", &mut report).unwrap();
    assert_eq!(s.marker_rotation, Some(None));
    assert_eq!(s.symbol_by.and_then(|b| b.angle).as_deref(), Some(r#""A" * 2"#));
    assert!(!report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);

    // Classes of one layer: an antenna that keeps still where a cliff turns by the field. The
    // antenna's single plain character becomes a mark that doesn't turn; the cliff's turns.
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="Symbol"><categories>
          <category value="Antenne" symbol="0" label="Antenne" render="true"/><category value="Fels" symbol="1" label="Fels" render="true"/></categories>
          <symbols><symbol type="marker" name="0" alpha="1">{}</symbol><symbol type="marker" name="1" alpha="1">{}</symbol></symbols></renderer-v2></qgis>"#,
        font("D", "0,0,0,255", "1.3").replace(&dd("- &quot;WINKEL&quot;"), ""),
        font("P", "0,0,0,255", "1.5")
    );
    let mut report = Report::default();
    let s = read_style(&qml, "Signs", &mut report).unwrap();
    assert_eq!(s.marker_rotation.clone().flatten().map(|r| r.field), Some("WINKEL".into()));
    let Some(Renderer::Unique { class_strokes, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    let still = class_strokes.get("Antenne").unwrap();
    assert_eq!(still.len(), 1);
    assert!(!still[0].markers.unwrap().rotate, "the antenna keeps still");
    // The cliff's one centred character turns as the symbol does: no marks of its own.
    assert!(!class_strokes.contains_key("Fels"), "{class_strokes:?}");
    let turned = |r: &Report| r.notes.iter().any(|n| n.text.contains("turned by different fields"));
    assert!(!turned(&report), "{:?}", report.notes);
    // Classes turned by different fields all turn by the first: said.
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="Symbol"><categories>
          <category value="Antenne" symbol="0" label="Antenne" render="true"/><category value="Fels" symbol="1" label="Fels" render="true"/></categories>
          <symbols><symbol type="marker" name="0" alpha="1">{}</symbol><symbol type="marker" name="1" alpha="1">{}</symbol></symbols></renderer-v2></qgis>"#,
        font("D", "0,0,0,255", "1.3"),
        font("P", "0,0,0,255", "1.5").replace(&dd("- &quot;WINKEL&quot;"), &dd("&quot;RICHTUNG&quot;"))
    );
    let mut report = Report::default();
    let s = read_style(&qml, "Signs", &mut report).unwrap();
    assert_eq!(s.marker_rotation.flatten().map(|r| r.field), Some("WINKEL".into()));
    assert!(turned(&report), "{:?}", report.notes);
    // A switched-off class's field turns nothing: the shown one's does, and nothing is said.
    let qml = qml.replace(r#"label="Antenne" render="true""#, r#"label="Antenne" render="false""#).replace("WINKEL", "W2");
    let mut report = Report::default();
    let s = read_style(&qml, "Signs", &mut report).unwrap();
    assert_eq!(s.marker_rotation.flatten().map(|r| r.field), Some("RICHTUNG".into()));
    assert!(!turned(&report), "{:?}", report.notes);

    // QGIS 2's `dd_properties` are still noted.
    let old = r#"<qgis version="2.18.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">
      <layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="star"/></Option>
      <dd_properties><Option type="Map" name="angle"><Option name="active" value="true"/></Option></dd_properties></layer>
      </symbol></symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    read_style(old, "Signs", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);
}

const SVG_LIBRARY: &str = "SVG markers whose file isn't beside the project or style (or is one of QGIS's own SVG library, which RustGIS doesn't include), drawn as circles";

/// An SVG marker layer showing `file`, 4 mm wide, with `extra` settings.
fn svg_marker(file: &str, extra: &str) -> String {
    format!(
        r#"<layer class="SvgMarker" enabled="1"><Option type="Map"><Option name="name" value="{file}"/><Option name="size" value="4"/>
        <Option name="size_unit" value="MM"/><Option name="color" value="30,150,60,255"/>{extra}</Option></layer>"#
    )
}

/// A reader giving every source as an SVG of `body`, half as tall as wide; one with `param(` is
/// painted in the colours given, which its text then tells apart.
fn svg_reader(body: &'static str) -> impl FnMut(&str, Option<&SvgColours>) -> Result<(String, f32, bool), (&'static str, bool)> {
    use base64::Engine;
    move |source, colours| {
        let colours = colours.filter(|_| body.contains("param("));
        let svg = format!("<svg><!--{source} {colours:?}-->{body}</svg>");
        Ok((base64::engine::general_purpose::STANDARD.encode(svg), 0.5, colours.is_some()))
    }
}

#[test]
fn svg_markers_draw_their_file_read_once_from_the_style_folder() {
    use crate::symbology::Picture;
    let picture = |source: &str| Marker::Picture(Picture::new(&svg_reader("")(source, None).unwrap().0));
    // A file beside the style, and one embedded in it.
    for (file, asked_for) in [("./pins/a.svg", "/styles/pins/a.svg"), ("base64:PHN2Zy8+", "base64:PHN2Zy8+")] {
        let mut asked = Vec::new();
        let mut svg = svg_reader("");
        let mut read = |source: &str, colours: Option<&SvgColours>| {
            asked.push(source.to_string());
            svg(source, colours)
        };
        let mut report = Report::default();
        let twice = format!("{}{}", svg_marker(file, ""), svg_marker(file, ""));
        let s = super::read_style(&marker_qml("1", &twice), "Pins", "/styles", &mut read, &mut report).unwrap();
        assert_eq!(asked, [asked_for], "read once");
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
        assert_eq!(sym.marker, picture(asked_for));
        assert!((sym.size - 4.0 * 96.0 / 25.4).abs() < 1e-3, "its width: {}", sym.size);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    // Along a line, the SVG is the mark.
    let line = |sub: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1">
            <layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="placements" value="Interval"/><Option name="interval" value="5"/></Option>
            <symbol type="marker" name="@0@0" alpha="1">{sub}</symbol></layer></symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let mut report = Report::default();
    let s = super::read_style(&line(&svg_marker("base64:QUJD", "")), "Road", "", &mut svg_reader(""), &mut report).unwrap();
    assert_eq!(s.line_strokes.unwrap()[0].markers.map(|m| m.mark), Some(LineMark::Marker(picture("base64:QUJD"))));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // A path from an expression along a line says so, as a point's does.
    let by_expression = |file: &str| {
        svg_marker(file, "").replace(
            "</layer>",
            r#"<data_defined_properties><Option type="Map"><Option type="Map" name="properties"><Option type="Map" name="name">
            <Option value="true" type="bool" name="active"/><Option value="&quot;icon&quot;" type="QString" name="expression"/>
            <Option value="3" type="int" name="type"/></Option></Option></Option></data_defined_properties></layer>"#,
        )
    };
    let expression = "SVG markers whose image comes from a field or an expression, which RustGIS doesn't evaluate, drawn as circles";
    for qml in [marker_qml("1", &by_expression("")), line(&by_expression(""))] {
        let mut report = Report::default();
        super::read_style(&qml, "Pins", "", &mut svg_reader(""), &mut report).unwrap();
        assert!(report.notes.iter().any(|n| n.text == expression), "{:?}", report.notes);
    }

    // The raster marker's notes, said of image markers.
    let anchored = r#"<Option name="fixedAspectRatio" value="2"/><Option name="horizontal_anchor_point" value="0"/>"#;
    let faded = line(&svg_marker("base64:QUJD", anchored)).replace(r#"name="@0@0" alpha="1""#, r#"name="@0@0" alpha="0.5""#);
    let mut report = Report::default();
    super::read_style(&faded, "Road", "", &mut svg_reader(""), &mut report).unwrap();
    let mut notes: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    notes.sort_unstable();
    assert_eq!(
        notes,
        [
            "image markers along lines anchored off their centre, drawn centred",
            "image markers of a fixed aspect ratio, drawn in their image's own",
            "see-through image markers, drawn opaque",
        ]
    );
    let mut report = Report::default();
    let qml = marker_qml("1", &svg_marker("base64:QUJD", r#"<Option name="fixedAspectRatio" value="2"/>"#));
    super::read_style(&qml, "Pins", "", &mut svg_reader(""), &mut report).unwrap();
    assert_eq!(
        report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
        ["image markers of a fixed aspect ratio, drawn in their image's own"]
    );
}

#[test]
fn svg_markers_rustgis_cant_draw_are_circles_in_their_colour_and_say_why() {
    let unopened = |_: &str, _: Option<&SvgColours>| Err((super::IMAGE_UNOPENED, false));
    for (file, dir, note) in [
        ("", "/styles", "SVG markers with no image, drawn as circles"),
        (
            "https://example.invalid/a.svg",
            "/styles",
            "SVG markers whose image is at a web address, which RustGIS doesn't fetch, drawn as circles",
        ),
        ("//host/share/a.svg", "/styles", "SVG markers whose image is on a network share, which RustGIS doesn't open, drawn as circles"),
        (
            "attachment:///a.svg",
            "/styles",
            "SVG markers whose image is kept inside the .qgz project, which RustGIS doesn't read it from, drawn as circles",
        ),
        (
            "C:a.svg",
            "/styles",
            "SVG markers whose image file is relative to a drive's working folder, which no project folder tells, drawn as circles",
        ),
        ("arrows/Arrow_01.svg", "", "SVG markers whose image file is relative to a folder the import wasn't given, drawn as circles"),
        ("arrows/Arrow_01.svg", "/styles", SVG_LIBRARY),
        ("/gone/a.svg", "/styles", "SVG markers whose image file doesn't open, drawn as circles"),
    ] {
        let mut report = Report::default();
        let s = super::read_style(&marker_qml("1", &svg_marker(file, "")), "Pins", dir, &mut { unopened }, &mut report).unwrap();
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
        assert_eq!((sym.marker, sym.fill), (Marker::Circle, Rgba::rgb(30, 150, 60)), "{file}");
        assert_eq!(report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), [note], "{file}");
        assert_eq!(report.notes[0].loss, (!file.is_empty()).then_some(rustgis_data::loss::LossCode::DroppedMarkerPicture), "{file}");
    }
    // What the check refuses is said in its words.
    let refused = |_: &str, _: Option<&SvgColours>| Err(("whose image has more pixels than 2048 × 2048", false));
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &svg_marker("a.svg", "")), "Pins", "/styles", &mut { refused }, &mut report).unwrap();
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!((sym.marker, sym.fill), (Marker::Circle, Rgba::rgb(30, 150, 60)));
    assert_eq!(
        report.notes.iter().map(|n| (n.text.as_str(), n.loss)).collect::<Vec<_>>(),
        [(
            "SVG markers whose image has more pixels than 2048 × 2048, drawn as circles",
            Some(rustgis_data::loss::LossCode::DroppedMarkerPicture)
        )]
    );
}

/// An SVG with `param(…)` values is read once for each set of colours its layers give it (as the
/// file of a raster image marker's too, which takes none), one without them once whatever they are.
#[test]
fn svg_markers_are_read_once_for_each_set_of_colours_their_svg_takes() {
    let mm = 96.0 / 25.4;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    let layer = |outline: &str| {
        svg_marker(
            "a.svg",
            &format!(
                r#"<Option name="outline_color" value="{outline}"/><Option name="outline_width" value="0.4"/>
                <Option name="outline_width_unit" value="MM"/>"#
            ),
        )
    };
    let layers = format!("{}{}{}", layer("200,30,30,255"), layer("200,30,30,255"), layer("0,0,0,128"));
    for (body, reads) in [(r#"<path fill="param(fill)"/>"#, 2), ("<path/>", 1)] {
        let mut asked = Vec::new();
        let mut svg = svg_reader(body);
        let mut read = |source: &str, colours: Option<&SvgColours>| {
            asked.push(colours.copied());
            svg(source, colours)
        };
        let mut report = Report::default();
        let s = super::read_style(&marker_qml("1", &layers), "Pins", "/styles", &mut read, &mut report).unwrap();
        assert_eq!(asked.len(), reads, "{body}");
        let first = asked[0].unwrap();
        assert_eq!((first.fill, first.outline), (Rgba::rgb(30, 150, 60), Rgba::rgb(200, 30, 30)));
        assert!(near(first.outline_width, 0.4 * mm) && near(first.size, 4.0 * mm), "{first:?}");
        if reads == 2 {
            assert_eq!(asked[1].unwrap().outline, Rgba::new(0, 0, 0, 128));
        }
        let marks: Vec<_> = s.line_strokes.unwrap().iter().filter_map(|m| m.markers.map(|k| k.mark)).collect();
        assert!(matches!(marks[..], [LineMark::Marker(Marker::Picture(_)), ..]), "{marks:?}");
        assert_eq!(marks[0], marks[1], "{body}");
        assert_eq!(marks[0] == marks[2], reads == 1, "{body}");
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }

    // QGIS 2 names the unit on the symbol.
    let mut asked = None;
    let mut svg = svg_reader(r#"<path fill="param(fill)"/>"#);
    let mut read = |source: &str, colours: Option<&SvgColours>| {
        asked = colours.copied();
        svg(source, colours)
    };
    let old = marker_qml(
        "1",
        r#"<layer class="SvgMarker" enabled="1"><prop k="name" v="a.svg"/><prop k="size" v="12"/><prop k="outline_width" v="3"/></layer>"#,
    )
    .replace(r#"type="marker""#, r#"type="marker" outputUnit="Point""#);
    let mut report = Report::default();
    super::read_style(&old, "Pins", "/styles", &mut read, &mut report).unwrap();
    let got = asked.unwrap();
    assert!(near(got.size, 16.0) && near(got.outline_width, 4.0), "{got:?}");
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // Along a line too; and the same file as a raster image marker's is read with no colours.
    let mut asked = Vec::new();
    let mut svg = svg_reader(r#"<path fill="param(fill)"/>"#);
    let mut read = |source: &str, colours: Option<&SvgColours>| {
        asked.push(colours.is_some());
        svg(source, colours)
    };
    let both = format!("{}{}", raster_marker("a.svg", ""), svg_marker("a.svg", ""));
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &both), "Pins", "/styles", &mut read, &mut report).unwrap();
    let marks: Vec<_> = s.line_strokes.unwrap().iter().filter_map(|m| m.markers.map(|k| k.mark)).collect();
    assert!(matches!(marks[..], [LineMark::Marker(a), LineMark::Marker(b)] if a != b), "{marks:?}");
    let line = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1">
        <layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="placements" value="Interval"/><Option name="interval" value="5"/></Option>
        <symbol type="marker" name="@0@0" alpha="1">{}</symbol></layer></symbol></symbols></renderer-v2></qgis>"#,
        svg_marker("a.svg", "")
    );
    let mut report = Report::default();
    let s = super::read_style(&line, "Road", "/styles", &mut read, &mut report).unwrap();
    assert!(matches!(s.line_strokes.unwrap()[0].markers.map(|m| m.mark), Some(LineMark::Marker(Marker::Picture(_)))));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(asked, [false, true, true]);
}

/// A refusal of an SVG painted in a layer's colours (a wide outline can be too much to draw) is
/// that layer's alone: the same file in other colours is read, and drawn.
#[test]
fn a_painted_svg_markers_refusal_is_its_own_colours() {
    let layer = |outline: &str| svg_marker("a.svg", &format!(r#"<Option name="outline_color" value="{outline}"/>"#));
    let mut svg = svg_reader(r#"<path stroke="param(outline)"/>"#);
    let mut asked = 0;
    let mut read = |source: &str, colours: Option<&SvgColours>| {
        asked += 1;
        if colours.is_some_and(|c| c.outline == Rgba::rgb(200, 30, 30)) {
            return Err(("whose image is too much", true));
        }
        svg(source, colours)
    };
    let layers = format!("{}{}", layer("200,30,30,255"), layer("0,0,0,255"));
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &layers), "Pins", "/styles", &mut read, &mut report).unwrap();
    assert_eq!(asked, 2);
    let marks: Vec<_> = s.line_strokes.unwrap().iter().filter_map(|m| m.markers.map(|k| k.mark)).collect();
    assert!(matches!(marks[..], [LineMark::Marker(Marker::Circle), LineMark::Marker(Marker::Picture(_))]), "{marks:?}");
    assert_eq!(report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["SVG markers whose image is too much, drawn as circles"]);
}

/// A picture draws none of a symbol's colours: an SVG painted in its layer's, whose colours or
/// outline width a field sets, stays a circle, which takes them. One with its own colours is drawn.
#[test]
fn a_painted_svg_marker_coloured_by_a_field_is_a_circle_that_takes_it() {
    const CIRCLE: &str =
        "SVG markers whose colours the style sets, with colours or outline widths from a field or an expression, drawn as circles";
    let by_field = |property: &str| {
        svg_marker("a.svg", "").replace(
            "</layer>",
            &format!(
                r#"<data_defined_properties><Option type="Map"><Option type="Map" name="properties"><Option type="Map" name="{property}">
                <Option value="true" type="bool" name="active"/><Option value="tint" type="QString" name="field"/>
                <Option value="2" type="int" name="type"/></Option></Option></Option></data_defined_properties></layer>"#
            ),
        )
    };
    for property in ["fillColor", "outlineColor", "outlineWidth"] {
        for (body, painted) in [(r#"<path fill="param(fill)"/>"#, true), ("<path/>", false)] {
            let mut report = Report::default();
            let qml = marker_qml("1", &by_field(property));
            let s = super::read_style(&qml, "Pins", "/styles", &mut svg_reader(body), &mut report).unwrap();
            let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
            assert_eq!(sym.marker == Marker::Circle, painted, "{property} {body}");
            assert_eq!(report.notes.iter().any(|n| n.text == CIRCLE), painted, "{property} {body}: {:?}", report.notes);
        }
    }
    // Marks take no colour from a field whatever their shape: drawn, as it already says.
    let line = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1">
        <layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="placements" value="Interval"/><Option name="interval" value="5"/></Option>
        <symbol type="marker" name="@0@0" alpha="1">{}</symbol></layer></symbol></symbols></renderer-v2></qgis>"#,
        by_field("fillColor")
    );
    let mut report = Report::default();
    let s = super::read_style(&line, "Road", "/styles", &mut svg_reader(r#"<path fill="param(fill)"/>"#), &mut report).unwrap();
    assert!(matches!(s.line_strokes.unwrap()[0].markers.map(|m| m.mark), Some(LineMark::Marker(Marker::Picture(_)))));
    assert!(report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);
}

/// A style's own SVG parameters (`param(name)`) aren't applied, and say so.
#[test]
fn svg_markers_with_parameters_of_their_own_say_they_are_drawn_without_them() {
    let own =
        r##"<Option name="parameters" type="Map"><Option name="leaf" type="Map"><Option name="val" value="#00ff00"/></Option></Option>"##;
    for (extra, notes) in [
        (own, vec!["SVG markers with parameters of their own, drawn without them"]),
        (r#"<Option name="parameters"/>"#, vec![]),
        (r#"<Option name="parameters" type="Map"/>"#, vec![]),
    ] {
        let mut report = Report::default();
        let qml = marker_qml("1", &svg_marker("a.svg", extra));
        let s = super::read_style(&qml, "Pins", "/styles", &mut svg_reader(""), &mut report).unwrap();
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
        assert!(matches!(sym.marker, Marker::Picture(_)), "{extra}");
        assert_eq!(report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), notes, "{extra}");
    }
}

/// A raster image marker layer showing `file`, 4 mm wide, with `extra` settings.
fn raster_marker(file: &str, extra: &str) -> String {
    format!(
        r#"<layer class="RasterMarker" enabled="1"><Option type="Map"><Option name="imageFile" value="{file}"/><Option name="size" value="4"/>
        <Option name="size_unit" value="MM"/>{extra}</Option></layer>"#
    )
}

/// A style of one marker symbol of `layers`, at `alpha`.
fn marker_qml(alpha: &str, layers: &str) -> String {
    format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="{alpha}">{layers}</symbol></symbols></renderer-v2></qgis>"#
    )
}

#[test]
fn raster_image_markers_draw_their_image_read_once_from_the_style_folder() {
    use crate::symbology::Picture;
    let mm = 96.0 / 25.4;
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    // A file relative to the style's folder; the reader gives the image and its height over width.
    let mut asked = Vec::new();
    let mut read = |source: &str, _: Option<&SvgColours>| {
        asked.push(source.to_string());
        Ok((format!("image of {source}"), 0.5, false))
    };
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &raster_marker("./pins/a.png", "")), "Pins", "/styles", &mut read, &mut report).unwrap();
    assert_eq!(asked, ["/styles/pins/a.png"]);
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(sym.marker, Marker::Picture(Picture::new("image of /styles/pins/a.png")));
    assert!(near(sym.size, 4.0 * mm), "its width: {}", sym.size);
    assert_eq!(s.line_strokes, Some(Vec::new()), "centred and upright, it is the symbol itself");
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // One file, however its path is written, is read once.
    asked.clear();
    let mut read = |source: &str, _: Option<&SvgColours>| {
        asked.push(source.to_string());
        Ok((format!("image of {source}"), 0.5, false))
    };
    let twice = format!("{}{}", raster_marker("./pins/a.png", ""), raster_marker("pins/a.png", ""));
    super::read_style(&marker_qml("1", &twice), "Pins", "/styles", &mut read, &mut Report::default()).unwrap();
    assert_eq!(asked, ["/styles/pins/a.png"]);

    // Two layers of one image read it once, and anchored at their top left they sit half their
    // width right of the point and half their height (the image's, not their width) below it.
    asked.clear();
    let mut read = |source: &str, _: Option<&SvgColours>| {
        asked.push(source.to_string());
        Ok((format!("image of {source}"), 0.5, false))
    };
    let anchored = r#"<Option name="horizontal_anchor_point" value="0"/><Option name="vertical_anchor_point" value="0"/>"#;
    let qml = marker_qml("1", &format!("{}{}", raster_marker("base64:QUJD", ""), raster_marker("base64:QUJD", anchored)));
    let mut report = Report::default();
    let s = super::read_style(&qml, "Pins", "", &mut read, &mut report).unwrap();
    assert_eq!(asked, ["base64:QUJD"], "read once, a folder or none");
    let marks = s.line_strokes.unwrap();
    let picture = LineMark::Marker(Marker::Picture(Picture::new("image of base64:QUJD")));
    assert!(marks.iter().all(|m| m.markers.is_some_and(|k| k.mark == picture)), "{marks:?}");
    let top = marks.iter().find(|m| m.offset != 0.0).unwrap();
    assert!(near(top.offset, mm) && near(top.markers.unwrap().offset_along, 2.0 * mm), "{top:?}");
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // Along a line, the image is the mark.
    let line = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1">
        <layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="placements" value="Interval"/><Option name="interval" value="5"/></Option>
        <symbol type="marker" name="@0@0" alpha="1">{}</symbol></layer></symbol></symbols></renderer-v2></qgis>"#,
        raster_marker("base64:QUJD", "")
    );
    let mut read = |source: &str, _: Option<&SvgColours>| Ok((format!("image of {source}"), 0.5, false));
    let mut report = Report::default();
    let s = super::read_style(&line, "Road", "", &mut read, &mut report).unwrap();
    assert_eq!(s.line_strokes.unwrap()[0].markers.map(|m| m.mark), Some(picture));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Its marker symbol see-through: drawn opaque, noted.
    let mut report = Report::default();
    let faded = line.replace(r#"name="@0@0" alpha="1""#, r#"name="@0@0" alpha="0.5""#);
    super::read_style(&faded, "Road", "", &mut read, &mut report).unwrap();
    assert_eq!(report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["see-through image markers, drawn opaque"]);
    // The line see-through as well: one symbol, one note.
    let mut report = Report::default();
    let both = faded.replace(r#"type="line" name="0" alpha="1""#, r#"type="line" name="0" alpha="0.5""#);
    assert_ne!(both, faded);
    super::read_style(&both, "Road", "", &mut read, &mut report).unwrap();
    let notes: Vec<_> = report.notes.iter().map(|n| (n.text.as_str(), n.count)).collect();
    assert_eq!(notes, [("see-through image markers, drawn opaque", 1)]);
}

/// A `file:` address is the file it names, read as a tile archive's address is (decoded, from the
/// folder when relative); with a host it is a network share.
#[test]
fn raster_image_markers_read_a_file_address_as_the_file_it_names() {
    use crate::symbology::Picture;
    let asked = std::cell::RefCell::new(Vec::new());
    let mut read = |source: &str, _: Option<&SvgColours>| {
        asked.borrow_mut().push(source.to_string());
        Ok(("QUJD".to_string(), 1.0, false))
    };
    let cases = [
        ("file:///data/my%20pin.png", "/data/my pin.png"),
        // `localhost` is this computer (RFC 8089), not a network share.
        ("file://localhost/data/my%20pin.png", "/data/my pin.png"),
        ("file:///C:/data/a.png", "C:/data/a.png"),
        // A drive's colon may be encoded.
        ("file:///C%3A/data/a.png", "C:/data/a.png"),
        ("file://C:/data/a.png", "C:/data/a.png"),
        ("file:./pins/a.png", "/styles/pins/a.png"),
        // `://` encoded in a name is a name, not a web address.
        ("file:///data/a%3A%2F%2Fb.png", "/data/a://b.png"),
    ];
    for (file, path) in cases {
        asked.borrow_mut().clear();
        let mut report = Report::default();
        let s = super::read_style(&marker_qml("1", &raster_marker(file, "")), "Pins", "/styles", &mut read, &mut report).unwrap();
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{file}") };
        assert_eq!(sym.marker, Marker::Picture(Picture::new("QUJD")), "{file}");
        assert_eq!(*asked.borrow(), [path], "{file}");
        assert!(report.notes.is_empty(), "{file}: {:?}", report.notes);
    }
    // A relative name with `://` encoded in it isn't read from wherever the program runs, though.
    asked.borrow_mut().clear();
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &raster_marker("file:./a%3A%2F%2Fb.png", "")), "Pins", "/styles", &mut read, &mut report)
        .unwrap();
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!() };
    assert_eq!(sym.marker, Marker::Circle);
    assert!(asked.borrow().is_empty(), "{:?}", asked.borrow());
    assert_eq!(
        report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
        ["raster image markers whose image is a relative file name with `://` in it, which RustGIS doesn't read, drawn as circles"]
    );
    assert_eq!(report.notes[0].loss, Some(rustgis_data::loss::LossCode::DroppedMarkerPicture));
    // A relative name that starts with a separator isn't joined to a project at a drive's root into a share
    // (`.//host/share` from `/` is `//host/share`), though a project that is itself on a share reads its own.
    for (file, dir, refused) in [
        ("file:.//host/share/a.png", "/", true),
        ("file:.//host/share/a.png", "\\", true),
        (".//host/share/a.png", "/", true),
        ("file:./a.png", "/", false),
        ("file:./a.png", "//server/proj", false),
    ] {
        asked.borrow_mut().clear();
        let mut report = Report::default();
        let s = super::read_style(&marker_qml("1", &raster_marker(file, "")), "Pins", dir, &mut read, &mut report).unwrap();
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{file}") };
        if refused {
            assert_eq!(sym.marker, Marker::Circle, "{file} from {dir}");
            assert!(asked.borrow().is_empty(), "{file} from {dir}: {:?}", asked.borrow());
            assert_eq!(
                report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(),
                ["raster image markers whose image is on a network share, which RustGIS doesn't open, drawn as circles"],
                "{file} from {dir}"
            );
            assert_eq!(report.notes[0].loss, Some(rustgis_data::loss::LossCode::DroppedMarkerPicture));
        } else {
            assert_eq!(sym.marker, Marker::Picture(crate::symbology::Picture::new("QUJD")), "{file} from {dir}");
            assert_eq!(asked.borrow().len(), 1, "{file} from {dir}");
        }
    }
}

/// A raster image marker follows a picture annotation's rules: a project on a share reads the images
/// in its own folder, not the rest of the share, and a `.qgz` attachment is one in either case.
#[test]
fn raster_image_markers_on_a_share_stay_in_the_project_folder() {
    let asked = std::cell::RefCell::new(Vec::new());
    let mut read = |source: &str, _: Option<&SvgColours>| {
        asked.borrow_mut().push(source.to_string());
        Ok(("QUJD".to_string(), 1.0, false))
    };
    let dir = r"\\nas\gis\proj";
    for (file, refusal) in [
        (r"..\..\x.png", Some("leaves the project's folder")),
        (r"\\nas\gis\proj\..\other\x.png", Some("leaves the project's folder")),
        (r"\\other\share\x.png", Some("network share")),
        ("ATTACHMENT:x.png", Some(".qgz project")),
        ("sub/x.png", None),
        (r"\\NAS\gis\proj\x.png", None),
    ] {
        asked.borrow_mut().clear();
        let mut report = Report::default();
        let s = super::read_style(&marker_qml("1", &raster_marker(file, "")), "Pins", dir, &mut read, &mut report).unwrap();
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{file}") };
        match refusal {
            Some(why) => {
                assert_eq!(sym.marker, Marker::Circle, "{file}");
                assert!(asked.borrow().is_empty(), "{file}: {:?}", asked.borrow());
                assert!(report.notes.iter().any(|n| n.text.contains(why)), "{file}: {:?}", report.notes);
            }
            None => assert_eq!(asked.borrow().len(), 1, "{file}: {:?}", report.notes),
        }
    }
}

/// A raster image marker whose image a field or an expression gives has no image of its own to
/// read; the note says that, not that it has none.
#[test]
fn a_raster_image_from_an_expression_is_noted_as_one_not_as_no_image() {
    // A raster image marker layer of `file` whose image path is also set by an expression.
    let by_expression = |file: &str| {
        format!(
            r#"<layer class="RasterMarker" enabled="1"><Option type="Map"><Option name="imageFile" value="{file}"/><Option name="size" value="4"/></Option>
        <data_defined_properties><Option type="Map"><Option name="name" value="" type="QString"/><Option name="properties" type="Map">
        <Option name="name" type="Map"><Option name="active" value="true" type="bool"/><Option name="expression" value="'pin_' || &quot;kind&quot; || '.png'" type="QString"/>
        <Option name="type" value="3" type="int"/></Option></Option></Option></data_defined_properties></layer>"#
        )
    };
    let from = "raster image markers whose image comes from a field or an expression, which RustGIS doesn't evaluate, drawn as circles";
    let generic = "data-defined symbol settings (from fields or expressions)";
    let mut read = |_: &str, _: Option<&SvgColours>| Ok(("QUJD".to_string(), 1.0, false));
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &by_expression("")), "Pins", "", &mut read, &mut report).unwrap();
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!() };
    assert_eq!(sym.marker, Marker::Circle);
    let notes: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(notes.contains(&from), "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("no image")), "{notes:?}");
    assert!(report.notes.iter().all(|n| n.text != from || n.loss.is_none()), "{:?}", report.notes);
    // Along a line, the same.
    let line = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1">
        <layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="placements" value="Interval"/><Option name="interval" value="5"/></Option>
        <symbol type="marker" name="@0@0" alpha="1">{}</symbol></layer></symbol></symbols></renderer-v2></qgis>"#,
        by_expression("")
    );
    let mut report = Report::default();
    super::read_style(&line, "Road", "", &mut read, &mut report).unwrap();
    let notes: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(notes.contains(&from), "{notes:?}");
    // With an image of its own too, it is drawn, and the expression is said (the generic note).
    let mut report = Report::default();
    let s = super::read_style(&marker_qml("1", &by_expression("base64:QUJD")), "Pins", "", &mut read, &mut report).unwrap();
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!() };
    assert!(matches!(sym.marker, Marker::Picture(_)), "{:?}", sym.marker);
    let notes: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(notes.contains(&generic) && !notes.contains(&from), "{notes:?}");
    // With no expression, an empty image is still no image.
    let mut report = Report::default();
    super::read_style(&marker_qml("1", &raster_marker("", "")), "Pins", "", &mut read, &mut report).unwrap();
    assert_eq!(report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), ["raster image markers with no image, drawn as circles"]);
    assert_eq!(report.notes[0].loss, None);

    // An empty embedded value names no image either. Its words come from the reader, but its
    // value, not those words, keeps the note plain.
    let mut report = Report::default();
    let mut empty = |_: &str, _: Option<&SvgColours>| Err(("with no image", false));
    super::read_style(&marker_qml("1", &raster_marker("base64:", "")), "Pins", "", &mut empty, &mut report).unwrap();
    assert_eq!(
        report.notes.iter().map(|n| (n.text.as_str(), n.loss)).collect::<Vec<_>>(),
        [("raster image markers with no image, drawn as circles", None)]
    );
}

#[test]
fn raster_image_markers_that_cant_be_drawn_are_circles_saying_why() {
    // Each kind of image the reader isn't asked for, or can't give, with what the note says.
    let mut asked = Vec::new();
    let mut read = |source: &str, _: Option<&SvgColours>| {
        asked.push(source.to_string());
        if source.ends_with("gone.png") { Err((super::IMAGE_UNOPENED, false)) } else { Ok(("QUJD".to_string(), 1.0, false)) }
    };
    let cases = [
        ("", "raster image markers with no image, drawn as circles"),
        (
            "https://example.invalid/pin.png",
            "raster image markers whose image is at a web address, which RustGIS doesn't fetch, drawn as circles",
        ),
        ("pins/a.png", "raster image markers whose image file is relative to a folder the import wasn't given, drawn as circles"),
        (
            "C:pins\\a.png",
            "raster image markers whose image file is relative to a drive's working folder, which no project folder tells, drawn as circles",
        ),
        (
            "attachment:///abc_a.png",
            "raster image markers whose image is kept inside the .qgz project, which RustGIS doesn't read it from, drawn as circles",
        ),
        ("\\\\host\\share\\a.png", "raster image markers whose image is on a network share, which RustGIS doesn't open, drawn as circles"),
        ("//host/share/a.png", "raster image markers whose image is on a network share, which RustGIS doesn't open, drawn as circles"),
        // A web address written after `file:` is still one, whatever else its form looks like.
        (
            "file://https://example.invalid/a.png",
            "raster image markers whose image is at a web address, which RustGIS doesn't fetch, drawn as circles",
        ),
        (
            "file:https://example.invalid/a.png",
            "raster image markers whose image is at a web address, which RustGIS doesn't fetch, drawn as circles",
        ),
        ("file://host/share/a.png", "raster image markers whose image is on a network share, which RustGIS doesn't open, drawn as circles"),
        // A share written so that decoding leaves a space before it, which `absolute` would trim.
        (
            "file:%20%2F%2Fhost/share/a.png",
            "raster image markers whose image is on a network share, which RustGIS doesn't open, drawn as circles",
        ),
        (
            "file:%09%5C%5Chost%5Cshare%5Ca.png",
            "raster image markers whose image is on a network share, which RustGIS doesn't open, drawn as circles",
        ),
        ("/data/gone.png", "raster image markers whose image file doesn't open, drawn as circles"),
    ];
    for (file, note) in cases {
        let mut report = Report::default();
        let s = super::read_style(&marker_qml("1", &raster_marker(file, "")), "Pins", "", &mut read, &mut report).unwrap();
        let Some(Renderer::Single(sym)) = &s.renderer else { panic!() };
        assert_eq!(sym.marker, Marker::Circle, "{file}");
        assert_eq!(report.notes.iter().map(|n| n.text.as_str()).collect::<Vec<_>>(), [note], "{file}");
        assert_eq!(report.notes[0].loss, (!file.is_empty()).then_some(rustgis_data::loss::LossCode::DroppedMarkerPicture), "{file}");
    }
    assert_eq!(asked, ["/data/gone.png"], "neither a web address, a network share nor a relative path without a folder is looked for");

    // Drawn, but not as QGIS draws it: a ratio of its own, see-through (the layer's or the symbol's).
    let mut read = |_: &str, _: Option<&SvgColours>| Ok(("QUJD".to_string(), 0.5, false));
    let own = r#"<Option name="fixedAspectRatio" value="1"/><Option name="alpha" value="0.5"/>"#;
    let mut report = Report::default();
    super::read_style(&marker_qml("0.5", &raster_marker("base64:QUJD", own)), "Pins", "", &mut read, &mut report).unwrap();
    let notes: Vec<_> = report.notes.iter().map(|n| (n.text.as_str(), n.count)).collect();
    assert_eq!(
        notes,
        [("image markers of a fixed aspect ratio, drawn in their image's own", 1), ("see-through image markers, drawn opaque", 1)]
    );
    // A ratio that is the image's own is no change; a switched-off layer's image isn't read.
    let mut asked = 0;
    let mut read = |_: &str, _: Option<&SvgColours>| {
        asked += 1;
        Ok(("QUJD".to_string(), 0.5, false))
    };
    let off = raster_marker("/data/off.png", "").replace(r#"enabled="1""#, r#"enabled="0""#);
    let qml = marker_qml("1", &format!("{off}{}", raster_marker("base64:QUJD", r#"<Option name="fixedAspectRatio" value="0.5"/>"#)));
    let mut report = Report::default();
    super::read_style(&qml, "Pins", "", &mut read, &mut report).unwrap();
    assert_eq!((asked, report.notes.len()), (1, 0), "{:?}", report.notes);
}

/// The picture past the number one import reads is a circle under the same coded loss as every
/// other unread named marker picture. A caller-specific refusal keeps its narrower code.
#[test]
fn unread_named_marker_pictures_have_their_loss_code_past_the_import_limit_too() {
    let mut symbols = String::new();
    for i in 0..crate::symbology::MAX_PICTURES {
        symbols.push_str(&format!(
            r#"<symbol type="marker" name="unused-{i}" alpha="1">{}</symbol>"#,
            raster_marker(&format!("/data/picture-{i}.png"), "")
        ));
    }
    symbols.push_str(&format!(
        r#"<symbol type="marker" name="shown" alpha="1">{}</symbol>"#,
        raster_marker("/data/picture-past-the-limit.png", "")
    ));
    let qml = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind"><categories><category value="shown" symbol="shown" render="true"/></categories><symbols>{symbols}</symbols></renderer-v2></qgis>"#
    );
    let mut read = |_: &str, _: Option<&SvgColours>| Ok(("QUJD".to_string(), 1.0, false));
    let mut report = Report::default();
    let style = super::read_style(&qml, "Pins", "/styles", &mut read, &mut report).unwrap();
    let Some(Renderer::Unique { classes, .. }) = style.renderer else { panic!("a categorized renderer") };
    assert_eq!(classes.len(), 1);
    assert_eq!(classes[0].1.marker, Marker::Circle);
    assert_eq!(
        report.notes.iter().map(|n| (n.text.as_str(), n.count, n.loss)).collect::<Vec<_>>(),
        [(
            "raster image markers past the images an import reads, drawn as circles",
            1,
            Some(rustgis_data::loss::LossCode::DroppedMarkerPicture)
        )]
    );

    // One SVG in red, read before the limit, is still drawn where it is named in another spelling
    // after a layer past the limit named that spelling in other colours.
    let pin = |file: &str, outline: &str| svg_marker(file, &format!(r#"<Option name="outline_color" value="{outline}"/>"#));
    let mut symbols = format!(r#"<symbol type="marker" name="first" alpha="1">{}</symbol>"#, pin("./pin.svg", "200,0,0,255"));
    for i in 1..crate::symbology::MAX_PICTURES {
        symbols.push_str(&format!(
            r#"<symbol type="marker" name="unused-{i}" alpha="1">{}</symbol>"#,
            raster_marker(&format!("/data/picture-{i}.png"), "")
        ));
    }
    for (name, outline) in [("blue", "0,0,200,255"), ("red", "200,0,0,255")] {
        symbols.push_str(&format!(r#"<symbol type="marker" name="{name}" alpha="1">{}</symbol>"#, pin("pin.svg", outline)));
    }
    let qml = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind"><categories><category value="blue" symbol="blue" render="true"/><category value="red" symbol="red" render="true"/></categories><symbols>{symbols}</symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    // One picture for all: what is kept counts for the whole run of these tests.
    let mut read = |_: &str, colours: Option<&SvgColours>| Ok(("QUJD".to_string(), 1.0, colours.is_some()));
    let style = super::read_style(&qml, "Pins", "/styles", &mut read, &mut report).unwrap();
    let Some(Renderer::Unique { classes, .. }) = style.renderer else { panic!("a categorized renderer") };
    assert_eq!(classes[0].1.marker, Marker::Circle, "blue is past the limit");
    assert!(matches!(classes[1].1.marker, Marker::Picture(_)), "red was read before it");

    let mut not_listed = |_: &str, _: Option<&SvgColours>| Err((super::IMAGE_NOT_LISTED, false));
    let mut report = Report::default();
    let style =
        super::read_style(&marker_qml("1", &raster_marker("/data/picture.png", "")), "Pins", "/styles", &mut not_listed, &mut report)
            .unwrap();
    let Some(Renderer::Single(symbol)) = style.renderer else { panic!("a single symbol") };
    assert_eq!(symbol.marker, Marker::Circle);
    assert_eq!(report.notes[0].loss, Some(rustgis_data::loss::LossCode::DroppedStylePicture));
}

/// Gradient and shapeburst fills carry over: their two colours (or their ramp's, with its stops,
/// a colour of which carries its own colon), how a gradient runs, and how deep a shapeburst shades
/// in its unit; neither is noted as approximated any more.
#[test]
fn gradient_and_shapeburst_fills_carry_over() {
    use crate::fills::{FillPattern, GradientPoint, GradientShape, Spread, Stop};
    let read = |layer: &str| {
        let qml = format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="fill" name="0" alpha="0.5">{layer}</symbol></symbols></renderer-v2></qgis>"#
        );
        let mut report = Report::default();
        let s = read_style(&qml, "Countries", &mut report).unwrap();
        (s.fill_layers.unwrap_or_default(), report)
    };
    let opts =
        |o: &[(&str, &str)]| o.iter().map(|(k, v)| format!(r#"<Option name="{k}" type="QString" value="{v}"/>"#)).collect::<String>();
    // A radial gradient from the centroid, reflected, turned; as QGIS 4 writes it.
    let gradient = format!(
        r#"<layer class="GradientFill" enabled="1"><Option type="Map">{}</Option></layer>"#,
        opts(&[
            ("color", "255,0,0,255,rgb:1,0,0,1"),
            ("gradient_color2", "0,0,255,255,rgb:0,0,1,1"),
            ("color1", "69,116,40,255"),
            ("color2", "188,220,60,255"),
            ("color_type", "0"),
            ("type", "1"),
            ("spread", "1"),
            ("angle", "30"),
            ("coordinate_mode", "0"),
            ("reference_point1", "0.5,0"),
            ("reference_point1_iscentroid", "1"),
            ("reference_point2", "1,0.25"),
            ("reference_point2_iscentroid", "0"),
            ("offset", "0,0"),
        ])
    );
    let (fills, report) = read(&gradient);
    assert_eq!(fills.len(), 1, "{fills:?}");
    let half = |c: Rgba| c.with_alpha(128);
    assert_eq!(fills[0].color, Some(half(Rgba::rgb(255, 0, 0))), "its first colour, the symbol's opacity on it");
    let FillPattern::Gradient { shape, color2, from, to, spread, angle, in_view, stops, .. } = fills[0].pattern else {
        panic!("{fills:?}")
    };
    assert_eq!(
        (shape, from, to, spread, angle, in_view),
        (GradientShape::Radial, GradientPoint::CENTROID, GradientPoint::At([1.0, 0.25]), Spread::Reflect, 30.0, false)
    );
    assert_eq!(color2, half(Rgba::rgb(0, 0, 255)), "faded with the symbol");
    assert!(stops.is_empty());
    assert!(!report.notes.iter().any(|n| n.text.contains("gradient")), "{:?}", report.notes);
    // world.qgs's shapeburst: a colour ramp with stops (QGIS 2 props), 5 mm deep, blurred.
    let burst = r#"<layer class="ShapeburstFill" enabled="1"><prop k="blur_radius" v="10"/><prop k="color" v="51,160,44,255"/><prop k="color1" v="0,104,55,255"/>
        <prop k="color2" v="255,255,204,255"/><prop k="color_type" v="1"/><prop k="discrete" v="0"/><prop k="distance_unit" v="MM"/><prop k="gradient_color2" v="178,223,138,255"/>
        <prop k="ignore_rings" v="0"/><prop k="max_distance" v="5"/><prop k="offset" v="0,0"/><prop k="stops" v="0.05;49,163,84,255:0.1;120,198,121,255,rgb:0.47,0.78,0.47,1;rgb;ccw:0.75;194,230,153,255"/>
        <prop k="use_whole_shape" v="0"/></layer>"#;
    let (fills, report) = read(burst);
    let FillPattern::Shapeburst { color2, stops, distance, blur, ignore_rings, discrete } = fills[0].pattern else { panic!("{fills:?}") };
    assert_eq!(fills[0].color, Some(half(Rgba::rgb(0, 104, 55))), "the ramp's first colour");
    assert_eq!(color2, half(Rgba::rgb(255, 255, 204)));
    assert_eq!(
        stops.as_slice(),
        &[(0.05, Rgba::rgb(49, 163, 84)), (0.1, Rgba::rgb(120, 198, 121)), (0.75, Rgba::rgb(194, 230, 153))]
            .map(|(at, c)| Stop { at, color: half(c) })
    );
    assert!((distance.unwrap() - 5.0 * 96.0 / 25.4).abs() < 1e-3, "{distance:?}");
    assert_eq!((blur, ignore_rings, discrete), (10, false, false));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // A ramp that isn't a gradient: drawn by its two ends, its stops left out, and noted.
    let random = burst.replace(r#"<prop k="color_type" v="1"/>"#, r#"<prop k="color_type" v="1"/><prop k="rampType" v="random"/>"#);
    let (fills, report) = read(&random);
    let FillPattern::Shapeburst { stops, .. } = fills[0].pattern else { panic!("{fills:?}") };
    assert!(stops.as_slice().is_empty(), "{stops:?}");
    assert!(report.notes.iter().any(|n| n.text.contains("other than gradients")), "{:?}", report.notes);
    // Invalid stops before a valid one don't use up what a fill keeps.
    let junk: String = (0..20).map(|_| "0.1;not a colour:").collect();
    let late = burst.replace(r#"<prop k="stops" v=""#, &format!(r#"<prop k="stops" v="{junk}0.5;255,0,0,255:"#));
    let (fills, report) = read(&late);
    let FillPattern::Shapeburst { stops, .. } = fills[0].pattern else { panic!("{fills:?}") };
    assert!(stops.as_slice().iter().any(|s| s.at == 0.5 && s.color.0[..3] == [255, 0, 0]), "{stops:?}");
    // Those that don't read are left out, said.
    assert!(report.notes.iter().any(|n| n.text == "20 of a gradient fill's colour ramp stops, which don't read"), "{:?}", report.notes);
    // Past the stops a fill keeps, and blended in another colour model: said.
    let many: String = (0..17).map(|i| format!("0.{:02};0,0,0,255:", i + 1)).collect();
    let more = burst.replace(r#"<prop k="stops" v=""#, &format!(r#"<prop k="stops" v="0.5;0,255,0,255;hsv;ccw:{many}"#));
    let (_, report) = read(&more);
    let t: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(t.contains(&"gradient fills' colour ramp stops past the first 16"), "{t:?}");
    assert!(t.contains(&"gradient fills' colour ramps, blended in RGB rather than their colour model"), "{t:?}");
    // Over the whole shape; an offset, which is left out, noted.
    let whole =
        burst.replace(r#"<prop k="use_whole_shape" v="0"/>"#, r#"<prop k="use_whole_shape" v="1"/>"#).replace(r#"v="0,0""#, r#"v="1,2""#);
    let (fills, report) = read(&whole);
    assert!(matches!(fills[0].pattern, FillPattern::Shapeburst { distance: None, .. }), "{fills:?}");
    assert!(report.notes.iter().any(|n| n.text.contains("offsets")), "{:?}", report.notes);
    // Without the setting, QGIS's default: over the whole shape.
    let (fills, _) = read(&burst.replace(r#"<prop k="use_whole_shape" v="0"/>"#, ""));
    assert!(matches!(fills[0].pattern, FillPattern::Shapeburst { distance: None, .. }), "{fills:?}");
}

/// A label text that is an expression, and data-defined label size, colour and rotation, carry
/// over as the label class's expressions; sizes in another unit are turned into points, and
/// what isn't drawn by expression is noted by name.
#[test]
fn label_expressions_and_data_defined_label_settings_carry_over() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let read = |text: &str| {
        let mut report = Report::default();
        let s = read_style(text, "points", &mut report).unwrap();
        (s.labels.unwrap().default, report)
    };
    let (c, report) = read(&std::fs::read_to_string(dir.join("label-expression-text.qml")).unwrap());
    assert_eq!(c.by.text.as_deref(), Some(r#""name" || ' (' || to_string("value") || ')'"#));
    assert!(c.field.is_empty());
    assert!(!report.notes.iter().any(|n| n.text.contains("expression")), "{:?}", report.notes);
    let (c, report) = read(&std::fs::read_to_string(dir.join("label-data-defined.qml")).unwrap());
    assert_eq!(c.field, "name");
    assert_eq!(
        (c.by.size.as_deref(), c.by.color.as_deref(), c.by.angle.as_deref()),
        (Some(r#""value" / 5 + 6"#), Some(r#""kind""#), Some(r#""angle""#))
    );
    assert!(!report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);
    // A size in millimetres, QGIS 2's counterclockwise rotation, and one RustGIS has no place for.
    let qml = |unit: &str, props: &str| {
        format!(
            r#"<qgis version="3.40.0"><labeling type="simple"><settings><text-style fieldName="name" fontSize="3" fontSizeUnit="{unit}"/>
            <dd_properties><Option type="Map"><Option name="properties" type="Map">{props}</Option></Option></dd_properties></settings></labeling></qgis>"#
        )
    };
    let dd = |name: &str, expr: &str| {
        format!(
            r#"<Option name="{name}" type="Map"><Option name="active" type="bool" value="true"/><Option name="expression" value="{expr}"/><Option name="type" type="int" value="3"/></Option>"#
        )
    };
    let (c, report) =
        read(&qml("MM", &[dd("Size", "2 + 1"), dd("Rotation", "&quot;deg&quot;"), dd("Show", "1"), dd("Family", "'Arial'")].concat()));
    assert_eq!((c.by.size.as_deref(), c.by.angle.as_deref()), (Some("(2 + 1) * 2.834646"), Some(r#"-("deg")"#)));
    assert!(report.notes.iter().any(|n| n.text.contains("data-defined label settings (Family, Show)")), "{:?}", report.notes);
    // A size through an assistant scales as QGIS's; a curve drawn by hand in it is said, a straight one not.
    for (y, bent) in [("0,0.2,1", true), ("0,0.5,1", false)] {
        let assisted = format!(
            r#"<Option name="Size" type="Map"><Option name="active" type="bool" value="true"/><Option name="field" value="v"/><Option name="type" type="int" value="2"/>
            <Option name="transformer" type="Map"><Option name="d" type="Map"><Option name="exponent" value="2"/><Option name="minValue" value="0"/><Option name="maxValue" value="10"/>
            <Option name="minOutput" value="5"/><Option name="maxOutput" value="20"/><Option name="nullOutput" value="7"/>
            <Option name="curve" type="Map"><Option name="x" value="0,0.5,1"/><Option name="y" value="{y}"/></Option></Option><Option name="t" type="int" value="0"/></Option></Option>"#
        );
        let (c, report) = read(&qml("Point", &assisted));
        assert_eq!(c.by.size.as_deref(), Some(r#"CASE WHEN ("v") IS NULL THEN 7 ELSE scale_exp("v", 0, 10, 5, 20, 2) END"#));
        let curves: Vec<_> = report.notes.iter().filter(|n| n.text.contains("curves drawn by hand")).map(|n| n.loss).collect();
        assert_eq!(curves, if bent { vec![Some(rustgis_data::loss::LossCode::ApproximatedQgisImport)] } else { vec![] });
    }
    // Past twelve names, how many more.
    let many: String = (1..=14).map(|i| dd(&format!("Unknown{i:02}"), "1")).collect();
    let (_, report) = read(&qml("Point", &many));
    assert!(report.notes.iter().any(|n| n.text.contains("Unknown12, and 2 more)")), "{:?}", report.notes);
    // Both rotations: the first is kept, the other noted.
    let (c, report) = read(&qml("Point", &[dd("LabelRotation", "10"), dd("Rotation", "20")].concat()));
    assert_eq!(c.by.angle.as_deref(), Some("10"));
    assert!(report.notes.iter().any(|n| n.text.contains("data-defined label settings (Rotation)")), "{:?}", report.notes);
    // An empty expression labels nothing: the class is left out, said.
    for empty in ["", "&quot;&quot;", "&quot; &quot;", "  "] {
        let qml = format!(
            r#"<qgis version="3.40.0"><labeling type="simple"><settings><text-style isExpression="1" fieldName="{empty}"/></settings></labeling></qgis>"#
        );
        let mut report = Report::default();
        let s = read_style(&qml, "points", &mut report);
        assert!(!s.is_ok_and(|s| s.labels.is_some()), "{empty:?}");
        assert!(report.notes.iter().any(|n| n.text.contains("an empty expression")), "{empty:?}: {:?}", report.notes);
    }
    // An expression too long to read: the class is left out, said.
    let long = format!(
        r#"<qgis version="3.40.0"><labeling type="simple"><settings><text-style isExpression="1" fieldName="'{}'"/></settings></labeling></qgis>"#,
        "x".repeat(20_000)
    );
    let mut report = Report::default();
    let s = read_style(&long, "points", &mut report);
    assert!(!s.is_ok_and(|s| s.labels.is_some()));
    assert!(report.notes.iter().any(|n| n.text.contains("too long")), "{:?}", report.notes);
}

/// Data-defined size, colours, outline width and angle carry over as the layer's expressions:
/// a field's quoted, sizes in millimetres turned into points; an angle that is a field still
/// turns the markers by it, as before.
#[test]
fn data_defined_symbol_settings_carry_over_as_expressions() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml/datadefined-size-angle-color.qml");
    let text = std::fs::read_to_string(path).unwrap();
    let mut report = Report::default();
    let s = read_style(&text, "points", &mut report).unwrap();
    let by = s.symbol_by.clone().unwrap();
    assert_eq!(by.size.as_deref(), Some(r#"("value") * 3.779528"#));
    assert_eq!(by.fill.as_deref(), Some(r#"CASE WHEN "kind" = 'a' THEN '#ff0000' ELSE '#0000ff' END"#));
    assert_eq!(by.angle, None, "a field's angle turns by the field");
    assert_eq!(s.marker_rotation.clone().flatten().map(|r| r.field), Some("angle".into()));
    assert!(!report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);
    // Applied to a point layer with those fields, each reads and draws per feature.
    let fields = ["value", "angle"].map(|f| rustgis_data::Field::new(f, rustgis_data::FieldType::Double));
    let mut ds = rustgis_data::Dataset::new("points", rustgis_data::GeometryType::Point, fields.to_vec());
    ds.fields.push(rustgis_data::Field::new("kind", rustgis_data::FieldType::Text));
    ds.push(
        Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0))),
        vec![rustgis_data::Value::Float(2.0), rustgis_data::Value::Float(0.0), rustgis_data::Value::Text("a".into())],
    );
    let mut layer = crate::Layer::new(1, ds);
    s.apply(&mut layer);
    let sym = layer.styler(None).symbol(0);
    assert!((sym.size - 2.0 * 96.0 / 25.4).abs() < 1e-3 && sym.fill == Rgba::rgb(255, 0, 0), "{sym:?}");

    // A line's colour and width; an outline width in points; what isn't drawn by expression is noted.
    let line = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1">
        <layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_width" value="0.5"/><Option name="line_width_unit" value="Point"/></Option>{}</layer>
        </symbol></symbols></renderer-v2></qgis>"#,
        dd(&[("outlineWidth", "if(@map_scale &lt; 4656581, 1.0, 0)"), ("outlineColor", "color_rgb(255, 0, 0)")])
    );
    let mut report = Report::default();
    let s = read_style(&line, "roads", &mut report).unwrap();
    let by = s.symbol_by.unwrap();
    // QGIS's map scale read as RustGIS's.
    let k = QGIS_SCALE;
    assert_eq!(by.stroke_width.as_deref(), Some(format!("(if((@map_scale / {k}) < 4656581, 1.0, 0)) * 1.333333").as_str()), "{by:?}");
    assert_eq!(by.stroke.as_deref(), Some("color_rgb(255, 0, 0)"));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // A line of two strokes draws each with its own: left out, said.
    let stroke =
        r#"<layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="0,0,0,255"/></Option></layer>"#;
    let doubled = line.replace("</symbol>", &format!("{stroke}{stroke}</symbol>"));
    let mut report = Report::default();
    let s = read_style(&doubled, "roads", &mut report).unwrap();
    assert!(s.symbol_by.is_none_or(|b| b.stroke.is_none() && b.stroke_width.is_none()));
    assert!(report.notes.iter().any(|n| n.text.contains("line of several strokes")), "{:?}", report.notes);
    // So is a lone arrow line's (its colour and outline are its fill symbol's), with its own code.
    let arrow = line.replace(r#"<layer class="SimpleLine" enabled="1">"#, r#"<layer class="ArrowLine" enabled="1">"#).replace(
        "</layer>\n        </symbol>",
        &format!("{}</layer>\n        </symbol>", arrow_fill("1", "255,0,0,255", "0,0,0,255", "0.3", "solid")),
    );
    let mut report = Report::default();
    let s = read_style(&arrow, "roads", &mut report).unwrap();
    // Beside another stroke too: the colour may be the arrow's.
    let beside = arrow.replace(
        r#"<layer class="ArrowLine" enabled="1">"#,
        r#"<layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="0,0,255,255"/></Option></layer><layer class="ArrowLine" enabled="1">"#,
    );
    let mut two = Report::default();
    let mixed = read_style(&beside, "roads", &mut two).unwrap();
    assert!(mixed.line_strokes.is_some_and(|l| l.len() == 2 && l[1].arrow.is_some()));
    assert!(
        two.notes.iter().any(|n| n.text == "data-defined colours and widths of lines with arrow lines"
            && n.loss == Some(rustgis_data::loss::LossCode::DroppedArrowLine)),
        "{:?}",
        two.notes
    );
    // QGIS 2's `dd_properties`, on an arrow line or on its fill symbol's layer: coded as an arrow's.
    let legacy = r#"<dd_properties><Option type="Map"><Option name="active" value="true"/></Option></dd_properties>"#;
    for qml in [
        arrow_qml("1", "", &arrow_fill("1", "255,0,0,255", "0,0,0,255", "0.3", "solid"))
            .replace("</Option><symbol", &format!("</Option>{legacy}<symbol")),
        arrow_qml("1", "", &arrow_fill("1", "255,0,0,255", "0,0,0,255", "0.3", "solid"))
            .replace("</Option></layer></symbol>", &format!("</Option>{legacy}</layer></symbol>")),
    ] {
        let mut old = Report::default();
        read_style(&qml, "roads", &mut old).unwrap();
        assert!(
            old.notes.iter().any(|n| n.text.starts_with("data-defined settings of arrow lines")
                && n.loss == Some(rustgis_data::loss::LossCode::DroppedArrowLine)),
            "{qml}: {:?}",
            old.notes
        );
        assert!(!old.notes.iter().any(|n| n.text.starts_with("data-defined symbol settings")), "{:?}", old.notes);
    }
    // (And its own settings by expression, such as its width: left out, coded as an arrow's.)
    let widths = arrow.replace("outlineWidth", "arrowWidth");
    let mut wide = Report::default();
    read_style(&widths, "roads", &mut wide).unwrap();
    assert!(
        wide.notes.iter().any(|n| n.text.starts_with("data-defined settings of arrow lines")
            && n.loss == Some(rustgis_data::loss::LossCode::DroppedArrowLine)),
        "{:?}",
        wide.notes
    );
    assert!(s.line_strokes.is_some_and(|l| l.len() == 1 && l[0].arrow.is_some()));
    assert!(
        report.notes.iter().any(|n| n.text == "data-defined colours and widths of lines with arrow lines"
            && n.loss == Some(rustgis_data::loss::LossCode::DroppedArrowLine)),
        "{:?}",
        report.notes
    );
    // Classes: one sized by expression, one not; left out (applied to every feature, they would
    // change the other's), said. A see-through symbol's expression colour is drawn opaque, said.
    let marker = |name: &str, props: &str| {
        format!(
            r#"<symbol type="marker" name="{name}" alpha="0.5"><layer class="SimpleMarker" enabled="1"><Option type="Map"/>{props}</layer></symbol>"#
        )
    };
    let classes = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="kind"><categories>
          <category value="a" symbol="0" label="a" render="true"/><category value="b" symbol="1" label="b" render="true"/></categories>
          <symbols>{}{}</symbols></renderer-v2></qgis>"#,
        marker("0", &dd(&[("size", "&quot;v&quot;"), ("fillColor", "'red'")])),
        marker("1", "")
    );
    let mut report = Report::default();
    let s = read_style(&classes, "points", &mut report).unwrap();
    assert!(s.symbol_by.is_none_or(|b| b.is_empty()));
    let said = |t: &str| report.notes.iter().any(|n| n.text.contains(t));
    assert!(said("differ between its classes") && said("see-through symbol"), "{:?}", report.notes);
    // Only what differs is left out: a size both have stays, a colour one has goes.
    let size = marker("1", &dd(&[("size", "&quot;v&quot;")]));
    let mut report = Report::default();
    let by = read_style(&classes.replace(&marker("1", ""), &size), "points", &mut report).unwrap().symbol_by.unwrap();
    assert_eq!((by.size.as_deref(), by.fill), (Some(r#"("v") * 3.779528"#), None));
    assert!(report.notes.iter().any(|n| n.text.contains("differ between its classes")), "{:?}", report.notes);
    // Both classes alike: theirs. With a class switched off besides, which they would paint: left
    // out, said.
    let same = dd(&[("size", "&quot;v&quot;")]);
    let alike =
        classes.replace(&marker("1", ""), &marker("1", &same)).replace(&dd(&[("size", "&quot;v&quot;"), ("fillColor", "'red'")]), &same);
    let mut report = Report::default();
    let s = read_style(&alike, "points", &mut report).unwrap();
    assert_eq!(s.symbol_by.unwrap().size.as_deref(), Some(r#"("v") * 3.779528"#));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let off = alike.replace("</categories>", r#"<category value="c" symbol="1" label="c" render="false"/></categories>"#);
    let mut report = Report::default();
    let s = read_style(&off, "points", &mut report).unwrap();
    assert!(s.symbol_by.is_none_or(|b| b.is_empty()));
    assert!(report.notes.iter().any(|n| n.text.contains("a class switched off")), "{:?}", report.notes);
    // A marker of two layers (the Training Manual's world places): a white disc sized by
    // expression, a black dot sized in proportion on top. The marks scale with the top layer's
    // size; their colours stay their own, the outline colour by expression is left out.
    let layer_of = |color: &str, size: &str, props: &[(&str, &str)]| {
        format!(
            r#"<layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" value="{color}"/><Option name="size" value="{size}"/></Option>{}</layer>"#,
            dd(props)
        )
    };
    let places = format!(
        r#"<qgis version="3.10.4"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
        layer_of(
            "255,255,255,255",
            "2.4",
            &[
                ("outlineColor", "IF(pop_max &gt; 5000000, color_rgb(255,0,0), color_rgb(0,0,0))"),
                ("size", "scale_linear(pop_max, 7026, 35676000, 8, 18)")
            ]
        ),
        layer_of("0,0,0,255", "0.5", &[("size", "0.208333*(scale_linear(pop_max, 7026, 35676000, 8, 18))")])
    );
    let mut report = Report::default();
    let s = read_style(&places, "places", &mut report).unwrap();
    let by = s.symbol_by.unwrap();
    // The dot's is the share of the largest layer's (the symbol's) size it is: that one's.
    assert_eq!(by.size.as_deref(), Some("(scale_linear(pop_max, 7026, 35676000, 8, 18)) * 3.779528"));
    assert!(by.stroke.is_none(), "{by:?}");
    assert_eq!(s.line_strokes.map(|m| m.len()), Some(2));
    let said = |t: &str| report.notes.iter().any(|n| n.text.contains(t));
    // Both layers sized by expression scale together as QGIS scales them: nothing to say of that.
    assert!(!said("scaled with its size") && said("colours and outline widths of a marker drawn as marks"), "{:?}", report.notes);
    // Any other factor is the dot's own: turned into the largest layer's size, 2.4 / 0.5 times it.
    let s = read_style(&places.replace("0.208333*", "0.5*"), "places", &mut Report::default()).unwrap();
    assert_eq!(s.symbol_by.unwrap().size.as_deref(), Some("((0.5*(scale_linear(pop_max, 7026, 35676000, 8, 18))) * 3.779528) * 4.8"));
    // A layer of a fixed size scales with the rest: said.
    let fixed = places.replace(&dd(&[("size", "0.208333*(scale_linear(pop_max, 7026, 35676000, 8, 18))")]), "");
    let mut report = Report::default();
    read_style(&fixed, "places", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("scaled with its size")), "{:?}", report.notes);
    assert!(!report.notes.iter().any(|n| n.text.contains("drawn with the first's")), "{:?}", report.notes);

    let dashed = line.replace("outlineColor", "customDash");
    let mut report = Report::default();
    let s = read_style(&dashed, "roads", &mut report).unwrap();
    assert!(s.symbol_by.unwrap().stroke.is_none());
    assert!(report.notes.iter().any(|n| n.text.contains("data-defined")), "{:?}", report.notes);
}

/// A symbol layer's settings by expression (each its name and expression), as QGIS writes them.
fn dd(props: &[(&str, &str)]) -> String {
    let one = |(name, expr): &(&str, &str)| {
        format!(
            r#"<Option type="Map" name="{name}"><Option value="true" type="bool" name="active"/><Option value="{expr}" type="QString" name="expression"/>
            <Option value="3" type="int" name="type"/></Option>"#
        )
    };
    format!(
        r#"<data_defined_properties><Option type="Map"><Option value="" type="QString" name="name"/><Option type="Map" name="properties">{}</Option>
        <Option value="collection" type="QString" name="type"/></Option></data_defined_properties>"#,
        props.iter().map(one).collect::<String>()
    )
}

/// A symbol of several layers sized as a whole, as QGIS 4.4.0 writes one: the largest layer by the
/// size assistant, the others and their offsets by their share of it.
#[test]
fn a_marker_sized_as_a_whole_reads_as_sizes_by_the_field() {
    let layer_of = |name: &str, size: &str, offset: &str, properties: &str| {
        format!(
            r#"<layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="color" value="0,0,255,255"/><Option name="outline_color" value="255,0,0,255"/><Option name="outline_width" value="1"/><Option name="name" value="{name}"/><Option name="size" value="{size}"/><Option name="size_unit" value="MM"/><Option name="offset" value="{offset}"/><Option name="offset_unit" value="MM"/><Option name="cap_style" value="flat"/></Option>{properties}</layer>"#
        )
    };
    let assistant = r#"<data_defined_properties><Option type="Map"><Option name="properties" type="Map"><Option name="size" type="Map"><Option name="active" type="bool" value="true"/><Option name="field" type="QString" value="v"/><Option name="transformer" type="Map"><Option name="d" type="Map"><Option name="exponent" type="double" value="0.5"/><Option name="maxSize" type="double" value="9"/><Option name="maxValue" type="double" value="1234567.5"/><Option name="minSize" type="double" value="1"/><Option name="minValue" type="double" value="0"/><Option name="nullSize" type="double" value="4"/><Option name="scaleType" type="int" value="1"/></Option><Option name="t" type="int" value="1"/></Option><Option name="type" type="int" value="2"/></Option></Option></Option></data_defined_properties>"#;
    let whole = "coalesce(scale_polynomial(&quot;v&quot;, 0, 1.23457e+06, 1, 9, 0.5), 4)";
    let square =
        dd(&[("offset", &format!("tostring(0.25*({whole}))|| ',' || tostring(-0.125*({whole}))")), ("size", &format!("0.5*({whole})"))]);
    let line = dd(&[("offset", &format!("'0'|| ',' || tostring(0.5*({whole}))")), ("size", &format!("0.75*({whole})"))]);
    let style = |layers: &[String]| {
        format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}</symbol></symbols></renderer-v2></qgis>"#,
            layers.concat()
        )
    };
    let circle = layer_of("circle", "4", "0,0", assistant);
    let (square, line) = (layer_of("square", "2", "1,-0.5", &square), layer_of("line", "3", "0,2", &line));
    // Whichever layer is on top.
    for layers in [[circle.clone(), square.clone(), line.clone()], [square.clone(), line.clone(), circle.clone()]] {
        let mut report = Report::default();
        let s = read_style(&style(&layers), "points", &mut report).unwrap();
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        let Some(Renderer::Proportional { field, min_size, max_size, base, max, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
        let mm = 96.0 / 25.4;
        assert!(field == "v" && (max - 1234567.5).abs() < 5.0);
        assert!((min_size - mm).abs() < 1e-3 && (max_size - 9.0 * mm).abs() < 1e-3 && (base.size - 4.0 * mm).abs() < 1e-3);
        assert!(s.symbol_by.is_none_or(|b| b.is_empty()));
        assert_eq!(s.line_strokes.map(|l| l.len()), Some(3));
    }
    // An offset that stays as it is while the size grows: scaled with it by RustGIS, said.
    let mut report = Report::default();
    let layers = [circle.clone(), layer_of("square", "2", "1,-0.5", &dd(&[("size", &format!("0.5*({whole})"))]))];
    read_style(&style(&layers), "points", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.starts_with("the offsets of a marker's layers")), "{:?}", report.notes);
    // One moved by something else is left out, said.
    let mut report = Report::default();
    read_style(&style(&[circle.clone(), square.replace("tostring(0.25*", "tostring(0.75*")]), "points", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.starts_with("data-defined symbol settings")), "{:?}", report.notes);
    // A size expression whose coefficient doesn't match the layer's static share: offset isn't suppressed.
    let mut report = Report::default();
    let bad_share =
        layer_of("square", "2", "1,0", &dd(&[("offset", "tostring(0.25*(&quot;v&quot;))|| ',' || '0'"), ("size", "0.75*(&quot;v&quot;)")]));
    read_style(&style(&[circle, bad_share]), "points", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.starts_with("data-defined symbol settings")), "{:?}", report.notes);
    assert!(report.notes.iter().any(|n| n.text.starts_with("the offsets of a marker's layers")), "{:?}", report.notes);
    // Mixed angle properties: a layer with an expression angle stays rotating beside a field-rotated
    // sibling, while a layer with no angle stays fixed.
    let field_turn = layer_of("circle", "4", "0,0", &dd(&[("angle", "&quot;heading&quot;")]));
    let expr_turn = layer_of("square", "2", "0,0", &dd(&[("angle", "&quot;heading&quot; + 90")]));
    let fixed_mark = layer_of("triangle", "2", "0,0", "");
    let s = read_style(&style(&[fixed_mark, field_turn, expr_turn]), "points", &mut Report::default()).unwrap();
    let flags: Vec<bool> = s.line_strokes.unwrap().iter().map(|st| st.markers.unwrap().rotate).collect();
    assert_eq!(flags, [false, true, true]);
}

/// A marker's layers scale together where QGIS sizes them alike, however their sizes are written;
/// a layer sized by something else is said, and the marks aren't Proportional Symbols then.
#[test]
fn a_marker_layer_sized_on_its_own_is_said() {
    let layer_of = |size: &str, unit: &str, properties: &str| {
        format!(
            r#"<layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="circle"/><Option name="size" value="{size}"/><Option name="size_unit" value="{unit}"/></Option>{properties}</layer>"#
        )
    };
    let sized = |size: &str, unit: &str, e: &str| layer_of(size, unit, &dd(&[("size", &e.replace('"', "&quot;"))]));
    // An assistant over a field (`type` 2) or an expression (`type` 3).
    let assistant = |size: &str, unit: &str, (from, to): (f64, f64), of: &str| {
        let p = format!(
            r#"<data_defined_properties><Option type="Map"><Option name="properties" type="Map"><Option name="size" type="Map"><Option name="active" value="true"/>{of}<Option name="transformer" type="Map"><Option name="d" type="Map"><Option name="exponent" value="0.5"/><Option name="maxSize" value="{to}"/><Option name="maxValue" value="50"/><Option name="minSize" value="{from}"/><Option name="minValue" value="0"/><Option name="nullSize" value="{size}"/><Option name="scaleType" value="1"/></Option><Option name="t" value="1"/></Option></Option></Option></Option></data_defined_properties>"#
        );
        layer_of(size, unit, &p)
    };
    let field = r#"<Option name="field" value="v"/><Option name="type" value="2"/>"#;
    let over = r#"<Option name="expression" value="max(&quot;v&quot;, 3)"/><Option name="type" value="3"/>"#;
    let read = |layers: [String; 2]| {
        let qml = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}</symbol></symbols></renderer-v2></qgis>"#,
            layers.concat()
        );
        let mut report = Report::default();
        let s = read_style(&qml, "points", &mut report).unwrap();
        let said = report
            .notes
            .iter()
            .filter(|n| {
                n.text.starts_with("the layers of a marker sized by expression") && n.loss == Some(LossCode::ApproximatedQgisImport)
            })
            .count();
        (said, report.notes.len(), matches!(s.renderer, Some(Renderer::Proportional { .. })))
    };
    let big = sized("4", "MM", "\"v\"");
    let ranged = assistant("4", "MM", (1.0, 9.0), field);
    let whole = "coalesce(scale_polynomial(\"v\", 0, 50, 1, 9, 0.5), 4)";
    for (a, b, proportional) in [
        (big.clone(), sized("2", "MM", "0.5*(\"v\")"), false),
        // As people write it.
        (big.clone(), sized("2", "MM", "0.5 * ( \"v\" )"), false),
        (big.clone(), sized("2", "MM", "(\"v\")*0.5"), false),
        (big.clone(), sized("2", "MM", "\"v\" * 0.5"), false),
        // The same share in another unit, and through the factor RustGIS writes.
        (big.clone(), sized("0.2", "MM", "0.05*(\"v\")"), false),
        (big.clone(), sized("2", "Pixel", "0.5*(\"v\")"), false),
        (sized("4", "MM", "(\"v\") * 0.5"), sized("2", "MM", "0.5*((\"v\") * 0.5)"), false),
        (sized("9.6", "Pixel", "\"v\""), sized("7.2", "Point", "(\"v\") * 0.75"), false),
        (ranged.clone(), sized("2", "MM", &format!("0.5*({whole})")), true),
        (ranged.clone(), sized("2", "MM", &format!("0.5*(({whole}))")), true),
        (big.clone(), sized("2", "MM", "(0.5*((\"v\")))"), false),
        // One over an expression holding commas, which stays one.
        (assistant("4", "MM", (1.0, 9.0), over), sized("2", "MM", &format!("0.5*({})", whole.replace("\"v\"", "max(\"v\", 3)"))), false),
    ] {
        for layers in [[a.clone(), b.clone()], [b, a]] {
            assert_eq!(read(layers.clone()), (0, 0, proportional), "{layers:?}");
        }
    }
    // Each by an assistant of its own: the top one's sizes, Proportional Symbols where it is the largest.
    let own = assistant("2", "MM", (0.5, 4.5), field);
    assert_eq!(read([own.clone(), ranged.clone()]), (0, 0, true));
    assert_eq!(read([ranged.clone(), own]), (0, 0, false));
    // A bare field reference in an expression assistant matches a field assistant over the same field.
    let bare_expr = r#"<Option name="expression" value="v"/><Option name="type" value="3"/>"#;
    assert_eq!(read([assistant("2", "MM", (0.5, 4.5), bare_expr), ranged.clone()]), (0, 0, true));
    // When both layers have a hand-drawn curve, both ignored curves are counted; when only the
    // lower layer is curved, the mismatch notice fires.
    let bent = |size: &str, (from, to): (f64, f64)| {
        let p = format!(
            r#"<data_defined_properties><Option type="Map"><Option name="properties" type="Map"><Option name="size" type="Map"><Option name="active" value="true"/>{field}<Option name="transformer" type="Map"><Option name="d" type="Map"><Option name="exponent" value="0.5"/><Option name="maxSize" value="{to}"/><Option name="maxValue" value="50"/><Option name="minSize" value="{from}"/><Option name="minValue" value="0"/><Option name="nullSize" value="{size}"/><Option name="scaleType" value="1"/><Option name="curve" type="Map"><Option name="x" value="0,0.5,1"/><Option name="y" value="0,0.2,1"/></Option></Option><Option name="t" value="1"/></Option></Option></Option></Option></data_defined_properties>"#
        );
        layer_of(size, "MM", &p)
    };
    let both_bent_qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
        bent("2", (0.5, 4.5)),
        bent("4", (1.0, 9.0)),
    );
    let mut bent_report = Report::default();
    read_style(&both_bent_qml, "points", &mut bent_report).unwrap();
    let curve_note =
        bent_report.notes.iter().find(|n| n.text.contains("curves drawn by hand") && n.loss == Some(LossCode::ApproximatedQgisImport));
    assert_eq!(curve_note.map(|n| n.count), Some(2), "{:?}", bent_report.notes);
    assert_eq!(read([bent("2", (0.5, 4.5)), ranged.clone()]), (1, 1, false));
    for (a, b) in [
        (big.clone(), sized("2", "MM", "\"w\" * 2")),
        // Both by the field itself, which QGIS draws at one size; and a share that isn't its own.
        (big.clone(), sized("2", "MM", "\"v\"")),
        (big.clone(), sized("2", "MM", "0.75*(\"v\")")),
        // Not a number times one thing.
        (big, sized("2", "MM", "0.5*(\"v\")+(\"w\")")),
        (ranged.clone(), assistant("2", "MM", (1.0, 9.0), field)),
        (ranged.clone(), sized("2", "MM", &format!("0.5*({})", whole.replace("\"v\"", "\"w\"")))),
        (ranged.clone(), sized("2", "MM", "0.5*(\"v\")")),
        (ranged, layer_of("2", "MM", "")),
    ] {
        for layers in [[a.clone(), b.clone()], [b, a]] {
            let (said, _, proportional) = read(layers.clone());
            assert_eq!((said, proportional), (1, false), "{layers:?}");
        }
    }
    // A symbol-level size expression takes `by.size` before the layers are read, so per-layer
    // sizes are not treated as scaling with it and emit the coded approximation notice.
    let sym_qml = format!(
        r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}{}{}</symbol></symbols></renderer-v2></qgis>"#,
        dd(&[("size", "&quot;w&quot;")]),
        sized("2", "MM", "0.5*(\"v\")"),
        sized("4", "MM", "\"v\""),
    );
    let mut report = Report::default();
    let s = read_style(&sym_qml, "points", &mut report).unwrap();
    assert_eq!(
        report
            .notes
            .iter()
            .filter(|n| n.text.starts_with("the layers of a marker sized by expression") && n.loss == Some(LossCode::ApproximatedQgisImport))
            .count(),
        1,
        "{:?}",
        report.notes
    );
    assert!(!matches!(s.renderer, Some(Renderer::Proportional { .. })));
}

/// QGIS's line marker is a hash mark, on points and along lines: in its outline's colour and width,
/// square and round ends reaching half its width past its length.
#[test]
fn line_markers_read_as_hash_marks() {
    let read = |settings: &str, along: bool| {
        let marker = format!(
            r#"<symbol type="marker" name="0" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="line"/><Option name="color" value="0,0,255,255"/><Option name="outline_color" value="255,0,0,255"/><Option name="outline_width" value="2"/><Option name="outline_width_unit" value="Pixel"/><Option name="size" value="10"/><Option name="size_unit" value="Pixel"/>{settings}</Option></layer></symbol>"#
        );
        let symbol = if along {
            format!(
                r#"<symbol type="line" name="0" alpha="1"><layer class="MarkerLine" enabled="1">{}</layer></symbol>"#,
                marker.replace("name=\"0\"", "name=\"@0@0\"")
            )
        } else {
            marker
        };
        let qml = format!(r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols>{symbol}</symbols></renderer-v2></qgis>"#);
        let mut report = Report::default();
        let strokes = read_style(&qml, "l", &mut report).unwrap().line_strokes.unwrap();
        let [st] = strokes.as_slice() else { panic!("{strokes:?}") };
        let m = st.markers.unwrap();
        assert_eq!(m.mark, crate::LineMark::Hash);
        ((m.size, st.width.unwrap(), st.color.unwrap()), report)
    };
    let red = Rgba::rgb(255, 0, 0);
    for along in [false, true] {
        let (flat, report) = read(r#"<Option name="cap_style" value="flat"/>"#, along);
        assert_eq!(flat, (10.0, 2.0, red));
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        let (square, report) = read("", along);
        assert_eq!(square, (12.0, 2.0, red));
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        let (_, report) = read(r#"<Option name="cap_style" value="round"/><Option name="outline_style" value="dash"/>"#, along);
        assert!(
            report.notes.iter().any(|n| n.text.contains("round ends"))
                && report.notes.iter().any(|n| n.text.contains("dashed line markers")),
            "{:?}",
            report.notes
        );
        let (none, _) = read(r#"<Option name="outline_style" value="no"/>"#, along);
        assert_eq!(none.2.a(), 0);
    }
    // Square ends on a point line marker sized by expression scale with the length: said. Flat ends don't.
    let sized_line = |cap: &str| {
        format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="line"/><Option name="outline_color" value="255,0,0,255"/><Option name="outline_width" value="2"/><Option name="outline_width_unit" value="Pixel"/><Option name="size" value="10"/><Option name="size_unit" value="Pixel"/>{cap}</Option>{}</layer></symbol></symbols></renderer-v2></qgis>"#,
            dd(&[("size", "&quot;v&quot;")])
        )
    };
    let mut report = Report::default();
    read_style(&sized_line(""), "l", &mut report).unwrap();
    assert!(
        report.notes.iter().any(|n| n.loss == Some(LossCode::ApproximatedQgisImport) && n.text.contains("square or round ends")),
        "{:?}",
        report.notes
    );
    let mut report = Report::default();
    read_style(&sized_line(r#"<Option name="cap_style" value="flat"/>"#), "l", &mut report).unwrap();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// A layer of points with the fields QGIS's generated rule-based style filters by.
fn rule_points(rows: &[(&str, i64, &str)]) -> crate::Layer {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let fields = vec![Field::new("kind", FieldType::Text), Field::new("value", FieldType::Integer), Field::new("name", FieldType::Text)];
    let mut ds = Dataset::new("points", GeometryType::Point, fields);
    for (kind, value, name) in rows {
        let g = Geometry::Point(rustgis_geom::Coord::new(0.0, 0.0));
        ds.push(Some(g), vec![Value::Text((*kind).into()), Value::Int(*value), Value::Text((*name).into())]);
    }
    crate::Layer::new(1, ds)
}

/// The class each row of `l` draws with at 1:`scale`: its key, or `None` for the rest.
fn rule_classes(l: &crate::Layer, scale: Option<f64>) -> Vec<Option<String>> {
    let c = l.renderer.classer(&l.dataset, scale);
    let Renderer::Unique { classes, .. } = &l.renderer else { panic!("{:?}", l.renderer) };
    (0..l.dataset.features.len()).map(|r| l.renderer.unique_class(&l.dataset, r, &c).map(|i| classes[i].0.clone())).collect()
}

#[test]
fn a_rule_based_renderer_classes_each_feature_by_the_first_rule_it_meets() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml/renderer-RuleRenderer.qml");
    let mut report = Report::default();
    let s = read_style(&std::fs::read_to_string(path).unwrap(), "points", &mut report).unwrap();
    let Some(Renderer::Unique { field, classes, expression: Some(e), .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert!(field.is_empty(), "by expression, not a field");
    let keys: Vec<&str> = classes.iter().map(|c| c.0.as_str()).collect();
    assert_eq!(keys, ["a", "big", "fn", "inner"], "each rule a class, the else rule the rest");
    assert!(e.starts_with("CASE WHEN (\"kind\" = 'a') THEN 'a' WHEN "), "{e}");
    assert!(e.contains("(length(\"name\") > 3) THEN 'fn'"), "kept as QGIS wrote it: {e}");
    assert!(e.contains("(\"value\" < 50) AND (\"kind\" = 'c') THEN 'inner'"), "the parent's filter too: {e}");
    assert!(!report.notes.iter().any(|n| n.text.contains("rules") && !n.text.contains("letter case")), "{:?}", report.notes);
    assert_eq!(letter_case_notes(&report, "points"), 1, "{:?}", report.notes);
    assert_eq!(s.rules.len(), 4);

    let mut l = rule_points(&[("a", 10, "ab"), ("b", 60, "xy"), ("c", 20, "abcd"), ("c", 20, "ab"), ("z", 99, "ab")]);
    s.apply(&mut l);
    // "big" is drawn between 1:50,000 and 1:1,000 the wrong way round: at no scale in QGIS, at
    // every one without a map (an export).
    let at = |scale| rule_classes(&l, scale);
    let named = |v: &[Option<&str>]| v.iter().map(|k| k.map(str::to_string)).collect::<Vec<_>>();
    assert_eq!(at(Some(5000.0)), named(&[Some("a"), None, Some("fn"), Some("inner"), None]));
    assert_eq!(at(None), named(&[Some("a"), Some("big"), Some("fn"), Some("inner"), None]));
}

/// A categorized renderer by an expression is Unique Values by that expression (as RustGIS reads
/// it), each category a class; graduated ranges by an expression are still left out, noted.
#[test]
fn a_categorized_renderer_by_an_expression_classes_by_it() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let mut report = Report::default();
    let qml = std::fs::read_to_string(dir.join("renderer-categorizedSymbol-expression.qml")).unwrap();
    let s = read_style(&qml, "points", &mut report).unwrap();
    let Some(Renderer::Unique { field, classes, expression: Some(e), .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert!(field.is_empty(), "by expression, not a field");
    assert_eq!(e, "upper(\"kind\")");
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["A"]);
    assert!(!report.notes.iter().any(|n| n.text.contains("expression")), "{:?}", report.notes);
    let mut l = rule_points(&[("a", 1, "x"), ("b", 2, "y"), ("A", 3, "z")]);
    s.apply(&mut l);
    let named = |v: &[Option<&str>]| v.iter().map(|k| k.map(str::to_string)).collect::<Vec<_>>();
    assert_eq!(rule_classes(&l, None), named(&[Some("A"), None, Some("A")]));

    // The map's scale reads as RustGIS's; a field alone (quoted or not) is still a field.
    let by = |attr: &str| {
        let qml = format!(
            r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="{attr}"><categories><category value="1" symbol="0" label="One"/></categories>
            <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"><prop k="color" v="255,0,0,255"/></layer></symbol></symbols></renderer-v2></qgis>"#
        );
        let mut report = Report::default();
        (read_style(&qml, "points", &mut report).unwrap().renderer, report)
    };
    let (r, _) = by("if(@map_scale &lt; 10000, 1, 2)");
    assert_eq!(r.as_ref().and_then(|r| r.expression()), Some(format!("if((@map_scale / {QGIS_SCALE}) < 10000, 1, 2)").as_str()));
    for attr in ["kind", "&quot;kind&quot;"] {
        let (r, _) = by(attr);
        assert!(matches!(&r, Some(Renderer::Unique { field, expression: None, .. }) if field == "kind"), "{r:?}");
    }
    // Too long to read: drawn with the first category's symbol, noted.
    let (r, report) = by(&format!("{}1", "1 + ".repeat(5000)));
    assert!(matches!(r, Some(Renderer::Single(_))), "{r:?}");
    assert!(report.notes.iter().any(|n| n.text.contains("too long to read") && n.text.len() < 300), "{:?}", report.notes);
    // ... passing over a switched-off category.
    let qml = format!(
        r#"<qgis version="3.10"><renderer-v2 type="categorizedSymbol" attr="{}1"><categories><category value="1" symbol="0" render="false"/><category value="2" symbol="1"/></categories>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"><prop k="color" v="255,0,0,255"/></layer></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,0,255,255"/></layer></symbol></symbols></renderer-v2></qgis>"#,
        "1 + ".repeat(5000)
    );
    let s = read_style(&qml, "points", &mut Report::default()).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(sym)) if sym.fill == Rgba::rgb(0, 0, 255)), "{:?}", s.renderer);
    // ... nothing, with no category to draw (rather than the layer's own look).
    let qml = format!(
        r#"<qgis version="3.10"><renderer-v2 type="categorizedSymbol" attr="{}1"><categories><category value="1" symbol="0" render="false"/></categories>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#,
        "1 + ".repeat(5000)
    );
    let s = read_style(&qml, "points", &mut Report::default()).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(sym)) if sym.fill.0[3] == 0 && sym.stroke.0[3] == 0), "{:?}", s.renderer);
    assert_eq!((s.line_strokes.as_deref(), s.fill_layers.as_deref()), (Some(&[][..]), Some(&[][..])));
    // ... a line category of stacked strokes with them.
    let long = format!("{}1", "1 + ".repeat(5000));
    let qml = format!(
        r#"<qgis version="3.10"><renderer-v2 type="categorizedSymbol" attr="{long}"><categories><category value="1" symbol="0"/></categories>
        <symbols><symbol type="line" name="0" alpha="1"><layer class="SimpleLine" enabled="1" pass="0"><prop k="line_color" v="90,40,20,255"/><prop k="line_width" v="1.2"/></layer>
        <layer class="SimpleLine" enabled="1" pass="0"><prop k="line_color" v="240,140,40,255"/><prop k="line_width" v="0.8"/></layer></symbol></symbols></renderer-v2></qgis>"#
    );
    let s = read_style(&qml, "roads", &mut Report::default()).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(_))), "{:?}", s.renderer);
    assert_eq!(s.line_strokes.as_ref().map(Vec::len), Some(2), "{:?}", s.line_strokes);

    // Boolean categories are recorded, each value once, to be matched where the layer is added;
    // their classes keep QGIS's values until then.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="&quot;value&quot; &gt; 50"><categories>
        <category value="true" type="bool" symbol="0"/><category value="false" type="bool" symbol="0"/><category value="true" type="string" symbol="0"/>
        <category type="bool" symbol="0"><val value="true"/><val value="false"/></category></categories>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#;
    let s = read_style(qml, "points", &mut Report::default()).unwrap();
    let Some(Renderer::Unique { classes, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["true", "false", "true", "true", "false"]);
    assert_eq!(s.bool_classes, ["true", "false"]);
    // A boolean category past the class limit isn't recorded: a text class of its value stays text.
    let many: String = (0..renderer::MAX_CLASSES).map(|i| format!(r#"<category value="v{i}" type="string" symbol="0"/>"#)).collect();
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="&quot;value&quot; &gt; 50"><categories>
        <category value="true" type="string" symbol="0"/>{many}<category value="true" type="bool" symbol="0"/></categories>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#
    );
    let s = read_style(&qml, "points", &mut Report::default()).unwrap();
    assert!(s.bool_classes.is_empty(), "{:?}", s.bool_classes);

    // Renaming a class takes its label, strokes and fills along, and never onto another class.
    let mut r = Renderer::Unique {
        field: String::new(),
        classes: vec![("true".into(), symbol::hidden()), ("x".into(), symbol::hidden())],
        other: symbol::hidden(),
        ramp: crate::color::Ramp::default(),
        class_labels: [("true".to_string(), "Yes".to_string())].into(),
        other_label: None,
        class_strokes: [("true".to_string(), Vec::new())].into(),
        other_strokes: Vec::new(),
        class_fills: [("true".to_string(), Vec::new())].into(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    assert!(!rename_class(&mut r, "true", "x") && !rename_class(&mut r, "nosuch", "y"));
    assert!(rename_class(&mut r, "true", "True"));
    let Renderer::Unique { classes, class_labels, class_strokes, class_fills, .. } = &r else { panic!("{r:?}") };
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["True", "x"]);
    assert_eq!((class_labels.get("True").map(String::as_str), class_strokes.contains_key("True")), (Some("Yes"), true));
    assert!(!class_labels.contains_key("true"));
    assert!(class_fills.contains_key("True") && !class_fills.contains_key("true") && !class_strokes.contains_key("true"));
    assert_eq!((bool_key("TRUE", true), bool_key("false", false), bool_key("yes", true)), (Some("True"), Some("false"), None));

    // By a field, a boolean category matches the field's text as it is.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="categorizedSymbol" attr="kind"><categories>
        <category value="true" type="bool" symbol="0"/></categories>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#;
    let s = read_style(qml, "points", &mut Report::default()).unwrap();
    assert!(
        matches!(&s.renderer, Some(Renderer::Unique { classes, .. }) if classes.first().is_some_and(|c| c.0 == "true")),
        "{:?}",
        s.renderer
    );
    assert_eq!(s.bool_classes, ["true"]);

    let mut report = Report::default();
    let qml = std::fs::read_to_string(dir.join("renderer-graduatedSymbol-size-expression.qml")).unwrap();
    read_style(&qml, "points", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("ranges by the expression `value * 2` (only by a field)")), "{:?}", report.notes);
}

/// A renderer whose only rule is an else rule draws every feature with its symbol: one symbol,
/// nothing approximated.
#[test]
fn a_lone_else_rule_is_one_symbol() {
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r"><rule filter="ELSE" symbol="0" label="All"/></rules>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    let s = read_style(qml, "points", &mut report).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(_))), "{:?}", s.renderer);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Of two top-level else rules, the first draws the rest; the second adds no class.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">
        <rule filter="&quot;value&quot; &gt;= 20 AND &quot;kind&quot; = 'a'" symbol="0" label="A"/>
        <rule filter="ELSE" symbol="1" label="First rest"/><rule filter="ELSE" symbol="0" label="Second rest"/></rules>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,0,255,255"/></layer></symbol></symbols></renderer-v2></qgis>"#;
    let s = read_style(qml, "points", &mut Report::default()).unwrap();
    let mut l = rule_points(&[("a", 30, "q"), ("b", 30, "q")]);
    s.apply(&mut l);
    assert_eq!(rule_classes(&l, None), [Some("A".to_string()), None]);
    assert!(
        matches!(&l.renderer, Renderer::Unique { other, other_label: Some(o), .. } if o == "First rest" && other.fill == crate::Rgba::rgb(0, 0, 255)),
        "{:?}",
        l.renderer
    );
    // So too beside rules on one field's values (Unique Values on it).
    let simple = qml.replace(r#"&quot;value&quot; &gt;= 20 AND &quot;kind&quot; = 'a'"#, r#"&quot;kind&quot; = 'a'"#);
    let mut l = rule_points(&[("a", 30, "q"), ("b", 30, "q")]);
    read_style(&simple, "points", &mut Report::default()).unwrap().apply(&mut l);
    assert!(
        matches!(&l.renderer, Renderer::Unique { field, other, other_label: Some(o), .. } if field == "kind" && o == "First rest" && other.fill == crate::Rgba::rgb(0, 0, 255)),
        "{:?}",
        l.renderer
    );
}

#[test]
fn rules_keep_their_scales_else_rules_and_switched_off_groups() {
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">
        <rule filter="&quot;value&quot; &gt;= 50" label="Big" symbol="0" scalemaxdenom="100000"/>
        <rule filter="&quot;kind&quot; = 'c'" label="C">
          <rule filter="&quot;value&quot; &lt; 15" symbol="1" label="Small c"/>
          <rule filter="ELSE" symbol="2" label="Other c" scalemindenom="10000"/>
        </rule>
        <rule filter="&quot;kind&quot; = 'a'" active="0"><rule filter="TRUE" symbol="3" label="Never"/></rule>
        <rule filter="&quot;name&quot; || 'x' = 'abx'" symbol="3" label="Big"/>
      </rules><symbols>
        <symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"><prop k="color" v="255,0,0,255"/></layer></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,255,0,255"/></layer></symbol>
        <symbol type="marker" name="2"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,0,255,255"/></layer></symbol>
        <symbol type="marker" name="3"><layer class="SimpleMarker" enabled="1"><prop k="color" v="9,9,9,255"/></layer></symbol>
      </symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    let s = read_style(qml, "points", &mut report).unwrap();
    let Some(Renderer::Unique { classes, other, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    let keys: Vec<&str> = classes.iter().map(|c| c.0.as_str()).collect();
    // A switched-off rule takes the rules under it; a label used twice is told apart.
    assert_eq!(keys, ["Big", "Small c", "Other c", "Big (2)"]);
    assert_eq!(classes[1].1.fill, Rgba::rgb(0, 255, 0));
    assert_eq!(other.fill.a(), 0, "no else rule at the top: the rest isn't drawn");
    assert!(!report.notes.iter().any(|n| n.text.contains("scales")), "scales are kept: {:?}", report.notes);

    let mut l = rule_points(&[("z", 80, "q"), ("c", 10, "q"), ("c", 30, "q"), ("a", 1, "ab"), ("a", 1, "q")]);
    s.apply(&mut l);
    let named = |v: &[Option<&str>]| v.iter().map(|k| k.map(str::to_string)).collect::<Vec<_>>();
    // Zoomed in past 1:10,000 (QGIS's), "Other c" is gone; out past 1:100,000, "Big" is.
    assert_eq!(rule_classes(&l, Some(50_000.0)), named(&[Some("Big"), Some("Small c"), Some("Other c"), Some("Big (2)"), None]));
    assert_eq!(rule_classes(&l, Some(5_000.0)), named(&[Some("Big"), Some("Small c"), None, Some("Big (2)"), None]));
    assert_eq!(rule_classes(&l, Some(500_000.0)), named(&[None, Some("Small c"), Some("Other c"), Some("Big (2)"), None]));
    // A sibling's filter that is unknown for a feature (a null value) isn't met: the else rule
    // takes it.
    let mut l = rule_points(&[("c", 0, "q")]);
    l.dataset.features.set_value(0, 1, rustgis_data::Value::Null);
    s.apply(&mut l);
    assert_eq!(rule_classes(&l, None), named(&[Some("Other c")]));
}

#[test]
fn rules_past_what_one_expression_holds_are_drawn_with_the_first_and_noted() {
    let rules: String =
        (0..300).map(|i| format!(r#"<rule filter="&quot;value&quot; = {i} AND upper(&quot;kind&quot;) = 'A'" symbol="0"/>"#)).collect();
    let qml = format!(
        r#"<qgis><renderer-v2 type="RuleRenderer"><rules key="r">{rules}</rules><symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    let s = read_style(&qml, "points", &mut report).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(_))), "{:?}", s.renderer);
    assert!(report.notes.iter().any(|n| n.text.contains("300 rules")), "{:?}", report.notes);
    // Rules on one field's values are still Unique Values on that field, as before.
    let qml = r#"<qgis><renderer-v2 type="RuleRenderer"><rules key="r"><rule filter="&quot;kind&quot; = 'a'" symbol="0"/><rule filter="ELSE" symbol="0"/></rules>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#;
    let s = read_style(qml, "points", &mut Report::default()).unwrap();
    assert!(matches!(&s.renderer, Some(Renderer::Unique { field, expression: None, .. }) if field == "kind"), "{:?}", s.renderer);
    assert!(s.rules.is_empty());
}

#[test]
fn an_else_rule_takes_what_its_siblings_dont_draw_at_the_scale() {
    // Under "Big": kind a only zoomed in past 1:10,000 (QGIS's), and the rest.
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">
        <rule filter="&quot;value&quot; &gt;= 20" label="Big">
          <rule filter="&quot;kind&quot; = 'a'" symbol="0" label="A" scalemaxdenom="10000"/>
          <rule filter="ELSE" symbol="1" label="Rest of big"/>
        </rule>
        <rule label="Group without a filter"><rule filter="ELSE" symbol="1" label="Never"/><rule symbol="0" label="All"/></rule>
      </rules><symbols>
        <symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"/></symbol>
      </symbols></renderer-v2></qgis>"#;
    let s = read_style(qml, "points", &mut Report::default()).unwrap();
    let mut l = rule_points(&[("a", 30, "q"), ("b", 30, "q"), ("a", 5, "q")]);
    s.apply(&mut l);
    let named = |v: &[Option<&str>]| v.iter().map(|k| k.map(str::to_string)).collect::<Vec<_>>();
    // Zoomed in, kind a is "A"; zoomed out, the else rule takes it. Beside a rule with no filter
    // (every feature), an else rule draws nothing.
    assert_eq!(rule_classes(&l, Some(5_000.0)), named(&[Some("A"), Some("Rest of big"), Some("All")]));
    assert_eq!(rule_classes(&l, Some(50_000.0)), named(&[Some("Rest of big"), Some("Rest of big"), Some("All")]));
    // The legend lists what is drawn at the map's scale.
    let legend = |scale| l.shown_legend(scale).unwrap().into_iter().map(|e| e.label).collect::<Vec<_>>();
    assert_eq!(legend(5_000.0), ["A", "All", "Rest of big"]);
    assert_eq!(legend(50_000.0), ["All", "Rest of big"]);
}

/// A rule under an else rule takes only what the else rule does: what none of its siblings
/// draws, even before them; a label rule too.
#[test]
fn rules_under_an_else_rule_take_only_the_rest() {
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r">
        <rule filter="ELSE" label="Rest group"><rule symbol="1" label="Rest"/></rule>
        <rule filter="&quot;kind&quot; = 'a'" symbol="0" label="A"/>
      </rules><symbols>
        <symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"/></symbol>
      </symbols></renderer-v2>
      <labeling type="rule-based"><rules key="r">
        <rule filter="ELSE"><rule description="Rest"><settings><text-style fieldName="name"/></settings></rule></rule>
        <rule filter="&quot;kind&quot; = 'a'" description="A"><settings><text-style fieldName="name"/></settings></rule>
        <rule active="0"><rule description="Off"><settings><text-style fieldName="name"/></settings></rule></rule>
      </rules></labeling></qgis>"#;
    let mut report = Report::default();
    let s = read_style(qml, "points", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("past the")), "{:?}", report.notes);
    let mut l = rule_points(&[("a", 1, "x"), ("b", 1, "y")]);
    s.apply(&mut l);
    // Kind a is A's, not the rest's (the rules are Unique Values on kind, the rest the others,
    // under the else rule's label).
    assert_eq!(rule_classes(&l, Some(5_000.0)), [Some("a".to_string()), None]);
    assert!(matches!(&l.renderer, Renderer::Unique { other_label: Some(o), .. } if o == "Rest"), "{:?}", l.renderer);
    assert!(l.labels.class("Off").is_none(), "a label rule under a switched-off one isn't read");
    let rest = l.labels.class("Rest").expect("the label rule under the else rule");
    assert!(rest.where_.as_deref().is_some_and(|w| w.contains("NOT")), "{:?}", rest.where_);
}

/// A sibling counts against an else rule only where it, or a rule under it, draws (as QGIS has
/// it): a rule without a symbol or label settings and nothing under it takes nothing, and a group
/// takes only what the rules under it draw.
#[test]
fn else_rules_take_what_siblings_that_draw_nothing_leave() {
    let qml = r#"<qgis version="3.40.0"><renderer-v2 type="RuleRenderer"><rules key="r"><rule filter="&quot;value&quot; &gt;= 1" label="Outer">
        <rule filter="&quot;kind&quot; = 'b'" label="Hidden"/>
        <rule label="Group"><rule filter="&quot;kind&quot; = 'a'" symbol="0" label="A"/></rule>
        <rule filter="ELSE" symbol="1" label="Rest"/>
      </rule></rules><symbols>
        <symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"/></symbol>
      </symbols></renderer-v2>
      <labeling type="rule-based"><rules key="r">
        <rule filter="&quot;kind&quot; = 'b'" description="No settings"/>
        <rule description="Label group"><rule filter="&quot;kind&quot; = 'a'" description="A"><settings><text-style fieldName="name"/></settings></rule></rule>
        <rule filter="ELSE" description="Rest"><settings><text-style fieldName="name"/></settings></rule>
      </rules></labeling></qgis>"#;
    let s = read_style(qml, "points", &mut Report::default()).unwrap();
    let mut l = rule_points(&[("a", 1, "x"), ("b", 1, "y"), ("c", 1, "z")]);
    s.apply(&mut l);
    // (Kind b, which the hidden rule doesn't draw, is the rest's.)
    let named = |v: &[&str]| v.iter().map(|k| Some(k.to_string())).collect::<Vec<_>>();
    assert_eq!(rule_classes(&l, Some(5_000.0)), named(&["A", "Rest", "Rest"]));
    let names = |row: usize| {
        crate::LabelMatcher::new(&l.labels, &l.dataset, Some(5_000.0))
            .classes_of(&l.dataset, row)
            .filter(|(_, c)| c.visible)
            .map(|(_, c)| c.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(0), ["A"]);
    assert_eq!(names(1), ["Rest"]);
    assert_eq!(names(2), ["Rest"]);
}

/// A label else rule beside more siblings than one clause holds is left out, and said so.
#[test]
fn a_label_else_rule_too_long_to_read_is_noted() {
    let long = "x".repeat(200);
    let rules: String = (0..60)
        .map(|i| format!(r#"<rule filter="&quot;name&quot; = '{long}{i}'" description="R{i}"><settings><text-style fieldName="name"/></settings></rule>"#))
        .collect();
    let qml = format!(
        r#"<qgis version="3.40.0"><labeling type="rule-based"><rules key="r">{rules}<rule filter="ELSE" description="Rest"><settings><text-style fieldName="name"/></settings></rule></rules></labeling></qgis>"#
    );
    let mut report = Report::default();
    let s = read_style(&qml, "points", &mut report).unwrap();
    let mut l = rule_points(&[("a", 1, "x")]);
    s.apply(&mut l);
    assert!(l.labels.class("Rest").is_none());
    assert!(l.labels.class("R0").is_some() && l.labels.class("R59").is_some(), "its siblings are kept");
    assert!(report.notes.iter().any(|n| n.text.contains("\"Rest\"")), "{:?}", report.notes);
}

/// A label else rule takes what its siblings don't label, as the renderer's else rules do: at
/// their scales, a feature a sibling's filter is unknown for, and nothing beside a sibling with
/// no filter.
#[test]
fn label_else_rules_take_what_their_siblings_dont_at_their_scales() {
    let settings = r#"<settings><text-style fieldName="name"/></settings>"#;
    let read = |rules: &str| {
        let qml = format!(r#"<qgis version="3.40.0"><labeling type="rule-based"><rules key="r">{rules}</rules></labeling></qgis>"#);
        let s = read_style(&qml, "points", &mut Report::default()).unwrap();
        let mut l = rule_points(&[("a", 1, "x"), ("b", 1, "y"), ("c", 1, "z")]);
        // A feature whose kind is unknown: A's filter is null for it.
        l.dataset.features.edit_rows(|rows| {
            if let Some(f) = rows.get_mut(2).and_then(|f| f.attrs.get_mut(0)) {
                *f = rustgis_data::Value::Null;
            }
        });
        s.apply(&mut l);
        l
    };
    let names = |l: &crate::Layer, scale: f64, row: usize| {
        crate::LabelMatcher::new(&l.labels, &l.dataset, Some(scale))
            .classes_of(&l.dataset, row)
            .filter(|(_, c)| c.visible)
            .map(|(_, c)| c.name.clone())
            .collect::<Vec<_>>()
    };
    let l = read(&format!(
        r#"<rule filter="&quot;kind&quot; = 'a'" description="A" scalemaxdenom="10000">{settings}</rule><rule filter="ELSE" description="Rest">{settings}</rule>"#
    ));
    // Zoomed in, A labels kind a; zoomed out past its range (kept on its class, which isn't drawn
    // there), the rest does too. Kind b and the unknown one are the rest's at every scale.
    assert_eq!(names(&l, 5_000.0, 0), ["A"]);
    assert_eq!(names(&l, 50_000.0, 0), ["A", "Rest"]);
    assert!(l.labels.class("A").and_then(|a| a.min_scale).is_some_and(|out| out < 50_000.0));
    for scale in [5_000.0, 50_000.0] {
        assert_eq!(names(&l, scale, 1), ["Rest"], "{scale}");
        assert_eq!(names(&l, scale, 2), ["Rest"], "{scale}");
    }
    // Beside a rule with no filter (every feature), an else rule labels nothing.
    let l = read(&format!(r#"<rule description="All">{settings}</rule><rule filter="ELSE" description="Never">{settings}</rule>"#));
    for row in 0..3 {
        assert_eq!(names(&l, 5_000.0, row), ["All"], "{row}");
    }
    // A rule inside a group is labelled only within both ranges, as the renderer draws it.
    let l = read(&format!(
        r#"<rule description="Group" scalemaxdenom="10000"><rule filter="&quot;kind&quot; = 'a'" description="Inner" scalemaxdenom="50000">{settings}</rule></rule>"#
    ));
    assert_eq!(names(&l, 5_000.0, 0), ["Inner"]);
    assert!(l.labels.class("Inner").and_then(|c| c.min_scale).is_some_and(|out| (out - 10_000.0 * QGIS_SCALE).abs() < 1e-6));
    // Its settings' own range too keeps within the group's.
    let l = read(
        r#"<rule description="Group" scalemaxdenom="10000"><rule description="Own"><settings><text-style fieldName="name"/><rendering scaleVisibility="1" scaleMin="50000"/></settings></rule></rule>"#,
    );
    assert!(l.labels.class("Own").and_then(|c| c.min_scale).is_some_and(|out| (out - 10_000.0 * QGIS_SCALE).abs() < 1e-6));
}

#[test]
fn many_rules_read_quickly() {
    // Thousands of rules beside thousands of else rules: bounded, not one sibling list each.
    // (A switched-off rule past them draws nothing, so it isn't among those said left out.)
    let rules: String = (0..20_000)
        .map(|i| format!(r#"<rule filter="a = {i}" symbol="0"/><rule filter="ELSE" symbol="0"/>"#))
        .chain(std::iter::once(r#"<rule filter="a = 1" symbol="0" active="0"/>"#.to_string()))
        .collect();
    let qml = format!(
        r#"<qgis><renderer-v2 type="RuleRenderer"><rules key="r">{rules}</rules><symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2>
        <labeling type="rule-based"><rules key="r">{}</rules></labeling></qgis>"#,
        (0..20_000).map(|i| format!(r#"<rule filter="a = {i}"><settings><text-style fieldName="a"/></settings></rule><rule filter="ELSE"><settings><text-style fieldName="a"/></settings></rule>"#)).collect::<String>()
    );
    let t = std::time::Instant::now();
    let mut report = Report::default();
    let s = read_style(&qml, "points", &mut report).unwrap();
    assert!(t.elapsed().as_secs_f64() < 10.0, "{:?}", t.elapsed());
    // Each picks a value of one field: Unique Values on it, its classes bounded.
    assert!(
        matches!(&s.renderer, Some(Renderer::Unique { field, classes, .. }) if field == "a" && classes.len() <= 4096),
        "{:?}",
        s.renderer.as_ref().map(|r| r.kind_label())
    );
    // The rules past those read are said, with how many: 40,000 drawing rules, 4,096 read; 40,000
    // label rules, 256 read.
    assert!(report.notes.iter().any(|n| n.text.contains("35904 of its rules, past the")), "{:?}", report.notes);
    assert!(report.notes.iter().any(|n| n.text.contains("39744 of its label rules, past the")), "{:?}", report.notes);
}

/// A layer filter (subset string) reading the map's scale can't be a definition query, which has
/// no scale: it is left out, said, rather than kept to take no feature.
#[test]
fn a_subset_string_reading_the_scale_is_left_out() {
    for (subset, kept) in [("$scale &lt; 5000", false), ("@map_scale &lt; 5000", false), ("&quot;kind&quot; = '$scale'", true)] {
        let project = format!(
            r#"<qgis><projectlayers><maplayer type="vector"><id>a</id><datasource>./a.gpkg|layername=a|subset={subset}</datasource><layername>A</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#
        );
        let mut report = Report::default();
        let p = read_project(&project, "/maps", &mut report).unwrap();
        assert_eq!(p.layers[0].definition_query.is_some(), kept, "{subset}");
        assert_eq!(report.notes.iter().any(|n| n.text.contains("reads the map's scale")), !kept, "{subset}: {:?}", report.notes);
    }
}

#[test]
fn a_resolved_diagram_note_keeps_other_same_named_layers_notes() {
    let mut report = Report::default();
    let styles = ["value", "angle"].map(|field| {
        let xml = format!(
            r##"<qgis><LinearlyInterpolatedDiagramRenderer diagramType="Pie" lowerValue="0" upperValue="10" lowerWidth="2" upperWidth="4" classificationField="value"><DiagramCategory enabled="1"><attribute field="{field}" color="#ff0000"/><attribute field="nosuch" color="#00ff00"/></DiagramCategory></LinearlyInterpolatedDiagramRenderer></qgis>"##
        );
        read_style(&xml, "same", &mut report).unwrap()
    });
    assert_eq!(report.notes.iter().find(|n| n.text.contains("not by")).unwrap().count, 2);
    for (style, field) in styles.iter().zip(["value", "angle"]) {
        let mut data = rustgis_data::Dataset::new("same", rustgis_data::GeometryType::Point, Vec::new());
        data.fields.push(rustgis_data::Field::new(field, rustgis_data::FieldType::Double));
        let mut layer = crate::Layer::new(1, data);
        style.apply(&mut layer);
        style.check_diagram_fields(&mut layer, "same", &mut report);
    }
    assert_eq!(report.notes.iter().find(|n| n.text.contains("not by")).unwrap().count, 1, "only one layer's provisional note is withdrawn");
}

#[test]
fn diagrams_carry_over_as_pie_diagrams() {
    use crate::{DiagramKind, DiagramSize};
    let read = |name: &str| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("testdata/qgis/generated/qml/diagram-{name}.qml"));
        let mut report = Report::default();
        let s = read_style(&std::fs::read_to_string(path).unwrap(), "polygons", &mut report).unwrap();
        (s, report)
    };
    let fields = |d: &crate::DiagramSettings| d.categories.iter().map(|c| c.field.clone()).collect::<Vec<_>>();
    let mm = |v: f32| v * 96.0 / 25.4;
    let said = |r: &Report, part: &str| r.notes.iter().any(|n| n.text.contains(part));

    // A pie as QGIS writes it: 12 mm across, its slices counterclockwise from 12 o'clock (drawn
    // clockwise in reverse order), a white background and a 0.3 mm grey outline. Nothing noted.
    let (s, report) = read("pie");
    let d = s.diagram.clone().unwrap();
    assert_eq!(d.kind, DiagramKind::Pie);
    assert_eq!(fields(&d), ["angle", "value"]);
    assert_eq!(d.categories[1].colour, Rgba::rgb(0xe4, 0x1a, 0x1c));
    assert!(matches!(d.size, DiagramSize::Fixed(r) if (r - mm(6.0)).abs() < 1e-3), "{:?}", d.size);
    assert_eq!(d.start_angle, 0.0);
    assert_eq!(d.background, Some(Rgba::rgb(255, 255, 255)));
    assert_eq!(d.stroke, Rgba::rgb(0x33, 0x33, 0x33));
    assert!((d.stroke_width - mm(0.3)).abs() < 1e-3);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // Applied, the layer draws it.
    let ds = rustgis_data::Dataset::new("polygons", rustgis_data::GeometryType::Polygon, Vec::new());
    let mut layer = crate::Layer::new(1, ds);
    s.apply(&mut layer);
    assert_eq!(layer.diagram, Some(d));
    // A style with no diagram RustGIS draws (here a text diagram) leaves the layer's own.
    read("text").0.apply(&mut layer);
    assert!(layer.diagram.is_some());

    // A category by an expression is left out, noted once with it.
    let (s, report) = read("pie-expression");
    assert_eq!(fields(&s.diagram.unwrap()), ["id", "value"]);
    assert!(said(&report, r#"1 diagram category by an expression (the first: `"angle" / 2`)"#), "{:?}", report.notes);

    // Sized by its categories, with the zero lower radius raised to the visible minimum: noted.
    let (s, report) = read("pie-scaled");
    let DiagramSize::Scaled { min_size, max_size, min, max } = s.diagram.unwrap().size else { panic!("not scaled") };
    assert!(min_size == crate::diagram::MIN_SIZE && (max_size - mm(10.0)).abs() < 1e-3 && min == 0.0 && max == 400.0);
    assert!(said(&report, "smaller than RustGIS draws them"), "{:?}", report.notes);
    assert!(!said(&report, "not by"), "{:?}", report.notes);

    // Histograms and stacked bars are left out, noted: RustGIS's bars draw shares, not values.
    for (name, part) in [
        ("histogram", "its histogram diagrams"),
        ("histogram-scaled", "its histogram diagrams"),
        ("stackedbar", "its stacked bar diagrams"),
    ] {
        let (s, report) = read(name);
        assert!(s.diagram.is_none(), "{name}");
        assert!(said(&report, part), "{name}: {:?}", report.notes);
    }
    // Sized by a field rather than the sum of its categories: noted.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml/diagram-pie-scaled.qml");
    let text = std::fs::read_to_string(path)
        .unwrap()
        .replace(r#"classificationAttributeExpression="&quot;value&quot; + &quot;angle&quot;""#, r#"classificationField="value""#);
    let mut report = Report::default();
    assert!(read_style(&text, "polygons", &mut report).unwrap().diagram.is_some());
    assert!(said(&report, "sized by the sum of their categories, not by `value`"), "{:?}", report.notes);
    // A text diagram has no RustGIS counterpart.
    let (s, report) = read("text");
    assert!(s.diagram.is_none());
    assert!(said(&report, "its diagrams (of the kind Text)"), "{:?}", report.notes);

    // Written by hand: clockwise from 3 o'clock, half opaque, no background, its settings noted.
    let attrs: String = (0..18).map(|i| format!(r##"<attribute field="f{i}" color="#ff0000" colorOpacity="0.5"/>"##)).collect();
    let qml = |category: &str, settings: &str| {
        format!(
            r#"<qgis version="3.40.0"><SingleCategoryDiagramRenderer diagramType="Pie">{category}</SingleCategoryDiagramRenderer>{settings}</qgis>"#
        )
    };
    let style = |text: &str| {
        let mut report = Report::default();
        let s = read_style(text, "A", &mut report).unwrap();
        (s.diagram, report)
    };
    let (d, report) = style(&qml(
        &format!(
            r##"<DiagramCategory enabled="1" opacity="0.5" rotationOffset="0" direction="0" width="4" sizeType="Point" backgroundColor="#ffffff" backgroundAlpha="0" penColor="#000000" penWidth="1" lineSizeType="Pixel" scaleBasedVisibility="1">{attrs}</DiagramCategory>"##
        ),
        r#"<DiagramLayerSettings dist="3" showAll="0"><properties><Option type="Map"><Option name="properties" type="Map"><Option name="show" type="Map"><Option name="active" type="bool" value="true"/></Option></Option></Option></properties></DiagramLayerSettings>"#,
    ));
    let d = d.unwrap();
    assert_eq!(d.start_angle, 90.0);
    assert_eq!(fields(&d)[..2], ["f0", "f1"]);
    assert_eq!(d.categories.len(), crate::diagram::MAX_CATEGORIES);
    assert_eq!(d.categories[0].colour, Rgba::new(255, 0, 0, 64));
    assert_eq!(d.background, None);
    assert!(matches!(d.size, DiagramSize::Fixed(r) if (r - 2.0 * 96.0 / 72.0).abs() < 1e-3));
    assert_eq!(d.stroke, Rgba::new(0, 0, 0, 128));
    assert_eq!(d.stroke_width, 1.0);
    for part in [
        "2 diagram categories past the first 16",
        "scale range",
        "distance from their features",
        "where they overlap",
        "data-defined settings",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
    // The categories past the cap are a coded loss (#4599).
    let past = report.notes.iter().find(|n| n.text.contains("diagram categories past")).and_then(|n| n.loss);
    assert_eq!(past, Some(rustgis_data::loss::LossCode::DroppedOverLimit), "{:?}", report.notes);
    // Switched off: none, and nothing to say.
    let (d, report) = style(&qml(r##"<DiagramCategory enabled="0"><attribute field="a" color="#ff0000"/></DiagramCategory>"##, ""));
    assert!(d.is_none() && report.notes.is_empty(), "{:?}", report.notes);
    // Only categories by expressions: none, noted.
    let (d, report) =
        style(&qml(r##"<DiagramCategory enabled="1"><attribute field="&quot;a&quot; * 2" color="#ff0000"/></DiagramCategory>"##, ""));
    assert!(d.is_none());
    assert!(said(&report, "no category from a field"), "{:?}", report.notes);
    // Too large, or too wide an outline: drawn at RustGIS's largest, noted.
    let (d, report) = style(&qml(
        r##"<DiagramCategory enabled="1" width="150" penWidth="5"><attribute field="a" color="#ff0000"/></DiagramCategory>"##,
        "",
    ));
    assert!(matches!(d.unwrap().size, DiagramSize::Fixed(r) if r == crate::diagram::MAX_SIZE));
    assert!(said(&report, "larger than RustGIS draws them") && said(&report, "outline, wider"), "{:?}", report.notes);
    for (width, floored) in [("0", true), ("0.1", true), ("2", false)] {
        let (_, report) = style(&qml(
            &format!(r##"<DiagramCategory enabled="1" width="{width}"><attribute field="a" color="#ff0000"/></DiagramCategory>"##),
            "",
        ));
        assert_eq!(said(&report, "smaller than RustGIS draws them"), floored, "{width}: {:?}", report.notes);
    }
    // Between two values: the zero minimum radius is noted independently of the value range.
    let scaled = |lower: &str| {
        format!(
            r##"<qgis version="3.40.0"><LinearlyInterpolatedDiagramRenderer diagramType="Pie" lowerValue="{lower}" upperValue="400" lowerWidth="0" upperWidth="20" classificationField="a"><DiagramCategory enabled="1"><attribute field="a" color="#ff0000"/></DiagramCategory></LinearlyInterpolatedDiagramRenderer></qgis>"##
        )
    };
    let (_, report) = style(&scaled("100"));
    assert!(said(&report, "from a lower value other than 0"), "{:?}", report.notes);
    let (_, report) = style(&scaled("0"));
    assert!(said(&report, "smaller than RustGIS draws them"), "{:?}", report.notes);
    assert!(!said(&report, "from a lower value other than 0"), "{:?}", report.notes);
    // Several diagrams of a kind left out: only that is said.
    let two = r##"<DiagramCategory enabled="1"><attribute field="a" color="#ff0000"/></DiagramCategory><DiagramCategory enabled="1"><attribute field="b" color="#ff0000"/></DiagramCategory>"##;
    let (d, report) = style(&qml(two, "").replace(r#"diagramType="Pie""#, r#"diagramType="Histogram""#));
    assert!(d.is_none() && !said(&report, "only the first"), "{:?}", report.notes);
    let (d, report) = style(&qml(two, ""));
    assert!(d.is_some() && said(&report, "only the first"), "{:?}", report.notes);
    // Without a direction, counterclockwise as QGIS draws it (reversed); without an offset, from
    // 3 o'clock; an older file's angleOffset (sixteenths, counterclockwise) over rotationOffset.
    let pie = |attrs: &str| {
        let (d, report) = style(&qml(
            &format!(
                r##"<DiagramCategory enabled="1" {attrs}><attribute field="a" color="#ff0000"/><attribute field="b" color="#0000ff"/></DiagramCategory>"##
            ),
            "",
        ));
        let d = d.unwrap();
        (d.categories.iter().map(|c| c.field.clone()).collect::<Vec<_>>(), d.start_angle, report)
    };
    assert_eq!(pie("").0, ["b", "a"]);
    assert_eq!(pie(r#"direction="0""#).0, ["a", "b"]);
    assert_eq!(pie(r#"direction="1""#).0, ["b", "a"]);
    assert_eq!(pie("").1, 90.0);
    assert_eq!(pie(r#"rotationOffset="270" angleOffset="2880""#).1, 270.0);
    assert_eq!(pie(r#"angleOffset="1440""#).1, 0.0);
    assert_eq!(pie(r#"rotationOffset="-90""#).1, 0.0);
    assert_eq!(pie(r#"angleOffset="-1440""#).1, 180.0);
    assert!((0.0..360.0).contains(&pie(r#"rotationOffset="1e300""#).1));
    // A category QGIS labels other than its field is noted; one labelled by its field isn't.
    let (_, report) = style(&qml(
        r##"<DiagramCategory enabled="1"><attribute field="a" label="Apples" color="#ff0000"/><attribute field="b" label="b" color="#0000ff"/></DiagramCategory>"##,
        "",
    ));
    assert!(
        said(
            &report,
            r#"1 diagram category with a label of its own, which RustGIS's legend shows by its field (the first: a as "Apples")"#
        ),
        "{:?}",
        report.notes
    );
    let (_, report) = style(&qml(
        r##"<DiagramCategory enabled="1"><attribute field="a" label="Apples" color="#ff0000"/><attribute field="b" label="Bananas" color="#0000ff"/></DiagramCategory>"##,
        "",
    ));
    assert!(
        said(&report, "2 diagram categories with a label of their own, which RustGIS's legend shows by their fields"),
        "{:?}",
        report.notes
    );
    assert!(pie("").2.notes.is_empty());
}

/// A project's layer tree, as QGIS 4.2 writes it (measured): groups nested, a hidden one, a
/// collapsed one, one showing a layer at a time, one drawn as one (a group layer, with its
/// opacity and blending in a `<maplayer type="group">`), and an empty one.
const GROUPS: &str = r#"<qgis version="4.2.3-Firenze">
  <layer-tree-group>
    <layer-tree-group checked="Qt::Checked" expanded="1" groupLayer="" name="Outer">
      <layer-tree-group checked="Qt::Checked" expanded="1" groupLayer="" name="Inner">
        <layer-tree-layer checked="Qt::Checked" expanded="1" id="p1" name="pts1"/>
      </layer-tree-group>
      <layer-tree-layer checked="Qt::Checked" expanded="1" id="p2" name="pts2"/>
    </layer-tree-group>
    <layer-tree-group checked="Qt::Unchecked" expanded="1" groupLayer="" name="Hidden">
      <layer-tree-layer checked="Qt::Checked" expanded="1" id="p3" name="pts3"/>
    </layer-tree-group>
    <layer-tree-group checked="Qt::Checked" expanded="0" groupLayer="" name="Collapsed">
      <layer-tree-layer checked="Qt::Unchecked" expanded="1" id="p4" name="pts4"/>
    </layer-tree-group>
    <layer-tree-group checked="Qt::Checked" expanded="1" groupLayer="" mutually-exclusive="1" mutually-exclusive-child="0" name="Exclusive">
      <layer-tree-layer checked="Qt::Checked" expanded="1" id="e1" name="ex1"/>
      <layer-tree-layer checked="Qt::Unchecked" expanded="1" id="e2" name="ex2"/>
    </layer-tree-group>
    <layer-tree-group checked="Qt::Checked" expanded="1" groupLayer="AsGroup_1" name="AsGroup">
      <layer-tree-layer checked="Qt::Checked" expanded="1" id="g1" name="gl1"/>
    </layer-tree-group>
    <layer-tree-layer checked="Qt::Checked" expanded="1" id="top" name="top"/>
    <layer-tree-group checked="Qt::Checked" expanded="1" groupLayer="" name="Empty"/>
  </layer-tree-group>
  <projectlayers>
    <maplayer type="group"><id>AsGroup_1</id><datasource></datasource><layername>AsGroup</layername>
      <childLayers><child layerid="g1"/></childLayers><layerOpacity>0.5</layerOpacity><blendMode>6</blendMode></maplayer>
    {LAYERS}
  </projectlayers>
</qgis>"#;

fn groups_project() -> String {
    let layers: String = ["p1", "p2", "p3", "p4", "e1", "e2", "g1", "top"]
        .iter()
        .map(|id| format!(r#"<maplayer type="vector"><id>{id}</id><datasource>/d/{id}.shp</datasource><layername>{id}</layername><provider>ogr</provider></maplayer>"#))
        .collect();
    GROUPS.replace("{LAYERS}", &layers)
}

#[test]
fn layer_tree_groups_carry_over() {
    let mut report = Report::default();
    let p = read_project(&groups_project(), "", &mut report).unwrap();
    let groups: Vec<(&str, bool, bool, Option<usize>, Option<f32>)> =
        p.groups.iter().map(|g| (g.name.as_str(), g.checked, g.expanded, g.parent, g.transparency)).collect();
    assert_eq!(
        groups,
        [
            ("Outer", true, true, None, None),
            ("Inner", true, true, Some(0), None),
            ("Hidden", false, true, None, None),
            ("Collapsed", true, false, None, None),
            ("Exclusive", true, true, None, None),
            ("AsGroup", true, true, None, Some(50.0)),
            ("Empty", true, true, None, None),
        ]
    );
    // The group layer is its group's opacity, not a layer.
    let layers: Vec<(&str, Option<usize>, bool, bool)> =
        p.layers.iter().map(|l| (l.name.as_str(), l.group, l.checked, l.visible)).collect();
    assert_eq!(
        layers,
        [
            ("p1", Some(1), true, true),
            ("p2", Some(0), true, true),
            ("p3", Some(2), true, false),
            ("p4", Some(3), false, false),
            ("e1", Some(4), true, true),
            ("e2", Some(4), false, false),
            ("g1", Some(5), true, true),
            ("top", None, true, true),
        ],
        "each in its group, its own box apart from what the groups above add"
    );
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    for part in [
        "one layer at a time (1: Exclusive)",
        "opacity of groups drawn as one (1: AsGroup)",
        "blending mode of groups drawn as one (1: AsGroup)",
    ] {
        assert!(texts.iter().any(|t| t.contains(part)), "{part}: {texts:?}");
    }
    assert!(!texts.iter().any(|t| t.contains("group layers")), "{texts:?}");

    // A group layer's draw effect is noted; a layer order of its own, when it differs from the
    // tree's, is noted (the tree's is drawn).
    let effect = r#"<paintEffect><effect enabled="1" type="effectStack"><effect type="dropShadow"><Option type="Map"><Option name="enabled" type="QString" value="1"/></Option></effect><effect type="drawSource"/></effect></paintEffect>"#;
    let order = r#"<custom-order enabled="1"><item>top</item><item>p1</item></custom-order></layer-tree-group>
  <projectlayers>"#;
    let qgs = groups_project().replace("<blendMode>6</blendMode>", effect).replacen("</layer-tree-group>\n  <projectlayers>", order, 1);
    let mut report = Report::default();
    read_project(&qgs, "", &mut report).unwrap();
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    for part in ["draw effects of groups drawn as one (1: AsGroup)", "its layer order (set apart from the layer tree)"] {
        assert!(texts.iter().any(|t| t.contains(part)), "{part}: {texts:?}");
    }
    // The same order as the tree's: nothing to note.
    let same = groups_project().replacen(
        "</layer-tree-group>\n  <projectlayers>",
        &order.replace("<item>top</item><item>p1</item>", "<item>p1</item><item>top</item>"),
        1,
    );
    let mut report = Report::default();
    read_project(&same, "", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("layer order")), "{:?}", report.notes);

    // A tree of plain groups, all shown, carries over without a note.
    let mut report = Report::default();
    let plain = r#"<qgis><layer-tree-group><layer-tree-group checked="Qt::Checked" expanded="1" name="A"><layer-tree-layer checked="Qt::Checked" id="a"/></layer-tree-group></layer-tree-group>
      <projectlayers><maplayer type="vector"><id>a</id><datasource>/d/a.shp</datasource><layername>a</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#;
    let p = read_project(plain, "", &mut report).unwrap();
    assert_eq!((p.groups.len(), p.layers[0].group), (1, Some(0)));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

#[test]
fn groups_past_the_limits_put_their_layers_in_the_group_holding_them() {
    // Ten levels: the ninth and tenth aren't kept. The tenth is unchecked, so its layer comes in
    // unchecked in the eighth.
    let mut tree = String::new();
    for level in 1..=10 {
        let checked = if level == 10 { "Qt::Unchecked" } else { "Qt::Checked" };
        tree.push_str(&format!(r#"<layer-tree-group checked="{checked}" name="L{level}">"#));
    }
    tree.push_str(r#"<layer-tree-layer checked="Qt::Checked" id="a"/>"#);
    tree.push_str(&"</layer-tree-group>".repeat(10));
    let qgs = format!(
        r#"<qgis><layer-tree-group>{tree}</layer-tree-group><projectlayers><maplayer type="vector"><id>a</id><datasource>/d/a.shp</datasource><layername>a</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#
    );
    let mut report = Report::default();
    let p = read_project(&qgs, "", &mut report).unwrap();
    assert_eq!(p.groups.len(), crate::MAX_GROUP_DEPTH);
    assert_eq!((p.layers[0].group, p.layers[0].checked, p.layers[0].visible), (Some(crate::MAX_GROUP_DEPTH - 1), false, false));
    assert!(report.notes.iter().any(|n| n.text.contains("groups past RustGIS's 8 levels") && n.text.contains("(2)")), "{:?}", report.notes);

    // The ninth group drawn as one: its group layer isn't a layer, and its opacity is noted as
    // left out (its layer went in the eighth group).
    let drawn = qgs.replace(r#"name="L9">"#, r#"name="L9" groupLayer="gl9">"#).replace(
        "</projectlayers>",
        r#"<maplayer type="group"><id>gl9</id><layername>L9</layername><layerOpacity>0.5</layerOpacity></maplayer></projectlayers>"#,
    );
    let mut report = Report::default();
    let p = read_project(&drawn, "", &mut report).unwrap();
    assert_eq!(p.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["a"]);
    assert!(
        report.notes.iter().any(|n| n.text.contains("drawn as one past RustGIS's group limits give their layers (1: L9 (opacity))")),
        "{:?}",
        report.notes
    );
    // One that gives its layers nothing: no note.
    let mut report = Report::default();
    read_project(&drawn.replace("<layerOpacity>0.5</layerOpacity>", "<layerOpacity>1</layerOpacity>"), "", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("drawn as one")), "{:?}", report.notes);

    // A tree deeper than it is walked (64 levels): the layers further in are still read, in the
    // eighth group, with the boxes of the groups between; noted. The 70th group is unchecked.
    let mut tree = String::new();
    for level in 1..=70 {
        let checked = if level == 70 { "Qt::Unchecked" } else { "Qt::Checked" };
        tree.push_str(&format!(r#"<layer-tree-group checked="{checked}" name="L{level}">"#));
    }
    // An empty group beside it, below 64 levels, counted with the groups not kept.
    tree.push_str(r#"<layer-tree-layer checked="Qt::Checked" id="a"/><layer-tree-group checked="Qt::Checked" name="E"/>"#);
    tree.push_str(&"</layer-tree-group>".repeat(70));
    let qgs = format!(
        r#"<qgis><layer-tree-group>{tree}<layer-tree-layer checked="Qt::Checked" id="b"/></layer-tree-group><projectlayers><maplayer type="vector"><id>a</id><datasource>/d/a.shp</datasource><layername>a</layername><provider>ogr</provider></maplayer><maplayer type="vector"><id>b</id><datasource>/d/b.shp</datasource><layername>b</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#
    );
    let mut report = Report::default();
    let p = read_project(&qgs, "", &mut report).unwrap();
    let layers: Vec<(&str, Option<usize>, bool, bool)> =
        p.layers.iter().map(|l| (l.name.as_str(), l.group, l.checked, l.visible)).collect();
    assert_eq!(layers, [("a", Some(crate::MAX_GROUP_DEPTH - 1), false, false), ("b", None, true, true)], "a hidden by its 70th group");
    assert!(report.notes.iter().any(|n| n.text.contains("layers below 64 levels of groups (1)")), "{:?}", report.notes);
    // Levels 9 to 70 and the empty group: 63 groups not kept.
    assert!(report.notes.iter().any(|n| n.text.contains("2000 groups (63)")), "{:?}", report.notes);

    // Layer entries past those read (4000) are noted.
    let entries: String = (0..TREE_LAYERS + 2).map(|i| format!(r#"<layer-tree-layer checked="Qt::Checked" id="x{i}"/>"#)).collect();
    let mut report = Report::default();
    read_project(&format!("<qgis><layer-tree-group>{entries}</layer-tree-group></qgis>"), "", &mut report).unwrap();
    let cut = report.notes.iter().find(|n| n.text.contains("entries past the first 4000 (2)"));
    assert_eq!(cut.map(|n| n.kind), Some(NoteKind::Approximated), "their layers come in: {:?}", report.notes);

    // Past the most groups a map keeps: the rest aren't kept.
    let many = r#"<layer-tree-group checked="Qt::Checked" name="G"/>"#.repeat(crate::MAX_GROUPS + 3);
    let p = read_project(&format!("<qgis><layer-tree-group>{many}</layer-tree-group></qgis>"), "", &mut Report::default()).unwrap();
    assert_eq!(p.groups.len(), crate::MAX_GROUPS);
}

#[test]
fn blending_modes_read_by_the_numbers_qgis_saves() {
    // QGIS saves its own numbers (measured, QGIS 4.2): 6 is Multiply; Qt's 13 is not one of
    // RustGIS's modes in them (it is QGIS's "Source"), so it is drawn as Normal with a note.
    for (number, blend, noted) in [
        (0, Blend::Normal, false),
        (1, Blend::Lighten, false),
        (2, Blend::Screen, false),
        (4, Blend::Add, false),
        // Dodge, beside it, isn't one of them.
        (3, Blend::Normal, true),
        (5, Blend::Darken, false),
        (6, Blend::Multiply, false),
        (8, Blend::Overlay, false),
        (11, Blend::Difference, false),
        (9, Blend::SoftLight, false),
        (10, Blend::HardLight, false),
        (13, Blend::Normal, true),
    ] {
        let mut report = Report::default();
        let s = read_style(&format!("<qgis><blendMode>{number}</blendMode></qgis>"), "L", &mut report).unwrap();
        assert_eq!(s.blend, Some(blend), "{number}");
        assert_eq!(report.notes.iter().any(|n| n.text.contains("blending mode")), noted, "{number}");
        // The same numbers for its features' (#2521).
        let mut report = Report::default();
        let s = read_style(&format!("<qgis><featureBlendMode>{number}</featureBlendMode></qgis>"), "L", &mut report).unwrap();
        assert_eq!((s.blend, s.feature_blend), (None, Some(blend)), "{number}");
        assert_eq!(report.notes.iter().any(|n| n.text.contains("its features' blending mode")), noted, "{number}");
    }
}

/// The corpus's groups, as QGIS wrote them: the tree as groups, the group layer's opacity on its
/// group (Multiply noted), each layer in its group with its own box.
#[test]
fn the_corpus_groups_read_as_qgis_wrote_them() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("groups-nested-hidden-collapsed-drawn-as-one.qgs")).unwrap();
    let mut report = Report::default();
    let p = read_project(&text, "/p/qgs", &mut report).unwrap();
    let groups: Vec<(&str, bool, bool, Option<usize>, Option<f32>)> =
        p.groups.iter().map(|g| (g.name.as_str(), g.checked, g.expanded, g.parent, g.transparency)).collect();
    assert_eq!(
        groups,
        [
            ("Outer", true, true, None, None),
            ("Inner", true, true, Some(0), None),
            ("Hidden", false, true, None, None),
            ("Drawn as one", true, false, None, Some(40.0)),
            ("Empty", true, true, None, None),
        ]
    );
    let layers: Vec<(&str, Option<usize>, bool)> = p.layers.iter().map(|l| (l.name.as_str(), l.group, l.checked)).collect();
    assert_eq!(layers, [("points", Some(1), true), ("lines", Some(0), false), ("dem", Some(2), true), ("polygons", Some(3), true)]);
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(texts.iter().any(|t| t.contains("blending mode of groups drawn as one (1: Drawn as one)")), "{texts:?}");
    assert!(!texts.iter().any(|t| t.contains("group layers")), "{texts:?}");
}

/// A temporal element as QGIS 4.2 saves a vector layer's time settings (measured), `set`
/// taking the place of its defaults.
fn temporal(mode: &str, set: &[(&str, &str)]) -> String {
    let defaults = [
        ("accumulate", "0"),
        ("durationField", ""),
        ("durationUnit", "min"),
        ("endExpression", ""),
        ("endField", ""),
        ("fixedDuration", "0"),
        ("limitMode", "0"),
        ("startExpression", ""),
        ("startField", ""),
    ];
    let attrs: String =
        defaults.iter().map(|(k, v)| format!(r#" {k}="{}""#, set.iter().find(|(s, _)| s == k).map_or(*v, |(_, v)| *v))).collect();
    format!(r#"<temporal enabled="1" mode="{mode}"{attrs}><fixedRange><start></start><end></end></fixedRange></temporal>"#)
}

/// Bookmarks, relations, the map's rotation and time settings, in the shapes QGIS 4.2 saves
/// them (measured): each read, and what RustGIS has no place for noted.
#[test]
fn bookmarks_relations_and_time_read_as_qgis_saves_them() {
    let layer = |id: &str, t: &str| {
        format!(
            r#"<maplayer type="vector" geometry="Point"><id>{id}</id><datasource>./{id}.gpkg</datasource><layername>{id}</layername><provider>ogr</provider>{t}</maplayer>"#
        )
    };
    let layers = [
        layer("instant", &temporal("1", &[("startField", "when"), ("accumulate", "1")])),
        layer("span", &temporal("2", &[("startField", "t0"), ("endField", "t1")])),
        layer("lasting", &temporal("3", &[("startField", "t0"), ("durationField", "d")])),
        layer("by_field", &temporal("4", &[("startExpression", "&quot;t0&quot;"), ("endExpression", "&quot;t1&quot;")])),
        layer("by_expr", &temporal("4", &[("startExpression", "&quot;t&quot; + make_interval(days:=1)")])),
        layer("fixed", &temporal("0", &[])),
        layer("redraw", &temporal("5", &[])),
        layer("closed", &temporal("1", &[("startField", "when"), ("limitMode", "1")])),
        layer("lasting_events", &temporal("1", &[("startField", "when"), ("fixedDuration", "3"), ("durationUnit", "h")])),
        layer("piling", &temporal("1", &[("startField", "when"), ("fixedDuration", "3"), ("accumulate", "1")])),
        layer("unnamed", &temporal("1", &[])),
        r#"<maplayer type="raster"><id>dem</id><datasource>./dem.tif</datasource><layername>dem</layername><provider>gdal</provider><temporal enabled="1" mode="0"/></maplayer>"#.to_string(),
    ]
    .concat();
    // A ring of 10,001 points: not read in part.
    let long = vec!["1 2"; 10_001].join(", ");
    let wgs84 =
        "<spatialrefsys nativeFormat=\"Wkt\"><proj4>+proj=longlat +datum=WGS84 +no_defs</proj4><authid>EPSG:4326</authid></spatialrefsys>";
    let qgs = format!(
        r#"<qgis version="4.2.3-Belém do Pará">
      <projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs>
      <mapcanvas annotationsVisible="1" name="theMapCanvas"><units>meters</units><extent><xmin>0</xmin><ymin>0</ymin><xmax>10</xmax><ymax>10</ymax></extent><rotation>15</rotation></mapcanvas>
      <mapcanvas name="mapCanvas2"><rotation>x</rotation></mapcanvas>
      <projectlayers>{layers}</projectlayers>
      <relations>
        <relation id="own" name="Owners of parcel" referencedLayer="parcels_1" referencingLayer="owners_1" strength="Composition"><fieldRef referencedField="id" referencingField="pid"/></relation>
        <relation id="two" name="two keys" referencedLayer="parcels_1" referencingLayer="owners_1" strength="Association"><fieldRef referencedField="id" referencingField="pid"/><fieldRef referencedField="k2" referencingField="pk2"/></relation>
        <relation id="none" name="" referencedLayer="parcels_1" referencingLayer="owners_1" strength="Association"/>
        <relation id="nameless" name="" referencedLayer="parcels_1" referencingLayer="owners_1" strength="Association"><fieldRef referencedField="id" referencingField="pid"/></relation>
        <relation id="half" name="half pair" referencedLayer="parcels_1" referencingLayer="owners_1" strength="Association"><fieldRef referencedField="id" referencingField="pid"/><fieldRef referencedField="k2"/></relation>
      </relations>
      <polymorphicRelations><relation id="poly" name="poly" referencedLayerExpression="@layer_name" referencedLayerField="y" referencedLayerIds="a,b" referencingLayer="events" relationStrength="Association"><fieldRef referencedField="id" referencingField="y"/></relation></polymorphicRelations>
      <Bookmarks>
        <Bookmark extent="Polygon ((8.40000000000000036 47.29999999999999716, 8.59999999999999964 47.29999999999999716, 8.59999999999999964 47.45000000000000284, 8.40000000000000036 47.45000000000000284, 8.40000000000000036 47.29999999999999716))" group="Swiss" id="{{0ac0}}" name="Zurich" rotation="0">{wgs84}</Bookmark>
        <Bookmark extent="Polygon ((900000 5900000, 1000000 5900000, 1000000 6000000, 900000 6000000, 900000 5900000))" group="" id="{{0072}}" name="Web" rotation="30"/>
        <Bookmark extent="Point (1 2)" group="" id="x" name="Nowhere" rotation="0"/>
        <Bookmark extent="Polygon ((1 2, 3 2, 3 4, 1 4, 1 2))" group="" id="y" name="Askew" rotation="abc"/>
        <Bookmark extent="Polygon (({long}))" group="" id="z" name="Long" rotation="0"/>
        <Bookmark extent="Polygon ((1 2 9, 3 2 9, 3 4 9, 1 4 9, 1 2 9))" group="" id="h" name="High" rotation="0"/>
        <Bookmark extent="Polygon ((1 2, 3 2, 3 4, 1 4, 1 2))" group="" id="n" name=" " rotation="0"/>
        <Bookmark extent="Polygon ((1 2, 3 2, 3 4, 1 4, 1 2))" group="Lost" id="u" name="Blank" rotation="x"><spatialrefsys><authid></authid></spatialrefsys></Bookmark>
      </Bookmarks>
      <ProjectTimeSettings cumulativeTemporalRange="1" frameRate="5" timeStep="2" timeStepUnit="wk" totalMovieFrames="100">
        <TemporalRange><start>2020-01-01T00:00:00Z</start><end>2020-12-31T00:00:00Z</end></TemporalRange>
      </ProjectTimeSettings>
    </qgis>"#
    );
    let mut report = Report::default();
    let p = read_project(&qgs, "/p", &mut report).unwrap();
    // The main canvas's (another canvas's unreadable one isn't read).
    assert_eq!(p.rotation, 15.0);
    let marks: Vec<(&str, [f64; 4], Option<&str>, f64)> =
        p.bookmarks.iter().map(|b| (b.name.as_str(), b.extent, b.crs.as_deref(), b.rotation)).collect();
    assert_eq!(
        marks,
        [
            ("Zurich", [8.4, 47.3, 8.6, 47.45], Some("EPSG:4326"), 0.0),
            ("Web", [900000.0, 5900000.0, 1000000.0, 6000000.0], None, 30.0),
            ("Askew", [1.0, 2.0, 3.0, 4.0], None, 0.0),
            ("Bookmark", [1.0, 2.0, 3.0, 4.0], None, 0.0)
        ]
    );
    let rels: Vec<(&str, &str, &str, &str, &str)> = p
        .relations
        .iter()
        .map(|r| {
            (r.name.as_str(), r.referenced.as_str(), r.referenced_field.as_str(), r.referencing.as_str(), r.referencing_field.as_str())
        })
        .collect();
    assert_eq!(
        rels,
        [
            ("Owners of parcel", "parcels_1", "id", "owners_1", "pid"),
            ("two keys", "parcels_1", "id", "owners_1", "pid"),
            ("nameless", "parcels_1", "id", "owners_1", "pid"),
            ("half pair", "parcels_1", "id", "owners_1", "pid")
        ]
    );
    let time = |name: &str| p.layers.iter().find(|l| l.name == name).and_then(|l| l.style.time.as_deref());
    for (name, field) in [
        ("instant", Some("when")),
        ("span", Some("t0")),
        ("lasting", Some("t0")),
        ("by_field", Some("t0")),
        ("by_expr", None),
        ("fixed", None),
        ("redraw", None),
        ("closed", Some("when")),
        ("unnamed", None),
        ("dem", None),
    ] {
        assert_eq!(time(name), field, "{name}");
    }
    let said =
        |layer: &str, kind: NoteKind, part: &str| report.notes.iter().any(|n| n.layer == layer && n.kind == kind && n.text.contains(part));
    use NoteKind::{Approximated as A, Skipped as S};
    for (layer, kind, part) in [
        ("", S, "the groups of its bookmarks (1: Swiss)"),
        ("", S, "its bookmarks whose place doesn't read (3: Nowhere, Long, High)"),
        ("", S, "its relation half pair's pairs of fields that don't name both (1)"),
        ("", A, "its bookmarks with no name, named Bookmark (1)"),
        ("", S, "its bookmarks whose coordinate system doesn't read (1: Blank)"),
        ("", A, "its relations with no name, named by their id, else Relation (1: nameless)"),
        ("", A, "its bookmarks whose rotation doesn't read, facing north (1: Askew)"),
        ("lasting_events", A, "its features lasting 3 hours each: each shown at its date alone"),
        ("", S, "its relation Owners of parcel's composition"),
        ("", A, "its relation two keys on 2 pairs of fields: related by the first (pid = id) alone"),
        ("", S, "its relations that name no layers or fields (1: none)"),
        ("", S, "its polymorphic relations (1"),
        ("", S, "its time span and steps (2020-01-01 to 2020-12-31, steps of 2 weeks, cumulative): the time slider is left off"),
        ("instant", A, "its features accumulating over time"),
        ("span", A, "its features' end dates (the field t1): each shown at its start date alone"),
        ("lasting", A, "its features' durations (the field d)"),
        ("by_field", A, "its features' end dates (`\"t1\"`)"),
        ("by_expr", S, "its time, from the expression `\"t\" + make_interval(days:=1)`"),
        ("fixed", S, "its fixed time range"),
        ("redraw", S, "its redrawing as the map's time changes"),
        ("closed", A, "a feature at the very end of a time step"),
        ("unnamed", S, "its time settings, which name no field"),
        ("dem", S, "its time settings"),
    ] {
        assert!(said(layer, kind, part), "{layer}: {part}: {:#?}", report.notes);
    }
    // Accumulating, an event has no duration of its own.
    assert!(!said("piling", A, "lasting"), "{:#?}", report.notes);
    assert!(!report.notes.iter().any(|n| n.text.contains("the map's rotation")), "{:#?}", report.notes);
    // Each layer's time noted once.
    assert_eq!(report.notes.iter().filter(|n| n.layer == "by_expr").count(), 1, "{:#?}", report.notes);
}

/// A project whose bookmarks, relation and time settings carry over whole gives no note on them:
/// QGIS's default time settings (no span) included.
#[test]
fn bookmarks_relations_and_time_that_carry_over_whole_are_not_noted() {
    let qgs = format!(
        r#"<qgis version="4.2.3">
      <projectlayers><maplayer type="vector" geometry="Point"><id>a</id><datasource>./a.gpkg</datasource><layername>a</layername><provider>ogr</provider>{}</maplayer></projectlayers>
      <relations><relation id="r" name="r" referencedLayer="a" referencingLayer="b" strength="Association"><fieldRef referencedField="id" referencingField="aid"/></relation></relations>
      <Bookmarks><Bookmark extent="Polygon ((1 2, 3 2, 3 4, 1 4, 1 2))" group="" id="b" name="Here" rotation="0"/></Bookmarks>
      <ProjectTimeSettings cumulativeTemporalRange="0" frameRate="1" timeStep="1" timeStepUnit="h" totalMovieFrames="100"/>
    </qgis>"#,
        temporal("1", &[("startField", "day")])
    );
    let mut report = Report::default();
    let p = read_project(&qgs, "/p", &mut report).unwrap();
    assert_eq!((p.bookmarks.len(), p.relations.len(), p.rotation), (1, 1, 0.0));
    assert_eq!(p.layers.first().and_then(|l| l.style.time.as_deref()), Some("day"));
    assert!(report.notes.is_empty(), "{:#?}", report.notes);
}

/// The corpus's project structure, as QGIS wrote it: its bookmark, relation and a layer's time
/// by a date field.
#[test]
fn the_corpus_bookmarks_relations_and_time_read_as_qgis_wrote_them() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("structure-groups-themes-bookmarks-variables-relations-joins-time.qgs")).unwrap();
    let mut report = Report::default();
    let p = read_project(&text, "/p/qgs", &mut report).unwrap();
    let marks: Vec<(&str, [f64; 4], Option<&str>)> = p.bookmarks.iter().map(|b| (b.name.as_str(), b.extent, b.crs.as_deref())).collect();
    assert_eq!(marks, [("Old town", [2696400.0, 1261250.0, 2698200.0, 1262350.0], Some("EPSG:2056"))]);
    let rels: Vec<(&str, &str, &str)> =
        p.relations.iter().map(|r| (r.name.as_str(), r.referenced_field.as_str(), r.referencing_field.as_str())).collect();
    assert_eq!(rels, [("lines to points", "id", "id")]);
    let points = p.layers.iter().find(|l| l.name == "points").unwrap();
    assert_eq!(points.style.time.as_deref(), Some("day"));
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(!texts.iter().any(|t| t.contains("bookmark") || t.contains("relation") || t.contains("time settings")), "{texts:?}");
}

/// The corpus's bookmarks, relations and time settings as QGIS 4.2 wrote them: a bookmark turned
/// and in a group, one in degrees; relations on one pair of fields, on two, a composition and a
/// polymorphic one; a span of months, and each layer's time read or noted.
#[test]
fn the_corpus_bookmarks_relations_and_time_settings_read_as_qgis_wrote_them() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("bookmarks-relations-time.qgs")).unwrap();
    let mut report = Report::default();
    let p = read_project(&text, "/p/qgs", &mut report).unwrap();
    let marks: Vec<(&str, Option<&str>, f64)> = p.bookmarks.iter().map(|b| (b.name.as_str(), b.crs.as_deref(), b.rotation)).collect();
    assert_eq!(marks, [("Old town", Some("EPSG:2056"), 30.0), ("Region", Some("EPSG:4326"), 0.0)]);
    assert_eq!(p.bookmarks[0].extent, [2696400.0, 1261250.0, 2698200.0, 1262350.0]);
    let rels: Vec<&str> = p.relations.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(rels, ["lines to points", "lines to points by kind", "polygons of points"]);
    let time = |name: &str| p.layers.iter().find(|l| l.name == name).and_then(|l| l.style.time.as_deref());
    assert_eq!((time("points"), time("lines"), time("polygons")), (Some("day"), Some("day"), None));
    let said = |layer: &str, part: &str| report.notes.iter().any(|n| n.layer == layer && n.text.contains(part));
    for (layer, part) in [
        ("", "the groups of its bookmarks (1: Places)"),
        ("", "its relation lines to points by kind on 2 pairs of fields"),
        ("", "its relation polygons of points's composition"),
        ("", "its polymorphic relations (1"),
        ("", "its time span and steps (2024-01-01 to 2024-12-31, steps of 1 month, cumulative)"),
        ("points", "accumulating over time"),
        ("lines", "its features' durations (the field value)"),
        ("polygons", "its fixed time range"),
    ] {
        assert!(said(layer, part), "{layer}: {part}: {:#?}", report.notes);
    }
}

/// Each provider's project in the corpus reads into the source RustGIS opens it from, as QGIS 4.2.3
/// wrote it (the files needn't be there).
#[test]
fn the_corpus_sources_read_as_qgis_wrote_them() {
    use rustgis_data::GeometryType;
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let read = |name: &str| {
        let text = std::fs::read_to_string(root.join(format!("provider-{name}.qgs"))).unwrap();
        let mut report = Report::default();
        let p = read_project(&text, "/p/qgs", &mut report).unwrap();
        (p.layers.into_iter().map(|l| (l.source, l.definition_query)).collect::<Vec<_>>(), report)
    };
    let one = |name: &str| read(name).0.into_iter().next().unwrap().0;
    let file = |path: &str, layer: Option<&str>, subset: Option<&str>| Source::File {
        path: path.into(),
        layer: layer.map(Into::into),
        subset: subset.map(Into::into),
        ignored: Vec::new(),
    };
    assert_eq!(
        one("vectortile"),
        Source::Xyz {
            url: "https://example.invalid/tiles/{z}/{x}/{y}.pbf".into(),
            zmin: Some(0),
            zmax: Some(14),
            vector: true,
            style: None
        }
    );
    let Source::Xyz { style, .. } = one("vectortile-style") else { panic!() };
    assert_eq!(style.as_deref(), Some("https://example.invalid/style.json"));
    assert_eq!(
        one("mbtilesvectortiles"),
        Source::Archive { path: "/p/qgs/../data/tiles.mbtiles".into(), kind: "mbtiles", vector: true, zoom: (None, None) }
    );
    assert_eq!(
        one("pmtiles"),
        Source::Archive { path: "/p/qgs/../data/tiles.pmtiles".into(), kind: "pmtiles", vector: true, zoom: (None, None) }
    );
    assert_eq!(
        one("mbtiles-raster"),
        Source::Archive { path: "/p/qgs/../data/raster.mbtiles".into(), kind: "mbtiles", vector: false, zoom: (None, None) }
    );
    assert_eq!(one("gpx"), file("/p/qgs/../data/waypoints.gpx", Some("waypoints"), None));
    assert_eq!(one("gpx-track"), file("/p/qgs/../data/waypoints.gpx", Some("tracks"), None));
    let Source::Memory { geometry, fields, crs, .. } = one("memory") else { panic!() };
    assert_eq!(crs.as_deref(), Some("EPSG:2056"));
    assert_eq!((geometry, fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>()), (GeometryType::Point, vec!["name", "n"]));
    let Source::SqlServer { table, connection, .. } = one("mssql") else { panic!() };
    assert_eq!((table.as_str(), connection.as_str()), ("dbo.towns", "dbname=gis host=db.invalid user=me"));
    // Virtual layers on one layer read as it with their filter; another is left for a note.
    let gpkg = "/p/qgs/../data/sample.gpkg";
    let (layers, _) = read("virtual");
    let filtered = (file(gpkg, Some("points"), Some("value > 20")), Some(r#""value" > 20"#.to_string()));
    assert_eq!(layers, std::slice::from_ref(&filtered));
    let (layers, _) = read("virtual-ref");
    let sources: Vec<_> = layers.iter().map(|(s, q)| (s.clone(), q.clone())).collect();
    // (The virtual layer on top, as QGIS added it last.)
    assert_eq!(sources, [filtered, (file(gpkg, Some("points"), None), None)]);
    let Source::Virtual { query, from: None, filter: None } = one("virtual-grouped") else { panic!() };
    assert_eq!(query, "SELECT kind, count(*) AS n FROM pts GROUP BY kind");
    // Web services: each as the service and the layer RustGIS's service commands name (#882 10b).
    let none = super::WebOptions::default();
    let wfs = |layer: &str, ogc_api: bool, url: &str, filter: Option<Result<String, String>>| Source::Wfs {
        url: url.into(),
        layer: layer.into(),
        ogc_api,
        filter,
        options: none.clone(),
    };
    assert_eq!(one("wfs"), wfs("ms:roads", false, "https://example.invalid/wfs", None));
    assert_eq!(one("wfs-filtered"), wfs("ms:roads", false, "https://example.invalid/wfs", Some(Ok("kind = 'a'".into()))));
    assert_eq!(one("oapif"), wfs("roads", true, "https://example.invalid/ogcapi", None));
    let arcgis = |service: &str, layer: &str, features: bool| Source::ArcGis {
        url: format!("https://example.invalid/arcgis/rest/services/{service}"),
        layer: layer.into(),
        features,
        style: false,
        options: none.clone(),
    };
    assert_eq!(one("arcgisfeatureserver"), arcgis("Roads/FeatureServer", "0", true));
    assert_eq!(one("arcgismapserver"), arcgis("Topo/MapServer", "map:0", false));
    assert_eq!(one("arcgisimageserver"), arcgis("Elev/ImageServer", "image", false));
    assert_eq!(one("arcgisvectortileservice"), arcgis("Base/VectorTileServer", "style", false));
    assert_eq!(one("wcs"), Source::Wcs { url: "https://example.invalid/wcs".into(), coverage: "dem".into(), options: none.clone() });
    let Source::Wms { layer, wmts: true, .. } = one("wmts") else { panic!() };
    assert_eq!(layer, "roads");
    let Source::Wms { wmts: false, options, .. } = one("wms") else { panic!() };
    assert_eq!(options, none);
}

/// A virtual layer on another layer of the project reads as that layer's file, with both
/// filters; one on a layer that isn't there, or isn't a file, is left as it is.
#[test]
fn a_virtual_layer_on_another_layer_takes_its_filter_too() {
    let layer = |id: &str, provider: &str, source: &str| {
        format!(
            r#"<maplayer type="vector"><id>{id}</id><datasource>{source}</datasource><layername>{id}</layername><provider>{provider}</provider></maplayer>"#
        )
    };
    let qgs = format!(
        "<qgis><projectlayers>{}{}{}{}</projectlayers></qgis>",
        layer("v", "virtual", "?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20value%20%3E%202"),
        layer("base", "ogr", "./a.gpkg|layername=a|subset=kind = 'x'"),
        layer("lost", "virtual", "?layer_ref=nosuch:b&amp;query=SELECT%20*%20FROM%20b"),
        layer("web", "virtual", "?layer_ref=tiles:t&amp;query=SELECT%20*%20FROM%20t"),
    );
    let mut report = Report::default();
    let p = read_project(&qgs, "/d", &mut report).unwrap();
    let v = p.layers.iter().find(|l| l.id == "v").unwrap();
    assert_eq!(
        v.source,
        Source::File {
            path: "/d/a.gpkg".into(),
            layer: Some("a".into()),
            subset: Some("(kind = 'x') AND (value > 2)".into()),
            ignored: Vec::new()
        }
    );
    assert_eq!(v.definition_query.as_deref(), Some(r#"( "kind" = 'x' ) AND ( "value" > 2 )"#));
    // A virtual layer on a virtual layer further down is read too.
    let qgs = format!(
        "<qgis><projectlayers>{}{}{}</projectlayers></qgis>",
        layer("top", "virtual", "?layer_ref=v:x&amp;query=SELECT%20*%20FROM%20x%20WHERE%20n%20%3C%209"),
        layer("v", "virtual", "?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20value%20%3E%202"),
        layer("base", "ogr", "./a.gpkg|layername=a"),
    );
    let mut report = Report::default();
    let p2 = read_project(&qgs, "/d", &mut report).unwrap();
    let Source::File { subset, .. } = &p2.layers.iter().find(|l| l.id == "top").unwrap().source else { panic!() };
    assert_eq!(subset.as_deref(), Some("(value > 2) AND (n < 9)"));
    // A filter past any RustGIS reads isn't kept, noted.
    let long = format!("value > {}", "9".repeat(rustgis_data::query::MAX_LEN));
    let qgs = format!(
        "<qgis><projectlayers>{}{}</projectlayers></qgis>",
        layer(
            "v",
            "virtual",
            &format!("?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20{}", long.replace(' ', "%20").replace('>', "%3E"))
        ),
        layer("base", "ogr", "./a.gpkg|layername=a"),
    );
    let mut report = Report::default();
    let p3 = read_project(&qgs, "/d", &mut report).unwrap();
    let v3 = p3.layers.iter().find(|l| l.id == "v").unwrap();
    assert!(matches!(&v3.source, Source::File { subset: None, .. }) && v3.definition_query.is_none(), "{:?}", v3.source);
    assert!(report.notes.iter().any(|n| n.layer == "v" && n.text.contains("too long to read")), "{:?}", report.notes);
    // The bound counts characters: a filter of fewer characters than that, though more bytes, still
    // has its table name taken off.
    let wide = "中".repeat(rustgis_data::query::MAX_LEN / 2);
    let qgs = format!(
        "<qgis><projectlayers>{}{}</projectlayers></qgis>",
        layer("v", "virtual", &format!("?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20b.kind%20=%20'{wide}'")),
        layer("base", "ogr", "./a.gpkg|layername=a"),
    );
    let mut report = Report::default();
    let p5 = read_project(&qgs, "/d", &mut report).unwrap();
    let Source::File { subset, .. } = &p5.layers.iter().find(|l| l.id == "v").unwrap().source else { panic!() };
    assert_eq!(subset.as_deref(), Some(format!("kind = '{wide}'").as_str()));
    // A base layer's filter past any RustGIS reads is left behind, not copied: the virtual
    // layer's own filter is kept, and each layer that selects from it says so.
    let base_long = format!("./a.gpkg|layername=a|subset=value &gt; {}", "9".repeat(rustgis_data::query::MAX_LEN));
    let qgs = format!(
        "<qgis><projectlayers>{}{}{}</projectlayers></qgis>",
        layer("v1", "virtual", "?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20value%20%3E%202"),
        layer("v2", "virtual", "?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20value%20%3E%202"),
        layer("base", "ogr", &base_long),
    );
    let mut report = Report::default();
    let p4 = read_project(&qgs, "/d", &mut report).unwrap();
    for id in ["v1", "v2"] {
        let v = p4.layers.iter().find(|l| l.id == id).unwrap();
        assert_eq!(v.definition_query.as_deref(), Some(r#""value" > 2"#), "{id}");
        assert!(
            report.notes.iter().any(|n| n.layer == id && n.text.contains("the filter of the layer its virtual layer selects from")),
            "{id}"
        );
    }
    for id in ["lost", "web"] {
        let l = p.layers.iter().find(|l| l.id == id).unwrap();
        assert!(matches!(l.source, Source::Virtual { .. }), "{id}: {:?}", l.source);
    }
}

/// The map's rotation that doesn't read faces north, noted.
#[test]
fn a_map_rotation_that_does_not_read_is_noted() {
    let qgs = r#"<qgis version="4.2.3"><mapcanvas name="theMapCanvas"><rotation>sideways</rotation></mapcanvas></qgis>"#;
    let mut report = Report::default();
    let p = read_project(qgs, "/p", &mut report).unwrap();
    assert_eq!(p.rotation, 0.0);
    assert!(
        report.notes.iter().any(|n| n.text == "the map's rotation `sideways`, which doesn't read: facing north"),
        "{:#?}",
        report.notes
    );
}

/// A project nested past the limit, or whose namespaces would take too long to resolve, is refused
/// before it is parsed, never a crash or a hang.
#[test]
fn a_hostile_project_is_refused_before_parsing() {
    let deep = format!("<!DOCTYPE qgis><qgis>{}{}</qgis>", "<a>".repeat(10_000), "</a>".repeat(10_000));
    let refused = parse(&deep, "a QGIS project").unwrap_err();
    assert!(refused.contains("deep"), "{refused}");
    let declarations: String = (0..20_000).map(|k| format!(r#" xmlns:n{k}="urn:{k}""#)).collect();
    let flood = format!("<qgis{declarations}/>");
    let refused = parse(&flood, "a QGIS project").unwrap_err();
    assert!(refused.contains("namespace declarations"), "{refused}");
}

fn letter_case_notes(report: &Report, layer: &str) -> usize {
    report.notes.iter().filter(|n| n.layer == layer && n.kind == NoteKind::Approximated && n.text.contains("letter case")).count()
}

/// A filter that matches text ignoring case where QGIS (or the filter's own database) tells case
/// apart is noted, once, under the rules of its dialect; one that doesn't differ is not.
#[test]
fn text_matched_ignoring_case_is_noted_where_qgis_tells_case_apart() {
    for (file, subset, noted) in [
        ("./a.gpkg", r#"&quot;kind&quot; = 'x'"#, true),
        ("./a.gpkg", r#"&quot;kind&quot; IN ('a', 'B')"#, true),
        ("./a.gpkg", r#"&quot;name&quot; &gt; 'M'"#, true),
        ("./a.gpkg", r#"&quot;kind&quot; LIKE 'x%'"#, false),
        ("./a.gpkg", r#"&quot;kind&quot; LIKE 'é%'"#, false),
        ("./a.gpkg", r#"lower(&quot;kind&quot;) = 'x'"#, false),
        ("./a.gpkg", r#"upper(&quot;kind&quot;) LIKE '%PARK%'"#, false),
        ("./a.gpkg", r#"format_date(&quot;d&quot;, 'yyyy') IS NULL"#, false),
        ("./a.shp", r#"&quot;kind&quot; = 'x'"#, false),
        ("./a.shp", r#"&quot;kind&quot; LIKE 'x%'"#, true),
        ("./a.shp", r#"&quot;kind&quot; ILIKE 'x%'"#, false),
        ("./a.shp", r#"&quot;kind&quot; &gt; 'M'"#, false),
        ("./a.shp", r#"&quot;kind&quot; &gt; 'É'"#, true),
        ("./a.gpkg", r#"&quot;kind&quot; = '12' AND &quot;pop&quot; &gt; 5"#, false),
        ("./a.gpkg", r#"&quot;kind&quot; = 'é'"#, true),
        ("./a.shp", r#"&quot;kind&quot; = 'é'"#, true),
    ] {
        let project = format!(
            r#"<qgis><projectlayers><maplayer type="vector"><id>a</id><datasource>{file}|layername=a|subset={subset}</datasource><layername>A</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#
        );
        let mut report = Report::default();
        read_project(&project, "/maps", &mut report).unwrap();
        assert_eq!(letter_case_notes(&report, "A"), usize::from(noted), "{file} {subset}: {:?}", report.notes);
    }
    for (file, subset, noted) in [
        ("./a.gpkg", "&quot;pop&quot; NOT IN (1, NULL)", true),
        ("./a.gpkg", "&quot;pop&quot; NOT IN (1, 2)", false),
        ("./a.shp", "&quot;pop&quot; NOT IN (1, NULL)", true),
    ] {
        let project = format!(
            r#"<qgis><projectlayers><maplayer type="vector"><id>a</id><datasource>{file}|layername=a|subset={subset}</datasource><layername>A</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#
        );
        let mut report = Report::default();
        read_project(&project, "/maps", &mut report).unwrap();
        let n = report.notes.iter().filter(|n| n.layer == "A" && n.text.contains("NOT IN list holds NULL")).count();
        assert_eq!(n, usize::from(noted), "{subset}: {:?}", report.notes);
    }
}

fn rules_layer(renderer_rules: &str, label_rules: &str) -> String {
    format!(
        r#"<qgis><projectlayers><maplayer type="vector"><id>a</id><datasource>./a.gpkg|layername=a</datasource><layername>A</layername><provider>ogr</provider>
        <renderer-v2 type="RuleRenderer"><rules key="r">{renderer_rules}</rules>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol><symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2>
        <labeling type="rule-based"><rules key="l">{label_rules}</rules></labeling></maplayer></projectlayers></qgis>"#
    )
}

#[test]
fn rules_matching_text_ignoring_case_are_noted_and_unique_values_are_not() {
    let label = r#"<rule key="1" filter="&quot;kind&quot; = 'x'"><settings><text-style fieldName="name"/></settings></rule>"#;
    let mut report = Report::default();
    let rules =
        r#"<rule key="1" filter="&quot;kind&quot; LIKE 'x%'" symbol="0"/><rule key="2" filter="&quot;kind&quot; ILIKE 'y%'" symbol="1"/>"#;
    read_project(&rules_layer(rules, label), "/m", &mut report).unwrap();
    let said =
        |part: &str| report.notes.iter().filter(|n| n.layer == "A" && n.text.contains(part) && n.text.contains("letter case")).count();
    assert_eq!((said("its rules,"), said("its label rules,")), (1, 1), "{:?}", report.notes);
    let mut report = Report::default();
    let rules = r#"<rule key="1" filter="&quot;kind&quot; = 'x'" symbol="0"/><rule key="2" filter="&quot;kind&quot; = 'y'" symbol="1"/>"#;
    read_project(&rules_layer(rules, ""), "/m", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("its rules,")), "{:?}", report.notes);
    // Only rules the import keeps are noted: one whose symbol can't be read isn't kept.
    let mut report = Report::default();
    let rules = r#"<rule key="1" filter="&quot;value&quot; &gt; 1" symbol="0"/><rule key="2" filter="&quot;value&quot; &gt; 2" symbol="1"/><rule key="3" filter="&quot;kind&quot; LIKE 'x%'" symbol="9"/>"#;
    read_project(&rules_layer(rules, ""), "/m", &mut report).unwrap();
    assert_eq!(letter_case_notes(&report, "A"), 0, "{:?}", report.notes);
    // But an else rule takes what its siblings don't draw, so their filters count with it.
    let mut report = Report::default();
    let rules = r#"<rule key="1" filter="&quot;value&quot; &gt; 1" symbol="0"/><rule key="3" filter="&quot;kind&quot; LIKE 'x%'" symbol="9"/><rule key="4" filter="ELSE" symbol="1" scalemaxdenom="50000"/>"#;
    read_project(&rules_layer(rules, ""), "/m", &mut report).unwrap();
    assert_eq!(letter_case_notes(&report, "A"), 1, "{:?}", report.notes);
    // Label rules likewise: one without settings isn't imported.
    let mut report = Report::default();
    let bare = r#"<rule key="1" filter="&quot;kind&quot; = 'x'"/>"#;
    read_project(&rules_layer("", bare), "/m", &mut report).unwrap();
    assert_eq!(letter_case_notes(&report, "A"), 0, "{:?}", report.notes);
    // Nor one past the 64 classes read.
    let mut report = Report::default();
    let many: String = (0..64)
        .map(|k| format!(r#"<rule key="n{k}" filter="&quot;n&quot; = 1"><settings><text-style fieldName="name"/></settings></rule>"#))
        .collect::<String>()
        + label;
    read_project(&rules_layer("", &many), "/m", &mut report).unwrap();
    assert_eq!(letter_case_notes(&report, "A"), 0, "{:?}", report.notes);
    // A label else rule takes what its sibling labels, and that sibling's filter counts with it
    // even where the sibling makes no class (no text style).
    let mut report = Report::default();
    let siblings = r#"<rule key="1" filter="&quot;kind&quot; LIKE 'x%'"><settings/></rule><rule key="2" filter="ELSE"><settings><text-style fieldName="name"/></settings></rule>"#;
    read_project(&rules_layer("", siblings), "/m", &mut report).unwrap();
    assert_eq!(letter_case_notes(&report, "A"), 1, "{:?}", report.notes);
}

#[test]
fn a_virtual_layer_filter_matching_text_ignoring_case_is_noted() {
    let layer = |id: &str, provider: &str, source: &str| {
        format!(
            r#"<maplayer type="vector"><id>{id}</id><datasource>{source}</datasource><layername>{id}</layername><provider>{provider}</provider></maplayer>"#
        )
    };
    for (base, query, noted) in [
        ("./a.shp|layername=a", "SELECT%20*%20FROM%20b%20WHERE%20kind%20%3D%20'x'", true),
        ("./a.shp|layername=a|subset=kind = 'x'", "SELECT%20*%20FROM%20b", false),
    ] {
        let qgs = format!(
            "<qgis><projectlayers>{}{}</projectlayers></qgis>",
            layer("v", "virtual", &format!("?layer_ref=base:b&amp;query={query}")),
            layer("base", "ogr", base),
        );
        let mut report = Report::default();
        read_project(&qgs, "/d", &mut report).unwrap();
        assert_eq!(letter_case_notes(&report, "v"), usize::from(noted), "{base}: {:?}", report.notes);
    }
    // A virtual layer on a virtual layer reads the parts of the one below under their dialects.
    for (base, v1, noted) in [
        ("./a.shp|layername=a", "SELECT%20*%20FROM%20b%20WHERE%20kind%20%3D%20'x'", true),
        ("./a.gpkg|layername=a|subset=kind LIKE 'x%'", "SELECT%20*%20FROM%20b", false),
        ("./a.shp|layername=a|subset=kind = 'x'", "SELECT%20*%20FROM%20b", false),
    ] {
        let qgs = format!(
            "<qgis><projectlayers>{}{}{}</projectlayers></qgis>",
            layer("v2", "virtual", "?layer_ref=v1:b&amp;query=SELECT%20*%20FROM%20b"),
            layer("v1", "virtual", &format!("?layer_ref=base:b&amp;query={v1}")),
            layer("base", "ogr", base),
        );
        let mut report = Report::default();
        read_project(&qgs, "/d", &mut report).unwrap();
        assert_eq!(letter_case_notes(&report, "v2"), usize::from(noted), "{base}: {:?}", report.notes);
    }
}

/// A virtual layer's filter dropped for being too long to read together with its base's isn't
/// noted for.
#[test]
fn a_dropped_virtual_filter_is_not_noted_for_letter_case() {
    let max = rustgis_data::query::MAX_LEN;
    let base = format!("value &gt; {}", "9".repeat(max - 60));
    let qgs = format!(
        r#"<qgis><projectlayers><maplayer type="vector"><id>v</id><datasource>?layer_ref=base:b&amp;query=SELECT%20*%20FROM%20b%20WHERE%20kind%20%3D%20'{}x'</datasource><layername>v</layername><provider>virtual</provider></maplayer>
        <maplayer type="vector"><id>base</id><datasource>./a.shp|subset={base}</datasource><layername>base</layername><provider>ogr</provider></maplayer></projectlayers></qgis>"#,
        "y".repeat(100)
    );
    let mut report = Report::default();
    read_project(&qgs, "/d", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.layer == "v" && n.text.contains("too long to read together")), "{:?}", report.notes);
    assert_eq!(letter_case_notes(&report, "v"), 0, "{:?}", report.notes);
}

#[test]
fn picture_annotations_reject_unsafe_paths() {
    let cases = [
        (r"\\server\share\a.png", "/d", "network share"),
        ("//server/share/a.png", "/d", "network share"),
        (r"/\server\share\a.png", "/d", "network share"),
        (r"\/server/share/a.png", "/d", "network share"),
        ("C:relative.png", "/d", "drive's working folder"),
        ("https://example.com/a.png", "/d", "web address"),
        ("file:///etc/passwd.png", "/d", "given as a file: address"),
        ("FILE:///etc/passwd.png", "/d", "given as a file: address"),
        ("attachment:a.png", "/d", ".qgz project"),
        ("relative.png", "", "folder the import wasn't given"),
    ];
    for (path, dir, expected_note) in cases {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
            <maplayer type="annotation"><id>a</id><layername>Pics</layername><items>
              <item type="picture" path="{path}" xMin="0" yMin="0" xMax="1" yMax="1"/>
            </items></maplayer></projectlayers></qgis>"#
        );
        let mut report = Report::default();
        let p = read_project(&qgs, dir, &mut report).unwrap();
        assert!(p.layers[0].annotations.is_empty(), "{path} (dir={dir:?}) produced {:?}", p.layers[0].annotations);
        assert!(
            report.notes.iter().any(|n| n.layer == "Pics" && n.kind == NoteKind::Skipped && n.text.contains(expected_note)),
            "{path}: {:?}",
            report.notes
        );
    }

    // A refused picture still keeps its background box and frame graphics, omitting only the picture.
    let qgs = r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>Framed</layername><items>
        <item type="picture" path="\\server\share\a.png" backgroundEnabled="1" frameEnabled="1" xMin="0" yMin="0" xMax="1" yMax="1">
          <symbol type="fill" name="backgroundSymbol"><layer class="SimpleFill"><prop k="color" v="255,255,255,255"/></layer></symbol>
          <symbol type="fill" name="frameSymbol"><layer class="SimpleFill"><prop k="outline_color" v="0,0,0,255"/></layer></symbol>
        </item>
      </items></maplayer></projectlayers></qgis>"#;
    let mut report = Report::default();
    let p = read_project(qgs, "/d", &mut report).unwrap();
    let anns = &p.layers[0].annotations;
    assert_eq!(anns.len(), 2, "background and frame must be kept: {anns:?}");
    assert!(anns.iter().all(|a| a.graphic.kind == "rectangle" && a.picture.is_none()), "{anns:?}");
    assert!(
        report.notes.iter().any(|n| n.layer == "Framed" && n.kind == NoteKind::Skipped && n.text.contains("network share")),
        "{:?}",
        report.notes
    );

    // An absolute UNC picture path inside the user-opened UNC project folder is accepted, while
    // another share, sibling folder, or `..` traversal escaping `dir` stays refused.
    let unc_dir = r"\\nas\gis\proj";
    for allowed in [r"\\nas\gis\proj\pic.png", r"\\nas\gis\proj\sub\pic.png", r"\\nas\gis\proj\sub\..\pic.png", "//nas/gis/proj/pic.png"] {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
            <maplayer type="annotation"><id>a</id><layername>UncOk</layername><items>
              <item type="picture" path="{allowed}" xMin="0" yMin="0" xMax="1" yMax="1"/>
            </items></maplayer></projectlayers></qgis>"#
        );
        let mut report = Report::default();
        let p = read_project(&qgs, unc_dir, &mut report).unwrap();
        assert_eq!(p.layers[0].annotations.len(), 1, "{allowed}: {:?}", report.notes);
        assert_eq!(p.layers[0].annotations[0].picture.as_deref(), Some(allowed));
        assert!(!report.notes.iter().any(|n| n.text.contains("network share")), "{allowed}: {:?}", report.notes);
    }
    for denied in [
        r"\\other\share\pic.png",
        r"\\nas\other\pic.png",
        r"\\nas\gis\proj2\pic.png",
        r"\\nas\gis\proj\..\other\pic.png",
        r"\\nas\gis\proj\sub\..\..\other\pic.png",
        r"\\nas\gis\proj//other/pic.png",
        r"\\nas\gis\proj/\other/pic.png",
    ] {
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
            <maplayer type="annotation"><id>a</id><layername>UncNo</layername><items>
              <item type="picture" path="{denied}" xMin="0" yMin="0" xMax="1" yMax="1"/>
            </items></maplayer></projectlayers></qgis>"#
        );
        let mut report = Report::default();
        let p = read_project(&qgs, unc_dir, &mut report).unwrap();
        assert!(p.layers[0].annotations.is_empty(), "{denied} produced {:?}", p.layers[0].annotations);
        assert!(
            report.notes.iter().any(|n| n.layer == "UncNo" && n.kind == NoteKind::Skipped && n.text.contains("network share")),
            "{denied}: {:?}",
            report.notes
        );
    }

    // A relative picture path whose first segment happens to match a relative project folder is
    // still resolved relative to `dir` rather than treated as already resolved.
    assert_eq!(local_image_source("maps/logo.png", "maps"), Ok(ImageSource::File("maps/maps/logo.png".into())));
    assert_eq!(check_resolved_image_source("data/../pic.png", "data"), Ok(ImageSource::File("data/../pic.png".into())));

    // A relative picture path inside a UNC project folder stays allowed when it remains under
    // `dir`, but is refused when `..` climbs outside the opened share folder.
    assert_eq!(local_image_source("sub/../pic.png", unc_dir), Ok(ImageSource::File(format!("{unc_dir}/sub/../pic.png"))));
    for escaping in ["../other/pic.png", "sub/../../other/pic.png", "../../../other/share/pic.png"] {
        assert!(
            local_image_source(escaping, unc_dir).is_err_and(|e| e.contains("network share")),
            "{escaping} under {unc_dir} should be refused"
        );
    }
    // A relative picture climbing out of a project folder on a share says it leaves that folder,
    // read from the project and checked again once resolved.
    let qgs = r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
      <maplayer type="annotation"><id>a</id><layername>Up</layername><items>
        <item type="picture" path="../img/x.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
      </items></maplayer></projectlayers></qgis>"#;
    let mut report = Report::default();
    let p = read_project(qgs, unc_dir, &mut report).unwrap();
    assert!(p.layers[0].annotations.is_empty(), "{:?}", p.layers[0].annotations);
    assert!(report.notes.iter().any(|n| n.layer == "Up" && n.text.contains("leaves the project's folder")), "{:?}", report.notes);
    assert!(check_resolved_image_source(r"\\nas\gis\proj/../img/x.png", unc_dir).is_err_and(|e| e.contains("leaves the project's folder")));
    // The share's server and share names (and folders) match in either case, as on Windows.
    assert_eq!(local_image_source(r"\\NAS\Gis\proj\pic.png", unc_dir), Ok(ImageSource::File(r"\\NAS\Gis\proj\pic.png".into())));
    // Local sibling assets remain allowed when the project folder is local.
    assert_eq!(local_image_source("../other/pic.png", "/d/proj"), Ok(ImageSource::File("/d/proj/../other/pic.png".into())));
}

/// Layers past the most an import reads are a data loss only when one of them holds data: a
/// group or annotation layer holds none.
#[test]
fn layers_past_the_limit_are_coded_only_when_one_holds_data() {
    let past = |tail: &str| {
        let group = r#"<maplayer type="group"><id>g</id><layername>g</layername></maplayer>"#.repeat(super::MAX_LAYERS);
        let text = format!("<qgis><projectlayers>{group}{tail}</projectlayers></qgis>");
        let mut report = Report::default();
        read_project(&text, "/maps", &mut report).unwrap();
        report.notes.iter().find(|n| n.text.contains("layers past the first")).map(|n| n.loss)
    };
    let group = r#"<maplayer type="group"><id>h</id><layername>h</layername></maplayer>"#;
    let vector =
        r#"<maplayer type="vector"><id>v</id><layername>v</layername><provider>ogr</provider><datasource>v.shp</datasource></maplayer>"#;
    assert_eq!(past(group), Some(None), "only a group past the limit: plain");
    let memory =
        r#"<maplayer type="vector"><id>m</id><layername>m</layername><provider>memory</provider><datasource>Point</datasource></maplayer>"#;
    assert_eq!(past(memory), Some(None), "a memory layer opens empty: plain");
    assert_eq!(past(vector), Some(Some(rustgis_data::loss::LossCode::DroppedFeature)));
}

/// Without a redactor (no engine session in this process), an expression that would be cut isn't
/// quoted at all, while a short one is quoted whole, as its note is redacted when published.
#[test]
fn a_quoted_expression_fails_closed_without_a_redactor() {
    assert_eq!(super::quoted_expression("  \"a\" = 1 "), "\"a\" = 1");
    assert_eq!(super::quoted_expression(&"x".repeat(81)), "…");
}

/// A polygon layer with the corpus's fields (`kind`, `value`), held in `crs`.
fn polygons_in(crs: rustgis_data::raster::Crs) -> crate::Layer {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    let fields = vec![Field::new("kind", FieldType::Text), Field::new("value", FieldType::Integer)];
    let mut ds = Dataset::new("polygons", GeometryType::Polygon, fields);
    ds.held_in = crs;
    crate::Layer::new(1, ds)
}

/// QGIS's 2.5D renderer is RustGIS's extrusion: the roofs' colour as the fill, its height
/// variable as a number, a field or a field times a number (metres from the layer's units), wall
/// shading as lighting and its shadow as a cast shadow; what differs is noted, and what can't be
/// raised lies flat, noted.
#[test]
fn a_two_and_a_half_d_renderer_is_an_extrusion() {
    use rustgis_data::raster::Crs;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let read = |file: &str| {
        let mut report = Report::default();
        let s = read_style(&std::fs::read_to_string(dir.join(file)).unwrap(), "polygons", &mut report).unwrap();
        (s, report)
    };
    let texts = |r: &Report| r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();

    // A number, QGIS's default angle, shading and shadow on, its default colours.
    let (s, report) = read("renderer-25dRenderer-height-number.qml");
    let x = s.extrusion.clone().flatten().unwrap();
    assert_eq!((x.field.as_deref(), x.height, x.factor, x.lighting, x.shadows), (None, 25.0, 1.0, true, true));
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(sym.fill, Rgba::rgb(177, 169, 124), "the roofs' colour");
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("not at QGIS's 70° from east")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("walls' colour (#777777)")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("2.5D shadow")), "{t:?}");
    assert!(!t.iter().any(|t| t.contains("order-by") || t.contains("draw effects") || t.contains("inside it")), "{t:?}");
    let mut l = polygons_in(Crs::Epsg(2056));
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_extrusion(&mut l, "polygons", &mut report);
    assert_eq!(l.extrusion.as_ref().map(|x| x.height * x.factor), Some(25.0), "metres stay metres");
    assert!(report.notes.is_empty(), "{:?}", report.notes);

    // A field times a number, its own colours, no shading, no shadow.
    let (s, report) = read("renderer-25dRenderer-height-field-custom.qml");
    let x = s.extrusion.clone().flatten().unwrap();
    assert_eq!((x.field.as_deref(), x.factor, x.lighting, x.shadows), (Some("value"), 2.0, false, false));
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(sym.fill, Rgba::rgb(200, 80, 60));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("not at QGIS's 45° from east")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("walls' colour (#5A5A5A)")), "{t:?}");
    assert!(!t.iter().any(|t| t.contains("2.5D shadow")), "{t:?}");
    // In US survey feet, the height becomes metres; without the field, or in degrees, it lies flat.
    let mut l = polygons_in(Crs::Epsg(2229));
    s.apply(&mut l);
    s.check_extrusion(&mut l, "polygons", &mut Report::default());
    let f = l.extrusion.as_ref().unwrap().factor;
    assert!((f - 2.0 * 0.304_800_609_601_219).abs() < 1e-9, "{f}");
    for (mut l, says) in [
        (polygons_in(Crs::LonLat), "in degrees"),
        (
            crate::Layer::new(1, rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Polygon, Vec::new())),
            "the field `value`, which the layer hasn't",
        ),
    ] {
        l.dataset.held_in = if says == "in degrees" { Crs::LonLat } else { Crs::Epsg(2056) };
        s.apply(&mut l);
        let mut report = Report::default();
        s.check_extrusion(&mut l, "polygons", &mut report);
        assert!(l.extrusion.is_none());
        assert!(texts(&report).iter().any(|t| t.contains(says) && t.contains("drawn flat")), "{:?}", report.notes);
    }
    // The notes on how it is raised are taken back where it lies flat.
    let (s, mut report) = read("renderer-25dRenderer-height-field-custom.qml");
    let mut l = polygons_in(Crs::LonLat);
    s.apply(&mut l);
    s.check_extrusion(&mut l, "polygons", &mut report);
    assert!(l.extrusion.is_none());
    s.left_flat("polygons", true, &mut report);
    // Lying flat, QGIS's farthest-first order is said (raised, RustGIS paints by depth itself).
    assert_eq!(
        texts(&report),
        [
            "its 2.5D height, in degrees as the layer's coordinates are: drawn flat",
            "features drawn in the order QGIS's order-by sets, drawn in the data's order"
        ]
    );
    // Features whose height is no number lie flat, counted; numbers alone say nothing.
    let square = || {
        Some(rustgis_data::Geometry::Polygon(vec![vec![vec![
            rustgis_geom::Coord::new(0.0, 0.0),
            rustgis_geom::Coord::new(1.0, 0.0),
            rustgis_geom::Coord::new(1.0, 1.0),
            rustgis_geom::Coord::new(0.0, 0.0),
        ]]]))
    };
    let mut l = polygons_in(Crs::Epsg(2056));
    for v in [rustgis_data::Value::Int(4), rustgis_data::Value::Null, rustgis_data::Value::Text("tall".into())] {
        l.dataset.push(square(), vec![rustgis_data::Value::Text("a".into()), v]);
    }
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_extrusion(&mut l, "polygons", &mut report);
    assert!(l.extrusion.is_some());
    assert_eq!(texts(&report), ["the 2.5D height of 2 of 3 features, whose `value` is no number above 0: drawn flat"]);
    // A loss of how the layer is drawn, so `--strict` sees it.
    assert_eq!(report.notes[0].loss, Some(rustgis_data::loss::LossCode::ApproximatedQgisImport));
    // A feature without a geometry draws nothing: not counted.
    let mut bare = l.clone();
    bare.dataset.push(None, vec![rustgis_data::Value::Text("d".into()), rustgis_data::Value::Null]);
    let mut report = Report::default();
    s.check_extrusion(&mut bare, "polygons", &mut report);
    assert_eq!(texts(&report), ["the 2.5D height of 2 of 4 features, whose `value` is no number above 0: drawn flat"]);
    l.dataset.features.truncate_rows(1);
    let mut report = Report::default();
    s.check_extrusion(&mut l, "polygons", &mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // With a height for rows whose field holds no number, only numbers of 0 or less lie flat.
    let mut fallback = s.clone();
    if let Some(Some(x)) = fallback.extrusion.as_mut() {
        x.height = 4.0;
    }
    l.dataset.push(square(), vec![rustgis_data::Value::Text("b".into()), rustgis_data::Value::Null]);
    let mut report = Report::default();
    fallback.check_extrusion(&mut l, "polygons", &mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    l.dataset.push(square(), vec![rustgis_data::Value::Text("c".into()), rustgis_data::Value::Int(-2)]);
    let mut report = Report::default();
    fallback.check_extrusion(&mut l, "polygons", &mut report);
    assert_eq!(texts(&report), ["the 2.5D height of 1 of 3 features, whose `value` is a number of 0 or less: drawn flat"]);
    l.dataset.features.truncate_rows(1);
    // A layer read in place holds only its view's rows: said, without a count. Its source not
    // open yet (none here), its units are taken as metres, said.
    l.dataset.features.truncate_rows(0);
    l.source = Some(Default::default());
    let mut report = Report::default();
    s.check_extrusion(&mut l, "polygons", &mut report);
    assert!(l.extrusion.is_some());
    assert_eq!(
        texts(&report),
        [
            "the 2.5D height of features whose `value` is no number above 0, if there are any (not counted: the layer is read in place): drawn flat",
            "its 2.5D height, taken as metres (the layer's source isn't open to say its units)"
        ]
    );
    // A point layer takes no extrusion.
    let mut l = rule_points(&[("a", 1, "x")]);
    s.apply(&mut l);
    assert!(l.extrusion.is_none());

    // An expression RustGIS's extrusion can't take, and no height at all, lie flat.
    let (s, report) = read("renderer-25dRenderer-height-expression-shadow.qml");
    assert_eq!(s.extrusion, Some(None), "flat, taking off an extrusion the layer had");
    let mut raised = polygons_in(Crs::Epsg(2056));
    raised.extrusion = Some(crate::effects::Extrusion { height: 8.0, ..Default::default() });
    s.apply(&mut raised);
    assert!(raised.extrusion.is_none());
    assert!(texts(&report).iter().any(|t| t.contains("its 2.5D height `CASE WHEN") && t.contains("drawn flat")), "{:?}", report.notes);
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(sym.fill, Rgba::rgb(177, 169, 124), "still its roofs' colour");
    let (s, report) = read("renderer-25dRenderer.qml");
    assert_eq!(s.extrusion, Some(None));
    assert!(texts(&report).iter().any(|t| t.contains("isn't set")), "{:?}", report.notes);

    // QGIS before 3.26 wrote the variables as properties.
    let old = std::fs::read_to_string(dir.join("renderer-25dRenderer-height-number.qml")).unwrap();
    let start = old.find("<customproperties>").unwrap();
    let end = old.find("</customproperties>").unwrap() + "</customproperties>".len();
    let old = format!(
        "{}<customproperties><property key=\"variableNames\"><value>qgis_25d_angle</value><value>qgis_25d_height</value></property><property key=\"variableValues\"><value>30</value><value>\"value\"</value></property></customproperties>{}",
        &old[..start],
        &old[end..]
    );
    let mut report = Report::default();
    let s = read_style(&old, "polygons", &mut report).unwrap();
    assert_eq!(s.extrusion.flatten().and_then(|x| x.field), Some("value".to_string()));
    assert!(texts(&report).iter().any(|t| t.contains("QGIS's 30° from east")), "{:?}", report.notes);

    // Inside a merged feature renderer, the height is still the layer's.
    let qml = std::fs::read_to_string(dir.join("renderer-25dRenderer-height-number.qml")).unwrap();
    let start = qml.find("<renderer-v2").unwrap();
    let end = qml.find("</renderer-v2>").unwrap() + "</renderer-v2>".len();
    let merged = format!(
        "{}<renderer-v2 type=\"mergedFeatureRenderer\" enableorderby=\"0\">{}</renderer-v2>{}",
        &qml[..start],
        &qml[start..end],
        &qml[end..]
    );
    let mut report = Report::default();
    let s = read_style(&merged, "polygons", &mut report).unwrap();
    assert_eq!(s.extrusion.flatten().map(|x| x.height), Some(25.0), "{:?}", report.notes);

    // Behind many other variables, the height is still read.
    let qml = std::fs::read_to_string(dir.join("renderer-25dRenderer-height-number.qml")).unwrap();
    let names: String = (0..300).map(|i| format!("<value>v{i}</value>")).collect();
    let values: String = (0..300).map(|_| "<value>x</value>".to_string()).collect();
    let start = qml.find("<customproperties>").unwrap();
    let end = qml.find("</customproperties>").unwrap() + "</customproperties>".len();
    let many = format!(
        "{}<customproperties><property key=\"variableNames\">{names}<value>qgis_25d_height</value></property><property key=\"variableValues\">{values}<value>40</value></property></customproperties>{}",
        &qml[..start],
        &qml[end..]
    );
    let mut report = Report::default();
    let s = read_style(&many, "polygons", &mut report).unwrap();
    assert_eq!(s.extrusion.flatten().map(|x| x.height), Some(40.0), "{:?}", report.notes);

    // The height's forms.
    use super::renderer::extrusion_height as h;
    assert_eq!(h("12.5"), Some((None, 12.5, 1.0)));
    assert_eq!(h("floors"), Some((Some("floors".into()), 0.0, 1.0)));
    assert_eq!(h("3 * \"floors\""), Some((Some("floors".into()), 0.0, 3.0)));
    assert_eq!(h("\"a\" * \"b\""), None);
    assert_eq!(h("\"a\" + 3"), None);
    assert_eq!(h("-5"), None);
    assert_eq!(h("\"floors\" * -3"), None);
    assert_eq!(h("0 * floors"), None);
    assert_eq!(h("\"height*storey\" * 3"), Some((Some("height*storey".into()), 0.0, 3.0)));
    assert_eq!(h("2 * \"a*b\""), Some((Some("a*b".into()), 0.0, 2.0)));
    assert_eq!(h("2 * 3 * floors"), None);
    assert_eq!(h("2020 * 2"), None, "no field named 2020");

    // A roof coloured by an expression keeps it: the extrusion draws by the layer's.
    let qml = std::fs::read_to_string(dir.join("renderer-25dRenderer-height-number.qml")).unwrap();
    let roof = qml.rfind("<layer class=\"SimpleFill\"").unwrap();
    let props = qml[roof..].find("<data_defined_properties>").unwrap() + roof;
    let by_kind = format!(
        "{}<data_defined_properties><Option type=\"Map\"><Option name=\"name\" type=\"QString\" value=\"\"/><Option name=\"properties\" type=\"Map\"><Option name=\"fillColor\" type=\"Map\"><Option name=\"active\" type=\"bool\" value=\"true\"/><Option name=\"expression\" type=\"QString\" value=\"CASE WHEN &quot;kind&quot; = 'a' THEN '#ff0000' ELSE '#00ff00' END\"/><Option name=\"type\" type=\"int\" value=\"3\"/></Option></Option><Option name=\"type\" type=\"QString\" value=\"collection\"/></Option></data_defined_properties><!--{}",
        &qml[..props],
        &qml[props + "<data_defined_properties>".len()..]
    );
    let by_kind = by_kind.replacen("<!--", "<!--x", 1);
    let by_kind = {
        // The original block is left in a comment up to its end.
        let at = by_kind.find("<!--x").unwrap();
        let end = by_kind[at..].find("</data_defined_properties>").unwrap() + at + "</data_defined_properties>".len();
        format!("{}{}", &by_kind[..at], &by_kind[end..])
    };
    let mut report = Report::default();
    let s = read_style(&by_kind, "polygons", &mut report).unwrap();
    assert!(s.symbol_by.as_ref().and_then(|b| b.fill.as_deref()).is_some_and(|f| f.contains("kind")), "{:?}", s.symbol_by);
}

/// A point layer with the corpus's fields (`kind`, `value`), held in `crs`.
fn points_in(crs: rustgis_data::raster::Crs) -> crate::Layer {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    let fields = vec![Field::new("kind", FieldType::Text), Field::new("value", FieldType::Double)];
    let mut ds = Dataset::new("points", GeometryType::Point, fields);
    ds.held_in = crs;
    crate::Layer::new(1, ds)
}

/// QGIS's heat map renderer is RustGIS's heat map (#882 piece 8b): its radius in its unit (map
/// units as the project's, or the layer's for a style on its own, made metres), its weight counted
/// as QGIS counts it, maximum and colour ramp (checked against QGIS 4.4.0); what differs is noted,
/// and a weight that doesn't read on the layer counts each point 1, noted.
#[test]
fn a_heat_map_renderer_is_a_heat_map() {
    use crate::effects::HeatMap;
    use rustgis_data::raster::Crs;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let read = |file: &str| {
        let mut report = Report::default();
        let s = read_style(&std::fs::read_to_string(dir.join(file)).unwrap(), "points", &mut report).unwrap();
        (s, report)
    };
    let texts = |r: &Report| r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let heat = |l: &crate::Layer| l.aggregation.as_ref().and_then(|a| a.heat.clone()).unwrap();
    let ramp_at = |h: &HeatMap, t: f64| h.ramp.at(t);

    // 8 mm, by the `value` field, a gradient from transparent through orange to dark red.
    let (s, report) = read("renderer-heatmapRenderer-weight-field-faded.qml");
    let h = s.heat.clone().unwrap();
    assert!((h.radius - 8.0 * 96.0 / 25.4).abs() < 1e-9 && !h.metres, "{h:?}");
    assert_eq!((h.weight.as_deref(), h.max), (Some("value"), None));
    // At 0 the opacity the ramp reaches just past it, which RustGIS's fade takes down to clear
    // there, as QGIS's ramp rises from clear (no density at all is drawn by neither).
    assert_eq!(ramp_at(&h, 0.0), Rgba::new(255, 255, 178, 104));
    assert_eq!(crate::effects::heat_colour(&h.ramp, 0.0).a(), 0);
    assert_eq!(ramp_at(&h, 0.5), Rgba::rgb(253, 141, 60));
    assert_eq!(ramp_at(&h, 1.0), Rgba::rgb(189, 0, 38));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("legend's colour bar")), "{t:?}");
    assert!(!t.iter().any(|t| t.contains("lowest density")), "its first colour is transparent: {t:?}");
    assert!(s.renderer.is_none(), "the layer keeps its symbol");
    let mut l = points_in(Crs::Epsg(2056));
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_heat(&mut l, "points", &mut report);
    // A field of numbers as it is: QGIS counts an empty one 0, as RustGIS does.
    assert_eq!(heat(&l).weight.as_deref(), Some("value"));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let a = l.aggregation.as_ref().unwrap();
    assert_eq!((a.hexagons, a.size), (true, 24.0), "bins for the way back");
    // A text field counts 1 where it isn't a number, 0 where empty; an expression 1 where it
    // gives no number, empty included (QGIS 4.4.0, a point weighted each way).
    let weighed = |w: &str| {
        let mut s = s.clone();
        s.heat.as_mut().unwrap().weight = Some(w.into());
        let mut l = points_in(Crs::Epsg(2056));
        s.apply(&mut l);
        s.check_heat(&mut l, "points", &mut Report::default());
        heat(&l).weight.unwrap()
    };
    assert_eq!(weighed("KIND"), "if(\"kind\" IS NULL, NULL, coalesce(to_real(\"kind\"), 1))");
    assert_eq!(weighed("\"value\" * 2"), "coalesce(to_real(\"value\" * 2), 1)");
    let fields = |text: &str| {
        let mut ds = rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Point, points_in(Crs::LonLat).dataset.fields.clone());
        for v in [rustgis_data::Value::Text("n/a".into()), rustgis_data::Value::Text("0.5".into()), rustgis_data::Value::Null] {
            ds.push(None, vec![v, rustgis_data::Value::Null]);
        }
        let e = rustgis_data::query::parse_fields(text, &ds).unwrap();
        (0..3).map(|r| rustgis_data::query::value(&e, &ds, r, &rustgis_data::query::Env::default()).as_f64()).collect::<Vec<_>>()
    };
    assert_eq!(fields(&weighed("kind")), [Some(1.0), Some(0.5), None]);
    // A field whose name holds a double quote can't be named in an expression: left out, noted.
    let mut l = points_in(Crs::Epsg(2056));
    l.dataset.fields.push(rustgis_data::Field::new("a\"b", rustgis_data::FieldType::Double));
    let mut q = s.clone();
    q.heat.as_mut().unwrap().weight = Some("a\"b".into());
    q.apply(&mut l);
    let mut report = Report::default();
    q.check_heat(&mut l, "points", &mut report);
    assert_eq!(heat(&l).weight, None);
    assert!(
        texts(&report).iter().any(|t| t.contains("its name holds a double quote") && t.contains("each point counts 1")),
        "{:?}",
        report.notes
    );
    // A field of numbers whose name doesn't read bare is quoted, so it reads as that field.
    for name in ["Pop total", "2020", "dist-km", "end"] {
        let mut l = points_in(Crs::Epsg(2056));
        l.dataset.fields.push(rustgis_data::Field::new(name, rustgis_data::FieldType::Double));
        let mut s = s.clone();
        s.heat.as_mut().unwrap().weight = Some(name.into());
        s.apply(&mut l);
        let mut report = Report::default();
        s.check_heat(&mut l, "points", &mut report);
        let w = heat(&l).weight.unwrap();
        assert!(name == "end" || w == format!("\"{name}\""), "{w}");
        assert!(matches!(rustgis_data::query::parse_fields(&w, &l.dataset), Ok(rustgis_data::query::Expr::Field(2))), "{name}");
    }
    assert_eq!(fields(&weighed("\"value\" * 2")), [Some(1.0), Some(1.0), Some(1.0)]);
    // Another renderer takes the heat map's place, as in QGIS: points drawn with its symbols, not
    // binned. A layer binned without a heat map stays binned.
    let (other, _) = read("renderer-categorizedSymbol.qml");
    other.apply(&mut l);
    assert!(l.aggregation.is_none(), "{:?}", l.aggregation);
    let mut binned = points_in(Crs::Epsg(2056));
    binned.aggregation = Some(crate::effects::Aggregation::bins(false, 30.0));
    other.apply(&mut binned);
    assert!(binned.aggregation.is_some());

    // 200 map units with a fixed maximum and QGIS's default ramp (opaque white to black).
    let (s, report) = read("renderer-heatmapRenderer-map-units-fixed-max.qml");
    let h = s.heat.clone().unwrap();
    assert_eq!((h.radius, h.metres, h.weight.as_deref(), h.max), (200.0, true, None, Some(2.5)));
    assert!(s.heat_in_map_units);
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("lowest density") && t.contains("#FFFFFF")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("render quality")), "quality 1, not QGIS's default 3: {t:?}");
    // On its own, the radius is in the layer's units, noted: metres stay metres, US survey feet
    // become metres, degrees are taken at the equator.
    for (crs, radius, says) in [
        (Crs::Epsg(2056), 200.0, None),
        (Crs::Epsg(2229), 200.0 * 0.304_800_609_601_219, None),
        (Crs::LonLat, 1_000_000.0, Some("111,320 m a degree")),
    ] {
        let mut l = points_in(crs);
        s.apply(&mut l);
        let mut report = Report::default();
        s.check_heat(&mut l, "points", &mut report);
        assert!((heat(&l).radius - radius).abs() < 1e-6, "{crs:?}: {}", heat(&l).radius);
        let t = texts(&report);
        assert!(t.iter().any(|t| t.contains("taken in the layer's units (QGIS takes them in its project's)")), "{t:?}");
        if let Some(says) = says {
            assert!(t.iter().any(|t| t.contains(says)), "{t:?}");
            // 200 degrees is 22,264 km: held to RustGIS's most.
            assert!(t.iter().any(|t| t.contains("radius of 22264000 m, held to RustGIS's 0.01 to 1000000 m")), "{t:?}");
        }
    }
    // In a project, the radius is in the project's units, as QGIS draws it: 200 m on a layer in
    // degrees, without a note; Web Mercator's metres made ground metres where the points are.
    let mut in_project = s.clone();
    in_project.heat_units = Some("EPSG:2056".into());
    let mut l = points_in(Crs::LonLat);
    in_project.apply(&mut l);
    let mut report = Report::default();
    in_project.check_heat(&mut l, "points", &mut report);
    assert_eq!(heat(&l).radius, 200.0);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    in_project.heat_units = Some("EPSG:3857".into());
    let mut l = points_in(Crs::LonLat);
    l.dataset.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 60.0))), vec![rustgis_data::Value::Null; 2]);
    in_project.apply(&mut l);
    let mut report = Report::default();
    in_project.check_heat(&mut l, "points", &mut report);
    assert!((heat(&l).radius - 100.0).abs() < 1e-9, "{}", heat(&l).radius);
    assert!(texts(&report).iter().any(|t| t.contains("Mercator units, as ground metres at 60° latitude")), "{:?}", report.notes);
    // The same on a layer held in Web Mercator: its latitude is read from its lon/lat extent, not
    // its own y.
    let mut l = points_in(Crs::WebMercator);
    let y = 6_378_137.0 * (std::f64::consts::FRAC_PI_4 + 60f64.to_radians() / 2.0).tan().ln();
    l.dataset.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1_113_195.0, y))), vec![rustgis_data::Value::Null; 2]);
    in_project.apply(&mut l);
    let mut report = Report::default();
    in_project.check_heat(&mut l, "points", &mut report);
    assert!((heat(&l).radius - 100.0).abs() < 1e-6, "{}", heat(&l).radius);
    assert!(texts(&report).iter().any(|t| t.contains("Mercator units, as ground metres at 60° latitude")), "{:?}", report.notes);
    // Web Mercator given by its PROJ definition (a project CRS without a code) is Web Mercator.
    // So is another Mercator, by its own scale: in feet, at a standard parallel of 60° (its units
    // ground metres there) or scaled by a half.
    for (proj, radius) in [
        ("+proj=merc +a=6378137 +b=6378137 +lat_ts=0 +lon_0=0 +x_0=0 +y_0=0 +k=1 +units=m +no_defs", 100.0),
        ("+proj=webmerc +datum=WGS84 +units=m +no_defs", 100.0),
        ("+proj=merc +datum=WGS84 +units=ft +no_defs", 100.0 * 0.3048),
        ("+proj=merc +a=6378137 +b=6378137 +lat_ts=60 +units=m +no_defs", 200.0),
        ("+proj=merc +a=6378137 +b=6378137 +k=0.5 +units=m +no_defs", 200.0),
    ] {
        let mut by_proj = in_project.clone();
        by_proj.heat_units = Some(proj.into());
        let mut l = points_in(Crs::LonLat);
        l.dataset.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 60.0))), vec![rustgis_data::Value::Null; 2]);
        by_proj.apply(&mut l);
        let mut report = Report::default();
        by_proj.check_heat(&mut l, "points", &mut report);
        assert!((heat(&l).radius - radius).abs() < 1e-6, "{proj}: {} {:?}", heat(&l).radius, report.notes);
        assert!(
            texts(&report).iter().any(|t| t.contains("Mercator units, as ground metres at 60° latitude")),
            "{proj}: {:?}",
            report.notes
        );
    }
    // Off a Mercator's seam, opposite its central meridian.
    let mut by_proj = in_project.clone();
    by_proj.heat_units = Some("+proj=merc +lon_0=10 +a=6378137 +b=6378137 +units=m +no_defs".into());
    let mut l = points_in(Crs::LonLat);
    l.dataset.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(-170.0, 60.0))), vec![rustgis_data::Value::Null; 2]);
    by_proj.apply(&mut l);
    let mut report = Report::default();
    by_proj.check_heat(&mut l, "points", &mut report);
    assert!((heat(&l).radius - 100.0).abs() < 1e-6, "{} {:?}", heat(&l).radius, report.notes);
    // At the antimeridian too.
    let mut by_proj = in_project.clone();
    by_proj.heat_units = Some("+proj=webmerc +datum=WGS84 +units=m +no_defs".into());
    let mut l = points_in(Crs::LonLat);
    l.dataset.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(180.0, 60.0))), vec![rustgis_data::Value::Null; 2]);
    by_proj.apply(&mut l);
    let mut report = Report::default();
    by_proj.check_heat(&mut l, "points", &mut report);
    assert!((heat(&l).radius - 100.0).abs() < 1e-6, "{} {:?}", heat(&l).radius, report.notes);
    // A radius too large to hold once converted (here 1e308 degrees) is held to the most, said.
    let mut huge = in_project.clone();
    huge.heat_units = Some("EPSG:4326".into());
    huge.heat.as_mut().unwrap().radius = 1e308;
    let mut l = points_in(Crs::LonLat);
    huge.apply(&mut l);
    let mut report = Report::default();
    huge.check_heat(&mut l, "points", &mut report);
    assert_eq!(heat(&l).radius, crate::effects::HEAT_RADIUS_METRES.1);
    assert!(
        texts(&report).iter().any(|t| t.contains("its heat map radius, too large to hold, held to RustGIS's 0.01 to 1000000 m")),
        "{:?}",
        report.notes
    );
    // With no place to scale at (no points), taken as ground metres, noted.
    let mut l = points_in(Crs::LonLat);
    in_project.apply(&mut l);
    let mut report = Report::default();
    in_project.check_heat(&mut l, "points", &mut report);
    assert_eq!(heat(&l).radius, 200.0);
    assert!(texts(&report).iter().any(|t| t.contains("taken as ground metres (the layer has no place")), "{:?}", report.notes);

    // 20 points, an expression weight, a preset ramp of three colours, each over a third of the
    // densities, as QGIS 4.4.0 steps them.
    let (s, report) = read("renderer-heatmapRenderer-points-expression-preset.qml");
    let h = s.heat.clone().unwrap();
    assert!((h.radius - 20.0 * 96.0 / 72.0).abs() < 1e-9, "{h:?}");
    assert_eq!(h.weight.as_deref(), Some("\"value\" / 10 + 1"));
    assert_eq!(
        (ramp_at(&h, 0.0), ramp_at(&h, 0.5), ramp_at(&h, 1.0)),
        (Rgba::new(0, 0, 255, 0), Rgba::rgb(0, 200, 0), Rgba::rgb(255, 255, 0))
    );
    assert_eq!(
        [0.2, 0.3, 0.34, 0.6, 0.7].map(|t| ramp_at(&h, t)),
        [Rgba::new(0, 0, 255, 0), Rgba::new(0, 0, 255, 0), Rgba::rgb(0, 200, 0), Rgba::rgb(0, 200, 0), Rgba::rgb(255, 255, 0)]
    );
    assert!(!texts(&report).iter().any(|t| t.contains("preset")), "{:?}", report.notes);
    // A layer without the field counts each point 1, noted.
    let mut l = crate::Layer::new(1, rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Point, Vec::new()));
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_heat(&mut l, "points", &mut report);
    assert_eq!(heat(&l).weight, None);
    assert!(
        texts(&report).iter().any(|t| t.contains("weight `\"value\" / 10 + 1`, which doesn't read") && t.contains("each point counts 1")),
        "{:?}",
        report.notes
    );
    // A layer that isn't of points takes none, noted.
    let mut l = polygons_in(Crs::Epsg(2056));
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_heat(&mut l, "polygons", &mut report);
    assert!(l.aggregation.is_none());
    assert!(texts(&report).iter().any(|t| t.contains("draws only points")), "{:?}", report.notes);

    // QGIS's own default (the corpus's first heat map style): 10 mm, automatic, white to black.
    let (s, report) = read("renderer-heatmapRenderer.qml");
    let h = s.heat.unwrap();
    assert!((h.radius - 10.0 * 96.0 / 25.4).abs() < 1e-9 && h.max.is_none() && h.weight.is_none(), "{h:?}");
    assert!(!texts(&report).iter().any(|t| t.contains("weight below 0")), "{:?}", report.notes);
    assert!(!texts(&report).iter().any(|t| t.contains("render quality")), "{:?}", report.notes);

    // A unit by name (QGIS reads it as millimetres), too small a radius held, a weight that
    // measures, an unread ramp.
    let qml = |attrs: &str, ramp: &str| {
        format!(r#"<qgis version="3.10.0"><renderer-v2 type="heatmapRenderer" {attrs}>{ramp}</renderer-v2></qgis>"#)
    };
    let mut report = Report::default();
    let s = read_style(
        &qml(r#"radius="0.1" radius_unit="Pixel" weight_expression="$area""#, r#"<colorramp type="cpt-city" name="[source]"/>"#),
        "p",
        &mut report,
    )
    .unwrap();
    let h = s.heat.clone().unwrap();
    assert_eq!((h.radius, h.weight.as_deref(), h.ramp.clone()), (0.1 * 96.0 / 25.4, Some("$area"), HeatMap::default().ramp));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("radius in unit `Pixel`, taken as millimetres")), "{t:?}");
    // A weighted heat map: a weight below 0, which QGIS takes off, may add nothing, said.
    assert!(
        t.iter().any(|t| t.contains("its heat map weight, where a weight below 0 adds nothing (QGIS takes it off), if there is one")),
        "{t:?}"
    );
    // A radius that doesn't read: QGIS's 50 mm, said.
    let mut report = Report::default();
    let s3 = read_style(&qml(r#"radius="abc""#, ""), "p", &mut report).unwrap();
    assert!((s3.heat.unwrap().radius - 50.0 * 96.0 / 25.4).abs() < 1e-9);
    assert!(
        texts(&report).iter().any(|t| t.contains("its heat map radius `abc`, which doesn't read: taken as 50 in its unit, QGIS's default")),
        "{:?}",
        report.notes
    );
    assert_eq!(t.iter().filter(|t| t.contains("Inferno")).count(), 1, "{t:?}");
    assert!(t.iter().any(|t| t.contains("its heat map cpt-city colour ramp, which isn't read: drawn with Inferno")), "{t:?}");
    let mut l = points_in(Crs::Epsg(2056));
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_heat(&mut l, "p", &mut report);
    assert_eq!((heat(&l).radius, heat(&l).weight.as_deref()), (1.0, None));
    assert!(texts(&report).iter().any(|t| t.contains("radius of 0.38 points, held to RustGIS's 1 to 200 points")), "{:?}", report.notes);
    assert!(
        texts(&report).iter().any(|t| t.contains("its heat map weight `$area`, which measures geometry: each point counts 1")),
        "{:?}",
        report.notes
    );
    // A field of that name is the field, as QGIS looks a name up first; so is one named
    // `@map_scale`, not the map's scale.
    for field in ["$area", "@map_scale"] {
        let mut s = s.clone();
        s.heat.as_mut().unwrap().weight = Some(field.into());
        let mut l = points_in(Crs::Epsg(2056));
        l.dataset.fields.push(rustgis_data::Field::new(field, rustgis_data::FieldType::Double));
        s.apply(&mut l);
        let mut report = Report::default();
        s.check_heat(&mut l, "p", &mut report);
        assert_eq!(heat(&l).weight.as_deref(), Some(format!("\"{field}\"").as_str()), "{:?}", report.notes);
        assert!(!texts(&report).iter().any(|t| t.contains("weight")), "{:?}", report.notes);
    }
    // A weight that reads but not once wrapped, 63 brackets deep: left out, said.
    let mut s2 = s.clone();
    s2.heat.as_mut().unwrap().weight = Some(format!("{}1{}", "(".repeat(63), ")".repeat(63)));
    let mut l = points_in(Crs::Epsg(2056));
    s2.apply(&mut l);
    let mut report = Report::default();
    s2.check_heat(&mut l, "p", &mut report);
    assert_eq!(heat(&l).weight, None);
    assert!(texts(&report).iter().any(|t| t.contains("which doesn't read once counted as QGIS counts it")), "{:?}", report.notes);

    // No radius: QGIS's 50 mm. Percent, stops outside the ramp and preset colours that don't
    // read are noted.
    let mut report = Report::default();
    let gradient = r#"<colorramp type="gradient" name="[source]"><Option type="Map"><Option name="color1" value="0,0,0,255" type="QString"/><Option name="color2" value="255,255,255,255" type="QString"/><Option name="stops" value="1.5;255,0,0,255:0.4;not-a-colour:0.5;0,255,0,255:0.6;0,0,255,255;hsv;ccw" type="QString"/></Option></colorramp>"#;
    let s = read_style(&qml(r#"radius_unit="3""#, gradient), "p", &mut report).unwrap();
    let h = s.heat.unwrap();
    assert!((h.radius - 50.0 * 96.0 / 25.4).abs() < 1e-9, "{h:?}");
    assert_eq!(h.ramp.at(0.5), Rgba::rgb(0, 255, 0));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("radius in percent, taken as millimetres")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("1 of its heat map colour ramp's stops, placed outside the ramp")), "{t:?}");
    // A stop that doesn't read is left out, said; one blended in HSV (its interval's own model)
    // is blended in RGB, said.
    assert!(t.iter().any(|t| t.contains("1 of its heat map colour ramp's stops, which don't read")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("blended in RGB rather than its colour model")), "{t:?}");
    let mut report = Report::default();
    let preset = r#"<colorramp type="preset" name="[source]"><Option type="Map"><Option name="preset_color_0" value="0,0,0,255" type="QString"/><Option name="preset_color_1" value="not a colour" type="QString"/><Option name="preset_color_name_0" value="x" type="QString"/></Option></colorramp>"#;
    let s = read_style(&qml(r#"radius="5""#, preset), "p", &mut report).unwrap();
    assert_eq!(s.heat.unwrap().ramp.at(0.9), Rgba::rgb(0, 0, 0));
    assert!(texts(&report).iter().any(|t| t.contains("1 of its heat map's preset colours, which don't read")), "{:?}", report.notes);
}

/// Gradient stops that don't read are counted past the stops kept too.
#[test]
fn gradient_stops_that_dont_read_are_counted_past_those_kept() {
    let valid: String = (0..10).map(|i| format!("0.{i};0,0,0,255:")).collect();
    let read = super::symbol::read_gradient_stops(&format!("{valid}0.5;not a colour:0.6;also not"), 3);
    assert_eq!((read.stops.len(), read.unread), (4, 2));
}

/// A number too large to round to hundredths is said as it is.
#[test]
fn two_places_says_a_huge_number() {
    assert_eq!(super::two_places(12.345), "12.35");
    assert_eq!(super::two_places(1e307), "1e307");
}

/// QGIS's point cluster and displacement renderers are RustGIS's clusters and displacement (#882
/// piece 8c): their distance on the page, a cluster's circle and number, a displacement's
/// placement, ring and centre symbol, in QGIS's millimetres as RustGIS's points (1/96 inch); the
/// renderer inside as the layer's. What differs is noted, and both go only on a point layer.
#[test]
fn point_cluster_and_displacement_renderers_are_read() {
    use crate::effects::Placement;
    use crate::layout::PT_PER_MM;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let read = |file: &str| {
        let mut report = Report::default();
        let s = read_style(&std::fs::read_to_string(dir.join(file)).unwrap(), "points", &mut report).unwrap();
        (s, report)
    };
    let texts = |r: &Report| r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;

    // QGIS's own: 3 mm apart, a 4 mm circle in its red, outlined dark grey, the number in white.
    let (s, report) = read("renderer-pointCluster.qml");
    let c = s.cluster.clone().unwrap();
    assert!(near(c.distance, 3.0 * PT_PER_MM) && near(c.size, 4.0 * PT_PER_MM), "{c:?}");
    assert_eq!((c.fill, c.outline, c.count), (Some(Rgba::rgb(245, 75, 80)), Rgba::rgb(35, 35, 35), Some(Rgba::rgb(255, 255, 255))));
    assert!(s.grouping_notes.is_empty() && s.renderer.is_some() && s.displacement.is_none(), "{:?}", texts(&report));
    assert!(!texts(&report).iter().any(|t| t.contains("cluster")), "{:?}", texts(&report));
    // A symbol with no simple marker: drawn as RustGIS's circle (noted), QGIS's 3.2 mm number
    // being four fifths of the 4 mm circle drawn (not noted).
    let text = std::fs::read_to_string(dir.join("renderer-pointCluster.qml")).unwrap();
    let (head, centre) = text.split_once("name=\"centerSymbol\"").unwrap();
    let text = format!("{head}name=\"centerSymbol\"{}", centre.replacen("class=\"SimpleMarker\"", "class=\"EllipseMarker\"", 1));
    let mut report = Report::default();
    let s = read_style(&text, "points", &mut report).unwrap();
    assert!(near(s.cluster.unwrap().size, 4.0 * PT_PER_MM));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("has no simple marker")), "{t:?}");
    assert!(!t.iter().any(|t| t.contains("four fifths")), "{t:?}");
    // A number by another expression than the count: written as the count, noted.
    let text = std::fs::read_to_string(dir.join("renderer-pointCluster.qml"))
        .unwrap()
        .replace("value=\"@cluster_size\"", "value=\"@cluster_size * 2\"");
    let mut report = Report::default();
    let s = read_style(&text, "points", &mut report).unwrap();
    assert_eq!(s.cluster.unwrap().count, Some(Rgba::rgb(255, 255, 255)));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("text by the expression `@cluster_size * 2`, written as the number of points")), "{t:?}");
    // A number's colour that doesn't read: QGIS's black, noted.
    let text = std::fs::read_to_string(dir.join("renderer-pointCluster-symbol-mm.qml"))
        .unwrap()
        .replace("value=\"255,230,0,255,rgb:1,0.9019608,0,1\"", "value=\"not a colour\"");
    let mut report = Report::default();
    let s = read_style(&text, "points", &mut report).unwrap();
    assert_eq!(s.cluster.unwrap().count, Some(Rgba::rgb(0, 0, 0)));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("cluster symbol's number colour `not a colour")), "{t:?}");
    // A circle's size that isn't a number: QGIS's default, noted as such (not as map units).
    let text = std::fs::read_to_string(dir.join("renderer-pointCluster-symbol-mm.qml"))
        .unwrap()
        .replace("<Option name=\"size\" type=\"QString\" value=\"6\"/>", "<Option name=\"size\" type=\"QString\" value=\"six\"/>");
    let mut report = Report::default();
    let s = read_style(&text, "points", &mut report).unwrap();
    assert!(near(s.cluster.unwrap().size, 4.0 * PT_PER_MM));
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("cluster symbol's size that isn't a number, taken as QGIS's default 4 mm")), "{t:?}");
    // Its settings: 5 mm apart, a 6 mm circle without an outline, the number in yellow.
    let (s, _) = read("renderer-pointCluster-symbol-mm.qml");
    let c = s.cluster.clone().unwrap();
    assert!(near(c.distance, 5.0 * PT_PER_MM) && near(c.size, 6.0 * PT_PER_MM), "{c:?}");
    assert_eq!((c.fill, c.outline.a(), c.count), (Some(Rgba::rgb(30, 100, 200)), 0, Some(Rgba::rgb(255, 230, 0))));
    assert!(s.grouping_notes.is_empty(), "{:?}", s.grouping_notes);

    // QGIS's own displacement: 3 mm apart on a ring 0.4 mm wide in grey, a red 2 mm centre.
    let (s, _) = read("renderer-pointDisplacement.qml");
    let d = s.displacement.clone().unwrap();
    assert!(near(d.distance, 3.0 * PT_PER_MM) && near(d.ring_width, 0.4 * PT_PER_MM) && near(d.gap, 0.0), "{d:?}");
    assert!(near(d.centre_size, 2.0 * PT_PER_MM), "{d:?}");
    assert_eq!((d.placement, d.ring, d.centre), (Placement::Ring, Some(Rgba::rgb(125, 125, 125)), Some(Rgba::rgb(255, 0, 0))));
    assert!(s.grouping_notes.is_empty() && s.cluster.is_none(), "{:?}", s.grouping_notes);
    // Concentric rings, 10 points apart, a blue ring 0.8 mm wide with 1.5 mm more room, a green
    // 3 mm centre; its labels by `name` beside each point aren't drawn: noted.
    let (s, report) = read("renderer-pointDisplacement-rings-labels.qml");
    let d = s.displacement.clone().unwrap();
    assert!(near(d.distance, 10.0 * 96.0 / 72.0) && near(d.ring_width, 0.8 * PT_PER_MM) && near(d.gap, 1.5 * PT_PER_MM), "{d:?}");
    assert!(near(d.centre_size, 3.0 * PT_PER_MM), "{d:?}");
    assert_eq!((d.placement, d.ring, d.centre), (Placement::Rings, Some(Rgba::rgb(0, 0, 255)), Some(Rgba::rgb(0, 160, 0))));
    assert!(texts(&report).iter().any(|t| t.contains("labels of `name` beside each displaced point")), "{:?}", texts(&report));
    // A grid with no lines, 0.001 map units apart (QGIS's default 3 mm, noted), a square
    // centre drawn as a circle (noted).
    let (s, report) = read("renderer-pointDisplacement-grid-map-units.qml");
    let d = s.displacement.clone().unwrap();
    assert_eq!((d.placement, d.ring), (Placement::Grid, None));
    assert!(near(d.distance, 3.0 * PT_PER_MM), "{d:?}");
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("point displacement distance in map units, taken as QGIS's default 3 mm")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("centre symbol's square shape, drawn as a circle")), "{t:?}");
    // Losses of how the layer is drawn, so `--strict` sees them.
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.text.contains("drawn as a circle") && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedQgisImport)),
        "{:?}",
        report.notes
    );
    // A centre outline dashed and 0.5 mm wide: drawn solid and half a point wide, noted; a clear
    // centre symbol keeps its place and draws nothing, as in QGIS, unnoted.
    let text = std::fs::read_to_string(dir.join("renderer-pointDisplacement.qml")).unwrap();
    let (head, centre) = text.split_once("name=\"centerSymbol\"").unwrap();
    let dashed = centre
        .replacen("name=\"outline_style\" type=\"QString\" value=\"solid\"", "name=\"outline_style\" type=\"QString\" value=\"dash\"", 1)
        .replacen("name=\"outline_width\" type=\"QString\" value=\"0\"", "name=\"outline_width\" type=\"QString\" value=\"0.5\"", 1);
    let mut report = Report::default();
    let st = read_style(&format!("{head}name=\"centerSymbol\"{dashed}"), "points", &mut report).unwrap();
    assert!(st.displacement.unwrap().centre.is_some());
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains("centre symbol's outline style `dash`, drawn solid")), "{t:?}");
    assert!(t.iter().any(|t| t.contains("centre symbol's outline 1.89 points wide, drawn half a point wide")), "{t:?}");
    // (Its opacity is set before its name, on its <symbol>.)
    let at = head.rfind("alpha=\"1\"").unwrap();
    let clear = format!("{}alpha=\"0\"{}", &head[..at], &head[at + "alpha=\"1\"".len()..]);
    let mut report = Report::default();
    let st = read_style(&format!("{clear}name=\"centerSymbol\"{centre}"), "points", &mut report).unwrap();
    // Its place kept, its fill clear and no outline.
    let d2 = st.displacement.unwrap();
    assert_eq!((d2.centre.map(|c| c.a()), d2.centre_outline), (Some(0), None), "{:?}", texts(&report));
    assert!(!texts(&report).iter().any(|t| t.contains("centre symbol") && t.contains("opacity")), "{:?}", texts(&report));
    // A centre with no outline, or one of another colour: drawn so, unnoted.
    let text = std::fs::read_to_string(dir.join("renderer-pointDisplacement.qml")).unwrap();
    let (head, centre) = text.split_once("name=\"centerSymbol\"").unwrap();
    let centre = centre.replacen(
        "name=\"outline_style\" type=\"QString\" value=\"solid\"",
        "name=\"outline_style\" type=\"QString\" value=\"no\"",
        1,
    );
    let mut report = Report::default();
    let st = read_style(&format!("{head}name=\"centerSymbol\"{centre}"), "points", &mut report).unwrap();
    assert_eq!(st.displacement.unwrap().centre_outline, None);
    assert!(!texts(&report).iter().any(|t| t.contains("outline")), "{:?}", texts(&report));
    let blue = centre.replacen("outline_style\" type=\"QString\" value=\"no\"", "outline_style\" type=\"QString\" value=\"solid\"", 1);
    let at = blue.find("name=\"outline_color\"").expect("an outline colour in the fixture");
    let value = blue[at..].find("value=\"").unwrap() + at + "value=\"".len();
    let end = blue[value..].find('"').unwrap() + value;
    let blue = format!("{}0,0,255,255{}", &blue[..value], &blue[end..]);
    let st = read_style(&format!("{head}name=\"centerSymbol\"{blue}"), "points", &mut Report::default()).unwrap();
    assert_eq!(st.displacement.unwrap().centre_outline, Some(Rgba::rgb(0, 0, 255)));
    // A centre with no simple marker (an SVG marker of 5 mm): its room kept, nothing drawn, noted.
    let svg = r#"name="centerSymbol" type="marker"><layer class="SvgMarker" enabled="1"><Option type="Map"><Option name="size" type="QString" value="5"/></Option></layer></symbol>"#;
    let at = centre.find("</symbol>").unwrap() + "</symbol>".len();
    let mut report = Report::default();
    let st = read_style(&format!("{head}{svg}{}", &centre[at..]), "points", &mut report).unwrap();
    let d3 = st.displacement.unwrap();
    assert_eq!((d3.centre.map(|c| c.a()), d3.centre_outline), (Some(0), None), "{:?}", texts(&report));
    assert!(near(d3.centre_size, 5.0 * PT_PER_MM), "{d3:?}");
    assert!(
        texts(&report).iter().any(|t| t.contains("no simple marker among them: the centre is drawn empty, its room kept")),
        "{:?}",
        texts(&report)
    );

    // On a point layer, in place of its heat map (its bins kept); on another, the renderer inside.
    let mut l = points_in(rustgis_data::raster::Crs::LonLat);
    l.aggregation = Some(crate::effects::Aggregation {
        heat: Some(crate::effects::HeatMap::default()),
        ..crate::effects::Aggregation::bins(false, 30.0)
    });
    assert_eq!(
        s.replaced_effect(&l).as_deref(),
        Some("the layer's heat map, which the style's point displacement takes the place of (its settings aren't kept)")
    );
    s.apply(&mut l);
    let a = l.aggregation.clone().unwrap();
    assert_eq!((a.heat, a.cluster, a.displacement.as_ref(), a.hexagons, a.size), (None, None, Some(&d), false, 30.0));
    let mut polygons = crate::Layer::new(2, rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Polygon, Vec::new()));
    s.apply(&mut polygons);
    let mut report = Report::default();
    s.check_grouping(&polygons, "p", &mut report);
    assert!(polygons.aggregation.is_none());
    assert_eq!(texts(&report), ["its point displacement renderer, which groups only points: its features drawn ungrouped"]);
}

/// QGIS's unticked categories and ranges, and the rest where no category or rule draws it, are
/// read as switched off ([`Renderer::switched_off`]) under a point cluster or displacement
/// renderer: left out of its groups, as QGIS groups only what its renderer draws. A category
/// switched on whose marker is clear and of no size isn't: QGIS groups it. Outside such a renderer
/// none is kept, as it changes nothing drawn.
#[test]
fn unticked_classes_are_read_as_switched_off() {
    let symbols = r#"<symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"><prop k="color" v="255,0,0,255"/></layer></symbol>
        <symbol type="marker" name="1"><layer class="SimpleMarker" enabled="1"><prop k="color" v="0,0,0,0"/><prop k="outline_style" v="no"/><prop k="size" v="0"/></layer></symbol></symbols>"#;
    let grouped = |inner: &str, kind: &str| {
        format!(r#"<qgis version="3.10"><renderer-v2 type="{kind}" tolerance="3" toleranceUnit="MM">{inner}</renderer-v2></qgis>"#)
    };
    let categories = format!(
        r#"<renderer-v2 type="categorizedSymbol" attr="kind"><categories><category value="a" symbol="0" render="false"/><category value="b" symbol="1"/><category value="c" symbol="0"/></categories>{symbols}</renderer-v2>"#
    );
    let s = read_style(&grouped(&categories, "pointCluster"), "points", &mut Report::default()).unwrap();
    let Some(Renderer::Unique { off, other_off, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(off.iter().map(String::as_str).collect::<Vec<_>>(), ["a"]);
    assert!(*other_off, "no category for the rest: QGIS draws it not");
    // A category for the rest, switched on: the rest is grouped.
    let rest = categories.replace(r#"<category value="c" symbol="0"/>"#, r#"<category value="" symbol="0"/>"#);
    let s = read_style(&grouped(&rest, "pointDisplacement"), "points", &mut Report::default()).unwrap();
    assert!(matches!(&s.renderer, Some(Renderer::Unique { other_off: false, .. })), "{:?}", s.renderer);
    // Not grouped: none kept.
    let plain = format!(r#"<qgis version="3.10">{categories}</qgis>"#);
    let s = read_style(&plain, "points", &mut Report::default()).unwrap();
    assert!(s.renderer.as_ref().is_some_and(|r| !r.has_off()), "{:?}", s.renderer);
    // Ranges: the second unticked.
    let ranges = format!(
        r#"<renderer-v2 type="graduatedSymbol" attr="v"><ranges><range lower="0" upper="1" symbol="0"/><range lower="1" upper="2" symbol="0" render="false"/></ranges>{symbols}</renderer-v2>"#
    );
    let s = read_style(&grouped(&ranges, "pointCluster"), "points", &mut Report::default()).unwrap();
    let Some(Renderer::Graduated { off, .. }) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(off.iter().copied().collect::<Vec<_>>(), [1]);
    // Applied: kept on a point layer the style groups, not on another.
    let s = read_style(&grouped(&categories, "pointCluster"), "points", &mut Report::default()).unwrap();
    let mut points = points_in(rustgis_data::raster::Crs::LonLat);
    s.apply(&mut points);
    assert!(points.renderer.has_off());
    let mut polygons = crate::Layer::new(
        2,
        rustgis_data::Dataset::new(
            "p",
            rustgis_data::GeometryType::Polygon,
            vec![rustgis_data::Field::new("kind", rustgis_data::FieldType::Text)],
        ),
    );
    s.apply(&mut polygons);
    assert!(matches!(polygons.renderer, Renderer::Unique { .. }) && !polygons.renderer.has_off(), "{:?}", polygons.renderer);
    // A heat map style after it, with no renderer of its own, takes the grouping's place: none kept.
    let heat = r#"<qgis version="3.40.0"><renderer-v2 type="heatmapRenderer" radius="10" radius_unit="0"/></qgis>"#;
    let h = read_style(heat, "points", &mut Report::default()).unwrap();
    assert!(h.renderer.is_none() && h.heat.is_some(), "{:?}", (h.renderer.is_some(), h.heat.is_some()));
    h.apply(&mut points);
    assert!(!points.renderer.has_off(), "{:?}", points.renderer);
}

/// A cluster circle or displacement centre with settings set by expressions is drawn as set,
/// noted by name (the number's characters, read as `@cluster_size`, aside); a size in metres is
/// named so.
#[test]
fn grouping_symbols_set_by_expressions_are_noted() {
    let dd = |name: &str| {
        format!(
            r#"<data_defined_properties><Option type="Map"><Option name="properties" type="Map"><Option name="{name}" type="Map"><Option name="active" value="true" type="bool"/><Option name="expression" value="@cluster_size * 2" type="QString"/><Option name="type" value="3" type="int"/></Option></Option></Option></data_defined_properties>"#
        )
    };
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="pointCluster" tolerance="3" toleranceUnit="MM"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2>
        <symbol type="marker" name="centerSymbol"><layer class="SimpleMarker" enabled="1"><prop k="size" v="3"/><prop k="size_unit" v="RenderMetersInMapUnits"/>{}</layer></symbol></renderer-v2></qgis>"#,
        dd("size")
    );
    let mut report = Report::default();
    read_style(&qml, "points", &mut report).unwrap();
    let t: Vec<String> = report.notes.iter().map(|n| n.text.clone()).collect();
    assert!(
        t.iter().any(|t| t.contains("its cluster symbol's settings set by expressions (size), drawn with their fixed values")),
        "{t:?}"
    );
    assert!(t.iter().any(|t| t.contains("its cluster symbol's size in metres")), "{t:?}");
}

/// Symbol levels on a point layer: each marker layer's pass is its mark's level; a lone marker
/// at a pass above 0 stays a mark, so its level is kept; a polygon layer's stacked fills, which
/// RustGIS draws feature by feature still, are noted.
#[test]
fn symbol_levels_carry_over_to_marks_and_fills_are_noted() {
    let marker = |pass: u8, colour: &str, size: f32| {
        format!(
            r#"<layer class="SimpleMarker" enabled="1" pass="{pass}"><Option type="Map"><Option name="name" value="circle"/><Option name="color" value="{colour}"/><Option name="size" value="{size}"/><Option name="outline_style" value="no"/></Option></layer>"#
        )
    };
    let qml_levels = |kind: &str, layers: &str, on: u8| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol" symbollevels="{on}"><symbols><symbol type="{kind}" name="0" alpha="1">{layers}</symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let qml = |kind: &str, layers: &str| qml_levels(kind, layers, 1);
    let mut report = Report::default();
    let layers = format!("{}{}", marker(0, "0,0,0,255", 6.0), marker(1, "255,0,0,255", 2.0));
    let s = read_style(&qml("marker", &layers), "Towns", &mut report).unwrap();
    let levels: Vec<Option<u8>> = s.line_strokes.unwrap_or_default().iter().map(|m| m.level).collect();
    assert_eq!((s.stroke_levels, levels), (Some(true), vec![Some(0), Some(1)]));
    assert!(!report.notes.iter().any(|n| n.text.contains("levels")), "{:?}", report.notes);
    // More marker layers than a layer holds strokes: the first MAX_STROKES kept, the rest said.
    // The one past the limit, red and larger (9 mm, 34 points against 7.6), sets nothing of the
    // symbol either.
    let many: String = (0..=crate::symbology::MAX_STROKES)
        .map(|i| if i < crate::symbology::MAX_STROKES { marker(i as u8, "0,0,0,255", 2.0) } else { marker(i as u8, "255,0,0,255", 9.0) })
        .collect();
    let mut report = Report::default();
    let s = read_style(&qml("marker", &many), "Towns", &mut report).unwrap();
    {
        let seventy: String = (0..70).map(|i| marker((i % 200) as u8, "0,0,0,255", 2.0)).collect();
        let mut report = Report::default();
        read_style(&qml("marker", &seventy), "Towns", &mut report).unwrap();
        assert!(report.notes.iter().any(|n| n.text.contains("marker symbol layers past the first 16 (54 left out)")), "{:?}", report.notes);
    }
    let Some(Renderer::Single(sym)) = &s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!((sym.fill, sym.size < 10.0), (Rgba::new(0, 0, 0, 255), true), "{sym:?}");
    // Nor do its data-defined settings: its angle from a field turns none of the kept marks,
    // where the same angle on a kept layer turns them.
    let angled = |pass: u8| {
        marker(pass, "255,0,0,255", 9.0).replace(
            "</Option></layer>",
            r#"</Option><data_defined_properties><Option type="Map"><Option value="" type="QString" name="name"/><Option type="Map" name="properties"><Option type="Map" name="angle"><Option value="true" type="bool" name="active"/><Option value="&quot;rot&quot;" type="QString" name="expression"/><Option value="3" type="int" name="type"/></Option></Option><Option value="collection" type="QString" name="type"/></Option></data_defined_properties></layer>"#,
        )
    };
    let below = |n: usize| (0..n).map(|i| marker(i as u8, "0,0,0,255", 2.0)).collect::<String>();
    let turned = |s: &Style| matches!(s.marker_rotation, Some(Some(_))) || s.symbol_by.as_ref().is_some_and(|b| b.angle.is_some());
    let max = crate::symbology::MAX_STROKES;
    let t = read_style(&qml("marker", &format!("{}{}", below(max), angled(16))), "Towns", &mut Report::default()).unwrap();
    assert!(!turned(&t), "{:?} {:?}", t.marker_rotation, t.symbol_by);
    let t = read_style(&qml("marker", &format!("{}{}", below(max - 1), angled(15))), "Towns", &mut Report::default()).unwrap();
    assert!(turned(&t), "{:?} {:?}", t.marker_rotation, t.symbol_by);
    let kept: Vec<Option<u8>> = s.line_strokes.unwrap_or_default().iter().map(|m| m.level).collect();
    // The bottom ones, as QGIS draws them first.
    assert_eq!(kept, (0..crate::symbology::MAX_STROKES as u8).map(Some).collect::<Vec<_>>());
    assert!(
        report.notes.iter().any(|n| n.text.contains("marker symbol layers past the first 16 (1 left out)")
            && n.loss == Some(rustgis_data::loss::LossCode::DroppedSymbolLayers)),
        "{:?}",
        report.notes
    );
    // Markers with no pass: all at pass 0, as QGIS reads them, so they draw a feature at a time.
    let unpassed = layers.replace(" pass=\"0\"", "").replace(" pass=\"1\"", "");
    let s = read_style(&qml("marker", &unpassed), "Towns", &mut Report::default()).unwrap();
    let levels: Vec<Option<u8>> = s.line_strokes.unwrap_or_default().iter().map(|m| m.level).collect();
    assert_eq!(levels, vec![Some(0), Some(0)]);
    // A lone marker at pass 2 whose colour an expression sets: the symbol, with its colour, at
    // level 0, said.
    let by_colour = marker(2, "0,0,255,255", 3.0).replace(
        "</Option></layer>",
        r#"</Option><data_defined_properties><Option type="Map"><Option value="" type="QString" name="name"/><Option type="Map" name="properties"><Option type="Map" name="fillColor"><Option value="true" type="bool" name="active"/><Option value="'red'" type="QString" name="expression"/><Option value="3" type="int" name="type"/></Option></Option><Option value="collection" type="QString" name="type"/></Option></data_defined_properties></layer>"#,
    );
    let mut report = Report::default();
    let s = read_style(&qml("marker", &by_colour), "Towns", &mut report).unwrap();
    assert!(s.line_strokes.unwrap_or_default().is_empty());
    assert!(
        report.notes.iter().any(|n| n.text.contains("drawn as the plain marker, at level 0") && n.loss.is_some()),
        "{:?}",
        report.notes
    );
    // A pass past the last level: the last.
    let high = layers.replace(" pass=\"1\"", " pass=\"300\"");
    let s = read_style(&qml("marker", &high), "Towns", &mut Report::default()).unwrap();
    let levels: Vec<Option<u8>> = s.line_strokes.unwrap_or_default().iter().map(|m| m.level).collect();
    assert_eq!(levels, vec![Some(0), Some(255)]);
    let mut report = Report::default();
    read_style(&qml("marker", &high), "Towns", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("past 255") && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLevels)));
    let mut report = Report::default();
    read_style(&qml("marker", &layers), "Towns", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("past 255")), "{:?}", report.notes);
    // A line stroke's level past 255 is said the same way, and drawn at 255.
    let stroke_at = |pass: u32| {
        format!(
            r#"<layer class="SimpleLine" enabled="1" pass="{pass}"><Option type="Map"><Option name="line_color" value="0,0,0,255"/><Option name="line_width" value="1"/></Option></layer>"#
        )
    };
    let line_qml = |levels: u8| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol" symbollevels="{levels}"><symbols><symbol type="line" name="0" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
            stroke_at(0),
            stroke_at(300)
        )
    };
    let mut report = Report::default();
    let s = read_style(&line_qml(1), "Roads", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("past 255") && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLevels)));
    let levels: Vec<_> = s.line_strokes.unwrap_or_default().iter().map(|k| k.level).collect();
    assert_eq!(levels, vec![Some(0), Some(255)]);
    let mut report = Report::default();
    let s = read_style(&line_qml(0), "Roads", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("past 255")), "{:?}", report.notes);
    // Without levels, none is kept for it, as before.
    let levels: Vec<_> = s.line_strokes.unwrap_or_default().iter().map(|k| k.level).collect();
    assert_eq!(levels, vec![Some(0), None]);
    // A lone marker at pass 2: a mark at level 2, not the plain symbol (at level 0).
    let s = read_style(&qml("marker", &marker(2, "0,0,255,255", 3.0)), "Towns", &mut Report::default()).unwrap();
    let levels: Vec<Option<u8>> = s.line_strokes.unwrap_or_default().iter().map(|m| m.level).collect();
    assert_eq!(levels, vec![Some(2)]);
    // At pass 0, the plain symbol as before; at pass 2 with symbol levels off too, as QGIS
    // takes no pass then.
    let s = read_style(&qml("marker", &marker(0, "0,0,255,255", 3.0)), "Towns", &mut Report::default()).unwrap();
    assert!(s.line_strokes.unwrap_or_default().is_empty());
    let s = read_style(&qml_levels("marker", &marker(2, "0,0,255,255", 3.0), 0), "Towns", &mut Report::default()).unwrap();
    assert!(s.line_strokes.unwrap_or_default().is_empty());
    // A polygon's stacked fills in levels: each at its pass, unnoted; without levels, at none.
    let hatch = r#"<layer class="SimpleFill" enabled="1" pass="1"><Option type="Map"><Option name="color" value="0,128,0,255"/><Option name="style" value="horizontal"/><Option name="outline_style" value="no"/></Option></layer>"#;
    let hatch = format!("{hatch}{}", hatch.replace("horizontal", "vertical").replace("pass=\"1\"", "pass=\"2\""));
    let fill_levels = |s: &crate::qgis::Style| s.fill_layers.clone().unwrap_or_default().iter().map(|f| f.level).collect::<Vec<_>>();
    let mut report = Report::default();
    let s = read_style(&qml("fill", &hatch), "Fields", &mut report).unwrap();
    assert_eq!(fill_levels(&s), vec![Some(1), Some(2)]);
    assert!(!report.notes.iter().any(|n| n.loss.is_some()), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(None));
    let s = read_style(&qml_levels("fill", &hatch, 0), "Fields", &mut Report::default()).unwrap();
    assert_eq!(fill_levels(&s), vec![None, None]);
    // A fill and an outline at a pass of its own over it: the outline's level, the fill alone the
    // symbol's; an outline at its fill's pass draws with it.
    let fill_at = |pass: u8| {
        format!(
            r#"<layer class="SimpleFill" enabled="1" pass="{pass}"><Option type="Map"><Option name="color" value="0,128,0,255"/><Option name="outline_style" value="no"/></Option></layer>"#
        )
    };
    let line_at = |pass: u8| {
        format!(
            r#"<layer class="SimpleLine" enabled="1" pass="{pass}"><Option type="Map"><Option name="line_color" value="0,0,0,255"/><Option name="line_width" value="0.5"/></Option></layer>"#
        )
    };
    let s = read_style(&qml("fill", &format!("{}{}", fill_at(0), line_at(1))), "Fields", &mut Report::default()).unwrap();
    assert_eq!((s.fill_outline_level, fill_levels(&s)), (Some(Some(1)), vec![]));
    let s = read_style(&qml("fill", &format!("{}{}", fill_at(0), line_at(0))), "Fields", &mut Report::default()).unwrap();
    assert_eq!(s.fill_outline_level, Some(None));
    // Two fills each with the same outline: the upper one's pass is the outline's, over both.
    let outlined_at = |pass: u8| {
        format!(
            r#"<layer class="SimpleFill" enabled="1" pass="{pass}"><Option type="Map"><Option name="color" value="0,128,0,255"/><Option name="outline_color" value="0,0,0,255"/><Option name="outline_width" value="0.26"/></Option></layer>"#
        )
    };
    let s = read_style(&qml("fill", &format!("{}{}", outlined_at(0), outlined_at(1))), "Fields", &mut Report::default()).unwrap();
    assert_eq!((s.fill_outline_level, fill_levels(&s)), (Some(None), vec![Some(0), Some(1)]));
    // A lone fill at a pass of its own stays a fill at it, under an outline at a lower one.
    let s = read_style(&qml("fill", &format!("{}{}", fill_at(2), line_at(1))), "Fields", &mut Report::default()).unwrap();
    assert_eq!((s.fill_outline_level, fill_levels(&s)), (Some(Some(1)), vec![Some(2)]));
    // Classes whose outlines are at different levels: all at the highest, said; a class switched
    // off draws none, and isn't counted.
    let categorized = |second_on: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind" symbollevels="1"><categories><category value="a" symbol="0" render="true" label="a"/><category value="b" symbol="1" render="{second_on}" label="b"/></categories><symbols><symbol type="fill" name="0" alpha="1">{}{}</symbol><symbol type="fill" name="1" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
            fill_at(0),
            line_at(1),
            fill_at(0),
            line_at(0)
        )
    };
    let noted = |r: &Report| {
        r.notes.iter().any(|n| {
            n.text.contains("polygon outlines at different symbol levels")
                && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLevels)
        })
    };
    let mut report = Report::default();
    let s = read_style(&categorized("true"), "Fields", &mut report).unwrap();
    assert!(noted(&report), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(Some(1)));
    let mut report = Report::default();
    let s = read_style(&categorized("false"), "Fields", &mut report).unwrap();
    assert!(!noted(&report), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(Some(1)));
    // A class with its outline at its own top fill's pass (5) beside one at a level of its own
    // (3, over a fill at 0): all at the highest, 5, not the other class's 3.
    let two = |a: String, b: String| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind" symbollevels="1"><categories><category value="a" symbol="0" render="true" label="a"/><category value="b" symbol="1" render="true" label="b"/></categories><symbols><symbol type="fill" name="0" alpha="1">{a}</symbol><symbol type="fill" name="1" alpha="1">{b}</symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let mut report = Report::default();
    let s =
        read_style(&two(format!("{}{}", fill_at(5), line_at(5)), format!("{}{}", fill_at(0), line_at(3))), "Fields", &mut report).unwrap();
    assert!(noted(&report), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(Some(5)));
    // Categories past the classes kept aren't read: one there with its outline at a level of its
    // own sets none.
    let kept: String = (0..super::renderer::MAX_CLASSES).map(|i| format!(r#"<category value="v{i}" symbol="0" render="true"/>"#)).collect();
    let capped = format!(
        r#"<qgis version="4.2.3"><renderer-v2 type="categorizedSymbol" attr="kind" symbollevels="1"><categories>{kept}<category value="past" symbol="1" render="true"/></categories><symbols><symbol type="fill" name="0" alpha="1">{}{}</symbol><symbol type="fill" name="1" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
        fill_at(0),
        line_at(0),
        fill_at(0),
        line_at(7)
    );
    let mut report = Report::default();
    let s = read_style(&capped, "Fields", &mut report).unwrap();
    assert!(!noted(&report), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(None));
    // Outlines at two levels in one symbol (5, then 1): drawn once, at the last one's, said.
    let mut report = Report::default();
    let s = read_style(&qml("fill", &format!("{}{}{}", fill_at(2), line_at(5), line_at(1))), "Fields", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("in one symbol") && n.loss.is_some()), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(Some(1)));
    // A hidden outline after a shown one draws nothing over it: the shown one stays, unsaid.
    let mut report = Report::default();
    let hidden_at = |pass: u8| line_at(pass).replace("0,0,0,255", "0,0,0,0");
    let s = read_style(&qml("fill", &format!("{}{}{}", fill_at(2), line_at(5), hidden_at(1))), "Fields", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("in one symbol")), "{:?}", report.notes);
    assert_eq!(s.fill_outline_level, Some(Some(5)));
    // A casing and a core at one pass, or without levels: the core alone drawn, said; the same
    // outline twice says nothing.
    let core = |pass: u8| line_at(pass).replace("0,0,0,255", "255,0,0,255");
    for qml in
        [qml("fill", &format!("{}{}{}", fill_at(0), line_at(0), core(0))), qml_levels("fill", &format!("{}{}", line_at(0), core(0)), 0)]
    {
        let mut report = Report::default();
        read_style(&qml, "Fields", &mut report).unwrap();
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.text.contains("drawn as the last one") && n.loss == Some(rustgis_data::loss::LossCode::DroppedSymbolLayers)),
            "{:?}",
            report.notes
        );
    }
    let mut report = Report::default();
    read_style(&qml("fill", &format!("{}{}{}", fill_at(0), line_at(0), line_at(0))), "Fields", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("drawn as the last one")), "{:?}", report.notes);
    // Outlines that don't show, at two levels: nothing said.
    let clear = |pass: u8| outlined_at(pass).replace(r#""outline_color" value="0,0,0,255""#, r#""outline_color" value="0,0,0,0""#);
    let mut report = Report::default();
    read_style(&qml("fill", &format!("{}{}", clear(0), clear(1))), "Fields", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.text.contains("in one symbol")), "{:?}", report.notes);
    // Set by an expression: a lone fill kept at its level takes the symbol's colour; a hidden
    // outline an expression colours keeps its level, under the fill.
    let by = |name: &str, layer: String| {
        layer.replace(
            "</Option></layer>",
            &format!(
                r#"</Option><data_defined_properties><Option type="Map"><Option value="" type="QString" name="name"/><Option type="Map" name="properties"><Option type="Map" name="{name}"><Option value="true" type="bool" name="active"/><Option value="'red'" type="QString" name="expression"/><Option value="3" type="int" name="type"/></Option></Option><Option value="collection" type="QString" name="type"/></Option></data_defined_properties></layer>"#
            ),
        )
    };
    let s = read_style(&qml("fill", &by("fillColor", fill_at(2))), "Fields", &mut Report::default()).unwrap();
    assert_eq!(s.fill_layers.clone().unwrap_or_default().iter().map(|f| (f.level, f.color)).collect::<Vec<_>>(), [(Some(2), None)]);
    let hidden = line_at(1).replace("0,0,0,255", "0,0,0,0");
    let s = read_style(&qml("fill", &format!("{}{}", fill_at(2), hidden)), "Fields", &mut Report::default()).unwrap();
    assert_eq!(s.fill_outline_level, Some(None));
    let s = read_style(&qml("fill", &format!("{}{}", fill_at(2), by("outlineColor", hidden))), "Fields", &mut Report::default()).unwrap();
    assert_eq!(s.fill_outline_level, Some(Some(1)));
    // Fills with no pass are at 0, as QGIS reads them: drawn together, not one over the other.
    let s =
        read_style(&qml("fill", &hatch.replace(" pass=\"1\"", "").replace(" pass=\"2\"", "")), "Fields", &mut Report::default()).unwrap();
    assert_eq!(fill_levels(&s), vec![Some(0), Some(0)]);
    // Symbol levels switched off, said so: a style applied to a layer in levels turns them off.
    let s = read_style(&qml_levels("marker", &marker(0, "0,0,0,255", 3.0), 0), "Towns", &mut Report::default()).unwrap();
    assert_eq!(s.stroke_levels, Some(false));
    // Without symbol levels: nothing said.
    let mut report = Report::default();
    read_style(&qml_levels("fill", &hatch, 0), "Fields", &mut report).unwrap();
    assert!(!report.notes.iter().any(|n| n.loss.is_some()), "{:?}", report.notes);
}

/// A line symbol with more strokes, or a fill symbol with more fills, than a layer holds keeps
/// the bottom ones and says the rest with `dropped.symbol-layers`; one at the limit says nothing.
#[test]
fn symbol_layers_past_a_layers_limit_are_said_with_their_code() {
    let qml = |kind: &str, layers: &str| {
        format!(
            r#"<qgis version="4.2.3"><renderer-v2 type="singleSymbol"><symbols><symbol type="{kind}" name="0" alpha="1">{layers}</symbol></symbols></renderer-v2></qgis>"#
        )
    };
    let coded = |r: &Report| {
        r.notes.iter().filter(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedSymbolLayers)).map(|n| n.count).sum::<usize>()
    };
    let line = |i: usize| {
        format!(
            r#"<layer class="SimpleLine" enabled="1"><prop k="line_color" v="{},0,0,255"/><prop k="line_width" v="{}"/></layer>"#,
            i % 250,
            1 + i % 20
        )
    };
    let lines = |n: usize| (0..n).map(line).collect::<String>();
    let mut report = Report::default();
    let s = read_style(&qml("line", &lines(crate::symbology::MAX_STROKES + 1)), "Roads", &mut report).unwrap();
    assert_eq!(s.line_strokes.unwrap_or_default().len(), crate::symbology::MAX_STROKES);
    assert_eq!(coded(&report), 1, "{:?}", report.notes);
    let mut report = Report::default();
    read_style(&qml("line", &lines(crate::symbology::MAX_STROKES)), "Roads", &mut report).unwrap();
    assert_eq!(coded(&report), 0, "{:?}", report.notes);
    // Every layer counts, past the 64 a symbol reads too.
    let mut report = Report::default();
    read_style(&qml("line", &lines(70)), "Roads", &mut report).unwrap();
    assert!(report.notes.iter().any(|n| n.text.contains("line symbol layers past the first 64 (6 left out)")), "{:?}", report.notes);
    // A marker line's own symbol: its layers past 16 said too.
    let sub = |i: usize| {
        format!(
            r#"<layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" value="circle"/><Option name="color" value="{i},0,0,255"/></Option></layer>"#
        )
    };
    let marker_line = |n: usize| {
        format!(
            r#"<layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="interval" value="3"/></Option><symbol type="marker" name="@0@0" alpha="1">{}</symbol></layer>"#,
            (0..n).map(sub).collect::<String>()
        )
    };
    let past = |r: &Report| {
        r.notes.iter().any(|n| {
            n.text.contains("marker line symbol layers past the first 16 (1 left out)")
                && n.loss == Some(rustgis_data::loss::LossCode::DroppedSymbolLayers)
        })
    };
    let mut report = Report::default();
    read_style(&qml("line", &marker_line(crate::symbology::MAX_STROKES + 1)), "Roads", &mut report).unwrap();
    assert!(past(&report), "{:?}", report.notes);
    let mut report = Report::default();
    read_style(&qml("line", &marker_line(crate::symbology::MAX_STROKES)), "Roads", &mut report).unwrap();
    assert!(!past(&report), "{:?}", report.notes);
    let fill = |i: usize| {
        format!(
            r#"<layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" value="0,{i},0,255"/><Option name="style" value="horizontal"/><Option name="outline_style" value="no"/></Option></layer>"#
        )
    };
    let fills = |n: usize| (0..n).map(fill).collect::<String>();
    let mut report = Report::default();
    let s = read_style(&qml("fill", &fills(crate::fills::MAX_FILLS + 1)), "Fields", &mut report).unwrap();
    // The one left out sets nothing of the symbol's colour: it is that of the eight kept.
    let look = |s: &Style| match &s.renderer {
        Some(Renderer::Single(sym)) => (sym.fill, sym.stroke, sym.stroke_width),
        other => panic!("{other:?}"),
    };
    let eight = read_style(&qml("fill", &fills(crate::fills::MAX_FILLS)), "Fields", &mut Report::default()).unwrap();
    assert_eq!(look(&s), look(&eight));
    // An outline past them still counts: outlines aren't fills.
    let outline = r#"<layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="style" value="no"/><Option name="outline_color" value="0,0,255,255"/><Option name="outline_width" value="0.5"/></Option></layer>"#;
    let outlined =
        read_style(&qml("fill", &format!("{}{outline}", fills(crate::fills::MAX_FILLS + 1))), "Fields", &mut Report::default()).unwrap();
    assert_eq!(look(&outlined).0, look(&eight).0);
    assert_eq!(look(&outlined).1, Rgba::new(0, 0, 255, 255));
    assert_eq!(s.fill_layers.unwrap_or_default().len(), crate::fills::MAX_FILLS);
    assert_eq!(coded(&report), 1, "{:?}", report.notes);
    let mut report = Report::default();
    read_style(&qml("fill", &fills(crate::fills::MAX_FILLS)), "Fields", &mut report).unwrap();
    assert_eq!(coded(&report), 0, "{:?}", report.notes);
}

/// The redactor reads `<name>` as the start of a body, so a refusal names the root without brackets (#4220).
#[test]
fn a_file_that_is_not_qgis_says_its_root_whole() {
    let mut report = Report::default();
    let project = read_project("<Metadata/>", "", &mut report).err().unwrap_or_default();
    assert_eq!(project, "not a QGIS project (.qgs): its root element isn't qgis");
    let style = read_style("<Metadata/>", "L", &mut report).err().unwrap_or_default();
    assert_eq!(style, "not a QGIS layer style (.qml): its root element isn't qgis");
    for said in [&project, &style] {
        assert_eq!(&rustgis_data::diagnostics::redact(said), said);
    }
}

/// Issue #3527: `projectCrs` and `maplayer/srs` resolve embedded `<wkt>` (preferred) or `<proj4>`
/// when `<authid>` is QGIS-local (`USER:…`), blank, or unknown, and report parser errors when
/// neither works.
#[test]
fn embedded_crs_prefers_wkt_falls_back_to_proj4_and_reports_errors() {
    const WKT: &str = r#"PROJCS["Custom GK7",GEOGCS["Pulkovo 1942",DATUM["Pulkovo_1942",SPHEROID["Krassowsky 1940",6378245,298.3],TOWGS84[23.57,-140.95,-79.8,0,0.35,0.79,-0.22]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",39],PARAMETER["scale_factor",1],PARAMETER["false_easting",7500000],PARAMETER["false_northing",-1000000],UNIT["metre",1]]"#;
    const PROJ: &str = "+proj=tmerc +lat_0=0 +lon_0=39 +k=1 +x_0=7500000 +y_0=-1000000 +ellps=krass +towgs84=23.57,-140.95,-79.8,0,0.35,0.79,-0.22 +units=m +no_defs";
    const REORDERED_PROJ: &str = "+lat_0=0 +lon_0=39 +proj=tmerc +k=1 +x_0=7500000 +y_0=-1000000 +ellps=krass +towgs84=23.57,-140.95,-79.8,0,0.35,0.79,-0.22 +units=m +no_defs";
    const UNSHIFTED_PROJ: &str = "+proj=tmerc +lat_0=0 +lon_0=39 +k=1 +x_0=7500000 +y_0=-1000000 +ellps=krass +units=m +no_defs";

    let qgs = format!(
        r#"<qgis>
        <projectCrs><spatialrefsys><authid>USER:100001</authid><wkt>{WKT}</wkt><proj4>{PROJ}</proj4></spatialrefsys></projectCrs>
        <projectlayers>
          <maplayer type="raster"><id>l1</id><layername>ProjOnly</layername><provider>gdal</provider><datasource>a.asc</datasource>
            <srs><spatialrefsys><authid></authid><wkt></wkt><proj4>{REORDERED_PROJ}</proj4></spatialrefsys></srs>
          </maplayer>
          <maplayer type="raster"><id>l2</id><layername>BadWktGoodProj</layername><provider>gdal</provider><datasource>b.asc</datasource>
            <srs><spatialrefsys><authid>USER:100002</authid><wkt>garbage</wkt><proj4>{PROJ}</proj4></spatialrefsys></srs>
          </maplayer>
          <maplayer type="raster"><id>l3</id><layername>Unusable</layername><provider>gdal</provider><datasource>c.asc</datasource>
            <srs><spatialrefsys><authid>USER:100003</authid><wkt>bad wkt</wkt><proj4>bad proj</proj4></spatialrefsys></srs>
          </maplayer>
          <maplayer type="raster"><id>l4</id><layername>Unshifted</layername><provider>gdal</provider><datasource>d.asc</datasource>
            <srs><spatialrefsys><authid>USER:100004</authid><proj4>{UNSHIFTED_PROJ}</proj4></spatialrefsys></srs>
          </maplayer>
        </projectlayers></qgis>"#
    );
    let mut report = Report::default();
    let project = read_project(&qgs, "", &mut report).unwrap();
    // Map prefers WKT over PROJ4 and retains authid for notes.
    assert!(project.crs.as_deref().is_some_and(|c| c.contains("PROJCS[\"Custom GK7\"")), "{:?}", project.crs);
    assert_eq!(project.crs_authid.as_deref(), Some("USER:100001"));
    assert_eq!(project.crs_error, None);
    assert!(project.crs_notes.is_empty(), "{:?}", project.crs_notes);

    // Blank authid + reordered PROJ4 resolves cleanly.
    let l1 = &project.layers[0];
    assert!(l1.crs.as_deref().is_some_and(|c| c.starts_with("+proj=tmerc")));
    assert_eq!(l1.crs_authid, None);
    assert_eq!(l1.crs_error, None);
    assert!(l1.crs_notes.is_empty(), "{:?}", l1.crs_notes);

    // Garbage WKT falls back to valid PROJ4.
    let l2 = &project.layers[1];
    assert!(l2.crs.as_deref().is_some_and(|c| c.starts_with("+proj=tmerc")));
    assert_eq!(l2.crs_error, None);

    // Garbage WKT + garbage PROJ4 reports both definition kinds and parser errors.
    let l3 = &project.layers[2];
    assert_eq!(l3.crs, None);
    let err = l3.crs_error.as_deref().expect("error reported");
    assert!(err.contains("WKT:") && err.contains("PROJ:"), "{err}");

    // Unshifted non-WGS84 ellipsoid carries LossCode::ApproximatedDatum.
    let l4 = &project.layers[3];
    assert!(l4.crs.is_some());
    assert_eq!(l4.crs_notes.iter().map(|n| n.loss).collect::<Vec<_>>(), vec![Some(LossCode::ApproximatedDatum)]);
}

/// Issue #4859: an embedded WKT naming a vertical system for heights, a compound system's or one
/// written after the horizontal system, is read as its horizontal system with a
/// `dropped.vertical-crs` note beside any other (also on an accepted `<authid>` and on another
/// body's compound system); a system without one gives no such note.
#[test]
fn embedded_crs_says_its_vertical_system_is_dropped() {
    use rustgis_data::raster::{Crs, wkt::to_wkt};
    let utm = to_wkt(Crs::Epsg(32631)).unwrap();
    let vert_cs = r#"VERT_CS["NAVD88 height",VERT_DATUM["North American Vertical Datum 1988",2005],UNIT["metre",1],AXIS["Up",UP]]"#;
    let unshifted = r#"GEOGCS["g",DATUM["Unheard_Of",SPHEROID["Clarke 1880",6378249.145,293.465]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    let mars = r#"GEOGCS["Mars_2015_Ocentric",DATUM["D_Mars_2015",SPHEROID["Mars_2015",3396190.0,0]],PRIMEM["Reference_Meridian",0.0],UNIT["Degree",0.0174532925199433]]"#;
    let srs = |authid: &str, wkt: &str| format!("<srs><spatialrefsys><authid>{authid}</authid><wkt>{wkt}</wkt></spatialrefsys></srs>");
    let layers = [
        ("USER:100001", format!(r#"COMPD_CS["UTM 31N + NAVD88 height",{utm},{vert_cs}]"#)),
        ("USER:100001", format!("{utm},{vert_cs}")),
        ("USER:100001", format!(r#"COMPD_CS["g + NAVD88 height",{unshifted},{vert_cs}]"#)),
        ("USER:100001", utm.clone()),
        ("EPSG:32631", format!(r#"COMPD_CS["UTM 31N + NAVD88 height",{utm},{vert_cs}]"#)),
        ("EPSG:32631", utm.clone()),
        ("USER:100002", format!(r#"COMPD_CS["Mars + NAVD88 height",{mars},{vert_cs}]"#)),
    ]
    .iter()
    .enumerate()
    .map(|(i, (authid, wkt))| {
        format!(r#"<maplayer type="raster"><id>l{i}</id><layername>L{i}</layername><provider>gdal</provider><datasource>{i}.asc</datasource>{}</maplayer>"#, srs(authid, wkt))
    })
    .collect::<String>();
    let qgs = format!(
        r#"<qgis><projectCrs><spatialrefsys><authid>USER:100000</authid><wkt>COMPD_CS["c",{utm},{vert_cs}]</wkt></spatialrefsys></projectCrs><projectlayers>{layers}</projectlayers></qgis>"#
    );
    let mut report = Report::default();
    let project = read_project(&qgs, "", &mut report).unwrap();
    let codes = |notes: &[rustgis_data::loss::Note]| notes.iter().map(|n| n.loss).collect::<Vec<_>>();
    let vertical = Some(LossCode::DroppedVerticalCrs);
    assert_eq!(codes(&project.crs_notes), vec![vertical], "{:?}", project.crs_notes);
    assert!(project.crs_notes.iter().all(|n| n.contains("('NAVD88 height')")), "{:?}", project.crs_notes);
    let [compound, trailing, custom, clean, authid_compound, authid_clean, planetary] = &project.layers[..] else {
        panic!("{:?}", project.layers)
    };
    // The horizontal system is kept, read as before.
    for l in [compound, trailing, clean, authid_compound, authid_clean] {
        assert_eq!(l.crs.as_deref(), Some("EPSG:32631"), "{}", l.name);
        assert_eq!(l.crs_error, None, "{}", l.name);
    }
    assert_eq!(codes(&compound.crs_notes), vec![vertical]);
    // Written after the horizontal system it was refused before, falling back to nothing.
    assert_eq!(codes(&trailing.crs_notes), vec![vertical]);
    // Beside another loss, each keeps its own code.
    assert_eq!(codes(&custom.crs_notes), vec![Some(LossCode::ApproximatedDatum), vertical]);
    assert!(clean.crs_notes.is_empty(), "{:?}", clean.crs_notes);
    // An accepted authid with a compound WKT still notes the dropped vertical system; clean none.
    assert_eq!(codes(&authid_compound.crs_notes), vec![vertical], "{:?}", authid_compound.crs_notes);
    assert!(authid_clean.crs_notes.is_empty(), "{:?}", authid_clean.crs_notes);
    // Another body's compound system keeps its single vertical note without duplicating the body note.
    assert!(planetary.crs.is_some() && planetary.crs_error.is_none(), "{planetary:?}");
    assert_eq!(codes(&planetary.crs_notes), vec![vertical], "{:?}", planetary.crs_notes);

    // When `<wkt>` fails to build a transformer (or parse) and `<proj4>` succeeds as fallback,
    // any vertical system named in `<wkt>` is still reported.
    let bad_proj = r#"PROJCS["Unsupported",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Not_A_Real_Projection"],UNIT["metre",1]]"#;
    let fallback_qgs = format!(
        r#"<qgis><projectlayers><maplayer type="raster"><id>fb</id><layername>Fallback</layername><provider>gdal</provider><datasource>fb.asc</datasource>
        <srs><spatialrefsys><authid>USER:100003</authid><wkt>COMPD_CS["Bad + NAVD88",{bad_proj},{vert_cs}]</wkt><proj4>+proj=tmerc +lat_0=0 +lon_0=3 +k=0.9996 +x_0=500000 +y_0=0 +datum=WGS84 +units=m +no_defs</proj4></spatialrefsys></srs></maplayer></projectlayers></qgis>"#
    );
    let mut fb_report = Report::default();
    let fb_project = read_project(&fallback_qgs, "", &mut fb_report).unwrap();
    let fb = &fb_project.layers[0];
    assert!(fb.crs.as_deref().is_some_and(|c| c.starts_with("+proj=tmerc")), "{fb:?}");
    assert_eq!(fb.crs_error, None);
    assert_eq!(codes(&fb.crs_notes), vec![vertical], "{:?}", fb.crs_notes);
}

#[test]
fn report_lost_notified_deduplicates_listed_and_overflow_entries() {
    let mut report = Report::default();
    report.lost_notified("Grid", NoteKind::Skipped, LossCode::DroppedVerticalCrs, "dropped");
    assert_eq!(report.notes.len(), 1);
    assert_eq!(report.notes[0].count, 1);
    assert_eq!(report.unnotified_count(0), 0);

    // Fill the report to its cap, then add one already-notified overflow loss and one unnotified
    // overflow loss of the same kind and code: both go into the closing entry, whose text updates,
    // while `unnotified_count` excludes only the already-notified one.
    for i in 1..MAX_NOTES {
        report.approximated("Fill", format!("note {i}"));
    }
    report.lost_notified("GridOverflow", NoteKind::Skipped, LossCode::DroppedVerticalCrs, "dropped 1");
    let closing = report.notes.len() - 1;
    assert_eq!(report.notes[closing].layer, "");
    assert_eq!(report.notes[closing].count, 1);
    assert_eq!(report.unnotified_count(closing), 0);

    report.lost("OtherOverflow", NoteKind::Skipped, LossCode::DroppedVerticalCrs, "dropped 2");
    assert_eq!(report.notes[closing].count, 2);
    assert_eq!(report.unnotified_count(closing), 1);
}

#[test]
fn rule_values_past_the_classes_kept_are_noted() {
    // 3,000 rules of two values each: 6,000 values, past the 4,096 classes kept.
    let rules: String = (0..3000).map(|i| format!(r#"<rule filter="&quot;kind&quot; IN ('a{i}', 'b{i}')" symbol="0"/>"#)).collect();
    let qml = format!(
        r#"<qgis><renderer-v2 type="RuleRenderer"><rules key="r">{rules}</rules><symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#
    );
    let mut report = Report::default();
    let s = read_style(&qml, "points", &mut report).unwrap();
    assert!(matches!(&s.renderer, Some(Renderer::Unique { field, .. }) if field == "kind"), "{:?}", s.renderer);
    let past = 6000 - renderer::MAX_CLASSES;
    let note = report.notes.iter().find(|n| n.text.contains("rule values past the first"));
    assert!(note.is_some_and(|n| n.text.contains(&format!("{past} rule values"))), "{:?}", report.notes);
    assert_eq!(note.and_then(|n| n.loss), Some(rustgis_data::loss::LossCode::DroppedOverLimit), "{:?}", report.notes);
    // Within the classes kept, nothing is said.
    let qml = r#"<qgis><renderer-v2 type="RuleRenderer"><rules key="r"><rule filter="&quot;kind&quot; IN ('a', 'b')" symbol="0"/></rules>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2></qgis>"#;
    let mut report = Report::default();
    read_style(qml, "points", &mut report).unwrap();
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// A rule-based renderer with the rules `rules` and one marker symbol, `0`, as QGIS writes it.
fn rule_renderer(rules: &str) -> String {
    format!(
        r#"<renderer-v2 type="RuleRenderer" symbollevels="0" enableorderby="0" forceraster="0"><rules key="{{root}}">{rules}</rules>
        <symbols><symbol type="marker" name="0" alpha="1"><layer class="SimpleMarker" enabled="1" pass="0"><Option type="Map">
        <Option type="QString" name="color" value="0,0,255,255"/><Option type="QString" name="name" value="circle"/>
        <Option type="QString" name="size" value="4"/></Option></layer></symbol></symbols></renderer-v2>"#
    )
}

#[test]
fn rules_none_of_which_draws_draw_nothing() {
    let hidden = Renderer::Single(symbol::hidden());
    // Every rule switched off (#4608), a switched-off rule with a rule under it, a rule with no
    // symbol, and no rule: QGIS draws no feature, and neither does RustGIS, with nothing to say.
    for rules in [
        r#"<rule key="{r1}" symbol="0" active="0" label="off"/>"#,
        r#"<rule key="{r1}" active="0"><rule key="{r2}" filter="TRUE" symbol="0"/></rule>"#,
        r#"<rule key="{r1}" filter="TRUE" label="no symbol"/>"#,
        "",
    ] {
        let qml = format!(r#"<qgis version="3.34.0">{}</qgis>"#, rule_renderer(rules));
        let mut report = Report::default();
        let s = read_style(&qml, "pts", &mut report).unwrap();
        assert_eq!(s.renderer.as_ref(), Some(&hidden), "{rules}");
        assert!(report.notes.is_empty(), "{rules}: {:?}", report.notes);
        // The layer's own symbol goes, as with QGIS's null renderer.
        let mut l = rule_points(&[("a", 1, "p")]);
        assert_ne!(l.renderer, hidden);
        s.apply(&mut l);
        assert_eq!(l.renderer, hidden, "{rules}");
        // A polygon layer raised before lies flat: nothing of it is drawn.
        let mut l = crate::Layer::new(1, rustgis_data::Dataset::new("p", rustgis_data::GeometryType::Polygon, Vec::new()));
        l.extrusion = Some(crate::effects::Extrusion::default());
        s.apply(&mut l);
        assert!(l.extrusion.is_none() && l.renderer == hidden, "{rules}");
    }
    // One rule that draws beside one switched off: its symbol.
    let qml = format!(
        r#"<qgis version="3.34.0">{}</qgis>"#,
        rule_renderer(r#"<rule key="{r1}" symbol="0" active="0"/><rule key="{r2}" symbol="0"/>"#)
    );
    let s = read_style(&qml, "pts", &mut Report::default()).unwrap();
    assert!(matches!(s.renderer, Some(Renderer::Single(sym)) if sym.fill == Rgba::rgb(0, 0, 255)), "{:?}", s.renderer);
    // Rules nested deeper than RustGIS reads, left out and said: one of them may draw, so nothing
    // is hidden on their account.
    let deep = format!("{}{}", r#"<rule filter="TRUE">"#.repeat(40) + r#"<rule filter="TRUE" symbol="0"/>"#, "</rule>".repeat(40));
    let mut report = Report::default();
    let s = read_style(&format!(r#"<qgis version="3.34.0">{}</qgis>"#, rule_renderer(&deep)), "pts", &mut report).unwrap();
    assert_ne!(s.renderer.as_ref(), Some(&hidden));
    assert!(report.notes.iter().any(|n| n.text.contains("nested more than 32 deep")), "{:?}", report.notes);
}

#[test]
fn a_cluster_or_displacement_round_a_renderer_that_draws_nothing_groups_nothing() {
    let hidden = Renderer::Single(symbol::hidden());
    let centre = r#"<symbol type="marker" name="centerSymbol" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map">
        <Option type="QString" name="color" value="255,0,0,255"/></Option></layer></symbol>"#;
    let off = rule_renderer(r#"<rule key="{r1}" symbol="0" active="0" label="off"/>"#);
    // Categories by an expression that doesn't read, none switched on: every feature drawn as
    // nothing, said.
    let categories = r#"<renderer-v2 type="categorizedSymbol" attr=""><categories><category value="a" symbol="0" render="false"/></categories>
        <symbols><symbol type="marker" name="0"><layer class="SimpleMarker" enabled="1"/></symbol></symbols></renderer-v2>"#;
    for wrapper in ["pointCluster", "pointDisplacement"] {
        for inner in [off.as_str(), r#"<renderer-v2 type="nullSymbol"/>"#, categories] {
            let qml = format!(
                r#"<qgis version="3.34.0"><renderer-v2 type="{wrapper}" tolerance="10" toleranceUnit="MM">{inner}{centre}</renderer-v2></qgis>"#
            );
            let mut report = Report::default();
            let s = read_style(&qml, "pts", &mut report).unwrap();
            assert!(s.cluster.is_none() && s.displacement.is_none() && s.grouping_notes.is_empty(), "{wrapper}: {:?}", s.grouping_notes);
            assert_eq!(s.renderer.as_ref(), Some(&hidden), "{wrapper}");
            let said = if inner == categories {
                vec![
                    "its classes by the expression ``, empty or too long to read: every feature drawn as nothing: no category is drawn"
                        .to_string(),
                ]
            } else {
                Vec::new()
            };
            assert_eq!(report.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>(), said, "{wrapper}");
            // A layer grouped before is grouped no more: it draws nothing.
            let mut l = rule_points(&[("a", 1, "p"), ("a", 2, "q")]);
            l.aggregation = Some(crate::effects::Aggregation {
                cluster: Some(crate::effects::Cluster::default()),
                ..crate::effects::Aggregation::bins(true, 24.0)
            });
            s.apply(&mut l);
            assert!(l.clusters().is_none() && l.renderer == hidden, "{wrapper}: {:?}", l.aggregation);
        }
        // Round a rule that draws, it groups as before.
        let on = rule_renderer(r#"<rule key="{r1}" symbol="0"/>"#);
        let qml = format!(
            r#"<qgis version="3.34.0"><renderer-v2 type="{wrapper}" tolerance="10" toleranceUnit="MM">{on}{centre}</renderer-v2></qgis>"#
        );
        let s = read_style(&qml, "pts", &mut Report::default()).unwrap();
        let cluster = wrapper == "pointCluster";
        assert_eq!((s.cluster.is_some(), s.displacement.is_some()), (cluster, !cluster), "{wrapper}");
    }
}

#[test]
fn a_shadow_left_out_is_said_only_to_be_left_out() {
    use rustgis_data::loss::LossCode;
    let on = r#"<Option type="Map"><Option name="enabled" value="1"/></Option>"#;
    // A stack with a drop shadow (and `more` effects before it) over its symbols.
    let stack = |shadow: &str, more: &str| {
        format!(
            r#"<effect enabled="1" type="effectStack">{more}<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/>{shadow}</Option></effect><effect type="drawSource">{on}</effect></effect>"#
        )
    };
    // Blended normally, as RustGIS draws a shadow; with no mode, QGIS's multiply, which it doesn't.
    let normal = stack(r#"<Option name="blend_mode" value="0"/>"#, "");
    let multiply = stack("", "");
    let marker = r#"<symbols><symbol type="marker" name="0" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"/></layer></symbol></symbols>"#;
    let qml = |outer: &str, inner: &str| {
        format!(
            r#"<qgis version="3.34.0"><renderer-v2 type="pointCluster" tolerance="3" toleranceUnit="MM">{outer}<renderer-v2 type="singleSymbol">{inner}{marker}</renderer-v2></renderer-v2></qgis>"#
        )
    };
    let read = |outer: &str, inner: &str| {
        let mut report = Report::default();
        let s = read_style(&qml(outer, inner), "pts", &mut report).unwrap();
        let coded: Vec<(LossCode, String)> = report.notes.iter().filter_map(|n| Some((n.loss?, n.text.clone()))).collect();
        (s, coded)
    };
    let left_out = (LossCode::DroppedStyleEffect, "a shadow or glow of the renderer inside another renderer that has its own".to_string());
    let blending = (LossCode::ApproximatedStyleEffect, "drop shadows' blending modes, drawn as RustGIS blends them".to_string());
    // The outer shadow drawn as it is, the inner one left out (#4608): only that it is left out.
    let (s, coded) = read(&normal, &multiply);
    assert_eq!(coded, std::slice::from_ref(&left_out));
    assert!(s.shadow.flatten().is_some());
    // The outer one alone: nothing said.
    assert_eq!(read(&normal, "").1, []);
    // The inner one alone is drawn: how, said.
    assert_eq!(read("", &multiply).1, [blending]);
    // What the inner stack holds that RustGIS draws none of is left out too, and said.
    let (_, coded) =
        read(&normal, &stack("", r#"<effect type="innerShadow"><Option type="Map"><Option name="enabled" value="1"/></Option></effect>"#));
    assert_eq!(coded, [(LossCode::DroppedStyleEffect, "draw effects RustGIS hasn't: inner shadows".to_string()), left_out.clone()]);
    // Of an inner shadow and glow, the glow is taken and the shadow left out: how the glow is
    // drawn (as QGIS draws it here, nothing to say), not how the shadow would be.
    let glow = r#"<effect type="outerGlow"><Option type="Map"><Option name="enabled" value="1"/></Option></effect>"#;
    let (s, coded) = read(&normal, &stack("", glow));
    assert!(s.glow.flatten().is_some());
    assert_eq!(coded, std::slice::from_ref(&left_out));
    // The one left out drawn over the symbols, the one taken under them: nothing said of drawing
    // over them, nor the other way round (the wrapper's glow, the inner shadow taken).
    let shadow_fx = r#"<effect type="dropShadow"><Option type="Map"><Option name="enabled" value="1"/><Option name="blend_mode" value="0"/></Option></effect>"#;
    let source = format!(r#"<effect type="drawSource">{on}</effect>"#);
    let inner = format!(r#"<effect enabled="1" type="effectStack">{glow}{source}{shadow_fx}</effect>"#);
    let (s, coded) = read(&normal, &inner);
    assert!(s.glow.flatten().is_some());
    assert_eq!(coded, std::slice::from_ref(&left_out));
    // The one taken drawn over the symbols: said.
    let inner = format!(r#"<effect enabled="1" type="effectStack">{source}{glow}{shadow_fx}</effect>"#);
    let over = (LossCode::ApproximatedStyleEffect, "drop shadows and outer glows drawn over its symbols, drawn under them".to_string());
    assert_eq!(read(&normal, &inner).1, [over, left_out.clone()]);
    let outer_glow = format!(r#"<effect enabled="1" type="effectStack">{glow}{source}</effect>"#);
    let inner = format!(r#"<effect enabled="1" type="effectStack">{shadow_fx}{source}{glow}</effect>"#);
    let (s, coded) = read(&outer_glow, &inner);
    assert!(s.shadow.flatten().is_some());
    assert_eq!(coded, std::slice::from_ref(&left_out));
    // An inner stack with no Source effect, both of its kinds the wrapper's: only left out. Taken,
    // it is said to be drawn with its symbols.
    let both = format!(r#"<effect enabled="1" type="effectStack">{shadow_fx}{glow}{source}</effect>"#);
    let no_source = format!(r#"<effect enabled="1" type="effectStack">{shadow_fx}{glow}</effect>"#);
    assert_eq!(read(&both, &no_source).1, std::slice::from_ref(&left_out));
    let without = (
        LossCode::ApproximatedStyleEffect,
        "a shadow or glow drawn without its symbols (no Source effect with it), drawn with them".to_string(),
    );
    assert_eq!(read("", &no_source).1, [without]);
}

/// QGIS's inverted polygon and merged feature renderers (written by QGIS 4.4.0) become Fill
/// outside and Merge features, drawn by the renderer inside them; "Merge polygons before
/// rendering" merges too, a merged feature renderer around an inverted one fills outside the
/// merged polygons, and an inverted one around a merged one draws nothing, as QGIS draws them. A
/// layer that can't take them draws with the renderer inside, said.
#[test]
fn inverted_polygon_and_merged_feature_renderers_fill_outside_and_merge() {
    use rustgis_data::GeometryType as G;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let read = |name: &str, layer: &str| {
        let mut report = Report::default();
        let s = read_style(&std::fs::read_to_string(dir.join(format!("renderer-{name}.qml"))).unwrap(), layer, &mut report).unwrap();
        (s, report)
    };
    let texts = |r: &Report| r.notes.iter().map(|n| n.text.clone()).collect::<Vec<_>>();
    use rustgis_data::loss::LossCode::{ApproximatedMergedFeatures as Merged, ApproximatedPolygonsInverted as Inverted};
    let codes = |r: &Report| r.notes.iter().map(|n| n.loss).collect::<Vec<_>>();
    let layer_of = |kind: G| crate::Layer::new(1, rustgis_data::Dataset::new("p", kind, Vec::new()));
    for (name, merged, inverted) in [
        ("invertedPolygonRenderer", false, true),
        ("invertedPolygonRenderer-merged-first", false, true),
        ("invertedPolygonRenderer-categorizedSymbol", false, true),
        ("mergedFeatureRenderer", true, false),
        ("mergedFeatureRenderer-categorizedSymbol", true, false),
        ("mergedFeatureRenderer-invertedPolygonRenderer", true, true),
    ] {
        let (s, report) = read(name, "polygons");
        assert_eq!((s.merged, s.inverted), (merged, inverted), "{name}");
        assert!(report.notes.is_empty(), "{name}: {:?}", report.notes);
        assert_eq!(s.merged_first, name.ends_with("merged-first"), "{name}");
        let mut l = layer_of(G::Polygon);
        s.apply(&mut l);
        assert_eq!((l.merged, l.inverted), (merged || s.merged_first, inverted), "{name}");
        let classes = matches!(s.renderer, Some(crate::Renderer::Unique { .. }));
        assert_eq!(classes, name.ends_with("categorizedSymbol"), "{name}: {:?}", s.renderer);
        let mut report = Report::default();
        s.check_merged(&l, "polygons", &mut report);
        assert!(report.notes.is_empty(), "{name}: {:?}", report.notes);
    }

    // Lines merge, and aren't filled outside: said.
    let (s, report) = read("mergedFeatureRenderer-lines", "lines");
    assert!(s.merged && !s.inverted && report.notes.is_empty(), "{:?}", report.notes);
    let mut lines = layer_of(G::Polyline);
    s.apply(&mut lines);
    assert!(lines.merged);
    let (s, _) = read("invertedPolygonRenderer-merged-first", "lines");
    let mut lines = layer_of(G::Polyline);
    s.apply(&mut lines);
    assert!(!lines.inverted && !lines.merged, "its merge goes with the fill");
    let mut report = Report::default();
    s.check_merged(&lines, "lines", &mut report);
    assert_eq!(
        texts(&report),
        ["its inverted polygon renderer (its polygons merged first), which fills only around polygons: drawn by the renderer inside it"]
    );
    assert_eq!(codes(&report), [Some(Inverted)]);
    // Points merge nothing.
    let (s, _) = read("mergedFeatureRenderer", "points");
    let mut points = layer_of(G::Point);
    s.apply(&mut points);
    assert!(!points.merged);
    let mut report = Report::default();
    s.check_merged(&points, "points", &mut report);
    assert_eq!(texts(&report), ["its merged feature renderer, which merges only lines and polygons: drawn by the renderer inside it"]);
    assert_eq!(codes(&report), [Some(Merged)]);
    // A graphics layer takes neither.
    let (s, _) = read("mergedFeatureRenderer-invertedPolygonRenderer", "polygons");
    let mut graphics = layer_of(G::Polygon);
    graphics.graphics = true;
    s.apply(&mut graphics);
    assert!(!graphics.merged && !graphics.inverted);
    let mut report = Report::default();
    s.check_merged(&graphics, "graphics", &mut report);
    assert_eq!(codes(&report), [Some(Inverted), Some(Merged)], "{:?}", report.notes);
    assert!(report.notes.iter().all(|n| n.text.ends_with(": each graphic keeps its own symbol")), "{:?}", report.notes);

    // Kept on a layer styled feature by feature, drawn apart: said with its loss code.
    let mut l = layer_of(G::Polygon);
    s.apply(&mut l);
    l.extrusion = Some(crate::effects::Extrusion { height: 8.0, ..Default::default() });
    let mut report = Report::default();
    s.check_merged(&l, "polygons", &mut report);
    assert!(l.merged && l.inverted);
    assert_eq!(codes(&report), [Some(Inverted), Some(Merged)]);
    assert!(report.notes.iter().all(|n| n.text.contains("an extruded layer stands each feature up")), "{:?}", report.notes);
    assert!(report.notes[1].text.starts_with("its merged feature renderer, kept, its features drawn apart"), "{:?}", report.notes);
    // Merged by "Merge polygons before rendering" alone: said as that, not as a merged feature renderer.
    let (s, _) = read("invertedPolygonRenderer-merged-first", "polygons");
    let mut l = layer_of(G::Polygon);
    s.apply(&mut l);
    l.extrusion = Some(crate::effects::Extrusion { height: 8.0, ..Default::default() });
    let mut report = Report::default();
    s.check_merged(&l, "polygons", &mut report);
    assert_eq!(codes(&report), [Some(Inverted), Some(Merged)]);
    assert!(
        report.notes[1].text.starts_with("its inverted polygon renderer's Merge polygons before rendering, kept, its polygons drawn apart"),
        "{:?}",
        report.notes
    );

    // An inverted polygon renderer around a merged feature renderer draws nothing, as in QGIS.
    let (s, report) = read("invertedPolygonRenderer-mergedFeatureRenderer", "polygons");
    assert!(s.draws_nothing && !s.merged && !s.inverted && !s.merged_first);
    assert!(report.notes.is_empty(), "said where applied: {:?}", report.notes);
    let mut l = layer_of(G::Polygon);
    s.apply(&mut l);
    let mut report = Report::default();
    s.check_merged(&l, "polygons", &mut report);
    assert_eq!(
        texts(&report),
        ["its merged feature renderer inside an inverted polygon renderer, which QGIS draws as nothing: nor does RustGIS"]
    );
    // The layer's own expressions don't paint it either.
    assert_eq!(s.symbol_by, Some(crate::symbol_by::SymbolBy::default()));
    // A graphics layer keeps drawing each graphic's own symbol: said so.
    let mut graphics = layer_of(G::Polygon);
    graphics.graphics = true;
    s.apply(&mut graphics);
    let mut report = Report::default();
    s.check_merged(&graphics, "graphics", &mut report);
    assert_eq!(
        texts(&report),
        ["its merged feature renderer inside an inverted polygon renderer, which QGIS draws as nothing: each graphic keeps its own symbol"]
    );
    assert_eq!(codes(&report), [Some(Inverted)]);

    // A style without either replaces a layer's merge and fill, as QGIS's renderer replaces them.
    let (s, _) = read("singleSymbol", "polygons");
    let mut l = layer_of(G::Polygon);
    (l.merged, l.inverted) = (true, true);
    s.apply(&mut l);
    assert!(!l.merged && !l.inverted);
    assert_eq!(
        s.own_merge_replaced((true, true), &l).as_deref(),
        Some("the layer's Merge features and Fill outside, turned off: the style's renderer has neither")
    );
    assert_eq!(s.own_merge_replaced((false, false), &l), None);

    // A wrapper with no renderer inside it draws as the layer did, said.
    let mut report = Report::default();
    let s = read_style(r#"<qgis><renderer-v2 type="invertedPolygonRenderer" preprocessing="0"/></qgis>"#, "polygons", &mut report).unwrap();
    assert!(s.renderer.is_none() && !s.inverted);
    assert_eq!(texts(&report), ["its inverted polygon renderer, which has no renderer inside it to draw with"]);
    assert_eq!(codes(&report), [Some(Inverted)]);
    let mut report = Report::default();
    let s = read_style(r#"<qgis><renderer-v2 type="mergedFeatureRenderer"/></qgis>"#, "polygons", &mut report).unwrap();
    assert!(s.renderer.is_none() && !s.merged);
    assert_eq!(texts(&report), ["its merged feature renderer, which has no renderer inside it to draw with"]);
    assert_eq!(codes(&report), [Some(Merged)]);
    // One whose renderer inside reads as none (a single symbol without its symbol): said too.
    let mut report = Report::default();
    let xml = r#"<qgis><renderer-v2 type="invertedPolygonRenderer"><renderer-v2 type="singleSymbol"/></renderer-v2></qgis>"#;
    let s = read_style(xml, "polygons", &mut report).unwrap();
    assert!(s.renderer.is_none());
    assert_eq!(texts(&report), ["its inverted polygon renderer, whose renderer inside it has nothing to draw with"]);
    assert_eq!(codes(&report), [Some(Inverted)]);
    // Around a heat map, the heat map is drawn: said as that.
    let mut report = Report::default();
    let xml = r#"<qgis><renderer-v2 type="mergedFeatureRenderer"><renderer-v2 type="heatmapRenderer" radius="10"/></renderer-v2></qgis>"#;
    let s = read_style(xml, "points", &mut report).unwrap();
    assert!(s.heat.is_some(), "{:?}", report.notes);
    let said = texts(&report);
    assert!(said.iter().any(|t| t == "its merged feature renderer, around a heat map renderer: the heat map drawn without it"), "{said:?}");
}

/// Label rules past the first 64 a QGIS style holds are left out as a coded loss, so `--strict`,
/// Python and MCP see it; a style within the cap says nothing of it (#4599).
#[test]
fn label_rules_past_the_cap_are_a_coded_loss() {
    let qml = |n: usize| {
        let rules: String = (0..n)
            .map(|i| format!(r#"<rule key="r{i}" filter="&quot;kind&quot; = 'k{i}'" description="Rule {i}"><settings><text-style fieldName="name" fontSize="9"/></settings></rule>"#))
            .collect();
        format!(
            r#"<qgis version="3.40.0" labelsEnabled="1"><labeling type="rule-based"><rules key="root">{rules}</rules></labeling></qgis>"#
        )
    };
    let past = |n: usize| {
        let mut report = Report::default();
        read_style(&qml(n), "points", &mut report).unwrap();
        report.notes.iter().filter(|n| n.text.contains("label rules past")).map(|n| (n.text.clone(), n.loss)).collect::<Vec<_>>()
    };
    assert_eq!(past(65), [("label rules past the first 64".to_string(), Some(rustgis_data::loss::LossCode::DroppedOverLimit))]);
    assert_eq!(past(64), []);
    // Rules past the 256 read or nested more than 32 deep are also coded `dropped.over-limit`;
    // within 32 deep gives none.
    let nested = |depth: usize| {
        let deep = format!(
            r#"{}<rule key="leaf"><settings><text-style fieldName="name" fontSize="9"/></settings></rule>{}"#,
            r#"<rule key="n">"#.repeat(depth),
            "</rule>".repeat(depth),
        );
        let xml = format!(
            r#"<qgis version="3.40.0" labelsEnabled="1"><labeling type="rule-based"><rules key="root">{deep}</rules></labeling></qgis>"#
        );
        let mut report = Report::default();
        read_style(&xml, "points", &mut report).unwrap();
        report.notes.iter().filter(|n| n.text.contains("nested more than 32 deep")).map(|n| (n.text.clone(), n.loss)).collect::<Vec<_>>()
    };
    assert_eq!(
        nested(33),
        [(
            "1 of its label rules, past the 256 RustGIS reads or nested more than 32 deep".to_string(),
            Some(rustgis_data::loss::LossCode::DroppedOverLimit),
        )]
    );
    assert_eq!(nested(32), []);
}

/// QGIS's size and number assistants scale a field's or an expression's values as QGIS 4.4.0's
/// `QgsSizeScaleTransformer` and `QgsGenericNumericTransformer` do, rather than drawing the values
/// themselves: as a size by the field's range where RustGIS sizes alike, else as an expression.
#[test]
fn an_assistants_scaling_carries_over() {
    use crate::symbol_by::{SizeBy, SizeScaling};
    let number = |k: &str, v: &str| format!(r#"<Option name="{k}" type="double" value="{v}"/>"#);
    let range = |none: &str, exponent: &str, kind: &str, more: &str| {
        let numbers: String =
            [("exponent", exponent), ("maxSize", "11"), ("maxValue", "110"), ("minSize", "1"), ("minValue", "10"), ("nullSize", none)]
                .iter()
                .map(|(k, v)| number(k, v))
                .collect();
        format!(
            r#"<Option name="transformer" type="Map"><Option name="d" type="Map">{numbers}{more}<Option name="scaleType" type="int" value="{kind}"/></Option><Option name="t" type="int" value="1"/></Option>"#
        )
    };
    let field = r#"<Option name="field" type="QString" value="pop"/><Option name="type" type="int" value="2"/>"#;
    let expression = r#"<Option name="expression" type="QString" value="&quot;pop&quot; * 2"/><Option name="type" type="int" value="3"/>"#;
    let read = |kind: &str, name: &str, source: &str, assistant: &str| {
        let (class, settings) = match kind {
            "line" => (
                "SimpleLine",
                r#"<Option name="line_color" value="9,9,9,255"/><Option name="line_width" value="3"/><Option name="line_width_unit" value="MM"/>"#,
            ),
            _ => ("SimpleMarker", r#"<Option name="size" value="3"/><Option name="size_unit" value="MM"/>"#),
        };
        let text = format!(
            r#"<qgis version="4.4.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="{kind}" name="0" alpha="1"><layer class="{class}" enabled="1">
            <Option type="Map">{settings}</Option><data_defined_properties><Option type="Map"><Option name="properties" type="Map">
            <Option name="{name}" type="Map"><Option name="active" type="bool" value="true"/>{source}{assistant}</Option>
            </Option></Option></data_defined_properties></layer></symbol></symbols></renderer-v2></qgis>"#
        );
        let mut report = Report::default();
        let style = read_style(&text, "points", &mut report).unwrap();
        let g = if kind == "line" { rustgis_data::GeometryType::Polyline } else { rustgis_data::GeometryType::Point };
        let mut ds = rustgis_data::Dataset::new("points", g, vec![rustgis_data::Field::new("pop", rustgis_data::FieldType::Double)]);
        for v in [Some(5.0), Some(35.0), Some(60.0), Some(200.0), None] {
            ds.push(None, vec![v.map_or(rustgis_data::Value::Null, rustgis_data::Value::Float)]);
        }
        let mut l = crate::Layer::new(1, ds);
        style.apply(&mut l);
        (l, report)
    };
    let mm = |l: &crate::Layer| -> Vec<f64> {
        let s = l.styler(None);
        let line = l.geometry_type() == rustgis_data::GeometryType::Polyline;
        (0..5).map(|r| s.symbol(r)).map(|s| f64::from(if line { s.stroke_width } else { s.size }) * 25.4 / 96.0).collect()
    };
    let close = |got: &[f64], want: &[f64]| {
        assert!(got.len() == want.len() && got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-4), "{got:?} not {want:?}");
    };
    // By area, a feature of no value at the marker's own size: Proportional Symbols.
    let (l, report) = read("marker", "size", field, &range("3", "0.5", "1", ""));
    assert!(
        matches!(&l.renderer, crate::Renderer::Proportional { field, .. } if field == "pop") && l.symbol_by.is_empty(),
        "{:?}",
        l.renderer
    );
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    close(&mm(&l), &[1.0, 6.0, 8.071_067_8, 11.0, 3.0]);
    // Another size for no value, Flannery's curve, an exponent of its own and an expression.
    let (l, _) = read("marker", "size", field, &range("0", "0.5", "1", ""));
    close(&mm(&l), &[1.0, 6.0, 8.071_067_8, 11.0, 0.0]);
    let (l, _) = read("marker", "size", field, &range("3", "0.57", "2", ""));
    close(&mm(&l), &[1.0, 5.537_595_8, 7.736_167_9, 11.0, 3.0]);
    let (l, _) = read("marker", "size", field, &range("3", "0.7", "3", ""));
    close(&mm(&l), &[1.0, 4.789_291_4, 7.155_722_1, 11.0, 3.0]);
    // Scaling by area or Flannery's takes the exponent written, 1 when none is; a linear one doesn't.
    for (kind, exponent, sizes) in
        [("1", "2", [1.0, 1.625, 3.5, 11.0, 3.0]), ("2", "0.5", [1.0, 6.0, 8.071_067_8, 11.0, 3.0]), ("0", "2", [1.0, 3.5, 6.0, 11.0, 3.0])]
    {
        close(&mm(&read("marker", "size", field, &range("3", exponent, kind, "")).0), &sizes);
    }
    let bare = range("3", "0.5", "1", "").replace(&number("exponent", "0.5"), "");
    close(&mm(&read("marker", "size", field, &bare).0), &[1.0, 3.5, 6.0, 11.0, 3.0]);
    let (l, report) = read("marker", "size", expression, &range("3", "1", "0", ""));
    assert!(matches!(l.renderer, crate::Renderer::Single(_)) && report.notes.is_empty(), "{:?}", report.notes);
    close(&mm(&l), &[1.0, 7.0, 11.0, 11.0, 3.0]);
    // A line's widths.
    let (l, report) = read("line", "outlineWidth", field, &range("3", "1", "0", ""));
    assert_eq!(
        l.size_by.as_ref().map(|s: &SizeBy| (s.field.as_str(), s.min, s.max, s.scaling)),
        Some(("pop", 10.0, 110.0, SizeScaling::Radius))
    );
    assert!(l.symbol_by.is_empty() && report.notes.is_empty(), "{:?}", report.notes);
    close(&mm(&l), &[1.0, 3.5, 6.0, 11.0, 3.0]);
    // A curve drawn by hand isn't followed: said. A straight one is no curve.
    let curve = |y: &str| {
        format!(
            r#"<Option name="curve" type="Map"><Option name="x" type="QString" value="0,0.5,1"/><Option name="y" type="QString" value="{y}"/></Option>"#
        )
    };
    let (l, report) = read("marker", "size", field, &range("3", "0.5", "1", &curve("0,0.2,1")));
    close(&mm(&l), &[1.0, 6.0, 8.071_067_8, 11.0, 3.0]);
    assert!(report.notes.iter().any(|n| n.text.contains("curves drawn by hand")), "{:?}", report.notes);
    let (l, report) = read("marker", "size", field, &range("3", "0.5", "1", &curve("0,0.5,1")));
    assert!(matches!(l.renderer, crate::Renderer::Proportional { .. }) && report.notes.is_empty(), "{:?}", report.notes);
    // A field's name too long for a layer's size by field comes in as the expression.
    let long = field.replace("pop", &"p".repeat(257));
    let (l, _) = read("marker", "size", &long, &range("3", "0.5", "1", ""));
    assert!(matches!(l.renderer, crate::Renderer::Single(_)) && l.symbol_by.size.is_some(), "{:?}", l.renderer);
    // On the diagonal but short of its ends, QGIS bends the values past them; of one point it doesn't.
    for (x, y, bent) in [
        ("0.2,0.8", "0.2,0.8", true),
        ("0,0.8", "0,0.8", true),
        ("0,1", "0,1", false),
        ("0.5", "0.2", false),
        ("0.5", "0.2,0.6,0.7", false),
        ("0,1", "0.5", false),
        ("", "", false),
    ] {
        let curve = curve("Y").replace("0,0.5,1", x).replace('Y', y);
        let (_, report) = read("marker", "size", field, &range("3", "0.5", "1", &curve));
        assert_eq!(report.notes.iter().any(|n| n.text.contains("curves drawn by hand")), bent, "{x:?} {y:?}: {:?}", report.notes);
    }
    // No range: every value at the first size.
    let (l, _) = read("marker", "size", field, &range("3", "1", "0", "").replace(r#"value="110""#, r#"value="10""#));
    close(&mm(&l), &[1.0, 1.0, 1.0, 1.0, 3.0]);
    // Whatever its exponent, and for a range as narrow as QGIS takes for none.
    for max in ["10", "5", "10.0000000000000004"] {
        let (l, _) = read("marker", "size", field, &range("0", "-1", "3", "").replace(r#"value="110""#, &format!(r#"value="{max}""#)));
        close(&mm(&l), &[1.0, 1.0, 1.0, 1.0, 0.0]);
    }
    // A value that isn't a number keeps the marker's own size; only a null takes the assistant's.
    let mixed = r#"<Option name="expression" type="QString" value="CASE WHEN &quot;pop&quot; = 35 THEN 'abc' ELSE &quot;pop&quot; END"/><Option name="type" type="int" value="3"/>"#;
    let (l, _) = read("marker", "size", mixed, &range("0", "0.57", "2", ""));
    close(&mm(&l), &[1.0, 3.0, 7.736_167_9, 11.0, 0.0]);
    // An angle's assistant turns by the scaled value, not by the field.
    let turned: String =
        [("exponent", "2"), ("maxOutput", "50"), ("maxValue", "10"), ("minOutput", "5"), ("minValue", "0"), ("nullOutput", "7")]
            .iter()
            .map(|(k, v)| number(k, v))
            .collect();
    let turned = format!(
        r#"<Option name="transformer" type="Map"><Option name="d" type="Map">{turned}</Option><Option name="t" type="int" value="0"/></Option>"#
    );
    let (l, report) = read("marker", "angle", field, &turned);
    assert!(l.marker_rotation.is_none() && report.notes.is_empty(), "{:?}", report.notes);
    let s = l.styler(None);
    close(&[0, 1, 4].map(|r| f64::from(s.marker_turn(r))), &[16.25, 50.0, 7.0]);
    // A colour ramp's isn't read: said, not drawn by the field's own values.
    let ramp = r#"<Option name="transformer" type="Map"><Option name="d" type="Map"/><Option name="t" type="int" value="2"/></Option>"#;
    let (l, report) = read("marker", "fillColor", field, ramp);
    assert!(l.symbol_by.is_empty() && report.notes.iter().any(|n| n.text.contains("data-defined symbol settings")), "{:?}", report.notes);
}
