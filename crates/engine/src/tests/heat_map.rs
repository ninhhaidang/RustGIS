//! A point layer drawn as a heat map (#882 piece 8b, #2522): `layer.aggregation`'s `heatmap`
//! shape, how it is saved, and what requires `heat-map`.

use super::*;

fn heat(s: &Session, name: &str) -> Option<rustgis_map::effects::HeatMap> {
    s.map().layer_by_name(name).and_then(|l| l.aggregation.as_ref()).and_then(|a| a.heat.clone())
}

fn requires(s: &Session) -> Option<serde_json::Value> {
    serde_json::to_value(&s.project).unwrap().get("requires").cloned()
}

#[test]
fn a_point_layer_draws_as_a_heat_map() {
    let mut s = world();
    assert!(requires(&s).is_none());
    // The defaults: 20 points, one each, up to the densest place, on Inferno.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
    assert_eq!(heat(&s, "Cities"), Some(rustgis_map::effects::HeatMap::default()));
    assert_eq!(requires(&s), Some(json!(["heat-map"])));
    // Each key changes only itself; the others keep the layer's.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radius": 35, "weight": "pop_max"})).unwrap();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "max": 2.5, "ramp": "Viridis"})).unwrap();
    let h = heat(&s, "Cities").unwrap();
    assert_eq!((h.radius, h.metres, h.weight.as_deref(), h.max), (35.0, false, Some("pop_max"), Some(2.5)));
    assert_eq!(h.ramp, rustgis_map::Ramp::Viridis);
    // An expression weighs too; blank or null is one each again, as is a null maximum.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "weight": "pop_max / 1000"})).unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().weight.as_deref(), Some("pop_max / 1000"));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "weight": " ", "max": null})).unwrap();
    assert_eq!((heat(&s, "Cities").unwrap().weight, heat(&s, "Cities").unwrap().max), (None, None));
    // A unit given alone takes that unit's default radius, not the old number.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radiusUnit": "metres"})).unwrap();
    assert_eq!((heat(&s, "Cities").unwrap().radius, heat(&s, "Cities").unwrap().metres), (1000.0, true));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radius": 50000})).unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().radius, 50000.0, "metres go past 200");
    // The unit the heat map already has, given again, keeps its radius.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radiusUnit": "meters"})).unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().radius, 50000.0);
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radiusUnit": "points"})).unwrap();
    assert_eq!((heat(&s, "Cities").unwrap().radius, heat(&s, "Cities").unwrap().metres), (20.0, false));
    // Refused, changing nothing.
    let before = heat(&s, "Cities");
    for (bad, says) in [
        (json!({"radius": 0}), "radius is 1 to 200 points"),
        (json!({"radius": 500}), "radius is 1 to 200 points"),
        (json!({"radius": "wide"}), "radius is a number"),
        (json!({"radiusUnit": "inches"}), "unknown radiusUnit"),
        (json!({"weight": "no_such_field"}), "weight doesn't read"),
        (json!({"weight": 3}), "weight is a numeric field"),
        (json!({"max": 0}), "max is a number above 0"),
        (json!({"max": -1}), "max is a number above 0"),
        (json!({"ramp": "Nonesuch"}), "unknown colour scheme"),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        p["shape"] = json!("heatmap");
        let err = s.run("layer.aggregation", &p).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
        assert_eq!(heat(&s, "Cities"), before, "{bad}");
    }
    // Only point layers.
    let err = s.run("layer.aggregation", &json!({"layer": "Countries", "shape": "heatmap"})).unwrap_err().to_string();
    assert!(err.contains("point layers"), "{err}");
    // Bins again keep the bins' own size; undo brings the heat map back.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "square", "size": 30})).unwrap();
    let a = s.map().layer_by_name("Cities").unwrap().aggregation.clone().unwrap();
    assert_eq!((a.hexagons, a.size, a.heat), (false, 30.0, None));
    assert!(requires(&s).is_none());
    s.run("edit.undo", &json!({})).unwrap();
    assert!(heat(&s, "Cities").is_some(), "undoes");
    // Saved, it reads back; turned off, nothing is required.
    let saved = serde_json::to_value(&s.project).unwrap();
    let read = Project::from_json(&saved.to_string()).unwrap();
    let layer = read.maps[0].layers.iter().find(|l| l.name == "Cities").unwrap();
    assert_eq!(layer.aggregation.as_ref().and_then(|a| a.heat.clone()), heat(&s, "Cities"));
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none"})).unwrap();
    assert!(heat(&s, "Cities").is_none() && requires(&s).is_none());
    // An unknown shape is named.
    let err = s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "dots"})).unwrap_err().to_string();
    assert!(err.contains("unknown aggregation shape 'dots'"), "{err}");
}

