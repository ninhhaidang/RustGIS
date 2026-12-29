//! A rectangular extract of a PMTiles v3 archive. Use the same directory cache,
//! decompression and range reader as drawing, without asking the drawing cache
//! for substitutes at other zooms. Only one range is outstanding per extract.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};

use rustgis_data::{capped::Limit, progress};
use web_time::{Duration, Instant};

use super::{Builder, Info, NewArchive, TileType, tile_id};
use crate::template::TileId;

const MAX_TILES: usize = 4096;
/// One outstanding read at a time; don't let a full queue keep it alive indefinitely.
const MAX_DROPS_PER_READ: usize = 8;
const SMALLER: &str = "choose a smaller area or fewer zoom levels";
const LAT: f64 = 85.0511287798066;

/// The selected whole tiles, ordered as they will be written. East and south
/// edges on a tile boundary do not include another column or row.
fn plan([w, s, e, n]: [f64; 4], min: u8, max: u8) -> Result<Vec<TileId>, String> {
    if !(min <= max && max <= 24) {
        return Err("give whole zoom levels 0–24, minZoom no greater than maxZoom".into());
    }
    if !(-180.0 <= w && w < e && e <= 180.0 && -90.0 <= s && s < n && n <= 90.0 && s < LAT && n > -LAT) {
        return Err("give [west, south, east, north] in degrees within the Web Mercator world; split a crossing at the antimeridian".into());
    }
    if (w * 1e7).round() == (e * 1e7).round() || (s * 1e7).round() == (n * 1e7).round() {
        return Err("the area is too small for PMTiles bounds (one ten-millionth of a degree)".into());
    }
    let mut ids = Vec::new();
    for z in min..=max {
        let side = f64::from(1u32 << z);
        let x = |lon: f64| (lon + 180.0) / 360.0 * side;
        let y = |lat: f64| {
            let y = lat.clamp(-LAT, LAT).to_radians().tan().asinh();
            ((1.0 - y / std::f64::consts::PI) * 0.5 * side).clamp(0.0, side)
        };
        let (left, right) = (x(w).floor() as u32, x(e).ceil() as u32);
        let (top, bottom) = (y(n).floor() as u32, y(s).ceil() as u32);
        let count = u64::from(right - left) * u64::from(bottom - top);
        if count > (MAX_TILES - ids.len()) as u64 {
            return Err(format!("more than {MAX_TILES} tile addresses; {SMALLER}"));
        }
        for x in left..right {
            ids.extend((top..bottom).map(|y| TileId { z, x, y }));
        }
    }
    ids.sort_by_cached_key(|t| tile_id(t.z, t.x, t.y));
    Ok(ids)
}

/// The file and the number of nonempty tiles in it.
pub struct Extracted {
    pub bytes: Vec<u8>,
    pub tiles: usize,
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// Requested levels outside the archive's declared range, not gaps within it.
    pub skipped_zooms: Vec<u8>,
    /// Source-only fields that would point to or describe the wrong tiles.
    pub omitted_metadata: Vec<&'static str>,
}

enum Reply {
    Header(Arc<Info>),
    Tile(Vec<u8>),
}

/// An extract in progress. Drop it to stop requesting ranges.
pub struct Extract {
    archive: String,
    epoch: u64,
    asked_at: u64,
    drops: usize,
    skipped_zooms: Vec<u8>,
    bounds: [f64; 4],
    ids: Vec<TileId>,
    at: usize,
    info: Option<Arc<Info>>,
    /// Leaf callbacks may outlive the export. Dropping this last strong
    /// reference stops them starting more ranges after cancellation.
    live: Arc<()>,
    waiting: Option<(Instant, mpsc::Receiver<Result<Reply, String>>)>,
    tiles: Vec<(TileId, Vec<u8>)>,
    held: usize,
    limit: Limit,
}

impl Extract {
    /// Validates the whole request before any network access. The browser
    /// advances it across frames; a desktop export advances it on its worker.
    pub fn new(archive: String, bounds: [f64; 4], min: u8, max: u8, room: usize) -> Result<Self, String> {
        let ids = plan(bounds, min, max)?;
        // Decoded bytes, their capacity, and the growing file (each tile is
        // released as it goes into the file). Also bound a download by its queue.
        let most = rustgis_data::memory::planned(16 << 20, 128 << 20, 4).min(room);
        Ok(Self {
            epoch: crate::cache::archive_epoch(&archive),
            asked_at: crate::mbtiles::epoch(),
            drops: 0,
            skipped_zooms: Vec::new(),
            archive,
            bounds,
            ids,
            at: 0,
            info: None,
            live: Arc::new(()),
            waiting: None,
            tiles: Vec::new(),
            held: 0,
            limit: Limit::new(most),
        })
    }

    /// Tile addresses examined and requested, including gaps in sparse archives.
    pub fn progress(&self) -> (usize, usize) {
        (self.at, self.ids.len())
    }

