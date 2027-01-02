//! A legend's class details read from the layer's fields (#5196): the values of the first feature of
//! each class, read once and kept as the details given class by class are.

use super::*;
use rustgis_data::loss::LossCode;

/// Map units: two features of Qa that differ, Ks without a note, Tv whose code is 25 characters.
const UNITS: &str = "x,y,unit,sym,name,note,age\n\
    1,1,Qa,Qal,Alluvium,Sand and gravel,1\n\
    2,2,Qa,Qb,Beach sand,Sorted sand,2\n\
    3,3,Ks,Ks,Shale,,70\n\
    4,4,Tv,abcdefghijklmnopqrstuvwxy,Basalt,Dark lava,30\n";

/// A layout whose legend lists [`UNITS`], drawn by `unit`, over the sample's map.
fn units() -> (Session, u64) {
    let mut s = world();
    s.run("layer.addDataText", &json!({"fileName": "units.csv", "text": UNITS, "name": "Units"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Units", "type": "unique", "field": "unit"})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    s.notices.clear();
    (s, legend)
}

/// The legend's saved class details.
fn details(s: &Session, legend: u64) -> Value {
    let e = s.project.layouts[0].element(legend as u32).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["class_details"].clone()
}

fn give(s: &mut Session, legend: u64, given: Value) {
    s.run("layout.update", &json!({"element": legend, "classDetails": given})).unwrap();
}

/// What was said of details read from fields since the last call, with its loss code.
fn said(s: &mut Session) -> Vec<(String, Option<LossCode>)> {
    let out = s.notices.iter().filter(|n| n.text.contains("class details")).map(|n| (n.text.clone(), n.loss())).collect();
    s.notices.clear();
    out
}

/// Each class gets the values of its first feature, in one undo step, saved as details given class by
/// class are. They don't follow the data: the command reads them again.
#[test]
fn fields_give_each_class_its_first_features_values() {
    let (mut s, legend) = units();
    let depth = s.undo_depth();
    give(&mut s, legend, json!({" units ": {"title": "name"}}));
    let read = json!({"Units": {"Qa": {"title": "Alluvium"}, "Ks": {"title": "Shale"}, "Tv": {"title": "Basalt"}}});
    assert_eq!(details(&s, legend), read);
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(details(&s, legend), Value::Null);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(details(&s, legend), read);

    s.run("layout.addElement", &json!({"kind": "legend", "classDetails": {"Units": {"title": "NAME"}}})).unwrap();
    let added = s.project.layouts[0].elements.last().unwrap().id.into();
    assert_eq!(details(&s, added), read, "a new legend reads them too");

    // Another layer's details, and a part that isn't named, stay.
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "continent"})).unwrap();
    give(&mut s, legend, json!({"Countries": {"Africa": {"title": "The south"}}, "Units": {"Qa": {"text": "Mine"}}}));
    give(&mut s, legend, json!({"Units": {"title": "sym"}}));
    let now = details(&s, legend);
    assert_eq!(now["Countries"], json!({"Africa": {"title": "The south"}}));
    assert_eq!(now["Units"]["Qa"], json!({"title": "Qal", "text": "Mine"}));

    let layer = s.map().layer_by_name("Units").unwrap().id;
    s.run("edit.calculateField", &json!({"layer": layer, "field": "sym", "expression": "'new'"})).unwrap();
    assert_eq!(details(&s, legend), now, "read when the command ran");
    give(&mut s, legend, json!({"Units": {"title": "sym"}}));
    assert_eq!(details(&s, legend)["Units"]["Ks"], json!({"title": "new"}));
}

/// What is said of a class whose features have other values than its first one's.
fn differ(of: &str) -> (String, Option<LossCode>) {
    (
        format!("'Units': class details were taken from the first feature of classes whose other features have different values: {of}"),
        Some(LossCode::ApproximatedFirstFeature),
    )
}

