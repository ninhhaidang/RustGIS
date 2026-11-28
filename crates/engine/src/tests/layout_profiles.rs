//! Profiles beside a layout's map frame (#2863 part 2): the commands and what they say.

use crate::{Session, sample};
use rustgis_map::layout::{ElementKind, Profile, ProfileSide};
use serde_json::json;

/// A profile put beside the first frame of the session's first layout, and its id.
fn put_profile(s: &mut Session, frame: u32, side: ProfileSide) -> u32 {
    let l = &mut s.project.layouts[0];
    let e = l.element(frame).expect("the frame");
    let at = (e.x, e.y, e.w, e.h);
    let p = Profile::new(frame, "A".into(), "DEM".into(), side);
    l.add("Profile", p.rect(at), ElementKind::Profile(p))
}

/// A profile's copy stays beside its frame, over the original, and says it took no offset.
#[test]
fn a_profiles_copy_keeps_beside_its_frame_and_says_so() {
    let mut s = Session::new(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    let mark = s.notice_mark();
    let copy = s.run("layout.duplicateElement", &json!({"element": id, "dx": 20})).unwrap()["element"].as_u64().unwrap();
    let box_of = |id: u64| s.project.layouts[0].element(id as u32).map(|e| (e.x, e.y, e.w, e.h));
    assert_eq!(box_of(copy), box_of(u64::from(id)));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("beside its frame") && t.contains("offset")), "{said:?}");
}

/// A box given to a profile is its frame's side again, and said; the frame's own move is not.
#[test]
fn a_box_given_to_a_profile_is_said_not_kept() {
    let mut s = Session::new(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    let box_of = |s: &Session| s.project.layouts[0].element(id).map(|e| (e.x, e.y, e.w, e.h));
    let at = box_of(&s);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "x": 5, "h": 50})).unwrap();
    assert_eq!(box_of(&s), at);
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("Profile") && t.contains("beside its frame")), "{said:?}");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": 20})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "the frame takes its profile along");
}