    fn request(&self, t: TileId) -> (Instant, mpsc::Receiver<Result<Reply, String>>) {
        let (send, receive) = mpsc::channel();
        let live = Arc::downgrade(&self.live);
        crate::cache::with_still(Arc::new(move || live.strong_count() > 0), || {
            if let Some(info) = &self.info {
                let done = Box::new(move |r: Result<Vec<u8>, String>| {
                    let _ = send.send(r.map(Reply::Tile));
                });
                super::find(self.archive.clone(), info.clone(), tile_id(t.z, t.x, t.y), info.root.clone(), 0, true, done);
            } else {
                super::with_info(
                    &self.archive,
                    Box::new(move |r| {
                        let _ = send.send(r.map(Reply::Header));
                    }),
                );
            }
        });
        (Instant::now() + crate::cache::LONG_READ, receive)
    }

    /// Run on the export worker, waking regularly to check Cancel.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn run(mut self) -> Result<Extracted, String> {
        progress::begin(self.ids.len());
        loop {
            if let Some(data) = self.batch(true)? {
                return Ok(data);
            }
        }
    }

    /// A nonblocking batch for a download. `None` means call again.
    pub fn advance(&mut self) -> Result<Option<Extracted>, String> {
        self.batch(false)
    }

    fn batch(&mut self, wait: bool) -> Result<Option<Extracted>, String> {
        for _ in 0..32 {
            progress::check().map_err(|e| e.to_string())?;
            let Some(&id) = self.ids.get(self.at) else { return self.finish().map(Some) };
            if self.info.as_ref().is_some_and(|i| id.z < i.min_zoom || id.z > i.max_zoom) {
                if self.skipped_zooms.last() != Some(&id.z) {
                    self.skipped_zooms.push(id.z);
                }
                self.at += 1;
                progress::step(1).map_err(|e| e.to_string())?;
                continue;
            }
            if self.drops != 0 && self.waiting.is_none() {
                self.check_source()?;
            }
            let (deadline, rx) = self.waiting.take().unwrap_or_else(|| self.request(id));
            let reply = if wait {
                match rx.recv_timeout(Duration::from_millis(40)) {
                    Ok(r) => Some(r),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Err(self.interrupted()),
                }
            } else {
                match rx.try_recv() {
                    Ok(r) => Some(r),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return Err(self.interrupted()),
                }
            };
            let Some(reply) = reply else {
                // A background tab may wake long after the answer arrived. Only
                // time out a still-pending read, allowing even the large-range transport.
                if Instant::now() >= deadline {
                    return Err("timed out waiting for a PMTiles byte range".into());
                }
                self.waiting = Some((deadline, rx));
                return Ok(None);
            };
            if matches!(&reply, Err(e) if e == crate::cache::DROPPED) {
                self.check_source()?;
                self.drops += 1;
                if self.drops > MAX_DROPS_PER_READ {
                    return Err("the tile fetch queue is busy; try extracting again".into());
                }
                // Yield until the next frame, or briefly on the export worker.
                #[cfg(not(target_arch = "wasm32"))]
                if wait {
                    std::thread::sleep(Duration::from_millis(40));
                }
                return Ok(None);
            }
            self.drops = 0;
            match reply? {
                Reply::Header(info) => {
                    if info.epoch != self.epoch {
                        return Err("the PMTiles source changed during extraction".into());
                    }
                    if !info.metadata_matches {
                        return Err(super::ARCHIVE_CHANGED.into());
                    }
                    if matches!(info.tile_type, TileType::Unknown | TileType::Avif) {
                        return Err("extract requires vector, PNG, JPEG or WebP tiles".into());
                    }
                    self.info = Some(info);
                }
                Reply::Tile(bytes) => {
                    if !bytes.is_empty() {
                        self.held = self.held.saturating_add(bytes.capacity());
                        if self.held > self.limit.most() {
                            return Err(format!("decoded tiles exceed the extract budget of {} bytes; {SMALLER}", self.limit.most()));
                        }
                        self.tiles.push((id, bytes));
                    }
                    self.at += 1;
                    progress::step(1).map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(None)
    }

    // Reload can drop a pending header or leaf callback without sending a reply.
    fn interrupted(&self) -> String {
        self.check_source().err().unwrap_or_else(|| "the PMTiles range read was interrupted; try again".into())
    }

    fn check_source(&self) -> Result<(), String> {
        // A login change clears all cached archives, including public ones.
        if crate::cache::signed_out_since(self.asked_at) {
            return Err("a service sign-in changed during extraction; try again".into());
        }
        if crate::cache::archive_epoch(&self.archive) != self.epoch {
            return Err("the PMTiles source changed during extraction".into());
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<Extracted, String> {
        let info = self.info.as_ref().ok_or("no PMTiles header")?;
        self.check_source()?;
        let tiles = self.tiles.len();
        let mut builder = Builder::new(&self.limit);
        for (t, bytes) in self.tiles.drain(..) {
            progress::check().map_err(|e| e.to_string())?;
            builder.push(t.z, t.x, t.y, &bytes).map_err(|e| format!("{e}; {SMALLER}"))?;
        }
        let (min_zoom, max_zoom) = builder.zooms.ok_or("no tiles in that area and zoom range")?;
        // The new header supplies the bounds, centre and zooms. Don't copy
        // conflicting TileJSON values or statistics for the entire planet.
        let mut metadata: BTreeMap<_, _> = info.metadata.as_object().into_iter().flatten().map(|(k, v)| (k.as_str(), v)).collect();
        for key in ["bounds", "center", "minzoom", "maxzoom"] {
            metadata.remove(key);
        }
        let omitted_metadata = ["tiles", "tilestats"].into_iter().filter(|key| metadata.remove(*key).is_some()).collect();
        let meta = serde_json::to_vec(&metadata).map_err(|e| e.to_string())?;
        if meta.len() > super::MAX_BYTES {
            return Err("PMTiles metadata exceeds the 16 MiB limit".into());
        }
        let output = NewArchive { tile_type: info.tile_type, gzipped_tiles: false, bounds: self.bounds, metadata: serde_json::Value::Null };
        let bytes = builder.finish_with(meta, &output).map_err(|e| format!("{e}; {SMALLER}"))?;
        Ok(Extracted { bytes, tiles, min_zoom, max_zoom, skipped_zooms: std::mem::take(&mut self.skipped_zooms), omitted_metadata })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pmtiles_extract_address_limit_includes_gaps_and_excludes_touching_edges() {
        // At z13 half the world is 4096 columns. One narrow row north of the equator.
        let ids = plan([-180.0, 0.0, 0.0, 0.01], 13, 13).unwrap();
        assert_eq!(ids.len(), 4096);
        assert!(ids.iter().all(|id| id.x < 4096 && id.y == 4095));
        assert!(plan([-180.0, 0.0, 360.0 / 8192.0, 0.01], 13, 13).unwrap_err().contains("4096"));
    }

    #[test]
    fn pmtiles_extract_checks_for_a_ready_reply_before_timing_out_and_bounds_retries() {
        let _turn = crate::cache::turn();
        let archive = "/extract-queue.pmtiles";
        let new = || Extract::new(archive.into(), [0., 0., 1., 1.], 0, 0, 4096).unwrap();
        let mut read = new();
        let (tx, rx) = mpsc::channel();
        read.waiting = Some((Instant::now(), rx));
        assert!(matches!(read.advance(), Err(e) if e.contains("timed out")));
        drop(tx);

        let dropped = |read: &mut Extract| {
            let (tx, rx) = mpsc::channel();
            tx.send(Err(crate::cache::DROPPED.into())).unwrap();
            read.waiting = Some((Instant::now(), rx));
            read.advance()
        };
        let mut read = new();
        for _ in 0..MAX_DROPS_PER_READ {
            assert!(dropped(&mut read).unwrap().is_none());
            assert_eq!(read.progress(), (0, 1));
        }
        assert!(matches!(dropped(&mut read), Err(e) if e.contains("busy")));
        let mut read = new();
        assert!(dropped(&mut read).unwrap().is_none());
        crate::cache::reload_archive(archive);
        assert!(matches!(read.advance(), Err(e) if e.contains("changed")));
        assert!(matches!(dropped(&mut read), Err(e) if e.contains("changed")));
        let mut read = new();
        crate::cache::record_sign_out();
        assert!(matches!(dropped(&mut read), Err(e) if e.contains("sign-in")));
    }

    #[test]
    fn pmtiles_extract_explains_a_disconnected_range_read() {
        let _turn = crate::cache::turn();
        let archive = "/extract-interrupted.pmtiles";
        let pending = || {
            let mut read = Extract::new(archive.into(), [0., 0., 1., 1.], 0, 0, 4096).unwrap();
            let (tx, rx) = mpsc::channel();
            read.waiting = Some((Instant::now(), rx));
            drop(tx);
            read
        };
        assert!(matches!(pending().advance(), Err(e) if e.contains("interrupted")));
        let mut read = pending();
        crate::cache::reload_archive(archive);
        assert!(matches!(read.advance(), Err(e) if e.contains("source changed")));
        let mut read = pending();
        crate::cache::record_sign_out();
        assert!(matches!(read.batch(true), Err(e) if e.contains("sign-in")));
    }

    #[test]
    fn pmtiles_extract_keeps_a_completed_tile_when_resuming_after_the_deadline() {
        let _turn = crate::cache::turn();
        let bounds = [0., 0., 1., 1.];
        let mut read = Extract::new("/extract-ready.pmtiles".into(), bounds, 0, 0, 4096).unwrap();
        let options = NewArchive { tile_type: TileType::Mvt, gzipped_tiles: false, bounds, metadata: serde_json::json!({}) };
        let original = super::super::write(vec![(0, 0, 0, vec![1, 2, 3])], &options).unwrap();
        let (mut info, _, _) = super::super::parse_head(&original).unwrap();
        info.epoch = read.epoch;
        read.info = Some(Arc::new(info));
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(Reply::Tile(vec![1, 2, 3]))).unwrap();
        read.waiting = Some((Instant::now(), rx));
        assert_eq!(read.advance().unwrap().unwrap().bytes, original);
    }
}