/// The first feature of a class speaks for the others: a class where they differ is said, one where
/// they agree isn't, nor is a missing value beside a blank one, as neither writes anything.
#[test]
fn a_class_whose_features_differ_is_said() {
    let (mut s, legend) = units();
    give(&mut s, legend, json!({"Units": {"code": "unit", "title": "name"}}));
    assert_eq!(said(&mut s), [differ("the title of 1 class, from 'name' ('Qa')")]);
    give(&mut s, legend, json!({"Units": {"code": "unit"}}));
    assert_eq!(said(&mut s), [], "every feature of a class has its unit");
    // The values are compared whole, not as cut to fit.
    let long = "abcdefghijklmnopqrstuvwxy";
    s.run("edit.calculateField", &json!({"layer": "Units", "field": "sym", "expression": format!("if(age = 2, '{long}!', '{long}')")}))
        .unwrap();
    s.notices.clear();
    give(&mut s, legend, json!({"Units": {"code": "sym"}}));
    assert!(said(&mut s).contains(&differ("the code of 1 class, from 'sym' ('Qa')")));
    // Only the features the query keeps are compared.
    s.run("layer.definitionQuery", &json!({"layer": "Units", "where": "age <> 2"})).unwrap();
    s.notices.clear();
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    assert_eq!(said(&mut s), []);
}

/// A feature that a display filter hides at the frame's scale, or that is out of the time window,
/// gives nothing: the legend doesn't count it either. A filter for other scales hides nothing.
#[test]
fn features_the_frame_hides_are_not_read() {
    let (mut s, legend) = units();
    let filter = |s: &mut Session, filters: Value| {
        s.run("layer.displayFilters", &json!({"layer": "Units", "filters": filters})).unwrap();
        s.notices.clear();
    };
    filter(&mut s, json!([{"where": "age > 1 and age < 70"}]));
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    let of = |title: &str| json!({"title": title});
    assert_eq!(details(&s, legend), json!({"Units": {"Qa": of("Beach sand"), "Tv": of("Basalt")}}));
    let unread = "'Units': class details weren't read for 1 class without a feature the map draws, which keeps what it had ('Ks')";
    assert_eq!(said(&mut s), [(unread.to_string(), None)]);
    filter(&mut s, json!([{"where": "age > 1 and age < 70", "minScale": 1}]));
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    assert_eq!(details(&s, legend)["Units"]["Qa"], of("Alluvium"));

    filter(&mut s, json!([]));
    s.run("edit.calculateField", &json!({"layer": "Units", "field": "age", "expression": "if(unit = 'Qa', 2000 + age, 2002)"})).unwrap();
    let units = s.map_mut().layers.iter_mut().find(|l| l.name == "Units").unwrap();
    let mut time = rustgis_map::time::TimeBinding::new("age");
    // The year 2002, in milliseconds since 1970.
    time.apply(&units.dataset, Some((1_009_843_200_000.0, 1_041_379_200_000.0)));
    units.time = Some(time);
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    assert_eq!(details(&s, legend)["Units"]["Qa"], of("Beach sand"));
}

/// A value its first feature leaves empty takes that part off, as a blank one given does, and one past
/// its limit is cut; both are said, the cut as a loss.
#[test]
fn empty_and_long_values_are_said() {
    let (mut s, legend) = units();
    give(&mut s, legend, json!({"Units": {"Ks": {"text": "Old"}}}));
    s.notices.clear();
    give(&mut s, legend, json!({"Units": {"code": "sym", "text": "note"}}));
    assert_eq!(
        details(&s, legend),
        json!({"Units": {
            "Qa": {"code": "Qal", "text": "Sand and gravel"},
            "Ks": {"code": "Ks"},
            "Tv": {"code": "abcdefghijklmnopqrst", "text": "Dark lava"},
        }})
    );
    assert_eq!(
        said(&mut s),
        [
            (
                "'Units': class details read from fields were cut: the code of 1 class to 20 characters, from 'sym' ('Tv')".to_string(),
                Some(LossCode::ChangedCut)
            ),
            differ("the code of 1 class, from 'sym' ('Qa'); the text of 1 class, from 'note' ('Qa')"),
            (
                "'Units': the first features of some classes have no value for their class details: no text for 1 class, from 'note' ('Ks')"
                    .to_string(),
                None
            ),
        ]
    );
}