#[test]
fn a_files_heat_map_reads_back() {
    // The fixture (`heat_map.rgis`) reads back as saved, saying nothing.
    let mut fixture = Project::from_json(include_str!("../../../../schema/fixtures/heat_map.rgis")).unwrap();
    assert!(fixture.take_read_notices(&crate::project::ALL_PARTS).is_empty());
    let h = fixture.maps[0].layers[0].aggregation.as_ref().and_then(|a| a.heat.clone()).unwrap();
    assert_eq!((h.radius, h.metres, h.weight.as_deref(), h.max), (25.0, false, Some("visitors"), Some(4.0)));
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["heat-map"]));
    // Bins saved before heat maps read as they were.
    let mut bins = serde_json::to_value(&world().project).unwrap();
    bins["maps"][0]["layers"][0]["aggregation"] = json!({"hexagons": true, "size": 30.0});
    let read = Project::from_json(&bins.to_string()).unwrap();
    assert_eq!(read.maps[0].layers[0].aggregation, Some(rustgis_map::effects::Aggregation::bins(true, 30.0)));
}

#[test]
fn saved_heat_maps_are_required_by_name() {
    let s = world();
    let required = |command: &str, params: serde_json::Value| {
        let mut project = s.project.clone();
        project.tasks =
            vec![serde_json::from_value(json!({"name": "T", "steps": [{"title": "T", "command": command, "params": params}]})).unwrap()];
        serde_json::to_value(&project).unwrap().get("requires").cloned()
    };
    assert_eq!(required("layer.aggregation", json!({"layer": "Cities", "shape": "heatmap"})), Some(json!(["heat-map"])));
    for other in ["hexagon", "square", "none"] {
        assert_eq!(required("layer.aggregation", json!({"layer": "Cities", "shape": other})), None, "{other}");
    }
    let script = json!({"script": "layer.aggregation {\"layer\": \"Cities\", \"shape\": \"heatmap\", \"radius\": 30}"});
    assert_eq!(required("script.run", script), Some(json!(["heat-map"])));
    // A map given inline in a saved step requires it too: an older reader would draw bins.
    let mut heated = world();
    heated.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap"})).unwrap();
    let text = serde_json::to_string(&heated.project).unwrap();
    assert_eq!(required("map.import", json!({"text": text})), Some(json!(["heat-map"])));
}

/// Deleting the field a heat map's weight reads counts each point 1 again and says so; a weight on
/// another field stays without a word, and Undo brings the weight back (#882 piece 8b).
#[test]
fn deleting_a_heat_maps_weight_field_counts_each_point_one() {
    let mut s = world();
    for f in ["visits", "other"] {
        s.run("edit.addField", &json!({"layer": "Cities", "name": f, "type": "double"})).unwrap();
    }
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "weight": "visits / 10"})).unwrap();
    let said = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("heat map")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "other"})).unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().weight.as_deref(), Some("visits / 10"));
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("edit.deleteField", &json!({"layer": "Cities", "field": "VISITS"})).unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().weight, None);
    assert_eq!(said(&s, mark), ["Cities: its heat map's weight read the deleted field visits, so each point counts 1"]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().weight.as_deref(), Some("visits / 10"), "undoes");
}

/// A key given as another type than it takes is refused, never ignored (#882 piece 8b).
#[test]
fn heat_map_keys_of_the_wrong_type_are_refused() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radius": 30})).unwrap();
    for (bad, says) in [
        (json!({"shape": "heatmap", "radiusUnit": 5}), "radiusUnit is \"points\" or \"metres\""),
        (json!({"shape": "heatmap", "ramp": 5}), "ramp is a colour ramp's name"),
        (json!({"shape": 5}), "shape is \"hexagon\""),
    ] {
        let mut p = bad.clone();
        p["layer"] = json!("Cities");
        let err = s.run("layer.aggregation", &p).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
        assert_eq!(heat(&s, "Cities").unwrap().radius, 30.0, "{bad}");
    }
}

