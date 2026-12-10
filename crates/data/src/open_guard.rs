//! Files a run may not open: RustGIS's own settings, data and plugin folders (#4005).
//!
//! An agent's file operation at Full or Project folder access runs without approval when none of
//! the files it names is in those folders. That is checked when the call is admitted; the files
//! are opened later, by path, following links. The engine installs a [`Guard`] for such a run, and
//! the readers that open by path ([`check`]) check each of those files again just before opening
//! it, refusing one that is then in, or links into, one of the folders, in the admission's words.
//! Other files the run opens (RustGIS's own results and unpacked packages) aren't checked.

use std::cell::RefCell;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// The files a run checks as it opens them, the folders it checks them against, and what its
/// caller may do instead.
#[derive(Clone, Debug)]
pub struct Guard {
    roots: Arc<[PathBuf]>,
    bound: Arc<[PathBuf]>,
    yourself: Arc<str>,
}

impl Guard {
    /// `roots` as the admission resolved them; `bound`, the files the admission checked against
    /// them; `yourself`, the caller's way out ("run it yourself in RustGIS"), ending the refusal.
    pub fn new(roots: Vec<PathBuf>, bound: &[PathBuf], yourself: &str) -> Self {
        let bound = bound.iter().filter_map(|path| std::path::absolute(path).ok()).collect();
        Self { roots: roots.into(), bound, yourself: yourself.into() }
    }
}

thread_local! { static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) }; }

/// The guard of the run on this thread, to carry to a thread it starts ([`with_guard`]).
pub fn current() -> Option<Guard> {
    GUARD.with(|g| g.borrow().clone())
}

