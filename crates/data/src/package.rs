//! ArcGIS packages (#4159): a project package (`.ppkx`), map package (`.mpkx`) or layer package
//! (`.lpkx`), and ArcMap's `.mpk` and `.lpk`, are 7z archives holding `esriinfo/item.pkinfo` (the
//! package's name, type and version) and a version folder (`p20/`, `v10x/`) with the project, map
//! or layer and its data: file geodatabases, shapefiles, rasters, point clouds.
//!
//! A file geodatabase is a folder of many files, so [`unpack`] writes the package out to a folder
//! of its own in the packages folder ([`dirs::packages_dir`], among the user's documents, as ArcGIS
//! Pro does), named after it (`Chile.ppkx` → `Packages/Chile/`), and the readers open what is
//! inside. A different package of the same name goes to `Chile (2)/`, and so on. A second unpack
//! of the same package finds the folder it made by its marker ([`MARKER`]) and reuses it.
//!
//! The archive is hostile input. Before anything is written, every entry's name is checked to
//! stay inside the folder (no `..`, no absolute or drive paths, no links or other special files,
//! no two entries on one path), and the entry count and the unpacked size the archive declares
//! are checked against [`Limits`]; the decoder never hands out more than an entry declares. The
//! decoders' memory (the header and each dictionary) is limited with [`memory::planned`]. Entries
//! are streamed to their files; the archive isn't held in memory.
//!
//! The unpack is written to a hidden folder in the packages folder first, and renamed into place
//! only once complete: every file checked on disk at its size and synced, with its marker. A
//! failed or cancelled unpack (Cancel is looked at between pieces of 64 KiB, with the bytes counted
//! for the progress) removes that folder, so nothing is left that a later unpack would take for a
//! finished one. One ended by a crash or a power loss can leave that folder; a later unpack of a
//! package of that name on the same computer removes it once no unpack holds its lock. One the
//! crash left after its marker was written (in the moment before the rename) is kept, for the user
//! to remove: it isn't reused, and it isn't removed, as it can't be told from a finished folder.
//!
//! Native only: the browser has no folder to unpack to (it can follow later, reading the archive's
//! entries in memory). The 7z reading is `sevenz-rust2` (Apache-2.0), decoding only.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use sevenz_rust2::{ArchiveEntry, ArchiveReader, EntryDecision, Password};

use crate::{DataError, Result, dirs, memory, progress};

/// The file an unpacked folder holds to say which package it was unpacked from (see
/// [`Fingerprint`]). No entry of a package may have this name.
pub const MARKER: &str = ".rustgis-package.json";

/// The file a hidden unpacking folder holds while it is written, locked by the unpack writing it,
/// so that one left by a killed process can be told from one still in use. It names the computer
/// (`host`) and the package's folder (`package`), which the cleanup reads, and the process (`pid`),
/// which nothing reads: it is there for a person looking at a folder left behind. No entry of a
/// package may have this name either.
const STAMP: &str = ".rustgis-unpacking.json";

/// How long a hidden unpacking folder must have gone unchanged before one nobody holds is removed:
/// a backstop beside the lock, for a shared folder whose system doesn't share locks.
const LEFT_FOR: std::time::Duration = std::time::Duration::from_secs(60 * 60);

/// The largest marker read; one that would be larger is written without the description.
const MAX_MARKER: u64 = 64 << 10;

/// The marker's version. A marker of a later version is read for the fields this one knows; the
/// folder is reused when they match and otherwise left as it is.
const MARKER_VERSION: u64 = 2;

/// The entry holding the package's description.
const PKINFO: &str = "esriinfo/item.pkinfo";

/// The largest `item.pkinfo` read (it is a few hundred bytes).
const MAX_PKINFO: u64 = 1 << 20;

/// The most parts an entry's path may have, and the most bytes: deeper or longer than any
/// package's own, and more than some systems can hold.
const MAX_DEPTH: usize = 64;
const MAX_PATH_BYTES: usize = 4096;

/// The most bytes of the package's name a hidden unpacking folder's name keeps, so that it stays
/// within what a file name may be (255 bytes) whatever the package is called.
const MAX_STAGING_STEM: usize = 64;

/// The most bytes of the package's name its folder's name keeps, leaving room for ` (1000)`.
const MAX_FOLDER_NAME: usize = 240;

/// The most folders of one name (`Name`, `Name (2)`, … `Name (1000)`) the packages folder holds.
const MAX_SAME_NAME: u32 = 1000;

/// The most characters of an unknown package type an error shows.
const MAX_SHOWN_KIND: usize = 80;

/// The package types [`unpack`] opens, as `item.pkinfo` names them.
pub const KINDS: [&str; 3] = ["Project Package", "Map Package", "Layer Package"];

/// What may be unpacked from one package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The most entries (files and folders).
    pub entries: usize,
    /// The most bytes all files take together, unpacked.
    pub bytes: u64,
    /// The most memory, in bytes, the check before writing may take for the entries' paths and
    /// every folder they lie in: each path's bytes and [`KEY_COST`] for keeping it. This bounds
    /// that check's memory and time.
    pub names: usize,
}

/// What keeping one path costs the check before writing beyond its bytes, in memory: its place in
/// a hash set (with the room the set grows into) and its allocation. Measured at about 100 bytes a
/// path in the memory a process holds (4 million short paths in a `HashSet<String>`, 64-bit Linux).
pub const KEY_COST: usize = 112;

impl Default for Limits {
    /// 200,000 entries (a package of a hundred geodatabases has a few thousand) and 64 GiB: room
    /// for a national dataset, refusing an archive that would fill the disk on a bogus header.
    /// For the paths, what the computer has room for now ([`memory::planned`]) within 16 MiB and
    /// 256 MiB: a package of a few thousand entries takes well under 1 MiB.
    fn default() -> Self {
        Limits { entries: 200_000, bytes: 64 << 30, names: memory::planned(16 << 20, 256 << 20, 1) }
    }
}

/// What `item.pkinfo` says of the package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageInfo {
    /// The package's name, for the group its layers go in.
    pub name: String,
    /// Its type: one of [`KINDS`].
    pub kind: String,
    /// The ArcGIS version that made it, as written (`2.6`, `3.1`, `10.8`).
    pub version: String,
}

/// A package unpacked, or found unpacked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unpacked {
    /// The folder holding its contents, in the packages folder.
    pub folder: PathBuf,
    pub info: PackageInfo,
    /// What tells this package from another, such as one of the same name that takes its folder
    /// once it is gone.
    pub id: String,
    /// Whether the folder was there already, from an earlier unpack of the same package.
    pub reused: bool,
    /// Its files and folders.
    pub entries: usize,
    /// Its files' bytes.
    pub bytes: u64,
}

/// The name of the folder `package` unpacks to: its own name without its extension, cut short to
/// leave room for a number told apart from another package's of the same name.
pub fn folder_name(package: &Path) -> Result<String> {
    // Without an extension, the name would be the package's own.
    if package.extension().is_none() {
        return Err(DataError::Format(format!(
            "{}: a package's name ends in its extension (.ppkx, .mpkx, .lpkx, .mpk or .lpk); rename the file \
             with its extension",
            package.display()
        )));
    }
    // `..ppkx` has the stem `.`, which names no folder of its own.
    let stem =
        package.file_stem().filter(|s| !s.is_empty() && *s != "." && *s != "..").map(|s| s.to_string_lossy().into_owned()).ok_or_else(
            || DataError::Format(format!("{}: a package needs a file name to name the folder it unpacks to", package.display())),
        )?;
    // `CON.ppkx` would make a folder Windows keeps for a device.
    if reserved_on_windows(&stem) {
        return Err(DataError::Format(format!(
            "{}: \"{stem}\" names a device on Windows, so it can't name the folder the package unpacks to; \
             rename the file",
            package.display()
        )));
    }
    let mut cut = stem.len().min(MAX_FOLDER_NAME);
    while !stem.is_char_boundary(cut) {
        cut -= 1;
    }
    // A name of dots and spaces alone (`....ppkx`) trims to nothing: the packages folder itself.
    let folder = stem.get(..cut).unwrap_or_default().trim_end_matches(['.', ' ']);
    if folder.is_empty() {
        return Err(DataError::Format(format!("{}: a package needs a file name to name the folder it unpacks to", package.display())));
    }
    Ok(folder.to_string())
}

/// Unpacks the package at `package` within the default [`Limits`] to a folder of its own in the
/// packages folder ([`dirs::packages_dir`]), or reuses the folder an earlier unpack of the same
/// package made there.
pub fn unpack(package: &Path) -> Result<Unpacked> {
    let packages = dirs::packages_dir().ok_or_else(|| {
        DataError::Format(format!(
            "{}: there is no folder to unpack packages to (no documents folder); name one with {}",
            package.display(),
            dirs::PACKAGES_ENV
        ))
    })?;
    unpack_within(package, &packages, Limits::default())
}

