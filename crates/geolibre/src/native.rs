//! Running a prepared [`Job`] natively: stage its files in a fresh scratch folder, run the
//! `geolibre` program there, and read the new files back.

use std::path::{Path, PathBuf};

use rustgis_analysis::ToolResult;

use crate::{Job, finish_within, runner};

/// A scratch folder for one run, removed afterwards. It holds copies of the user's layers, so on
/// Unix it and the files staged in it are private to the user (`0700`, `0600`) whatever the
/// umask: the system's temporary folder is shared by every user there. Windows keeps `%TEMP%`
/// in the user's profile by default.
struct Scratch(PathBuf);

impl Scratch {
    /// A new, empty folder: never one that already exists (left over, or made by someone else
    /// on a shared machine), so no old file can pass for a tool's output.
    fn new() -> Result<Scratch, String> {
        Scratch::new_in(&std::env::temp_dir())
    }

    /// [`Scratch::new`] in `parent`: a new folder made in one step, which fails rather than use one
    /// already there (the next name is tried).
    fn new_in(parent: &Path) -> Result<Scratch, String> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let mut last = None;
        for _ in 0..16 {
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = parent.join(format!("rustgis-gp-{}-{nanos:x}-{n}", std::process::id()));
            #[cfg_attr(not(unix), expect(unused_mut, reason = "only Unix sets a mode on the builder"))]
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            match builder.create(&dir) {
                Ok(()) => return Ok(Scratch(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = Some(e),
                Err(e) => return Err(format!("can't create a scratch folder: {e}")),
            }
        }
        Err(format!("can't create a scratch folder: {}", last.map(|e| e.to_string()).unwrap_or_default()))
    }

    /// Writes a staged input as a new file, readable only by the user on Unix.
    fn stage(&self, name: &str, bytes: &[u8]) -> Result<(), String> {
        use std::io::Write as _;
        let path = self.0.join(name);
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options.open(&path).and_then(|mut f| f.write_all(bytes)).map_err(|e| format!("can't write {}: {e}", path.display()))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Least aggregate byte budget for reading a native GeoLibre run's output files into memory:
/// matches the desktop floor other whole-result budgets use (`flowpath`, `read_budget`,
/// `memory::undo_history`), so ordinary multi-output runs still succeed when memory is unknown
/// or mostly held.
const OUTPUT_BUDGET_FLOOR: usize = 256 << 20;
/// Most aggregate bytes planned for one native GeoLibre run's outputs, however much memory the
/// computer has: 4 GiB, matching `memory::undo_history` (just above `raster::SAMPLES_CEILING`'s
/// 1 billion `f32` samples, about 3.7 GiB), so a run returning many large rasters cannot grow
/// unboundedly.
const OUTPUT_BUDGET_CEILING: u64 = 4 << 30;

/// Aggregate byte budget for reading a native GeoLibre run's output files into memory, or what
/// [`OUTPUT_BUDGET`] sets on this thread under test.
fn output_budget() -> u64 {
    #[cfg(test)]
    if let Some(limit) = OUTPUT_BUDGET.with(std::cell::Cell::get) {
        return limit;
    }
    let ceiling = usize::try_from(OUTPUT_BUDGET_CEILING).unwrap_or(usize::MAX);
    rustgis_data::memory::planned(OUTPUT_BUDGET_FLOOR, ceiling, 1) as u64
}

#[cfg(test)]
thread_local! {
    /// [`output_budget`]'s limit in bytes on this thread, under test.
    pub(crate) static OUTPUT_BUDGET: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Bytes this output file is planned to take in memory once loaded: its encoded file length plus,
/// for GeoTIFFs and ASCII grids whose header reads cleanly, their decoded pixel bytes
/// (`width × height × bands × max(sample_bytes, 4)` for GeoTIFFs; `ncols × nrows × 4` for ASCII
/// grids), since `gp.rs` holds both the decoded `Raster` and the encoded bytes in
/// `RasterLayer::from_bytes`. Other formats (such as GeoJSON, CSV, shapefiles and GeoParquet)
/// budget their encoded size only because their decoded size isn't cheaply available from a
/// header.
fn planned_file_bytes(path: &Path, name: &str, encoded: u64) -> u64 {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("");
    let decoded = if ext.eq_ignore_ascii_case("tif") || ext.eq_ignore_ascii_case("tiff") {
        std::fs::File::open(path)
            .ok()
            .and_then(|file| rustgis_data::raster::geotiff::decoded_bytes(std::io::BufReader::new(file)))
            .unwrap_or(0)
    } else if ext.eq_ignore_ascii_case("asc") {
        std::fs::File::open(path).ok().and_then(rustgis_data::raster::ascii::decoded_bytes).unwrap_or(0)
    } else {
        0
    };
    encoded.saturating_add(decoded)
}

fn budget_exceeded(files: usize, total: u64, limit: u64) -> String {
    const MIB: u64 = 1 << 20;
    let (total_text, limit_text) = if limit >= MIB {
        (format!("{} MiB", total.div_ceil(MIB)), format!("{} MiB", limit / MIB))
    } else {
        (format!("{total} bytes"), format!("{limit} bytes"))
    };
    let noun = if files == 1 { "file" } else { "files" };
    rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
        "{files} output {noun} would need about {total_text} in memory, more than the {limit_text} budget; run with fewer bands or components, or clip the input to a smaller extent first"
    ))
}

/// The files in `dir` that aren't staged inputs, by file name, budgeted before reading, together
/// with the remaining byte budget for any post-read expansion (such as packed-colour splitting).
fn new_files(dir: &Path, job: &Job) -> Result<(Vec<(String, Vec<u8>)>, u64), String> {
    read_new_files(dir, job, |p| std::fs::read(p))
}

/// Stats every new file in `dir` (excluding staged inputs) and checks their aggregate planned
/// memory against [`output_budget`] before reading any file body into memory. Returns the read
/// files and the remaining byte budget.
fn read_new_files(
    dir: &Path,
    job: &Job,
    mut read: impl FnMut(&Path) -> std::io::Result<Vec<u8>>,
) -> Result<(Vec<(String, Vec<u8>)>, u64), String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("can't list tool outputs: {e}"))?;
    let mut candidates = Vec::new();
    let mut total = 0u64;
    for entry in rd {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let entry = entry.map_err(|e| format!("can't list tool outputs: {e}"))?;
        let name = entry.file_name().to_string_lossy().to_string();
        if job.files.iter().any(|(f, _)| *f == name) {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::metadata(&path).map_err(|e| format!("can't inspect output {name}: {e}"))?;
        if !meta.is_file() {
            continue;
        }
        total = total.saturating_add(planned_file_bytes(&path, &name, meta.len()));
        candidates.push((path, name));
    }
    let limit = output_budget();
    if total > limit {
        return Err(budget_exceeded(candidates.len(), total, limit));
    }
    let mut out = Vec::with_capacity(candidates.len());
    for (path, name) in candidates {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let bytes = read(&path).map_err(|e| format!("can't read output {name}: {e}"))?;
        out.push((name, bytes));
    }
    Ok((out, limit.saturating_sub(total)))
}

pub(crate) fn run(job: &Job) -> Result<ToolResult, String> {
    run_pinned(job, &runner::ResolvedRunner::capture()?, &|| Ok(()))
}

/// Stages only after the captured runner and live caller are still valid.
pub(crate) fn run_pinned(job: &Job, pin: &runner::ResolvedRunner, live: &dyn Fn() -> Result<(), String>) -> Result<ToolResult, String> {
    pin.check()?;
    live()?;
    let scratch = Scratch::new()?;
    for (name, bytes) in &job.files {
        scratch.stage(name, bytes)?;
    }
    let lines = runner::run_pinned(pin, &job.tool, &job.argv(&scratch.0.display().to_string()), &scratch.0, live)?;
    let (mut files, remaining) = new_files(&scratch.0, job)?;
    let mut result = finish_within(job, &mut files, &lines, Some(&scratch.0), Some(remaining));
    // A runner older than the one this RustGIS was built for, said on its first run (#4076):
    // first, so the run's own last message (what `gp.batch` takes as an item's error) stays last.
    if let Some(note) = pin.older_once() {
        result.messages.insert(0, note);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own under the system's temporary folder, removed afterwards.
    struct Parent(PathBuf);

    impl Parent {
        fn new(name: &str) -> Parent {
            let dir = std::env::temp_dir().join(format!("rustgis-gp-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a temporary folder");
            Parent(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Parent {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Other users can't list the scratch folder or read what is staged in it, even where the
    /// umask would leave new files readable by everyone.
    #[cfg(unix)]
    #[test]
    fn scratch_folders_and_staged_inputs_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let parent = Parent::new("private");
        // A shared parent, as /tmp is: what the folder allows is then what others get.
        std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o777)).expect("a shared parent");
        let scratch = Scratch::new_in(parent.path()).expect("a scratch folder");
        scratch.stage("roads.geojson", b"{}").expect("a staged input");
        let mode = |p: &Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&scratch.0), 0o700, "the scratch folder");
        assert_eq!(mode(&scratch.0.join("roads.geojson")), 0o600, "a staged input");
        assert_eq!(std::fs::read(scratch.0.join("roads.geojson")).expect("read back"), b"{}");
    }

    /// A staged input never writes through a file that is already there.
    #[test]
    fn staging_refuses_a_file_that_already_exists() {
        let parent = Parent::new("exists");
        let scratch = Scratch::new_in(parent.path()).expect("a scratch folder");
        std::fs::write(scratch.0.join("taken.csv"), b"old").expect("an existing file");
        assert!(scratch.stage("taken.csv", b"new").is_err());
        assert_eq!(std::fs::read(scratch.0.join("taken.csv")).expect("read back"), b"old");
    }

    /// The folder is removed with what it holds when the run ends.
    #[test]
    fn a_scratch_folder_is_removed_afterwards() {
        let parent = Parent::new("removed");
        let scratch = Scratch::new_in(parent.path()).expect("a scratch folder");
        scratch.stage("a.tif", b"x").expect("a staged input");
        let dir = scratch.0.clone();
        drop(scratch);
        assert!(!dir.exists());
    }

    fn with_output_budget<T>(limit: u64, f: impl FnOnce() -> T) -> T {
        struct Restore(Option<u64>);
        impl Drop for Restore {
            fn drop(&mut self) {
                OUTPUT_BUDGET.with(|c| c.set(self.0));
            }
        }
        let _restore = Restore(OUTPUT_BUDGET.with(|c| c.replace(Some(limit))));
        f()
    }

    /// Multiple output files in a scratch folder whose aggregate size exceeds the budget are
    /// refused before any file is read, with `MemoryBudgetExceeded` and an actionable message;
    /// under the budget, all new outputs (and no staged inputs) are returned (#5393).
    #[test]
    fn new_files_enforces_output_memory_budget() {
        use rustgis_data::error::ErrorCode;
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

        let parent = Parent::new("budget");
        let scratch = Scratch::new_in(parent.path()).expect("a scratch folder");

        // A staged input that must not count against the output budget or be returned.
        let staged_bytes = vec![b's'; 4096];
        scratch.stage("in0-dem.tif", &staged_bytes).expect("staged input");

        // Write three compressed GeoTIFF outputs (like PCA components): each is 64×64 Float32
        // (16,384 decoded bytes), while its compressed bytes on disk are much smaller.
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_650_000.0, pixel_width: 30.0, pixel_height: -30.0 };
        let raster =
            Raster::new("comp", 64, 64, vec![vec![0.0; 64 * 64]], gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Gray, "Float32")
                .unwrap();
        let tiff = rustgis_data::raster::geotiff::write(&raster, 0).unwrap();
        let encoded_one = tiff.len() as u64;
        let decoded_one = (64 * 64 * std::mem::size_of::<f32>()) as u64;
        assert!(decoded_one > encoded_one, "compressed GeoTIFF should be smaller on disk than decoded");

        for i in 1..=3 {
            std::fs::write(scratch.0.join(format!("output_comp{i}.tif")), &tiff).expect("write output");
        }

        let job = Job {
            tool: "principal_component_analysis".into(),
            name: "Principal Component Analysis".into(),
            files: vec![("in0-dem.tif".into(), staged_bytes)],
            args: Vec::new(),
            outputs: vec![("output.tif".into(), "PCA".into())],
            crs: Crs::from_epsg(32617).unwrap(),
            own: None,
            first: None,
            notes: Vec::new(),
            tables: Vec::new(),
            staging: None,
        };

        let encoded_total = encoded_one * 3;
        let planned_total = (encoded_one + decoded_one) * 3;

        // Over budget (even when above encoded_total alone, because decoded pixels count too):
        // refused with MemoryBudgetExceeded and zero files read.
        let small_limit = encoded_total + 100;
        let mut read_calls = 0usize;
        let err = with_output_budget(small_limit, || {
            read_new_files(&scratch.0, &job, |p| {
                read_calls += 1;
                std::fs::read(p)
            })
        })
        .unwrap_err();
        assert_eq!(read_calls, 0, "no output file should be read when over budget");
        assert_eq!(ErrorCode::from_message(&err), Some(ErrorCode::MemoryBudgetExceeded), "{err}");
        assert!(err.contains(&planned_total.to_string()), "should name total {planned_total}: {err}");
        assert!(err.contains(&small_limit.to_string()), "should name limit {small_limit}: {err}");
        assert!(err.contains("bands") || err.contains("components"), "should suggest fewer bands/components: {err}");
        assert!(err.contains("extent"), "should suggest smaller extent: {err}");

        // Under budget (exactly at planned_total): all 3 outputs are read and returned, and the
        // staged input is excluded.
        let mut ok_reads = 0usize;
        let (mut got, remaining) = with_output_budget(planned_total, || {
            read_new_files(&scratch.0, &job, |p| {
                ok_reads += 1;
                std::fs::read(p)
            })
        })
        .expect("under budget should succeed");
        assert_eq!(ok_reads, 3);
        assert_eq!(remaining, 0);
        got.sort_by(|(a, _), (b, _)| a.cmp(b));
        let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["output_comp1.tif", "output_comp2.tif", "output_comp3.tif"]);
        assert!(got.iter().all(|(_, b)| b == &tiff));

        // An unreadable output is reported as an error rather than silently dropped.
        let read_err = with_output_budget(planned_total, || {
            read_new_files(&scratch.0, &job, |_| Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied")))
        })
        .unwrap_err();
        assert!(read_err.contains("can't read output") && read_err.contains("output_comp"), "{read_err}");

        // ASCII grids with valid headers budget their decoded f32 cells (ncols × nrows × 4) as
        // well as their encoded bytes; files without a readable grid header budget encoded size.
        let asc_parent = Parent::new("budget-asc");
        let asc_scratch = Scratch::new_in(asc_parent.path()).expect("a scratch folder");
        let asc_text = format!("ncols 32\nnrows 32\nxllcorner 0\nyllcorner 0\ncellsize 1\n{}", "0 ".repeat(32 * 32));
        std::fs::write(asc_scratch.0.join("grid.asc"), &asc_text).expect("write asc");
        let asc_encoded = asc_text.len() as u64;
        let asc_decoded = (32 * 32 * std::mem::size_of::<f32>()) as u64;
        assert!(asc_decoded > asc_encoded, "decoded f32 grid should exceed short-value ASCII text");
        let asc_planned = asc_encoded + asc_decoded;
        let mut asc_reads = 0usize;
        let asc_err = with_output_budget(asc_encoded + 100, || {
            read_new_files(&asc_scratch.0, &job, |p| {
                asc_reads += 1;
                std::fs::read(p)
            })
        })
        .unwrap_err();
        assert_eq!(asc_reads, 0, "ASCII grid over decoded budget should not be read");
        assert_eq!(ErrorCode::from_message(&asc_err), Some(ErrorCode::MemoryBudgetExceeded), "{asc_err}");
        let (asc_ok, asc_rem) = with_output_budget(asc_planned, || new_files(&asc_scratch.0, &job)).expect("fits ASCII budget");
        assert_eq!(asc_ok.len(), 1);
        assert_eq!(asc_rem, 0);

        // Non-grid outputs budget their encoded size too, and default production budget stays
        // between its floor and ceiling.
        let plain_parent = Parent::new("budget-plain");
        let plain_scratch = Scratch::new_in(plain_parent.path()).expect("a scratch folder");
        std::fs::write(plain_scratch.0.join("a.csv"), vec![b'1'; 300]).expect("write a");
        std::fs::write(plain_scratch.0.join("b.csv"), vec![b'2'; 300]).expect("write b");
        let mut plain_reads = 0usize;
        let plain_err = with_output_budget(500, || {
            read_new_files(&plain_scratch.0, &job, |p| {
                plain_reads += 1;
                std::fs::read(p)
            })
        })
        .unwrap_err();
        assert_eq!(plain_reads, 0);
        assert_eq!(ErrorCode::from_message(&plain_err), Some(ErrorCode::MemoryBudgetExceeded), "{plain_err}");
        assert!(plain_err.contains("600 bytes") && plain_err.contains("500 bytes"), "{plain_err}");
        let (plain_ok, plain_rem) = with_output_budget(600, || new_files(&plain_scratch.0, &job)).expect("fits encoded budget");
        assert_eq!(plain_ok.len(), 2);
        assert_eq!(plain_rem, 0);

        let default_cap = output_budget();
        assert!((OUTPUT_BUDGET_FLOOR as u64..=OUTPUT_BUDGET_CEILING).contains(&default_cap), "default budget {default_cap} out of range");
        let mib_err = budget_exceeded(4, (256 << 20) + 1, 256 << 20);
        assert!(mib_err.contains("257 MiB") && mib_err.contains("256 MiB"), "{mib_err}");
    }
}