/// Runs `f` with `guard` in place of this thread's, and restores the one before on every return
/// and unwind. `None` runs `f` without one: each admitted operation is checked by its own guard.
pub fn with_guard<T>(guard: Option<Guard>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Guard>);
    impl Drop for Restore {
        fn drop(&mut self) {
            GUARD.with(|g| *g.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(GUARD.with(|g| g.replace(guard)));
    f()
}

/// Refuses `path` when this thread's run has a guard, the path is one of the files it binds, and
/// it is in, or links into, one of its folders, or can't be resolved to tell (a dangling link, a
/// folder that can't be read). Without a guard, and for any other file, every path passes.
pub fn check(path: &Path) -> std::io::Result<()> {
    GUARD.with(|g| {
        let g = g.borrow();
        let Some(guard) = g.as_ref() else { return Ok(()) };
        if std::path::absolute(path).is_ok_and(|absolute| !guard.bound.contains(&absolute)) {
            return Ok(());
        }
        match in_root(path, &guard.roots) {
            Some(false) => Ok(()),
            Some(true) => Err(std::io::Error::other(Refused(protected(path, false, &guard.yourself)))),
            None => Err(std::io::Error::other(Refused(unresolved(path, false, &guard.yourself)))),
        }
    })
}

/// The guard a source read in place was opened under, kept for the reads that open its file
/// again later: on threads of their own and after the run, where no guard is in place.
#[derive(Clone, Debug, Default)]
pub struct Kept(Option<Guard>);

impl Kept {
    /// The guard of the run on this thread, as a source is opened.
    pub fn now() -> Self {
        Self(current())
    }

    /// [`check`] under the kept guard, just before the file is opened again.
    pub fn check(&self, path: &Path) -> std::io::Result<()> {
        with_guard(self.0.clone(), || check(path))
    }

    /// Runs `f` under the kept guard, in place of this thread's, when one was kept: a later read
    /// of a layer's file, which starts reads of its own on other threads that carry it there. With
    /// none kept, this thread's stays: a run that names the file is checked by its own.
    pub fn with<T>(&self, f: impl FnOnce() -> T) -> T {
        match &self.0 {
            Some(guard) => with_guard(Some(guard.clone()), f),
            None => f(),
        }
    }
}

/// A file [`check`] refused, in the words the reader's error shows as they are
/// ([`crate::io_text`]), not as a failure of the computer.
#[derive(Debug)]
pub struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Why `path` (with `with`, a file read or written with it) isn't opened: it is in, or links into,
/// RustGIS's own folders. The admission says the same.
pub fn protected(path: &Path, with: bool, yourself: &str) -> String {
    format!(
        "{}{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {yourself}",
        if with { "a file it reads or writes with " } else { "" },
        path.display()
    )
}

/// Why `path` isn't opened: it couldn't be resolved to check it against RustGIS's own folders.
pub fn unresolved(path: &Path, with: bool, yourself: &str) -> String {
    format!(
        "RustGIS couldn't resolve {}{} to check it against its own settings, data and plugin folders; use another file, or {yourself}",
        if with { "a file it reads or writes with " } else { "" },
        path.display()
    )
}

/// Whether `path` is in a protected root. A path can enter a protected folder and leave again
/// through a link: its spelling is checked as well as the resolved location and its existing
/// ancestors. `None` when it can't be resolved to tell (a dangling link, an unreadable path):
/// such a path still needs a review, but isn't known to be in a root.
pub fn in_root(path: &Path, roots: &[PathBuf]) -> Option<bool> {
    let absolute = std::path::absolute(path).ok()?;
    let under_root = |place: &Path| roots.iter().any(|root| place.starts_with(root));
    if under_root(&absolute)
        || absolute.ancestors().skip(1).filter_map(|parent| parent.canonicalize().ok()).any(|parent| under_root(&parent))
    {
        return Some(true);
    }
    resolved(&absolute).map(|place| under_root(&place))
}

/// Resolves existing ancestors and links. A dangling link, an unreadable path, or a missing
/// component followed by `..` needs a review.
pub fn resolved(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut path = absolute.as_path();
    let mut absent = Vec::new();
    loop {
        match path.canonicalize() {
            Ok(mut known) => {
                known.extend(absent.into_iter().rev());
                return Some(known);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if std::fs::symlink_metadata(path).is_ok() {
                    return None;
                }
                let Component::Normal(name) = path.components().next_back()? else { return None };
                absent.push(name);
                path = path.parent()?;
            }
            Err(_) => return None,
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    const YOURSELF: &str = "run it yourself in RustGIS";

    /// A protected folder and an ordinary one beside it, both resolved.
    fn folders(name: &str) -> std::io::Result<(tempfile::TempDir, PathBuf, PathBuf)> {
        let dir = tempfile::tempdir()?;
        let (protected, ordinary) = (dir.path().join(format!("{name}-app")), dir.path().join(format!("{name}-data")));
        std::fs::create_dir_all(&protected)?;
        std::fs::create_dir_all(&ordinary)?;
        let (protected, ordinary) = (protected.canonicalize()?, ordinary.canonicalize()?);
        Ok((dir, protected, ordinary))
    }

    /// Without a guard every path passes; with one, a file it binds in a protected folder is
    /// refused with the admission's words, one outside it or not bound passes, and the guard is
    /// gone again afterwards.
    #[test]
    fn a_guard_refuses_only_its_folders_and_only_while_it_is_in_place() {
        let (_dir, protected, ordinary) = folders("place").unwrap();
        let (inside, outside) = (protected.join("settings.json"), ordinary.join("roads.geojson"));
        std::fs::write(&inside, "{}").unwrap();
        assert!(check(&inside).is_ok());
        let own = protected.join("results.json");
        let guard = Guard::new(vec![protected.clone()], &[inside.clone(), outside.clone(), ordinary.join("absent.geojson")], YOURSELF);
        with_guard(Some(guard.clone()), || {
            let error = check(&inside).unwrap_err();
            assert_eq!(error.to_string(), protected_text(&inside));
            // A reader's error says it in these words, not as a failure of the computer.
            assert_eq!(crate::DataError::from(error).to_string(), protected_text(&inside));
            assert!(check(&outside).is_ok());
            // A file the run wasn't admitted for (RustGIS's own results) isn't checked.
            assert!(check(&own).is_ok());
            // The readers that open by path refuse it before opening it, and record no input.
            let capture = crate::provenance::Capture::start();
            assert_eq!(crate::provenance::read(&inside).unwrap_err().to_string(), protected_text(&inside));
            assert_eq!(crate::provenance::read_to_string(&inside).unwrap_err().to_string(), protected_text(&inside));
            assert_eq!(crate::provenance::open(&inside).unwrap_err().to_string(), protected_text(&inside));
            assert!(capture.inputs().is_empty());
            drop(capture);
            // A missing file in an ordinary folder passes: opening it says it isn't there.
            assert!(check(&ordinary.join("absent.geojson")).is_ok());
            // An inner run without a guard of its own opens freely, and the outer one is back after.
            with_guard(None, || assert!(check(&inside).is_ok()));
            assert!(check(&inside).is_err());
        });
        assert!(check(&inside).is_ok());
        assert!(current().is_none());
        // A panic in the guarded run leaves no guard behind.
        let caught = std::panic::catch_unwind(|| with_guard(Some(guard), || panic!("reader bug")));
        assert!(caught.is_err());
        assert!(current().is_none() && check(&inside).is_ok());
    }

    fn protected_text(path: &Path) -> String {
        format!(
            "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {YOURSELF}",
            path.display()
        )
    }

    /// A folder swapped for a link into a protected folder after the admission is refused by its
    /// ordinary spelling, and so is a dangling link, which can't be resolved to tell.
    #[cfg(unix)]
    #[test]
    fn a_guard_follows_links_into_its_folders() {
        let (_dir, protected, ordinary) = folders("link").unwrap();
        std::fs::write(protected.join("roads.geojson"), "{}").unwrap();
        let swapped = ordinary.join("swapped");
        std::os::unix::fs::symlink(&protected, &swapped).unwrap();
        let dangling = ordinary.join("dangling.geojson");
        std::os::unix::fs::symlink(ordinary.join("nowhere.geojson"), &dangling).unwrap();
        let through = swapped.join("roads.geojson");
        with_guard(Some(Guard::new(vec![protected.clone()], &[through.clone(), dangling.clone()], YOURSELF)), || {
            assert_eq!(check(&through).unwrap_err().to_string(), protected_text(&through));
            assert_eq!(
                check(&dangling).unwrap_err().to_string(),
                format!(
                    "RustGIS couldn't resolve {} to check it against its own settings, data and plugin folders; use another file, or {YOURSELF}",
                    dangling.display()
                )
            );
        });
    }

    /// Swaps `folder` for a link to `to`, as another process may: a symbolic link on Unix, a
    /// junction (which any user can make) on Windows.
    fn swap(folder: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(folder, folder.with_extension("was"))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, folder)?;
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(folder).arg(to).output()?;
            if !made.status.success() {
                return Err(std::io::Error::other(String::from_utf8_lossy(&made.stderr).into_owned()));
            }
        }
        Ok(())
    }

    /// A destination its admission let through, its folder swapped for a link into a protected
    /// folder after, is refused by each writer that writes by path before it writes anything: the
    /// atomic writes, the staged ones, a cloud-optimised GeoTIFF, and a layer's file in each
    /// format whose writer writes beside it (a Shapefile's parts, a GeoPackage's database).
    #[test]
    fn a_destination_swapped_after_admission_is_refused_by_each_writer() {
        use std::io::Write;
        let (_dir, protected, ordinary) = folders("write").unwrap();
        let folder = ordinary.join("out");
        std::fs::create_dir_all(&folder).unwrap();
        swap(&folder, &protected).unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        let raster = crate::raster::Raster::new(
            "dem",
            4,
            4,
            vec![vec![1.0; 16]],
            crate::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 },
            crate::raster::Crs::LonLat,
            None,
            crate::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        type Writer = fn(&Path, &crate::Dataset, &crate::raster::Raster) -> String;
        let writers: [(&str, Writer); 8] = [
            ("atomic.txt", |p, _, _| crate::io::write_atomic(p, b"x").unwrap_err().to_string()),
            ("staged.txt", |p, _, _| crate::io::stage_atomic(p, b"x").err().unwrap().to_string()),
            ("streamed.txt", |p, _, _| crate::io::stage_streamed(p, |w| w.write_all(b"x")).err().unwrap().to_string()),
            ("new.txt", |p, _, _| crate::io::stage_streamed_new(p, None, |w| w.write_all(b"x")).err().unwrap().to_string()),
            ("cog.tif", |p, _, r| crate::raster::cogwrite::write_file(r, 0, p).unwrap_err().to_string()),
            ("roads.geojson", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
            ("roads.shp", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
            ("roads.gpkg", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
        ];
        for (name, write) in writers {
            let path = folder.join(name);
            let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF);
            let error = with_guard(Some(guard), || write(&path, &roads, &raster));
            assert!(error.contains(&protected_text(&path)), "{name}: {error}");
            let left: Vec<_> = std::fs::read_dir(&protected).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left.is_empty(), "{name} wrote {left:?}");
        }
        // A layer streamed a chunk at a time, by its own writer (`export::write_source_in`): a
        // Shapefile read in place is one.
        let source_file = ordinary.join("source.shp");
        crate::io::write_path(&roads, &source_file).unwrap();
        let source = crate::source::shp::ShpSource::open_path(&source_file, "roads").unwrap();
        assert!(crate::source::FeatureSource::streams_chunks(&source));
        for name in ["streamed.geojson", "streamed.shp", "streamed.gpkg"] {
            let path = folder.join(name);
            let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF);
            let written = with_guard(Some(guard), || crate::export::write_source_in(&source, &roads, &path, crate::raster::Crs::LonLat));
            let error = written.err().map(|e| e.to_string()).unwrap_or_default();
            assert!(error.contains(&protected_text(&path)), "{name}: {error}");
            let left: Vec<_> = std::fs::read_dir(&protected).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left.is_empty(), "{name} wrote {left:?}");
        }
    }

    /// A source read in place keeps the guard it was opened under for the reads that open its
    /// file again later, on threads of their own and after the run, where none is in place: its
    /// folder swapped for a link into a protected folder after the opening is refused then.
    #[test]
    fn a_source_read_in_place_checks_its_guard_again_at_each_later_read() {
        use crate::source::FeatureSource;
        let (_dir, protected, ordinary) = folders("in-place").unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        // Windows can't rename a folder while SQLite holds a file in it open: a GeoPackage's
        // folder can't be swapped there.
        let formats: &[&str] = if cfg!(unix) { &["geojson", "fgb", "shp", "gpkg"] } else { &["geojson", "fgb", "shp"] };
        for &ext in formats {
            let (folder, kept) = (ordinary.join(ext), protected.join(ext));
            let file = folder.join(format!("roads.{ext}"));
            for dir in [&folder, &kept] {
                std::fs::create_dir_all(dir).unwrap();
                crate::io::write_path(&roads, &dir.join(format!("roads.{ext}"))).unwrap();
            }
            let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&file), YOURSELF);
            let source = with_guard(Some(guard), || -> Box<dyn FeatureSource> {
                match ext {
                    "geojson" => Box::new(crate::source::geojson::GeoJsonSource::open_path(&file, "roads").unwrap()),
                    "fgb" => Box::new(crate::source::fgb::FgbSource::open_path(&file, "roads").unwrap()),
                    "shp" => Box::new(crate::source::shp::ShpSource::open_path(&file, "roads").unwrap()),
                    _ => Box::new(crate::source::gpkg::GpkgSource::open(&file, Some("roads")).unwrap()),
                }
            });
            swap(&folder, &kept).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let visited = source.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap_err().to_string();
            assert!(visited.contains(&protected_text(&file)), "{ext}: {visited}");
            if ext != "gpkg" {
                let read = source.read(&crate::source::Request::all()).unwrap_err().to_string();
                assert!(read.contains(&protected_text(&file)), "{ext}: {read}");
            }
        }
    }

    /// The header reads that open a GeoTIFF by path for a command reading it a block at a time
    /// (its sample width and tile size) check the guard first, and read nothing from a file it
    /// refuses.
    #[test]
    fn a_tiffs_header_read_by_path_checks_its_guard() {
        use crate::raster::{ColorHint, Crs, GeoTransform, Raster};
        let (_dir, protected, _ordinary) = folders("tiff-header").unwrap();
        let tiff = protected.join("checks.tif");
        let gt = GeoTransform { origin_x: 0.0, origin_y: 16.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("checks", 16, 16, vec![vec![1.0; 256]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        crate::raster::cogwrite::write_file(&r, 0, &tiff).unwrap();
        assert!(crate::raster::stored_sample_bits(&tiff).is_some() && crate::raster::chunk_size(&tiff).is_some());
        with_guard(Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&tiff), YOURSELF)), || {
            assert_eq!(crate::raster::stored_sample_bits(&tiff), None);
            assert_eq!(crate::raster::chunk_size(&tiff), None);
        });
    }

    /// The same through a Windows junction, which any user can make.
    #[cfg(windows)]
    #[test]
    fn a_guard_follows_junctions_into_its_folders() {
        let (_dir, protected, ordinary) = folders("junction").unwrap();
        std::fs::write(protected.join("roads.geojson"), "{}").unwrap();
        let swapped = ordinary.join("swapped");
        let made = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(&swapped).arg(&protected).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let through = swapped.join("roads.geojson");
        with_guard(Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&through), YOURSELF)), || {
            assert_eq!(check(&through).unwrap_err().to_string(), protected_text(&through));
        });
    }
}
