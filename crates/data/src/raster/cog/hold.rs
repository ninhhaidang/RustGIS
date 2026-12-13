//! Hold a local overview without keeping its chunks in the drawing cache.

use std::cell::RefCell;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use super::*;
use crate::loss::{LossCode, Note};
use crate::raster::{FileRevision, Raster};

const DESKTOP_SAMPLES: usize = 64 << 20;
const PARALLEL_SAMPLES: usize = 1 << 20;
const UNKNOWN_MEMORY_SAMPLES: usize = 1 << 20;
// The same bound as one tile range in the drawing cache.
const MAX_COMPRESSED: usize = 16 << 20;

/// Clipped bands of the selected level, with nearest samples only when it exceeded the hold
/// budget. The caller can measure statistics separately from the read.
pub struct HeldLevel {
    pub width: u32,
    pub height: u32,
    pub bands: Vec<Vec<f32>>,
    rounded: Vec<u64>,
    // Count the output while it is decoded and while into_raster measures it.
    _memory: crate::memory::Holding,
}

impl HeldLevel {
    /// Applies the same geometry, metadata and rounded-value notices as the cached reader.
    pub fn into_raster(self, name: &str, source: &str, layout: &Layout, level: usize, revision: FileRevision) -> Result<Raster> {
        let l = layout.levels.get(level).ok_or_else(|| err("no such overview"))?;
        let mut transform = layout.transform_of(l);
        transform.pixel_width *= f64::from(l.width) / f64::from(self.width);
        transform.pixel_height *= f64::from(l.height) / f64::from(self.height);
        let mut raster = Raster::new(
            name,
            self.width,
            self.height,
            self.bands,
            transform,
            layout.crs,
            layout.nodata,
            layout.color.clone(),
            layout.data_type,
        )?;
        if (raster.width, raster.height) != (l.width, l.height)
            && let Some(full) = layout.levels.first()
        {
            raster.overview = Some((full.width, full.height));
        }
        super::describe_overview(&mut raster, source, layout, level, self.rounded);
        if (raster.width, raster.height) != (l.width, l.height) {
            raster.lost.push(Note::loss(
                LossCode::ApproximatedOverview,
                format!(
                    "the {} × {} overview exceeds the hold memory limit: keeping nearest samples in a {} × {} grid",
                    l.width, l.height, raster.width, raster.height,
                ),
            ));
        }
        raster.set_source_revision(revision);
        Ok(raster)
    }
}

/// Hold a local GeoTIFF level under an explicit output budget. Each worker reads from a
/// verified handle and uses the shared header, one decoder and one compressed chunk buffer.
/// An individual file read or codec call may block. Cancel and progress are checked between
/// chunks, and the live file revision is checked again before returning pixels. The
/// chunk count is the pixel-read step of the read-ahead's progress.
pub fn hold_local_level(path: &Path, revision: &FileRevision, header: &Sparse, layout: &Layout, level: usize) -> Result<HeldLevel> {
    // A phone holds no more than the browser does: it takes the browser's 32 million samples.
    let ceiling = if crate::memory::on_phone() { super::super::BROWSER_SAMPLES } else { DESKTOP_SAMPLES };
    hold(path, revision, header, layout, level, crate::threads::max(), |l, bands| {
        crate::memory::Holding::plan(UNKNOWN_MEMORY_SAMPLES, ceiling, 4, |budget| grid(l, bands, budget))
    })
}

/// The biggest centre-nearest grid along the powers-of-two steps that fits the budget.
fn grid(l: &Level, bands: usize, budget: usize) -> Option<(usize, (u32, u32))> {
    if budget < bands {
        return None;
    }
    let mut step = 1u32;
    loop {
        let (w, h) = (l.width.div_ceil(step), l.height.div_ceil(step));
        let samples = (w as usize).checked_mul(h as usize).and_then(|cells| cells.checked_mul(bands));
        if let Some(samples) = samples.filter(|n| *n <= budget) {
            return Some((samples, (w, h)));
        }
        // The last step covers a u32-sized axis with one sample.
        step = step.saturating_mul(2);
    }
}

