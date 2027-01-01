//! Scripted edits to a plugin panel after the state command has supplied its fields.

use super::*;
use rustgis_plugins::{Package, testing};

#[test]
fn plugin_panel_clears_a_form_text_field_with_an_empty_string() {
    let mut session = new_session(Project::default());
    let id = "eng-panel-place-search";
    let mut manifest: Value = serde_json::from_str(&testing::panel_manifest(id)).unwrap();
    manifest["panel"]["items"] = json!([{"kind": "form", "id": "search", "label": "Query", "command": "q"}]);
    let answer = json!({"panel": {"items": {"search": {"fields": [
        {"kind": "text", "id": "place", "label": "Place or address", "default": ""}
    ]}}}});
    let wasm = testing::wasm_calling_then_answering(&json!({"op": "host.info"}), &answer);
    let package = testing::zip_of(&[("plugin.json", manifest.to_string().as_bytes()), ("plugin.wasm", &wasm)]);
    rustgis_plugins::load(Package::from_zip(&package).unwrap(), "test").unwrap();
    let refresh = json!({"id": id, "refresh": true});
    let edit = |place: Value| json!({"id": id, "values": {"search": {"place": place}}});
    let place = |state: Value| state["values"]["search"]["place"].clone();

    assert_eq!(place(session.run("plugin.panel", &refresh).unwrap()), "");
    let address = json!("Damrak 1, Amsterdam");
    assert_eq!(place(session.run("plugin.panel", &edit(address.clone())).unwrap()), address);
    assert_eq!(place(session.run("plugin.panel", &refresh).unwrap()), address);

    let mark = session.notice_mark();
    assert_eq!(place(session.run("plugin.panel", &edit(Value::Null)).unwrap()), address);
    assert!(session.notices_since(mark).iter().any(|n| n.text.contains("not taken") && n.text.contains("search")));

    let mark = session.notice_mark();
    assert_eq!(place(session.run("plugin.panel", &edit(json!(""))).unwrap()), "");
    assert!(session.notices_since(mark).is_empty());
    assert_eq!(place(session.run("plugin.panel", &json!({"id": id})).unwrap()), "");
    rustgis_plugins::unload(id);
}
