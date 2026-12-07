//! Bounded full-resolution area reads, shared by native workers and browser callbacks.
use super::*;
use rustgis_data::raster::Raster;

/// Opens the original grid, including files stored in strips. Looks never change stored values.
pub fn info(file: &str, done: Box<dyn FnOnce(Result<Arc<Info>, String>) + Send>) {
    let path = split(file).0;
    ask_again_if_dropped(path);
    with_any_info(path, done);
}

/// One original tile, clipped at the image edge. The shared tile cache has its own bound.
pub struct Tile {
    /// Top-left column and row on the original grid.
    pub origin: (u32, u32),
    pub raster: Raster,
    rounded: Vec<Vec<u64>>,
}
impl Tile {
    /// Whether this clipped sample changed during decoding, including a collision with no-data.
    pub fn rounded_at(&self, band: usize, index: usize) -> bool {
        self.rounded.get(band).and_then(|bits| bits.get(index / 64)).is_some_and(|word| word & (1 << (index % 64)) != 0)
    }
}

/// An admitted grid whose per-tile scratch fits the available memory. The budget is planned
/// once, before decoding any pixels; no full-resolution raster or tile list is retained.
#[derive(Clone)]
pub struct Reader {
    info: Arc<Info>,
    file: String,
    scratch: u64,
    budget: u64,
}
impl Reader {
    pub fn new(info: Arc<Info>, file: String) -> Result<Self, String> {
        let l = info.layout.levels.first().ok_or("no full-resolution grid")?;
        let samples =
            u64::from(l.tile_width.max(1)).saturating_mul(u64::from(l.tile_height.max(1))).saturating_mul(info.layout.bands.max(1) as u64);
        // A native sample, cached f32, clipped copy and precision flags, plus each band's
        // metadata. Compressed inputs are charged together before any of their requests start.
        let scratch = samples.saturating_mul(17).saturating_add((info.layout.bands.max(1) as u64).saturating_mul(512));
        let budget = rustgis_data::memory::planned(32 << 20, 96 << 20, 1) as u64;
        if scratch > budget {
            return Err(format!(
                "the area tile needs {samples} decoded samples ({scratch} bytes); this memory budget allows {budget} bytes; use a file with smaller tiles or fewer bands, or clip it first"
            ));
        }
        Ok(Self { info, file: split(&file).0.to_string(), scratch, budget })
    }