/// A class without a feature keeps what it had. `<all other values>` stands for features of several
/// classes, so the first one's values would name the others wrongly: it isn't read.
#[test]
fn a_class_without_a_feature_and_the_other_values_are_said_and_kept() {
    let (mut s, legend) = units();
    give(&mut s, legend, json!({"Units": {"Qa": {"title": "Mine"}, "<all other values>": {"title": "The rest"}}}));
    s.notices.clear();
    s.run("layer.definitionQuery", &json!({"layer": "Units", "where": "unit <> 'Qa'"})).unwrap();
    s.run("edit.calculateField", &json!({"layer": "Units", "field": "unit", "expression": "if(unit = 'Tv', 'new', unit)"})).unwrap();
    s.notices.clear();
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    let kept = json!({"Units": {"Qa": {"title": "Mine"}, "Ks": {"title": "Shale"}, "<all other values>": {"title": "The rest"}}});
    assert_eq!(details(&s, legend), kept);
    assert_eq!(
        said(&mut s),
        [
            (
                "'Units': class details weren't read for 2 classes without a feature the map draws, which keep what they had ('Qa', 'Tv')"
                    .to_string(),
                None
            ),
            (
                "'Units': class details weren't read for the 1 feature under '<all other values>', as that row can hold several classes: give them by that label"
                    .to_string(),
                None
            ),
        ]
    );
    // None at all has nothing to give, and doesn't take all the details off.
    s.run("layer.definitionQuery", &json!({"layer": "Units", "where": "unit = 'none'"})).unwrap();
    let err = s.run("layout.update", &json!({"element": legend, "classDetails": {"Units": {"title": "name"}}})).unwrap_err();
    assert!(err.contains("no class of 'Units' has a feature the map draws to read its details from"), "{err}");
    assert_eq!(details(&s, legend), kept);
}

/// A class under the label of `<all other values>` has one row with it: it isn't read, and the notice
/// counts the features of both.
#[test]
fn a_class_under_the_other_values_label_is_counted_with_them() {
    let (mut s, legend) = units();
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Units").unwrap();
    let rustgis_map::Renderer::Unique { classes, class_labels, other_label, .. } = &mut layer.renderer else { panic!("unique values") };
    classes.retain(|(k, _)| k != "Tv");
    class_labels.insert("Qa".into(), "Rest".into());
    *other_label = Some("Rest".into());
    give(&mut s, legend, json!({"Units": {"code": "unit"}}));
    assert_eq!(details(&s, legend), json!({"Units": {"Ks": {"code": "Ks"}}}));
    let unread = "'Units': class details weren't read for the 3 features under 'Rest', as that row can hold several classes: give them by that label";
    assert_eq!(said(&mut s), [(unread.to_string(), None)]);
}

/// Graduated Colors' classes are ranges, named as the layer shows them.
#[test]
fn classes_of_ranges_are_read_too() {
    let (mut s, legend) = units();
    s.run("layer.symbology", &json!({"layer": "Units", "type": "graduated", "field": "age", "method": "manual", "breaks": [2, 50, 70]}))
        .unwrap();
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    let of = |title: &str| json!({"title": title});
    assert_eq!(details(&s, legend), json!({"Units": {"1 – 2": of("Alluvium"), "2 – 50": of("Basalt"), "50 – 70": of("Shale")}}));
    assert_eq!(said(&mut s), [differ("the title of 1 class, from 'name' ('1 – 2')")]);
    give(&mut s, legend, json!({"Units": {"code": "unit"}}));
    assert_eq!(said(&mut s), []);
}

/// Classes given by an expression that reads the map's scale are those the frame draws.
#[test]
fn classes_are_read_at_the_frames_scale() {
    let (mut s, legend) = units();
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Units").unwrap();
    let rustgis_map::Renderer::Unique { expression, .. } = &mut layer.renderer else { panic!("unique values") };
    *expression = Some("if(@map_scale > 1, unit, 'none')".into());
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    assert_eq!(details(&s, legend)["Units"]["Qa"], json!({"title": "Alluvium"}));
}