fn hold(
    path: &Path,
    revision: &FileRevision,
    header: &Sparse,
    layout: &Layout,
    level: usize,
    threads: usize,
    plan: impl FnOnce(&Level, usize) -> Option<(crate::memory::Holding, (u32, u32))>,
) -> Result<HeldLevel> {
    use crate::{memory, progress};
    let l = layout.levels.get(level).ok_or_else(|| err("no such overview"))?;
    let bands = layout.bands;
    let per_chunk = layout.chunk_bands();
    if bands == 0 || l.width == 0 || l.height == 0 || l.tile_width == 0 || l.tile_height == 0 {
        return Err(err("the overview has an invalid image size, tile size or band count"));
    }
    let n = (l.tiles() as usize)
        .checked_mul(if layout.planar { bands } else { 1 })
        .filter(|n| *n <= super::MAX_TILES)
        .ok_or_else(|| err("too many overview chunks"))?;
    let counts = l.counts.get(..n).ok_or_else(|| err("the overview index is shorter than the image"))?;
    let compressed = counts.iter().copied().max().unwrap_or(0);
    if compressed > MAX_COMPRESSED as u64 {
        return Err(err("a compressed overview chunk exceeds the tile read limit"));
    }
    let (reservation, (width, height)) =
        plan(l, bands).ok_or_else(|| err("there isn't enough memory to hold the overview. Free memory and try again"))?;
    let cells = width as usize * height as usize;
    let chunk_samples = (l.tile_width as usize).saturating_mul(l.tile_height as usize).saturating_mul(per_chunk);
    if chunk_samples > super::MAX_TILE_BYTES / 4 {
        return Err(err("an overview chunk exceeds the decode limit"));
    }
    // Compressed bytes, decoder indexes and intermediate codec buffers, raw samples, f32
    // conversion and planar output. The calling thread's scratch is allowed separately.
    let scratch = (compressed as usize)
        .saturating_add(usize::try_from(header.held()).unwrap_or(usize::MAX).saturating_mul(4))
        .saturating_add(limits().intermediate_buffer_size)
        .saturating_add(chunk_samples.saturating_mul(18));
    let threads = if cells.saturating_mul(bands) < PARALLEL_SAMPLES {
        1
    } else {
        threads.min(n).min(1 + memory::thread_scratch() / scratch.max(1)).max(1)
    };
    progress::begin(n);
    progress::check()?;
    // Walker work is bounded by the number of retained and skipped IFDs in the layout scan.
    let metadata_ranges = crate::raster::geotiff::metadata_ranges(header.reader(), MAX_LEVELS + MAX_SKIPPED)?;
    // Its workers open the file by path: checked here, on the thread whose run admitted it, and
    // again by each worker under the same guard just before it opens the file (#4005).
    crate::open_guard::check(path)?;
    let guard = crate::open_guard::Kept::now();
    crate::provenance::path(path);
    let data = (0..bands)
        .map(|_| {
            let mut values = crate::raster::room(cells, width as usize, height as usize)?;
            values.resize(cells, layout.absent_value());
            Ok(values)
        })
        .collect::<Result<Vec<_>>>()?;
    let out = Mutex::new(HeldLevel { width, height, bands: data, rounded: vec![0; bands], _memory: reservation });
    let failure = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let next = AtomicUsize::new(0);
    let probe = progress::current();
    let still = crate::source::remote::current_still();
    let check = || {
        progress::check()?;
        crate::source::remote::check_still(&still).map_err(err)
    };
    let read = || -> Result<()> {
        let _progress = progress::install(probe.clone());
        check()?;
        guard.check(path)?;
        let mut file = File::open(path)?;
        let metadata = file.metadata()?;
        if &FileRevision::capture(&metadata)? != revision {
            return Err(err("the file changed since its header was read"));
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(compressed as usize).map_err(err)?;
        let chunk = RefCell::new((0, bytes));
        let input = ChunkInput { header: header.reader(), chunk: &chunk };
        let mut decoder = Decoder::new(crate::raster::geotiff::reader(input).map_err(err)?).map_err(err)?.with_limits(limits());
        decoder.seek_to_image(l.ifd).map_err(err)?;
        let mut lerc = crate::raster::lerc::Table::default();
        while !stop.load(Ordering::Relaxed) {
            check()?;
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(&count) = counts.get(index) else { break };
            if count != 0 {
                let &at = l.offsets.get(index).filter(|at| **at != 0).ok_or_else(|| err("an overview chunk has bytes but no offset"))?;
                let end = at
                    .checked_add(count)
                    .filter(|&end| end <= metadata.len())
                    .ok_or_else(|| err("an overview chunk is outside the file"))?;
                let before_end = metadata_ranges.partition_point(|range| range.start < end);
                if before_end.checked_sub(1).and_then(|last| metadata_ranges.get(last)).is_some_and(|range| range.end > at) {
                    return Err(err("an overview chunk overlaps TIFF metadata"));
                }
                {
                    let mut piece = chunk.borrow_mut();
                    piece.0 = at;
                    piece.1.resize(count as usize, 0);
                    file.seek(SeekFrom::Start(at))?;
                    file.read_exact(&mut piece.1)?;
                }
                let tile = decode_chunk(&mut decoder, layout, l, index as u32, &mut lerc, &[])?;
                let mut out = out.lock().map_err(|_| err("an overview chunk couldn't be copied"))?;
                out.copy_tile(l, layout.planar, index, &tile)?;
            }
            progress::step(1)?;
        }
        Ok(())
    };
    let fail = |e| {
        stop.store(true, Ordering::Relaxed);
        failure.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(e);
    };
    let work = || {
        if let Err(e) = read() {
            fail(e);
        }
    };
    std::thread::scope(|scope| {
        let workers: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
        work();
        for worker in workers {
            if worker.join().is_err() {
                fail(err("an overview chunk couldn't be decoded"));
            }
        }
    });
    check()?;
    if let Some(e) = failure.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    if FileRevision::of(path).as_ref() != Some(revision) {
        return Err(err("the file changed while its overview was read"));
    }
    out.into_inner().map_err(|_| err("the overview couldn't be read"))
}

/// The decoder's virtual file reads through the immutable ranged header and the current chunk.
/// It cannot make an additional file read or fill a second chunk buffer.
struct ChunkInput<'a> {
    header: Sparse,
    chunk: &'a RefCell<(u64, Vec<u8>)>,
}

