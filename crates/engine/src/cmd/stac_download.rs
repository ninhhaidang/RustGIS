//! `stac.download`: one asset of each of several STAC items, saved to a folder (#4543). It runs as
//! an export: off the window, with progress by file and Cancel between files and between the chunks
//! of one. Each file is written to disk as it arrives, so none is held in memory and one may be as
//! large as `MAX_FILE`. With `list` it also writes a STAC ItemCollection of what it saved beside the
//! files: a `.json` one, which `stac.addMosaic` reads as one raster layer, or a `.vpc` (a virtual
//! point cloud, each tile's file its `data` asset), which `layer.addData` reads as one LiDAR layer.

use serde_json::Value;

use super::exports::Work;
use crate::{CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("stac.download", "Download STAC Assets", "Home › Add › Web Data › STAC Search", |s, p| super::exports::write_here(s, p, "stac.download"))
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network).with(crate::policy::Effect::Files))
            .export("Download STAC Assets", download_work)
            .opens(open_login)
            .view()
            .params(
                r#"{"items": [STAC items as stac.search returns them, or {"url": an item's address, "id"?, "collection"?: the item fails when the one read there has another}, each with its own "asset"?: key], "asset"?: key for those without one (default: each item's, as stac.addAsset picks it), "folder": where the files are saved (made when missing; a file already downloaded there from the same address is kept and not fetched again), "list"?: a .json or .vpc file name in the folder (a STAC ItemCollection of the items saved, naming their files: a .json one for stac.addMosaic, a .vpc one, a virtual point cloud of LAS, LAZ or COPC files, for layer.addData; replaces an earlier list of that name, and is refused if the name holds anything else), "connection"?: "as service.add: the saved web-service connection whose login the items and files at its own address are read with (others are read without it; none is sent when it is left out)", "anonymous"?: bool (read without any saved login or implicit credentials)}"#,
            ),
    ]
}

#[cfg(target_arch = "wasm32")]
fn download_work(_: &Session, _: &Value) -> Result<Work, String> {
    Err("the web app can't save to a folder; download STAC assets in the desktop app".into())
}

