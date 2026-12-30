//! `map.extractTiles`: a desktop export, or a browser download whose range
//! reads are advanced between frames. The pending file owns the browser job:
//! rollback, project replacement and delivery use the usual file identities.

use rustgis_data::loss::{LossCode, Note, Notes};
use rustgis_map::tiles::{TileKind, is_web};
use rustgis_render::rustgis_tiles::{
    cache,
    pmtiles::{self, Extract, Extracted},
};
use serde_json::{Value, json};

use super::super::{
    exports::{self, Work, Wrote},
    ps, tiles,
};
use super::{Delivery, PendingFile};
use crate::{CmdResult, Session};

pub(super) struct Job {
    guard: rustgis_data::open_guard::Kept,
    read: Extract,
}

fn prepare(s: &Session, p: &Value) -> Result<(String, Job), String> {
    let i = tiles::find(s, p)?.ok_or("give the tile layer's name or index")?;
    let tile = s.map().tiles.get(i).ok_or("no tile layer at that index")?;
    if tile.kind != TileKind::PmTiles || !is_web(&tile.url) {
        return Err("choose a remote HTTP or HTTPS PMTiles layer".into());
    }
    let path = ps(p, "path").ok_or("give a .pmtiles path")?;
    let room = s.download_room()?;
    if room.is_some() {
        if path.contains(['/', '\\']) || path.len() <= 8 || !path.to_ascii_lowercase().ends_with(".pmtiles") {
            return Err("give a .pmtiles file name without a folder for the download".into());
        }
    } else {
        // The archive reader accepts file URLs, but the writer uses the path as given.
        exports::refuse_url_output("map.extractTiles", p, None)?;
        pmtiles::check_local(path)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            let file = std::path::Path::new(path);
            // The reader takes a Windows path anywhere; elsewhere it would be a file of that name.
            if !file.is_absolute() {
                return Err(format!("{path} isn't a full path on this computer: give one for the .pmtiles output"));
            }
            super::refuse_own_source(s, file)?;
            // Now, not once the tiles have been downloaded.
            if let Some(folder) = file.parent() {
                match std::fs::metadata(folder) {
                    Ok(meta) if meta.is_dir() => {}
                    Ok(_) => return Err(format!("{}: isn't a folder for the .pmtiles output", folder.display())),
                    Err(e) => return Err(exports::io_error(&e, path)),
                }
            }
        }
    }
    let zoom = |key| tiles::zoom_level(p, key)?.ok_or_else(|| format!("give {key} as a whole zoom level 0–24"));
    let bounds = <[f64; 4] as serde::Deserialize>::deserialize(p.get("bounds").unwrap_or(&Value::Null))
        .map_err(|_| "give bounds as [west, south, east, north] in degrees")?;
    let url = crate::service_logins::fetch_url(tile.reads_anonymously(&tile.url), &tile.url);
    let read = Extract::new(url, bounds, zoom("minZoom")?, zoom("maxZoom")?, room.map_or(usize::MAX, |r| r.bytes))?;
    Ok((path.to_string(), Job { guard: tile.open_guard.clone(), read }))
}

