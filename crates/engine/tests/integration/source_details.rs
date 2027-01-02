//! `sources.save` and `sources.favourite` say which of the details given they couldn't keep
//! (#6402).
use rustgis_engine::Project;
use rustgis_engine::data::loss::LossCode;
use rustgis_engine::sources::Sources;
use serde_json::{Value, json};

/// The `dropped.source-details` notices of one run of `command` with `extra`.
fn said(command: &str, extra: Value) -> Vec<String> {
    let mut s = crate::common::new_session(Project::default());
    let mark = s.notice_mark();
    s.run(command, &json!({"kind": "tiles", "address": "https://tiles.example/{z}/{x}/{y}.png", "extra": extra})).unwrap();
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedSourceDetails)).map(|n| n.text.clone()).collect()
}

#[test]
fn a_detail_that_cannot_be_kept_is_said() {
    for command in ["sources.save", "sources.favourite"] {
        let notices = said(command, json!({"maxZoom": 9, "attribution": "credits", "layer": ["a"]}));
        assert_eq!(notices.len(), 1, "{command}: {notices:?}");
        assert!(notices[0].contains("2 details") && notices[0].contains("layer, maxZoom"), "{command}: {notices:?}");
        let notices = said(command, json!("maxZoom=9"));
        assert_eq!(notices.len(), 1, "{command}: {notices:?}");
        for kept in [json!({"maxZoom": "9", "attribution": "credits"}), json!({}), Value::Null] {
            assert_eq!(said(command, kept.clone()), Vec::<String>::new(), "{command}: {kept}");
        }
    }
}

#[test]
fn a_save_that_also_replaces_stored_details_gives_one_notice() {
    let mut s = crate::common::new_session(Project::default());
    s.sources = Sources::from_json(
        r#"{"saved":[{"kind":"tiles","name":"t","address":"https://tiles.example/{z}/{x}/{y}.png","extra":{"layer":"a","maxZoom":5}}]}"#,
    );
    let mark = s.notice_mark();
    let params = json!({"kind": "tiles", "address": "https://tiles.example/{z}/{x}/{y}.png", "extra": {"maxZoom": 9}});
    s.run("sources.save", &params).unwrap();
    let notices: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedSourceDetails)).collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].text.contains("maxZoom") && notices[0].text.contains("saved for it before"), "{notices:?}");
}

#[test]
fn a_cut_detail_name_is_marked() {
    let long = "k".repeat(40);
    let notices = said("sources.save", json!({long: "v"}));
    assert!(notices[0].contains(&format!("{}…", "k".repeat(32))), "{notices:?}");
    // Over 32 bytes, so dropped, but short enough to be named whole.
    let notices = said("sources.save", json!({"é".repeat(17): "v"}));
    assert!(notices[0].contains(&"é".repeat(17)) && !notices[0].contains('…'), "{notices:?}");
}