impl Read for ChunkInput<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let chunk = self.chunk.borrow();
        let pos = self.header.pos;
        let from = pos.checked_sub(chunk.0).and_then(|offset| usize::try_from(offset).ok());
        if let Some(src) = from.and_then(|start| chunk.1.get(start..)).filter(|src| !src.is_empty()) {
            let n = dst.len().min(src.len());
            dst[..n].copy_from_slice(&src[..n]);
            self.header.pos = self.header.pos.saturating_add(n as u64);
            return Ok(n);
        }
        self.header.read(dst)
    }
}

impl Seek for ChunkInput<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.header.seek(to)
    }
}

impl HeldLevel {
    fn copy_tile(&mut self, level: &Level, planar: bool, index: usize, tile: &Tile) -> Result<()> {
        let tiles = level.tiles() as usize;
        let (plane, tile_index) = if planar { (index / tiles, index % tiles) } else { (0, index) };
        let across = level.across() as usize;
        let tw = level.tile_width as usize;
        let x0 = (tile_index % across * tw) as u32;
        let y0 = (tile_index / across * level.tile_height as usize) as u32;
        let x1 = x0.saturating_add(level.tile_width).min(level.width);
        let y1 = y0.saturating_add(level.tile_height).min(level.height);
        let first = |edge: u32, source: u32, held: u32| {
            // First held sample whose centre lands on or after this source pixel edge.
            let n = (2 * u128::from(edge) * u128::from(held)).saturating_sub(u128::from(source));
            n.div_ceil(2 * u128::from(source)) as u32
        };
        let xs = first(x0, level.width, self.width)..first(x1, level.width, self.width);
        let ys = first(y0, level.height, self.height)..first(y1, level.height, self.height);
        let nearest =
            |index: u32, source: u32, held: u32| (((2 * u128::from(index) + 1) * u128::from(source)) / (2 * u128::from(held))) as u32;
        let width = self.width as usize;
        let invalid = || err("a decoded overview chunk does not match its grid");
        for (band, values) in tile.bands.iter().enumerate() {
            let out = self.bands.get_mut(plane + band).ok_or_else(invalid)?;
            let mut rounded = 0;
            let has_rounding = tile.rounded.get(band).is_some();
            for y in ys.clone() {
                let sy = (nearest(y, level.height, self.height) - y0) as usize * tw;
                let dy = y as usize * width;
                let dst = out.get_mut(dy + xs.start as usize..dy + xs.end as usize).ok_or_else(invalid)?;
                if self.width == level.width {
                    let a = (xs.start - x0) as usize;
                    let b = (xs.end - x0) as usize;
                    dst.copy_from_slice(values.get(sy + a..sy + b).ok_or_else(invalid)?);
                    if has_rounding {
                        rounded += (a..b).filter(|x| tile.rounded_at(band, sy + x)).count() as u64;
                    }
                } else {
                    for (x, dst) in xs.clone().zip(dst) {
                        let at = sy + (nearest(x, level.width, self.width) - x0) as usize;
                        *dst = *values.get(at).ok_or_else(invalid)?;
                        rounded += u64::from(has_rounding && tile.rounded_at(band, at));
                    }
                }
            }
            if let Some(total) = self.rounded.get_mut(plane + band) {
                *total += rounded;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(folder: &Path, bytes: Vec<u8>) -> (std::path::PathBuf, FileRevision, Sparse, Box<Layout>) {
        let path = folder.join("hold.tif");
        std::fs::write(&path, &bytes).unwrap();
        let revision = FileRevision::of(&path).unwrap();
        let header = Sparse::default().with_len(bytes.len() as u64).with(0, bytes);
        let Parse::Done(layout) = super::super::layout(&header).unwrap() else { panic!("couldn't read the test layout") };
        (path, revision, header, layout)
    }

    fn hold_with_budget(
        path: &Path,
        revision: &FileRevision,
        header: &Sparse,
        layout: &Layout,
        level: usize,
        budget: usize,
        threads: usize,
    ) -> Result<HeldLevel> {
        hold(path, revision, header, layout, level, threads, |l, bands| {
            let (samples, size) = grid(l, bands, budget)?;
            Some((crate::memory::Holding::of(samples as u64 * 4), size))
        })
    }

    #[test]
    fn a_hold_refusal_distinguishes_low_memory_from_an_invalid_grid() {
        let folder = tempfile::tempdir().unwrap();
        let bytes = include_bytes!("../../../tests/data/overview/dense-pyramid.tif").to_vec();
        let (path, revision, header, mut layout) = fixture(folder.path(), bytes);
        let low = hold_with_budget(&path, &revision, &header, &layout, 1, 3, 1).err().unwrap();
        let valid = hold_with_budget(&path, &revision, &header, &layout, 1, 4, 1).unwrap();
        assert_eq!((valid.width, valid.height, valid.bands.len()), (1, 1, 4));

        layout.levels[1].tile_height = 0;
        let invalid = hold_with_budget(&path, &revision, &header, &layout, 1, 4, 1).err().unwrap();
        assert!(low.to_string().contains("Free memory and try again"), "{low}");
        assert!(invalid.to_string().contains("invalid image size, tile size or band count"), "{invalid}");
    }

    #[test]
    fn holds_the_stored_lzw_overview_and_decimates_only_over_budget() {
        let folder = tempfile::tempdir().unwrap();
        let bytes = include_bytes!("../../../tests/data/overview/dense-pyramid.tif").to_vec();
        let (path, revision, header, layout) = fixture(folder.path(), bytes);
        let load = |budget| hold_with_budget(&path, &revision, &header, &layout, 1, budget, 1).unwrap();
        let exact = load(17 * 16 * 4);
        assert_eq!((exact.width, exact.height, exact.bands.len()), (17, 16, 4));
        for (band, first, last, sum) in [
            (&exact.bands[0], 1000., 1412., 328243.),
            (&exact.bands[1], 2000., 2412., 600243.),
            (&exact.bands[2], 3000., 3412., 872243.),
            (&exact.bands[3], 4000., 4412., 1144243.),
        ] {
            assert_eq!(band.len(), 17 * 16);
            assert_eq!((band[0], band[17 * 16 - 1], band.iter().sum::<f32>()), (first, last, sum));
        }
        let raster = exact.into_raster("test", "hold.tif", &layout, 1, revision.clone()).unwrap();
        assert!(raster.lost.is_empty(), "{:?}", raster.lost);

        let small = load(17 * 16 * 4 - 1);
        assert_eq!((small.width, small.height), (9, 8));
        // Centre-nearest chooses source row 1 for the first output row, and (16, 15)
        // for the last cell, including the clipped right and bottom edges.
        for (band, original) in small.bands.iter().zip(&raster.bands) {
            assert_eq!(band[0], original.data[17]);
            assert_eq!(band[71], original.data[271]);
        }
        let small = small.into_raster("test", "hold.tif", &layout, 1, revision.clone()).unwrap();
        assert_eq!(small.lost[0].loss, Some(LossCode::ApproximatedOverview));
        assert_eq!(small.lost.len(), 1);
        assert_eq!(small.overview, Some((33, 31)));
        let edge = |r: &Raster| r.transform.to_world(f64::from(r.width), f64::from(r.height));
        let (full, reduced) = (edge(&raster), edge(&small));
        assert!((full.x - reduced.x).abs() < 1e-12 && (full.y - reduced.y).abs() < 1e-12);
    }

    #[test]
    fn refuses_a_tile_that_overlaps_out_of_line_tiff_metadata() {
        let folder = tempfile::tempdir().unwrap();
        let mut bytes = super::super::example(16, 16);
        let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let count = usize::from(u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()));
        let entries = bytes[ifd + 2..ifd + 2 + 12 * count].as_chunks_mut::<12>().0;
        let tag = |entry: &[u8; 12]| u16::from_le_bytes(entry[..2].try_into().unwrap());
        let tiepoint: [u8; 4] = entries.iter().find(|entry| tag(entry) == 33922).unwrap()[8..12].try_into().unwrap();
        // The tile now starts inside the GeoTIFF tiepoint array. The file still has
        // enough bytes for its declared tile count, and the same header parses.
        entries.iter_mut().find(|entry| tag(entry) == 324).unwrap()[8..12].copy_from_slice(&tiepoint);
        let (path, revision, header, layout) = fixture(folder.path(), bytes);
        let result = hold_with_budget(&path, &revision, &header, &layout, 0, 16 * 16, 1);
        assert!(result.is_err_and(|error| error.to_string().contains("overlaps TIFF metadata")));
    }

    #[test]
    fn refuses_a_hold_when_metadata_scan_stops_at_a_later_directory() {
        let folder = tempfile::tempdir().unwrap();
        let mut bytes = super::super::example(32, 16);
        let u16_at = |bytes: &[u8], at: usize| u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap());
        let u32_at = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
        let first = u32_at(&bytes, 4);
        let end = first + 2 + 12 * usize::from(u16_at(&bytes, first));
        let second = u32_at(&bytes, end);
        let second_count = u16_at(&bytes, second);
        let entries = bytes[second + 2..second + 2 + 12 * usize::from(second_count)].to_vec();
        let offsets = bytes[first + 2..end].as_chunks::<12>().0.iter().find(|entry| u16_at(*entry, 0) == 324).unwrap();
        let offsets = u32_at(offsets, 8);
        // A later IFD with every tag needed by the layout and more than the metadata walk can
        // verify. Point the first tile of the held image at this directory.
        let later = (bytes.len() as u32).to_le_bytes();
        bytes[end..end + 4].copy_from_slice(&later);
        bytes[offsets..offsets + 4].copy_from_slice(&later);
        bytes.extend_from_slice(&4097u16.to_le_bytes());
        bytes.extend_from_slice(&entries);
        let unknown_short = [0xfd, 0xff, 3, 0, 1, 0, 0, 0, 0, 0, 0, 0];
        for _ in second_count..4097 {
            bytes.extend_from_slice(&unknown_short);
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let (path, revision, header, layout) = fixture(folder.path(), bytes);
        assert!(layout.scan_complete);
        assert_eq!(layout.levels.len(), 2);
        let result = hold_with_budget(&path, &revision, &header, &layout, 0, 32 * 32, 1);
        assert!(result.is_err_and(|error| error.to_string().contains("could not verify the complete TIFF metadata scan")));
    }

    #[test]
    fn concurrent_holds_share_a_tight_memory_budget() {
        const CHILD: &str = "RUSTGIS_TEST_CONCURRENT_HOLDS";
        const PHYSICAL: u64 = 64 << 20;
        if std::env::var_os(CHILD).is_none() {
            // Both the physical-memory override and the held-byte count are process-wide.
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "raster::cog::hold::tests::concurrent_holds_share_a_tight_memory_budget"])
                .env(CHILD, "1")
                .env(crate::memory::OVERRIDE, PHYSICAL.to_string())
                .output()
                .unwrap();
            assert!(child.status.success(), "{}", String::from_utf8_lossy(&child.stdout));
            return;
        }

        use std::sync::mpsc::{Receiver, Sender, channel};
        struct Pause(Sender<()>, Mutex<Receiver<()>>);
        impl crate::progress::Probe for Pause {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, _: u64) {
                self.0.send(()).unwrap();
                let _ = self.1.lock().unwrap().recv();
            }
            fn advance(&self, _: u64) {}
        }