/// A query that reads the map series page keeps the features of the page shown, as the frame does.
#[test]
fn classes_are_read_on_the_series_page_shown() {
    let (mut s, legend) = units();
    s.run("layout.series", &json!({"layer": "Units", "nameField": "name"})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": "Units", "where": "unit <> 'Qa' or name = @page_name"})).unwrap();
    // The pages are the features, counted from 0.
    for (page, title) in [(1, "Beach sand"), (0, "Alluvium")] {
        s.run("layout.seriesPage", &json!({"page": page})).unwrap();
        s.notices.clear();
        give(&mut s, legend, json!({"Units": {"title": "name"}}));
        assert_eq!(details(&s, legend)["Units"]["Qa"], json!({"title": title}));
        assert_eq!(said(&mut s), []);
    }
}

/// A text is kept as the field has it, blanks at its ends too, as one given by label is; they alone
/// don't make the features of a class differ.
#[test]
fn a_text_keeps_the_blanks_at_its_ends() {
    let (mut s, legend) = units();
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Units").unwrap();
    let field = layer.dataset.field_index("name").unwrap();
    for (row, text) in [" Sand ", "Sand"].into_iter().enumerate() {
        layer.dataset.features.set_value(row, field, rustgis_data::Value::Text(text.into()));
    }
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    assert_eq!(details(&s, legend)["Units"]["Qa"], json!({"title": " Sand "}));
    assert_eq!(said(&mut s), []);
}

/// Two layers of one name share their details, as the legend looks them up by name: a class gets them
/// from the first of the two that has a feature in it.
#[test]
fn layers_of_one_name_are_read_together() {
    let (mut s, legend) = units();
    let more = "x,y,unit,name\n1,1,Qa,Second\n2,2,Kg,Granite\n";
    s.run("layer.addDataText", &json!({"fileName": "more.csv", "text": more, "name": "More"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "More", "type": "unique", "field": "unit"})).unwrap();
    s.map_mut().layers.iter_mut().find(|l| l.name == "More").unwrap().name = "units".into();
    let first = s.map().layers.iter().find(|l| l.name.eq_ignore_ascii_case("Units")).unwrap().name.clone();
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    let read = details(&s, legend).as_object().unwrap().values().next().unwrap().clone();
    assert_eq!(read["Kg"], json!({"title": "Granite"}));
    assert_eq!(read["Ks"], json!({"title": "Shale"}));
    assert_eq!(read["Qa"], json!({"title": if first == "units" { "Second" } else { "Alluvium" }}));
    // Qa's two layers differ.
    s.map_mut().layers.iter_mut().find(|l| l.name == "Units").unwrap().definition_query = Some("age <> 2".into());
    s.notices.clear();
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    let said = said(&mut s);
    assert!(said.len() == 1 && said[0].0.ends_with("the title of 1 class, from 'name' ('Qa')"), "{said:?}");
}

/// Of two layers of one name, the one the frame draws gives the details, wherever it is in the map;
/// one that is off or out of its scale range gives those of the classes that only it has.
#[test]
fn a_drawn_layer_comes_before_a_hidden_one_of_its_name() {
    for (case, hide) in
        [("off", (|l| l.visible = false) as fn(&mut rustgis_map::Layer)), ("out of its scale range", |l| l.min_scale = Some(1.0))]
    {
        for hidden in ["Units", "More"] {
            let (mut s, legend) = units();
            let more = "x,y,unit,name\n1,1,Ks,Second\n2,2,Kg,Granite\n";
            s.run("layer.addDataText", &json!({"fileName": "more.csv", "text": more, "name": "More"})).unwrap();
            s.run("layer.symbology", &json!({"layer": "More", "type": "unique", "field": "unit"})).unwrap();
            for l in s.map_mut().layers.iter_mut().filter(|l| l.name == "Units" || l.name == "More") {
                if l.name == hidden {
                    hide(l);
                }
                l.name = "Units".into();
            }
            give(&mut s, legend, json!({"Units": {"title": "name"}}));
            let read = details(&s, legend)["Units"].clone();
            let ks = if hidden == "Units" { "Second" } else { "Shale" };
            assert_eq!(read["Ks"], json!({"title": ks}), "{hidden} {case}");
            assert_eq!((&read["Kg"], &read["Tv"]), (&json!({"title": "Granite"}), &json!({"title": "Basalt"})), "{hidden} {case}");
        }
    }
}

/// The layer drawn is the one the frame's map theme shows, whatever the map shows.
#[test]
fn the_frames_theme_says_which_layer_is_drawn() {
    for (shown, ks) in [("Units", "Shale"), ("More", "Second")] {
        let (mut s, legend) = units();
        let more = "x,y,unit,name\n1,1,Ks,Second\n";
        s.run("layer.addDataText", &json!({"fileName": "more.csv", "text": more, "name": "More"})).unwrap();
        s.run("layer.symbology", &json!({"layer": "More", "type": "unique", "field": "unit"})).unwrap();
        for of_theme in [true, false] {
            for l in s.map_mut().layers.iter_mut().filter(|l| l.name == "Units" || l.name == "More") {
                l.visible = (l.name == shown) == of_theme;
            }
            if of_theme {
                s.run("map.theme.add", &json!({"name": "Sheet"})).unwrap();
            }
        }
        for l in s.map_mut().layers.iter_mut().filter(|l| l.name == "More") {
            l.name = "Units".into();
        }
        let frame: u64 = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "mapFrame").unwrap().id.into();
        s.run("layout.update", &json!({"element": frame, "theme": "Sheet"})).unwrap();
        give(&mut s, legend, json!({"Units": {"title": "name"}}));
        assert_eq!(details(&s, legend)["Units"]["Ks"], json!({"title": ks}), "{shown}");
    }
}