/// [`unpack`] to a folder in `packages` (made when missing), within `limits`.
///
/// Cancel is looked at for each entry while the entries are checked, and between pieces of 64 KiB
/// while the description is read and the entries are written; the written bytes are counted for
/// the progress. Two steps run without a look:
/// reading the archive's header (which may itself be compressed; its decoder's memory is limited
/// like the others') and removing a folder a killed unpack left behind.
///
/// An unpack ended by a crash or a power loss, rather than an error or Cancel, can leave its hidden
/// folder (`.Name.unpacking-<process>-<n>`) in `packages`. A later unpack of a package of that name
/// on the same computer removes it once no unpack holds the lock on its stamp and it has gone an
/// hour unchanged. Another computer's or another package's, a finished folder, one without a
/// readable stamp and a locked one are kept. Should another unpack remove a folder this one is still writing
/// anyway (on a shared folder whose system doesn't share locks), this one fails rather than finish
/// without its files: the folder is never made again, and every file is checked on disk before the
/// marker is written.
///
/// A second unpack of a package whose folder is there already takes what it needs from the folder's
/// marker and doesn't decode the archive.
///
/// Before anything is written, the unpacked size the archive declares is compared with the free
/// space of the disk holding `packages` (keeping the larger of 1 GiB and 5% of it, at most 4 GiB,
/// spare), and an
/// unpack it hasn't room for is refused; when the free space can't be read, the unpack goes on.
pub fn unpack_within(package: &Path, packages: &Path, limits: Limits) -> Result<Unpacked> {
    let shown = package.file_name().map_or_else(|| package.display().to_string(), |n| n.to_string_lossy().into_owned());
    let in_words = |e: sevenz_rust2::Error| damaged(&shown, e);
    let name = folder_name(package)?;
    crate::open_guard::check(package)?;
    let mut file = File::open(package).map_err(|e| failed(&shown, "opening the package", e))?;
    let fingerprint = Fingerprint::of(&mut file).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => not_a_package(&shown),
        _ => failed(&shown, "reading the package", e),
    })?;
    Staging::remove_left_behind(packages, &name, LEFT_FOR);
    let place = Place::find(packages, &name, &fingerprint, &shown)?;
    // A folder this package was unpacked to, whose marker holds the description: nothing to decode.
    let id = fingerprint.id();
    if let Place::Unpacked(folder, Marker { entries, bytes, info: Some(info), .. }) = place {
        return Ok(Unpacked { folder, info, id, reused: true, entries, bytes });
    }
    // The header and each decoder's dictionary within what the computer has room for.
    // Decoding stays on this thread: with a memory limit set, sevenz-rust2 0.28 always builds the
    // single-threaded LZMA2 reader, never its multi-threaded one (which starts threads with
    // `std::thread::spawn`, past `threads` and the user's setting); `set_thread_count(1)` keeps it
    // so if that choice changes. The crate exposes nothing to assert on, so no test pins it: check
    // `ArchiveReader`'s decoder choice again when updating the crate.
    let memory_kb = memory::planned(256 << 20, usize::try_from(4_u64 << 30).unwrap_or(usize::MAX), 1) / 1024;
    let mut description = file.try_clone().map_err(|e| failed(&shown, "reading the package", e))?;
    let mut reader = ArchiveReader::new_with_memory_limit(file, Password::empty(), memory_kb).map_err(in_words)?;
    reader.set_thread_count(1);
    let plan = plan(&shown, reader.archive().files.as_slice(), limits)?;
    let pkinfo = read_description(&shown, &reader, &plan, memory_kb, &mut description)?;
    let info = read_pkinfo(&shown, &pkinfo)?;

    let target = match place {
        Place::Unpacked(folder, marker) => {
            return Ok(Unpacked { folder, info, id, reused: true, entries: marker.entries, bytes: marker.bytes });
        }
        Place::Free(target) => target,
    };

    room_for(&shown, packages, plan.bytes)?;
    fs::create_dir_all(packages).map_err(|e| failed(&shown, &format!("making the folder {}", packages.display()), e))?;
    let staging = Staging::create(&shown, &target)?;
    progress::begin(usize::try_from(plan.bytes).unwrap_or(usize::MAX));
    let mut stopped: Option<DataError> = None;
    let mut written = 0usize;
    let result = reader.for_each_entries_with_decision(|entry, data| {
        written += 1;
        // Every name was checked by the plan; a folder entry naming the folder itself (`.`) has
        // nothing to write.
        let relative = match relative_path(entry.name()) {
            Ok(Some(relative)) => relative,
            Ok(None) if entry.is_directory() => return Ok(EntryDecision::Continue),
            _ => {
                stopped = Some(inconsistent(&shown));
                return Ok(EntryDecision::Stop);
            }
        };
        match write_entry(&shown, &staging.path, &relative, entry, data) {
            Ok(()) => Ok(EntryDecision::Continue),
            Err(e) => {
                stopped = Some(e);
                Ok(EntryDecision::Stop)
            }
        }
    });
    if let Some(e) = stopped {
        return Err(e);
    }
    result.map_err(in_words)?;
    if written != plan.entries {
        return Err(inconsistent(&shown));
    }
    progress::check()?;
    staging.check_and_sync(&shown, reader.archive().files.as_slice())?;
    let marker = Marker { fingerprint, entries: plan.entries, bytes: plan.bytes, info: Some(info.clone()) };
    marker.write(&staging.path).map_err(|e| failed(&shown, "writing the unpacked folder", e))?;
    match staging.finish(&shown, &target, &marker.fingerprint)? {
        // Another unpack of this same package finished first: its folder is as good as this one.
        Finished::Already => Ok(Unpacked { folder: target, info, id, reused: true, entries: marker.entries, bytes: marker.bytes }),
        Finished::Here => Ok(Unpacked { folder: target, info, id, reused: false, entries: marker.entries, bytes: marker.bytes }),
    }
}

/// Refuses an unpack of `bytes` the disk holding `packages` hasn't room for, keeping the larger of
/// 1 GiB and 5% of the disk free for everything else, and no more than 4 GiB (5% of a large disk
/// would refuse a small package on one with tens of gigabytes free): a small download that unpacks to far more
/// would otherwise fill the disk before anything noticed. When the free space can't be read (the
/// system doesn't say, or no disk holds the folder), the unpack goes on, within [`Limits::bytes`].
fn room_for(shown: &str, packages: &Path, bytes: u64) -> Result<()> {
    let Some((free, total)) = disk_space(packages) else { return Ok(()) };
    let spare = (1u64 << 30).max(total / 20).min(4 << 30);
    if bytes.saturating_add(spare) <= free {
        return Ok(());
    }
    Err(DataError::Format(format!(
        "{shown}: unpacking needs {} and the disk holding {} has {} free, {} of which is kept spare; free some \
         space, or set {} to a folder on a larger disk",
        size_text(bytes),
        packages.display(),
        size_text(free),
        size_text(spare),
        dirs::PACKAGES_ENV
    )))
}

/// The free and total bytes of the disk holding `folder` (or the nearest folder above it that is
/// there): the disk mounted at the longest path it lies under. `None` when the system doesn't say,
/// and when it lists no disk the folder lies under (a network share named by its server, which the
/// system's list of disks leaves out, say).
fn disk_space(folder: &Path) -> Option<(u64, u64)> {
    #[cfg(test)]
    if let Some(space) = tests::DISK_SPACE.with(std::cell::Cell::get) {
        return Some(space);
    }
    let there = folder.ancestors().find(|f| f.exists())?;
    // Links resolved on Unix, where a disk is mounted on a folder. Windows' resolved form is
    // `\\?\C:\…`, which no mount point (`C:\`) prefixes: there the path is only made absolute.
    let there = if cfg!(unix) { fs::canonicalize(there).ok()? } else { std::path::absolute(there).ok()? };
    let disks = sysinfo::Disks::new_with_refreshed_list_specifics(sysinfo::DiskRefreshKind::nothing().with_storage()).ok()?;
    disks
        .iter()
        .filter(|d| there.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| (d.available_space(), d.total_space()))
        // A disk that says it holds nothing (some network and virtual ones) doesn't say.
        .filter(|&(_, total)| total > 0)
}

/// `bytes` for a person: in GiB from 1 GiB, else in MiB.
fn size_text(bytes: u64) -> String {
    if bytes >= 1 << 30 { format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30)) } else { format!("{} MiB", bytes.div_ceil(1 << 20)) }
}

/// Where a package goes in the packages folder.
enum Place {
    /// The folder an earlier unpack of it made, with its marker.
    Unpacked(PathBuf, Marker),
    /// The first free name: `Name`, else `Name (2)`, `Name (3)`…
    Free(PathBuf),
}