        let existing = crate::memory::Holding::of(48 * (1 << 20) - 1500);
        let folder = tempfile::tempdir().unwrap();
        let (path, revision, header, layout) = fixture(folder.path(), super::super::example(16, 16));
        let load = || hold_local_level(&path, &revision, &header, &layout, 0);
        let (started, start) = channel();
        let (resume, paused) = channel();
        let (first, second) = std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .spawn_scoped(scope, || {
                    let _probe = crate::progress::install(Some(Arc::new(Pause(started, Mutex::new(paused)))));
                    load()
                })
                .unwrap();
            let second = start.recv().map(|()| load());
            drop(resume);
            (worker.join().unwrap().unwrap(), second.unwrap().unwrap())
        });
        assert_eq!((first.width, first.height), (16, 16));
        assert_eq!((second.width, second.height), (8, 8));
        assert_eq!(crate::memory::held(), existing.bytes() + 1280);
        drop((first, second));
        assert_eq!(crate::memory::held(), existing.bytes());
    }

    /// A worker opens the file by path after the calling thread checked it: a folder swapped for a
    /// link into a protected folder in between is refused by the worker, under the calling
    /// thread's guard (#4005). The probe holds the spawned worker at its first check until the
    /// calling thread has read every chunk and let the file go, then swaps the folder for a copy
    /// made to pass for the file (on Windows a junction, its size and times alike; on Unix a
    /// symbolic link, whose new inode the revision check also refuses).
    #[test]
    fn a_worker_checks_the_guard_again_before_it_opens_the_file() {
        use crate::open_guard::{Guard, with_guard};
        use std::sync::atomic::AtomicU64;
        struct Swapping {
            caller: std::thread::ThreadId,
            chunks: AtomicU64,
            done: AtomicU64,
            swap: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        }
        impl crate::progress::Probe for Swapping {
            fn cancelled(&self) -> bool {
                if std::thread::current().id() != self.caller
                    && let Some(swap) = self.swap.lock().unwrap().take()
                {
                    let waited = std::time::Instant::now();
                    while self.done.load(Ordering::SeqCst) < self.chunks.load(Ordering::SeqCst) && waited.elapsed().as_secs() < 10 {
                        std::thread::yield_now();
                    }
                    swap();
                }
                false
            }
            fn begin(&self, n: u64) {
                self.chunks.store(n, Ordering::SeqCst);
            }
            fn advance(&self, n: u64) {
                self.done.fetch_add(n, Ordering::SeqCst);
            }
        }
        let root = tempfile::tempdir().unwrap();
        let (data, protected) = (root.path().join("data"), root.path().join("app"));
        let (folder, kept) = (data.join("survey"), protected.join("survey"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&kept).unwrap();
        // Past the samples read on one thread, so a worker is spawned.
        let bytes = super::super::example_with(&super::super::Example {
            size: 513,
            tile: 32,
            bands: 4,
            no_overviews: true,
            planar: true,
            wide: true,
            sparse: true,
            ..Default::default()
        });
        let (path, revision, header, layout) = fixture(&folder, bytes.clone());
        let copy = kept.join("hold.tif");
        std::fs::write(&copy, &bytes).unwrap();
        let made = std::fs::metadata(&path).unwrap();
        let times = std::fs::FileTimes::new().set_modified(made.modified().unwrap());
        #[cfg(windows)]
        let times = {
            use std::os::windows::fs::FileTimesExt;
            times.set_created(made.created().unwrap())
        };
        std::fs::File::options().write(true).open(&copy).unwrap().set_times(times).unwrap();
        let (from, to) = (folder.clone(), kept.clone());
        let swap = move || {
            let waited = std::time::Instant::now();
            // The calling thread may still be letting go of the file.
            while std::fs::rename(&from, from.with_extension("was")).is_err() && waited.elapsed().as_secs() < 10 {
                std::thread::yield_now();
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&to, &from).unwrap();
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(&from).arg(&to).output().unwrap().status.success());
        };
        let probe = Arc::new(Swapping {
            caller: std::thread::current().id(),
            chunks: AtomicU64::new(u64::MAX),
            done: AtomicU64::new(0),
            swap: Mutex::new(Some(Box::new(swap))),
        });
        let _installed = crate::progress::install(Some(probe));
        let guard = Guard::new(vec![protected.canonicalize().unwrap()], std::slice::from_ref(&path), "run it yourself in RustGIS");
        let held = with_guard(Some(guard), || hold_with_budget(&path, &revision, &header, &layout, 0, 513 * 513 * 4, 2));
        let error = held.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(error.contains("RustGIS's own settings, data or plugin folders"), "{error}");
    }

    #[test]
    fn parallel_hold_has_identical_pixels_and_cancel_allows_a_retry() {
        let folder = tempfile::tempdir().unwrap();
        let bytes = super::super::example_with(&super::super::Example {
            size: 513,
            tile: 32,
            bands: 4,
            no_overviews: true,
            planar: true,
            wide: true,
            sparse: true,
            ..Default::default()
        });
        let (path, revision, header, layout) = fixture(folder.path(), bytes);
        let load = |threads| hold_with_budget(&path, &revision, &header, &layout, 0, 513 * 513 * 4, threads);
        {
            let probe = crate::progress::tests::Counted::cancelling_after(2);
            let _installed = crate::progress::install(Some(probe.clone()));
            assert!(matches!(load(1), Err(DataError::Cancelled)));
            assert_eq!(probe.done.load(Ordering::Relaxed), 2);
            assert_eq!(probe.total.load(Ordering::Relaxed), 17 * 17 * 4);
        }
        let one = load(1).unwrap();
        let many = load(4).unwrap();
        assert!(one.rounded.iter().all(|count| *count > 0));
        assert_eq!(many.rounded, one.rounded);
        assert_eq!(many.bands.len(), 4);
        for (single, parallel) in one.bands.iter().zip(&many.bands) {
            assert_eq!(parallel.len(), 513 * 513);
            assert!(single.iter().zip(parallel).all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }
}