/// The label of one's `<all other values>` is that row's in the other too, where it is a class: its
/// features are counted with those, and it isn't read.
#[test]
fn the_other_values_of_a_layer_of_the_same_name_are_not_read_either() {
    let (mut s, legend) = units();
    let more = "x,y,unit,name\n1,1,Rest,Mine\n2,2,Zz,Not listed\n3,3,Kg,Granite\n";
    s.run("layer.addDataText", &json!({"fileName": "more.csv", "text": more, "name": "More"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "More", "type": "unique", "field": "unit"})).unwrap();
    for l in &mut s.map_mut().layers {
        let rustgis_map::Renderer::Unique { classes, other_label, .. } = &mut l.renderer else { continue };
        *other_label = Some(if l.name == "More" { "Others" } else { "Rest" }.into());
        classes.retain(|(k, _)| k != "Tv" && k != "Zz");
        l.name = "Units".into();
    }
    s.notices.clear();
    give(&mut s, legend, json!({"Units": {"title": "name"}}));
    let read = details(&s, legend)["Units"].clone();
    assert_eq!((&read["Rest"], &read["Kg"]), (&Value::Null, &json!({"title": "Granite"})));
    let unread = |n: &str, label: &str| {
        format!(
            "'Units': class details weren't read for the {n} under '{label}', as that row can hold several classes: give them by that label"
        )
    };
    let said: Vec<String> = said(&mut s).into_iter().map(|(text, _)| text).filter(|t| t.contains("weren't read")).collect();
    assert!(said.len() == 2 && said.contains(&unread("2 features", "Rest")) && said.contains(&unread("1 feature", "Others")), "{said:?}");
}

