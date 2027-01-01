//! Removed shared items stay cheap across project snapshots and keep their latest publish state.

use crate::cmd::sharing::{MapDataset, RemoteItem, SharedItem};
use crate::{Project, Session};
use serde_json::json;

const ITEM_COUNT: u32 = 32;
const ITEM_NAME_BYTES: usize = 128 << 10;

fn item_name(id: u32, bytes: usize) -> String {
    let prefix = format!("item-{id}-");
    let mut name = String::with_capacity(bytes);
    name.push_str(&prefix);
    name.push_str(&"x".repeat(bytes.saturating_sub(prefix.len())));
    name
}

fn item(id: u32, name_bytes: usize) -> SharedItem {
    SharedItem {
        id,
        kind: crate::cmd::geolens::MAP_KIND.into(),
        name: item_name(id, name_bytes),
        source: format!("layer-{id}"),
        path: String::new(),
        created: 1.0,
        updated: 1.0,
        bytes: 0,
        this_session: true,
        remote: Some(RemoteItem {
            server: "https://example.test".into(),
            connection: "synthetic-offline-test".into(),
            dataset_key: format!("rustgis-test-{id}"),
            dataset_id: Some(format!("dataset-{id}")),
            project: "before.rgis".into(),
            map: String::new(),
            layer_id: None,
            datasets: vec![MapDataset {
                key: format!("layer-key-{id}"),
                id: Some(format!("layer-dataset-{id}")),
                layer_id: id,
                reads: format!("Point:layer-{id}"),
                layer: format!("layer-{id}"),
                sent: true,
                project: String::new(),
                shown: true,
            }],
            analyzed: String::new(),
        }),
    }
}

// Undo brings active items back into the public, owned shared list. Count those names
// separately so their snapshot copies cannot hide a second charge for the removed ones.
fn check_removed_cost(session: &mut Session) {
    let held = session.undo_memory.held(&session.project, &session.undo, &session.redo);
    let projects = std::iter::once(&session.project).chain(session.undo.iter().chain(&session.redo).map(|step| &step.0));
    let active: u64 = projects.flat_map(|p| &p.shared).map(|i| i.name.capacity() as u64).sum();
    let payload = u64::from(ITEM_COUNT) * ITEM_NAME_BYTES as u64;
    // Each removed name is still retained in at least one state. Allow for the history
    // entries, other project data and the vectors of references to those names.
    assert!((active + payload..active + 2 * payload).contains(&held), "held {held}, active names {active}, removed names {payload}");
}

fn session_with_item(id: u32) -> Session {
    let mut project = Project::default();
    project.shared.push(item(id, ITEM_NAME_BYTES));
    Session::new(project)
}

#[test]
fn repeated_removals_share_removed_payloads_and_restore_across_undo_redo() {
    // Add one item before each removal so the large payloads spend later snapshots only in
    // `removed_shared`, the collection whose snapshot copies need to share immutable payloads.
    let mut session = Session::new(Project::default());
    session.undo_memory.memory = Some(1 << 30);
    session.undo_memory.limit = 1 << 30;

    for id in 1..=ITEM_COUNT {
        session.project.shared.push(item(id, ITEM_NAME_BYTES));
        session.run("share.removeItem", &json!({"item": id})).unwrap();
    }

    assert!(session.project.shared.is_empty());
    assert_eq!(session.project.removed_shared.len(), ITEM_COUNT as usize);
    assert_eq!(session.undo_depth(), ITEM_COUNT as usize);

    let latest_snapshot = &session.undo.last().unwrap().0;
    let live_name = session.project.removed_shared[0].name.as_ptr();
    let snapshot_name = latest_snapshot.removed_shared[0].name.as_ptr();
    assert_eq!(live_name, snapshot_name, "Undo snapshots share a removed item's immutable name");
    let live_remote = session.project.removed_shared[0].remote.as_ref().unwrap();
    let snapshot_remote = latest_snapshot.removed_shared[0].remote.as_ref().unwrap();
    assert_eq!(live_remote.dataset_key.as_ptr(), snapshot_remote.dataset_key.as_ptr());

    check_removed_cost(&mut session);

    for _ in 0..ITEM_COUNT {
        session.run("edit.undo", &json!({})).unwrap();
    }
    assert_eq!(session.project.shared.len(), ITEM_COUNT as usize);
    assert!(session.project.removed_shared.is_empty());
    check_removed_cost(&mut session);
    let saved_with_restored_items = serde_json::to_value(&session.project).unwrap();
    assert!(saved_with_restored_items.get("removed_shared").is_none());
    assert_eq!(saved_with_restored_items["shared"].as_array().unwrap().len(), ITEM_COUNT as usize);
    assert!(saved_with_restored_items["shared"][0]["remote"]["dataset_key"].is_string());

    for _ in 0..ITEM_COUNT {
        session.run("edit.redo", &json!({})).unwrap();
    }
    assert!(session.project.shared.is_empty());
    assert_eq!(session.project.removed_shared.len(), ITEM_COUNT as usize);
    check_removed_cost(&mut session);
    let saved = serde_json::to_value(&session.project).unwrap();
    assert!(saved.get("removed_shared").is_none(), "removed items remain session-only");
    assert_eq!(saved["shared"].as_array().unwrap().len(), 0);
}

#[test]
fn undo_after_redo_restores_the_latest_published_remote_state() {
    let mut session = session_with_item(7);
    session.run("share.removeItem", &json!({"item": 7})).unwrap();
    session.run("edit.undo", &json!({})).unwrap();

    // Model a later successful publish without contacting a service. Publish state isn't an Undo
    // edit: redo must carry it into removed_shared, and a later Undo must restore that newest state.
    let current = session.project.shared.iter_mut().find(|item| item.id == 7).unwrap();
    current.updated = 42.0;
    current.bytes = 987_654;
    let remote = current.remote.as_mut().unwrap();
    remote.dataset_id = Some("dataset-after-publish".into());
    remote.project = "after.rgis".into();
    remote.datasets[0].id = Some("layer-after-publish".into());

    session.run("edit.redo", &json!({})).unwrap();
    assert!(session.project.shared.is_empty());
    assert_eq!(session.project.removed_shared.len(), 1);
    session.run("edit.undo", &json!({})).unwrap();

    let restored = session.project.shared.iter().find(|item| item.id == 7).unwrap();
    assert_eq!(restored.name, item_name(7, ITEM_NAME_BYTES));
    assert_eq!((restored.updated, restored.bytes), (42.0, 987_654));
    let remote = restored.remote.as_ref().unwrap();
    assert_eq!(remote.dataset_key, "rustgis-test-7");
    assert_eq!(remote.dataset_id.as_deref(), Some("dataset-after-publish"));
    assert_eq!(remote.project, "after.rgis");
    assert_eq!(remote.datasets[0].id.as_deref(), Some("layer-after-publish"));
}