/// A weight on a text field that holds no numbers is refused (every point would weigh nothing);
/// one holding numbers as text weighs; a numeric field whose name has a space in it reads when
/// quoted, as the Weight menu sends it.
#[test]
fn a_heat_maps_weight_reads_numbers() {
    let mut s = world();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "label", "type": "text"})).unwrap();
    s.run("edit.addField", &json!({"layer": "Cities", "name": "digits", "type": "text"})).unwrap();
    // A name a file can bring (a GeoPackage or CSV column), which addField doesn't make.
    s.run("edit.addField", &json!({"layer": "Cities", "name": "pop_total", "type": "double"})).unwrap();
    let id = s.map().layer_by_name("Cities").unwrap().id;
    let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
    let (l, d, p) = (ds.field_index("label").unwrap(), ds.field_index("digits").unwrap(), ds.field_index("pop_total").unwrap());
    ds.fields[p].name = "Pop total".into();
    for k in 0..ds.features.len() {
        ds.features.set_value(k, l, rustgis_data::Value::Text(format!("city {k}")));
        ds.features.set_value(k, d, rustgis_data::Value::Text(format!("{k}")));
    }
    let set = |s: &mut Session, w: &str| s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "weight": w}));
    set(&mut s, "").unwrap();
    let err = set(&mut s, "label").unwrap_err().to_string();
    assert!(err.contains("'label' gives no number for any of the layer's"), "{err}");
    // An expression of it too, but not one that gives numbers.
    let err = set(&mut s, "upper(label)").unwrap_err().to_string();
    assert!(err.contains("'upper(label)' gives no number"), "{err}");
    // Null on every row is no number either; quoted text with an @ in it is judged as any text;
    // a value only drawing gives isn't judged.
    for none in ["nullif(1, 1)", "'@'"] {
        assert!(set(&mut s, none).unwrap_err().to_string().contains("gives no number"), "{none}");
    }
    set(&mut s, "coalesce($scale, 'missing')").unwrap();
    set(&mut s, "").unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().weight, None, "unchanged");
    set(&mut s, "length(label)").unwrap();
    set(&mut s, "digits").unwrap();
    set(&mut s, "\"Pop total\"").unwrap();
    assert_eq!(heat(&s, "Cities").unwrap().weight.as_deref(), Some("\"Pop total\""));
    // Saved on a field of names (edited by hand), it is said on open.
    let mut text = serde_json::to_value(&s.project).unwrap();
    text["maps"][0]["layers"].as_array_mut().unwrap().iter_mut().for_each(|l| {
        if l["name"] == "Cities" {
            l["aggregation"]["heat"]["weight"] = json!("label");
        }
    });
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<String> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(said.iter().any(|t| t.contains("holds no numbers, so nothing is drawn")), "{said:?}");
}

/// A heat map edited by hand out of range opens drawing (the radius held to its range, the
/// densest place as its maximum) and says so; one whose weight doesn't read says nothing is drawn
/// (#882 piece 8b).
#[test]
fn a_hand_edited_heat_map_is_said_on_open() {
    let mut text: serde_json::Value = serde_json::from_str(include_str!("../../../../schema/fixtures/heat_map.rgis")).unwrap();
    let heat = &mut text["maps"][0]["layers"][0]["aggregation"]["heat"];
    heat["radius"] = json!(0.0);
    heat["max"] = json!(-3.0);
    heat["weight"] = json!("nope * 2");
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<String> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(said.iter().any(|t| t.contains("radius is out of range")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("fixed maximum isn't a number above 0")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("weight doesn't read") && t.contains("nothing is drawn")), "{said:?}");
    let h = p.maps[0].layers[0].aggregation.as_ref().and_then(|a| a.heat.clone()).unwrap();
    assert_eq!((h.drawn_radius(), h.drawn_max()), (rustgis_map::effects::HEAT_RADIUS_POINTS.0, None));
    // Kept as saved until the heat map is next changed; changing only its colours then works and
    // stores what it draws with.
    assert_eq!((h.radius, h.max), (0.0, Some(-3.0)));
    let mut s = Session::new(p);
    let layer = s.map().layers[0].name.clone();
    s.run("layer.aggregation", &json!({"layer": layer, "shape": "heatmap", "ramp": "Viridis", "weight": null})).unwrap();
    let h = s.map().layers[0].aggregation.as_ref().and_then(|a| a.heat.clone()).unwrap();
    assert_eq!((h.radius, h.max), (rustgis_map::effects::HEAT_RADIUS_POINTS.0, None));
}

/// A heat map kept on a layer that isn't of points (its source changed) draws nothing, so its
/// settings out of range are not said (#882 piece 8b).
#[test]
fn a_heat_map_on_no_points_is_not_said() {
    let mut text: serde_json::Value = serde_json::from_str(include_str!("../../../../schema/fixtures/heat_map.rgis")).unwrap();
    let layer = &mut text["maps"][0]["layers"][0];
    layer["dataset"]["geometry_type"] = json!("Polygon");
    layer["dataset"]["features"] = json!([]);
    layer["aggregation"]["heat"]["radius"] = json!(0.0);
    layer["aggregation"]["heat"]["weight"] = json!("nope * 2");
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<String> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(!said.iter().any(|t| t.contains("heat map")), "{said:?}");
}