impl Place {
    /// Looks through the folders named `name` and `name (n)` in `packages` for one unpacked from
    /// the package of `fingerprint`, and otherwise takes the first free name. A folder of one of
    /// those names that isn't this package's (another package's, the user's own) is left as it is.
    fn find(packages: &Path, name: &str, fingerprint: &Fingerprint, shown: &str) -> Result<Place> {
        let listing = match fs::read_dir(packages) {
            Ok(listing) => listing,
            // Made when the first package is unpacked to it.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Place::Free(packages.join(name))),
            Err(e) => return Err(failed(shown, &format!("reading the folder {}", packages.display()), e)),
        };
        let mut taken = HashSet::new();
        for item in listing.flatten() {
            let Some(found) = item.file_name().to_str().map(str::to_string) else { continue };
            let Some(n) = Self::number(name, &found) else { continue };
            taken.insert(n);
            let folder = item.path();
            if item.file_type().is_ok_and(|t| t.is_dir())
                && let Some(marker) = Marker::read(&folder)
                && marker.fingerprint == *fingerprint
            {
                return Ok(Place::Unpacked(folder, marker));
            }
        }
        let free = (1..=MAX_SAME_NAME).find(|n| !taken.contains(n)).ok_or_else(|| {
            DataError::Format(format!(
                "{shown}: the folder {} holds {MAX_SAME_NAME} folders named {name}; remove some to unpack this package",
                packages.display()
            ))
        })?;
        Ok(Place::Free(packages.join(Self::named(name, free))))
    }

    /// The folder name for the `n`th package called `name`: `name`, then `name (2)`…
    fn named(name: &str, n: u32) -> String {
        if n == 1 { name.to_string() } else { format!("{name} ({n})") }
    }

    /// Which of the names for packages called `name` `found` is, if it is one.
    ///
    /// Names are compared as one file on Windows and macOS: without regard to case or Unicode form
    /// (`Chile`, `chile` and `CHILE` are one name).
    fn number(name: &str, found: &str) -> Option<u32> {
        let name = folded_name(name);
        if folded_name(found) == name {
            return Some(1);
        }
        let (base, n) = found.strip_suffix(')')?.rsplit_once(" (")?;
        let n: u32 = n.parse().ok()?;
        (folded_name(base) == name && (2..=MAX_SAME_NAME).contains(&n)).then_some(n)
    }
}

/// Reads `item.pkinfo` from the block that holds it, through `source` (a second handle on the
/// package). In a solid block the entries before it are decoded too, to reach it: those are read
/// through in pieces of 64 KiB with Cancel looked at between them, as the description is.
fn read_description(shown: &str, reader: &ArchiveReader<File>, plan: &Plan, memory_kb: usize, source: &mut File) -> Result<Vec<u8>> {
    let archive = reader.archive();
    let entry = archive.files.get(plan.pkinfo).ok_or_else(|| inconsistent(shown))?;
    if !entry.has_stream {
        return Ok(Vec::new());
    }
    let block = archive.stream_map.file_block_index.get(plan.pkinfo).copied().flatten().ok_or_else(|| inconsistent(shown))?;
    let password = Password::empty();
    let decoder = sevenz_rust2::BlockDecoder::new_with_memory_limit(1, memory_kb, block, archive, &password, source);
    let mut found: Option<Vec<u8>> = None;
    let mut stopped: Option<DataError> = None;
    let mut buf = vec![0u8; 64 << 10];
    let result = decoder.for_each_entries(&mut |e, data| {
        let wanted = std::ptr::eq(e, entry);
        let mut kept = Vec::new();
        loop {
            if let Err(e) = progress::check() {
                stopped = Some(e);
                return Ok(false);
            }
            let n = match data.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    stopped = Some(read_failed(shown, e));
                    return Ok(false);
                }
            };
            // The plan refused a description of more than `MAX_PKINFO`, and the decoder hands out
            // no more than an entry declares; the bound holds even if either didn't.
            if wanted && kept.len() < MAX_PKINFO as usize {
                kept.extend_from_slice(buf.get(..n).unwrap_or_default());
            }
        }
        if wanted {
            found = Some(kept);
            return Ok(false);
        }
        Ok(true)
    });
    if let Some(e) = stopped {
        return Err(e);
    }
    result.map_err(|e| damaged(shown, e))?;
    found.ok_or_else(|| inconsistent(shown))
}

fn inconsistent(shown: &str) -> DataError {
    DataError::Format(format!("{shown}: the archive lists its entries inconsistently"))
}

/// A package's entries, checked before anything is written.
struct Plan {
    /// How many there are.
    entries: usize,
    /// Where `item.pkinfo` is in the archive's list of entries.
    pkinfo: usize,
    /// The files' bytes together.
    bytes: u64,
}

/// Checks every entry of the archive: its count, the bytes they declare, and that each one is an
/// ordinary file or folder whose name stays inside the folder, on a path of its own.
fn plan(shown: &str, entries: &[ArchiveEntry], limits: Limits) -> Result<Plan> {
    if entries.len() > limits.entries {
        return Err(DataError::Format(format!(
            "{shown}: the package holds {} entries; at most {} can be unpacked",
            entries.len(),
            limits.entries
        )));
    }
    let bytes = entries.iter().try_fold(0u64, |sum, e| sum.checked_add(e.size())).unwrap_or(u64::MAX);
    if bytes > limits.bytes {
        return Err(DataError::Format(format!(
            "{shown}: the package unpacks to {} bytes; at most {} can be unpacked",
            bytes, limits.bytes
        )));
    }
    // Each file's path, and every path a folder takes (one named by an entry, or above an entry),
    // folded and joined with `/` (which no part holds). Each is kept once and its bytes counted,
    // and a folder's ancestors are added deepest first until one is already there (all above it
    // are then too): the work and memory grow with the bytes kept, which `limits.names` bounds.
    let mut files: HashSet<String> = HashSet::new();
    let mut folders: HashSet<String> = HashSet::new();
    let mut kept = 0usize;
    let mut pkinfo = None;
    for (index, entry) in entries.iter().enumerate() {
        progress::check()?;
        let name = entry.name();
        let refused =
            |why: &str| DataError::Format(format!("{shown}: the entry \"{}\" {why}, so nothing was unpacked", name.escape_debug()));
        if entry.is_anti_item() {
            return Err(refused("is a deletion marker, which a package doesn't hold"));
        }
        if is_link_or_special(entry) {
            return Err(refused("is a link or a special file"));
        }
        let Some(relative) = relative_path(name).map_err(refused)? else {
            if entry.is_directory() {
                continue;
            }
            return Err(refused("has no name"));
        };
        if relative.iter().count() > MAX_DEPTH || name.len() > MAX_PATH_BYTES {
            return Err(refused(&format!("is deeper than {MAX_DEPTH} folders or longer than {MAX_PATH_BYTES} bytes")));
        }
        let key = folded(&relative);
        // At the top, a file or a folder of either name would stand where RustGIS writes its own.
        let top = key.split('/').next().unwrap_or_default();
        if [MARKER, STAMP].iter().any(|own| top == own.to_lowercase()) {
            return Err(refused("has the name RustGIS keeps for itself"));
        }
        let mut keep = |bytes: usize| {
            kept = kept.saturating_add(bytes);
            if kept > limits.names {
                return Err(DataError::Format(format!(
                    "{shown}: checking the package's entries needs more memory than there is room for now (over {} MiB \
                     for their names and folders); free some memory and open it again, or unpack it with 7-Zip and \
                     open the data inside",
                    limits.names >> 20
                )));
            }
            Ok(())
        };
        // The folders it lies in, deepest first.
        for (at, _) in key.rmatch_indices('/') {
            let above = key.get(..at).unwrap_or_default();
            if folders.contains(above) {
                break;
            }
            if files.contains(above) {
                return Err(refused("lies inside a file another entry names, as though it were a folder"));
            }
            keep(above.len() + KEY_COST)?;
            folders.insert(above.to_string());
        }
        if files.contains(&key) {
            return Err(refused(if entry.is_directory() {
                "names as a folder a file another entry names"
            } else {
                "names the same file as another entry: the same name, or one that differs only in case or \
                 Unicode form, which is one file on Windows and macOS"
            }));
        }
        if entry.is_directory() {
            if folders.insert(key.clone()) {
                keep(key.len() + KEY_COST)?;
            }
            continue;
        }
        if folders.contains(&key) {
            return Err(refused("names as a file a folder another entry names or lies in"));
        }
        if key == PKINFO {
            if entry.size() > MAX_PKINFO {
                return Err(refused("is too large for a package description"));
            }
            pkinfo = Some(index);
        }
        keep(key.len() + KEY_COST)?;
        files.insert(key);
    }
    let pkinfo = pkinfo.ok_or_else(|| {
        DataError::Format(format!(
            "{shown}: not an ArcGIS package: the archive has no {PKINFO}, which a project, map or layer package holds"
        ))
    })?;
    Ok(Plan { entries: entries.len(), pkinfo, bytes })
}

