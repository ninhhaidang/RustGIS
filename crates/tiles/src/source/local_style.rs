//! Bounded asynchronous reads of local styles. Parsed styles survive pending TileJSON fetches.

use super::*;
use web_time::Duration;

type Answer = Arc<Mutex<Option<Result<Arc<Style>, String>>>>;
struct Read {
    started: Instant,
    used: Instant,
    answer: Answer,
}
type Reads = HashMap<String, Read>;
const MAX_READS: usize = 4;
const MAX_STYLES: usize = super::MAX_RESOLVED;
pub(super) const REFRESH: Duration = Duration::from_secs(60);

/// Worker reservations outlive cache refreshes, including reads stuck in the operating system.
fn active() -> &'static Mutex<[Option<Instant>; MAX_READS]> {
    static ACTIVE: Mutex<[Option<Instant>; MAX_READS]> = Mutex::new([None; MAX_READS]);
    &ACTIVE
}

/// Releases the reserved slot even if a cancellation callback panics or spawning fails.
struct Slot(usize);
impl Slot {
    /// Reserve a worker and record its start independently of the document it may produce.
    fn reserve() -> Option<Self> {
        let mut workers = active().lock().unwrap_or_else(|e| e.into_inner());
        let (index, started) = workers.iter_mut().enumerate().find(|(_, started)| started.is_none())?;
        *started = Some(Instant::now());
        Some(Self(index))
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        if let Some(started) = active().lock().unwrap_or_else(|e| e.into_inner()).get_mut(self.0) {
            *started = None;
        }
    }
}

fn reads() -> &'static Mutex<Reads> {
    static READS: OnceLock<Mutex<Reads>> = OnceLock::new();
    READS.get_or_init(Mutex::default)
}

