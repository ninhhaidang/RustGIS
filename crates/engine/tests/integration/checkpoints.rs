//! Deleting named checkpoints, alone, in scripts and by an agent (#6077).

use super::common::world;
use rustgis_engine::Session;
use serde_json::{Value, json};

fn run(s: &mut Session, id: &str, params: Value) -> Value {
    s.run(id, &params).unwrap()
}

fn take(s: &mut Session, name: &str) {
    run(s, "project.checkpoint", json!({"name": name}));
}

fn restore(s: &mut Session, name: &str) {
    run(s, "project.restore", json!({"name": name}));
}

fn names(s: &mut Session) -> Vec<String> {
    let list = run(s, "project.checkpoints", json!({}));
    list.as_array().unwrap().iter().map(|c| c["name"].as_str().unwrap().to_string()).collect()
}

fn layers(s: &Session) -> Vec<String> {
    s.map().layers.iter().map(|l| l.name.clone()).collect()
}

fn rows(s: &Session, layer: &str) -> usize {
    s.map().layer_by_name(layer).unwrap().dataset.features.len()
}

fn add_city(s: &mut Session) {
    run(s, "edit.addFeature", json!({"layer": "Cities", "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}}));
}

fn said_since(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn a_deleted_checkpoint_is_said_though_its_script_fails() {
    let mut s = world();
    take(&mut s, "a");
    let mark = s.notice_mark();
    let script = "project.deleteCheckpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"no such\"}";
    assert!(s.run("script.run", &json!({"script": script})).is_err());
    assert!(names(&mut s).is_empty());
    let said = said_since(&s, mark);
    assert!(said.iter().any(|t| t == "Checkpoint \"a\" was deleted."), "{said:?}");
}

#[test]
fn an_agent_deletes_its_own_checkpoints_not_the_users() {
    let mut s = world();
    take(&mut s, "mine");
    s.actor = Some("agent".into());
    take(&mut s, "its");
    let err = s.run("project.deleteCheckpoint", &json!({"name": "mine"})).unwrap_err();
    assert_eq!(err, "an agent cannot delete \"mine\": the user took it");
    run(&mut s, "project.deleteCheckpoint", json!({"name": "its"}));
    assert_eq!(names(&mut s), ["mine"]);
    // Taking one under the user's name doesn't make it the agent's to delete.
    take(&mut s, "mine");
    assert_eq!(s.run("project.deleteCheckpoint", &json!({"name": "mine"})).unwrap_err(), err);
    take(&mut s, "its");
    s.actor = None;
    run(&mut s, "project.deleteCheckpoint", json!({"name": "its"}));
    run(&mut s, "project.deleteCheckpoint", json!({"name": "mine"}));
    assert!(names(&mut s).is_empty());
}

/// The session's script deletes what the session deleted: past ten, the oldest checkpoint would go
/// instead, and here it is the one restored (#6077).
#[test]
fn the_session_script_deletes_the_checkpoints_the_session_did() {
    let mut s = world();
    take(&mut s, "a");
    let cities = rows(&s, "Cities");
    for n in 1..10 {
        take(&mut s, &format!("c{n}"));
    }
    run(&mut s, "project.deleteCheckpoint", json!({"name": "c1"}));
    take(&mut s, "last");
    add_city(&mut s);
    restore(&mut s, "a");
    let script = run(&mut s, "project.sessionScript", json!({"format": "command"}))["text"].clone();
    assert_eq!(script.as_str().unwrap().lines().filter(|l| l.starts_with("project.deleteCheckpoint")).count(), 1);
    let mut again = world();
    run(&mut again, "script.run", json!({"script": script}));
    assert_eq!(names(&mut again), names(&mut s));
    assert_eq!(rows(&again, "Cities"), cities);
}

/// A script that deletes a checkpoint taken before the log began still does its other steps.
#[test]
fn a_logged_script_that_deletes_an_earlier_checkpoint_runs_again() {
    let mut s = world();
    take(&mut s, "a");
    run(&mut s, "project.clearLog", json!({}));
    let script = "project.deleteCheckpoint {\"name\": \"a\"}\nlayer.remove {\"layer\": \"Lakes\"}";
    run(&mut s, "script.run", json!({"script": script}));
    let script = run(&mut s, "project.sessionScript", json!({"format": "command"}))["text"].clone();
    assert_eq!(script.as_str().unwrap().lines().filter(|l| l.starts_with("project.deleteCheckpoint")).count(), 1, "{script}");
    let mut again = world();
    run(&mut again, "script.run", json!({"script": script}));
    assert_eq!(layers(&again), layers(&s));
    assert!(!layers(&again).contains(&"Lakes".to_string()));
}
