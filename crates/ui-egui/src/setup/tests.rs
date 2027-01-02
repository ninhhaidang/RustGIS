use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use rustgis_engine::data::error::ErrorCode;
use rustgis_engine::map::Basemap;
use serde_json::{Value, json};

use crate::{LeftPane, RightPane, RustGisApp, Services, ribbon};

type Prefs = Arc<Mutex<BTreeMap<String, String>>>;

fn prefs(of: &[(&str, &str)]) -> Prefs {
    Arc::new(Mutex::new(of.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()))
}

/// The language a visit asked for (the web app's `?lang=`) is saved nowhere, and comes back too.
#[test]
fn leaving_a_setup_goes_back_to_the_language_of_the_visit() {
    let mut app = started(&prefs(&[]));
    app.ui.language = "de".into();
    open(&mut app, lesson()).unwrap();
    assert_eq!(app.ui.language, "pt");
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert_eq!(app.ui.language, "de");
}

/// A setup from a web address (`?setup=`) is there as the app starts, named after its file when
/// it has no name; one that doesn't come, or isn't a setup, is said once and changes nothing.
#[test]
fn a_setup_from_a_web_address_is_what_the_app_starts_with() {
    let url = "https://example.org/class/lesson1.rgissetup?key=s3cret#top";
    let mut file = lesson();
    file.as_object_mut().unwrap().remove("name");
    let mut app = started(&prefs(&[]));
    app.open_setup_link(url, Ok(file.to_string().into_bytes()), None);
    app.start(&crate::Start::default()).unwrap();
    assert_eq!(app.setup.name(), Some("lesson1"));
    assert_eq!(app.session.map().basemap, Basemap::Blank);
    assert!(app.session.map().layers.is_empty(), "the setup starts with a blank map");

    let huge = vec![b' '; crate::SETUP_MAX_BYTES + 1];
    for (fetched, why) in [
        (Err("HTTP 404".to_string()), "HTTP 404"),
        (Err(format!("{url}: no answer from {url}")), "no answer from"),
        (Err(ErrorCode::NetworkUnreachable.message("no route")), "no route"),
        (Ok(b"<html>".to_vec()), "can't be opened"),
        (Ok(vec![0xff]), "can't be opened"),
        (Ok(huge), "too large"),
    ] {
        let mut app = started(&prefs(&[]));
        let before = set_now(&app);
        app.open_setup_link(url, fetched, None);
        let said: Vec<&str> = app.session.notices.iter().filter(|n| n.error).map(|n| n.text.as_str()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains(why) && said[0].contains("lesson1.rgissetup"), "{said:?}");
        assert!(!said[0].contains("s3cret"), "{said:?}");
        assert!(!said[0].contains("opened, so nothing changed: https"), "the address is said once: {said:?}");
        assert!(said[0].find("[error.").is_none_or(|at| at == 0), "a code leads the notice: {said:?}");
        assert_eq!((set_now(&app), app.setup.name()), (before, None));
    }
}

/// The map a setup asks for is the first one, whatever Settings › Start-up holds: its basemap, view
/// and project are the setup's until it is left. What the setup leaves out stays the user's own.
#[test]
fn the_first_map_is_the_setups_over_the_users_own_start_up() {
    let own = [
        ("start_basemap", "midnight"),
        ("start_projection", "EPSG:3857"),
        ("start_extent", "100,0,120,20"),
        ("start_project", "file:/no/such/own.rgis"),
    ];
    let mut app = started(&prefs(&own));
    assert_eq!(app.ui.start_basemap.map(|(b, _)| b), Some(Basemap::Midnight), "the user's own is read");
    assert!(app.ui.start_with.opens_a_file());
    open(&mut app, lesson()).unwrap();
    app.start(&crate::Start::default()).unwrap();
    let map = app.session.map();
    assert_eq!((map.basemap, map.projection.code().as_str(), map.layers.len()), (Basemap::Blank, "EPSG:3035", 0));
    assert!(!app.session.notices.iter().any(|n| n.error), "the user's own project isn't asked for");

    let mut app = started(&prefs(&own[..1]));
    open(&mut app, setup(json!({"map": {"projection": "EPSG:3035"}}))).unwrap();
    app.start(&crate::Start::default()).unwrap();
    let map = app.session.map();
    assert_eq!((map.basemap, map.projection.code().as_str()), (Basemap::Midnight, "EPSG:3035"));
}

/// The language a link asks for itself is the visit's, whatever the setup says, and still is
/// once the setup is left. A name taken from the address has its escapes read.
#[test]
fn the_links_own_language_comes_before_the_setups() {
    let mut file = lesson();
    file.as_object_mut().unwrap().remove("name");
    assert_eq!(file["settings"]["language"], "pt");
    let mut app = started(&prefs(&[]));
    app.ui.language = "ja".into();
    let url = "https://example.org/Aula%201%20%C3%A1rea.rgissetup";
    app.open_setup_link(url, Ok(file.to_string().into_bytes()), crate::i18n::Lang::from_code("ja"));
    assert_eq!((app.ui.language.as_str(), app.setup.name()), ("ja", Some("Aula 1 área")));
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert_eq!(app.ui.language, "ja");
}

/// A setup with no name of its own isn't named after the folder or the host it came from.
#[test]
fn an_address_without_a_setup_file_gives_no_name() {
    let mut file = lesson();
    file.as_object_mut().unwrap().remove("name");
    let bytes = file.to_string().into_bytes();
    for (url, name) in [
        ("https://example.org/class/lesson1.rgissetup?key=1", "lesson1"),
        ("https://example.org/", "Setup"),
        ("https://example.org", "Setup"),
        ("https://example.org/class/", "Setup"),
        ("https://example.org/download?id=3", "Setup"),
    ] {
        let mut app = started(&prefs(&[]));
        super::open_link(&mut app, url, Ok(bytes.clone())).unwrap();
        assert_eq!(app.setup.name(), Some(name), "{url}");
    }
}

