//! `layout.publication`'s sheet options: a fixed scale and an inset locator from another map
//! (#3739), and the language its own words are written in (#3740).

use super::*;
use rustgis_map::layout::{Element, ElementKind, Layout};

/// Fortaleza, in UTM zone 24S: some 17 km across.
const FORTALEZA: [f64; 4] = [-38.62, -3.83, -38.47, -3.70];

fn publish(s: &mut Session, extra: Value) -> Result<(Value, Layout), String> {
    let mut p = json!({"profile": "a4-portrait", "extent": FORTALEZA, "sources": ["IBGE"]});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let r = s.run("layout.publication", &p)?;
    Ok((r, s.project.layouts.last().unwrap().clone()))
}

fn named<'a>(l: &'a Layout, name: &str) -> &'a Element {
    l.elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn text<'a>(l: &'a Layout, name: &str) -> &'a str {
    match &named(l, name).kind {
        ElementKind::Text { text, .. } => text,
        k => panic!("{name}: {k:?}"),
    }
}

fn frame(l: &Layout, name: &str) -> (String, f64, Option<u32>) {
    match &named(l, name).kind {
        ElementKind::MapFrame { map, scale, extent_of, .. } => (map.clone(), *scale, *extent_of),
        k => panic!("{name}: {k:?}"),
    }
}

fn utm24s() -> Session {
    let mut s = world();
    s.run("map.projection", &json!({"type": "EPSG:31984"})).unwrap();
    s
}

fn warned(r: &Value, part: &str) -> bool {
    r["warnings"].as_array().is_some_and(|w| w.iter().any(|w| w.as_str().is_some_and(|w| w.contains(part))))
}

/// A Portuguese sheet writes its headings, reference, UTM zone, credit and date in Portuguese,
/// with a decimal comma (#3740).
#[test]
fn a_portuguese_sheet_writes_its_words_in_portuguese() {
    let mut s = utm24s();
    let (_, l) = publish(&mut s, json!({"language": "pt"})).unwrap();
    assert_eq!(text(&l, "Sources Heading"), "FONTES");
    assert_eq!(text(&l, "Reference Heading"), "REFERÊNCIA CARTOGRÁFICA");
    let reference = text(&l, "Reference");
    assert!(reference.contains("Projeção: UTM fuso 24S"), "{reference}");
    assert!(reference.contains("Datum: SIRGAS 2000 · Gratícula:"), "{reference}");
    assert_eq!(text(&l, "Author"), "Feito com o RustGIS · {date}");
    assert!(l.decimal_comma && l.day_first_date);
    // Its date day first, as the page draws it.
    let info = crate::render::layout::PageInfo { page: 1, pages: 1, page_name: String::new() };
    let date = crate::render::layout::expand("{date}", &l, &info, None);
    let parts: Vec<&str> = date.split('/').collect();
    assert!(parts.len() == 3 && parts[0].len() == 2 && parts[1].len() == 2 && parts[2].len() == 4, "{date}");
    // Spanish names its zone so too.
    let (_, l) = publish(&mut s, json!({"language": "es"})).unwrap();
    assert!(text(&l, "Reference").contains("Proyección: UTM huso 24S"));
    assert_eq!(text(&l, "Sources Heading"), "FUENTES");
}

/// What is given is kept as given in any language (#3740).
#[test]
fn a_languages_words_give_way_to_those_given() {
    let mut s = utm24s();
    let given = json!({"language": "pt", "headings": ["Dados", "Sistema"], "reference": ["Escala gráfica"], "author": "Prefeitura", "decimal": "."});
    let (_, l) = publish(&mut s, given).unwrap();
    assert_eq!((text(&l, "Sources Heading"), text(&l, "Reference Heading")), ("DADOS", "SISTEMA"));
    assert_eq!(text(&l, "Reference"), "Escala gráfica");
    assert_eq!(text(&l, "Author"), "Prefeitura");
    assert!(!l.decimal_comma && l.day_first_date);
}