/// Whether an entry is a link (a Unix symbolic link, a Windows reparse point) or a device, pipe or
/// socket, by the attributes 7-Zip stores: the Windows ones, and in the high 16 bits (flagged by
/// 0x8000) the Unix mode.
fn is_link_or_special(entry: &ArchiveEntry) -> bool {
    if !entry.has_windows_attributes {
        return false;
    }
    let attributes = entry.windows_attributes();
    const REPARSE_POINT: u32 = 0x400;
    const DEVICE: u32 = 0x40;
    if attributes & (REPARSE_POINT | DEVICE) != 0 {
        return true;
    }
    if attributes & 0x8000 != 0 {
        let kind = (attributes >> 16) & 0o170_000;
        return kind != 0 && kind != 0o100_000 && kind != 0o040_000;
    }
    false
}

/// An entry's name as a path inside the folder: `None` for a name of no parts (`""`, `.`), and
/// why not for one that would leave the folder or can't be a file name on every system. `/` and
/// `\` both separate parts, on every system.
fn relative_path(name: &str) -> std::result::Result<Option<PathBuf>, &'static str> {
    if name.starts_with(['/', '\\']) {
        return Err("is an absolute path");
    }
    let mut path = PathBuf::new();
    for part in name.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return Err("leads out of the folder (\"..\")"),
            _ => {}
        }
        if part.contains(':') {
            return Err("names a drive or a stream (\":\")");
        }
        if part.chars().any(|c| c.is_control()) {
            return Err("holds a control character");
        }
        // A file name's most on every system RustGIS runs on.
        if part.len() > 255 {
            return Err("has a part longer than 255 bytes, more than a file or folder name can be");
        }
        if part.contains(['<', '>', '"', '|', '?', '*']) {
            return Err("holds a character Windows doesn't allow in a file name (< > \" | ? *)");
        }
        if part.ends_with(['.', ' ']) || reserved_on_windows(part) {
            return Err("can't be a file name on Windows");
        }
        path.push(part);
        // `push` of a plain part never makes a root or a parent; say so rather than trust it.
        if !matches!(path.components().next_back(), Some(Component::Normal(_))) {
            return Err("leads out of the folder");
        }
    }
    if path.as_os_str().is_empty() {
        return Ok(None);
    }
    Ok(Some(path))
}

/// Syncs a folder's list of names to the disk, as `io.rs` does: best effort, and not on Windows,
/// which can't open a folder without `unsafe` code.
fn sync_dir(folder: &Path) {
    #[cfg(unix)]
    let _ = File::open(folder).and_then(|f| f.sync_all());
    #[cfg(not(unix))]
    let _ = folder;
}

/// Whether `part` is a device name Windows keeps (`CON`, `aux.txt`, `COM1`…), in any case.
fn reserved_on_windows(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end().to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        // Characters, not bytes: `COM¹` is five bytes and still a device.
        || (stem.chars().count() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.chars().nth(3).is_some_and(|c| c.is_ascii_digit() || "¹²³".contains(c)))
}

/// A path's parts in lower case and in one Unicode form (NFC), so two entries that are one file on
/// a system that ignores case or the form (`é` written as one character or as two) are told apart
/// from two files.
fn folded(path: &Path) -> String {
    let parts: Vec<String> = path.iter().map(|p| folded_name(&p.to_string_lossy())).collect();
    parts.join("/")
}

/// One part of a path, folded as [`folded`] does.
fn folded_name(part: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    part.nfc().collect::<String>().to_lowercase()
}

/// Writes one entry inside `root` (a folder this unpack made, so nothing in it is a link), copying
/// its data in pieces and counting them for the progress, and syncs it to the disk. `root` itself
/// is never made again: when something removed it, the entry fails.
fn write_entry(shown: &str, root: &Path, relative: &Path, entry: &ArchiveEntry, data: &mut dyn Read) -> Result<()> {
    progress::check()?;
    let path = root.join(relative);
    let writing = format!("writing {}", relative.display());
    let failed = |e: std::io::Error| failed(shown, &writing, e);
    let folders = if entry.is_directory() { Some(relative) } else { relative.parent() };
    if let Some(folders) = folders {
        let mut folder = root.to_path_buf();
        for part in folders.iter() {
            folder.push(part);
            match fs::create_dir(&folder) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && fs::symlink_metadata(&folder).is_ok_and(|m| m.is_dir()) => {}
                Err(e) => return Err(failed(e)),
            }
        }
    }
    if entry.is_directory() {
        return Ok(());
    }
    let mut out = match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(out) => out,
        // The plan let no two entries name one file; a system that holds two names as one still
        // can (another Unicode form it folds, say).
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(DataError::Format(format!(
                "{shown}: the entry \"{}\" names the same file as another entry on this system, so it can't be unpacked",
                entry.name().escape_debug()
            )));
        }
        Err(e) => return Err(failed(e)),
    };
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = match data.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(read_failed(shown, e)),
        };
        out.write_all(buf.get(..n).unwrap_or_default()).map_err(failed)?;
        progress::step(n)?;
    }
    out.sync_all().map_err(failed)?;
    Ok(())
}

/// What tells one package from another: its length, and its 7z start header, which holds the
/// offset, length and checksum of the header listing every entry with its size and checksum.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Fingerprint {
    length: u64,
    start_header: String,
}

impl Fingerprint {
    fn of(file: &mut File) -> std::io::Result<Self> {
        let length = file.seek(SeekFrom::End(0))?;
        file.seek(SeekFrom::Start(0))?;
        let mut header = [0u8; 32];
        file.read_exact(&mut header)?;
        file.seek(SeekFrom::Start(0))?;
        let start_header = header.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Fingerprint { length, start_header })
    }

    /// The fingerprint as one text ([`Unpacked::id`]).
    fn id(&self) -> String {
        format!("{}-{}", self.length, self.start_header)
    }
}

/// The marker an unpacked folder holds ([`MARKER`]).
struct Marker {
    fingerprint: Fingerprint,
    entries: usize,
    bytes: u64,
    /// The package's description; a marker of version 1 has none.
    info: Option<PackageInfo>,
}

impl Marker {
    /// The marker in `folder`, if it holds one this version can read.
    fn read(folder: &Path) -> Option<Marker> {
        let path = folder.join(MARKER);
        // A marker is a few hundred bytes; a link or a large file isn't one.
        let meta = fs::symlink_metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_MARKER {
            return None;
        }
        let v: serde_json::Value = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
        v.get("version")?.as_u64().filter(|&n| n >= 1)?;
        Some(Marker {
            fingerprint: Fingerprint { length: v.get("length")?.as_u64()?, start_header: v.get("startHeader")?.as_str()?.to_string() },
            entries: usize::try_from(v.get("entries")?.as_u64()?).ok()?,
            bytes: v.get("bytes")?.as_u64()?,
            info: v.get("info").and_then(|i| {
                let field = |name: &str| i.get(name)?.as_str().map(str::to_string);
                let kind = field("kind")?;
                // Only a type this version opens; another is decoded and refused as usual.
                let kind = KINDS.iter().find(|k| **k == kind)?.to_string();
                Some(PackageInfo { name: field("name")?, kind, version: field("version")? })
            }),
        })
    }

    fn write(&self, folder: &Path) -> std::io::Result<()> {
        let mut text = self.json(true);
        // A description too long for a marker (a name of tens of thousands of characters) is left
        // out: a reuse then decodes it again, as from a marker of version 1.
        if text.len() as u64 > MAX_MARKER {
            text = self.json(false);
        }
        let mut out = OpenOptions::new().write(true).create_new(true).open(folder.join(MARKER))?;
        out.write_all(text.as_bytes())?;
        // On the disk before the folder is renamed into place: `flush` does nothing for a file, and
        // a marker whose name lands without its contents is an empty one.
        out.sync_all()?;
        Ok(())
    }

    fn json(&self, with_info: bool) -> String {
        let v = serde_json::json!({
            "version": MARKER_VERSION,
            "length": self.fingerprint.length,
            "startHeader": self.fingerprint.start_header,
            "entries": self.entries,
            "bytes": self.bytes,
            "info": self.info.as_ref().filter(|_| with_info).map(|i| serde_json::json!({"name": i.name, "kind": i.kind, "version": i.version})),
        });
        v.to_string()
    }
}

/// The hidden folder an unpack is written to, in the packages folder beside its target; removed
/// unless [`finish`]ed. Its stamp is locked while it is written.
///
/// [`finish`]: Staging::finish
struct Staging {
    path: PathBuf,
    /// The stamp, locked while this unpack writes the folder.
    lock: Option<File>,
    done: bool,
}