/// Classes may themselves be called `code`, `title` or `text`: what such a key holds says which form
/// it is, an object for a class and a field's name for a field.
#[test]
fn a_class_called_code_is_told_from_a_field() {
    let mut s = world();
    let text = "x,y,kind,name\n1,1,code,The code\n2,2,title,The title\n";
    s.run("layer.addDataText", &json!({"fileName": "kinds.csv", "text": text, "name": "Kinds"})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Kinds", "type": "unique", "field": "kind"})).unwrap();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    give(&mut s, legend, json!({"Kinds": {"code": {"title": "By label"}, "title": null}}));
    assert_eq!(details(&s, legend), json!({"Kinds": {"code": {"title": "By label"}}}));
    give(&mut s, legend, json!({"Kinds": {"title": "name"}}));
    let read = json!({"Kinds": {"code": {"title": "The code"}, "title": {"title": "The title"}}});
    assert_eq!(details(&s, legend), read);
    for mixed in [
        json!({"code": {"title": "a"}, "title": "name"}),
        json!({"code": null, "title": "name"}),
        json!({"title": "name", "Africa": {"title": "a"}}),
        json!({"title": "name", "note": "name"}),
    ] {
        let err = s.run("layout.update", &json!({"element": legend, "classDetails": {"Kinds": mixed}})).unwrap_err();
        assert!(err.contains("classDetails is an object") && err.contains("<field>"), "{mixed}: {err}");
        assert_eq!(details(&s, legend), read);
    }
}

#[test]
fn fields_that_cannot_be_read_are_refused_and_change_nothing() {
    let (mut s, legend) = units();
    s.run("layout.update", &json!({"element": legend, "classLabels": {"Units": {"Ks": "Cretaceous"}}})).unwrap();
    for (given, said) in [
        (json!({"Units": {"title": "nmae"}}), "'Units' has no field 'nmae'"),
        (json!({"Units": {"title": " "}}), "'Units' has no field ' '"),
        (json!({"Rivers": {"title": "name"}}), "'Rivers' has no classes of features to read details for"),
        (json!({"Roads": {"title": "name"}}), "no layer 'Roads'"),
        (json!({"Units": {"code": "unit"}, "UNITS": {"code": "gone"}}), "classDetails names layer 'Units' twice"),
        // A title takes the label's place, read or given.
        (json!({"Units": {"title": "name"}}), "'Ks' of 'Units' has a text in classLabels and a title"),
    ] {
        let before = serde_json::to_value(&s.project).unwrap();
        let err = s.run("layout.update", &json!({"element": legend, "title": "Changed", "classDetails": given})).unwrap_err();
        assert!(err.contains(said), "{given}: {err}");
        assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{given}");
    }
    // The code beside that label is free.
    give(&mut s, legend, json!({"Units": {"code": "unit"}}));
}

/// A legend gives details to at most 1000 classes, read from fields too.
#[test]
fn more_classes_than_a_legend_details_are_refused() {
    for (classes, more) in [(1000, 0), (600, 401)] {
        let mut s = world();
        for (name, n) in [("Many", classes), ("More", more)].into_iter().filter(|(_, n)| *n > 0) {
            let rows: String = (0..n).map(|i| format!("1,1,c{i},Title {i}\n")).collect();
            let file = json!({"fileName": "many.csv", "text": format!("x,y,kind,name\n{rows}"), "name": name});
            s.run("layer.addDataText", &file).unwrap();
            s.run("layer.symbology", &json!({"layer": name, "type": "unique", "field": "kind", "maxClasses": 1000})).unwrap();
        }
        s.run("layout.new", &json!({"template": "map"})).unwrap();
        let legend: u64 = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
        let fields = json!({"title": "name"});
        let given = if more > 0 { json!({"Many": fields, "More": fields}) } else { json!({"Many": fields}) };
        let out = s.run("layout.update", &json!({"element": legend, "classDetails": given}));
        if classes + more > 1000 {
            let err = out.unwrap_err();
            assert!(err.contains("a legend can give details to at most 1000 classes"), "{err}");
            assert_eq!(details(&s, legend), Value::Null);
        } else {
            out.unwrap();
            assert_eq!(details(&s, legend)["Many"].as_object().unwrap().len(), classes);
        }
    }
}

/// A layer read from its file a part at a time holds the view's features alone.
#[test]
fn a_layer_read_a_part_at_a_time_is_refused() {
    let (mut s, legend) = units();
    s.map_mut().layers.iter_mut().find(|l| l.name == "Units").unwrap().dataset.windowed = true;
    let err = s.run("layout.update", &json!({"element": legend, "classDetails": {"Units": {"title": "name"}}})).unwrap_err();
    assert!(err.contains("Units: load all its features first (Layers › Load All Features)"), "{err}");
    give(&mut s, legend, json!({"Units": {"Qa": {"title": "By label"}}}));
}

/// A saved command that reads fields needs a reader that knows the form, which an older one refuses;
/// the legend it makes needs only what one given class by class does.
#[test]
fn a_saved_command_that_reads_fields_requires_its_capability() {
    const TITLES: &str = "layout-legend-class-titles";
    const FIELDS: &str = "layout-legend-class-fields";
    let needs = |p: &Project| {
        let all = serde_json::to_value(p).unwrap()["requires"].clone();
        [TITLES, FIELDS].into_iter().filter(|n| all.as_array().is_some_and(|r| r.contains(&json!(n)))).collect::<Vec<_>>()
    };
    let (mut s, legend) = units();
    let read = json!({"Units": {"title": "name"}});
    give(&mut s, legend, read.clone());
    assert_eq!(needs(&s.project), [TITLES]);
    let script = json!({"script": format!("layout.update {}", json!({"element": 3, "classDetails": read}))});
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "classDetails": read}), &[FIELDS][..]),
        ("layout.update", json!({"element": 3, "classDetails": read}), &[FIELDS]),
        ("script.run", script, &[FIELDS]),
        ("layout.update", json!({"element": 3, "classDetails": {"Units": {"title": {"title": "t"}}}}), &[TITLES]),
        ("layout.update", json!({"element": 3, "classDetails": {"Units": {"title": null}}}), &[]),
    ] {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        assert_eq!(needs(&p), required, "{id} {params}");
        let reopened = Project::from_json(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(serde_json::to_value(&reopened.tasks).unwrap(), serde_json::to_value(&p.tasks).unwrap(), "{id} {params}");
    }
}
