//! Layout pictures cut to a shape (#5200): what the commands take and refuse, what a PNG export
//! draws, and what a project saves, reopens and undoes.

#[cfg(not(target_arch = "wasm32"))]
use super::picture_fixture::{picture_world, png_b64};
#[cfg(not(target_arch = "wasm32"))]
use rustgis_engine::Session;
#[cfg(not(target_arch = "wasm32"))]
use rustgis_map::layout::PictureClip;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};

/// The photo's one colour.
#[cfg(not(target_arch = "wasm32"))]
const PHOTO: [u8; 3] = [0x1F, 0x5C, 0x84];

/// Adds a 40 × 40 photo in (20, 20, 40, 40) mm to layout "L" with `extra` keys: its id, or the
/// refusal.
#[cfg(not(target_arch = "wasm32"))]
fn add(s: &mut Session, extra: Value) -> Result<Value, String> {
    let mut p = json!({"layout": "L", "kind": "picture", "image": png_b64(40, 40, |_, _| PHOTO), "x": 20, "y": 20, "w": 40, "h": 40});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    s.run("layout.addElement", &p).map(|r| r["element"].clone())
}

/// The clip and radius of element `id` of layout "L".
#[cfg(not(target_arch = "wasm32"))]
fn clip_of(s: &Session, id: &Value) -> (PictureClip, f64) {
    let l = s.project.layouts.iter().find(|l| l.name == "L").unwrap();
    l.element(id.as_u64().unwrap() as u32).unwrap().kind.picture_clip().unwrap()
}

/// A square photo cut to a circle, exported as PNG, leaves the corners of its box to the paper;
/// one without a clip covers them, as before.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_photo_cut_to_a_circle_leaves_its_corners_in_a_png() {
    let (dir, mut s) = picture_world("a-photo-cut-to-a-circle-leaves-its-corners-in-a-png");
    let corner_and_centre = |s: &mut Session, name: &str| {
        let path = dir.0.join(name);
        s.run("layout.export", &json!({"layout": "L", "path": path.display().to_string(), "dpi": 96})).unwrap();
        let pm = rustgis_render::decode_png(&std::fs::read(&path).unwrap()).unwrap();
        let k = 96.0 / 25.4;
        let px = |x: f64, y: f64| {
            let p = pm.pixel((x * k) as u32, (y * k) as u32).unwrap().demultiply();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        (px(21.0, 21.0), px(40.0, 40.0))
    };
    let photo = [PHOTO[0], PHOTO[1], PHOTO[2], 255];
    let plain = add(&mut s, json!({})).unwrap();
    assert_eq!(corner_and_centre(&mut s, "plain.png"), (photo, photo));
    s.run("layout.update", &json!({"layout": "L", "element": plain, "clip": "circle"})).unwrap();
    assert_eq!(corner_and_centre(&mut s, "circle.png"), ([255, 255, 255, 255], photo));
}

