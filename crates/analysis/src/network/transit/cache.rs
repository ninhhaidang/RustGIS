//! Reuse a prepared timetable and street graph for the same immutable file selections.
use super::router::Network;
use rustgis_data::loss::LossMessage;
use std::sync::{Arc, Mutex};

/// A network and what it was made from: the files, as they were, and the rules.
#[derive(PartialEq)]
pub(crate) struct Revision {
    pub(crate) streets: String,
    pub(crate) feed: String,
    pub(crate) selections: [u64; 2],
    pub(crate) speed: f32,
    pub(crate) slack: i32,
}

struct Kept {
    from: Revision,
    network: Arc<(Network, Vec<LossMessage>)>,
}

pub(crate) fn purge_cache() {
    *KEPT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

pub(crate) fn get(from: &Revision) -> Option<Arc<(Network, Vec<LossMessage>)>> {
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).as_ref().filter(|k| &k.from == from).map(|k| k.network.clone())
}

pub(crate) fn store(from: Option<Revision>, network: &Arc<(Network, Vec<LossMessage>)>) {
    let bytes = network.0.bytes();
    *KEPT.lock().unwrap_or_else(|e| e.into_inner()) =
        from.filter(|_| bytes <= crate::network::GRAPH_CACHE_BYTES).map(|from| Kept { from, network: network.clone() });
}