/// How [`Staging::finish`] ended.
enum Finished {
    /// The unpack is in place.
    Here,
    /// Another unpack of the same package put its own in place first; this one was removed.
    Already,
}

impl Staging {
    fn create(shown: &str, target: &Path) -> Result<Staging> {
        Self::create_as(shown, target, std::process::id())
    }

    /// [`create`] in the name of process `pid`, which the folder's name and its stamp give.
    ///
    /// [`create`]: Staging::create
    fn create_as(shown: &str, target: &Path, pid: u32) -> Result<Staging> {
        let making = |e| failed(shown, "making a folder to unpack to", e);
        let prefix = Self::prefix(target);
        for n in 0..1000u32 {
            let path = target.with_file_name(format!("{prefix}{pid}-{n}"));
            match fs::create_dir(&path) {
                Ok(()) => {
                    let mut staging = Staging { path, lock: None, done: false };
                    let stamp = serde_json::json!({
                        "host": sysinfo::System::host_name().ok(),
                        "pid": pid,
                        "package": Self::stem(target),
                    });
                    let mut out =
                        OpenOptions::new().read(true).write(true).create_new(true).open(staging.path.join(STAMP)).map_err(making)?;
                    out.write_all(stamp.to_string().as_bytes()).map_err(making)?;
                    // A system that can't lock files (some shared folders) leaves the folder to the
                    // hour's backstop alone; the unpack goes on.
                    let _ = out.try_lock();
                    staging.lock = Some(out);
                    return Ok(staging);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(making(e)),
            }
        }
        Err(DataError::Format(format!("{shown}: no free name for a folder to unpack to")))
    }

    /// The name of `target` (the folder unpacked to), which a stamp records.
    fn stem(target: &Path) -> String {
        target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// How the hidden folders unpacking to `target` are named, before the process and a count:
    /// `.Name.unpacking-`, with a long name cut short and told apart by a hash of the whole.
    fn prefix(target: &Path) -> String {
        let stem = Self::stem(target);
        if stem.len() <= MAX_STAGING_STEM {
            return format!(".{stem}.unpacking-");
        }
        let mut cut = MAX_STAGING_STEM - 17;
        while !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        // FNV-1a: the same on every computer and in every version, unlike the standard hasher.
        let hash = stem.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
        format!(".{}~{hash:016x}.unpacking-", stem.get(..cut).unwrap_or_default())
    }

    /// Whether `name` is a hidden unpacking folder's: `.….unpacking-<process>-<n>`.
    fn is_stage_name(name: &str) -> bool {
        name.starts_with('.')
            && name.rsplit_once(".unpacking-").is_some_and(|(_, rest)| {
                rest.split_once('-').is_some_and(|(pid, n)| pid.parse::<u32>().is_ok() && n.parse::<u32>().is_ok())
            })
    }

    /// Removes the hidden unpacking folders in `packages` that unpacks of packages called `name`
    /// on this computer left when they ended without cleaning up (killed, or the computer lost
    /// power): those whose stamp names this computer and `name` (or `name (n)`), that no unpack
    /// holds locked, and that have gone `left_for` unchanged ([`LEFT_FOR`]). Any other is kept: one
    /// another computer or another package made (on a shared folder whose system doesn't carry
    /// locks between computers, that one may still be writing), a finished folder (with its
    /// marker), one without a readable stamp, a link, a young one, a locked one, and one on a
    /// system that can't say whether it is locked or what this computer is called.
    fn remove_left_behind(packages: &Path, name: &str, left_for: std::time::Duration) {
        let Ok(host) = sysinfo::System::host_name() else { return };
        let Ok(listing) = fs::read_dir(packages) else { return };
        for item in listing.flatten() {
            if !item.file_name().to_str().is_some_and(Self::is_stage_name) || !item.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            let folder = item.path();
            let stamp = folder.join(STAMP);
            if fs::symlink_metadata(folder.join(MARKER)).is_ok()
                || !Self::stamped_by(&stamp, &host, name)
                || !Self::unchanged_for(&folder, left_for)
            {
                continue;
            }
            let free = OpenOptions::new().read(true).write(true).open(&stamp).is_ok_and(|f| f.try_lock().is_ok());
            if free {
                // `remove_dir_all` doesn't follow links. A failure leaves it for the next unpack,
                // and is said ([`take_unremoved`]).
                if fs::remove_dir_all(&folder).is_err() {
                    unremoved(folder);
                }
            }
        }
    }

    /// Whether the stamp at `stamp` is a file naming the computer `host` and a package called
    /// `name` (its folder `name` or `name (n)`), as [`Staging::create`] writes it.
    fn stamped_by(stamp: &Path, host: &str, name: &str) -> bool {
        if !fs::symlink_metadata(stamp).is_ok_and(|m| m.is_file() && m.len() <= 4 << 10) {
            return false;
        }
        let Some(v) = fs::read(stamp).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else {
            return false;
        };
        v.get("host").and_then(|h| h.as_str()) == Some(host)
            && v.get("package").and_then(|p| p.as_str()).is_some_and(|p| Place::number(name, p).is_some())
    }

    /// Whether `folder` and its stamp have gone `age` unchanged (a clock that can't say keeps it).
    fn unchanged_for(folder: &Path, age: std::time::Duration) -> bool {
        [folder.to_path_buf(), folder.join(STAMP)].iter().all(|p| {
            fs::symlink_metadata(p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|elapsed| elapsed >= age)
        })
    }

    /// Checks that every entry is in the folder as the archive lists it (each folder a folder,
    /// each file a file of its size), so that nothing removed or cut short while it was written
    /// is taken for finished, and syncs the folders that hold them, so that a power cut after the
    /// marker can't leave it without them (each file was synced as it was written). The folders
    /// are synced as `io.rs` syncs one: best effort, and not on Windows, which can't open one.
    fn check_and_sync(&self, shown: &str, entries: &[ArchiveEntry]) -> Result<()> {
        // The folders from the root down to the last entry's, each synced once the walk leaves it
        // (again, if the archive comes back to it): at most a path's depth held at a time.
        let mut open: Vec<PathBuf> = vec![self.path.clone()];
        for (index, entry) in entries.iter().enumerate() {
            if index % 1024 == 0 {
                progress::check()?;
            }
            let Ok(Some(relative)) = relative_path(entry.name()) else { continue };
            let path = self.path.join(&relative);
            let there = fs::symlink_metadata(&path)
                .is_ok_and(|m| if entry.is_directory() { m.is_dir() } else { m.is_file() && m.len() == entry.size() });
            if !there {
                return Err(DataError::Format(format!(
                    "{shown}: {} is missing or cut short in the folder being unpacked to; something else changed \
                     the folder while it was written, so nothing was unpacked; open the package again",
                    relative.display()
                )));
            }
            let Some(parent) = path.parent() else { continue };
            while open.last().is_some_and(|last| !parent.starts_with(last)) {
                open.pop().inspect(|folder| sync_dir(folder));
            }
            let mut down = open.last().cloned().unwrap_or_else(|| self.path.clone());
            for part in parent.strip_prefix(&down).map(|rest| rest.iter().collect::<Vec<_>>()).unwrap_or_default() {
                down.push(part);
                open.push(down.clone());
            }
        }
        while let Some(folder) = open.pop() {
            sync_dir(&folder);
        }
        Ok(())
    }

    /// Moves the finished unpack to `target`, unlocking it first (its marker, written before,
    /// keeps a cleanup from taking it for one left behind). When another unpack of the package of
    /// `fingerprint` put its folder at `target` first, this one is removed and that one stands.
    ///
    /// The standard library has no rename that refuses to replace, so another program that makes
    /// an empty folder at `target` between the look just before the rename and the rename itself
    /// has it replaced (a folder with anything in it is never replaced: the rename fails).
    fn finish(mut self, shown: &str, target: &Path, fingerprint: &Fingerprint) -> Result<Finished> {
        let finishing = |e| failed(shown, "finishing the unpacked folder", e);
        drop(self.lock.take());
        fs::remove_file(self.path.join(STAMP)).map_err(finishing)?;
        // The marker's name (written after the folder's entries were synced) lands before the rename.
        sync_dir(&self.path);
        if fs::symlink_metadata(target).is_ok() {
            if Marker::read(target).is_some_and(|m| m.fingerprint == *fingerprint) {
                return Ok(Finished::Already);
            }
            return Err(DataError::Format(format!(
                "{shown}: the folder {} appeared while the package was unpacked; open the package again",
                target.display()
            )));
        }
        fs::rename(&self.path, target).map_err(finishing)?;
        self.done = true;
        crate::io::sync_folder(target);
        Ok(Finished::Here)
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // Closed first: a system that keeps an open file's name keeps its folder too.
        drop(self.lock.take());
        if !self.done {
            // Ours alone, made by this unpack; `remove_dir_all` doesn't follow links. A failure is
            // said ([`take_unremoved`]).
            if fs::remove_dir_all(&self.path).is_err() {
                unremoved(self.path.clone());
            }
        }
    }
}

/// Reads `item.pkinfo`: its root `pkinfo` with a `name`, a `type` of [`KINDS`] and a `version`.
pub fn read_pkinfo(shown: &str, bytes: &[u8]) -> Result<PackageInfo> {
    let unreadable = |why: &str| DataError::Format(format!("{shown}: its package description ({PKINFO}) {why}"));
    let text = std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)).map_err(|_| unreadable("isn't UTF-8 text"))?;
    // Through `xml::parse`, as every reader of XML: the description is the archive's, so a nesting
    // or namespace bomb is refused before it is parsed.
    let doc = crate::xml::parse(text, roxmltree::ParsingOptions::default()).map_err(|e| unreadable(&format!("isn't XML: {e}")))?;
    let root = doc.root_element();
    if !root.tag_name().name().eq_ignore_ascii_case("pkinfo") {
        return Err(unreadable("isn't a package description"));
    }
    let field = |name: &str| {
        root.children()
            .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case(name))
            // All its text, not only the first piece: a comment or a CDATA section splits it.
            .map(|n| n.descendants().filter(|d| d.is_text()).filter_map(|d| d.text()).collect::<String>())
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    };
    let name = field("name").ok_or_else(|| unreadable("has no name"))?;
    let kind = field("type").ok_or_else(|| unreadable("has no type"))?;
    let version = field("version").ok_or_else(|| unreadable("has no version"))?;
    let Some(kind) = KINDS.iter().find(|k| k.eq_ignore_ascii_case(&kind)) else {
        // The type comes from the file: show enough of it to recognise, not all of it.
        let mut shown_kind: String = kind.chars().take(MAX_SHOWN_KIND).collect();
        if kind.chars().nth(MAX_SHOWN_KIND).is_some() {
            shown_kind.push('…');
        }
        return Err(DataError::Format(format!(
            "{shown}: a package of type \"{}\", which can't be opened; RustGIS opens project, map and layer packages",
            shown_kind.escape_debug()
        )));
    };
    Ok(PackageInfo { name, kind: kind.to_string(), version })
}