/// Each built-in setup shows its own tabs and Settings and Help, and is left as a file's is.
#[test]
fn the_built_in_setups_show_their_tabs() {
    for (id, name, tabs) in super::BUILT_IN {
        let mut app = started(&prefs(&[("hidden_tabs", "Edit"), ("hidden_groups", r#"[["Home","Inspect"]]"#)]));
        app.run("ui.setup", json!({"builtIn": id})).unwrap();
        assert!(app.ui.hidden_groups.is_empty(), "its tabs are whole");
        assert_eq!(app.setup.name(), Some(name));
        let shown: Vec<String> = ribbon::all_tabs(&app).into_iter().map(|(t, _)| t).filter(|t| !app.ui.hidden_tabs.contains(t)).collect();
        let own: Vec<&str> = shown.iter().map(String::as_str).filter(|t| !ribbon::FIXED_TABS.contains(t)).collect();
        assert_eq!(own, tabs, "every tab it names is here, and no other shows");
        assert!(ribbon::FIXED_TABS.iter().all(|t| shown.iter().any(|s| s == t)));
        app.run("ui.setup", json!({"leave": true})).unwrap();
        assert_eq!(app.ui.hidden_tabs, ["Edit"]);
    }
    let mut app = started(&prefs(&[]));
    let why = app.run("ui.setup", json!({"builtIn": "exam"})).unwrap_err();
    assert!(why.contains("explore, make"), "{why}");
}

/// What the user keeps as their own stays as it is when a setup names it, with a notice, and the
/// rest of the setup applies. The choice is saved as theirs, also with a setup in use.
#[test]
fn a_setup_leaves_alone_what_is_always_mine() {
    let saved = prefs(&[("language", "de"), ("ui_scale", "1.5")]);
    let mut app = started(&saved);
    let scale = app.ui.interface_scale;
    open(&mut app, setup(json!({"map": {"basemap": "blank"}}))).unwrap();
    app.run("ui.setup", json!({"mine": ["language", "scale", "language"]})).unwrap();
    assert_eq!(saved.lock().unwrap().get(super::MINE).map(String::as_str), Some("scale,language"));

    open(&mut app, lesson()).unwrap();
    assert_eq!((app.ui.language.as_str(), app.ui.interface_scale), ("de", scale));
    assert!(app.ui.measurement_imperial, "the rest is the setup's");
    let said = app.session.notices.iter().filter(|n| n.text.contains("Kept as yours")).count();
    assert_eq!(said, 1);
    // Kept, the setup's settings become the user's, but not those.
    app.run("ui.setup", json!({"keep": true})).unwrap();
    assert_eq!(saved.lock().unwrap().get("language").map(String::as_str), Some("de"));

    app.run("ui.setup", json!({"mine": []})).unwrap();
    open(&mut app, lesson()).unwrap();
    assert_eq!(app.ui.language, "pt");
    assert!(app.run("ui.setup", json!({"mine": ["extensions"]})).is_err(), "only what a person's own needs decide");
}

/// Without saved preferences (a shell with none), the choice lasts while the app is open.
#[test]
fn what_is_always_mine_holds_without_saved_preferences() {
    let mut app = RustGisApp::with_sample();
    app.ui.language = "de".into();
    app.run("ui.setup", json!({"mine": ["language"]})).unwrap();
    open(&mut app, lesson()).unwrap();
    assert_eq!(app.ui.language, "de");
}

/// A part of a newer version's list stays in it when the user changes theirs here.
#[test]
fn what_a_newer_version_keeps_as_mine_stays() {
    let saved = prefs(&[(super::MINE, "theme,font")]);
    let mut app = started(&saved);
    assert_eq!(app.run("ui.setup", json!({"mine": ["language"]})).unwrap()["mine"], json!(["language"]));
    assert_eq!(saved.lock().unwrap()[super::MINE], "language,font");
}

/// A choice the shell couldn't save (a browser with its storage full) still counts while the app is
/// open, over the older one it has saved.
#[test]
fn what_is_always_mine_holds_when_it_cannot_be_saved() {
    let mut app = RustGisApp::with_sample().with_services(crate::Services {
        load_pref: Some(Box::new(|key| (key == super::MINE).then(String::new))),
        save_pref: Some(Box::new(|_, _| {})),
        ..Default::default()
    });
    app.ui.language = "de".into();
    assert_eq!(app.run("ui.setup", json!({"mine": ["language"]})).unwrap()["mine"], json!(["language"]));
    open(&mut app, lesson()).unwrap();
    assert_eq!(app.ui.language, "de");
}

/// What the command names stands in for the user's own ribbon: a group they hide is in the file as
/// shown, and with only tabs or only groups, nothing of the other kind is hidden.
#[test]
fn a_saved_ribbon_takes_nothing_from_the_users_own() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lesson.rgissetup").display().to_string();
    let mut app = started(&prefs(&[("hidden_tabs", "Edit"), ("hidden_groups", r#"[["Home","Inspect"]]"#)]));
    assert_eq!(app.ui.hidden_groups.len(), 1);
    let mut save = |p: Value| -> Value {
        let mut p = p;
        p["save"] = json!(path);
        app.run("ui.setup", p).unwrap();
        serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap()["interface"].clone()
    };
    let own = save(json!({}));
    assert!(!own["tabs"].to_string().contains("Edit") && own["groups"].get("Home").is_some(), "{own}");
    let tabs = save(json!({"tabs": ["Home", "Edit"]}));
    assert_eq!((&tabs["tabs"], &tabs["groups"]), (&json!(["Home", "Edit"]), &json!({})));
    let groups = save(json!({"groups": {"Style": ["Effects"]}}));
    assert!(groups["tabs"].to_string().contains("Edit"), "{groups}");
    assert_eq!(groups["groups"], json!({"Style": ["Effects"]}));
}

/// The command saves the tabs and groups it is given, not the ribbon's; a name that isn't here, or
/// tabs without the ribbon part, saves nothing.
#[test]
fn a_setup_is_saved_with_the_tabs_and_groups_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lesson.rgissetup").display().to_string();
    let mut app = started(&prefs(&[("hidden_tabs", "Edit")]));
    for bad in [
        json!({"save": path, "tabs": ["Home", "Hom"]}),
        json!({"save": path, "groups": {"Style": ["Efects"]}}),
        json!({"save": path, "tabs": ["Home"], "parts": ["theme"]}),
        json!({"save": path, "tabs": "Home"}),
        json!({"save": path, "groups": {"Style": "Effects"}}),
    ] {
        assert!(app.run("ui.setup", bad.clone()).is_err(), "{bad}");
        assert!(!std::path::Path::new(&path).exists());
    }
    // A key given as null is one not given: the window opens, as for `{"save": true}` alone.
    app.run("ui.setup", json!({"save": true, "tabs": null, "parts": null})).unwrap();
    assert!(app.setup.saving.take().is_some());
    app.run("ui.setup", json!({"save": path, "tabs": ["Home", "Style"], "groups": {"Style": ["Drawing", "Effects"]}})).unwrap();
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(file["interface"]["tabs"], json!(["Home", "Style"]));
    assert_eq!(file["interface"]["groups"], json!({"Style": ["Effects", "Drawing"]}));
    assert_eq!((app.ui.hidden_tabs.as_slice(), app.ui.hidden_groups.len()), (&["Edit".to_string()][..], 0), "the ribbon is as it was");
}

/// The app as it starts with `prefs`.
fn started(prefs: &Prefs) -> RustGisApp {
    let (load, save) = (prefs.clone(), prefs.clone());
    RustGisApp::with_sample().with_services(Services {
        load_pref: Some(Box::new(move |k| load.lock().ok()?.get(k).cloned())),
        save_pref: Some(Box::new(move |k, v| {
            if let Ok(mut saved) = save.lock() {
                saved.insert(k.into(), v.into());
            }
        })),
        ..Default::default()
    })
}

fn open(app: &mut RustGisApp, setup: Value) -> Result<(), String> {
    super::open_bytes(app, "class.rgissetup", setup.to_string().as_bytes())
}

fn setup(sections: Value) -> Value {
    let mut file = json!({"format": "rustgis-setup", "version": 1, "name": "Lesson 1"});
    for (key, section) in sections.as_object().into_iter().flatten() {
        file[key] = section.clone();
    }
    file
}

fn lesson() -> Value {
    setup(json!({
        "interface": {
            "tabs": ["Home", "Style"],
            "groups": {"Style": ["Drawing", "Effects"]},
            "quickAccess": ["map.zoomFull"],
            "panes": {"left": "catalog", "right": "symbology", "open": ["symbology", "history"]},
            "tab": "Style",
        },
        "map": {"basemap": "blank", "color": "#F4EFE6", "projection": "EPSG:3035", "extent": [-10.0, 35.0, 30.0, 60.0], "start": "blank"},
        "settings": {
            "theme": "Dark", "scale": 1.25, "language": "pt", "units": "imperial", "extensions": {"imagery": true},
        },
    }))
}

/// What the preferences the lesson names give.
fn set_now(app: &RustGisApp) -> Value {
    json!({
        "tabs": app.ui.hidden_tabs, "groups": app.ui.hidden_groups, "quick": app.ui.quick_access,
        "basemap": format!("{:?}", app.ui.start_basemap), "projection": app.ui.start_projection, "extent": app.ui.start_extent,
        "start": app.ui.start_with.json(), "theme": app.ui.theme_name, "dark": [app.ui.dark, app.ui.dark_follows_system],
        "scale": app.ui.interface_scale, "language": app.ui.language, "imperial": app.ui.measurement_imperial,
        "imagery": app.session.extensions().is_on("imagery"),
    })
}

fn style_groups_shown(app: &RustGisApp) -> Vec<String> {
    let hidden = |g: &str| app.ui.hidden_groups.iter().any(|(t, h)| t == "Style" && h == g);
    ribbon::groups::of_tab(app, "Style").into_iter().map(|(id, _)| id).filter(|id| !hidden(id)).collect()
}

fn mine() -> Prefs {
    prefs(&[
        ("hidden_tabs", "Edit"),
        ("hidden_groups", r#"[["Home","Inspect"]]"#),
        ("quick_access", "ui.saveAs"),
        ("start_basemap", "ocean"),
        ("ui_scale", "1.5"),
        ("extensions", r#"{"from-newer":true}"#),
    ])
}

#[test]
fn a_setup_lasts_until_it_is_left_and_saves_nothing_of_the_users() {
    let saved = mine();
    let mut app = started(&saved);
    let (before, at_start) = (saved.lock().unwrap().clone(), set_now(&app));
    (app.ui.left, app.ui.right, app.ui.right_open) = (Some(LeftPane::Contents), None, Vec::new());
    open(&mut app, lesson()).unwrap();

    assert!(app.ui.hidden_tabs.contains(&"View".into()) && !app.ui.hidden_tabs.contains(&"Style".into()));
    assert_eq!(style_groups_shown(&app), ["Effects", "Drawing"]);
    assert_eq!(app.ui.quick_access, ["map.zoomFull"]);
    assert_eq!(app.ui.start_basemap.map(|(b, p)| (b, p.unwrap().hex())), Some((Basemap::Blank, "#F4EFE6".into())));
    assert_eq!(app.ui.start_projection, "EPSG:3035");
    assert_eq!(app.ui.start_with, crate::StartWith::Blank);
    assert_eq!((app.ui.theme_name.as_str(), app.ui.dark, app.ui.interface_scale), ("Dark", true, 1.25));
    assert_eq!((app.ui.language.as_str(), app.ui.measurement_imperial), ("pt", true));
    assert!(app.session.extensions().is_on("imagery"));
    assert_eq!((app.ui.left, app.ui.right, app.ui.tab.as_str()), (Some(LeftPane::Catalog), Some(RightPane::Symbology), "Style"));
    assert_eq!(app.session.new_map_basemap, Some(Basemap::Blank), "new maps take it at once");

    // What is changed by hand of what the setup names stays in the setup; the rest is the user's.
    app.run("ui.measurementUnits", json!({"units": "metric"})).unwrap();
    app.run("ui.customizeRibbon", json!({"tab": "Data"})).unwrap();
    crate::extensionsui::persist(&mut app);
    assert_eq!(*saved.lock().unwrap(), before);
    app.run("ui.askLayers", json!({"on": false})).unwrap();
    assert_eq!(saved.lock().unwrap().get("ask_file_layers").map(String::as_str), Some("off"));

    assert_eq!(set_now(&started(&saved)), at_start, "started again without it");
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert_eq!(set_now(&app), at_start);
    assert_eq!((app.ui.left, app.ui.right), (Some(LeftPane::Contents), None));
    assert!(app.run("ui.setup", json!({"leave": true})).is_err(), "none in use");
}

#[test]
fn a_setup_kept_is_the_users_own_at_the_next_start() {
    let saved = mine();
    let mut app = started(&saved);
    open(&mut app, lesson()).unwrap();
    let of_the_setup = set_now(&app);
    // Kept as the setup is, not as Show Everything shows it.
    app.run("ui.setup", json!({"everything": true})).unwrap();
    app.run("ui.setup", json!({"keep": true})).unwrap();
    assert_eq!(app.setup.name(), None);
    assert_eq!(set_now(&app), of_the_setup);
    assert_eq!(set_now(&started(&saved)), of_the_setup);
    assert!(saved.lock().unwrap()["extensions"].contains("from-newer"), "what the setup doesn't name of it stays");
    // The preferences are the user's again.
    app.run("ui.measurementUnits", json!({"units": "metric"})).unwrap();
    assert_eq!(saved.lock().unwrap()["measurement_units"], "metric");
}

#[test]
fn a_saved_list_that_cannot_be_read_is_not_written_over_by_keeping_a_setup() {
    let saved = prefs(&[("hidden_groups", "not a list"), ("extensions", "nor this")]);
    let mut app = started(&saved);
    open(&mut app, lesson()).unwrap();
    app.run("ui.setup", json!({"keep": true})).unwrap();
    app.run("ui.customizeRibbon", json!({"tab": "Style", "group": "Layer"})).unwrap();
    app.run("extension.enable", json!({"id": "imagery", "enabled": false})).unwrap();
    crate::extensionsui::persist(&mut app);
    let saved = saved.lock().unwrap();
    assert_eq!((saved["hidden_groups"].as_str(), saved["extensions"].as_str()), ("not a list", "nor this"));
    assert_eq!(saved["ui_scale"], "1.25");
    assert!(app.session.notices.iter().any(|n| n.text.contains("can't be read, so they are left")));
}

/// The groups hidden while the saved list can't be read come back after a setup, and after Show
/// Everything, as they last until the app closes. So do those of a setup kept meanwhile.
#[test]
fn groups_hidden_without_a_readable_list_come_back_after_a_setup() {
    let mut app = started(&prefs(&[("hidden_groups", "not a list")]));
    app.run("ui.customizeRibbon", json!({"tab": "Home", "group": "Inspect"})).unwrap();
    let inspect = [("Home".to_string(), "Inspect".to_string())];
    assert_eq!(app.ui.hidden_groups, inspect);
    app.run("ui.setup", json!({"builtIn": "make"})).unwrap();
    assert!(app.ui.hidden_groups.is_empty());
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert_eq!(app.ui.hidden_groups, inspect);

    // A setup that names no groups, under Show Everything.
    open(&mut app, setup(json!({"interface": {"tabs": ["Home"]}}))).unwrap();
    for on in [true, false] {
        app.run("ui.setup", json!({"everything": on})).unwrap();
        assert_eq!(app.ui.hidden_groups.is_empty(), on);
    }
    app.run("ui.setup", json!({"leave": true})).unwrap();

    open(&mut app, setup(json!({"interface": {"groups": {"Home": ["Project"]}}}))).unwrap();
    let kept = app.ui.hidden_groups.clone();
    app.run("ui.setup", json!({"keep": true})).unwrap();
    app.run("ui.setup", json!({"builtIn": "make"})).unwrap();
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert_eq!(app.ui.hidden_groups, kept);
}

#[test]
fn show_everything_goes_back_to_the_setup() {
    let mut app = started(&mine());
    open(&mut app, lesson()).unwrap();
    let hidden = (app.ui.hidden_tabs.clone(), app.ui.hidden_groups.clone());
    for _ in 0..2 {
        app.run("ui.setup", json!({"everything": true})).unwrap();
        assert!(app.ui.hidden_tabs.is_empty() && app.ui.hidden_groups.is_empty());
        app.ui.tab = "View".into();
    }
    assert_eq!(app.run("ui.setup", json!({})).unwrap(), json!({"name": "Lesson 1", "everything": true, "mine": []}));
    app.run("ui.setup", json!({"everything": false})).unwrap();
    assert_eq!((app.ui.hidden_tabs.clone(), app.ui.hidden_groups.clone()), hidden);
    assert_eq!(app.ui.tab, "Home", "not left on a tab that is hidden again");
    // A setup that names no tabs shows the user's hidden ones too, and hides them again.
    open(&mut app, setup(json!({"settings": {"units": "imperial"}}))).unwrap();
    assert_eq!(app.ui.hidden_tabs, ["Edit"]);
    app.run("ui.setup", json!({"everything": true})).unwrap();
    assert!(app.ui.hidden_tabs.is_empty());
    app.run("ui.setup", json!({"everything": false})).unwrap();
    assert_eq!(app.ui.hidden_tabs, ["Edit"]);
}

#[test]
fn a_second_setup_leaves_nothing_of_the_first() {
    let saved = mine();
    let second = setup(json!({"name": "Lesson 2", "settings": {"units": "imperial"}}));
    let (mut app, mut alone) = (started(&saved), started(&saved));
    open(&mut app, lesson()).unwrap();
    open(&mut app, second.clone()).unwrap();
    open(&mut alone, second).unwrap();
    assert_eq!(app.setup.name(), Some("Lesson 2"));
    assert_eq!(set_now(&app), set_now(&alone));
}

#[test]
fn a_setup_opens_alike_on_another_computer_in_another_language() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Lesson 1.rgissetup");
    let mut teacher = started(&prefs(&[("language", "pt")]));
    open(&mut teacher, lesson()).unwrap();
    teacher
        .run("ui.setup", json!({"save": path, "parts": ["ribbon", "quickAccess", "panes", "basemap", "projection", "extent", "start"]}))
        .unwrap();

    let mut student = started(&prefs(&[("language", "de"), ("hidden_tabs", "Home")]));
    // Dropped on the window or picked, it goes the way of any file.
    student.run("ui.addFile", json!({"path": path})).unwrap();
    assert_eq!(student.setup.name(), Some("Lesson 1"));
    assert_eq!(student.ui.language, "de", "a part that wasn't saved");
    let of = |app: &RustGisApp| {
        let mut now = set_now(app);
        for own in ["theme", "dark", "scale", "language", "imperial", "imagery"] {
            now.as_object_mut().unwrap().remove(own);
        }
        // The student's computer has no Imagery tab on.
        now["tabs"].as_array_mut().unwrap().retain(|t| t != "extension:imagery");
        now
    };
    assert_eq!(of(&student), of(&teacher));
    assert_eq!((student.ui.left, student.ui.right, &student.ui.tab), (teacher.ui.left, teacher.ui.right, &teacher.ui.tab));
}

#[test]
fn a_setup_leaves_the_open_project_as_it_is() {
    let mut app = started(&prefs(&[]));
    let (map, revision) = (app.session.map().clone(), app.session.revision);
    let look = |m: &rustgis_engine::map::Map| (m.basemap, m.paper, m.projection.code(), m.layers.len());
    open(&mut app, lesson()).unwrap();
    assert_eq!(look(app.session.map()), look(&map));
    assert_eq!(app.session.revision, revision);
    assert!(!app.session.dirty() && !app.session.can_undo());
    app.run("map.new", Value::Null).unwrap();
    for new in ["map.new", "project.new"] {
        app.session.view_size = (1000.0, 700.0);
        app.run(new, Value::Null).unwrap();
        let map = app.session.map();
        assert_eq!((map.basemap, map.projection.code().as_str()), (Basemap::Blank, "EPSG:3035"), "{new}");
        let extent = app.run("map.extent", json!({})).unwrap()["extent"].clone();
        let (west, east) = (extent[0].as_f64().unwrap(), extent[2].as_f64().unwrap());
        assert!(west < -10.0 && west > -60.0 && east > 30.0 && east < 90.0, "{new}: {extent}");
    }
    // Without the setup they are for the start of RustGIS, as before.
    app.run("ui.setup", json!({"leave": true})).unwrap();
    app.run("project.new", Value::Null).unwrap();
    assert_eq!(app.session.map().projection.code(), "mercator");
}

#[test]
fn a_saved_setup_holds_nothing_of_the_computer_or_its_accounts() {
    let secret = "s3cr3t";
    let at = format!("C:/Users/{secret}/start.rgis");
    let connections = format!(r#"{{"postgis":[{{"name":"{secret}","host":"{secret}","user":"{secret}"}}]}}"#);
    let saved = prefs(&[
        ("start_project", &crate::StartWith::File(at.clone()).pref()),
        ("last_project", &at),
        ("connections", &connections),
        ("geolibre_runner", &at),
        ("quick_access", &format!("plugin:{secret}:run,map.zoomFull")),
    ]);
    let mut app = started(&saved);
    app.ui.recent_projects = vec![at];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.rgissetup");
    let every: Vec<&str> = super::PARTS.iter().map(|(id, ..)| *id).collect();
    app.run("ui.setup", json!({"save": path, "name": "All", "parts": every})).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(!text.contains(secret), "{text}");
    assert!(text.contains("map.zoomFull"));
    // Left as they start, the interface scale isn't in it.
    app.run("ui.setup", json!({"save": path})).unwrap();
    let file: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(file["settings"]["scale"].is_null() && !file["settings"]["language"].is_null());
    assert_eq!(file["name"], "a", "named after its file");
}

#[test]
fn what_this_version_does_not_have_is_skipped_and_said() {
    let mut app = started(&prefs(&[]));
    let file = setup(json!({
        "interface": {"tabs": ["Home", "Holograms"], "groups": {"Home": ["Add", "Telepathy"], "Nowhere": ["X"], "View": ["Gone"]}, "tab": "Holograms"},
        "map": {"basemap": "mars", "projection": 7, "extent": [1.0, 1.0, 1.0000001, 1.0000001]},
        "settings": {"units": "imperial", "scale": 9, "theme": "Mine", "smell": true, "extensions": {"warp": true}},
    }));
    open(&mut app, file).unwrap();
    assert!(app.ui.measurement_imperial, "the rest is used");
    assert!(app.ui.hidden_tabs.contains(&"View".into()) && !app.ui.hidden_tabs.contains(&"Home".into()));
    assert!(!app.ui.hidden_groups.iter().any(|(t, _)| t == "View"), "a tab isn't left empty");
    let said = app.session.notices.iter().find(|n| n.text.contains("skipped")).expect("said").text.to_string();
    for name in ["Holograms", "Telepathy", "Nowhere", "Gone", "mars", "projection", "extent", "Mine", "smell", "warp"] {
        assert!(said.contains(name), "{name}: {said}");
    }
    assert!(said.contains("skipped (12)"), "{said}");
    let before = app.session.notices.len();
    open(&mut app, lesson()).unwrap();
    assert!(!app.session.notices[before..].iter().any(|n| n.text.contains("skipped")), "all of it was used");
}

#[test]
fn a_name_that_is_not_text_gives_way_to_the_files_and_is_said() {
    let mut app = started(&prefs(&[]));
    let mut file = lesson();
    file["name"] = json!(7);
    open(&mut app, file).unwrap();
    assert_eq!(app.setup.name(), Some("class"));
    assert!(app.session.notices.iter().any(|n| n.text.contains("skipped (1)") && n.text.ends_with("name")));
}

#[test]
fn a_damaged_file_changes_nothing_and_says_why() {
    let saved = mine();
    let mut app = started(&saved);
    open(&mut app, lesson()).unwrap();
    let before = set_now(&app);
    let whole = lesson().to_string();
    let files = [
        &whole.as_bytes()[..whole.len() / 2],
        b"",
        b"\xff\xfe",
        b"[]",
        br#"{"format": "other", "version": 1}"#,
        br#"{"format": "rustgis-setup"}"#,
        // A newer version's, whole or with a byte order mark: refused before the one in use is left.
        br#"{"format": "rustgis-setup", "version": 2, "settings": {"units": "metric"}}"#,
        b"\xef\xbb\xbf{\"format\": \"rustgis-setup\", \"version\": 2}",
    ];
    for bytes in files {
        let why = super::open_bytes(&mut app, "bad.rgissetup", bytes).unwrap_err();
        assert!(why.contains("bad.rgissetup") && why.contains("nothing changed"), "{why}");
        assert_eq!((app.setup.name(), set_now(&app)), (Some("Lesson 1"), before.clone()));
    }
    // The picker's and a drop's way too, and a file that isn't there.
    assert!(app.run("ui.setup", json!({"open": "C:/nowhere/gone.rgissetup"})).is_err());
    let said = app.session.notices.len();
    assert!(app.open_picked("bad.rgissetup", b"{").is_err());
    assert!(app.session.notices[said..].iter().any(|n| n.text.contains("bad.rgissetup")), "said, not only returned");
    // A file dropped on the window or double-clicked in the Browser pane, whose callers drop the error.
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("dropped.rgissetup");
    std::fs::write(&bad, "{").unwrap();
    let said = app.session.notices.len();
    assert!(crate::layerchooser::add_file(&mut app, &bad.display().to_string()).is_err());
    assert_eq!(app.session.notices[said..].iter().filter(|n| n.error).count(), 1);
    let huge = vec![b' '; crate::theme::MAX_THEME_BYTES as usize + 1];
    assert!(super::file_too_large("Bad.RGISSETUP", huge.len() as f64).is_some());
    assert_eq!(super::file_too_large("bad.rgissetup", huge.len() as f64 - 1.0), None);
    assert_eq!(super::file_too_large("roads.geojson", huge.len() as f64), None);
    assert!(super::open_bytes(&mut app, "bad.rgissetup", &huge).unwrap_err().contains("too large"));
    assert_eq!(set_now(&app), before);
}

#[test]
fn command_search_knows_what_the_setup_hides() {
    let mut app = started(&mine());
    assert!(!super::hides(&app, "Edit › Features"), "hidden by the user, not a setup");
    open(&mut app, setup(json!({"settings": {"units": "imperial"}}))).unwrap();
    assert!(!super::hides(&app, "Edit › Features"), "hidden by the user, whatever setup is in use");
    open(&mut app, lesson()).unwrap();
    let sql = crate::uicmds::ui_command("ui.pane.sql").and_then(|c| c.search).unwrap();
    for shown in ["Geoprocessing", "Workflows"] {
        open(&mut app, setup(json!({"interface": {"groups": {"Analyze": [shown]}}}))).unwrap();
        assert_eq!(super::hides(&app, sql), shown == "Workflows", "SQL is a button of Geoprocessing");
    }
    open(&mut app, lesson()).unwrap();
    for (location, hidden) in [
        ("View › Windows", true),
        ("Style › Layer", true),
        ("Style › Drawing › More", false),
        ("Home › Add", false),
        ("Settings › Theme", false),
    ] {
        assert_eq!(super::hides(&app, location), hidden, "{location}");
    }
    // The groups of Settings are always shown, though the user's list names one.
    let mut app = started(&prefs(&[("hidden_groups", r#"[["Settings","Theme"]]"#)]));
    open(&mut app, lesson()).unwrap();
    assert!(app.ui.hidden_groups.iter().any(|(tab, _)| tab == "Settings"));
    assert!(!super::hides(&app, "Settings › Theme"));
}

#[test]
fn plugins_are_not_in_a_saved_setup_and_stay_as_the_user_has_them() {
    use rustgis_engine::plugins;
    let id = "setup-secret";
    plugins::load(plugins::Package::from_zip(&plugins::testing::package(id, &[])).unwrap(), "test").unwrap();
    let mut app = started(&prefs(&[]));
    let places = |app: &RustGisApp| -> Vec<(String, String)> {
        let tabs = ribbon::all_tabs(app).into_iter().map(|(tab, _)| tab);
        let all: Vec<(String, String)> =
            tabs.flat_map(|tab| ribbon::groups::of_tab(app, &tab).into_iter().map(move |(group, _)| (tab.clone(), group))).collect();
        all.into_iter().filter(|(tab, group)| tab.contains(id) || group.contains(id)).collect()
    };
    let places = places(&app);
    assert!(!places.is_empty(), "the plugin has a place on the ribbon");
    // Save Setup's tree doesn't offer them, and the command refuses them by name.
    for (tab, group) in &places {
        assert!(!super::own_groups(&app, tab).iter().any(|(g, _)| g == group && g.starts_with("plugin:")));
        let name = if tab.starts_with("plugin:") { tab } else { group };
        for p in [json!({"save": true, "tabs": [name]}), json!({"save": true, "groups": {tab: [group]}})] {
            let why = app.run("ui.setup", p).unwrap_err();
            assert!(why.contains(name.as_str()), "{why}");
        }
    }
    // A group hidden on each tab, so that all of them are listed.
    app.run("ui.customizeRibbon", json!({"tab": "Plugins", "group": "Plugins"})).unwrap();
    app.ui.tab = places[0].0.clone();
    let every: Vec<&str> = super::PARTS.iter().map(|(id, ..)| *id).collect();
    let file = super::to_file(&app, "All", &every, &(app.ui.hidden_tabs.clone(), app.ui.hidden_groups.clone()));
    assert!(!file.to_string().contains("plugin:") && !file.to_string().contains(id), "{file}");
    open(&mut app, file).unwrap();
    for (tab, group) in places {
        assert!(!app.ui.hidden_tabs.contains(&tab) && !app.ui.hidden_groups.contains(&(tab, group)));
    }
}

#[test]
fn hides_and_buttons_this_version_does_not_list_are_kept() {
    let saved = prefs(&[
        ("hidden_tabs", "Edit,Terrain,extension:from-newer"),
        ("hidden_groups", r#"[["Home","From newer"],["Home","Inspect"]]"#),
        ("quick_access", "plugin:mine:run,ui.saveAs,ui.fromNewer"),
    ]);
    let mut app = started(&saved);
    open(&mut app, lesson()).unwrap();
    app.run("ui.setup", json!({"keep": true})).unwrap();
    let saved = saved.lock().unwrap();
    let tabs: Vec<&str> = saved["hidden_tabs"].split(',').collect();
    assert!(tabs.contains(&"extension:from-newer") && tabs.contains(&"Terrain"), "{tabs:?}");
    assert_eq!(tabs.iter().filter(|t| **t == "Edit").count(), 1, "{tabs:?}");
    assert!(saved["hidden_groups"].contains("From newer") && !saved["hidden_groups"].contains("Inspect"), "{}", saved["hidden_groups"]);
    assert_eq!(saved["quick_access"], "map.zoomFull,plugin:mine:run,ui.fromNewer");
}

#[test]
fn leaving_a_setup_that_names_no_language_keeps_the_one_chosen_meanwhile() {
    let saved = prefs(&[]);
    let mut app = started(&saved);
    open(&mut app, setup(json!({"settings": {"units": "imperial"}}))).unwrap();
    app.run("ui.language", json!({"code": "fr"})).unwrap();
    assert_eq!(saved.lock().unwrap().get("language").map(String::as_str), Some("fr"));
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert_eq!(app.ui.language, "fr");
}

#[test]
fn saving_writes_over_only_a_setup_this_version_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("there.rgissetup");
    let mut app = started(&prefs(&[]));
    app.services.path_picker = true;
    app.services.open_async = Some(Box::new(|_| ()));
    let newer = r#"{"format": "rustgis-setup", "version": 2, "holograms": true}"#;
    let with_mark = format!("\u{feff}{newer}");
    // Of this version, but with what this RustGIS can't use, which it says as it opens it.
    let more = r#"{"format":"rustgis-setup","version":1,"settings":{"units":"imperial","futureOption":true}}"#;
    super::open_bytes(&mut app, "more.rgissetup", more.as_bytes()).unwrap();
    assert!(app.ui.measurement_imperial && app.session.notices.iter().any(|n| n.text.contains("futureOption")));
    app.run("ui.setup.leave", Value::Null).unwrap();
    // Also in a part the user keeps as their own.
    app.run("ui.setup", json!({"mine": ["theme"]})).unwrap();
    let other_theme = r#"{"format":"rustgis-setup","version":1,"settings":{"theme":"Not Here"}}"#;
    let section = r#"{"format":"rustgis-setup","version":1,"holograms":{}}"#;
    // A section or a group of a newer version, though named as or under the tab of an extension that is off.
    let tab_section = r#"{"format":"rustgis-setup","version":1,"extension:imagery":{"future":true}}"#;
    let future_group = r#"{"format":"rustgis-setup","version":1,"interface":{"groups":{"extension:imagery":["future-group"]}}}"#;
    let large = " ".repeat(crate::theme::MAX_THEME_BYTES as usize + 1);
    for there in [
        newer,
        &with_mark,
        more,
        other_theme,
        section,
        tab_section,
        future_group,
        "{\"format\":\"rustgis-setup\",\"version\":1,\"name\":7}",
        "{damaged",
        r#"{"type": "FeatureCollection"}"#,
        &large,
    ] {
        std::fs::write(&path, there).unwrap();
        let why = app.run("ui.setup", json!({"save": path})).unwrap_err();
        assert!(why.contains("isn't written over"), "{why}");
        // The picker's way too.
        app.run("ui.setup", json!({"save": true, "name": "Lesson"})).unwrap();
        let id = *app.path_thens.keys().next().expect("a picker is open");
        let then = app.path_thens.remove(&id).unwrap();
        assert!(then(&mut app, Some(path.display().to_string())).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), there.as_bytes());
    }
    // An empty file, as some dialogs leave, and a setup of this version are written over.
    // So is one with the tab of an extension that is off.
    let imagery = setup(json!({"interface": {"tabs": ["Home", "extension:imagery"], "tab": "extension:imagery"}}));
    assert!(!app.session.extensions().is_on("imagery"));
    // And one that turns on the extension whose group it names, off here.
    app.run("extension.enable", json!({"id": "assistant", "enabled": false})).unwrap();
    let assistant = setup(json!({"settings": {"extensions": {"assistant": true}}, "interface": {"groups": {"Analyze": ["AI"]}}}));
    for there in [String::new(), lesson().to_string(), imagery.to_string(), assistant.to_string()] {
        std::fs::write(&path, there).unwrap();
        app.run("ui.setup", json!({"save": path, "name": "New"})).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("New"));
        assert!(!app.session.extensions().is_on("assistant") && !app.session.extensions().is_on("imagery"), "left as they were");
    }
}

#[test]
fn a_switch_of_an_extension_the_setup_does_not_name_is_the_users() {
    let saved = prefs(&[]);
    let mut app = started(&saved);
    // A switch that can't be used names nothing.
    open(&mut app, setup(json!({"settings": {"extensions": {"imagery": "invalid", "assistant": false}}}))).unwrap();
    app.run("extension.enable", json!({"id": "imagery", "enabled": true})).unwrap();
    app.run("extension.enable", json!({"id": "assistant", "enabled": true})).unwrap();
    app.run("extension.enable", json!({"id": "assistant", "enabled": false})).unwrap();
    // Left before the frame that would write them.
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert!(app.session.extensions().is_on("imagery"));
    assert!(app.session.extensions().is_on("assistant"), "the setup's own switch goes with it");
    assert_eq!(saved.lock().unwrap().get("extensions").map(String::as_str), Some(r#"{"imagery":true}"#));
}

#[test]
fn leaving_opens_again_the_pane_an_extension_the_setup_turned_off_had_closed() {
    let mut app = started(&prefs(&[]));
    app.run("ui.pane.assistant", Value::Null).unwrap();
    let before = (app.ui.right, app.ui.right_open.clone());
    assert_eq!(before.0, Some(crate::RightPane::Assistant));
    let off = json!({"extensions": {"assistant": false}});
    let history = json!({"panes": {"right": "history", "open": ["history"]}});
    for (file, shown) in
        [(json!({"settings": off, "interface": history}), Some(crate::RightPane::History)), (json!({"settings": off}), None)]
    {
        open(&mut app, setup(file)).unwrap();
        assert_eq!(app.ui.right, shown);
        app.run("ui.setup", json!({"leave": true})).unwrap();
        assert_eq!((app.ui.right, app.ui.right_open.clone()), before);
    }
}

#[test]
fn the_assistants_own_window_comes_back_as_the_setup_that_turned_it_off_is_left() {
    let off = || setup(json!({"settings": {"extensions": {"assistant": false}}}));
    let ctx = egui::Context::default();
    let frame = |app: &mut RustGisApp| {
        crate::extensionsui::persist(app);
        crate::panewindow::show(app, &ctx);
    };
    let out = |app: &RustGisApp| app.ui.pane_out(crate::RightPane::Assistant);
    let saved = prefs(&[]);
    let mut app = started(&saved);
    app.run("ui.pane.window", json!({"pane": "Assistant", "detached": true})).unwrap();
    crate::panewindow::show(&mut app, &ctx);
    let windows = saved.lock().unwrap().get("detached_windows").cloned();
    assert!(out(&app) && windows.is_some());

    open(&mut app, off()).unwrap();
    frame(&mut app);
    assert!(!app.session.extensions().is_on("assistant"));
    assert_eq!(saved.lock().unwrap().get("detached_windows").cloned(), windows);
    app.run("ui.setup", json!({"leave": true})).unwrap();
    assert!(out(&app) && app.session.extensions().is_on("assistant"));

    // Kept where the user's own switches can't be read, and so aren't written over: both stay.
    let saved = prefs(&[("extensions", "[damaged")]);
    let mut app = started(&saved);
    app.run("ui.pane.window", json!({"pane": "Assistant", "detached": true})).unwrap();
    crate::panewindow::show(&mut app, &ctx);
    open(&mut app, off()).unwrap();
    frame(&mut app);
    app.run("ui.setup", json!({"keep": true})).unwrap();
    frame(&mut app);
    assert!(!app.session.extensions().is_on("assistant"), "until the app closes");
    assert_eq!(saved.lock().unwrap().get("detached_windows").cloned(), windows);
    assert_eq!(saved.lock().unwrap().get("extensions").map(String::as_str), Some("[damaged"));

    // Kept as the user's own, or turned on and off by them, it closes as ever.
    for own in [json!(["ui.setup", {"keep": true}]), json!(["extension.enable", {"id": "assistant", "enabled": true}])] {
        let mut app = started(&prefs(&[]));
        app.run("ui.pane.window", json!({"pane": "Assistant", "detached": true})).unwrap();
        crate::panewindow::show(&mut app, &ctx);
        open(&mut app, off()).unwrap();
        frame(&mut app);
        assert!(out(&app));
        app.run(own[0].as_str().unwrap(), own[1].clone()).unwrap();
        crate::extensionsui::persist(&mut app);
        app.run("extension.enable", json!({"id": "assistant", "enabled": false})).unwrap();
        frame(&mut app);
        assert!(!out(&app), "{own}");
    }
}

#[test]
fn a_pane_the_setup_does_not_name_or_that_is_not_here_stays() {
    use crate::{LeftPane::Contents, RightPane::Symbology};
    let opened = |panes: Value| {
        let mut app = started(&prefs(&[]));
        app.ui.left = Some(Contents);
        app.ui.open_right(Symbology);
        open(&mut app, setup(json!({"interface": {"panes": panes}}))).unwrap();
        (app.ui.left, app.ui.right, app.ui.right_open.contains(&Symbology))
    };
    let kept = (Some(Contents), Some(Symbology), true);
    assert_eq!(opened(json!({"left": "futurePane", "right": "futurePane", "open": ["futurePane"]})), kept);
    assert_eq!(opened(json!({})), kept);
    assert_eq!(opened(json!({"left": null})), (None, Some(Symbology), true));
    assert_eq!(opened(json!({"left": null, "right": null, "open": []})), (None, None, false));
}

#[test]
fn a_download_the_host_refuses_is_an_error_said_once() {
    let mut app = started(&prefs(&[]));
    app.services.download = Some(Box::new(|_, _| Err("no room".into())));
    let before = app.session.notices.len();
    assert!(app.run_said("ui.setup", json!({"save": true, "name": "Lesson"})).is_err());
    assert_eq!(app.session.notices[before..].iter().filter(|n| n.error).count(), 1);
}

#[test]
fn a_new_map_says_when_the_setups_extent_is_beyond_its_projection() {
    let mut app = started(&prefs(&[]));
    app.session.view_size = (1000.0, 700.0);
    let polar = json!([-10.0, 86.0, 10.0, 89.0]);
    for (map, said) in [
        (json!({"extent": polar}), true),
        (json!({"projection": "globe", "extent": polar}), true),
        (json!({"projection": "globe", "extent": [-10.0, 35.0, 30.0, 60.0]}), false),
        (json!({"projection": "globe", "extent": [-180.0, 60.0, 180.0, 90.0]}), false),
        (json!({"projection": "globe"}), false),
        (json!({"projection": "EPSG:3031"}), false),
    ] {
        open(&mut app, setup(json!({"map": map}))).unwrap();
        for new in ["map.new", "project.new"] {
            app.session.notices.clear();
            app.run(new, Value::Null).unwrap();
            let beyond = app.session.notices.iter().any(|n| n.text.contains("beyond what the map's projection shows"));
            assert_eq!(beyond, said, "{new}: {map}");
        }
    }
}

/// A setting another copy of RustGIS saved, read again while a setup is in use, leaves what the
/// setup names as the setup has it, also what is read again together with that setting.
#[test]
fn a_setting_read_again_leaves_what_the_setup_names() {
    let theirs = |keys: &[&str]| crate::OvertakenPrefs {
        keys: keys.iter().map(|key| key.to_string()).collect(),
        load: Box::new(|key| match key {
            "theme" => Some("Light".into()),
            "dark" => Some("false".into()),
            "ui_scale" => Some("1.5".into()),
            "language" => Some("fr".into()),
            _ => None,
        }),
    };
    let shown = |app: &RustGisApp| (app.ui.theme_name.clone(), app.ui.dark, app.ui.language.clone());
    let mut app = started(&prefs(&[]));
    open(&mut app, setup(json!({"settings": {"theme": "Dark", "language": "pt"}}))).unwrap();
    let before = shown(&app);
    assert_eq!(before, ("Dark".into(), true, "pt".into()));
    app.reload_overtaken(theirs(&["ui_scale", "language"]));
    assert_eq!(app.ui.interface_scale, 1.5, "the setup names no scale, so theirs is read");
    assert_eq!(shown(&app), before, "the setup's");
    app.run("ui.setup", json!({"leave": true})).unwrap();
    app.reload_overtaken(theirs(&["ui_scale", "language"]));
    assert_eq!(shown(&app), ("Light".into(), false, "fr".into()), "theirs once the setup is left");
}