/// Without a language, or in English, the sheet is the one it always was; another language is
/// refused with the list (#3740).
#[test]
fn english_is_the_default_and_another_language_is_refused() {
    // Each in a project of its own: a second sheet's globe locator is a second map, named apart.
    let (_, plain) = publish(&mut utm24s(), json!({})).unwrap();
    let (_, english) = publish(&mut utm24s(), json!({"language": "en"})).unwrap();
    let mut s = utm24s();
    assert_eq!(serde_json::to_value(&plain.elements).unwrap(), serde_json::to_value(&english.elements).unwrap());
    assert_eq!(text(&plain, "Sources Heading"), "SOURCES");
    assert!(text(&plain, "Reference").contains("Projection: UTM zone 24S"));
    assert_eq!(text(&plain, "Author"), "Made with RustGIS · {date}");
    assert!(!plain.decimal_comma && !plain.day_first_date);
    assert!(serde_json::to_value(&plain).unwrap().get("day_first_date").is_none(), "left out of the file");
    let e = publish(&mut s, json!({"language": "fr"})).unwrap_err();
    assert_eq!(e, "unknown language 'fr': en, pt or es");
    assert!(publish(&mut s, json!({"language": 3})).unwrap_err().contains("en, pt or es"));
}

/// `layout.page` sets how `{date}` reads (#3740).
#[test]
fn layout_page_sets_the_date_order() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "L"})).unwrap();
    let r = s.run("layout.page", &json!({"date": "dd/mm/yyyy"})).unwrap();
    assert_eq!(r["date"], "dd/mm/yyyy");
    assert!(s.project.layouts[0].day_first_date);
    let r = s.run("layout.page", &json!({"decimal": ","})).unwrap();
    assert_eq!((r["date"].as_str(), s.project.layouts[0].day_first_date), (Some("dd/mm/yyyy"), true), "left out: kept");
    s.run("layout.page", &json!({"date": "yyyy-mm-dd"})).unwrap();
    assert!(!s.project.layouts[0].day_first_date);
    assert!(s.run("layout.page", &json!({"date": "mm/dd/yyyy"})).unwrap_err().contains("dd/mm/yyyy"));
}

/// A scale asked for is drawn as asked, unrounded, and said where it cuts the extent (#3739).
#[test]
fn a_scale_asked_for_is_the_frames() {
    let mut s = world();
    let (r, l) = publish(&mut s, json!({"scale": 123_456})).unwrap();
    assert_eq!(frame(&l, "Map Frame").1, 123_456.0);
    assert_eq!(r["scale"], json!(123_456.0));
    assert!(!warned(&r, "needs"), "{r}");
    // Too large a scale for the extent: drawn at it all the same, with the one it needs.
    let (r, l) = publish(&mut s, json!({"scale": 9000})).unwrap();
    assert_eq!(frame(&l, "Map Frame").1, 9000.0);
    assert_eq!(r["scale"], json!(9000.0));
    assert!(warned(&r, "the extent needs 1:") && warned(&r, "drawn at 1:9,000, its edges left out"), "{r}");
    // The scale bar is fitted to that scale, as any other.
    let ElementKind::ScaleBar { frame: of, .. } = named(&l, "Scale Bar").kind else { panic!("a scale bar") };
    assert_eq!(of, named(&l, "Map Frame").id);
    assert!(s.run("layout.publication", &json!({"scale": 0})).unwrap_err().contains("scale is a number"));
}

/// An inset locator drawn from another map of the project: that map's, outlining the main frame,
/// and an unknown one refused with the maps there are (#3739).
#[test]
fn an_inset_locator_draws_another_map() {
    let mut s = world();
    let main = s.map().name.clone();
    s.run("map.new", &json!({"name": "Context"})).unwrap();
    s.run("map.activate", &json!({"name": main})).unwrap();
    let (r, l) = publish(&mut s, json!({"locator": "inset", "locatorMap": "context"})).unwrap();
    let (map, _, outlines) = frame(&l, "Locator");
    assert_eq!(map, "Context");
    assert_eq!(outlines, Some(named(&l, "Map Frame").id), "the main frame's area outlined");
    assert_eq!(r["locator"], json!("Context"), "{r}");
    // The default inset is the active map's.
    let (_, l) = publish(&mut s, json!({"locator": "inset"})).unwrap();
    assert_eq!(frame(&l, "Locator").0, main);
    let e = publish(&mut s, json!({"locator": "inset", "locatorMap": "Nope"})).unwrap_err();
    assert!(e.contains("no map named 'Nope'") && e.contains("'Context'") && e.contains(&format!("'{main}'")), "{e}");
    let e = publish(&mut s, json!({"locatorMap": "Context"})).unwrap_err();
    assert!(e.contains("\"locator\": \"inset\""), "{e}");
}