fn result(path: String, data: Extracted, download: bool) -> Result<Wrote, String> {
    let Extracted { bytes, tiles, min_zoom, max_zoom, skipped_zooms, omitted_metadata } = data;
    let mut notes = Notes::default();
    let answer = json!({"path":path,"tiles":tiles,"minZoom":min_zoom,"maxZoom":max_zoom,"bytes":bytes.len(),"skippedZooms":skipped_zooms});
    if !skipped_zooms.is_empty() {
        notes.push(Note::loss(
            LossCode::DroppedPmtilesZooms,
            format!("{path}: skipped {} zoom levels outside the source archive's range: {skipped_zooms:?}", skipped_zooms.len()),
        ));
    }
    if !omitted_metadata.is_empty() {
        notes.push(Note::loss(
            LossCode::DroppedPmtilesMetadata,
            format!(
                "{path}: left out {} metadata fields describing the source archive: {}",
                omitted_metadata.len(),
                omitted_metadata.join(", ")
            ),
        ));
    }
    notes.push(Note::plain(format!("Exported {path}: {tiles} tiles at zooms {min_zoom}–{max_zoom}")));
    let download = exports::place(download, &path, bytes)?;
    if download.is_none() {
        cache::reload_archive(&path);
    }
    Ok(Wrote {
        answer,
        notes,
        diagnostics: Vec::new(),
        refused_notes: Default::default(),
        written_path: Some(path),
        download,
        then: None,
        #[cfg(not(target_arch = "wasm32"))]
        owner: None,
        #[cfg(not(target_arch = "wasm32"))]
        crs_used: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        crs_converted: Vec::new(),
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(in crate::cmd) fn work(s: &Session, p: &Value) -> Result<Work, String> {
    let (path, job) = prepare(s, p)?;
    let download = s.downloads_files();
    Ok(Box::new(move || result(path, job.guard.with(|| job.read.run())?, download)))
}

#[cfg(target_arch = "wasm32")]
pub(in crate::cmd) fn work(_: &Session, _: &Value) -> Result<Work, String> {
    Err("the browser extracts PMTiles asynchronously; use map.extractTiles".into())
}

pub(in crate::cmd) fn run(s: &mut Session, p: &Value) -> CmdResult {
    if !s.downloads_files() {
        return exports::write_here(s, p, "map.extractTiles");
    }
    if progress(s).is_some() {
        return Err("another PMTiles extract is still running".into());
    }
    let (file_name, job) = prepare(s, p)?;
    let continuation = s.continuation()?;
    s.next_pending = s.next_pending.wrapping_add(1);
    let id = s.next_pending;
    s.file_outputs.push(PendingFile {
        continuation,
        id,
        file_name: file_name.clone(),
        bytes: None,
        from: Delivery::Extract(Box::new(job)),
    });
    s.request_only = true;
    Ok(json!({"pending":true,"download":id,"file":file_name}))
}

/// The browser's pending extract, as (addresses read, total).
pub fn progress(s: &Session) -> Option<(usize, usize)> {
    s.file_outputs.iter().find_map(|file| match &file.from {
        Delivery::Extract(job) => Some(job.read.progress()),
        _ => None,
    })
}

/// Poll the original request under its initiating authority. No range is
/// fetched after cancellation; delivery checks the queue budget again.
pub fn advance(s: &mut Session, cancel: bool) -> Result<(), String> {
    let Some(i) = s.file_outputs.iter().position(|f| matches!(f.from, Delivery::Extract(_))) else { return Ok(()) };
    s.check_delivery_owner(&s.file_outputs[i].continuation)?;
    let mut file = s.file_outputs.remove(i);
    let done = (|| {
        if cancel {
            return Err("PMTiles extraction cancelled".to_string());
        }
        let Delivery::Extract(job) = &mut file.from else { return Err("not a PMTiles extract".into()) };
        let data = s.resume(&file.continuation, |_| job.guard.with(|| job.read.advance()))??;
        if let Some(data) = data {
            let mut wrote = result(file.file_name.clone(), data, true)?;
            if let Some(bytes) = wrote.download.as_mut().and_then(std::sync::Arc::get_mut) {
                bytes.shrink_to_fit();
            }
            let held = wrote.download.as_ref().map_or(0, |b| b.capacity());
            if held > s.download_cap().saturating_sub(s.waiting_download_bytes()) {
                return Err(super::queue_full(s.download_cap()));
            }
            file.bytes = wrote.download.take();
            file.from = Delivery::Export(Box::new(wrote));
        }
        Ok(())
    })();
    if let Err(why) = done {
        if let Some(report) = &mut s.model_run {
            report.file_delivered(file.id, Some(&why));
        }
        return Err(why);
    }
    s.file_outputs.insert(i, file);
    Ok(())
}