    /// Reads one level-zero tile (a strip too), without blocking the browser. A single OS read
    /// or chunk decode and clipped copy cannot be interrupted; cancellation is checked before and after it.
    pub fn tile(&self, index: u32, done: Box<dyn FnOnce(Result<Tile, String>) + Send>) {
        let Some(l) = self.info.layout.levels.first() else {
            done(Err("no full-resolution grid".into()));
            return;
        };
        if index >= l.tiles() {
            done(Err("no such full-resolution tile".into()));
            return;
        }
        let planes = if self.info.layout.planar { self.info.layout.bands.max(1) } else { 1 };
        let compressed = (0..planes).try_fold(0u64, |total, band| -> Result<u64, String> {
            let (chunk, _) = self.info.layout.chunk(l, index, band).ok_or("no such area chunk")?;
            let bytes = l.counts.get(chunk as usize).copied().ok_or("no size for the area chunk")?;
            total.checked_add(bytes).ok_or_else(|| "the area tile's compressed size is too large".to_string())
        });
        match compressed {
            Ok(bytes) if self.scratch.saturating_add(bytes) <= self.budget => {}
            Ok(bytes) => {
                done(Err(format!(
                    "area tile {index} needs {bytes} compressed bytes plus {} decoded bytes; this memory budget allows {} bytes; use a file with smaller tiles or fewer bands, or clip it first",
                    self.scratch, self.budget
                )));
                return;
            }
            Err(error) => {
                done(Err(error));
                return;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let revision = is_local_file(&self.file).then(|| (self.file.clone(), self.info.revision.get().cloned()));
        let bands = (0..self.info.layout.bands.max(1)).collect();
        let grid = self.info.clone();
        fetch_bands(
            self.info.clone(),
            self.file.clone(),
            0,
            vec![index],
            bands,
            None,
            Box::new(move |answer| {
                done(answer.and_then(|picked| {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some((path, before)) = revision
                        && before.is_none_or(|before| !before.current(&path))
                    {
                        retire_local(&path, &grid);
                        return Err(LOCAL_CHANGED.into());
                    }
                    decoded(&grid, index, picked)
                }));
            }),
        );
    }

    /// Waits for one bounded tile on a native worker, checking Cancel during I/O.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn tile_blocking(&self, index: u32) -> Result<Tile, String> {
        wait(|done| self.tile(index, done))
    }
}
fn decoded(grid: &Info, index: u32, picked: Vec<Picked>) -> Result<Tile, String> {
    let l = grid.layout.levels.first().ok_or("no full-resolution grid")?;
    let (tw, th) = (l.tile_width.max(1), l.tile_height.max(1));
    let (col, row) = (index % l.across() * tw, index / l.across() * th);
    let (width, height) = (tw.min(l.width - col), th.min(l.height - row));
    let mut values = Vec::new();
    let mut rounded = Vec::new();
    for (chunk, band) in picked.first().ok_or("the area tile was not read")? {
        let mut out = Vec::new();
        let mut flags = Vec::new();
        let may_round = chunk.may_round(*band);
        out.try_reserve_exact(width as usize * height as usize).map_err(|_| "not enough memory for an area tile; clip the image first")?;
        for y in 0..height {
            for x in 0..width {
                let at = y as usize * tw as usize + x as usize;
                let v = chunk.value(*band, at).ok_or("the area sample was not read")?;
                if may_round && chunk.rounded_at(*band, at) {
                    let samples = width as usize * height as usize;
                    if flags.is_empty() {
                        flags
                            .try_reserve_exact(samples.div_ceil(64))
                            .map_err(|_| "not enough memory for area precision flags; clip the image first")?;
                        flags.resize(samples.div_ceil(64), 0u64);
                    }
                    let clipped = out.len();
                    let word = flags.get_mut(clipped / 64).ok_or("the area precision flag was not allocated")?;
                    *word |= 1 << (clipped % 64);
                }
                out.push(v);
            }
        }
        values.push(out);
        rounded.push(flags);
    }
    let mut transform = grid.layout.transform;
    let origin = transform.to_world(f64::from(col), f64::from(row));
    (transform.origin_x, transform.origin_y) = (origin.x, origin.y);
    // The decoder compares no-data in f32, including a nonrepresentable marker.
    let raster = Raster::unmeasured(
        "area",
        width,
        height,
        values,
        transform,
        grid.layout.crs,
        grid.layout.nodata.map(|n| f64::from(n as f32)),
        grid.layout.color.clone(),
        grid.layout.data_type,
    )
    .map_err(|e| e.to_string())?;
    Ok(Tile { raster, rounded, origin: (col, row) })
}

/// Waits for the original header on a worker, checking Cancel while it is fetched too.
#[cfg(not(target_arch = "wasm32"))]
pub fn info_blocking(file: &str) -> Result<Arc<Info>, String> {
    wait(|done| info(file, done))
}

/// Uses the displayed grid when an area's native header needs to be rebuilt.
#[cfg(not(target_arch = "wasm32"))]
pub fn info_for_display_blocking(file: &str, raster: &Raster) -> Result<Arc<Info>, String> {
    let path = split(file).0;
    let source = HeaderSource::displayed(path, raster)?;
    ask_again_if_dropped(path);
    wait(|done| with_info_from(path, crate::cache::ceiling_for(path), source, done))
}
#[cfg(not(target_arch = "wasm32"))]
fn wait<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(Result<T, String>) + Send>)) -> Result<T, String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    start(Box::new(move |r| {
        let _ = tx.send(r);
    }));
    let started = Instant::now();
    loop {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(r) => return r,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err("the area read ended without an answer".into()),
            Err(_) if started.elapsed() >= Duration::from_secs(120) => return Err("the area read was not answered in two minutes".into()),
            Err(_) => {}
        }
    }
}