/// Whether an I/O error is the computer's (from the system, or a disk, permission or network kind)
/// rather than the archive's: the decoders report damaged data with errors of their own making, of
/// kinds such as invalid data or input, an early end, "unsupported" or "out of memory" (a size a
/// damaged header claims).
fn computer_failure(e: &std::io::Error) -> bool {
    use std::io::ErrorKind as K;
    e.raw_os_error().is_some()
        || matches!(
            e.kind(),
            K::PermissionDenied
                | K::NotFound
                | K::StorageFull
                | K::QuotaExceeded
                | K::ReadOnlyFilesystem
                | K::ResourceBusy
                | K::TimedOut
                | K::StaleNetworkFileHandle
                | K::Interrupted
                | K::WouldBlock
        )
}

/// A failure reading an entry's data: the computer's (a disk, a permission) as such, and the
/// decoder's own (a damaged block, a checksum), which come back as I/O errors too, as damage.
fn read_failed(shown: &str, e: std::io::Error) -> DataError {
    if computer_failure(&e) {
        return failed(shown, "reading the package", e);
    }
    DataError::Format(format!("{shown}: the package is damaged: {e}"))
}

/// A failure of the computer (a disk, a permission) while `doing` something with the package,
/// naming it; still an I/O error of its kind, so its advice is given.
fn failed(shown: &str, doing: &str, e: std::io::Error) -> DataError {
    DataError::Io(std::io::Error::new(e.kind(), format!("{shown}: {doing} failed: {e}")))
}

fn not_a_package(shown: &str) -> DataError {
    DataError::Format(format!("{shown}: not an ArcGIS package (a 7z archive), or a damaged one"))
}

/// The reader's error in words: a damaged or foreign archive, a package that needs a password or
/// a method that can't be read, or more memory than there is room for.
fn damaged(shown: &str, e: sevenz_rust2::Error) -> DataError {
    use sevenz_rust2::Error as E;
    match e {
        E::Io(e, _) | E::FileOpen(e, _) if computer_failure(&e) => failed(shown, "reading the package", e),
        E::BadSignature(_) => not_a_package(shown),
        E::PasswordRequired | E::MaybeBadPassword(_) => {
            DataError::Format(format!("{shown}: the package is protected by a password, which RustGIS can't open"))
        }
        E::UnsupportedCompressionMethod(m) => {
            DataError::Format(format!("{shown}: the package is compressed with {m}, which RustGIS can't read"))
        }
        E::MaxMemLimited { actaul_kb, .. } => DataError::Format(format!(
            "{shown}: unpacking the package needs {} MiB of memory, more than there is room for now",
            actaul_kb.div_ceil(1024)
        )),
        e => DataError::Format(format!("{shown}: the package is damaged: {e}")),
    }
}

/// Hidden unpacking folders that couldn't be removed: the first few, and how many in all.
struct Unremoved(std::sync::Mutex<(Vec<PathBuf>, usize)>);

impl Unremoved {
    const fn new() -> Self {
        Unremoved(std::sync::Mutex::new((Vec::new(), 0)))
    }

    fn record(&self, folder: PathBuf) {
        let mut u = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (named, total) = &mut *u;
        *total = total.saturating_add(1);
        if named.len() < MAX_UNREMOVED_NAMED {
            named.push(folder);
        }
    }

    fn take(&self) -> (Vec<PathBuf>, usize) {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }
}

/// The hidden unpacking folders unpacks couldn't remove ([`take_unremoved`]). Kept for the whole
/// program, not the thread that unpacked: an unpack cancelled on a read thread leaves them for the
/// app to say.
static UNREMOVED: Unremoved = Unremoved::new();

/// The most unremoved folders kept by name; a disk refusing them all would otherwise grow the list.
const MAX_UNREMOVED_NAMED: usize = 16;

fn unremoved(folder: PathBuf) {
    UNREMOVED.record(folder);
}

/// The hidden unpacking folders that unpacks, on any thread, couldn't remove since the last call
/// (their own after an error or Cancel, or one a killed unpack left): the first few, and how many
/// in all. They take room until someone removes them; the caller says so.
pub fn take_unremoved() -> (Vec<PathBuf>, usize) {
    UNREMOVED.take()
}

/// What an unpacked package holds to open: its datasets, in `commondata/` and in one version
/// folder, and what is left out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    /// Each dataset's path inside the package's folder (`p30/chile.gdb`, `commondata/a.shp`), in
    /// the order of their names.
    pub items: Vec<PathBuf>,
    /// The version folder the items come from (`p30`), when the package has one.
    pub version: Option<String>,
    /// The package's other version folders, older, left out (`p20`).
    pub other_versions: Vec<String>,
    /// What isn't opened, by kind, with how many.
    pub left_out: Vec<(LeftOut, usize)>,
}

/// A kind of file a package holds that isn't opened as data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LeftOut {
    /// An ArcGIS project, map, layer or layout (`.aprx`, `.mapx`, `.lyrx`, `.pagx`, `.mxd`,
    /// `.lyr`): what draws the data, which RustGIS doesn't read yet (#2001).
    Document,
    /// A geoprocessing toolbox (`.atbx`, `.tbx`, `.pyt`).
    Toolbox,
    /// A style: ArcGIS's own (`.stylx`, `.style`), or one beside a dataset (`.qml`, `.sld`).
    Style,
    /// A dataset outside the folders looked through: in a folder at the package's top that is
    /// neither `commondata/` nor a version folder (the older version folders aren't counted:
    /// [`Contents::other_versions`] says them).
    Outside,
    /// A folder nested deeper than the datasets are looked for ([`MAX_CONTENT_DEPTH`]), not
    /// looked through.
    TooDeep,
    /// A folder, or an entry in one, that couldn't be read: what it holds isn't known.
    Unreadable,
    /// A file no reader of RustGIS opens (`.mdb`, `.e00`), an `.xml` that isn't a dataset's
    /// metadata or a CityGML model, a link, which isn't followed, or a hidden folder holding
    /// something: not a companion of a dataset, notes or metadata, or a picture nothing places.
    Unrecognised,
    /// A text file (`.txt`, `.dat`), which may be a table or notes: not told apart, so not added
    /// with the rest; added by itself, it is read as a table.
    Text,
}

impl LeftOut {
    fn of(ext: &str) -> Option<LeftOut> {
        match ext {
            "aprx" | "mapx" | "lyrx" | "pagx" | "mxd" | "lyr" => Some(LeftOut::Document),
            "atbx" | "tbx" | "pyt" => Some(LeftOut::Toolbox),
            "stylx" | "style" => Some(LeftOut::Style),
            _ => None,
        }
    }
}