/// Refresh drops retained documents. Detached completions only update their own answer cell.
pub(super) fn forget() {
    reads().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// Removes only this read, preserving a replacement created by a cache refresh.
fn remove(path: &str, answer: &Answer) {
    let mut all = reads().lock().unwrap_or_else(|e| e.into_inner());
    if all.get(path).is_some_and(|read| Arc::ptr_eq(&read.answer, answer)) {
        all.remove(path);
    }
}

/// Reads and parses on a counted worker; at most four files can occupy storage threads.
/// Refreshes once a minute or on the map's explicit cache refresh, without filesystem I/O here.
pub(super) fn get(path: &str) -> Result<Option<Arc<Style>>, String> {
    let mut all = reads().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(read) = all.get_mut(path) {
        read.used = Instant::now();
        let result = read.answer.lock().unwrap_or_else(|e| e.into_inner());
        if result.is_none() {
            return if read.started.elapsed() > Duration::from_secs(30) {
                Err(format!("{path}: the style file read has not answered within 30 seconds"))
            } else {
                Ok(None)
            };
        }
        if read.started.elapsed() < REFRESH {
            return result.clone().transpose();
        }
    }
    // Prefer keeping the styles being drawn; never evict a read still under way.
    if all.len() >= MAX_STYLES && !all.contains_key(path) {
        let oldest = all
            .iter()
            .filter(|(_, read)| read.answer.lock().unwrap_or_else(|e| e.into_inner()).is_some())
            .min_by_key(|(_, read)| read.used)
            .map(|(path, _)| path.clone());
        if let Some(oldest) = oldest {
            all.remove(&oldest);
        } else {
            return Ok(None);
        }
    }
    let Some(slot) = Slot::reserve() else {
        let stalled =
            active().lock().unwrap_or_else(|e| e.into_inner()).iter().flatten().any(|started| started.elapsed() > Duration::from_secs(30));
        return if stalled {
            Err("style file reads are occupied by stalled storage; retry after storage responds".into())
        } else {
            Ok(None)
        };
    };
    let answer: Answer = Arc::new(Mutex::new(None));
    all.insert(path.to_string(), Read { started: Instant::now(), used: Instant::now(), answer: answer.clone() });
    let name = path.to_string();
    let still = cache::current_still();
    // The file is read under the open guard of the run that asked (#4005).
    let guard = rustgis_data::open_guard::current();
    let counted = cache::Counted::start();
    drop(all);
    let worker_answer = answer.clone();
    let worker_name = name.clone();
    let worker_still = still.clone();
    let spawned = std::thread::Builder::new().name("rustgis-style-file".into()).spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rustgis_data::open_guard::with_guard(guard, || {
                cache::with_optional_still(worker_still, || {
                    cache::check_still(&cache::current_still())?;
                    let doc = super::read_local_style(&name)?;
                    cache::check_still(&cache::current_still())?;
                    let style = Style::parse(&doc)?;
                    cache::check_still(&cache::current_still())?;
                    Ok(Arc::new(style))
                })
            })
        }))
        .unwrap_or_else(|_| Err("the style file reader could not finish".into()));
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cache::check_still(&still).is_ok())).unwrap_or(false) {
            *worker_answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
        } else {
            remove(&worker_name, &worker_answer);
        }
        drop(slot);
        drop(counted);
    });
    if let Err(error) = spawned {
        let error = format!("could not start a style file read: {error}");
        remove(path, &answer);
        return Err(error);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reloading drops documents, but cannot make occupied storage workers young or free again.
    #[test]
    fn stalled_workers_still_report_an_error_after_refresh() {
        let _turn = cache::turn();
        super::forget();
        let slots: Vec<_> = (0..MAX_READS).map(|_| Slot::reserve().unwrap()).collect();
        let started = Instant::now() - Duration::from_secs(31);
        active().lock().unwrap().fill(Some(started));
        for i in 0..MAX_READS {
            reads()
                .lock()
                .unwrap()
                .insert(format!("stalled-{i}.json"), Read { started, used: started, answer: Arc::new(Mutex::new(None)) });
        }
        assert!(get("another.json").unwrap_err().contains("stalled storage"));
        super::forget();
        assert!(get("another.json").unwrap_err().contains("stalled storage"));
        assert!(Slot::reserve().is_none(), "refresh does not allow a fifth worker");
        drop(slots);
        assert!(Slot::reserve().is_some(), "a finished worker releases its reservation");
    }

    #[test]
    fn older_finished_styles_do_not_exhaust_the_session_cache() {
        let _turn = cache::turn();
        super::forget();
        let dir = std::env::temp_dir().join(format!("rustgis-style-eviction-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..=MAX_STYLES {
            let path = dir.join(format!("{i}.json"));
            std::fs::write(&path, r#"{"version":8,"sources":{},"layers":[]}"#).unwrap();
            let name = path.display().to_string();
            assert!(get(&name).unwrap().is_none());
            cache::wait(std::time::Duration::from_secs(2));
            assert!(get(&name).unwrap().is_some(), "style {i} loads after earlier projects");
        }
        assert_eq!(reads().lock().unwrap().len(), MAX_STYLES);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// More files than worker slots retain their parsed documents while sources are pending.
    #[test]
    fn five_styles_reuse_their_documents_and_cancelled_reads_do_not_poison_other_callers() {
        let _turn = cache::turn();
        super::forget();
        let dir = std::env::temp_dir().join(format!("rustgis-five-styles-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut names = Vec::new();
        for i in 0..5 {
            let path = dir.join(format!("{i}.json"));
            std::fs::write(&path, r#"{"version":8,"sources":{},"layers":[]}"#).unwrap();
            let name = path.display().to_string();
            assert!(get(&name).unwrap().is_none());
            cache::wait(std::time::Duration::from_secs(2));
            assert!(get(&name).unwrap().is_some());
            std::fs::remove_file(&path).unwrap();
            names.push(name);
        }
        for name in names {
            assert!(get(&name).unwrap().is_some());
        }
        super::forget();
        let path = dir.join("retry.json");
        std::fs::write(&path, r#"{"version":8,"sources":{},"layers":[]}"#).unwrap();
        let name = path.display().to_string();
        cache::with_still(Arc::new(|| false), || assert!(get(&name).unwrap().is_none()));
        cache::wait(std::time::Duration::from_secs(2));
        assert!(get(&name).unwrap().is_none(), "a live caller retries the cancelled read");
        cache::wait(std::time::Duration::from_secs(2));
        assert!(get(&name).unwrap().is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parsed_style_is_retained_until_refresh_and_refresh_reads_again() {
        let _turn = cache::turn();
        super::forget();
        let dir = std::env::temp_dir().join(format!("rustgis-local-style-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("style.json");
        std::fs::write(&path, r#"{"version":8,"sources":{},"layers":[]}"#).unwrap();
        let name = path.to_str().unwrap();
        assert!(get(name).unwrap().is_none());
        cache::wait(std::time::Duration::from_secs(2));
        let first = get(name).unwrap().expect("counted read completed");
        std::fs::remove_file(&path).unwrap();
        assert_eq!(get(name).unwrap().unwrap(), first, "pending source polls reuse the parsed style");
        super::forget();
        assert!(get(name).unwrap().is_none());
        cache::wait(std::time::Duration::from_secs(2));
        assert!(get(name).unwrap_err().contains("style.json"));
        std::fs::remove_dir(&dir).unwrap();
    }
}