/// A radius out of range alone leaves a valid fixed maximum unsaid (#882 piece 8b).
#[test]
fn only_the_value_out_of_range_is_said() {
    let mut text: serde_json::Value = serde_json::from_str(include_str!("../../../../schema/fixtures/heat_map.rgis")).unwrap();
    text["maps"][0]["layers"][0]["aggregation"]["heat"]["radius"] = json!(-1.0);
    let mut p = Project::from_json(&text.to_string()).unwrap();
    let said: Vec<String> = p.take_read_notices(&crate::project::ALL_PARTS).into_iter().map(|n| n.text.english()).collect();
    assert!(said.iter().any(|t| t.contains("radius is out of range")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("maximum")), "{said:?}");
    assert_eq!(p.maps[0].layers[0].aggregation.as_ref().and_then(|a| a.heat.as_ref()?.drawn_max()), Some(4.0));
}

/// A key the chosen shape doesn't take is refused, changing nothing (#882 piece 8b).
#[test]
fn keys_a_shape_doesnt_take_are_refused() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radius": 30})).unwrap();
    let err = s
        .run("layer.aggregation", &json!({"layer": "Cities", "shape": "square", "radius": 30, "ramp": "Viridis"}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("radius, ramp are for another shape: bins don't take them"), "{err}");
    let err = s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "size": 30})).unwrap_err().to_string();
    assert!(err.contains("size is for another shape: a heat map doesn't take it"), "{err}");
    assert_eq!(heat(&s, "Cities").unwrap().radius, 30.0, "unchanged");
}

/// Keys given with aggregation off, or with no shape, are refused; null keys are taken as absent
/// (#882 piece 8b).
#[test]
fn keys_without_a_shape_are_refused() {
    let mut s = world();
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "heatmap", "radius": 30})).unwrap();
    for p in [json!({"layer": "Cities", "shape": "none", "radius": 30}), json!({"layer": "Cities", "radius": 30})] {
        let err = s.run("layer.aggregation", &p).unwrap_err().to_string();
        assert!(err.contains("no aggregation doesn't take it"), "{p}: {err}");
        assert_eq!(heat(&s, "Cities").unwrap().radius, 30.0, "{p}");
    }
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "square", "max": null})).unwrap();
    assert!(heat(&s, "Cities").is_none());
    // The Aggregation menu's None, as it was saved in steps before heat maps, still turns it off.
    s.run("layer.aggregation", &json!({"layer": "Cities", "shape": "none", "size": 24})).unwrap();
    assert!(s.map().layer_by_name("Cities").unwrap().aggregation.is_none());
}

/// On a layer too large to read whole for the check, a weight that gives no number for the points
/// read is set and said, not refused (#882 piece 8b).
#[test]
fn an_unchecked_weight_is_said() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut data = Dataset::new("Many", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    let rows = crate::cmd::effects::WEIGHT_EXPRESSION_ROWS + 1;
    for _ in 0..rows {
        data.push(Some(Geometry::Point(Coord::new(8.5, 47.4))), vec![Value::Text("north".into())]);
    }
    let mut s = Session::new(crate::Project::default());
    let id = s.map_mut().add_dataset(data);
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": id, "shape": "heatmap", "weight": "upper(label)"})).unwrap();
    assert_eq!(heat(&s, "Many").unwrap().weight.as_deref(), Some("upper(label)"));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        said.iter().any(|t| t.contains("Many: heat map weight 'upper(label)' gives no number for the first 100000 points")),
        "{said:?}"
    );
    // A field empty throughout the rows read isn't taken as new on a layer that has more.
    s.run("edit.addField", &json!({"layer": id, "name": "fresh", "type": "double"})).unwrap();
    let mark = s.notice_mark();
    s.run("layer.aggregation", &json!({"layer": id, "shape": "heatmap", "weight": "fresh * 2"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("weight 'fresh * 2' gives no number for the first 100000 points")), "{said:?}");
}

/// A weight reading a field another shares ignoring case is refused, as other settings kept by a
/// field's name are (#1955, #882 piece 8b).
#[test]
fn a_weight_on_a_case_twin_field_is_refused() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut data =
        Dataset::new("Twins", GeometryType::Point, vec![Field::new("Visits", FieldType::Double), Field::new("visits", FieldType::Double)]);
    data.push(Some(Geometry::Point(Coord::new(8.5, 47.4))), vec![Value::Float(1.0), Value::Float(2.0)]);
    let mut s = Session::new(crate::Project::default());
    let id = s.map_mut().add_dataset(data);
    for weight in ["visits", "Visits * 2"] {
        let err = s.run("layer.aggregation", &json!({"layer": id, "shape": "heatmap", "weight": weight})).unwrap_err().to_string();
        assert!(err.contains("ignoring case"), "{weight}: {err}");
    }
    assert!(heat(&s, "Twins").is_none(), "unchanged");
}