/// `clip` and `radius` are taken by name, any case, on adding and updating: a rounded clip keeps its
/// radius, or starts at 3 mm; another drops it; null leaves both as they are. A radius past 50 mm is
/// held to it and said.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_pictures_clip_and_radius_are_taken_on_adding_and_updating() {
    let (_dir, mut s) = picture_world("a-pictures-clip-and-radius-are-taken");
    let id = add(&mut s, json!({"clip": "Ellipse"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Ellipse, 0.0));
    let rounded = add(&mut s, json!({"clip": "rounded", "radius": 0})).unwrap();
    assert_eq!(clip_of(&s, &rounded), (PictureClip::Rounded, 0.0));
    let update = |s: &mut Session, p: Value| {
        let mut p = p;
        p["layout"] = json!("L");
        p["element"] = id.clone();
        s.run("layout.update", &p)
    };
    update(&mut s, json!({"clip": " rounded "})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rounded, 3.0));
    update(&mut s, json!({"radius": 6.5})).unwrap();
    update(&mut s, json!({"clip": "rounded"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rounded, 6.5));
    update(&mut s, json!({"clip": null, "radius": null})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rounded, 6.5));
    let mark = s.notice_mark();
    update(&mut s, json!({"radius": 1e20})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rounded, 50.0));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n.contains("radius 100000000000000000000 held to 50 (up to 50 mm)")), "{said:?}");
    // The radius is kept through other clips, for rounded to have it back (#5200 review).
    update(&mut s, json!({"clip": "circle"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Circle, 50.0));
    update(&mut s, json!({"clip": "rectangle"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rectangle, 50.0));
    update(&mut s, json!({"clip": "rounded"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rounded, 50.0));
    // A radius given with a clip that isn't rounded, or to a picture whose clip isn't, is refused.
    let unrounded = r#"a picture's radius rounds its corners only with "clip": "rounded""#;
    assert_eq!(update(&mut s, json!({"clip": "ellipse", "radius": 2})), Err(unrounded.to_string()));
    update(&mut s, json!({"clip": "ellipse"})).unwrap();
    assert_eq!(update(&mut s, json!({"radius": 2})), Err(unrounded.to_string()));
    assert_eq!(clip_of(&s, &id), (PictureClip::Ellipse, 50.0));
    // Rounded on a picture with no radius kept starts at 3 mm, one rounded at 0 included: its
    // square corners were a rectangle's.
    let to = |s: &mut Session, element: &Value, clip: &str| {
        s.run("layout.update", &json!({"layout": "L", "element": element, "clip": clip})).unwrap();
        clip_of(s, element)
    };
    let never = add(&mut s, json!({"clip": "ellipse"})).unwrap();
    assert_eq!(to(&mut s, &never, "rounded"), (PictureClip::Rounded, 3.0));
    assert_eq!(to(&mut s, &rounded, "circle"), (PictureClip::Circle, 0.0));
    assert_eq!(to(&mut s, &rounded, "rounded"), (PictureClip::Rounded, 3.0));
}

/// A clip that names no shape or isn't text, a radius that isn't millimetres, 0 or more, or one
/// with a clip that isn't rounded, and a clip on another kind, are refused, and nothing is added
/// or changed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_bad_clip_or_radius_is_refused_and_nothing_changes() {
    let (_dir, mut s) = picture_world("a-bad-clip-or-radius-is-refused");
    let clip = r#"clip is "rectangle", "circle", "ellipse" or "rounded""#;
    let radius = "radius is millimetres, 0 or more";
    let unrounded = r#"a picture's radius rounds its corners only with "clip": "rounded""#;
    let bad = [
        (json!({"clip": "star"}), clip),
        (json!({"clip": ""}), clip),
        (json!({"clip": false}), clip),
        (json!({"clip": 1}), clip),
        (json!({"clip": ["circle"]}), clip),
        (json!({"clip": {"shape": "circle"}}), clip),
        (json!({"clip": "rounded", "radius": -1}), radius),
        (json!({"clip": "rounded", "radius": "3"}), radius),
        (json!({"clip": "rounded", "radius": false}), radius),
        (json!({"clip": "circle", "radius": 3}), unrounded),
        (json!({"radius": 0}), unrounded),
    ];
    let count = |s: &Session| s.project.layouts.iter().find(|l| l.name == "L").unwrap().elements.len();
    let before = count(&s);
    for (extra, refusal) in &bad {
        assert_eq!(add(&mut s, extra.clone()), Err(refusal.to_string()), "{extra}");
    }
    assert_eq!(count(&s), before);
    let id = add(&mut s, json!({"clip": "circle"})).unwrap();
    let (project, depth) = (serde_json::to_value(&s.project).unwrap(), s.undo_depth());
    for (extra, refusal) in &bad {
        let mut p = extra.clone();
        (p["layout"], p["element"]) = (json!("L"), id.clone());
        assert_eq!(s.run("layout.update", &p), Err(refusal.to_string()), "{p}");
    }
    assert_eq!((serde_json::to_value(&s.project).unwrap(), s.undo_depth()), (project, depth));
    // A clip on another kind, added or updated.
    let only = "only pictures take a clip";
    assert_eq!(s.run("layout.addElement", &json!({"layout": "L", "kind": "text", "text": "A", "clip": "circle"})), Err(only.into()));
    let rect = s.run("layout.addElement", &json!({"layout": "L", "kind": "rectangle", "x": 1, "y": 1, "w": 5, "h": 5})).unwrap()["element"]
        .clone();
    assert_eq!(s.run("layout.update", &json!({"layout": "L", "element": rect, "clip": "circle"})), Err(only.into()));
    let radius_elsewhere = "only a rectangle or a picture rounds its corners";
    assert_eq!(s.run("layout.addElement", &json!({"layout": "L", "kind": "ellipse", "radius": 2})), Err(radius_elsewhere.into()));
}

/// A clip is one Undo step, undone whole; it is saved, required by name, and read back.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_clip_is_undone_saved_and_reopened() {
    let (_dir, mut s) = picture_world("a-clip-is-undone-saved-and-reopened");
    let id = add(&mut s, json!({})).unwrap();
    let depth = s.undo_depth();
    s.run("layout.update", &json!({"layout": "L", "element": id, "clip": "rounded", "radius": 4})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rectangle, 0.0));
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rounded, 4.0));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("layout-picture-clip")), "{}", saved["requires"]);
    let reopened = rustgis_engine::Project::from_json(&saved.to_string()).unwrap();
    let l = reopened.layouts.iter().find(|l| l.name == "L").unwrap();
    assert_eq!(l.element(id.as_u64().unwrap() as u32).unwrap().kind.picture_clip(), Some((PictureClip::Rounded, 4.0)));
    let requires = |s: &Session| {
        let saved = serde_json::to_value(&s.project).unwrap();
        saved.get("requires").and_then(Value::as_array).is_some_and(|r| r.contains(&json!("layout-picture-clip")))
    };
    // A rectangle that keeps its rounded clip's radius still requires it: an older reader would
    // save it again without the radius.
    s.run("layout.update", &json!({"layout": "L", "element": id, "clip": "rectangle"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rectangle, 4.0));
    assert!(requires(&s));
    // A picture without a clip or a radius requires nothing new.
    s.run("layout.update", &json!({"layout": "L", "element": id, "clip": "rounded", "radius": 0})).unwrap();
    s.run("layout.update", &json!({"layout": "L", "element": id, "clip": "rectangle"})).unwrap();
    assert_eq!(clip_of(&s, &id), (PictureClip::Rectangle, 0.0));
    assert!(!requires(&s));
}