/// The folders deep a package's datasets are looked for: real ones keep them a few deep.
const MAX_CONTENT_DEPTH: usize = 8;

/// The datasets an unpacked package in `folder` holds ([`Contents`]): what is in `commondata/` at
/// its top and in its newest version folder (`p30` over `p20`, `v107` over `v10`), as ArcGIS keeps a
/// package's data in one of them and a copy for each version it was saved for in the others. A
/// package without version folders is looked through whole, but for `esriinfo/`. Each dataset is
/// listed once: a file geodatabase (a `.gdb` folder) as itself, a Shapefile by its `.shp` (its
/// `.dbf`, `.shx` and the like are its own), a raster by its file, and any other file RustGIS reads
/// by itself, a CityGML model named `.xml` among them (told by its root). A dataset's metadata
/// (`.shp.xml`, `.aux.xml`), thumbnails and pictures with nothing placing them on the map are
/// passed over; projects, maps, layers, toolboxes and styles, and text
/// files (`.txt`, `.dat`: a table or notes, which can't be told apart surely), are counted in
/// [`Contents::left_out`]. Cancel is looked at entry by entry; a cancelled look is an error.
pub fn contents(folder: &Path) -> Result<Contents> {
    let mut found = Contents::default();
    let mut versions: Vec<(u64, String)> = Vec::new();
    let mut tops: Vec<PathBuf> = Vec::new();
    let mut left: Counts = Counts::new();
    let top = listing(folder, &mut left)?;
    for (name, kind) in top.iter().map(|(name, kind)| (name.clone(), *kind)) {
        if kind != Kind::Folder {
            continue;
        }
        // A hidden folder isn't looked through; one holding something is counted.
        if name.starts_with('.') {
            if holds_any(&folder.join(&name), &mut left) {
                *left.entry(LeftOut::Outside).or_default() += 1;
            }
            continue;
        }
        if let Some(n) = version_number(&name) {
            versions.push((n, name));
        } else if !name.eq_ignore_ascii_case("esriinfo") {
            tops.push(PathBuf::from(&name));
        }
    }
    versions.sort();
    if let Some((_, newest)) = versions.pop() {
        found.other_versions = versions.into_iter().rev().map(|(_, name)| name).collect();
        // `commondata/` and the newest version folder. Datasets in other folders at the top are
        // counted, not opened.
        for top in &tops {
            if top.as_os_str().eq_ignore_ascii_case("commondata") {
                walk(folder, top, 0, &mut found.items, &mut left)?;
            } else {
                let mut outside = Vec::new();
                let mut ignored = Counts::new();
                walk(folder, top, 0, &mut outside, &mut ignored)?;
                if !outside.is_empty() {
                    *left.entry(LeftOut::Outside).or_default() += outside.len();
                }
                // What else is there is left out too: projects, toolboxes, files nested too deep,
                // unreadable or no reader opens.
                for (kind, n) in ignored {
                    *left.entry(kind).or_default() += n;
                }
            }
        }
        // Datasets beside the folders, at the package's top, are counted too.
        let mut outside = Vec::new();
        walk_files(folder, Path::new(""), &top, &|_| false, &mut outside, &mut left)?;
        if !outside.is_empty() {
            *left.entry(LeftOut::Outside).or_default() += outside.len();
        }
        walk(folder, Path::new(&newest), 0, &mut found.items, &mut left)?;
        // An older version folder holds copies of the newest's data as a rule: what it holds that
        // the newest doesn't (by its path within the version folder) is counted by its kind, a
        // dataset as outside. Its projects, maps, toolboxes and styles aren't: the version notice
        // says the folder is left out.
        for older in &found.other_versions {
            let mut items = Vec::new();
            let mut only = Counts::new();
            walk_older(folder, Path::new(older), Path::new(&newest), Path::new(""), 0, &mut items, &mut only)?;
            if !items.is_empty() {
                *left.entry(LeftOut::Outside).or_default() += items.len();
            }
            for (kind, n) in only {
                if !matches!(kind, LeftOut::Document | LeftOut::Toolbox | LeftOut::Style) {
                    *left.entry(kind).or_default() += n;
                }
            }
        }
        found.version = Some(newest);
    } else {
        for top in &tops {
            walk(folder, top, 0, &mut found.items, &mut left)?;
        }
        // Files at the top too.
        walk_files(folder, Path::new(""), &top, &|_| false, &mut found.items, &mut left)?;
    }
    found.items.sort();
    found.items.dedup();
    found.left_out = left.into_iter().collect();
    Ok(found)
}

/// The number of a version folder's name (`p20` → 20, `V107` → 107), or `None` for another name.
fn version_number(name: &str) -> Option<u64> {
    let rest = name.strip_prefix(['p', 'P', 'v', 'V'])?;
    (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())).then(|| rest.parse().ok()).flatten()
}

/// What is left out of a package, by kind, as [`contents`] counts it.
type Counts = std::collections::BTreeMap<LeftOut, usize>;

/// What an entry of a folder is, not following links.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Folder,
    File,
    /// A link or anything else, which isn't followed or opened.
    Other,
}

