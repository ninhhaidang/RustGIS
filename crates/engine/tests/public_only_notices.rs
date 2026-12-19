//! Public-only restriction spill and user-named allowance eviction notices (`Session::say_public_only_full`).
//!
//! Its own test binary: it fills the process-global public-only restriction and named-allowance
//! tables to verify that clean runs emit no notice and overflowing each limit emits the expected
//! notice and `LossCode::DroppedOverLimit` count once.

use rustgis_data::loss::LossCode;
use rustgis_engine::render::rustgis_tiles::cache;
use rustgis_engine::{Project, Session};
use serde_json::json;

const MAX_PUBLIC_ONLY: usize = 16_384;
const MAX_NAMED_LOCAL: usize = 4096;

#[test]
fn public_only_spill_and_named_allowance_evictions_are_reported_with_loss_codes() {
    let mut s = Session::new(Project::default());

    // Clean run: no spill warning and no DroppedOverLimit notices.
    let mark = s.notice_mark();
    s.run("map.extent", &json!({})).unwrap();
    let clean = s.notices_since(mark);
    assert!(
        clean.iter().all(|n| !n.text.contains("compact filter") && n.loss() != Some(LossCode::DroppedOverLimit)),
        "clean run must not emit public-only spill or dropped-allowance notices: {clean:?}"
    );

    // Filling exact restrictions past MAX_PUBLIC_ONLY spills into the Bloom filter and warns once.
    let urls: Vec<String> = (0..=MAX_PUBLIC_ONLY).map(|i| format!("https://spill-notice.example.invalid/asset-{i}.tif")).collect();
    cache::restrict_all_to_public(urls.iter().map(String::as_str));
    let mark = s.notice_mark();
    s.run("map.extent", &json!({})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.text.contains("compact filter") && n.text.contains("other paths on hosts with spilled templates")),
        "spilling into overflow Bloom must emit the spill warning noting host-scoped spilled templates: {notices:?}"
    );
    assert!(
        notices.iter().all(|n| n.loss() != Some(LossCode::DroppedOverLimit)),
        "exact spill must not emit DroppedOverLimit: {notices:?}"
    );
    let mark = s.notice_mark();
    s.run("map.extent", &json!({})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("compact filter")), "spill warning must fire only once");

    // Filling user-named templates past MAX_NAMED_LOCAL reports DroppedOverLimit with the count.
    for i in 0..(MAX_NAMED_LOCAL + 2) {
        cache::allow_named(&format!("http://127.0.0.1/tpl-{i}/{{z}}/{{x}}/{{y}}.png"));
    }
    let mark = s.notice_mark();
    s.run("map.extent", &json!({})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices
            .iter()
            .any(|n| n.loss() == Some(LossCode::DroppedOverLimit)
                && n.text.contains("2 older local tile template allowance(s) were dropped")),
        "evicted named templates must report DroppedOverLimit with count: {notices:?}"
    );

    // Filling concrete user-named addresses past MAX_NAMED_LOCAL reports DroppedOverLimit with the count.
    for i in 0..(MAX_NAMED_LOCAL + 3) {
        cache::allow_named(&format!("http://127.0.0.1/concrete-{i}.tif"));
    }
    let mark = s.notice_mark();
    s.run("map.extent", &json!({})).unwrap();
    let notices = s.notices_since(mark);
    assert!(
        notices.iter().any(|n| n.loss() == Some(LossCode::DroppedOverLimit)
            && n.text.contains("3 older local web address allowance(s) were dropped")),
        "evicted concrete named addresses must report DroppedOverLimit with count: {notices:?}"
    );

    // Next command with no further evictions emits neither notice again.
    let mark = s.notice_mark();
    s.run("map.extent", &json!({})).unwrap();
    let after = s.notices_since(mark);
    assert!(
        after.iter().all(|n| n.loss() != Some(LossCode::DroppedOverLimit)),
        "dropped-allowance counts must reset after reporting: {after:?}"
    );
}