/// The web app saves nothing: its work says so.
#[cfg(target_arch = "wasm32")]
fn open_login(_: &mut Session, _: &Value) -> Result<(), String> {
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use desktop::{download_work, open_login};

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use rustgis_data::loss::{LossCode, Note, Notes};
    use serde_json::json;
    use sha2::{Digest, Sha256};

    use super::super::exports::Wrote;
    use super::super::server_wait;
    use super::super::stac::public_web;
    use super::*;
    use crate::cmd::{b, ps};
    use crate::render::rustgis_tiles::address::Reach;
    #[cfg(test)]
    use crate::render::rustgis_tiles::failure::Failure;
    use crate::render::rustgis_tiles::{cache, logins, s3, stac};
    use crate::service_logins::Carried;

    /// The most bytes one file may have. It goes to disk as it arrives, so the limit is not memory's.
    const MAX_FILE: u64 = 16 << 30;
    const _: () = assert!(MAX_FILE > cache::MAX_DOWNLOAD as u64);
    /// The most items one download takes.
    const MAX_ITEMS: usize = 500;
    /// How long one file may take.
    const FILE_WAIT: Duration = Duration::from_secs(1800);
    /// The failed files a notice names, the rest counted.
    const NAMED: usize = 3;
    /// The most bytes of a file name before its digest and extension: file systems limit bytes.
    const MAX_NAME: usize = 150;

    /// The saved connection `connection` names, by its id: none when it is left out, null or blank.
    fn connection_key(p: &Value) -> Result<Option<&str>, String> {
        match p.get("connection") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(id)) if id.trim().is_empty() => Ok(None),
            Some(Value::String(id)) => Ok(Some(id.as_str())),
            Some(_) => Err(crate::service_logins::CONNECTION_TEXT.into()),
        }
    }

    const NOT_BOTH: &str =
        "connection and an anonymous read can't both be given: an anonymous read (`anonymous`, or a plugin's) sends no login";

    /// Validated `stac.download` parameters shared by `open_login` and `download_work` so an
    /// invalid start is refused before any remembered login is opened.
    struct Parsed<'a> {
        items: &'a [Value],
        folder: PathBuf,
        asset: Option<String>,
        list: Option<String>,
        anonymous: bool,
        connection: Option<&'a str>,
    }

    fn parse_params<'a>(s: &Session, p: &'a Value) -> Result<Parsed<'a>, String> {
        if s.downloads_files() {
            return Err("the web app can't save to a folder; download STAC assets in the desktop app".into());
        }
        let items =
            p.get("items").and_then(Value::as_array).filter(|a| !a.is_empty()).ok_or("give items (STAC items, or their addresses)")?;
        if items.len() > MAX_ITEMS {
            return Err(format!("{} items are more than one download takes ({MAX_ITEMS}): narrow the choice", items.len()));
        }
        let folder = ps(p, "folder").map(str::trim).filter(|f| !f.is_empty()).ok_or("give folder (where the files are saved)")?;
        let folder = PathBuf::from(folder);
        let asset = parse_asset_key(p)?.map(str::to_string);
        // Not text is refused, rather than read as no list asked for.
        let list = match p.get("list").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => match v.as_str().map(str::trim) {
                Some("") => None,
                name => Some(list_name(name.unwrap_or_default())?),
            },
        };
        let anonymous = s.web_logins.is_anonymous() || b(p, "anonymous") == Some(true);
        let connection = connection_key(p)?;
        if connection.is_some() && p.get("anonymous").is_some_and(|v| !v.is_null() && crate::cmd::bool_value(v).is_none()) {
            return Err("anonymous must be true or false when a connection's login is to be sent".into());
        }
        if connection.is_some() && anonymous {
            return Err(NOT_BOTH.into());
        }
        Ok(Parsed { items, folder, asset, list, anonymous, connection })
    }

    /// Opens the login of `connection` where the export starts, as a request to it would (a saved
    /// login is read): the work has no session to do it with. Validates every parameter first so a
    /// refused start never opens a login, and nothing is fetched if opening fails.
    pub(crate) fn open_login(s: &mut Session, p: &Value) -> Result<(), String> {
        let parsed = parse_params(s, p)?;
        let Some(id) = parsed.connection else { return Ok(()) };
        let c = s.connections.connections.iter().find(|c| c.id == id && crate::service_logins::is_service(c)).cloned();
        let c = c.ok_or(crate::service_logins::NO_SUCH_CONNECTION)?;
        if !c.auth.is_empty() {
            crate::service_logins::request(s, Some(&c.id), &c.address)?;
        }
        Ok(())
    }

    pub(crate) fn download_work(s: &Session, p: &Value) -> Result<Work, String> {
        let Parsed { items, folder, asset, list, anonymous, connection } = parse_params(s, p)?;
        let login = match connection {
            None => None,
            Some(id) => crate::service_logins::carried(s, id)?,
        };
        let items = items.to_vec();
        Ok(Box::new(move || download(&items, asset.as_deref(), &folder, anonymous, login.as_ref(), list.as_deref())))
    }

    /// The file name a list is saved as: a plain `.json` or `.vpc` name, which can't climb out of
    /// the folder.
    fn list_name(name: &str) -> Result<String, String> {
        let plain = !name.contains(['/', '\\', ':']) && name != "." && name != ".." && name.len() <= MAX_NAME;
        let lower = name.to_ascii_lowercase();
        let named = [".json", ".vpc"].iter().any(|end| lower.ends_with(end) && name.len() > end.len());
        if plain && named {
            Ok(name.to_string())
        } else {
            Err("list is a file name ending in .json or .vpc, such as mosaic.json or points.vpc: it is saved in the folder".into())
        }
    }

    /// On cancellation or failure, cleanup is best effort. Keep claimed downloads and
    /// leave the file in place if ownership or exclusive access cannot be established.
    #[derive(Default)]
    struct Made {
        files: Vec<PathBuf>,
        /// Deepest first.
        folders: Vec<PathBuf>,
    }

    impl Drop for Made {
        fn drop(&mut self) {
            for file in &self.files {
                claims::finish(file, true);
            }
            // Only an empty folder is removed.
            for folder in &self.folders {
                let _ = std::fs::remove_dir(folder);
            }
        }
    }

    /// The files runs have reused that another run made (#4795): a run taken back (cancelled or
    /// failed) doesn't remove one, as the run that reused it may have listed it. A run that
    /// finishes keeps its claims for as long as the app runs; one taken back gives them up. A file
    /// reused is never removed by a cleanup, though every run that used it is taken back.
    mod claims {
        use std::collections::HashMap;
        use std::fs;
        use std::io::ErrorKind;
        use std::path::{Path, PathBuf};
        use std::sync::{Mutex, MutexGuard};

        /// Who holds a file.
        #[derive(Default)]
        pub(super) struct Hold {
            /// Which making of this entry it is: a claim made on an earlier one (the file was deleted
            /// and made again meanwhile) is not this entry's.
            id: u64,
            /// Runs still going that reuse it.
            live: usize,
            /// A finished run's list may name it: it stays.
            kept: bool,
            /// Even a maker on a volume without locks owns the local name until it finishes.
            maker: Option<Maker>,
        }

        enum Maker {
            Reserved(Pending),
            Unlocked,
        }

        type Lock = fn(&fs::File) -> Result<(), fs::TryLockError>;

        static CLAIMED: Mutex<Option<HashMap<PathBuf, Hold>>> = Mutex::new(None);

        /// The claims, held while a run takes back what it made, so none is made meanwhile.
        fn held() -> MutexGuard<'static, Option<HashMap<PathBuf, Hold>>> {
            // A poisoned lock still holds the claims: taking it keeps files, where giving up would remove them.
            CLAIMED.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        /// The key a file is held under: its place as the file system has it, so one reached by
        /// a relative and an absolute path, or through a link, is one file. A file that isn't there
        /// is its folder's and its name.
        fn key(path: &Path) -> PathBuf {
            std::fs::canonicalize(path)
                .ok()
                .or_else(|| Some(std::fs::canonicalize(path.parent()?).ok()?.join(path.file_name()?)))
                .unwrap_or_else(|| path.to_path_buf())
        }

        /// A temporary claim beside a newly published asset (#4694). Each publisher makes its
        /// own before linking the file, so a competing or interrupted one doesn't reserve the
        /// asset name. Only the publisher that wins the link can take the asset back.
        struct Pending {
            dir: PathBuf,
            /// Unique to this publication, including when recovering a previous slot.
            ticket: [u8; 24],
            /// Held only until publication, then reacquired briefly to finish.
            lease: Option<fs::File>,
            /// A list may name this path via a different marker.
            protected: bool,
        }

        impl Pending {
            const OWNER: &[u8] = b"RustGIS stac.download v1\n";

            /// Bound the directory work during both recovery and retirement.
            const MAX_ENTRIES: usize = 1024;

            /// Bound the lookups per asset, independent of the number of files in the folder.
            fn paths(asset: &Path) -> impl Iterator<Item = PathBuf> + '_ {
                (0..8).map(|slot| {
                    let mut name = std::ffi::OsString::from(".");
                    name.push(asset.file_name().unwrap_or_default());
                    name.push(format!(".rustgis-download-{slot}"));
                    asset.with_file_name(name)
                })
            }

            /// The lease serializes publication, recovery and retirement. Once linked, the
            /// ticket identifies the maker without an open handle per downloaded asset.
            fn reserve(asset: &Path, lock: Lock) -> std::io::Result<Option<Self>> {
                use std::io::Write;
                let mut ticket = [0; 24];
                ticket[..8].copy_from_slice(b"RGISv2: ");
                getrandom::fill(&mut ticket[8..]).map_err(|e| std::io::Error::other(e.to_string()))?;
                for path in Self::paths(asset) {
                    match fs::create_dir(&path) {
                        Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                        result => result?,
                    }
                    let lease = path.join("publishing");
                    let mut file = fs::File::create_new(&lease).inspect_err(|_| {
                        let _ = fs::remove_dir(&path);
                    })?;
                    let owner = path.join("owner");
                    if let Err(error) = lock(&file) {
                        drop(file);
                        fs::remove_file(lease)?;
                        fs::remove_dir(path)?;
                        // A volume without locks can still publish. Without proof of exclusive
                        // access we must leave the completed file in place on cancellation.
                        return match error {
                            fs::TryLockError::Error(_) => Ok(None),
                            fs::TryLockError::WouldBlock => Err(ErrorKind::WouldBlock.into()),
                        };
                    }
                    let init = (|| {
                        file.write_all(&ticket)?;
                        let mut f = fs::File::create_new(&owner)?;
                        f.write_all(Self::OWNER).inspect_err(|_| {
                            let _ = fs::remove_file(&owner);
                        })
                    })();
                    if let Err(e) = init {
                        drop(file);
                        let _ = fs::remove_file(lease);
                        let _ = fs::remove_dir(path);
                        return Err(e);
                    }
                    return Ok(Some(Self { dir: path, ticket, lease: Some(file), protected: false }));
                }
                // A missing asset frees its slot for recovery. Changing the ticket
                // prevents even a live former maker from taking back its replacement.
                // Keep any reuse claims in force for cancellation.
                for path in Self::paths(asset) {
                    if path.symlink_metadata().is_ok_and(|m| m.is_dir())
                        && let Some((mut file, _)) = Self::publication_lock(&path)
                        && Self::owner(&path, false).is_ok_and(|owner| owner.is_some())
                        && matches!(asset.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
                        && Self::recoverable(&path).unwrap_or(false)
                    {
                        use std::io::Seek;
                        file.rewind()?;
                        file.write_all(&ticket)?;
                        return Ok(Some(Self { dir: path, ticket, lease: Some(file), protected: false }));
                    }
                }
                if asset.symlink_metadata().is_ok() {
                    return Err(ErrorKind::AlreadyExists.into());
                }
                Err(std::io::Error::other("no free download marker for this asset"))
            }

            /// Check the handle after taking the lock. The slot may have been retired and
            /// recreated after open. Old, empty reservations have no ticket.
            fn publication_lock(dir: &Path) -> Option<(fs::File, [u8; 24])> {
                use std::io::Read;
                let lease = dir.join("publishing");
                if !lease.symlink_metadata().ok()?.is_file() {
                    return None;
                }
                let mut file = pin(&lease, true).ok()?;
                file.try_lock().ok()?;
                if !still_here(&file, &lease) {
                    return None;
                }
                let mut ticket = [0; 24];
                match file.metadata().ok()?.len() {
                    0 => {}
                    24 => {
                        file.read_exact(&mut ticket).ok()?;
                        if !ticket.starts_with(b"RGISv2: ") {
                            return None;
                        }
                    }
                    _ => return None,
                }
                Some((file, ticket))
            }

            /// With the publication lock held, accept only our two files and empty claims.
            /// Unfamiliar contents or an unreadable entry rule out recovery.
            fn recoverable(dir: &Path) -> std::io::Result<bool> {
                for (i, entry) in fs::read_dir(dir)?.enumerate() {
                    if i >= Self::MAX_ENTRIES {
                        return Ok(false);
                    }
                    let entry = entry?;
                    match entry.file_name().to_str() {
                        Some("owner" | "publishing") => continue,
                        Some(name)
                            if Reuses::is_claim(name) && entry.file_type()?.is_dir() && fs::read_dir(entry.path())?.next().is_none() => {}
                        _ => return Ok(false),
                    }
                }
                Ok(true)
            }

            fn unused(dir: &Path) -> bool {
                fs::read_dir(dir).is_ok_and(|mut entries| {
                    entries.all(|entry| entry.is_ok_and(|e| matches!(e.file_name().to_str(), Some("owner" | "publishing"))))
                })
            }

            fn publish(staged: &Path, asset: &Path, lock: Lock) -> std::io::Result<Maker> {
                let pending = Self::reserve(asset, lock)?;
                // A previous maker in another slot may still cancel after its asset was
                // deleted. Protect the replacement before linking it. On a lost race these
                // temporary claims go away and the winner is claimed as an ordinary reuse.
                let mut older = Self::protect(asset, pending.as_ref())?;
                if let Err(e) = fs::hard_link(staged, asset) {
                    // Keep the rename fallback on file systems without links, only for an absent entry.
                    if e.kind() == ErrorKind::AlreadyExists
                        || !matches!(asset.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
                    {
                        return Err(e);
                    }
                    fs::rename(staged, asset)?;
                }
                older.claims.clear();
                let Some(mut pending) = pending else { return Ok(Maker::Unlocked) };
                pending.protected = older.protected;
                drop(pending.lease.take());
                Ok(Maker::Reserved(pending))
            }

            fn owner(dir: &Path, exclusive: bool) -> std::io::Result<Option<fs::File>> {
                use std::io::Read;
                let path = dir.join("owner");
                if !dir.symlink_metadata()?.is_dir() || !path.symlink_metadata()?.is_file() {
                    return Ok(None);
                }
                // Exclusive locks on NFS need a writable file. Reusers only take shared locks.
                let mut file = fs::OpenOptions::new().read(true).write(exclusive).open(path)?;
                let mut bytes = Vec::new();
                file.by_ref().take(Self::OWNER.len() as u64 + 1).read_to_end(&mut bytes)?;
                Ok((bytes == Self::OWNER).then_some(file))
            }

            /// A maker can finish between any two calls here. Once its marker is gone, only
            /// the asset matters: the caller checks it again before reporting a reuse.
            fn protect(asset: &Path, local: Option<&Self>) -> std::io::Result<Reuses> {
                let mut reuses = Reuses::default();
                for dir in Self::paths(asset) {
                    if local.is_some_and(|p| p.dir == dir) {
                        continue;
                    }
                    match reuses.take(&dir, local.is_some()) {
                        // macOS can also return EINVAL when a successful maker moves the
                        // directory during claim creation. Ignore only a vanished marker.
                        Err(e)
                            if e.kind() == ErrorKind::NotFound
                                || matches!(dir.symlink_metadata(), Err(gone) if gone.kind() == ErrorKind::NotFound) =>
                        {
                            continue;
                        }
                        result => result?,
                    }
                }
                Ok(reuses)
            }

            /// A previous maker must never remove a new maker's file or retire its marker.
            fn lock_ours(&mut self) -> Option<fs::File> {
                if let Some(file) = self.lease.take() {
                    return Some(file);
                }
                let (file, ticket) = Self::publication_lock(&self.dir)?;
                (ticket == self.ticket).then_some(file)
            }

            fn cancel(mut self, asset: &Path) {
                if self.protected {
                    return;
                }
                let Some(file) = self.lock_ours() else { return };
                self.lease = Some(file);
                let Ok(Some(owner)) = Self::owner(&self.dir, true) else { return };
                if owner.try_lock().is_ok() && Self::unused(&self.dir) {
                    let _ = fs::remove_file(asset);
                }
            }
        }

        impl Drop for Pending {
            fn drop(&mut self) {
                let Some(file) = self.lock_ours() else { return };
                // Keep the ticket until the whole directory moves. An extra byte blocks recovery
                // while the Windows handle is closed. Reusing a slot then could move a live maker.
                let retiring = self.ticket.len() as u64 + 1;
                if !Self::owner(&self.dir, false).is_ok_and(|o| o.is_some()) || file.set_len(retiring).is_err() {
                    return;
                }
                drop(file);
                let id: String = self.ticket.iter().skip(8).map(|b| format!("{b:02x}")).collect();
                let done = self.dir.with_file_name(format!(".rustgis-download-{id}.done"));
                if matches!(done.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound) && fs::rename(&self.dir, &done).is_ok() {
                    let _ = fs::remove_file(done.join("publishing"));
                    let _ = fs::remove_file(done.join("owner"));
                    // A reuser may have started creating its empty claim just before the
                    // rename. Check once more for a late arrival, within the same entry budget.
                    let mut left = Self::MAX_ENTRIES;
                    for _ in 0..2 {
                        let Ok(entries) = fs::read_dir(&done) else { break };
                        for entry in entries.take(left) {
                            left -= 1;
                            if let Ok(entry) = entry
                                && entry.file_name().to_str().is_some_and(Reuses::is_claim)
                            {
                                let _ = fs::remove_dir(entry.path());
                            }
                        }
                        if !matches!(fs::remove_dir(&done), Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty) || left == 0 {
                            break;
                        }
                    }
                } else {
                    // A failed rename must leave an idle slot. Only this retiring maker can
                    // release it. Keep every existing claim and refuse an unfamiliar ticket.
                    use std::io::Read;
                    let path = self.dir.join("publishing");
                    let mut ticket = [0; 24];
                    if path.symlink_metadata().is_ok_and(|m| m.is_file() && m.len() == retiring)
                        && let Ok(mut file) = pin(&path, true)
                        && file.read_exact(&mut ticket).is_ok()
                        && ticket == self.ticket
                        && still_here(&file, &path)
                    {
                        let _ = file.set_len(0);
                    }
                }
            }
        }

        /// Each reuser withdraws just its own claims on failure. A successful run leaves
        /// them until the maker finishes, even when the reuser's process exits first.
        #[derive(Default)]
        struct Reuses {
            claims: Vec<PathBuf>,
            protected: bool,
        }

        impl Reuses {
            fn is_claim(name: &str) -> bool {
                name.strip_prefix("keep-").is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
            }

            fn take(&mut self, dir: &Path, replacing: bool) -> std::io::Result<()> {
                let Some(owner) = Pending::owner(dir, false)? else { return Ok(()) };
                // Even an abandoned slot can have a claim from a completed list.
                // Inspect it before making our own temporary claim.
                if replacing && !Pending::unused(dir) {
                    self.protected = true;
                }
                // Only old, empty leases without a live lock are known to be abandoned.
                if dir.join("publishing").symlink_metadata().is_ok_and(|m| m.len() == 0)
                    && Pending::publication_lock(dir).is_some_and(|(_, ticket)| ticket == [0; 24])
                {
                    return Ok(());
                }
                owner.try_lock_shared().map_err(|e| match e {
                    std::fs::TryLockError::WouldBlock => std::io::Error::other("a download is being cancelled: try again"),
                    std::fs::TryLockError::Error(e) => e,
                })?;
                let mut id = [0; 16];
                getrandom::fill(&mut id).map_err(|e| std::io::Error::other(e.to_string()))?;
                let keep = dir.join(format!("keep-{:032x}", u128::from_le_bytes(id)));
                fs::create_dir(&keep)?;
                self.claims.push(keep);
                Ok(())
            }
        }

        impl Drop for Reuses {
            fn drop(&mut self) {
                for claim in &self.claims {
                    if claim.parent().is_some_and(|dir| dir.symlink_metadata().is_ok_and(|m| m.is_dir())) {
                        let _ = fs::remove_dir(claim);
                    }
                }
            }
        }

        /// Local claims and duplicate items stay under the same lock. A second process claims
        /// the file on disk instead, so even a finished list in that process is protected.
        pub(super) fn finish(file: &Path, cancelled: bool) {
            let mut held = held();
            let key = key(file);
            let map = held.get_or_insert_with(HashMap::new);
            if let Some(h) = map.get_mut(&key)
                && (h.kept || h.live > 0)
            {
                h.maker = None;
                return;
            }
            let maker = map.remove(&key).and_then(|h| h.maker);
            // Only a reservation lets us check other processes' claims before deleting.
            if cancelled && let Some(Maker::Reserved(pending)) = maker {
                pending.cancel(file);
            }
        }

        /// A run's use of a file already there.
        pub(super) struct Claim {
            local: Option<(PathBuf, u64)>,
            other_processes: Reuses,
        }

        impl Claim {
            /// Claims the file at this path, if present. A busy cancellation or a
            /// failure to secure a stable claim returns a retryable error.
            pub(super) fn take(path: &Path) -> Result<Option<Claim>, String> {
                take_locked(&mut held(), path)
            }

            /// Kept: the run finished and its list may name the file. The file is protected as it is
            /// now, even when it is not the one claimed: it was deleted and made again meanwhile, and
            /// the list names the path.
            pub(super) fn keep(mut self) {
                self.other_processes.claims.clear();
                let Some((path, id)) = self.local.take() else { return };
                let mut held = held();
                let map = held.get_or_insert_with(HashMap::new);
                match map.get_mut(&path) {
                    Some(hold) if hold.id == id => {
                        hold.kept = true;
                        hold.live = hold.live.saturating_sub(1);
                    }
                    // Another making's: its holders' count is theirs.
                    Some(hold) => hold.kept = true,
                    None if path.is_file() => {
                        map.insert(path, Hold { id: next_id(), kept: true, ..Hold::default() });
                    }
                    None => {}
                }
            }
        }

        fn next_id() -> u64 {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        }

        /// Keep the file open across the marker scan. Windows denies delete and rename
        /// until the handle closes. On Unix the open file keeps its inode from being reused.
        fn pin(path: &Path, write: bool) -> std::io::Result<fs::File> {
            let mut options = fs::OpenOptions::new();
            options.read(true).write(write);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // FILE_SHARE_READ | FILE_SHARE_WRITE
                options.share_mode(3);
            }
            options.open(path)
        }

        fn still_here(file: &fs::File, path: &Path) -> bool {
            let (Ok(open), Ok(now)) = (file.metadata(), path.metadata()) else { return false };
            if !open.is_file() || !now.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                open.dev() == now.dev() && open.ino() == now.ino()
            }
            #[cfg(not(unix))]
            {
                cfg!(windows)
            }
        }

        /// [`Claim::take`] with the claims already locked.
        fn take_locked(held: &mut Option<HashMap<PathBuf, Hold>>, path: &Path) -> Result<Option<Claim>, String> {
            if !path.is_file() {
                // Forget stale claims, but a missing or inaccessible file cannot release a live
                // maker's marker. Only the maker may decide whether to take its file back.
                if let Some(map) = held.as_mut() {
                    let key = key(path);
                    if map.get(&key).is_some_and(|h| h.maker.is_none()) {
                        map.remove(&key);
                    }
                }
                return Ok(None);
            }
            // If another process replaced the file during the scan, release these
            // claims and try once more against the replacement's own markers.
            for _ in 0..2 {
                let file = match pin(path, false) {
                    Ok(file) => file,
                    Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(format!("{}: cannot check the download: {e}", path.display())),
                };
                let key = key(path);
                let map = held.get_or_insert_with(HashMap::new);
                // Another process can recover even our local maker's slot after external
                // deletion. Scan every slot when reusing the file now at this path.
                let reuses = Pending::protect(path, None).map_err(|e| format!("{}: cannot keep the download: {e}", path.display()))?;
                if !still_here(&file, path) {
                    continue;
                }
                let hold = map.entry(key.clone()).or_insert_with(|| Hold { id: next_id(), ..Hold::default() });
                hold.live += 1;
                return Ok(Some(Claim { local: Some((key, hold.id)), other_processes: reuses }));
            }
            Err(format!("{} changed during the download: try again", path.display()))
        }

        /// What putting a downloaded file in its place came to.
        pub(super) enum Published {
            /// It is at its name now, made by this run.
            Made,
            /// A file was there already, made while this one was fetched: that one is used, claimed,
            /// and this one is discarded.
            Reused(Claim),
        }

        /// Puts `staged`, a whole download, at `path`, only where nothing is: the claims stay locked
        /// from the look to the link, so a run reusing a file doesn't have it replaced under it. On a file
        /// system without links the file is renamed in place instead, so another process writing the name
        /// in the moment between the look and the rename is not guarded against. A file
        /// there is claimed as a reused one is, and `staged` removed.
        pub(super) fn publish(staged: &Path, path: &Path) -> Result<Published, String> {
            publish_with(staged, path, fs::File::try_lock)
        }

        pub(super) fn publish_with(staged: &Path, path: &Path, lock: Lock) -> Result<Published, String> {
            let mut held = held();
            let attempt = match path.symlink_metadata() {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    // A live maker still finishes by path. Never replace its hold.
                    if held.as_ref().and_then(|map| map.get(&key(path))).is_some_and(|h| h.maker.is_some()) {
                        Err(std::io::Error::other("another download still owns this name: retry when it finishes"))
                    } else {
                        Pending::publish(staged, path, lock)
                    }
                }
                Err(e) => Err(e),
                Ok(_) => Err(ErrorKind::AlreadyExists.into()),
            };
            let _ = fs::remove_file(staged);
            match attempt {
                Ok(maker) => {
                    // A reuser may already have kept this path while we were fetching.
                    let hold =
                        held.get_or_insert_with(HashMap::new).entry(key(path)).or_insert_with(|| Hold { id: next_id(), ..Hold::default() });
                    hold.maker = Some(maker);
                    Ok(Published::Made)
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => take_locked(&mut held, path)?
                    .map(Published::Reused)
                    .ok_or_else(|| format!("{} is busy or isn't a regular file", path.display())),
                Err(e) => Err(format!("{}: {e}", path.display())),
            }
        }

        impl Drop for Claim {
            fn drop(&mut self) {
                let Some((path, id)) = self.local.take() else { return };
                let mut held = held();
                // While locked: a maker cancelled next must not find a claim nobody holds any more.
                self.other_processes = Reuses::default();
                let Some(map) = held.as_mut() else { return };
                if let Some(hold) = map.get_mut(&path).filter(|hold| hold.id == id) {
                    hold.live = hold.live.saturating_sub(1);
                    if hold.live == 0 && !hold.kept && hold.maker.is_none() {
                        map.remove(&path);
                    }
                }
            }
        }
    }

    /// What one item's download came to.
    type Fetched = Result<(PathBuf, Option<claims::Claim>, bool, ListEntry), (Option<String>, String)>;

    /// The most files fetched at once. They wait on the network, not the processor, so the count is
    /// its own ([`rustgis_data::threads`]): enough to fill a fast link with several small files, few
    /// enough for a catalog that limits one client's connections. The user's thread setting lowers it.
    const CONNECTIONS: usize = 4;

    #[cfg(test)]
    thread_local! {
        /// For tests: the connections to use in place of [`CONNECTIONS`], set on the test's thread.
        static TEST_CONNECTIONS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    }

    /// The connections to fetch `items` items on: [`CONNECTIONS`], the user's thread setting at most,
    /// and one for one item.
    fn connections(items: usize) -> usize {
        #[cfg(test)]
        if let Some(n) = TEST_CONNECTIONS.with(std::cell::Cell::get) {
            return n.min(items).max(1);
        }
        CONNECTIONS.min(rustgis_data::threads::max()).min(items).max(1)
    }

    /// The public buckets of the items' `s3://` assets, each placed in its region once for the run.
    #[derive(Default)]
    struct Buckets {
        regions: std::sync::Mutex<std::collections::HashMap<String, Option<String>>>,
        /// For tests: the server standing in for AWS.
        #[cfg(test)]
        stand_in: Option<String>,
    }

    impl Buckets {
        /// The web address a public bucket's `s3://` file is read at, anonymously, as a data cube
        /// reads it (#4694). A bucket's region is kept once found; a private or requester-pays
        /// bucket is refused. The probe runs unlocked, so it holds up no other bucket's files:
        /// connections that meet a new bucket together may each probe it.
        fn web(&self, href: &str) -> Result<String, String> {
            let regions = || self.regions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut found = regions().clone();
            // Probed as the file is read: a connection given the bucket doesn't sign the request.
            let probe = |url: &str| {
                let url = s3::anonymous_once(url);
                #[cfg(test)]
                if self.stand_in.is_some() {
                    let signable = !s3::split_anonymous(&url).1;
                    return if signable { Err(Failure::new(&url, "the probe wasn't anonymous")) } else { Ok(()) };
                }
                cache::probe_blocking(&url)
            };
            let region_of = |href: &str| s3::public_region(href, probe, || rustgis_data::progress::check().is_err());
            let url = public_web(href, &mut found, &region_of)?;
            regions().extend(found);
            #[cfg(test)]
            if let Some(base) = &self.stand_in {
                return Ok(url.replacen("https://", &format!("{base}/"), 1));
            }
            Ok(url)
        }
    }

    #[cfg(test)]
    thread_local! {
        /// For tests: the server standing in for AWS, set on the test's thread.
        static TEST_S3: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }

    /// Fetches every item on `connections` threads, each result in the place of its item; an item
    /// not reached because Cancel came first is `None`. Each thread looks at Cancel before taking the
    /// next item and counts an item when it is done. A thread the system refuses costs speed, not the run.
    fn fetch_all(
        items: &[Value],
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
        login: Option<&Carried>,
        connections: usize,
    ) -> Vec<Option<Fetched>> {
        let buckets = Buckets {
            #[cfg(test)]
            stand_in: TEST_S3.with_borrow(Clone::clone),
            ..Default::default()
        };
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let next = AtomicUsize::new(0);
        let slots: Mutex<Vec<Option<Fetched>>> = Mutex::new(items.iter().map(|_| None).collect());
        let probe = rustgis_data::progress::current();
        let guard = rustgis_data::open_guard::current();
        let still = cache::current_still();
        let capture = rustgis_data::diagnostics::Capture::current();
        let run_items = || {
            while rustgis_data::progress::check().is_ok() {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(given) = items.get(i) else { break };
                let got = one_waiting(given, asset, folder, anonymous, login, &buckets);
                if let Some(slot) = slots.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get_mut(i) {
                    *slot = Some(got);
                }
                if rustgis_data::progress::step(1).is_err() {
                    break;
                }
            }
        };
        let worker = || {
            let _probe = rustgis_data::progress::install(probe.clone());
            let _diagnostic_scope = capture.enter();
            cache::with_optional_still(still.clone(), || {
                rustgis_data::open_guard::with_guard(guard.clone(), run_items);
            });
        };
        std::thread::scope(|scope| {
            let others: Vec<_> = (1..connections).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, worker).ok()).collect();
            run_items();
            for h in others {
                if let Err(p) = h.join() {
                    std::panic::resume_unwind(p);
                }
            }
        });
        slots.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// [`one`], and once more after the wait a server asked for (a 429 or 503 saying how long), when it
    /// is short: several connections at once are likelier to meet one.
    fn one_waiting(
        given: &Value,
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
        login: Option<&Carried>,
        buckets: &Buckets,
    ) -> Fetched {
        let got = one(given, asset, folder, anonymous, login, buckets);
        let Err((_, why)) = &got else { return got };
        let Some(wait) = server_wait::short_wait(why) else { return got };
        if server_wait::wait_out(wait).is_err() {
            return got;
        }
        one(given, asset, folder, anonymous, login, buckets)
    }

    fn download(
        items: &[Value],
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
        login: Option<&Carried>,
        list: Option<&str>,
    ) -> Result<Wrote, String> {
        rustgis_data::progress::begin(items.len());
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        rustgis_data::open_guard::check(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // Before anything is fetched: a name that will be refused costs no download.
        // What the name held then is what the list is saved against, after the files are fetched.
        let initial = list.map(|name| first_look(&folder.join(name))).transpose()?.flatten();
        let mut made = Made::default();
        made.folders = folder.ancestors().take_while(|a| !a.as_os_str().is_empty() && !a.exists()).map(Path::to_path_buf).collect();
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let (mut files, mut failed, mut entries) = (Vec::new(), Vec::new(), Vec::new());
        let (mut codes, mut bare) = (Vec::new(), Vec::new());
        let (mut shortened, mut collection_omitted) = (0usize, 0usize);
        let mut kept: Vec<(PathBuf, claims::Claim)> = Vec::new();
        // The items go over several connections at once, a file each; what each gave is taken in the
        // order of the items, as one connection would have taken it, so the answer and the list are the
        // same whatever the count. Every result is taken before Cancel is looked at, so the files the
        // other connections made are in `made` to be taken away.
        let got = fetch_all(items, asset, folder, anonymous, login, connections(items.len()));
        for (n, got) in got.into_iter().enumerate() {
            let Some(got) = got else { continue };
            match got {
                Ok((path, had, cut, entry)) => {
                    let saved = path.display().to_string();
                    // Record ownership before deduplicating: when two ticked items name one address,
                    // a later item can publish first (`had = None`) while an earlier one gets a
                    // reuse claim (`had = Some`).
                    if had.is_none() && !made.files.contains(&path) {
                        made.files.push(path.clone());
                    }
                    // Two ticked items may name one address: one file, counted once.
                    if !files.contains(&saved) {
                        if let Some(claim) = had {
                            kept.push((path, claim));
                        }
                        files.push(saved);
                        collection_omitted += usize::from(entry.collection_omitted);
                        entries.push(entry.value);
                        shortened += usize::from(cut);
                    }
                }
                Err((name, why)) => {
                    let name = name.unwrap_or_else(|| format!("item {}", n + 1));
                    let failure = rustgis_data::error::Fail::from_legacy(why.as_str());
                    // The item's words without its code, for a code every item shares to lead once.
                    bare.push(format!("{name}: {}", failure.body()));
                    codes.push(failure.code());
                    failed.push(format!("{name}: {why}"));
                }
            }
        }
        // Any claim taken by an earlier duplicate item on a file this run itself published is
        // dropped before Cancel cleanup and reuse counting.
        kept.retain(|(path, _)| !made.files.contains(path));
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if files.is_empty() {
            // One cause for every item (the server can't be reached) leads, once (#4972).
            let shared = codes.first().copied().flatten().filter(|code| codes.iter().all(|c| *c == Some(*code)));
            return Err(match shared {
                Some(code) => code.message(format!("nothing was downloaded: {}", named(&bare))),
                None => format!("nothing was downloaded: {}", named(&failed)),
            });
        }
        let downloaded = made.files.len().min(files.len());
        let reused = files.len().saturating_sub(downloaded);
        // Written while the run can still take its files away: a list that can't be saved fails it.
        let listed = list.map(|name| write_list(folder, name, &files, entries, initial)).transpose()?;
        // Finished: what it made stays, and what it reused stays claimed.
        for file in made.files.drain(..) {
            claims::finish(&file, false);
        }
        made.folders.clear();
        kept.into_iter().for_each(|(_, claim)| claim.keep());
        let mut notes = Notes::new();
        if reused > 0 {
            notes.push(Note::plain(format!(
                "{reused} file(s) had already been downloaded to {}: kept, not fetched again",
                folder.display()
            )));
        }
        if shortened > 0 {
            notes.push(Note::loss(
                LossCode::ChangedCut,
                format!("{shortened} file name(s) were too long and were cut short in {}", folder.display()),
            ));
        }
        if !failed.is_empty() {
            notes.push(Note::loss(
                LossCode::DroppedFeature,
                format!("{} of {} items were not downloaded: {}", failed.len(), items.len(), named(&failed)),
            ));
        }
        notes.push(Note::plain(format!("{downloaded} file(s) downloaded to {}", folder.display())));
        let mut answer = json!({"folder": folder.display().to_string(), "files": files, "downloaded": downloaded, "reused": reused, "failed": failed.len()});
        if let Some((path, replaced)) = listed {
            if collection_omitted > 0 {
                notes.push(Note::loss(
                    LossCode::DroppedReference,
                    format!(
                        "{collection_omitted} item(s) had their collection left out of {path}: no matching collection address was available to link"
                    ),
                ));
            }
            let said = if replaced {
                "list of {n} item(s) written to {path}, replacing the earlier one"
            } else {
                "list of {n} item(s) written to {path}"
            };
            notes.push(Note::plain(said.replace("{n}", &files.len().to_string()).replace("{path}", &path)));
            answer["list"] = json!(path);
        }
        Ok(Wrote {
            answer,
            notes,
            diagnostics: Vec::new(),
            refused_notes: Default::default(),
            written_path: Some(folder.display().to_string()),
            download: None,
            then: None,
            owner: None,
            crs_used: Vec::new(),
            crs_converted: Vec::new(),
        })
    }

    /// Why a file wasn't kept, or the error of writing it.
    struct Refused(String);

    impl From<std::io::Error> for Refused {
        fn from(e: std::io::Error) -> Self {
            Self(e.to_string())
        }
    }

    fn named(failed: &[String]) -> String {
        let mut text = failed.iter().take(NAMED).cloned().collect::<Vec<_>>().join("; ");
        if failed.len() > NAMED {
            text.push_str(&format!("; and {} more", failed.len() - NAMED));
        }
        text
    }

    /// Combines an item's origin reach with the URL's recorded ceiling without ever widening
    /// `Reach::Forbidden` or `Reach::Public` (#5022).
    fn asset_ceiling(origin_reach: Reach, url: &str) -> Reach {
        origin_reach.narrow(cache::ceiling_for(url))
    }

    /// One STAC item entry written to a saved list, and whether its `collection` field had to be
    /// left out because no matching collection link address was available.
    struct ListEntry {
        value: Value,
        collection_omitted: bool,
    }

    /// Saves one item's asset, saying where it is, whether it was there already and whether its
    /// name was cut short; a failure gives the item's id when it was read.
    fn one(
        given: &Value,
        asset: Option<&str>,
        folder: &Path,
        anonymous: bool,
        login: Option<&Carried>,
        buckets: &Buckets,
    ) -> Result<(PathBuf, Option<claims::Claim>, bool, ListEntry), (Option<String>, String)> {
        // An item given whole is read as `stac.addAsset` reads one: its assets may only be public.
        let mut wrapped = if given.get("url").is_some() && given.get("assets").is_none() { given.clone() } else { json!({"item": given}) };
        // An item's address at the connection's own origin is read with its login, normalized as `stac::item` trims it.
        if let Some(login) = login
            && let Some(slot) = wrapped.get_mut("url")
            && let Some(url) = slot.as_str().map(str::trim).filter(|u| !u.is_empty())
        {
            let bound = login.bind(url).map_err(|e| (None, e))?;
            *slot = json!(bound);
        }
        let item = crate::cmd::stac::item(&wrapped, anonymous).map_err(|e| (None, e))?;
        let fail = |e: String| (Some(item.id.clone()), e);
        // An item reread by address must be the one asked for: saved under another's id and listed
        // as it, its file would pass for the one chosen.
        if wrapped.get("url").is_some() {
            check_reread(given, &item).map_err(|e| (given["id"].as_str().map(for_message), e))?;
        }
        // An item may name its own asset, as the STAC Search pane's choice on each card does.
        let item_asset = parse_asset_key(given).map_err(fail)?.or(asset);
        let picked = item.pick(item_asset).map_err(fail)?;
        let (key, href) = (picked.key.clone(), picked.href.clone());
        let in_bucket = s3::is_s3(&href);
        item.check_asset_scheme(&key, &href).map_err(fail)?;
        // An `s3://` file is judged by AWS's address, where it is read, not a connection's endpoint.
        let judged = if in_bucket { s3::anonymous(&href) } else { href.clone() };
        item.check_href(&judged).map_err(fail)?;
        if !in_bucket && !is_web_href(&href) {
            return Err(fail(format!("its {key} asset is not at a web address")));
        }
        let media = item.pick(Some(&key)).map(|a| a.media_type.clone()).unwrap_or_default();
        let (name, cut) = file_name(&item.id, &href, &media);
        let path = folder.join(&name);
        let entry = list_entry(&item, &key, &media, &name);
        if let Some(claim) = claims::Claim::take(&path).map_err(fail)? {
            return Ok((path, Some(claim), cut, entry));
        }
        // Refuse a dangling symlink or directory rather than writing through or removing it on cancel.
        if path.symlink_metadata().is_ok() {
            return Err(fail(format!("{} already exists and is not a regular file", path.display())));
        }
        rustgis_data::open_guard::check(folder).map_err(|e| fail(e.to_string()))?;
        // An `s3://` file is read at its bucket's web address, with no login or signature of anyone's.
        let url = if in_bucket {
            crate::service_logins::fetch_url(true, &buckets.web(&href).map_err(fail)?)
        } else {
            let signed = stac::sign_blocking(&href, item.signs_with_planetary_computer()).map_err(fail)?;
            let signed = match login {
                Some(login) => login.bind(&signed).map_err(fail)?,
                None => signed,
            };
            crate::service_logins::fetch_url(anonymous, &signed)
        };
        let ceiling = asset_ceiling(item.origin_reach, &url);
        // Written through an owner-only temporary file, renamed into place when whole: a failure or a Cancel leaves none.
        // Fetched under a name of its own and put in place only where nothing is by then: a run that
        // made the file meanwhile, and listed it, has it kept, not replaced under it.
        static STAGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let staged = folder.join(format!(".{}.{}.part", std::process::id(), STAGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        rustgis_data::io::write_atomic_private_with(&staged, |out| {
            match cache::download_blocking_into(&url, MAX_FILE, FILE_WAIT, ceiling, out) {
                // Kept, an empty file would count as downloaded on every later run.
                Ok(0) => Err(Refused(format!("the server sent no bytes for its {key} asset"))),
                Ok(_) => Ok(()),
                // The cache's own refusal, word for word (a server's answer comes with its address or status).
                Err(e) if e == format!("larger than {MAX_FILE} bytes") => {
                    Err(Refused(format!("its {key} asset is larger than {} GiB, the most one file takes", MAX_FILE >> 30)))
                }
                Err(e) => Err(Refused(e)),
            }
        })
        .map_err(|e| fail(e.0))?;
        match claims::publish(&staged, &path).map_err(fail)? {
            claims::Published::Made => Ok((path, None, cut, entry)),
            claims::Published::Reused(claim) => Ok((path, Some(claim), cut, entry)),
        }
    }

    /// Canonical origin (`scheme://host[:port]`) of `addr`'s path-only prefix (after unwrapping
    /// any saved login wrapper and dropping query/fragment), or `None` if not a clean http(s) URL.
    fn addr_origin(addr: &str) -> Option<String> {
        let plain = logins::inner(addr);
        let base = plain.split(['?', '#']).next().unwrap_or_default();
        logins::origin(base)
    }

    /// Derives the collection's web address when `addr` has the STAC API item shape
    /// (`/collections/<collection>/items/<item id>`), rejecting userinfo, query, and fragment.
    fn collection_href_from(addr: &str, item: &stac::Item) -> Option<String> {
        let plain = logins::inner(addr);
        let base = plain.split(['?', '#']).next().unwrap_or_default();
        if !is_web_href(base) || logins::origin(base).is_none() {
            return None;
        }
        let (scheme, rest) = base.split_once("://")?;
        let path_start = rest.find('/')?;
        let (authority, path) = (rest.get(..path_start)?, rest.get(path_start..)?);
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (before_id, item_seg) = path.rsplit_once('/')?;
        if item_seg != item.id && rustgis_data::address::percent_decode(item_seg) != item.id {
            return None;
        }
        let collection_path = before_id.strip_suffix("/items")?;
        let (before_coll, coll_seg) = collection_path.rsplit_once('/')?;
        if !before_coll.ends_with("/collections") {
            return None;
        }
        if coll_seg != item.collection && rustgis_data::address::percent_decode(coll_seg) != item.collection {
            return None;
        }
        Some(format!("{scheme}://{authority}{collection_path}"))
    }

    /// The collection's web address when `item` sits at a STAC API item path
    /// (`/collections/<collection>/items/<item id>`), without query, fragment, or userinfo:
    /// STAC 1.0.0 requires a `collection` link whenever an item names its `collection`, so without
    /// a known collection address both are left out. Prefers `item.origin` (the fetch address) and
    /// falls back to the item's `self` link (`item.url`) only when `origin` is absent or shares
    /// the same origin (e.g. an item returned from `/search`), so an untrusted `self` link cannot
    /// point the saved list at another host.
    fn collection_href(item: &stac::Item) -> Option<String> {
        if item.collection.is_empty() || item.id.is_empty() {
            return None;
        }
        let url = item.url.as_deref().filter(|u| !u.is_empty());
        match item.origin.as_deref().filter(|u| !u.is_empty()) {
            Some(origin) => collection_href_from(origin, item).or_else(|| {
                let u = url?;
                let same_origin = addr_origin(origin).is_some_and(|o| addr_origin(u).as_deref() == Some(o.as_str()));
                same_origin.then(|| collection_href_from(u, item)).flatten()
            }),
            None => url.and_then(|u| collection_href_from(u, item)),
        }
    }

    /// The item as a list gives it: a STAC item whose one asset is the file saved, by its name in
    /// the folder (the list is saved there), so the folder can be moved.
    fn list_entry(item: &stac::Item, key: &str, media: &str, file: &str) -> ListEntry {
        let mut asset = json!({"href": file});
        if !media.is_empty() {
            asset["type"] = json!(media);
        }
        let datetime = (item.own_datetime && !item.datetime.is_empty()).then_some(item.datetime.as_str());
        let collection = collection_href(item);
        let links: Vec<Value> = collection.as_ref().map(|href| json!({"rel": "collection", "href": href})).into_iter().collect();
        let mut entry = json!({
            "type": "Feature",
            "stac_version": "1.0.0",
            "id": item.id,
            "geometry": item.geometry,
            "properties": {"datetime": datetime},
            "links": links,
            "assets": {key: asset},
        });
        // STAC 1.0.0 requires a range (`start_datetime` and `end_datetime`) when `datetime` is null.
        // When `own_datetime` is false, `item.datetime` carries `start_datetime`, and
        // `item.end_datetime` carries `end_datetime`, both parsed outside `item.properties`'s cap.
        if datetime.is_none() {
            let prop = |k: &str| item.properties.as_ref().and_then(|p| p.get(k)).and_then(Value::as_str).filter(|s| !s.is_empty());
            if let Some(start) = prop("start_datetime").or_else(|| (!item.datetime.is_empty()).then_some(item.datetime.as_str())) {
                entry["properties"]["start_datetime"] = json!(start);
            }
            if let Some(end) = prop("end_datetime").or_else(|| item.end_datetime.as_deref().filter(|s| !s.is_empty())) {
                entry["properties"]["end_datetime"] = json!(end);
            }
        }
        if let Some(bbox) = item.bbox {
            entry["bbox"] = json!(bbox);
        }
        // A point cloud's count, which a virtual point cloud's readers share their points by.
        if let Some(count) = item.properties.as_ref().and_then(|p| p.get("pc:count")).and_then(Value::as_u64) {
            entry["properties"]["pc:count"] = json!(count);
        }
        if collection.is_some() {
            entry["collection"] = json!(item.collection);
        }
        ListEntry { value: entry, collection_omitted: !item.collection.is_empty() && collection.is_none() }
    }

    /// Whether `v` is a list of this kind: a FeatureCollection whose every feature is a STAC item
    /// (a `Feature` with a `stac_version`) with an asset at an address, as each entry written here
    /// is. A user's own vector file of that name, even one whose features carry an `assets` object,
    /// isn't (#4766).
    fn is_a_list(v: &Value) -> bool {
        let item = |i: &Value| {
            i.get("type").and_then(Value::as_str) == Some("Feature")
                && i.get("stac_version").is_some_and(Value::is_string)
                && i.get("assets").and_then(Value::as_object).is_some_and(|assets| {
                    assets.values().any(|a| a.get("href").and_then(Value::as_str).is_some_and(|h| !h.trim().is_empty()))
                })
        };
        v.get("type").and_then(Value::as_str) == Some("FeatureCollection")
            && v.get("features").and_then(Value::as_array).is_some_and(|f| !f.is_empty() && f.iter().all(item))
    }

    /// The most bytes a list named `name` takes: what its reader reads back (#4766).
    fn list_limit(name: &str) -> u64 {
        if rustgis_data::vpc::is_vpc_name(name) { rustgis_data::vpc::MAX_VPC_BYTES } else { rustgis_data::raster::mosaic::MAX_LIST_BYTES }
    }

    /// The earlier list a list saved at `path` replaces, as it was read, refusing anything else
    /// already there: a file that isn't a list, a folder, or a link, through which the list would be
    /// saved in another folder where its tiles' names don't lead to them (#4766).
    fn replaces_a_list(path: &Path) -> Result<Option<Vec<u8>>, String> {
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() => Err(format!("{} is a link: give list another name", path.display())),
            Ok(m) if m.is_file() => {
                let most = path.file_name().map_or(rustgis_data::raster::mosaic::MAX_LIST_BYTES, |n| list_limit(&n.to_string_lossy()));
                let earlier = read_bounded(path, most);
                match earlier {
                    Some(bytes) if serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| is_a_list(&v)) => Ok(Some(bytes)),
                    None if m.len() > most => Err(format!(
                        "{} is larger than the {} MB a list is read back at: give list another name",
                        path.display(),
                        most >> 20
                    )),
                    _ => Err(format!("{} already exists and isn't a list: give list another name", path.display())),
                }
            }
            Ok(_) => Err(format!("{} already exists and isn't a file: give list another name", path.display())),
            Err(_) => Ok(None),
        }
    }

    /// What a list held when it was looked at: its length and a digest, not the list, which may take
    /// 64 MB and would be held through every fetch.
    type Seen = (u64, u64);

    fn seen_of(bytes: &[u8]) -> Seen {
        use std::hash::{Hash, Hasher};
        let mut digest = std::collections::hash_map::DefaultHasher::new();
        bytes.hash(&mut digest);
        (bytes.len() as u64, digest.finish())
    }

    /// [`replaces_a_list`], as what it held (`None`: nothing there).
    fn first_look(path: &Path) -> Result<Option<Seen>, String> {
        Ok(replaces_a_list(path)?.map(|bytes| seen_of(&bytes)))
    }

    /// What a regular file (not a link or a pipe) holds, when it is no more than `most` bytes.
    fn read_bounded(path: &Path, most: u64) -> Option<Vec<u8>> {
        use std::io::Read;
        if !std::fs::symlink_metadata(path).ok()?.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path).ok()?.take(most + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= most).then_some(bytes)
    }

    /// Saves the list of `entries` as `name` in `folder`, and says whether it replaced one. A file of that
    /// name that is not a list (a STAC item, a notes file) is never replaced, nor is one named as a tile.
    fn write_list(
        folder: &Path,
        name: &str,
        files: &[String],
        entries: Vec<Value>,
        initial: Option<Seen>,
    ) -> Result<(String, bool), String> {
        let path = folder.join(name);
        // In any case: on a file system that ignores it, the list would replace that file (#4766).
        if files.iter().any(|f| Path::new(f).file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(name))) {
            return Err(format!("{name} is the name of a downloaded file: give list another name"));
        }
        // Looked at again: the folder may have changed while the files were fetched.
        rustgis_data::open_guard::check(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        // The refusals again (a link, a file that isn't a list), then the save is against the first look.
        let earlier = match (initial, first_look(&path)?) {
            (None, None) => None,
            (Some(first), Some(now)) if first == now => Some(first),
            _ => return Err(format!("{} changed while the files were fetched: download again", path.display())),
        };
        // A virtual point cloud names each tile's file as its `data` asset, as PDAL writes it and
        // the readers of one look for it.
        let entries = if rustgis_data::vpc::is_vpc_name(name) { entries.into_iter().map(as_data_asset).collect() } else { entries };
        // Compact, and no more than its reader reads back: refused before it is saved (#4766).
        let count = entries.len();
        let text = serde_json::to_vec(&json!({"type": "FeatureCollection", "features": entries})).map_err(|e| e.to_string())?;
        let most = list_limit(name);
        if text.len() as u64 > most {
            return Err(format!(
                "the list of {} items would take {} MB, more than the {} MB it is read back at: download fewer items, or give no list",
                count,
                text.len() >> 20,
                most >> 20
            ));
        }
        let failed = |e: std::io::Error| format!("{}: {e}", path.display());
        match &earlier {
            // A new list is saved only where nothing is yet: a file made there since the look above
            // isn't replaced (#4795).
            None => {
                use std::io::Write;
                let staged =
                    rustgis_data::io::stage_streamed_new(&path, None, |out| out.write_all(&text)).map_err(|e: std::io::Error| {
                        if e.kind() == std::io::ErrorKind::AlreadyExists {
                            format!("{} was made while the files were fetched: give list another name", path.display())
                        } else {
                            failed(e)
                        }
                    })?;
                staged.0.commit().map_err(failed)?;
            }
            // An earlier list is replaced only if it is still the one read just before: checked, not
            // guaranteed against a change from outside in the moment before the rename (#4795).
            Some(seen) => {
                if read_bounded(&path, list_limit(name)).map(|b| seen_of(&b)).as_ref() != Some(seen) {
                    return Err(format!("{} changed while the files were fetched: download again", path.display()));
                }
                rustgis_data::io::write_atomic(&path, &text).map_err(failed)?;
            }
        }
        Ok((path.display().to_string(), earlier.is_some()))
    }

    /// An entry whose one asset is under its own key, as the item named it, with that asset under
    /// `data` instead and the `data` role set.
    fn as_data_asset(mut entry: Value) -> Value {
        if let Some(assets) = entry.get_mut("assets").and_then(Value::as_object_mut)
            && let Some(key) = assets.keys().next().cloned()
            && let Some(mut asset) = assets.remove(&key)
        {
            asset["roles"] = json!(["data"]);
            assets.insert("data".into(), asset);
        }
        entry
    }

    /// Refuses an item read from an address whose `id` or `collection` isn't the one given with the
    /// address. What isn't given or is blank, or what the item read doesn't name, isn't compared.
    /// The failure is listed under the `id` asked for, as that is the item that wasn't saved.
    fn check_reread(given: &Value, item: &stac::Item) -> Result<(), String> {
        for (key, read) in [("id", &item.id), ("collection", &item.collection)] {
            let asked = match given.get(key) {
                None | Some(Value::Null) => continue,
                Some(Value::String(asked)) if asked.trim().is_empty() => continue,
                Some(Value::String(asked)) => asked,
                Some(_) => return Err(format!("its {key} must be text")),
            };
            // As given, spaces and all, and cut as the item's own text was when it was read.
            if !read.is_empty() && !asked.chars().take(stac::MAX_TEXT).eq(read.chars()) {
                return Err(format!("its address now gives the item with {key} '{}', not '{}'", for_message(read), for_message(asked)));
            }
        }
        Ok(())
    }

    /// Text from an item, short and without control characters, to be named in a message.
    fn for_message(text: &str) -> String {
        text.chars().take(80).map(|c| if c.is_control() { '?' } else { c }).collect()
    }

    /// Reads an optional `"asset"` key name, refusing non-string, non-null values rather than
    /// falling back silently.
    fn parse_asset_key(v: &Value) -> Result<Option<&str>, String> {
        match v.get("asset") {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err("asset must be a key name".into()),
        }
    }

    /// Whether `href` (or its unwrapped `rustgis-login:` address) is an http(s) web address
    /// (`Item::check_asset_scheme` also allows `s3://`, which is read through [`Buckets::web`]).
    pub(super) fn is_web_href(href: &str) -> bool {
        let lower = logins::inner(href).to_ascii_lowercase();
        lower.starts_with("https://") || lower.starts_with("http://")
    }

    /// A file name for an item's asset, from text that is hostile: the address's last part, with
    /// the item's id in front unless it starts with it, then a short digest of the whole address.
    /// Different addresses never share a name, in this run or a later one, so a file already there
    /// is the one asked for (ids repeat between collections and catalogs). Also says whether the
    /// name was too long and lost its end, which keeps the id in front.
    pub(super) fn file_name(id: &str, href: &str, media: &str) -> (String, bool) {
        let unwrapped = logins::inner(href);
        let address = unwrapped.split(['?', '#']).next().unwrap_or_default();
        let last = clean(address.rsplit('/').next().unwrap_or_default());
        let id = clean(id);
        let stem = last.rsplit_once('.').map_or(last.as_str(), |(s, _)| s);
        // A point cloud keeps an extension the readers of a virtual point cloud know it by, even
        // when its address ends in another (`.bin`).
        let media_lower = media.to_ascii_lowercase();
        let cloud = if media_lower.contains("laszip") || media_lower.contains("copc") {
            Some("laz")
        } else if media_lower.contains("vnd.las") {
            Some("las")
        } else {
            None
        };
        // The type itself, without parameters such as `profile=geotiff`.
        let essence = media_lower.split(';').next().unwrap_or_default().trim();
        let extension = match (last.rsplit_once('.'), cloud) {
            (Some((_, e)), _) if matches!(e.to_ascii_lowercase().as_str(), "las" | "laz") => e.to_string(),
            (_, Some(cloud)) => cloud.to_string(),
            // A GeoTIFF under another name is saved as one: `stac.addMosaic` and the raster
            // readers know it by `.tif` or `.tiff` (#5183). Not when its type says it is something else.
            (Some((_, e)), None)
                if matches!(e.to_ascii_lowercase().as_str(), "cog" | "geotiff" | "gtiff")
                    && (essence.is_empty() || essence.contains("tiff") || essence == "application/octet-stream") =>
            {
                "tif".into()
            }
            (Some((_, e)), None) if !e.is_empty() && e.len() <= 8 => e.to_string(),
            _ if media.contains("tiff") => "tif".into(),
            _ => "dat".into(),
        };
        let named = id.is_empty() || stem == id || stem.starts_with(&format!("{id}_"));
        let whole = if named { stem.to_string() } else { format!("{id}_{stem}") };
        let mut end = whole.len().min(MAX_NAME);
        while !whole.is_char_boundary(end) {
            end -= 1;
        }
        let cut = end < whole.len();
        let whole = whole.get(..end).unwrap_or_default().trim_matches(['.', '_']);
        let whole = if whole.is_empty() { "asset" } else { whole };
        let device = whole.split('.').next().unwrap_or_default().to_ascii_uppercase();
        let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || (device.len() == 4
                && (device.starts_with("COM") || device.starts_with("LPT"))
                && device.ends_with(|c: char| c.is_ascii_digit()));
        let digest: String = Sha256::digest(unwrapped.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
        (format!("{}{whole}_{digest}.{extension}", if reserved { "_" } else { "" }), cut)
    }

    /// Letters, digits, `.`, `-` and `_`; anything else (a separator, a drive's colon) is `_`.
    fn clean(text: &str) -> String {
        text.chars().map(|c| if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        use std::io::{Read, Write};
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, mpsc};

        /// A probe whose Cancel the test sets.
        #[derive(Default)]
        struct Stop(AtomicBool);

        impl rustgis_data::progress::Probe for Stop {
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::Relaxed)
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }

        /// The address of a test server, which stops its thread when dropped.
        struct Server {
            base: String,
            addr: std::net::SocketAddr,
            done: Arc<AtomicBool>,
        }

        impl Drop for Server {
            fn drop(&mut self) {
                self.done.store(true, Ordering::Relaxed);
                // Wakes the thread out of `accept`, to see it.
                let _ = std::net::TcpStream::connect(self.addr);
            }
        }

        /// How long a wait for the other thread may take before the test fails instead of hanging.
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);

        /// Serves STAC items `<id>.json` whose `data` asset `<id>.tif` is 1 KiB, except that of `slow`: 64
        /// MiB, of which it sends the first MiB, says so on `reached`, waits on `go`, then sends the rest in
        /// chunks until the reader goes away. What it sent in all is said on `sent`.
        fn serve(ids: &[&str], slow: &str, reached: mpsc::Sender<()>, go: mpsc::Receiver<()>, sent: mpsc::Sender<usize>) -> Server {
            const BIG: usize = 64 << 20;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
            let slow = slow.to_string();
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut buf = [0u8; 4096];
                        let read = s.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..read]).to_string();
                        let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let id = path.trim_start_matches('/').split('.').next().unwrap_or_default().to_string();
                        if !ids.contains(&id) {
                            let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        } else if path.ends_with(".json") {
                            let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                            "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                            "assets": {"data": {"href": format!("./{id}.tif"), "type": "image/tiff"}}});
                            let body = item.to_string();
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        } else if id == "huge" {
                            // Says it has a byte past the most one file takes, and sends none.
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 17179869185\r\nConnection: close\r\n\r\n");
                        } else if id != slow {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n");
                            let _ = s.write_all(&[7u8; 1024]);
                        } else {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {BIG}\r\nConnection: close\r\n\r\n");
                            let chunk = vec![7u8; 64 << 10];
                            let mut total = 0;
                            while total < BIG && s.write_all(&chunk).is_ok() {
                                total += chunk.len();
                                if total == 1 << 20 {
                                    let _ = reached.send(());
                                    let _ = go.recv_timeout(PATIENCE); // test-wait: the test releases it; the timeout only ends a failed test
                                }
                            }
                            let _ = sent.send(total);
                        }
                    }
                })
                .unwrap();
            Server { base: format!("http://{addr}"), addr, done }
        }

        /// What a folder holds, so a leftover temporary file shows.
        fn left(folder: &Path) -> Vec<String> {
            std::fs::read_dir(folder)
                .map(|d| d.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default()
        }

        /// Runs `ids` as one download, cancelling once `slow` has sent its first MiB; says how much of
        /// `slow` the server got to send.
        fn download_cancelled_in(ids: &[&str], slow: &str, folder: &Path) -> (Result<Wrote, String>, usize) {
            let (reached, seen) = mpsc::channel();
            let (release, go) = mpsc::channel();
            let (sent, sent_in_all) = mpsc::channel();
            let server = serve(ids, slow, reached, go, sent);
            let base = &server.base;
            let stop = Arc::new(Stop::default());
            let flag = stop.clone();
            let helper = std::thread::Builder::new()
                .spawn(move || {
                    // test-wait: the server says when its first MiB is out; the timeout only ends a failed test
                    if seen.recv_timeout(PATIENCE).is_ok() {
                        flag.0.store(true, Ordering::Relaxed);
                    }
                    let _ = release.send(());
                })
                .unwrap();
            let items: Vec<Value> = ids.iter().map(|id| json!({"url": format!("{base}/{id}.json")})).collect();
            let s = Session::new(crate::Project::default());
            let work = download_work(&s, &json!({"items": items, "folder": folder})).unwrap();
            // One connection, as the single-threaded server and the order these tests rely on need.
            let _connections = with_test_connections(1);
            let installed = rustgis_data::progress::install(Some(stop));
            let done = work();
            drop(installed);
            let _ = helper.join();
            // test-wait: the server says what it sent once the reader is gone; the timeout only ends a failed test
            (done, sent_in_all.recv_timeout(PATIENCE).unwrap_or(usize::MAX))
        }

        /// Cancel acts while a file is arriving, not after it: the run stops as cancelled, and neither
        /// the file nor a temporary one is left.
        #[test]
        fn cancel_stops_a_file_between_chunks_and_leaves_nothing() {
            let folder = std::env::temp_dir().join(format!("rustgis-stac-cancel-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (done, sent) = download_cancelled_in(&["big"], "big", &folder);
            assert_eq!(done.err().as_deref(), Some("cancelled"));
            // The rest of the file was never read: the reader went away with most of it unsent.
            assert!(sent < 32 << 20, "{sent} bytes were sent");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// What the threaded server saw: the most `.tif` files in flight at once, and how many `hold`
        /// files had sent their first bytes.
        #[derive(Default)]
        struct Seen {
            inflight: std::sync::atomic::AtomicUsize,
            most: std::sync::atomic::AtomicUsize,
            held: std::sync::atomic::AtomicUsize,
            release: AtomicBool,
        }

        /// A server that answers each connection on a thread of its own: `<id>.json` items whose `data`
        /// asset is `<id>.tif`, 1 KiB after a short wait, so downloads overlap; a `hold…` file sends a
        /// part, counts itself, and waits for `release`. Stops when dropped.
        fn serve_many(ids: &[&str], seen: Arc<Seen>) -> Server {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let (ids, seen) = (ids.clone(), seen.clone());
                        let _ = std::thread::Builder::new().spawn(move || {
                            let mut buf = [0u8; 4096];
                            let read = s.read(&mut buf).unwrap_or(0);
                            let req = String::from_utf8_lossy(&buf[..read]).to_string();
                            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                            let id = path.trim_start_matches('/').split('.').next().unwrap_or_default().to_string();
                            if !ids.contains(&id) {
                                let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            } else if path.ends_with(".json") {
                                let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                                "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                "assets": {"data": {"href": format!("./{id}.tif"), "type": "image/tiff"}}});
                                let body = item.to_string();
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                            } else {
                                let now = seen.inflight.fetch_add(1, Ordering::SeqCst) + 1;
                                seen.most.fetch_max(now, Ordering::SeqCst);
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n");
                                if id.starts_with("hold") {
                                    let _ = s.write_all(&[7u8; 512]);
                                    let _ = s.flush();
                                    seen.held.fetch_add(1, Ordering::SeqCst);
                                    let until = std::time::Instant::now() + PATIENCE; // test-wait: the test releases it
                                    while !seen.release.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                                        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polls for the test's release; the deadline only ends a failed test
                                    }
                                    let _ = s.write_all(&[7u8; 512]);
                                } else {
                                    std::thread::sleep(std::time::Duration::from_millis(200)); // test-wait: holds each file long enough for downloads to overlap
                                    let _ = s.write_all(&[7u8; 1024]);
                                }
                                seen.inflight.fetch_sub(1, Ordering::SeqCst);
                            }
                        });
                    }
                })
                .unwrap();
            Server { base: format!("http://{addr}"), addr, done }
        }

        /// Restores [`TEST_CONNECTIONS`] on drop so one test cannot leak its override to another.
        struct ResetConnections(Option<usize>);

        impl Drop for ResetConnections {
            fn drop(&mut self) {
                TEST_CONNECTIONS.with(|c| c.set(self.0));
            }
        }

        fn with_test_connections(n: usize) -> ResetConnections {
            ResetConnections(TEST_CONNECTIONS.with(|c| c.replace(Some(n))))
        }

        /// Downloads `ids` from `server` into `folder` on `connections` connections.
        fn download_on(server: &Server, ids: &[&str], folder: &Path, connections: usize) -> Result<Wrote, String> {
            let items: Vec<Value> = ids.iter().map(|id| json!({"url": format!("{}/{id}.json", server.base)})).collect();
            let s = Session::new(crate::Project::default());
            let _connections = with_test_connections(connections);
            download_work(&s, &json!({"items": items, "folder": folder, "list": "m.json"})).unwrap()()
        }

        /// An item reread by address that isn't the one asked for fails, naming the one asked for,
        /// and its file isn't fetched (#4694); what the item doesn't name isn't compared.
        #[test]
        fn a_reread_item_that_is_another_is_not_saved() {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let files = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let fetched = files.clone();
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut buf = [0u8; 4096];
                        let read = s.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..read]).to_string();
                        let path = req.split_whitespace().nth(1).unwrap_or("/");
                        let id = match path {
                            "/padded.json" => " padded ".to_string(),
                            "/long.json" => "a".repeat(2001),
                            _ => "other".to_string(),
                        };
                        let body = if path.ends_with(".json") {
                            json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "collection": "new", "geometry": null,
                                "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                "assets": {"data": {"href": "a.tif", "type": "image/tiff"}}})
                            .to_string()
                        } else {
                            fetched.fetch_add(1, Ordering::Relaxed);
                            "data".to_string()
                        };
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    }
                })
                .unwrap();
            let server = Server { base: format!("http://{addr}"), addr, done };
            let folder = std::env::temp_dir().join(format!("rustgis-stac-reread-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let run_at = |doc: &str, given: Value| {
                let mut item = given;
                item["url"] = json!(format!("{}/{doc}.json", server.base));
                let s = Session::new(crate::Project::default());
                download_work(&s, &json!({"items": [item], "folder": folder})).unwrap()()
            };
            let run = |given: Value| run_at("item", given);
            for (given, why) in [
                (json!({"id": "asked", "collection": "new"}), "asked: its address now gives the item with id 'other', not 'asked'"),
                (json!({"id": "other", "collection": "old"}), "other: its address now gives the item with collection 'new', not 'old'"),
            ] {
                let said = run(given).map(|w| w.answer.to_string()).unwrap_or_else(|e| e);
                assert!(said.contains(why), "{said}");
            }
            for (given, why) in [(json!({"id": 5}), "its id must be text"), (json!({"collection": ["new"]}), "its collection must be text")]
            {
                let said = run(given).map(|w| w.answer.to_string()).unwrap_or_else(|e| e);
                assert!(said.contains(why), "{said}");
            }
            assert_eq!(files.load(Ordering::Relaxed), 0, "no file is fetched for another item");
            // Spaces are part of an id, and one longer than is kept is compared as far as it is.
            for (doc, given) in [
                ("item", json!({"id": "other", "collection": "new"})),
                ("item", json!({"id": " ", "collection": ""})),
                ("item", json!({})),
                ("padded", json!({"id": " padded ", "collection": "new"})),
                ("long", json!({"id": "a".repeat(2001)})),
            ] {
                let wrote = run_at(doc, given).unwrap();
                assert_eq!(wrote.answer["files"].as_array().unwrap().len(), 1, "{doc}: {}", wrote.answer);
            }
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// A public bucket's `s3://` asset is read at its web address, not refused (#4694). The file
        /// is named for the `s3://` address, so a second run keeps it without asking the bucket.
        #[test]
        fn a_public_s3_asset_is_downloaded() {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
            let heard = asked.clone();
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let mut buf = [0u8; 4096];
                        let read = s.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..read]).to_string();
                        let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let body = if path == "/dem.json" {
                            json!({"type": "Feature", "stac_version": "1.0.0", "id": "dem", "geometry": null,
                                "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                "assets": {"data": {"href": "s3://public-dem/tiles/n10.tif", "type": "image/tiff"}}})
                            .to_string()
                        } else {
                            "data".to_string()
                        };
                        if let Ok(mut heard) = heard.lock() {
                            heard.push(path);
                        }
                        let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    }
                })
                .unwrap();
            let server = Server { base: format!("http://{addr}"), addr, done };
            TEST_S3.with_borrow_mut(|s| *s = Some(server.base.clone()));
            let folder = std::env::temp_dir().join(format!("rustgis-stac-s3-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let run = || {
                let s = Session::new(crate::Project::default());
                download_work(&s, &json!({"items": [{"url": format!("{}/dem.json", server.base)}], "folder": folder})).unwrap()()
            };
            let first = run();
            let second = run();
            TEST_S3.with_borrow_mut(|s| *s = None);
            let (first, second) = (first.unwrap(), second.unwrap());
            assert_eq!(first.answer["downloaded"], 1);
            assert_eq!(second.answer["reused"], 1);
            let saved = PathBuf::from(first.answer["files"][0].as_str().unwrap());
            assert_eq!(std::fs::read(&saved).unwrap(), b"data");
            let files = asked.lock().unwrap().iter().filter(|p| p.ends_with(".tif")).cloned().collect::<Vec<_>>();
            assert_eq!(files, ["/public-dem.s3.amazonaws.com/tiles/n10.tif"], "asked for once");
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// A connection given a public bucket, at an endpoint of its own, doesn't decide where an
        /// item given whole may read its `s3://` asset from: it is judged by the public address.
        #[test]
        fn a_connections_endpoint_does_not_judge_a_public_s3_asset() {
            // Connecting signs the whole process out of what it read, so this runs in its own.
            if crate::tests::isolate_process_test(
                "cmd::stac_download::desktop::tests::a_connections_endpoint_does_not_judge_a_public_s3_asset",
            ) {
                return;
            }
            let bucket = "stac-download-endpoint";
            s3::connect(s3::Connection {
                name: bucket.into(),
                endpoint: Some("http://127.0.0.1:9".into()),
                region: "us-east-1".into(),
                buckets: vec![bucket.into()],
                credentials: None,
            })
            .unwrap();
            TEST_S3.with_borrow_mut(|s| *s = Some("http://127.0.0.1:9".into()));
            let folder = std::env::temp_dir().join(format!("rustgis-stac-s3-endpoint-{}", std::process::id()));
            let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": "dem", "geometry": null,
                "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                "assets": {"data": {"href": format!("s3://{bucket}/n10.tif"), "type": "image/tiff"}}});
            let s = Session::new(crate::Project::default());
            let done = download_work(&s, &json!({"items": [item], "folder": folder})).unwrap()();
            TEST_S3.with_borrow_mut(|s| *s = None);
            s3::disconnect(bucket);
            let _ = std::fs::remove_dir_all(&folder);
            // The item passed its check and got to the public address, here the stand-in for it,
            // which an item given whole may not read for being local.
            let error = done.err().unwrap_or_default();
            assert!(error.contains(&format!("{bucket}.s3.amazonaws.com")), "{error}");
        }

        /// Several files arrive at once, and the answer, the files and the list are those of one
        /// connection, in the order of the items.
        #[test]
        fn files_download_on_several_connections_with_the_answer_of_one() {
            let ids = ["t0", "t1", "t2", "t3", "t4", "t5", "t6", "t7"];
            let (one, four) = (Arc::new(Seen::default()), Arc::new(Seen::default()));
            let base = std::env::temp_dir().join(format!("rustgis-stac-par-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);
            let (a, b) = (base.join("one"), base.join("four"));
            let (server_one, server_four) = (serve_many(&ids, one.clone()), serve_many(&ids, four.clone()));
            let first = download_on(&server_one, &ids, &a, 1).unwrap();
            let second = download_on(&server_four, &ids, &b, 4).unwrap();
            assert_eq!(one.most.load(Ordering::SeqCst), 1, "one connection fetches one file at a time");
            let most = four.most.load(Ordering::SeqCst);
            assert!((2..=4).contains(&most), "{most} files were in flight at once");
            // A file's name ends in a digest of its address (the two servers differ), so the items are
            // told by the id in front, and the files by their place.
            let files = |w: &Wrote| -> Vec<PathBuf> {
                w.answer["files"].as_array().unwrap().iter().map(|f| PathBuf::from(f.as_str().unwrap())).collect()
            };
            let id_of = |p: &PathBuf| p.file_name().unwrap().to_string_lossy().split('_').next().unwrap_or_default().to_string();
            let (fa, fb) = (files(&first), files(&second));
            assert_eq!(fa.iter().map(id_of).collect::<Vec<_>>(), ids, "the order of the items");
            assert_eq!(fb.iter().map(id_of).collect::<Vec<_>>(), ids, "the order of the items");
            assert_eq!(first.answer["downloaded"], second.answer["downloaded"]);
            for (x, y) in fa.iter().zip(&fb) {
                assert_eq!(std::fs::read(x).unwrap(), std::fs::read(y).unwrap(), "{}", x.display());
            }
            let order = |dir: &Path| -> Vec<String> {
                let list: Value = serde_json::from_slice(&std::fs::read(dir.join("m.json")).unwrap()).unwrap();
                list["features"].as_array().unwrap().iter().map(|f| f["id"].as_str().unwrap().to_string()).collect()
            };
            assert_eq!(order(&a), order(&b));
            assert!(left(&b).iter().all(|n| !n.ends_with(".part")), "{:?}", left(&b));
            let _ = std::fs::remove_dir_all(&base);
        }

        /// Cancel with several files arriving takes every one of them away, and a file left by none.
        #[test]
        fn cancel_with_several_files_arriving_leaves_nothing() {
            let ids = ["hold0", "hold1", "hold2", "hold3"];
            let seen = Arc::new(Seen::default());
            let server = serve_many(&ids, seen.clone());
            let folder = std::env::temp_dir().join(format!("rustgis-stac-par-cancel-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let stop = Arc::new(Stop::default());
            let (flag, watch) = (stop.clone(), seen.clone());
            let helper = std::thread::Builder::new()
                .spawn(move || {
                    // test-wait: two files have begun, so they are in flight together; the timeout only ends a failed test
                    let until = std::time::Instant::now() + PATIENCE;
                    while watch.held.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < until {
                        std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: polls until two files have begun; the deadline only ends a failed test
                    }
                    flag.0.store(true, Ordering::Relaxed);
                    watch.release.store(true, Ordering::SeqCst);
                })
                .unwrap();
            let installed = rustgis_data::progress::install(Some(stop));
            let done = download_on(&server, &ids, &folder, 4);
            drop(installed);
            let _ = helper.join();
            assert!(seen.held.load(Ordering::SeqCst) >= 2, "two files were in flight together");
            assert_eq!(done.err().as_deref(), Some("cancelled"));
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// Spawned download workers inherit the calling thread's request context (`still`): both
        /// scope marks (such as `held_still`, restricting requests to the internet) and revocation.
        #[test]
        fn workers_inherit_request_context_marks_and_liveness() {
            let ids = ["c0", "c1", "c2", "c3"];
            let seen = Arc::new(Seen::default());
            let server = serve_many(&ids, seen.clone());
            let folder = std::env::temp_dir().join(format!("rustgis-stac-par-still-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            // A revoked context stops every worker before it contacts the server.
            let revoked = cache::with_still(Arc::new(|| false), || download_on(&server, &ids, &folder, 4));
            assert!(revoked.is_err(), "revoked context must fail all items");
            assert_eq!(seen.most.load(Ordering::SeqCst), 0, "revoked context must not download on any worker");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            // A held context (`held_still`) blocks loopback on every worker, not just the caller.
            let held =
                cache::with_still(rustgis_data::source::remote::held_still(Arc::new(|| true)), || download_on(&server, &ids, &folder, 4));
            assert!(held.is_err(), "held context must refuse loopback on every worker");
            assert_eq!(seen.most.load(Ordering::SeqCst), 0, "held context must not reach loopback on any worker");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// When two ticked items name the same asset and the later item publishes first, the file
        /// still counts as downloaded (not reused) and is removed if the run is cancelled.
        #[test]
        fn duplicate_address_items_in_parallel_count_as_downloaded_and_clean_up_on_cancel() {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let second_published = Arc::new(AtomicBool::new(false));
            let first_sent = Arc::new(AtomicBool::new(false));
            let hold_started = Arc::new(AtomicBool::new(false));
            let hold_release = Arc::new(AtomicBool::new(false));
            let (pub_srv, first_srv, hold_s, hold_r) =
                (second_published.clone(), first_sent.clone(), hold_started.clone(), hold_release.clone());
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let (pub_srv, first_srv, hold_s, hold_r) = (pub_srv.clone(), first_srv.clone(), hold_s.clone(), hold_r.clone());
                        let _ = std::thread::Builder::new().spawn(move || {
                            let mut buf = [0u8; 4096];
                            let read = s.read(&mut buf).unwrap_or(0);
                            let req = String::from_utf8_lossy(&buf[..read]).to_string();
                            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                            if path == "/first.json" {
                                // Wait until the second item has finished fetching `same.tif`, then
                                // pause briefly so it publishes before `first.json` resolves.
                                let until = std::time::Instant::now() + PATIENCE; // test-wait: waits for second item to fetch same.tif
                                while !pub_srv.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                                    std::thread::sleep(Duration::from_millis(5)); // test-wait: polls until second item fetched same.tif
                                }
                                std::thread::sleep(Duration::from_millis(50)); // test-wait: lets second item publish before first checks claims
                                let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": "same", "geometry": null,
                                    "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                    "assets": {"data": {"href": "./same.tif", "type": "image/tiff"}}});
                                let body = item.to_string();
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                                first_srv.store(true, Ordering::SeqCst);
                            } else if path == "/second.json" {
                                let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": "same", "geometry": null,
                                    "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                    "assets": {"data": {"href": "./same.tif", "type": "image/tiff"}}});
                                let body = item.to_string();
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                            } else if path == "/same.tif" {
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n");
                                let _ = s.write_all(&[9u8; 1024]);
                                let _ = s.flush();
                                pub_srv.store(true, Ordering::SeqCst);
                            } else if path == "/hold.json" {
                                let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": "hold", "geometry": null,
                                    "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                    "assets": {"data": {"href": "./hold.tif", "type": "image/tiff"}}});
                                let body = item.to_string();
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                            } else if path == "/hold.tif" {
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 1024\r\nConnection: close\r\n\r\n");
                                let _ = s.write_all(&[7u8; 512]);
                                let _ = s.flush();
                                hold_s.store(true, Ordering::SeqCst);
                                let until = std::time::Instant::now() + PATIENCE; // test-wait: waits for test to cancel and release
                                while !hold_r.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                                    std::thread::sleep(Duration::from_millis(10)); // test-wait: polls for test release
                                }
                                let _ = s.write_all(&[7u8; 512]);
                            }
                        });
                    }
                })
                .unwrap();
            let server = Server { base: format!("http://{addr}"), addr, done };
            let base = std::env::temp_dir().join(format!("rustgis-stac-par-dup-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);

            // 1) Normal completion: item 1 publishes first, item 0 reuses it, yet answer matches serial.
            let done_dir = base.join("done");
            let wrote = download_on(&server, &["first", "second"], &done_dir, 4).unwrap();
            assert_eq!(wrote.answer["downloaded"], 1, "{}", wrote.answer);
            assert_eq!(wrote.answer["reused"], 0, "{}", wrote.answer);
            assert_eq!(wrote.answer["files"].as_array().unwrap().len(), 1);
            assert!(!wrote.notes.texts().any(|t| t.contains("already been downloaded")));

            // 2) Cancel after both duplicate items finished: the published file is cleaned up.
            second_published.store(false, Ordering::SeqCst);
            first_sent.store(false, Ordering::SeqCst);
            hold_started.store(false, Ordering::SeqCst);
            hold_release.store(false, Ordering::SeqCst);
            let cancel_dir = base.join("cancel");
            let stop = Arc::new(Stop::default());
            let (flag, fs, hs, hr) = (stop.clone(), first_sent.clone(), hold_started.clone(), hold_release.clone());
            let helper = std::thread::Builder::new()
                .spawn(move || {
                    let until = std::time::Instant::now() + PATIENCE; // test-wait: waits for both duplicates and hold to start
                    while !(fs.load(Ordering::SeqCst) && hs.load(Ordering::SeqCst)) && std::time::Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(10)); // test-wait: polls until duplicate items finished and hold started
                    }
                    std::thread::sleep(Duration::from_millis(50)); // test-wait: lets first item finish claiming before cancel
                    flag.0.store(true, Ordering::Relaxed);
                    hr.store(true, Ordering::SeqCst);
                })
                .unwrap();
            let installed = rustgis_data::progress::install(Some(stop));
            let res = download_on(&server, &["first", "second", "hold"], &cancel_dir, 4);
            drop(installed);
            let _ = helper.join();
            assert_eq!(res.err().as_deref(), Some("cancelled"));
            assert!(left(&cancel_dir).is_empty(), "{:?}", left(&cancel_dir));
            let _ = std::fs::remove_dir_all(&base);
        }

        /// A 429 with a short `Retry-After` is waited for once and retried; a wait past
        /// the 30 s limit fails at once without a second request; Cancel stops the wait promptly.
        #[test]
        fn retry_after_waits_once_skips_long_waits_and_honors_cancel() {
            use std::sync::atomic::AtomicUsize;
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let done = Arc::new(AtomicBool::new(false));
            let stopped = done.clone();
            let short_hits = Arc::new(AtomicUsize::new(0));
            let long_hits = Arc::new(AtomicUsize::new(0));
            let cancel_hits = Arc::new(AtomicUsize::new(0));
            let (sh, lh, ch) = (short_hits.clone(), long_hits.clone(), cancel_hits.clone());
            std::thread::Builder::new()
                .spawn(move || {
                    for stream in listener.incoming() {
                        let Ok(mut s) = stream else { continue };
                        if stopped.load(Ordering::Relaxed) {
                            return;
                        }
                        let (sh, lh, ch) = (sh.clone(), lh.clone(), ch.clone());
                        let _ = std::thread::Builder::new().spawn(move || {
                            let mut buf = [0u8; 4096];
                            let read = s.read(&mut buf).unwrap_or(0);
                            let req = String::from_utf8_lossy(&buf[..read]).to_string();
                            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                            let id = path.trim_start_matches('/').split('.').next().unwrap_or_default().to_string();
                            if path.ends_with(".json") {
                                let item = json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null,
                                    "properties": {"datetime": "2025-01-01T00:00:00Z"}, "links": [],
                                    "assets": {"data": {"href": format!("./{id}.tif"), "type": "image/tiff"}}});
                                let body = item.to_string();
                                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                            } else if id == "short" {
                                if sh.fetch_add(1, Ordering::SeqCst) == 0 {
                                    let _ = write!(
                                        s,
                                        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                    );
                                } else {
                                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 64\r\nConnection: close\r\n\r\n");
                                    let _ = s.write_all(&[5u8; 64]);
                                }
                            } else if id == "long" {
                                lh.fetch_add(1, Ordering::SeqCst);
                                let _ = write!(
                                    s,
                                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 60\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                            } else if id == "waitcancel" {
                                ch.fetch_add(1, Ordering::SeqCst);
                                let _ = write!(
                                    s,
                                    "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 20\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                );
                            }
                        });
                    }
                })
                .unwrap();
            let server = Server { base: format!("http://{addr}"), addr, done };
            let base = std::env::temp_dir().join(format!("rustgis-stac-par-retry-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&base);

            // 1) Short 429 wait (1 s): retried once and succeeds.
            let ok = download_on(&server, &["short"], &base.join("short"), 1).unwrap();
            assert_eq!(short_hits.load(Ordering::SeqCst), 2);
            assert_eq!(ok.answer["downloaded"], 1);

            // 2) Wait longer than the limit (60 s > 30 s): fails immediately with no retry.
            let started = std::time::Instant::now();
            let err = download_on(&server, &["long"], &base.join("long"), 1);
            assert!(err.is_err());
            assert_eq!(long_hits.load(Ordering::SeqCst), 1);
            assert!(started.elapsed() < Duration::from_secs(5), "long wait should not sleep: {:?}", started.elapsed());

            // 3) Cancel during a 20 s wait stops promptly without retrying.
            let stop = Arc::new(Stop::default());
            let (flag, hits) = (stop.clone(), cancel_hits.clone());
            let helper = std::thread::Builder::new()
                .spawn(move || {
                    let until = std::time::Instant::now() + PATIENCE; // test-wait: waits for first 429 request
                    while hits.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(10)); // test-wait: polls until 429 sent
                    }
                    std::thread::sleep(Duration::from_millis(50)); // test-wait: lets worker enter wait loop
                    flag.0.store(true, Ordering::Relaxed);
                })
                .unwrap();
            let started = std::time::Instant::now();
            let installed = rustgis_data::progress::install(Some(stop));
            let res = download_on(&server, &["waitcancel"], &base.join("cancel"), 1);
            drop(installed);
            let _ = helper.join();
            assert_eq!(res.err().as_deref(), Some("cancelled"));
            assert_eq!(cancel_hits.load(Ordering::SeqCst), 1);
            assert!(started.elapsed() < Duration::from_secs(5), "cancel during wait took {:?}", started.elapsed());
            let _ = std::fs::remove_dir_all(&base);
        }

        /// A cancel during the last file ends the run as cancelled and keeps nothing (a regression check: the
        /// run's next step looked at Cancel before this change too).
        #[test]
        fn cancel_in_the_last_file_cancels_the_run() {
            let folder = std::env::temp_dir().join(format!("rustgis-stac-cancel-last-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (done, sent) = download_cancelled_in(&["first", "last"], "last", &folder);
            assert_eq!(done.err().as_deref(), Some("cancelled"));
            assert!(sent < 32 << 20, "{sent} bytes were sent");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// On Unix, a file is created owner-only while it arrives (without a post-open chmod race)
        /// and keeps that owner-only mode once renamed into place.
        #[cfg(unix)]
        #[test]
        fn a_file_is_private_while_it_arrives_and_once_kept() {
            use std::os::unix::fs::PermissionsExt;
            let folder = std::env::temp_dir().join(format!("rustgis-stac-private-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (reached, seen) = mpsc::channel();
            let (release, go) = mpsc::channel();
            let (sent, _) = mpsc::channel();
            let server = serve(&["big"], "big", reached, go, sent);
            let looked = folder.clone();
            let modes = std::thread::Builder::new()
                .spawn(move || {
                    // test-wait: the server says when its first MiB is out; the timeout only ends a failed test
                    let _ = seen.recv_timeout(PATIENCE);
                    let modes: Vec<u32> = std::fs::read_dir(&looked)
                        .map(|d| {
                            d.filter_map(|e| e.ok()).filter_map(|e| e.metadata().ok()).map(|m| m.permissions().mode() & 0o777).collect()
                        })
                        .unwrap_or_default();
                    let _ = release.send(());
                    modes
                })
                .unwrap();
            let s = Session::new(crate::Project::default());
            let items = json!([{"url": format!("{}/big.json", server.base)}]);
            let done = download_work(&s, &json!({"items": items, "folder": folder})).unwrap()().unwrap();
            let modes = modes.join().unwrap();
            assert_eq!(modes.len(), 1, "{modes:?}");
            assert_eq!(modes[0] & 0o077, 0, "the file was open to others while it arrived: {:o}", modes[0]);
            let kept = done.answer["files"][0].as_str().unwrap().to_string();
            let kept_mode = std::fs::metadata(&kept).unwrap().permissions().mode() & 0o777;
            assert_eq!(kept_mode & 0o077, 0, "the kept file was open to others: {kept_mode:o}");
            let _ = std::fs::remove_dir_all(&folder);
        }

        /// A file past the most one takes is refused, saying so and which item it is, before any of it is
        /// written; the item with a small file is saved.
        #[test]
        fn a_file_past_the_most_one_takes_is_named_and_refused() {
            let folder = std::env::temp_dir().join(format!("rustgis-stac-huge-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let (reached, _) = mpsc::channel();
            let (_, go) = mpsc::channel();
            let (sent, _) = mpsc::channel();
            let server = serve(&["huge", "small"], "", reached, go, sent);
            let s = Session::new(crate::Project::default());
            let run = |ids: &[&str]| {
                let items: Vec<Value> = ids.iter().map(|id| json!({"url": format!("{}/{id}.json", server.base)})).collect();
                download_work(&s, &json!({"items": items, "folder": folder})).unwrap()()
            };
            let why = run(&["huge"]).err().expect("a file past the cap was kept");
            assert!(why.contains("huge: its data asset is larger than 16 GiB, the most one file takes"), "{why}");
            assert!(left(&folder).is_empty(), "{:?}", left(&folder));
            // With another item the run goes on and says which one it left.
            let done = run(&["huge", "small"]).unwrap();
            assert_eq!(done.answer["downloaded"], 1, "{:?}", done.answer);
            assert_eq!(done.answer["failed"], 1, "{:?}", done.answer);
            assert!(done.notes.iter().any(|n| n.text.contains("huge: its data asset is larger than 16 GiB")));
            let _ = std::fs::remove_dir_all(&folder);
        }

        #[test]
        fn names_stay_inside_the_folder_and_tell_items_apart() {
            // The readable part, and the sixteen hex digits of the address between it and the extension.
            let parts = |id: &str, href: &str, media: &str| {
                let (name, cut) = file_name(id, href, media);
                assert!(!cut, "{name}");
                let (stem, extension) = name.rsplit_once('.').unwrap();
                let (stem, digest) = stem.rsplit_once('_').unwrap();
                assert!(digest.len() == 16 && digest.chars().all(|c| c.is_ascii_hexdigit()), "{name}");
                format!("{stem}.{extension}")
            };
            assert_eq!(parts("T1", "https://x.org/a/B04.tif?sig=1", ""), "T1_B04.tif");
            assert_eq!(parts("N123E456", "https://x.org/N123E456_dem.tif", ""), "N123E456_dem.tif");
            assert_eq!(parts("1", "https://x.org/10m.tif", ""), "1_10m.tif");
            assert_eq!(parts("../..", "https://x.org/..", "image/tiff; application=geotiff"), "asset.tif");
            assert_eq!(parts("con", "https://x.org/con", ""), "_con.dat");
            // One id and file name from two places (two collections) are two files.
            assert_ne!(file_name("T1", "https://x.org/a/B04.tif", "").0, file_name("T1", "https://x.org/b/B04.tif", "").0);
            // A login-bound address keeps the same file name across activations and matches plain.
            let b1 = rustgis_data::login_address::bind("0123456789abcdef", "https://x.org", "https://x.org/a/B04.tif").unwrap();
            let b2 = rustgis_data::login_address::bind("fedcba9876543210", "https://x.org", "https://x.org/a/B04.tif").unwrap();
            assert_eq!(file_name("T1", &b1, "").0, file_name("T1", "https://x.org/a/B04.tif", "").0);
            assert_eq!(file_name("T1", &b1, "").0, file_name("T1", &b2, "").0);
            // A long stem is cut, the id before it kept whole.
            let stem = "s".repeat(300);
            let (long, cut) = file_name("item-7", &format!("https://x.org/{stem}.tif"), "");
            assert!(cut && long.starts_with("item-7_sss") && long.len() == MAX_NAME + 21, "{long}");
            // The limit is in bytes, and falls between characters.
            let (wide, cut) = file_name(&"é".repeat(200), "https://x.org/b.tif", "");
            assert!(cut && wide.len() <= MAX_NAME + 21, "{wide}");
            for (name, _) in [file_name("a\\b:c", "https://x.org/%2e%2e%5cq.tif", ""), file_name("", "", "")] {
                assert!(!name.contains(['/', '\\', ':']), "{name}");
            }
        }

        /// An anonymous read, however it is written, can't be given a connection: the work refuses it as
        /// `open_login` does, before it looks for the connection.
        #[test]
        fn a_connection_with_an_anonymous_read_is_refused_by_the_work_too() {
            let s = Session::new(crate::Project::default());
            for anonymous in [json!(true), json!("true"), json!("yes"), json!(1)] {
                let p = json!({"items": [{"url": "http://127.0.0.1:9/a.json"}], "folder": "unused", "connection": "c1", "anonymous": anonymous});
                let why = download_work(&s, &p).err().expect("an anonymous read took a connection");
                assert!(why.contains("can't both be given"), "{anonymous}: {why}");
            }
            for unreadable in [json!(2), json!("maybe")] {
                let p = json!({"items": [{"url": "http://127.0.0.1:9/a.json"}], "folder": "unused", "connection": "c1", "anonymous": unreadable});
                let why = download_work(&s, &p).err().expect("an unreadable anonymous flag took a connection");
                assert!(why.contains("anonymous must be true or false"), "{unreadable}: {why}");
            }
        }

        /// A GeoTIFF named `.cog` or `.geotiff` is saved as `.tif`, which the mosaic takes (#5183).
        #[test]
        fn a_geotiff_under_another_extension_is_saved_as_tif() {
            for href in ["https://x.org/t.cog", "https://x.org/t.GeoTIFF?sig=1", "https://x.org/t.gtiff"] {
                for media in ["image/tiff; application=geotiff", "application/octet-stream", ""] {
                    let (name, _) = super::file_name("t", href, media);
                    assert!(name.starts_with("t_") && name.ends_with(".tif"), "{href} {media}: {name}");
                }
            }
            // A type that says it is something else keeps the address's extension.
            assert!(super::file_name("t", "https://x.org/t.cog", "application/json").0.ends_with(".cog"));
            assert!(super::file_name("t", "https://x.org/t.cog", "application/json; profile=geotiff").0.ends_with(".cog"));
            assert!(super::file_name("t", "https://x.org/t.tiff", "").0.ends_with(".tiff"));
        }

        #[test]
        fn a_point_cloud_is_named_by_its_type_when_its_address_isnt() {
            let ext = |href: &str, media: &str| super::file_name("t", href, media).0.rsplit_once('.').map(|(_, e)| e.to_string());
            assert_eq!(ext("https://x.org/t.bin", "application/vnd.las").as_deref(), Some("las"));
            assert_eq!(ext("https://x.org/t.bin", "application/vnd.laszip+copc").as_deref(), Some("laz"));
            assert_eq!(ext("https://x.org/t", "application/vnd.las").as_deref(), Some("las"));
            assert_eq!(ext("https://x.org/t.LAZ", "application/vnd.las").as_deref(), Some("LAZ"));
            assert_eq!(ext("https://x.org/t.copc.laz", "application/vnd.laszip+copc").as_deref(), Some("laz"));
            assert_eq!(ext("https://x.org/t.bin", "application/octet-stream").as_deref(), Some("bin"));
            assert_eq!(ext("https://x.org/t", "image/tiff").as_deref(), Some("tif"));
        }

        #[test]
        fn web_href_accepts_upper_case_and_login_bound_schemes() {
            assert!(is_web_href("https://example.org/a.tif"));
            assert!(is_web_href("HTTP://example.org/a.tif"));
            let bound = rustgis_data::login_address::bind("0123456789abcdef", "https://example.org", "HTTPS://example.org/a.tif").unwrap();
            assert!(is_web_href(&bound));
            assert!(!is_web_href("s3://bucket/a.tif"));
            assert!(!is_web_href("rustgis-login:0123456789abcdef:19:https://example.org:s3://bucket/a.tif"));
        }

        #[test]
        fn asset_ceiling_never_widens_forbidden_origin_reach() {
            let local_url = "http://127.0.0.1/asset.tif";
            assert_eq!(asset_ceiling(Reach::Forbidden, local_url), Reach::Forbidden);
            assert_eq!(asset_ceiling(Reach::Public, local_url), Reach::Public);
            assert_eq!(asset_ceiling(Reach::Local, local_url), Reach::Local);
        }

        /// An entry as `list_entry` writes one: a STAC item with an asset at an address.
        fn entry(id: &str, file: &str) -> Value {
            json!({"type": "Feature", "stac_version": "1.0.0", "id": id, "geometry": null, "properties": {"datetime": null}, "links": [], "assets": {"data": {"href": file}}})
        }

        /// A folder of its own, removed when dropped.
        struct Folder(PathBuf);

        impl Folder {
            fn new(test: &str) -> Self {
                let path = std::env::temp_dir().join(format!("rustgis-stac-list-{}-{test}", std::process::id()));
                let _ = std::fs::remove_dir_all(&path);
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }
        }

        impl Drop for Folder {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        /// Only a FeatureCollection of STAC items with an asset at an address is a list this
        /// replaces: features with an empty `assets`, or no `stac_version`, aren't (#4766).
        #[test]
        fn only_a_list_of_stac_items_is_taken_as_a_list() {
            let item = entry("a", "a.tif");
            assert!(is_a_list(&json!({"type": "FeatureCollection", "features": [item.clone()]})));
            let mut empty = item.clone();
            empty["assets"] = json!({});
            let mut unaddressed = item.clone();
            unaddressed["assets"] = json!({"data": {"title": "no href"}});
            let mut plain = item;
            plain.as_object_mut().unwrap().remove("stac_version");
            for feature in [empty, unaddressed, plain] {
                assert!(!is_a_list(&json!({"type": "FeatureCollection", "features": [feature]})), "{feature}");
            }
        }

        /// A list isn't saved through a link, nor over a downloaded file whose name differs only in
        /// case, nor past what its reader reads back (#4766).
        #[test]
        fn a_list_is_not_saved_through_a_link_over_a_file_or_past_its_reader() {
            let dir = Folder::new("refused");
            let why =
                write_list(&dir.0, "A.TIF", &[dir.0.join("a.tif").display().to_string()], vec![entry("a", "a.tif")], None).unwrap_err();
            assert!(why.contains("the name of a downloaded file"), "{why}");
            // Past 64 MiB of items.
            let huge: Vec<Value> = (0..40)
                .map(|i| {
                    let mut e = entry(&format!("i{i}"), "a.tif");
                    e["properties"]["note"] = json!("x".repeat(2 << 20));
                    e
                })
                .collect();
            let why = write_list(&dir.0, "big.json", &[], huge, None).unwrap_err();
            assert!(why.contains("more than the 64 MB it is read back at") && !dir.0.join("big.json").exists(), "{why}");
            // A link at the list's name.
            #[cfg(unix)]
            {
                let elsewhere = Folder::new("refused-target");
                std::fs::write(elsewhere.0.join("t.json"), "{}").unwrap();
                std::os::unix::fs::symlink(elsewhere.0.join("t.json"), dir.0.join("linked.json")).unwrap();
                let why = write_list(&dir.0, "linked.json", &[], vec![entry("a", "a.tif")], None).unwrap_err();
                assert!(why.contains("is a link"), "{why}");
            }
        }

        /// A new list isn't saved over a file made at its name meanwhile; an earlier list is replaced
        /// only while it is the one read (#4795).
        #[test]
        fn a_list_is_saved_only_where_it_was_looked_for() {
            let dir = Folder::new("race");
            let (path, replaced) = write_list(&dir.0, "m.json", &[], vec![entry("a", "a.tif")], None).unwrap();
            assert!(!replaced && std::path::Path::new(&path).is_file());
            let (_, replaced) =
                write_list(&dir.0, "m.json", &[], vec![entry("b", "b.tif")], first_look(&dir.0.join("m.json")).unwrap()).unwrap();
            assert!(replaced);
            // Compact: one line.
            assert!(!std::fs::read_to_string(dir.0.join("m.json")).unwrap().contains('\n'));
            // A list made at the name while the files were fetched isn't replaced, though it is a list.
            let first = first_look(&dir.0.join("late.json")).unwrap();
            assert!(first.is_none());
            write_list(&dir.0, "late.json", &[], vec![entry("c", "c.tif")], None).unwrap();
            let why = write_list(&dir.0, "late.json", &[], vec![entry("d", "d.tif")], first).unwrap_err();
            assert!(why.contains("changed while the files were fetched"), "{why}");
            assert!(std::fs::read_to_string(dir.0.join("late.json")).unwrap().contains("\"c\""));
            // A new list is installed without replacing: a file made at its name after the look is
            // refused, not overwritten.
            std::fs::write(dir.0.join("n.json"), "mine").unwrap();
            let staged = rustgis_data::io::stage_streamed_new(&dir.0.join("n.json"), None, |_| Ok::<(), std::io::Error>(()));
            assert_eq!(staged.err().map(|e| e.kind()), Some(std::io::ErrorKind::AlreadyExists));
            assert_eq!(std::fs::read_to_string(dir.0.join("n.json")).unwrap(), "mine");
        }

        /// A file another run reused isn't removed when the run that made it is taken back (#4795).
        #[test]
        fn a_file_another_run_reused_stays_when_its_maker_is_taken_back() {
            let dir = Folder::new("claims");
            let (mine, theirs) = (dir.0.join("mine.tif"), dir.0.join("theirs.tif"));
            let publish = |path: &Path, text: &str| {
                let staged = dir.0.join("asset.part");
                std::fs::write(&staged, text).unwrap();
                assert!(matches!(claims::publish(&staged, path), Ok(claims::Published::Made)));
            };
            publish(&mine, "a");
            publish(&theirs, "b");
            let claim = claims::Claim::take(&theirs).unwrap().unwrap();
            assert!(claims::Claim::take(&dir.0.join("absent.tif")).unwrap().is_none());
            drop(Made { files: vec![mine.clone(), theirs.clone()], folders: Vec::new() });
            assert!(!mine.exists() && theirs.exists(), "the claimed file stays");
            drop(claim);
            // A second cleanup no longer has the maker's marker and must leave the file alone.
            claims::finish(&theirs, true);
            assert!(theirs.exists());
            std::fs::remove_file(&theirs).unwrap();
            // A claim given up before the maker cancels lets that maker take its file back.
            publish(&theirs, "b");
            let claim = claims::Claim::take(&theirs).unwrap().unwrap();
            drop(claim);
            drop(Made { files: vec![theirs.clone()], folders: Vec::new() });
            assert!(!theirs.exists());
            // A claim kept on a file since deleted is forgotten: a file made there next is its maker's.
            std::fs::write(&theirs, "b").unwrap();
            claims::Claim::take(&theirs).unwrap().unwrap().keep();
            std::fs::remove_file(&theirs).unwrap();
            assert!(claims::Claim::take(&theirs).unwrap().is_none());
            publish(&theirs, "c");
            drop(Made { files: vec![theirs.clone()], folders: Vec::new() });
            assert!(!theirs.exists());
            // Its maker taken back, then the run that reused it: it stays, as a run other than its
            // maker may have listed it, and nothing here is removed through a path it didn't make.
            let orphaned = dir.0.join("orphaned.tif");
            publish(&orphaned, "o");
            let reused = claims::Claim::take(&orphaned).unwrap().unwrap();
            drop(Made { files: vec![orphaned.clone()], folders: Vec::new() });
            drop(reused);
            assert!(orphaned.exists());
            // A claim on a file made again since isn't the new file's: A's claim, then X deleted and
            // made again by B, reused by C. A taken back changes nothing of C's, and B taken back
            // leaves what C's finished list names.
            let again = dir.0.join("again.tif");
            std::fs::write(&again, "1").unwrap();
            let a = claims::Claim::take(&again).unwrap().unwrap();
            std::fs::remove_file(&again).unwrap();
            assert!(claims::Claim::take(&again).unwrap().is_none());
            publish(&again, "2");
            let c = claims::Claim::take(&again).unwrap().unwrap();
            drop(a);
            c.keep();
            drop(Made { files: vec![again.clone()], folders: Vec::new() });
            assert!(again.exists(), "named by a finished run's list");
            // One file reached by two spellings of its folder is one claim.
            let spelled = dir.0.join("spelled.tif");
            publish(&spelled, "s");
            std::fs::create_dir_all(dir.0.join("sub")).unwrap();
            let other = dir.0.join("sub").join("..").join("spelled.tif");
            let (one, two) = (claims::Claim::take(&spelled).unwrap().unwrap(), claims::Claim::take(&other).unwrap().unwrap());
            two.keep();
            drop(Made { files: vec![spelled.clone()], folders: Vec::new() });
            drop(one);
            assert!(spelled.exists(), "kept through the other spelling");
            // A download put in place only where nothing is: one made there meanwhile is used, kept.
            let (first, second) = (dir.0.join("first.part"), dir.0.join("second.part"));
            let target = dir.0.join("fetched.tif");
            std::fs::write(&first, "one").unwrap();
            std::fs::write(&second, "two").unwrap();
            assert!(matches!(claims::publish(&first, &target), Ok(claims::Published::Made)));
            let Ok(claims::Published::Reused(reused)) = claims::publish(&second, &target) else { panic!("not reused") };
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "one");
            assert!(!first.exists() && !second.exists());
            drop(reused);
            claims::finish(&target, false);
            // A run that kept a claim on a file deleted and made again protects the new one.
            let renewed = dir.0.join("renewed.tif");
            std::fs::write(&renewed, "1").unwrap();
            let b = claims::Claim::take(&renewed).unwrap().unwrap();
            std::fs::remove_file(&renewed).unwrap();
            assert!(claims::Claim::take(&renewed).unwrap().is_none());
            publish(&renewed, "2");
            b.keep();
            drop(Made { files: vec![renewed.clone()], folders: Vec::new() });
            assert!(renewed.exists(), "named by B's finished list");
            // One kept (its run finished) stays claimed.
            publish(&theirs, "b");
            claims::Claim::take(&theirs).unwrap().unwrap().keep();
            drop(Made { files: vec![theirs.clone()], folders: Vec::new() });
            assert!(theirs.exists());
        }

        /// Claims on an existing file keep naming the path after an external removal and replacement
        /// published during another fetch, even when the missing path was never taken again.
        #[test]
        fn cancelling_a_replacement_preserves_local_kept_and_live_claims_after_external_removal() {
            let dir = Folder::new("local-claims-replacement");
            for keep in [false, true] {
                let asset = dir.0.join(if keep { "kept.tif" } else { "live.tif" });
                let staged = dir.0.join("tile.part");
                std::fs::write(&asset, "existing").unwrap();
                let claim = claims::Claim::take(&asset).unwrap().unwrap();
                let _live = if keep {
                    claim.keep();
                    None
                } else {
                    Some(claim)
                };

                // A fetch started before the reuse. The maker never saw a missing file
                // through Claim::take, which would have forgotten the old claim.
                std::fs::write(&staged, "replacement").unwrap();
                std::fs::remove_file(&asset).unwrap();
                assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
                claims::finish(&asset, true);
                assert_eq!(std::fs::read(&asset).unwrap(), b"replacement");
            }
        }

        /// An idle v1 marker can still carry a kept path claim while a replacement uses another slot.
        #[test]
        fn cancelling_a_replacement_preserves_an_idle_claim_in_another_slot() {
            let dir = Folder::new("idle-claim-replacement");
            let asset = dir.0.join("tile.tif");
            let staged = dir.0.join("tile.part");
            let idle = dir.0.join(".tile.tif.rustgis-download-0");

            std::fs::create_dir(&idle).unwrap();
            std::fs::write(idle.join("owner"), b"RustGIS stac.download v1\n").unwrap();
            std::fs::File::create_new(idle.join("publishing")).unwrap();
            std::fs::create_dir(idle.join("keep-0123456789abcdef0123456789abcdef")).unwrap();

            // Slot zero is idle but claimed; publication has a free slot available for the replacement.
            std::fs::write(&staged, "replacement").unwrap();
            assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
            claims::finish(&asset, true);

            assert_eq!(std::fs::read(&asset).unwrap(), b"replacement");
        }

        /// Hundreds of completed publications stay available until cancellation retires each claim.
        #[test]
        fn five_hundred_retained_downloads_publish_and_cancel() {
            let dir = Folder::new("many-retained-downloads");
            let staged = dir.0.join("asset.part");
            let mut assets = Vec::with_capacity(500);

            for i in 0..500 {
                let asset = dir.0.join(format!("asset-{i}.tif"));
                std::fs::write(&staged, format!("download-{i}")).unwrap();
                assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)), "asset {i}");
                assets.push(asset);
            }

            for asset in &assets {
                claims::finish(asset, true);
                assert!(!asset.exists(), "cancelled asset remained: {}", asset.display());
            }
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0, "temporary claim entries remained");
        }

        #[test]
        fn an_interrupted_or_competing_publisher_does_not_reserve_the_asset_name() {
            let dir = Folder::new("other-publisher");
            let path = dir.0.join("tile.tif");
            let marker = dir.0.join(".tile.tif.rustgis-download-0");
            std::fs::create_dir(&marker).unwrap();
            std::fs::create_dir(marker.join("pending")).unwrap();
            std::fs::write(marker.join("owner"), "unrelated").unwrap();
            let staged = dir.0.join("maker.part");
            std::fs::write(&staged, "download").unwrap();
            assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
            claims::finish(&path, false);
            claims::Claim::take(&path).unwrap().unwrap().keep();
            assert_eq!(std::fs::read_dir(&marker).unwrap().count(), 2);
            assert_eq!(std::fs::read_to_string(marker.join("owner")).unwrap(), "unrelated");
            assert_eq!(std::fs::read_dir(marker.join("pending")).unwrap().count(), 0);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "download");
        }

        /// Another process can recover a live maker's slot once its file is deleted. A reuse here then
        /// puts its claim in that slot, so the other process's cancellation leaves the file.
        #[test]
        fn a_reuse_claim_follows_a_recovered_slot_even_with_a_local_maker() {
            use std::io::BufRead;
            const CHILD: &str = "RUSTGIS_STAC_RECOVERED_SLOT_CHILD_DIR";
            if let Some(path) = std::env::var_os(CHILD) {
                let dir = PathBuf::from(path);
                let (asset, staged) = (dir.join("tile.tif"), dir.join("child.part"));
                std::fs::write(&staged, "replacement").unwrap();
                assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
                println!("\npublished");
                // The parent closes this pipe once it has kept the file.
                std::io::copy(&mut std::io::stdin(), &mut std::io::sink()).unwrap();
                claims::finish(&asset, true);
                return;
            }

            let dir = Folder::new("recovered-local-slot");
            let asset = dir.0.join("tile.tif");
            let staged = dir.0.join("tile.part");
            std::fs::write(&staged, "first").unwrap();
            assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
            let slot = |i: usize| dir.0.join(format!(".tile.tif.rustgis-download-{i}"));
            // No slot is free, so the child recovers the first idle one: this process's.
            for i in 1..8 {
                std::fs::create_dir(slot(i)).unwrap();
                std::fs::copy(slot(0).join("owner"), slot(i).join("owner")).unwrap();
                std::fs::File::create_new(slot(i).join("publishing")).unwrap();
            }
            let ticket = std::fs::read(slot(0).join("publishing")).unwrap();
            std::fs::remove_file(&asset).unwrap();

            let test = "cmd::stac_download::desktop::tests::a_reuse_claim_follows_a_recovered_slot_even_with_a_local_maker";
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", test, "--nocapture"])
                .env(CHILD, &dir.0)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
            assert!(lines.any(|line| line.unwrap() == "published"), "the child published nothing");
            assert_ne!(std::fs::read(slot(0).join("publishing")).unwrap(), ticket, "the child took another slot");
            claims::Claim::take(&asset).unwrap().unwrap().keep();
            drop(child.stdin.take());
            lines.for_each(drop);
            assert!(child.wait().unwrap().success());
            assert_eq!(std::fs::read(&asset).unwrap(), b"replacement");
        }

        #[test]
        fn a_folder_without_locks_can_keep_downloads_but_a_busy_lock_still_refuses() {
            use std::fs::TryLockError;
            let dir = Folder::new("no-locks");
            let asset = dir.0.join("tile.tif");
            let staged = dir.0.join("tile.part");
            std::fs::write(&staged, "busy").unwrap();
            assert!(claims::publish_with(&staged, &asset, |_| Err(TryLockError::WouldBlock)).is_err());
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
            std::fs::write(&staged, "download").unwrap();
            let published = claims::publish_with(&staged, &asset, |_| Err(TryLockError::Error(std::io::ErrorKind::Unsupported.into())));
            assert!(matches!(published, Ok(claims::Published::Made)));
            claims::finish(&asset, true);
            assert_eq!(std::fs::read(&asset).unwrap(), b"download", "without a lock cancellation cannot safely delete the asset");
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
        }

        #[test]
        fn blocked_cleanup_names_leave_the_download_slots_reusable() {
            let dir = Folder::new("blocked-cleanup");
            let asset = dir.0.join("tile.tif");
            let staged = dir.0.join("tile.part");
            for slot in 0..8 {
                std::fs::write(&staged, "download").unwrap();
                assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
                let lease = dir.0.join(format!(".tile.tif.rustgis-download-{slot}/publishing"));
                let ticket = std::fs::read(&lease).unwrap();
                let id: String = ticket.iter().skip(8).map(|b| format!("{b:02x}")).collect();
                let occupied = dir.0.join(format!(".rustgis-download-{id}.done"));
                std::fs::write(&occupied, "unrelated").unwrap();
                claims::finish(&asset, true);
                assert!(!asset.exists());
                assert_eq!(std::fs::read(&occupied).unwrap(), b"unrelated");
                assert_eq!(std::fs::metadata(lease).unwrap().len(), 0);
            }
            std::fs::write(&staged, "retry").unwrap();
            assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
            claims::finish(&asset, true);
            assert!(!asset.exists());
        }

        #[test]
        fn cancellation_retires_the_marker_as_well_as_the_unclaimed_asset() {
            let dir = Folder::new("cancel-marker");
            let asset = dir.0.join("tile.tif");
            let staged = dir.0.join("tile.part");
            std::fs::write(&staged, "download").unwrap();
            assert!(matches!(claims::publish(&staged, &asset), Ok(claims::Published::Made)));
            claims::finish(&asset, true);
            assert!(!asset.exists());
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 0);
        }

        /// A process can exit between reserving a name and linking its completed download.
        #[test]
        fn abandoned_reservations_do_not_block_a_fresh_download() {
            let dir = Folder::new("abandoned");
            let path = dir.0.join("tile.tif");
            let staged = dir.0.join("maker.part");
            let mut locks = Vec::new();
            for slot in 0..8 {
                let marker = dir.0.join(format!(".tile.tif.rustgis-download-{slot}"));
                std::fs::create_dir(&marker).unwrap();
                let owner = marker.join("owner");
                std::fs::write(&owner, b"RustGIS stac.download v1\n").unwrap();
                let file = std::fs::File::create_new(marker.join("publishing")).unwrap();
                file.try_lock().unwrap();
                locks.push(file);
            }
            std::fs::write(&staged, "busy").unwrap();
            assert!(claims::publish(&staged, &path).is_err());
            assert!(!path.exists());
            drop(locks);
            std::fs::write(&staged, "download").unwrap();
            assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "download");
            claims::finish(&path, true);
            assert!(!path.exists());
        }

        #[test]
        fn an_idle_marker_with_reuse_claims_can_publish_again_without_discarding_them() {
            let dir = Folder::new("idle-claims");
            let path = dir.0.join("tile.tif");
            let staged = dir.0.join("asset.part");
            let mut locks = Vec::new();
            for slot in 0..8 {
                let marker = dir.0.join(format!(".tile.tif.rustgis-download-{slot}"));
                std::fs::create_dir(&marker).unwrap();
                std::fs::write(marker.join("owner"), b"RustGIS stac.download v1\n").unwrap();
                let lease = std::fs::File::create_new(marker.join("publishing")).unwrap();
                lease.try_lock().unwrap();
                std::fs::create_dir(marker.join(format!("keep-{slot:032x}"))).unwrap();
                locks.push(lease);
            }
            std::fs::write(&staged, "busy").unwrap();
            assert!(claims::publish(&staged, &path).is_err());
            // One maker exits. An unfamiliar entry still prevents taking over its slot.
            drop(locks.pop());
            let marker = dir.0.join(".tile.tif.rustgis-download-7");
            let unknown = marker.join("keep-unrelated");
            std::fs::create_dir(&unknown).unwrap();
            std::fs::write(&staged, "unknown").unwrap();
            assert!(claims::publish(&staged, &path).is_err());
            std::fs::remove_dir(unknown).unwrap();

            std::fs::write(&staged, "replacement").unwrap();
            assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
            claims::finish(&path, true);
            assert_eq!(std::fs::read(&path).unwrap(), b"replacement", "a finished list may still name this asset");
            assert!(!marker.exists());
        }

        /// Only a live removal can prevent reuse. A file left by an interrupted cancellation
        /// must not keep a later download from claiming this asset.
        #[test]
        fn an_interrupted_cancellation_allows_reuse_after_the_lock_is_released() {
            let dir = Folder::new("interrupted-cancel");
            let path = dir.0.join("tile.tif");
            let marker = dir.0.join(".tile.tif.rustgis-download-0");
            std::fs::write(&path, "download").unwrap();
            std::fs::create_dir(&marker).unwrap();
            std::fs::write(marker.join("owner"), b"RustGIS stac.download v1\n").unwrap();
            let removing = std::fs::File::open(marker.join("owner")).unwrap();
            removing.try_lock().unwrap();
            std::fs::File::create_new(marker.join("claim")).unwrap();
            assert!(claims::Claim::take(&path).is_err());
            drop(removing);
            claims::Claim::take(&path).unwrap().unwrap().keep();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "download");
        }

        #[test]
        fn a_live_makers_hold_is_not_replaced_after_an_external_deletion() {
            let dir = Folder::new("live-maker");
            let path = dir.0.join("tile.tif");
            let staged = dir.0.join("asset.part");
            std::fs::write(&staged, "first").unwrap();
            assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&staged, "second").unwrap();
            assert!(claims::publish(&staged, &path).is_err());
            assert!(!path.exists() && !staged.exists());
            claims::finish(&path, true);
            std::fs::write(&staged, "retry").unwrap();
            assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
            claims::finish(&path, false);
            assert_eq!(std::fs::read(&path).unwrap(), b"retry");
        }

        #[test]
        fn cancelling_a_deleted_download_preserves_its_replacement_in_another_process() {
            const CHILD: &str = "RUSTGIS_STAC_REPLACEMENT_CHILD_DIR";
            if let Some(dir) = std::env::var_os(CHILD) {
                let dir = PathBuf::from(dir);
                let staged = dir.join("second.part");
                for name in ["free.tif", "full.tif"] {
                    let path = dir.join(name);
                    std::fs::write(&staged, "replacement").unwrap();
                    assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
                    claims::finish(&path, false);
                }
                return;
            }
            let dir = Folder::new("replacement");
            let staged = dir.0.join("first.part");
            for name in ["free.tif", "full.tif"] {
                let path = dir.0.join(name);
                std::fs::write(&staged, "first").unwrap();
                assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
                std::fs::remove_file(path).unwrap();
            }
            // Force recovery for the second asset. Slot zero still belongs to this process.
            for slot in 1..8 {
                let marker = dir.0.join(format!(".full.tif.rustgis-download-{slot}"));
                std::fs::create_dir(&marker).unwrap();
                std::fs::write(marker.join("owner"), b"RustGIS stac.download v1\n").unwrap();
                std::fs::File::create_new(marker.join("publishing")).unwrap();
            }
            let test = "cmd::stac_download::desktop::tests::cancelling_a_deleted_download_preserves_its_replacement_in_another_process";
            let child =
                std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", test]).env(CHILD, &dir.0).output().unwrap();
            assert!(child.status.success(), "{child:?}");
            for name in ["free.tif", "full.tif"] {
                let path = dir.0.join(name);
                claims::finish(&path, true);
                assert_eq!(std::fs::read(path).unwrap(), b"replacement");
            }
        }

        /// A completed reuse in another process keeps both kinds of claim across maker cancellation.
        #[test]
        fn an_asset_reused_in_another_process_survives_maker_cancellation() {
            const CHILD: &str = "RUSTGIS_STAC_CLAIM_REUSE_CHILD_DIR";
            if let Some(path) = std::env::var_os(CHILD) {
                let dir = PathBuf::from(path);
                let existing = claims::Claim::take(&dir.join("existing.tif")).unwrap().unwrap();
                // Withdraw one reuse entirely and give up a duplicate claim on a listed file.
                drop(claims::Claim::take(&dir.join("withdrawn.tif")).unwrap().unwrap());
                drop(claims::Claim::take(&dir.join("existing.tif")).unwrap().unwrap());
                let staged = dir.join("child.part");
                std::fs::File::create_new(&staged).unwrap();
                let Ok(claims::Published::Reused(late)) = claims::publish(&staged, &dir.join("late.tif")) else {
                    panic!("the asset published during the fetch should be reused")
                };
                let entries = vec![entry("existing", "existing.tif"), entry("late", "late.tif")];
                write_list(&dir, "list.json", &[], entries, None).unwrap();
                existing.keep();
                late.keep();
                return;
            }

            let dir = Folder::new("cross-process");
            let mut made = Made::default();
            for name in ["existing.tif", "late.tif", "unshared.tif", "withdrawn.tif"] {
                let staged = dir.0.join("maker.part");
                let path = dir.0.join(name);
                std::fs::write(&staged, name).unwrap();
                assert!(matches!(claims::publish(&staged, &path), Ok(claims::Published::Made)));
                made.files.push(path);
            }
            let test = "cmd::stac_download::desktop::tests::an_asset_reused_in_another_process_survives_maker_cancellation";
            let child =
                std::process::Command::new(std::env::current_exe().unwrap()).args(["--exact", test]).env(CHILD, &dir.0).output().unwrap();
            assert!(child.status.success(), "{child:?}");
            let list: Value = serde_json::from_slice(&std::fs::read(dir.0.join("list.json")).unwrap()).unwrap();
            drop(made);
            assert!(!dir.0.join("unshared.tif").exists());
            assert!(!dir.0.join("withdrawn.tif").exists());
            for (i, name) in ["existing.tif", "late.tif"].iter().enumerate() {
                assert_eq!(list["features"][i]["assets"]["data"]["href"], *name);
                assert_eq!(std::fs::read_to_string(dir.0.join(name)).as_deref().ok(), Some(*name), "{name} was removed");
            }
            assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 3, "only the list and its two assets stay");
        }

        /// Direct `list_entry` coverage for cases an HTTP fixture cannot produce: an item with no
        /// address at all, range dates falling back to `Item::datetime` / `Item::end_datetime`
        /// (including past `item.properties`'s 100-entry cap and an end-only range), `origin`
        /// precedence over a cross-host `self` link, same-origin `self` fallback from `/search`,
        /// userinfo rejection, and a login-wrapped STAC API address.
        #[test]
        fn list_entry_handles_missing_address_origin_fallback_and_start_fallback() {
            let mut base = stac::item_from_json(
                &json!({
                    "type": "Feature", "id": "tile1", "collection": "s2",
                    "properties": {"datetime": null},
                    "assets": {"data": {"href": "https://example.org/tile1.tif"}},
                }),
                None,
            )
            .unwrap();
            // No url and no origin: collection is omitted, links are empty, and omission is flagged.
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
            // Range item whose start_datetime is only in `item.datetime` (properties absent).
            base.datetime = "2025-06-01T00:00:00Z".into();
            base.properties = None;
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert_eq!(entry.value["properties"].get("datetime"), Some(&Value::Null), "{}", entry.value);
            assert_eq!(entry.value["properties"]["start_datetime"], "2025-06-01T00:00:00Z", "{}", entry.value);
            assert!(entry.value["properties"].get("end_datetime").is_none(), "{}", entry.value);
            // Range item with more than 100 alphabetically smaller plain properties keeps both
            // `start_datetime` and `end_datetime` despite `item.properties`'s cap.
            let mut many_props = serde_json::Map::new();
            for i in 0..110 {
                many_props.insert(format!("a{i:03}"), json!(i));
            }
            many_props.insert("datetime".into(), Value::Null);
            many_props.insert("start_datetime".into(), json!("2025-06-01T00:00:00Z"));
            many_props.insert("end_datetime".into(), json!("2025-06-30T23:59:59Z"));
            let capped = stac::item_from_json(
                &json!({
                    "type": "Feature", "id": "capped",
                    "properties": many_props,
                    "assets": {"data": {"href": "https://example.org/capped.tif"}},
                }),
                None,
            )
            .unwrap();
            assert!(capped.properties.as_ref().and_then(|p| p.get("end_datetime")).is_none());
            let entry = list_entry(&capped, "data", "image/tiff", "capped.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["properties"].get("datetime"), Some(&Value::Null), "{}", entry.value);
            assert_eq!(entry.value["properties"]["start_datetime"], "2025-06-01T00:00:00Z", "{}", entry.value);
            assert_eq!(entry.value["properties"]["end_datetime"], "2025-06-30T23:59:59Z", "{}", entry.value);
            // End-only range keeps `end_datetime` without inventing a `start_datetime`.
            let end_only = stac::item_from_json(
                &json!({
                    "type": "Feature", "id": "end-only",
                    "properties": {"datetime": null, "end_datetime": "2025-07-01T00:00:00Z"},
                    "assets": {"data": {"href": "https://example.org/end-only.tif"}},
                }),
                None,
            )
            .unwrap();
            let entry = list_entry(&end_only, "data", "image/tiff", "end-only.tif");
            assert_eq!(entry.value["properties"].get("datetime"), Some(&Value::Null), "{}", entry.value);
            assert!(entry.value["properties"].get("start_datetime").is_none(), "{}", entry.value);
            assert_eq!(entry.value["properties"]["end_datetime"], "2025-07-01T00:00:00Z", "{}", entry.value);
            // Derived from `origin` when `url` is absent.
            base.origin = Some("https://api.example.org/v1/collections/s2/items/tile1?token=1#frag".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["collection"], "s2", "{}", entry.value);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/v1/collections/s2"}]),
                "{}",
                entry.value
            );
            // `origin` takes precedence over a cross-host `self` link.
            base.url = Some("https://other.example.net/v1/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/v1/collections/s2"}]),
                "{}",
                entry.value
            );
            // From a `/search` origin, a same-origin `self` link is accepted, while a cross-host one is rejected.
            base.origin = Some("https://api.example.org/v1/search".into());
            base.url = Some("https://api.example.org/v1/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["collection"], "s2", "{}", entry.value);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/v1/collections/s2"}]),
                "{}",
                entry.value
            );
            base.url = Some("https://other.example.net/v1/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
            // Login-bound address is unwrapped so the wrapper never enters the saved list.
            let bound = rustgis_data::login_address::bind(
                "0123456789abcdef",
                "https://api.example.org",
                "https://api.example.org/collections/s2/items/tile1",
            )
            .unwrap();
            base.url = Some(bound);
            base.origin = None;
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(!entry.collection_omitted);
            assert_eq!(entry.value["collection"], "s2", "{}", entry.value);
            assert_eq!(
                entry.value["links"],
                json!([{"rel": "collection", "href": "https://api.example.org/collections/s2"}]),
                "{}",
                entry.value
            );
            // Userinfo in authority is rejected rather than written or stripped.
            base.url = Some("https://user:pw@api.example.org/collections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
            // Path segment ending in `collections` without a slash boundary does not match.
            base.url = Some("https://api.example.org/notcollections/s2/items/tile1".into());
            let entry = list_entry(&base, "data", "image/tiff", "tile1.tif");
            assert!(entry.collection_omitted);
            assert!(entry.value.get("collection").is_none(), "{}", entry.value);
            assert_eq!(entry.value["links"], json!([]), "{}", entry.value);
        }
    }
}