/// A scale asked for on the globe seen whole is drawn as asked, and said when it cuts the globe
/// (#3739).
#[test]
fn a_scale_asked_for_on_the_globe_says_what_it_cuts() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    let whole = s.run("layout.publication", &json!({"profile": "a4-portrait"})).unwrap()["scale"].as_f64().unwrap();
    let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "scale": whole / 4.0})).unwrap();
    assert_eq!(r["scale"], json!(whole / 4.0));
    assert!(warned(&r, "the globe needs 1:") && warned(&r, "its edges left out"), "{r}");
    // A little closer than its fit only takes the room round the globe: nothing is cut.
    for scale in [whole * 2.0, whole * 0.99] {
        let r = s.run("layout.publication", &json!({"profile": "a4-portrait", "scale": scale})).unwrap();
        assert!(!warned(&r, "needs"), "{scale}: {r}");
    }
}

/// An inset from a map with nothing to show is centred on the area as that map projects it, not
/// on the main map's coordinates (#3739).
#[test]
fn an_empty_locator_map_is_centred_on_its_own_projection_of_the_area() {
    let mut s = utm24s();
    let main = s.map().name.clone();
    s.run("map.new", &json!({"name": "Context"})).unwrap();
    s.run("map.projection", &json!({"type": "EPSG:3857"})).unwrap();
    s.run("map.activate", &json!({"name": main})).unwrap();
    let (r, l) = publish(&mut s, json!({"locator": "inset", "locatorMap": "Context"})).unwrap();
    assert!(warned(&r, "has no layers to show whole"), "{r}");
    let ElementKind::MapFrame { center, .. } = &named(&l, "Locator").kind else { panic!("a map frame") };
    let context = s.project.maps.iter().find(|m| m.name == "Context").unwrap();
    let [w, so, e, n] = FORTALEZA;
    let (there, _) = rustgis_map::layout::fit_scale(context, &rustgis_geom::Extent::new(w, so, e, n), 40.0, 40.0).unwrap();
    assert!((center.x - there.x).abs() < 1.0 && (center.y - there.y).abs() < 1.0, "{center:?} against {there:?}");
}

/// A globe locator left by a deleted sheet is replaced by the next globe, but not when the inset
/// is asked to draw it: then it is kept, and the new globe is a map of its own (#3739).
#[test]
fn an_inset_keeps_the_old_globe_it_is_asked_to_draw() {
    let mut s = world();
    let (_, first) = publish(&mut s, json!({"locator": "globe"})).unwrap();
    let old = frame(&first, "Locator").0;
    s.run("layout.remove", &json!({"name": first.name})).unwrap();
    let maps = s.project.maps.len();
    // What the command says it reads ahead: the old globe once, as the inset's map, and a new globe.
    let p = json!({"locator": ["inset", "globe"], "locatorMap": old});
    let spec = crate::cmd::all().into_iter().find(|c| c.id == "layout.publication").unwrap();
    let inputs = spec.inputs.unwrap()(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
    let old_id = s.project.maps.iter().find(|m| m.name == old).unwrap().instance_id();
    assert_eq!(inputs.maps.iter().filter(|m| **m == old_id).count(), 1, "{:?}", inputs.maps);
    assert_eq!(inputs.state, json!({"locator": "new map"}));
    let (r, l) = publish(&mut s, json!({"locator": ["inset", "globe"], "locatorMap": old})).unwrap();
    assert_eq!(frame(&l, "Locator Inset").0, old, "{r}");
    assert_ne!(frame(&l, "Locator Globe").0, old, "{r}");
    assert_eq!(s.project.maps.len(), maps + 1, "the old one kept: {r}");
    assert!(!warned(&r, "is replaced by this sheet's globe"), "{r}");
}

/// A `{date}` in a layout's name, put in by `{layout}`, reads day first as the text's own does.
#[test]
fn a_date_in_a_layouts_name_reads_day_first_too() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Survey {date}"})).unwrap();
    s.run("layout.page", &json!({"date": "dd/mm/yyyy"})).unwrap();
    let info = crate::render::layout::PageInfo { page: 1, pages: 1, page_name: String::new() };
    let text = crate::render::layout::expand("{date} {layout}", &s.project.layouts[0], &info, None);
    let dates: Vec<&str> = text.split(' ').filter(|w| w.contains('/')).collect();
    assert_eq!(dates.len(), 2, "{text}");
    assert!(!text.contains('-'), "no date year first: {text}");
}

/// Two maps named alike in another case can't be told apart by a frame: an inset asked for
/// either is refused rather than drawn from the other (#3739).
#[test]
fn a_locator_map_named_alike_in_another_case_is_refused() {
    let mut s = world();
    let mut twin = s.map().clone();
    twin.name = s.map().name.to_uppercase();
    s.project.maps.push(twin);
    let name = s.map().name.clone();
    let e = publish(&mut s, json!({"locator": "inset", "locatorMap": name})).unwrap_err();
    assert!(e.contains("differ only in case"), "{e}");
}