/// The entries of the folder at `path`, by name, with what each is. A folder that can't be read,
/// or an entry in it that can't, is counted as [`LeftOut::Unreadable`] in `left`. Cancel is looked
/// at entry by entry.
fn listing(path: &Path, left: &mut Counts) -> Result<Vec<(String, Kind)>> {
    let Ok(entries) = fs::read_dir(path) else {
        *left.entry(LeftOut::Unreadable).or_default() += 1;
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for entry in entries {
        crate::progress::check()?;
        let Ok((entry, kind)) = entry.and_then(|e| e.file_type().map(|t| (e, t))) else {
            *left.entry(LeftOut::Unreadable).or_default() += 1;
            continue;
        };
        let kind = if kind.is_dir() {
            Kind::Folder
        } else if kind.is_file() {
            Kind::File
        } else {
            Kind::Other
        };
        out.push((entry.file_name().to_string_lossy().into_owned(), kind));
    }
    Ok(out)
}

/// Looks through `relative` (a folder inside `root`) and the folders in it, `depth` deep so far.
fn walk(root: &Path, relative: &Path, depth: usize, items: &mut Vec<PathBuf>, left: &mut Counts) -> Result<()> {
    crate::progress::check()?;
    if depth > MAX_CONTENT_DEPTH {
        *left.entry(LeftOut::TooDeep).or_default() += 1;
        return Ok(());
    }
    if is_geodatabase_name(relative) {
        items.push(relative.to_path_buf());
        return Ok(());
    }
    let entries = listing(&root.join(relative), left)?;
    walk_files(root, relative, &entries, &|_| false, items, left)?;
    // A hidden folder isn't looked through; one holding something is counted.
    let hidden = entries.iter().filter(|(name, kind)| *kind == Kind::Folder && name.starts_with('.'));
    let held = hidden.filter(|(name, _)| holds_any(&root.join(relative).join(name), left)).count();
    if held > 0 {
        *left.entry(LeftOut::Unrecognised).or_default() += held;
    }
    let mut folders: Vec<PathBuf> = entries
        .iter()
        .filter(|(name, kind)| *kind == Kind::Folder && !name.starts_with('.'))
        .map(|(name, _)| relative.join(name))
        .collect();
    folders.sort();
    for folder in folders {
        walk(root, &folder, depth + 1, items, left)?;
    }
    Ok(())
}

/// [`walk`] of `inside`, a folder within the older version folder `older` (both inside `root`),
/// leaving out each entry the version folder `newest` holds at the same path: a copy, counted with
/// the newest's own. A folder both hold is still looked through, as it may hold other files.
fn walk_older(
    root: &Path,
    older: &Path,
    newest: &Path,
    inside: &Path,
    depth: usize,
    items: &mut Vec<PathBuf>,
    left: &mut Counts,
) -> Result<()> {
    crate::progress::check()?;
    if depth > MAX_CONTENT_DEPTH {
        *left.entry(LeftOut::TooDeep).or_default() += 1;
        return Ok(());
    }
    let relative = older.join(inside);
    let twin = |name: &str| fs::symlink_metadata(root.join(newest).join(inside).join(name)).is_ok();
    let entries: Vec<(String, Kind)> = listing(&root.join(&relative), left)?;
    // Geodatabases (a dataset each) the newest doesn't hold, then files and links it doesn't: these
    // judged among all the older folder holds, as a file's companions may have a twin.
    let geodatabases = entries.iter().filter(|(name, kind)| *kind == Kind::Folder && is_geodatabase_name(Path::new(name)) && !twin(name));
    items.extend(geodatabases.map(|(name, _)| relative.join(name)));
    walk_files(root, &relative, &entries, &twin, items, left)?;
    // A hidden folder isn't looked through; one holding something the newest doesn't is counted.
    let hidden = entries.iter().filter(|(name, kind)| *kind == Kind::Folder && name.starts_with('.') && !twin(name));
    let held = hidden.filter(|(name, _)| holds_any(&root.join(&relative).join(name), left)).count();
    if held > 0 {
        *left.entry(LeftOut::Unrecognised).or_default() += held;
    }
    let mut folders: Vec<&String> = entries
        .iter()
        .filter(|(name, kind)| *kind == Kind::Folder && !name.starts_with('.') && !is_geodatabase_name(Path::new(name)))
        .map(|(name, _)| name)
        .collect();
    folders.sort();
    for folder in folders {
        walk_older(root, older, newest, &inside.join(folder), depth + 1, items, left)?;
    }
    Ok(())
}

/// The datasets among the files (not folders) of `entries`, those of `relative` inside `root`. One
/// that `passed` names isn't looked at itself, but is still a companion of the others.
fn walk_files(
    root: &Path,
    relative: &Path,
    entries: &[(String, Kind)],
    passed: &dyn Fn(&str) -> bool,
    items: &mut Vec<PathBuf>,
    left: &mut Counts,
) -> Result<()> {
    let path = root.join(relative);
    // Every name there, links among them, for a file's companions (a world file, a `.shp`).
    let beside = crate::raster::world::LowercaseNames::new(entries.iter().map(|(name, _)| name.as_str()));
    // The names of the datasets here, without their extensions, and of the styles that may be theirs.
    let geodatabases = entries.iter().filter(|(_, kind)| *kind == Kind::Folder).map(|(name, _)| name.to_lowercase());
    let mut datasets: HashSet<String> = geodatabases.filter_map(|name| name.strip_suffix(".gdb").map(str::to_string)).collect();
    let mut styles: Vec<String> = Vec::new();
    // Hidden files, RustGIS's own marker among them, aren't the package's data.
    for (file, kind) in entries.iter() {
        crate::progress::check()?;
        if passed(file) {
            continue;
        }
        // A hidden file isn't the package's data: one that would be a dataset is counted (not
        // RustGIS's own marker); other hidden files (`.DS_Store`) are passed over.
        if file.starts_with('.') {
            let lowered = file.to_lowercase();
            let (stem, ext) = lowered.rsplit_once('.').unwrap_or((&lowered, ""));
            let data =
                *kind == Kind::File && file != MARKER && matches!(judge(stem, ext, &beside, &path.join(file)), Judged::Data | Judged::Text);
            if data {
                *left.entry(LeftOut::Unrecognised).or_default() += 1;
            }
            continue;
        }
        // A link isn't followed: counted, not opened.
        if *kind == Kind::Other {
            *left.entry(LeftOut::Unrecognised).or_default() += 1;
            continue;
        }
        if *kind != Kind::File {
            continue;
        }
        let lowered = file.to_lowercase();
        let (stem, ext) = lowered.rsplit_once('.').unwrap_or((&lowered, ""));
        if let Some(kind) = LeftOut::of(ext) {
            *left.entry(kind).or_default() += 1;
            continue;
        }
        match judge(stem, ext, &beside, &path.join(file)) {
            Judged::Data => {
                items.push(relative.join(file));
                datasets.insert(stem.to_string());
            }
            Judged::Passed if matches!(ext, "qml" | "sld") => styles.push(stem.to_string()),
            Judged::Passed => {}
            Judged::Unrecognised => *left.entry(LeftOut::Unrecognised).or_default() += 1,
            // It may be a table, which takes the style beside it when added by itself.
            Judged::Text => {
                *left.entry(LeftOut::Text).or_default() += 1;
                datasets.insert(stem.to_string());
            }
        }
    }
    // A style beside a dataset isn't applied to it: counted. One beside nothing is passed over.
    let left_styles = styles.iter().filter(|stem| datasets.contains(*stem)).count();
    if left_styles > 0 {
        *left.entry(LeftOut::Style).or_default() += left_styles;
    }
    Ok(())
}

/// Whether the folder at `path` holds anything: one entry is enough to tell. One that can't be read
/// is counted as [`LeftOut::Unreadable`] in `left` instead, as [`listing`] counts it.
fn holds_any(path: &Path, left: &mut Counts) -> bool {
    match fs::read_dir(path).and_then(|mut entries| entries.next().transpose()) {
        Ok(entry) => entry.is_some(),
        Err(_) => {
            *left.entry(LeftOut::Unreadable).or_default() += 1;
            false
        }
    }
}

/// What a file of a package is to [`contents`].
enum Judged {
    /// A dataset of its own.
    Data,
    /// A part of one (a Shapefile's `.dbf`, a world file, its metadata), notes, or a picture
    /// nothing places: passed over.
    Passed,
    /// A file no reader opens, or an `.xml` that isn't a dataset's metadata or a CityGML model: counted.
    Unrecognised,
    /// A text file, which may be a table: counted, and added by itself to read it as one.
    Text,
}

/// What a file of lowercase `stem` and `ext`, among the lowercase names `beside`, is ([`Judged`]).
fn judge(stem: &str, ext: &str, beside: &crate::raster::world::LowercaseNames<'_>, path: &Path) -> Judged {
    let data = |yes: bool| if yes { Judged::Data } else { Judged::Passed };
    // Metadata and notes, which packages hold beside their data, and a raster's or a dataset's
    // companions: its overviews, world file, coordinate system, header, code page, spatial index
    // or style.
    if matches!(
        ext,
        "html"
            | "htm"
            | "ovr"
            | "aux"
            | "rrd"
            | "lock"
            | "prj"
            | "cpg"
            | "hdr"
            | "sbn"
            | "sbx"
            | "qix"
            | "atx"
            | "fix"
            | "qml"
            | "sld"
            | "md"
    ) || matches!(ext, "tfw" | "tifw" | "tiffw" | "pgw" | "pngw" | "jgw" | "jpgw" | "jpegw" | "wld" | "gfw" | "j2w" | "bpw")
    {
        return Judged::Passed;
    }
    // An `.xml` beside the dataset it describes (`roads.shp.xml`, `dem.tif.aux.xml`) is its
    // metadata. Another is a dataset when its root is a CityGML city model (told by the start of
    // the file, not its name). One that isn't a model is passed over when a folder or file beside
    // it has its name, and counted otherwise. A folder, a text file or a file no reader opens
    // isn't a described dataset, so a model named like one is still added.
    if ext == "xml" {
        let named = beside.contains(stem);
        let describes = stem.ends_with(".aux")
            || stem.ends_with(".shp")
            || (named
                && Path::new(stem).extension().and_then(|e| e.to_str()).is_some_and(|e| !matches!(e, "txt" | "dat") && opened(e))
                && !path.with_extension("").is_dir());
        return if describes {
            Judged::Passed
        } else if is_citygml_file(path) {
            Judged::Data
        } else if named {
            Judged::Passed
        } else {
            Judged::Unrecognised
        };
    }
    // A text file may be a table or notes, which can't be told apart surely (a quoted field may
    // hold separators or lines): counted, and added by itself if it is a table.
    if matches!(ext, "txt" | "dat") {
        return Judged::Text;
    }
    // A Shapefile's companions (its `.dbf` too) belong to its `.shp`.
    if crate::formats::is_companion(ext) && beside.contains(&format!("{stem}.shp")) {
        return Judged::Passed;
    }
    if matches!(ext, "png" | "jpg" | "jpeg") {
        // A picture is a raster only where a world file beside it places it on the map: looked
        // for among the names there first, so a folder of photos isn't listed again for each.
        let world = crate::raster::world::names(Path::new(&format!("{stem}.{ext}")));
        let named = world.iter().any(|w| beside.contains(&w.to_string_lossy().to_lowercase()));
        return data(named && crate::raster::world::places_among(path, beside));
    }
    if opened(ext) { Judged::Data } else { Judged::Unrecognised }
}

/// Whether a reader opens files of the lowercase extension `ext`.
fn opened(ext: &str) -> bool {
    let name = format!("x.{ext}");
    crate::formats::by_extension(ext).is_some()
        || crate::raster::is_raster_name(&name)
        // A raster read through GDAL (ERDAS Imagine, JPEG 2000, netCDF…); a geodatabase is a
        // folder, listed by itself.
        || crate::raster::gdal::is_gdal_raster_name(&name)
}

/// Whether the file at `path` is a CityGML city model, by its root: only the first
/// [`crate::citygml::HEAD_BYTES`] are read. A file that can't be read isn't.
fn is_citygml_file(path: &Path) -> bool {
    let mut head = Vec::new();
    File::open(path)
        .and_then(|file| file.take(crate::citygml::HEAD_BYTES as u64).read_to_end(&mut head))
        .is_ok_and(|_| crate::citygml::looks_like_citygml(&head))
}

/// Whether `path` names a file geodatabase's folder (`….gdb`).
fn is_geodatabase_name(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gdb"))
}

#[cfg(test)]
mod tests;
