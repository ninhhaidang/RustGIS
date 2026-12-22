//! Engine-held claims for deferred URL stages. Payload JSON never creates authority.
use super::Continuation;
use crate::{CmdResult, Session, UrlRequest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// The keys of a window the app reads off the frame (`"window"`, #1330): the app copies these
/// from the request, and a landed window holding any other key is refused.
pub const WINDOW_KEYS: [&str; 3] = ["bbox", "cellSize", "cog"];

/// The address a claim's GRIB range is downloaded from ([`crate::cmd::layer::ranged_address`]),
/// when it asks for one (`"bytes"`).
fn ranged_claim(p: &Value) -> Option<String> {
    let url = p.get("url")?.as_str()?;
    let range = crate::cmd::layer::byte_range(p, url).ok()??;
    Some(crate::cmd::layer::ranged_address(url, range))
}

/// What a window the app read off the frame says it read (`"window"`, #1330) is what its request
/// asked for: a box, and its cell size and `"cog"` if the request gave them, nothing else.
fn asked_window(asked: &Value, window: &Value) -> bool {
    const KEYS: [&str; 3] = WINDOW_KEYS;
    let given = |k: &str| asked.get(k).filter(|v| !v.is_null());
    given("bbox").is_some()
        && window.as_object().is_some_and(|w| w.keys().all(|k| KEYS.contains(&k.as_str())) && KEYS.iter().all(|k| given(k) == w.get(*k)))
}

pub(super) struct Claim {
    pub c: Continuation,
    pub params: Value,
    pub live: Arc<AtomicBool>,
    import: bool,
}
impl Drop for Claim {
    /// Revokes queued browser/native predicates when an engine claim is retired.
    fn drop(&mut self) {
        self.live.store(false, Ordering::SeqCst);
    }
}
#[derive(Clone)]
pub(super) struct Queued {
    c: std::sync::Weak<Continuation>,
    import: bool,
    consumed: Arc<AtomicBool>,
}
#[derive(Default)]
pub(crate) struct Work {
    pub(super) queued: BTreeMap<u64, Queued>,
    pub(super) claims: BTreeMap<u64, Claim>,
}
/// A guarded command restores prior opaque requests and retires every newly issued key.
pub(crate) struct UrlRequestCheckpoint {
    requests: Vec<UrlRequest>,
    queued: BTreeMap<u64, Queued>,
}
impl Session {
    /// The current project generation, used to prune adapter-owned remembered operations.
    pub fn project_generation(&self) -> u64 {
        self.opened
    }
    /// Marks queued authority present before a guarded operation, including taken requests.
    pub(crate) fn queued_authority(&self) -> Vec<u64> {
        self.policy.work.queued.keys().copied().collect()
    }
    /// Keeps sealed prior requests, including their original owning Arc, across rollback.
    pub(crate) fn url_request_checkpoint(&self) -> UrlRequestCheckpoint {
        UrlRequestCheckpoint {
            requests: self
                .url_requests
                .iter()
                .map(|q| UrlRequest { key: q.key, params: q.params.clone(), authority: q.authority.clone(), view: q.view })
                .collect(),
            queued: self.policy.work.queued.clone(),
        }
    }
    pub(crate) fn restore_url_request_checkpoint(&mut self, checkpoint: UrlRequestCheckpoint) {
        // Claimed and terminally retired keys stay consumed even if their command later fails.
        let mut queued = checkpoint.queued;
        queued.retain(|_, q| !q.consumed.load(Ordering::SeqCst));
        self.url_requests = checkpoint.requests.into_iter().filter(|q| queued.contains_key(&q.key)).collect();
        self.policy.work.queued = queued;
        self.retire_abandoned_requests();
    }
    /// Only successful plugin suspension may retain its new non-import requests through rollback.
    pub(crate) fn suspend_plugin_requests(&mut self, before: &[u64], asked: &[(u64, Value)]) -> Vec<UrlRequest> {
        let mut retained = Vec::new();
        for q in std::mem::take(&mut self.url_requests) {
            let number = q.params.get("request").and_then(Value::as_u64);
            if !before.contains(&q.key)
                && self.policy.work.queued.get(&q.key).is_some_and(|queued| !queued.import)
                && asked.iter().any(|(n, _)| Some(*n) == number)
            {
                retained.push(q);
            } else {
                self.url_requests.push(q);
            }
        }
        retained
    }
    pub(crate) fn restore_plugin_requests(&mut self, requests: Vec<UrlRequest>) -> Result<(), String> {
        self.retire_abandoned_requests();
        if self.policy.work.queued.len().saturating_add(requests.len()) > crate::MAX_URL_REQUESTS {
            return Err(format!("{} downloads are already waiting; try again when they have landed", crate::MAX_URL_REQUESTS));
        }
        for q in &requests {
            self.check_delivery(&q.authority)?;
        }
        for q in requests {
            self.policy
                .work
                .queued
                .insert(q.key, Queued { c: Arc::downgrade(&q.authority), import: false, consumed: Arc::new(AtomicBool::new(false)) });
            self.url_requests.push(q);
        }
        Ok(())
    }
    pub(crate) fn discard_plugin_requests(&mut self, keys: &[u64]) {
        self.url_requests.retain(|q| !keys.contains(&q.key));
        self.policy.work.queued.retain(|key, queued| {
            let keep = !keys.contains(key);
            if !keep {
                queued.consumed.store(true, Ordering::SeqCst);
            }
            keep
        });
    }
    /// Plugin pins and caller lifetimes are part of request sharing, not just URL text.
    pub(crate) fn same_url_caller(&self, a: &Continuation, b: &Continuation) -> bool {
        a.scope.same_caller(&b.scope) && Arc::ptr_eq(&a.epoch, &b.epoch) && a.opened == b.opened && a.map == b.map
    }
    /// Failure notification settles routing only; named ingress must own the original wait.
    /// Native adapters retain the documented root delivery convention.
    pub fn request_failed(&mut self, p: &Value, error: &str) {
        let Some(n) = p.get("request").and_then(Value::as_u64) else { return };
        if !self.policy_ingress_idle() && self.url_waits.owner(n).is_none_or(|c| self.check_delivery_owner(c).is_err()) {
            return;
        }
        if self.url_waits.holds(n, p) {
            let error = p
                .get("url")
                .and_then(Value::as_str)
                .map_or_else(|| Self::redacted(error).into_string(), |url| crate::sources::message_with_address(url, error));
            self.url_waits.land(n, Err(error), crate::cmd::plugins::fetch::Added::default());
        }
        if self.url_waits.given_up(n, p) {
            self.url_waits.refused(n);
        }
    }
    /// Only a validated frozen claim can consume retry routing or remove its landed bytes.
    pub(super) fn url_completion_refusal(&mut self, command: &str, p: &Value) -> Result<Option<String>, String> {
        if !matches!(command, "layer.addUrl" | "layer.addDownload") {
            return Ok(None);
        }
        let Some(id) = p.get("id").and_then(Value::as_u64).filter(|id| self.claim_for(*id).is_some()) else { return Ok(None) };
        let c = self.claim_for(id).ok_or("no claimed download with that id")?;
        self.continuation_owner(&c)?;
        self.download_params(id, p, command == "layer.addUrl")?;
        let Some(n) = p.get("request").and_then(Value::as_u64) else { return Ok(None) };
        let added = self.url_waits.added_already(n, p);
        if !added && !self.url_waits.given_up(n, p) {
            return Ok(None);
        }
        self.downloaded.retain(|(k, _)| *k != id);
        self.landed_reads.retain(|(k, _)| *k != id);
        self.landed_windows.retain(|(k, _)| *k != id);
        #[cfg(not(target_arch = "wasm32"))]
        self.landed_pages.retain(|(k, _)| *k != id);
        let url = crate::sources::address_in_message(p.get("url").and_then(Value::as_str).unwrap_or("download"));
        if added {
            Ok(Some(format!("{url}: it was added already for its plugin command, so it wasn't added again")))
        } else {
            self.url_waits.refused(n);
            Ok(Some(format!("{url}: it came after its plugin command stopped waiting, so it wasn't added")))
        }
    }
    /// Admitted owner-only completions share retry bookkeeping, including in-place probes.
    pub(super) fn url_completion_landed(&mut self, command: &str, p: &Value, result: &CmdResult) {
        if !matches!(command, "layer.addUrl" | "layer.addDownload") {
            return;
        }
        let Some(id) = p.get("id").and_then(Value::as_u64) else { return };
        let Some(c) = self.claim_for(id) else { return };
        if self.check_delivery_owner(&c).is_err() || self.download_params(id, p, command == "layer.addUrl").is_err() {
            return;
        }
        if let Some(n) = p.get("request").and_then(Value::as_u64)
            && self.url_waits.holds(n, p)
            && !result.as_ref().is_ok_and(|v| v.get("pending").and_then(Value::as_bool) == Some(true))
        {
            let added = crate::cmd::plugins::fetch::Added::of(self.map(), result);
            self.url_waits.land(n, result.clone(), added);
        }
    }
    /// Captures a handler's authority, or checks the equivalent direct native ingress.
    pub fn request_url(&mut self, p: &Value) -> CmdResult {
        if ["geolibreProject", "geolibreLayer", "geolibreZarr"].iter().any(|k| p.get(k).is_some()) {
            return Err("internal import targets require an engine import request".into());
        }
        // How an ArcGIS service draws a layer is read by the app from the layer's description
        // while it reads the features (#2080), never asked for with an address.
        if p.get("drawingInfo").is_some() {
            return Err("drawingInfo is internal: the app reads it from an ArcGIS layer's description".into());
        }
        if self.policy_has_no_operation() {
            return self.request_url_authorized(p);
        }
        self.enqueue_url(p)
    }
    /// Only the engine import executor supplies reservation flags; JSON never chooses purpose.
    pub(crate) fn request_import_url(&mut self, p: &Value) -> CmdResult {
        if self.policy_has_no_operation() {
            return self.request_import_url_authorized(p);
        }
        self.enqueue_url_for(p, true)
    }
    /// Drops only expired weak queue entries; taken requests own their authority until claimed/dropped.
    pub(crate) fn retire_abandoned_requests(&mut self) {
        self.policy.work.queued.retain(|_, q| q.c.strong_count() > 0);
    }
    /// Counts live unclaimed requests, including opaque handles already taken by an adapter.
    /// Dropped handles do not occupy a slot, matching abandoned-request retirement.
    pub(crate) fn queued_url_count(&self) -> usize {
        self.policy.work.queued.values().filter(|q| q.c.strong_count() > 0).count()
    }
    /// Deduplicates exact requests within one owner and retains their initiating node.
    pub(super) fn enqueue_url(&mut self, p: &Value) -> CmdResult {
        self.enqueue_url_for(p, false)
    }
    /// Owns the originating continuation in the opaque request and bounds all retained unclaimed requests.
    fn enqueue_url_for(&mut self, p: &Value, import: bool) -> CmdResult {
        let mut c = self.continuation()?;
        self.check_continuation(&c)?;
        // Only the built-in data reader proves this bounded set. Services, imports and
        // plugin-initiated discovery retain the full active storage identity.
        if !import
            && matches!(&c.node.op, super::plan::Op::Command(spec) if spec.id == "layer.addUrl")
            && let Some(urls) = crate::cmd::layer::fixed_download_urls(p)
        {
            let selected = urls
                .iter()
                .map(|url| crate::render::rustgis_tiles::s3::account_identity_for(crate::render::rustgis_tiles::logins::inner(url)))
                .collect::<Result<Vec<_>, _>>()?;
            // A concurrent account change cannot become fresh authority during narrowing.
            self.check_continuation(&c)?;
            c.s3 = Some(selected);
        }
        let c = Arc::new(c);
        self.retire_abandoned_requests();
        if !p.is_object() {
            return Err("a download is asked for by an object: its \"url\" and how to read it".into());
        }
        let asked = self.asked_for(p);
        let waiting = self
            .url_requests
            .iter()
            .find(|q| {
                crate::cmd::plugins::fetch::same_request(&q.params, &asked)
                    && q.view == self.window_view
                    && self.same_url_caller(&q.authority, &c)
                    && self.check_continuation(&q.authority).is_ok()
            })
            .and_then(|q| q.params.get("request").and_then(Value::as_u64));
        // A handed-back receipt is honored only through the original validated opaque claim.
        let given = p
            .get("id")
            .and_then(Value::as_u64)
            .filter(|id| self.download_params(*id, p, true).is_ok())
            .and_then(|id| self.policy.work.claims.get(&id))
            .filter(|claim| self.same_url_caller(&claim.c, &c))
            .and_then(|claim| claim.params.get("request").and_then(Value::as_u64))
            .filter(|n| self.url_waits.holds(*n, &asked));
        let made = self
            .call_requests
            .as_ref()
            .and_then(|_| {
                // A window of the view is the one asked in the same view: another is read again.
                self.url_waits.in_flight(&asked, |n| {
                    self.url_waits.views.get(&n).copied() == self.window_view
                        && self
                            .url_waits
                            .owner(n)
                            .is_some_and(|owner| self.same_url_caller(owner, &c) && self.check_continuation(owner).is_ok())
                })
            })
            .filter(|n| !self.url_waits.taken_away(*n, &self.project));
        let number = match given.or(waiting).or(made) {
            Some(n) => n,
            None => {
                self.next_request = self.next_request.checked_add(1).ok_or("download request numbers were exhausted")?;
                self.next_request
            }
        };
        if (given.is_some() && waiting != Some(number)) || (waiting.is_none() && !self.url_waits.has(number)) {
            if self.policy.work.queued.len() >= crate::MAX_URL_REQUESTS {
                let reason = format!("{} downloads are already waiting; try again when they have landed", crate::MAX_URL_REQUESTS);
                return Err(p
                    .get("url")
                    .and_then(Value::as_str)
                    .map_or_else(|| Self::redacted(&reason).into_string(), |url| crate::sources::message_with_address(url, &reason)));
            }
            let mut params = asked.clone();
            params.as_object_mut().ok_or("download parameters must be an object")?.insert("request".into(), json!(number));
            if given.is_some() {
                params.as_object_mut().ok_or("download parameters must be an object")?.insert("whole".into(), json!(true));
            }
            self.next_pending = self.next_pending.wrapping_add(1);
            let key = self.next_pending;
            self.policy.work.queued.insert(key, Queued { c: Arc::downgrade(&c), import, consumed: Arc::new(AtomicBool::new(false)) });
            let view = self.window_view.take();
            if let Some(v) = view {
                self.url_waits.views.insert(number, v);
            }
            self.url_requests.push(UrlRequest { key, params, authority: c, view });
        }
        if !import
            && let Some(asked_now) = self.call_requests.as_mut()
            && !asked_now.iter().any(|(n, _)| *n == number)
        {
            asked_now.push((number, asked));
        }
        if let Some(tracked) = self.last_url_requests.as_mut()
            && !tracked.contains(&number)
        {
            tracked.push(number);
        }
        self.request_only = true;
        Ok(json!({"pending":true,"url":p.get("url").and_then(Value::as_str).map(crate::sources::redact)}))
    }
    /// Taking an opaque request sends nothing and retains other callers' queued requests.
    /// Authority is checked again when the owner or native host claims it.
    pub fn take_url_requests(&mut self) -> Vec<UrlRequest> {
        let mut live = Vec::new();
        let mut revoked = 0;
        for request in std::mem::take(&mut self.url_requests) {
            if self.check_delivery_owner(&request.authority).is_err() {
                self.url_requests.push(request);
                continue;
            }
            let ok = self
                .policy
                .work
                .queued
                .get(&request.key)
                .and_then(|q| q.c.upgrade())
                .ok_or("the request was already claimed")
                .and_then(|c| self.check_continuation_origin(&c).map_err(|_| "this URL request was revoked"));
            if ok.is_ok() {
                live.push(request);
            } else {
                self.request_failed(&request.params, "this URL request was revoked before it started");
                if let Some(queued) = self.policy.work.queued.remove(&request.key) {
                    queued.consumed.store(true, Ordering::SeqCst);
                    if queued.import {
                        crate::cmd::geolibre::discard_pending(self, &request.params);
                    }
                }
                revoked += 1;
            }
        }
        match revoked {
            0 => {}
            1 => self.notify("1 deferred URL request was revoked before it started", true),
            n => self.notify(format!("{n} deferred URL requests were revoked before they started"), true),
        }
        live
    }
    fn is_live_queued_url_request(&self, request: &UrlRequest) -> bool {
        self.check_delivery_owner(&request.authority).is_ok()
            && self
                .policy
                .work
                .queued
                .get(&request.key)
                .and_then(|q| q.c.upgrade())
                .is_some_and(|c| self.check_continuation_origin(&c).is_ok())
    }
    /// Keys of live, deliverable queued URL requests waiting for [`Self::take_url_requests`].
    pub fn queued_url_keys(&self) -> Vec<u64> {
        self.url_requests.iter().filter(|r| self.is_live_queued_url_request(r)).map(|r| r.key).collect()
    }
    /// Key of the live, deliverable queued URL request carrying `"request": number`, if present.
    pub fn queued_url_key_for_request(&self, number: u64) -> Option<u64> {
        self.url_requests
            .iter()
            .find(|r| self.is_live_queued_url_request(r) && r.params.get("request").and_then(Value::as_u64) == Some(number))
            .map(|r| r.key)
    }
    /// Begins collecting request numbers created or joined by [`Self::request_url`], returning any
    /// outer tracking buffer to pass back into [`Self::take_last_url_requests`] when done (#5123).
    pub fn track_url_requests(&mut self) -> Option<Vec<u64>> {
        self.last_url_requests.replace(Vec::new())
    }
    /// Stops the current tracking scope, restores `previous`, and returns the request numbers
    /// created or joined since the matching [`Self::track_url_requests`] call. Numbers collected
    /// inside a nested scope are returned only to the inner caller and are not merged into
    /// `previous`.
    pub fn take_last_url_requests(&mut self, previous: Option<Vec<u64>>) -> Vec<u64> {
        std::mem::replace(&mut self.last_url_requests, previous).unwrap_or_default()
    }
    /// Whether any live, deliverable queued URL request satisfies `predicate` (for example, a
    /// recordable bbox `layer.addUrl` queued earlier in the same UI frame before the frame loop
    /// drains [`Self::take_url_requests`]).
    pub fn has_queued_url_request(&self, mut predicate: impl FnMut(u64, &Value) -> bool) -> bool {
        self.url_requests.iter().any(|r| self.is_live_queued_url_request(r) && predicate(r.key, &r.params))
    }
    /// Claims one engine-issued request immediately before its first I/O.
    pub fn download_started_for(&mut self, request: &UrlRequest) -> Result<u64, String> {
        let q = self.policy.work.queued.get(&request.key).ok_or("this URL request was already claimed or dropped")?;
        let c = q.c.upgrade().ok_or("this URL request was dropped")?;
        if !Arc::ptr_eq(&request.authority, &c) {
            return Err("this URL request belongs to another session".into());
        }
        self.check_delivery_owner(&c)?;
        let import = q.import;
        let ready = if self.policy.work.claims.len() >= 64 {
            Err("64 downloads are already awaiting completion".into())
        } else {
            self.check_delivery(&c)
        };
        if let Err(error) = ready {
            self.request_failed(&request.params, &error);
            if import {
                // Only the verified owner may abandon this sealed reservation before a reader exists.
                if let Some(queued) = self.policy.work.queued.remove(&request.key) {
                    queued.consumed.store(true, Ordering::SeqCst);
                }
                crate::cmd::geolibre::discard_pending(self, &request.params);
            }
            return Err(error);
        }
        if let Some(q) = self.policy.work.queued.remove(&request.key) {
            q.consumed.store(true, Ordering::SeqCst);
        }
        let c = (*c).clone();
        let id = self.download_started();
        // The view a window of the view was asked in, by its number, now that the request is made
        // (the command's own waits may have been restored since it was queued).
        if let (Some(v), Some(n)) = (request.view, request.params.get("request").and_then(Value::as_u64)) {
            self.url_waits.views.insert(n, v);
        }
        self.policy.work.claims.insert(id, Claim { c, params: request.params.clone(), live: Arc::new(AtomicBool::new(true)), import });
        Ok(id)
    }
    /// Rechecks every new stage, including a probe's fallback and later pages or keys.
    pub fn download_continues(&mut self, id: u64) -> Result<(), String> {
        self.download_owner(id)?;
        if !self.download_is_pending(id)
            && !self.downloaded.iter().any(|(n, _)| *n == id)
            && !self.landed_reads.iter().any(|(n, _)| *n == id)
            && !self.landed_window(id)
        {
            return Err("this download belongs to a replaced project or was dropped".into());
        }
        if let Some(claim) = self.policy.work.claims.get(&id)
            && let Err(e) = self.check_continuation(&claim.c)
        {
            if let Some(claim) = self.policy.work.claims.remove(&id) {
                self.request_failed(&claim.params, &e);
                if claim.import {
                    crate::cmd::geolibre::discard_pending(self, &claim.params);
                }
            }
            self.downloading.retain(|n| *n != id);
            self.downloaded.retain(|(n, _)| *n != id);
            self.landed_reads.retain(|(n, _)| *n != id);
            self.landed_windows.retain(|(n, _)| *n != id);
            #[cfg(not(target_arch = "wasm32"))]
            self.landed_pages.retain(|(n, _)| *n != id);
            return Err(e);
        }
        Ok(())
    }
    /// Whether a window read off the frame landed for download `id` (#1330).
    fn landed_window(&self, id: u64) -> bool {
        self.landed_windows.iter().any(|(n, _)| *n == id)
    }
    /// Owns a principal-free predicate that survives queues and browser awaits.
    pub fn download_still(&self, id: u64) -> Option<crate::render::rustgis_tiles::cache::Still> {
        let claim = self.policy.work.claims.get(&id)?;
        let (c, live) = (claim.c.clone(), claim.live.clone());
        let unsigned = !c.allows_reserved();
        let still: crate::render::rustgis_tiles::cache::Still = Arc::new(move || live.load(Ordering::SeqCst) && c.check().is_ok());
        // The app starts the download under this context: it carries the stop on implicit signing
        // that the command's own context did, for a request that may not use connections.
        Some(if unsigned { rustgis_data::source::remote::unsigned_still(still) } else { still })
    }

    /// Where download `id` was asked, and the command that asked for it when its claim names a
    /// registered command, for its failure as it lands (the window says it as that command, not
    /// the step that adds what was downloaded). A download the window's own Add Data From URL
    /// started holds no claim: it is that command's, in the project open now, on no layer. A
    /// per-layer import download (`geolibreLayer`) names no command: the import already created its
    /// map and may have added other layers. Fetching the project itself (`geolibreProject`) keeps
    /// its command. None for one of a project replaced since.
    pub fn download_asked(&self, id: u64) -> Option<(Option<&'static str>, crate::StartedOn)> {
        let Some(claim) = self.policy.work.claims.get(&id) else {
            let command = crate::cmd::spec("layer.addUrl").map(|spec| spec.id);
            return self.downloading.contains(&id).then(|| (command, crate::StartedOn::new(self.opened, self.map().instance_id(), None)));
        };
        let command = match &claim.c.node.op {
            super::plan::Op::Command(spec) if !(claim.import && claim.params.get("geolibreLayer").is_some()) => Some(spec.id),
            _ => None,
        };
        Some((command, claim.c.started_on()))
    }
    /// Completes a read-in-place probe under its engine-held owner and exact original address.
    pub fn add_in_place_for(&mut self, id: u64, p: &Value) -> CmdResult {
        let c = self.policy.work.claims.get(&id).ok_or("no claimed URL request with that id")?.c.clone();
        self.check_delivery(&c)?;
        self.download_continues(id)?;
        self.download_params(id, p, true)?;
        let r = self.resume(&c, |s| s.run_url_completion(id, "layer.addUrl", p));
        self.policy.work.claims.remove(&id);
        self.downloading.retain(|n| *n != id);
        r?
    }
    /// Native delivery resumes the claim. Ordinary user-owned downloads retain their ingress.
    pub fn complete_download(&mut self, id: u64, p: &Value) -> CmdResult {
        if let Some(claim) = self.policy.work.claims.get(&id) {
            let c = claim.c.clone();
            if !self.policy_ingress_idle() {
                self.continuation_owner(&c)?;
            }
            let result = self.resume(&c, |s| s.run("layer.addDownload", p));
            // Consume only the owner's claim. A rejected foreign call never reaches this path.
            self.policy.work.claims.remove(&id);
            result?
        } else {
            self.run("layer.addDownload", p)
        }
    }
    /// Reconstructs the frozen effective request, allowing only documented completion refinements.
    pub(super) fn download_params(&self, id: u64, p: &Value, in_place: bool) -> Result<Value, String> {
        let claim = self.policy.work.claims.get(&id).ok_or("no claimed download with that id")?;
        self.check_continuation(&claim.c)?;
        let given = p.as_object().ok_or("download parameters must be an object")?;
        let mut params = claim.params.as_object().cloned().ok_or("the stored download parameters are not an object")?;
        for (key, value) in given {
            if ["geolibreProject", "geolibreLayer", "geolibreZarr"].contains(&key.as_str()) && !claim.import {
                return Err("a simple URL completion cannot import a project's internal targets".into());
            }
            let refinement = (key == "id" && value.as_u64() == Some(id))
                || (key == "cog" && in_place && value.as_bool() == Some(true))
                || (key == "whole" && value.as_bool() == Some(true))
                || (key == "zoom"
                    && crate::cmd::bool_value(value) == Some(false)
                    && claim.params.get(key).and_then(crate::cmd::bool_value) == Some(true))
                || (key == "window" && asked_window(&claim.params, value))
                // A GRIB file's range (`"bytes"`): the app downloads, and completes with, the
                // address that range makes of the claim's own, and no other.
                || (key == "url" && ranged_claim(&claim.params).is_some_and(|u| value.as_str() == Some(u.as_str())))
                // How an ArcGIS service draws the layer, read by the app from its description
                // while reading its features (#2080).
                || (key == "drawingInfo" && value.is_object() && crate::cmd::read_flag(&claim.params, "service"));
            if !refinement && claim.params.get(key) != Some(value) {
                return Err("the download's address or parameters changed since it was requested".into());
            }
            params.insert(key.clone(), value.clone());
        }
        params.insert("id".into(), json!(id));
        Ok(Value::Object(params))
    }
    /// Internal import flags are accepted only while applying that engine-issued claim.
    pub(crate) fn import_completion(&self, p: &Value) -> bool {
        p.get("id")
            .and_then(Value::as_u64)
            .and_then(|id| self.policy.work.claims.get(&id))
            .is_some_and(|claim| claim.import && self.check_delivery(&claim.c).is_ok())
    }
    /// Borrows stored completion authority; payload fields cannot manufacture one.
    pub(super) fn claim_for(&self, id: u64) -> Option<Continuation> {
        self.policy.work.claims.get(&id).map(|c| c.c.clone())
    }
    /// Moves claims with the project state so transactional replacement can roll back.
    pub(crate) fn take_policy_work(&mut self) -> Work {
        std::mem::take(&mut self.policy.work)
    }
    /// Restores the original project's still-owned claims after rollback.
    pub(crate) fn restore_policy_work(&mut self, work: Work) {
        self.policy.work = work;
    }
    /// Named callbacks own their claim; the native root retains its documented delivery role.
    pub(crate) fn download_owner(&self, id: u64) -> Result<(), String> {
        if let Some(claim) = self.policy.work.claims.get(&id) {
            self.check_delivery_owner(&claim.c)?;
        }
        Ok(())
    }
    /// A native queue retirement settles only the exact wait held by its sealed claim.
    /// No public request number or current caller can select another wait here.
    pub(crate) fn retire_download_claim(&mut self, id: u64, error: &str) {
        let Some(claim) = self.policy.work.claims.remove(&id) else { return };
        claim.live.store(false, Ordering::SeqCst);
        if let Some(number) = claim.params.get("request").and_then(Value::as_u64)
            && self.url_waits.holds(number, &claim.params)
        {
            let error = claim
                .params
                .get("url")
                .and_then(Value::as_str)
                .map_or_else(|| Self::redacted(error).into_string(), |url| crate::sources::message_with_address(url, error));
            self.url_waits.land(number, Err(error), crate::cmd::plugins::fetch::Added::default());
        }
        if claim.import {
            crate::cmd::geolibre::discard_pending(self, &claim.params);
        }
    }
    /// Consumes a completed claim and invalidates every captured predicate.
    pub(crate) fn forget_download_claim(&mut self, id: u64) {
        self.policy.work.claims.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::asked_window;
    use serde_json::json;

    /// A window the app read completes its request only as what was asked (#1330): the same box,
    /// cell size and `"cog"`, and nothing more; a request with no box takes no window.
    #[test]
    fn a_landed_window_completes_only_what_was_asked() {
        let asked = json!({"url": "https://x.org/a.tif", "bbox": [10.25, 45.5, 10.5, 45.75], "cellSize": 30, "name": "W"});
        assert!(asked_window(&asked, &json!({"bbox": [10.25, 45.5, 10.5, 45.75], "cellSize": 30})));
        assert!(!asked_window(&asked, &json!({"bbox": [0, 0, 1, 1], "cellSize": 30})), "another box");
        assert!(!asked_window(&asked, &json!({"bbox": [10.25, 45.5, 10.5, 45.75]})), "its cell size left out");
        assert!(!asked_window(&asked, &json!({"bbox": [10.25, 45.5, 10.5, 45.75], "cellSize": 30, "cog": true})), "cog not asked");
        assert!(!asked_window(&asked, &json!({"bbox": [10.25, 45.5, 10.5, 45.75], "cellSize": 30, "url": "https://y.org"})), "another key");
        assert!(!asked_window(&asked, &json!("view")), "not an object");
        let view = json!({"url": "https://x.org/a.tif", "bbox": "view", "cellSize": null});
        assert!(asked_window(&view, &json!({"bbox": "view"})), "a null cell size is none given");
        assert!(!asked_window(&json!({"url": "https://x.org/a.tif"}), &json!({})), "no box asked");
    }

    /// Callers that do not opt into `track_url_requests()` must not accumulate request numbers in
    /// `Session::last_url_requests`, while opt-in tracking captures created and joined requests
    /// without duplicates and restores outer tracking on completion (#5123).
    #[test]
    fn url_request_tracking_is_opt_in_and_clears_on_take() {
        let mut s = crate::Session::new(crate::Project::default());
        let first = json!({"url": "https://example.invalid/a.fgb", "bbox": [1.0, 2.0, 3.0, 4.0]});
        let second = json!({"url": "https://example.invalid/b.fgb", "bbox": [5.0, 6.0, 7.0, 8.0]});
        let nested_new = json!({"url": "https://example.invalid/nested.fgb", "bbox": [13.0, 14.0, 15.0, 16.0]});
        let req_num = |s: &crate::Session, url: &str| {
            s.url_requests
                .iter()
                .find(|r| r.params.get("url").and_then(serde_json::Value::as_str) == Some(url))
                .and_then(|r| r.params.get("request").and_then(serde_json::Value::as_u64))
                .expect("queued request number")
        };

        // Untracked calls leave `last_url_requests` as `None`.
        s.request_url(&first).unwrap();
        let first_num = req_num(&s, "https://example.invalid/a.fgb");
        assert!(s.last_url_requests.is_none());
        assert!(s.take_last_url_requests(None).is_empty());

        // Opt-in tracking records both newly created and joined requests once, and restores `None`.
        let outer = s.track_url_requests();
        assert!(outer.is_none());
        s.request_url(&first).unwrap(); // joins existing `first`
        s.request_url(&second).unwrap(); // creates `second`
        let second_num = req_num(&s, "https://example.invalid/b.fgb");
        s.request_url(&second).unwrap(); // joins `second` (deduped)

        // Nested tracking collects only the inner scope's requests (including newly created ones)
        // without merging them into the saved outer buffer.
        let outer_buffer = s.track_url_requests();
        assert_eq!(outer_buffer, Some(vec![first_num, second_num]));
        s.request_url(&first).unwrap();
        s.request_url(&nested_new).unwrap();
        let nested_num = req_num(&s, "https://example.invalid/nested.fgb");
        assert_eq!(s.take_last_url_requests(outer_buffer), vec![first_num, nested_num]);

        let tracked = s.take_last_url_requests(outer);
        assert_eq!(tracked, vec![first_num, second_num]);
        assert!(s.last_url_requests.is_none());

        // Subsequent untracked calls retain nothing.
        let third = json!({"url": "https://example.invalid/c.fgb", "bbox": [9.0, 10.0, 11.0, 12.0]});
        s.request_url(&third).unwrap();
        assert!(s.last_url_requests.is_none());
    }
}
