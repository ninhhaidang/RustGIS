//! Packages built here for the tests (#4159): 7z archives, LZMA-compressed as ArcGIS writes them,
//! holding `esriinfo/item.pkinfo` and `p20/` with a geodatabase of RustGIS's own test tables and
//! a GeoTIFF. Not an Esri package.

use std::io::Cursor;
use std::sync::Arc;

use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};

use super::*;
use crate::progress::tests::Counted;

thread_local! {
    /// The free and total bytes [`disk_space`] gives on this thread, instead of the disk's.
    pub(super) static DISK_SPACE: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

const PKINFO_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<pkinfo Culture="en-US">
<ID>00000000-0000-0000-0000-000000000000</ID>
<name>Sample</name>
<version>3.1</version>
<size>0</size>
<type>Project Package</type>
<servable>false</servable>
</pkinfo>"#;

/// One entry of a package being built: its name, its bytes (`None`: a folder) and its 7-Zip
/// attributes, if any.
struct Entry {
    name: String,
    data: Option<Vec<u8>>,
    attributes: Option<u32>,
}

fn file(name: &str, data: impl Into<Vec<u8>>) -> Entry {
    Entry { name: name.into(), data: Some(data.into()), attributes: None }
}

fn folder(name: &str) -> Entry {
    Entry { name: name.into(), data: None, attributes: None }
}

/// A 7z archive of `entries`, LZMA-compressed and not solid, as ArcGIS packages are.
fn archive(entries: Vec<Entry>) -> Vec<u8> {
    let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    for e in entries {
        let mut entry = match e.data {
            Some(_) => ArchiveEntry::new_file(&e.name),
            None => ArchiveEntry::new_directory(&e.name),
        };
        if let Some(a) = e.attributes {
            entry.has_windows_attributes = true;
            entry.windows_attributes = a;
        }
        match e.data {
            Some(data) => w.push_archive_entry(entry, Some(Cursor::new(data))).unwrap(),
            None => w.push_archive_entry::<&[u8]>(entry, None).unwrap(),
        };
    }
    w.finish().unwrap().into_inner()
}

/// A 7z archive of `files`, LZMA-compressed in one solid block, in this order.
fn solid_archive(files: Vec<(&str, Vec<u8>)>) -> Vec<u8> {
    let mut w = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
    w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
    let (entries, readers) = files.into_iter().map(|(name, data)| (ArchiveEntry::new_file(name), Cursor::new(data).into())).unzip();
    w.push_archive_entries(entries, readers).unwrap();
    w.finish().unwrap().into_inner()
}

fn geotiff() -> Vec<u8> {
    use crate::raster::{ColorHint, Crs, GeoTransform, Raster};
    let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
    let cells = (0..16u8).map(f32::from).collect();
    let r = Raster::new("dem", 4, 4, vec![cells], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    crate::raster::geotiff::write(&r, 0).unwrap()
}

/// The entries of the sample package: its description, a thumbnail, the project, a geodatabase
/// of one feature class and a GeoTIFF.
fn sample_entries() -> Vec<Entry> {
    let mut entries = vec![
        folder("esriinfo"),
        file("esriinfo/item.pkinfo", PKINFO_XML),
        file("esriinfo/thumbnail/thumbnail.png", b"not really a picture".to_vec()),
        folder("p20"),
        file("p20/sample.aprx", b"a project RustGIS doesn't read yet".to_vec()),
        folder("p20/sample.gdb"),
    ];
    for (name, bytes) in crate::filegdb::tests::one_layer_geodatabase() {
        entries.push(file(&format!("p20/sample.gdb/{name}"), bytes));
    }
    entries.push(file("p20/dem.tif", geotiff()));
    entries
}

/// A folder holding `Sample.ppkx` made of `entries`; the package's path.
fn package_in(dir: &Path, entries: Vec<Entry>) -> PathBuf {
    let path = dir.join("Sample.ppkx");
    fs::write(&path, archive(entries)).unwrap();
    path
}

/// The packages folder the tests unpack to: `Packages` beside the package.
fn packages(package: &Path) -> PathBuf {
    package.parent().unwrap().join("Packages")
}

/// [`super::unpack`], to [`packages`] rather than the user's documents.
fn unpack(package: &Path) -> Result<Unpacked> {
    unpack_within(package, &packages(package), Limits::default())
}

/// The names in `dir`'s packages folder, sorted; none when it hasn't been made.
fn in_packages(dir: &Path) -> Vec<String> {
    let folder = dir.join("Packages");
    if folder.exists() { names(&folder) } else { Vec::new() }
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// Asserts `unpack` of `package` failed with a message holding `words`, and wrote nothing beside
/// it or in the packages folder.
fn refused(package: &Path, limits: Limits, words: &str) {
    let dir = package.parent().unwrap();
    // The packages folder itself may be made: it is RustGIS's.
    let beside = || names(dir).into_iter().filter(|n| n != "Packages").collect::<Vec<_>>();
    let before = (beside(), in_packages(dir));
    let e = unpack_within(package, &packages(package), limits).unwrap_err().to_string();
    assert!(e.contains(words), "{e:?} should say {words:?}");
    assert!(e.contains("Sample.ppkx"), "{e:?} names the package");
    assert_eq!((beside(), in_packages(dir)), before, "nothing written");
}

#[test]
fn a_package_unpacks_to_the_packages_folder_and_its_data_reads() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let unpacked = unpack(&package).unwrap();
    assert_eq!(unpacked.folder, dir.path().join("Packages/Sample"));
    assert_eq!(unpacked.info, PackageInfo { name: "Sample".into(), kind: "Project Package".into(), version: "3.1".into() });
    assert!(!unpacked.reused);
    assert_eq!(unpacked.entries, sample_entries().len());
    assert_eq!(names(dir.path()), ["Packages", "Sample.ppkx"], "nothing beside the package");
    assert_eq!(in_packages(dir.path()), ["Sample"], "no unpacking folder is left");
    assert!(!unpacked.folder.join(STAMP).exists(), "nor its stamp");
    let p20 = unpacked.folder.join("p20");
    assert_eq!(names(&p20), ["dem.tif", "sample.aprx", "sample.gdb"]);
    let gdb = crate::filegdb::read_dir(&p20.join("sample.gdb"), None).unwrap();
    assert_eq!(gdb.layers.len(), 1);
    assert_eq!(gdb.layers[0].0.name, "Parcels");
    let tif = fs::read(p20.join("dem.tif")).unwrap();
    assert_eq!(tif, geotiff());
    let r = crate::raster::read_tiff_with_sidecar("dem.tif", &tif, None).unwrap();
    assert_eq!((r.width, r.height), (4, 4));
}

#[test]
fn empty_files_and_folders_unpack() {
    let dir = tempfile::tempdir().unwrap();
    let mut entries = sample_entries();
    entries.push(file("p20/empty.txt", Vec::new()));
    entries.push(folder("p20/empty"));
    entries.push(file("p20/z_last_empty.txt", Vec::new()));
    let unpacked = unpack(&package_in(dir.path(), entries)).unwrap();
    assert_eq!(fs::read(unpacked.folder.join("p20/empty.txt")).unwrap(), b"");
    assert_eq!(fs::read(unpacked.folder.join("p20/z_last_empty.txt")).unwrap(), b"");
    assert!(unpacked.folder.join("p20/empty").is_dir());
}

#[test]
fn a_second_open_reuses_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let first = unpack(&package).unwrap();
    // Something the first unpack didn't write shows the second doesn't write again.
    fs::write(first.folder.join("p20/note.txt"), "mine").unwrap();
    let second = unpack(&package).unwrap();
    assert!(second.reused);
    assert_eq!((second.folder.as_path(), second.entries, second.bytes), (first.folder.as_path(), first.entries, first.bytes));
    assert_eq!(second.info, first.info);
    assert_eq!(fs::read_to_string(first.folder.join("p20/note.txt")).unwrap(), "mine");
    assert_eq!(in_packages(dir.path()), ["Sample"]);
}

#[test]
fn another_package_of_the_name_goes_to_a_numbered_folder_and_each_is_found_again() {
    let dir = tempfile::tempdir().unwrap();
    // A folder of the user's, of the package's name, in the packages folder.
    fs::create_dir_all(dir.path().join("Packages/Sample")).unwrap();
    fs::write(dir.path().join("Packages/Sample/mine.txt"), "mine").unwrap();
    let package = package_in(dir.path(), sample_entries());
    let first = unpack(&package).unwrap();
    assert_eq!(first.folder, dir.path().join("Packages/Sample (2)"));
    assert_eq!(names(&dir.path().join("Packages/Sample")), ["mine.txt"], "the user's folder is left as it is");

    // Another package of that name: a new download, say.
    let other_dir = dir.path().join("downloads");
    fs::create_dir(&other_dir).unwrap();
    let mut other = sample_entries();
    other.push(file("p20/extra.txt", "new"));
    let other_package = other_dir.join("Sample.ppkx");
    fs::write(&other_package, archive(other)).unwrap();
    let second = unpack_within(&other_package, &packages(&package), Limits::default()).unwrap();
    assert_eq!(second.folder, dir.path().join("Packages/Sample (3)"));
    assert!(second.folder.join("p20/extra.txt").exists());

    // Each is found again by its marker.
    assert_eq!(unpack(&package).unwrap().folder, first.folder);
    assert_eq!(unpack_within(&other_package, &packages(&package), Limits::default()).unwrap().folder, second.folder);
    assert_eq!(in_packages(dir.path()), ["Sample", "Sample (2)", "Sample (3)"]);
}

#[test]
fn a_package_whose_name_differs_only_in_case_or_form_counts_the_folder_as_taken() {
    let dir = tempfile::tempdir().unwrap();
    // `Chile`, a folder of the user's; then `chile.ppkx` and `CHILE.ppkx` (two other packages), and
    // `Chile` written with an `é`-like combining mark in another Unicode form.
    fs::create_dir_all(dir.path().join("Packages/Chile")).unwrap();
    let make = |name: &str, extra: &str| {
        let mut entries = sample_entries();
        entries.push(file("p20/which.txt", extra));
        let package = dir.path().join(name);
        fs::write(&package, archive(entries)).unwrap();
        package
    };
    let lower = make("chile.ppkx", "lower");
    let first = unpack(&lower).unwrap();
    assert_eq!(first.folder, dir.path().join("Packages/chile (2)"));
    let upper = make("CHILE.ppkx", "upper");
    assert_eq!(unpack(&upper).unwrap().folder, dir.path().join("Packages/CHILE (3)"));
    // Each is found again, and the user's folder is left as it is.
    assert!(unpack(&lower).unwrap().reused);
    assert_eq!(unpack(&upper).unwrap().folder, dir.path().join("Packages/CHILE (3)"));
    assert!(fs::read_dir(dir.path().join("Packages/Chile")).unwrap().next().is_none());

    assert_eq!(Place::number("caf\u{e9}", "cafe\u{301} (4)"), Some(4));
    assert_eq!(Place::number("Chile", "CHILE"), Some(1));
    assert_eq!(Place::number("Chile", "Chile (1)"), None);
    assert_eq!(Place::number("Chile", "Chile (x)"), None);
    assert_eq!(Place::number("Chile", "Chilean"), None);
}

#[test]
fn entries_leading_out_of_the_folder_are_refused_and_nothing_is_written() {
    for (name, why) in [
        ("../evil.txt", "leads out of the folder"),
        ("p20/../../evil.txt", "leads out of the folder"),
        ("p20\\..\\..\\evil.txt", "leads out of the folder"),
        ("/tmp/evil.txt", "absolute path"),
        ("\\evil.txt", "absolute path"),
        ("C:/evil.txt", "drive"),
        ("p20/file.txt:stream", "drive or a stream"),
        ("p20/CON", "Windows"),
        ("p20/com¹", "Windows"),
        ("p20/LPT³.txt", "Windows"),
        ("p20/Com²", "Windows"),
        ("p20/evil.", "Windows"),
        ("p20/a\u{7}b", "control character"),
        ("p20/what?.txt", "Windows doesn't allow"),
        ("p20/a<b>.txt", "Windows doesn't allow"),
        ("p20/\"quoted\"", "Windows doesn't allow"),
        ("p20/a|b", "Windows doesn't allow"),
        ("p20/*", "Windows doesn't allow"),
        (&format!("p20/{}.txt", "a".repeat(252)), "longer than 255 bytes"),
        (MARKER, "RustGIS keeps"),
        (STAMP, "RustGIS keeps"),
        (".rustgis-package.json/inside.txt", "RustGIS keeps"),
        (".RUSTGIS-UNPACKING.JSON/inside.txt", "RustGIS keeps"),
    ] {
        let outer = tempfile::tempdir().unwrap();
        let dir = outer.path().join("inner");
        fs::create_dir(&dir).unwrap();
        let mut entries = sample_entries();
        // After ordinary entries, so a reader writing as it goes would have started.
        entries.push(file(name, "evil"));
        let package = package_in(&dir, entries);
        refused(&package, Limits::default(), why);
        assert_eq!(names(outer.path()), ["inner"], "{name}: nothing outside the folder");
    }
}

#[test]
fn links_and_special_files_are_refused() {
    const UNIX: u32 = 0x8000;
    for attributes in [UNIX | (0o120_777 << 16), UNIX | (0o020_644 << 16), UNIX | (0o010_644 << 16), 0x400, 0x40] {
        let dir = tempfile::tempdir().unwrap();
        let mut entries = sample_entries();
        entries.push(Entry { name: "p20/link".into(), data: Some(b"/etc/passwd".to_vec()), attributes: Some(attributes) });
        let package = package_in(dir.path(), entries);
        refused(&package, Limits::default(), "link or a special file");
    }
    // An ordinary file's and folder's attributes are no reason to refuse.
    let dir = tempfile::tempdir().unwrap();
    let mut entries = sample_entries();
    entries.push(Entry { name: "p20/plain.txt".into(), data: Some(b"x".to_vec()), attributes: Some(UNIX | (0o100_644 << 16) | 0x20) });
    entries.push(Entry { name: "p20/sub".into(), data: None, attributes: Some(UNIX | (0o040_755 << 16) | 0x10) });
    assert!(unpack(&package_in(dir.path(), entries)).is_ok());
}

#[test]
fn two_entries_on_one_file_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut entries = sample_entries();
    entries.push(file("p20/DEM.tif", "again, in other letters"));
    refused(&package_in(dir.path(), entries), Limits::default(), "same file as another");
    // One name in its two Unicode forms: `é` as one character, and as `e` and an accent.
    let dir = tempfile::tempdir().unwrap();
    let mut entries = sample_entries();
    entries.push(file("p20/caf\u{e9}.txt", "one"));
    entries.push(file("p20/cafe\u{301}.txt", "two"));
    refused(&package_in(dir.path(), entries), Limits::default(), "same file as another");
}

#[test]
fn a_file_where_another_entry_needs_a_folder_is_refused_in_either_order() {
    let cases: [(Vec<Entry>, &str); 4] = [
        (vec![file("p20/data", "a file"), file("p20/data/inside.txt", "under it")], "inside a file another entry names"),
        (vec![file("p20/data/inside.txt", "under it"), file("p20/data", "a file")], "a folder another entry names or lies in"),
        (vec![folder("p20/data"), file("p20/Data", "a file")], "a folder another entry names or lies in"),
        (vec![file("p20/data", "a file"), folder("p20/DATA")], "names as a folder a file"),
    ];
    for (extra, words) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut entries = sample_entries();
        entries.extend(extra);
        refused(&package_in(dir.path(), entries), Limits::default(), words);
    }
}

#[test]
fn past_the_entry_or_size_limit_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let count = sample_entries().len();
    refused(&package, Limits { entries: count - 1, ..Limits::default() }, &format!("holds {count} entries"));
    let bytes: u64 = sample_entries().iter().map(|e| e.data.as_ref().map_or(0, |d| d.len() as u64)).sum();
    refused(&package, Limits { bytes: bytes - 1, ..Limits::default() }, &format!("unpacks to {bytes} bytes"));
    // At the limits exactly, it unpacks.
    assert!(unpack_within(&package, &packages(&package), Limits { entries: count, bytes, ..Limits::default() }).is_ok());
}

#[test]
fn past_the_bytes_of_names_is_refused_and_cancel_while_checking_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    // A small bound on the paths kept while checking: refused before anything is written.
    refused(&package, Limits { names: 100, ..Limits::default() }, "or unpack it with 7-Zip");

    // Many entries deep in one chain: each folder is kept once, so the default bound holds them.
    let dir = tempfile::tempdir().unwrap();
    let chain = "d/".repeat(MAX_DEPTH - 2);
    let mut entries = sample_entries();
    entries.extend((0..500).map(|i| file(&format!("{chain}f{i}"), "x")));
    let unpacked = unpack(&package_in(dir.path(), entries)).unwrap();
    assert!(unpacked.folder.join(format!("{chain}f499")).is_file());

    // Cancel at the first look, which is while the entries are checked.
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let probe = Arc::new(Counted { after_checks: Some(0), ..Default::default() });
    {
        let _g = progress::install(Some(probe.clone() as Arc<dyn progress::Probe>));
        assert!(matches!(unpack(&package), Err(DataError::Cancelled)));
    }
    assert_eq!(probe.checks.load(std::sync::atomic::Ordering::Relaxed), 1, "cancelled at the first entry's check");
    assert_eq!(names(dir.path()), ["Sample.ppkx"]);
    assert!(in_packages(dir.path()).is_empty());
}

#[test]
fn a_description_split_by_a_comment_or_cdata_reads_whole() {
    let xml = PKINFO_XML.replace("<name>Sample</name>", "<name>Sam<!-- a note -->ple <![CDATA[& Co]]></name>");
    assert_eq!(read_pkinfo("x", xml.as_bytes()).unwrap().name, "Sample & Co");
}

#[test]
fn a_description_nested_past_the_xml_limit_is_refused() {
    let depth = crate::xml::MAX_DEPTH * 40;
    let xml = format!(
        "<pkinfo><name>x</name><type>Project Package</type><version>1</version>{}{}</pkinfo>",
        "<a>".repeat(depth),
        "</a>".repeat(depth)
    );
    let e = read_pkinfo("Sample.ppkx", xml.as_bytes()).unwrap_err().to_string();
    assert!(e.contains("isn't XML") && e.contains(crate::xml::TOO_DEEP), "{e}");
}

#[test]
fn a_package_the_disk_has_no_room_for_is_refused_before_anything_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let bytes: u64 = sample_entries().iter().map(|e| e.data.as_ref().map_or(0, |d| d.len() as u64)).sum();
    let gib = 1u64 << 30;
    // Free space for the package and less than the spare 1 GiB: refused, with nothing made.
    DISK_SPACE.with(|d| d.set(Some((bytes + gib - 1, 10 * gib))));
    let e = unpack(&package).unwrap_err().to_string();
    assert!(e.contains("Sample.ppkx: unpacking needs") && e.contains(dirs::PACKAGES_ENV), "{e}");
    assert_eq!(names(dir.path()), ["Sample.ppkx"], "not even the packages folder");
    // On a large disk the spare is 5% of it.
    DISK_SPACE.with(|d| d.set(Some((bytes + 2 * gib, 60 * gib))));
    assert!(unpack(&package).unwrap_err().to_string().contains("3.0 GiB of which is kept spare"));
    // On a very large disk, no more than 4 GiB: a small package on a 2 TB disk with 12 GiB free.
    DISK_SPACE.with(|d| d.set(Some((bytes + 3 * gib, 2048 * gib))));
    assert!(unpack(&package).unwrap_err().to_string().contains("4.0 GiB of which is kept spare"));
    // With room, it unpacks.
    DISK_SPACE.with(|d| d.set(Some((bytes + 12 * gib, 2048 * gib))));
    let unpacked = unpack(&package);
    DISK_SPACE.with(|d| d.set(None));
    assert!(!unpacked.unwrap().reused);
    // The disk's own space is read here: this folder's disk has room for a small package.
    // On every system the tests run on (Windows too, where the path's resolved form differs).
    assert!(disk_space(dir.path()).is_some_and(|(free, total)| free <= total), "the disk holding a folder is found");
}

#[test]
fn a_package_named_at_length_reuses_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let long = "N".repeat(70_000);
    let mut entries = sample_entries();
    entries[1] = file("esriinfo/item.pkinfo", PKINFO_XML.replace("<name>Sample</name>", &format!("<name>{long}</name>")));
    let package = package_in(dir.path(), entries);
    assert_eq!(unpack(&package).unwrap().info.name, long);
    let again = unpack(&package).unwrap();
    assert!(again.reused);
    assert_eq!(again.info.name, long);
}

#[test]
fn damaged_data_is_said_so_whatever_kind_of_error_the_decoder_gives() {
    use std::io::{Error, ErrorKind as K};
    for kind in [K::InvalidData, K::InvalidInput, K::UnexpectedEof, K::Other, K::Unsupported, K::OutOfMemory] {
        let e = damaged("Sample.ppkx", sevenz_rust2::Error::Io(Error::new(kind, "bad"), "".into())).to_string();
        assert!(e.contains("Sample.ppkx: the package is damaged"), "{kind:?}: {e}");
    }
    let e = damaged("Sample.ppkx", sevenz_rust2::Error::Io(Error::from_raw_os_error(5), "".into()));
    assert!(matches!(e, DataError::Io(_)), "an error from the system is the computer's: {e}");
}

#[test]
fn a_damaged_or_foreign_package_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("Sample.ppkx");

    fs::write(&package, "").unwrap();
    refused(&package, Limits::default(), "not an ArcGIS package");
    fs::write(&package, "PK\u{3}\u{4} a zip, or anything else, long enough for a header").unwrap();
    refused(&package, Limits::default(), "not an ArcGIS package");

    // A 7z archive, but not a package.
    fs::write(&package, archive(vec![file("readme.txt", "hello")])).unwrap();
    refused(&package, Limits::default(), "has no esriinfo/item.pkinfo");

    // A package of a kind RustGIS doesn't open, and descriptions that can't be read.
    for (pkinfo, words) in [
        (PKINFO_XML.replace("Project Package", "Geoprocessing Package"), "of type \"Geoprocessing Package\""),
        (PKINFO_XML.replace("Project Package", &"x".repeat(10_000)), &format!("of type \"{}…\"", "x".repeat(80))),
        (PKINFO_XML.replace("<name>Sample</name>", ""), "has no name"),
        (PKINFO_XML.replace("<version>3.1</version>", ""), "has no version"),
        ("<pkinfo><name>x".to_string(), "isn't XML"),
        ("<other/>".to_string(), "isn't a package description"),
    ] {
        let mut entries = sample_entries();
        entries[1] = file("esriinfo/item.pkinfo", pkinfo);
        fs::write(&package, archive(entries)).unwrap();
        refused(&package, Limits::default(), words);
    }

    // Damaged: cut short, and a byte changed in an entry's compressed data.
    let good = archive(sample_entries());
    fs::write(&package, &good[..good.len() / 2]).unwrap();
    refused(&package, Limits::default(), "damaged");
    let mut flipped = good.clone();
    let at = flipped.len() / 2;
    flipped[at] ^= 0xFF;
    fs::write(&package, &flipped).unwrap();
    refused(&package, Limits::default(), "damaged");
}

#[test]
fn a_description_with_a_byte_order_mark_and_other_case_reads() {
    let xml = format!("\u{feff}{}", PKINFO_XML.replace("<type>Project Package</type>", "<Type>map package</Type>"));
    let info = read_pkinfo("x", xml.as_bytes()).unwrap();
    assert_eq!(info.kind, "Map Package");
}

#[test]
fn a_cancelled_unpack_leaves_nothing_and_the_next_one_unpacks() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let probe = Counted::cancelling_after(1);
    {
        let _g = progress::install(Some(probe.clone() as Arc<dyn progress::Probe>));
        assert!(matches!(unpack(&package), Err(DataError::Cancelled)));
    }
    assert!(probe.total.load(std::sync::atomic::Ordering::Relaxed) > 0, "the bytes are counted");
    assert!(in_packages(dir.path()).is_empty(), "no folder, finished or not");
    let unpacked = unpack(&package).unwrap();
    assert!(!unpacked.reused);
    assert!(unpacked.folder.join("p20/dem.tif").is_file());
}

#[test]
fn a_description_after_a_large_entry_in_a_solid_block_reads_and_cancels() {
    let large = vec![7u8; 8 << 20];
    let solid = solid_archive(vec![("p20/large.bin", large.clone()), ("esriinfo/item.pkinfo", PKINFO_XML.into())]);
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("Sample.ppkx");
    fs::write(&package, &solid).unwrap();

    // Reaching the description decodes the 8 MiB before it, in pieces, each one asked about.
    let probe = Arc::new(Counted { after_checks: Some(3), ..Default::default() });
    {
        let _g = progress::install(Some(probe.clone() as Arc<dyn progress::Probe>));
        assert!(matches!(unpack(&package), Err(DataError::Cancelled)));
    }
    assert_eq!(probe.total.load(std::sync::atomic::Ordering::Relaxed), 0, "cancelled before the entries were written");
    assert!(in_packages(dir.path()).is_empty());

    let unpacked = unpack(&package).unwrap();
    assert_eq!(unpacked.info.name, "Sample");
    assert_eq!(fs::read(unpacked.folder.join("p20/large.bin")).unwrap(), large);
}

/// A stage of an unpack to `dir/Packages/Sample` that ended without cleaning up: made as an unpack
/// makes it, with half its data written, and no longer locked.
fn abandoned(dir: &Path) -> PathBuf {
    let packages = dir.join("Packages");
    fs::create_dir_all(&packages).unwrap();
    let mut staging = Staging::create_as("Sample.ppkx", &packages.join("Sample"), u32::MAX).unwrap();
    let folder = staging.path.clone();
    drop(staging.lock.take());
    std::mem::forget(staging);
    fs::create_dir_all(folder.join("p20")).unwrap();
    fs::write(folder.join("p20/half.bin"), "half").unwrap();
    folder
}

/// Sets `folder`'s and its stamp's times two hours back.
#[cfg(unix)]
fn age(folder: &Path) {
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
    for p in [folder.join(STAMP), folder.to_path_buf()] {
        File::open(&p).unwrap().set_modified(then).unwrap();
    }
}

#[test]
fn only_a_stage_no_unpack_holds_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let packages = dir.path().join("Packages");
    let left = abandoned(dir.path());
    // One an unpack is writing: its stamp is locked.
    let busy = Staging::create_as("Sample.ppkx", &packages.join("Sample"), u32::MAX - 1).unwrap();
    // One without a stamp, and a finished folder named like a stage.
    let unstamped = packages.join(".Sample.unpacking-7-0");
    fs::create_dir_all(&unstamped).unwrap();
    let host = sysinfo::System::host_name().unwrap();
    let ours = serde_json::json!({"host": host, "pid": 8, "package": "Sample"}).to_string();
    let finished = packages.join(".Sample.unpacking-8-0");
    fs::create_dir_all(&finished).unwrap();
    fs::write(finished.join(MARKER), "{}").unwrap();
    fs::write(finished.join(STAMP), &ours).unwrap();
    // Unlocked and old, but another computer's (on a shared folder) or another package's.
    let stamped = |n: u32, stamp: serde_json::Value| {
        let folder = packages.join(format!(".Sample.unpacking-9-{n}"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(STAMP), stamp.to_string()).unwrap();
        folder
    };
    let elsewhere = stamped(0, serde_json::json!({"host": "another-computer", "pid": 9, "package": "Sample"}));
    let other_package = stamped(1, serde_json::json!({"host": host, "pid": 9, "package": "Other"}));
    let numbered = stamped(2, serde_json::json!({"host": host, "pid": 9, "package": "Sample (2)"}));
    let unreadable = stamped(3, serde_json::json!("not a stamp"));

    Staging::remove_left_behind(&packages, "Sample", LEFT_FOR);
    assert!(left.exists(), "a stage changed within the hour is kept");

    Staging::remove_left_behind(&packages, "Sample", std::time::Duration::ZERO);
    assert!(!left.exists(), "one no unpack holds is removed");
    assert!(busy.path.exists(), "one an unpack holds is kept");
    assert!(unstamped.exists(), "one without a stamp is kept");
    assert!(finished.exists(), "a finished folder is kept");
    assert!(elsewhere.exists(), "another computer's is kept");
    assert!(other_package.exists(), "another package's is kept");
    assert!(!numbered.exists(), "one of another package of the name, `Sample (2)`, is this name's");
    assert!(unreadable.exists(), "one with an unreadable stamp is kept");
}

#[test]
fn a_finished_folder_named_like_a_stage_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    // A package whose name is a stage's: its folder is finished, with its marker.
    let odd = dir.path().join(format!(".Sample.unpacking-{}-0.ppkx", u32::MAX));
    fs::write(&odd, archive(sample_entries())).unwrap();
    let finished = unpack(&odd).unwrap().folder;
    fs::write(finished.join("p20/edits.txt"), "the user's").unwrap();
    Staging::remove_left_behind(&packages(&odd), "Sample", std::time::Duration::ZERO);
    let package = package_in(dir.path(), sample_entries());
    unpack(&package).unwrap();
    assert!(finished.join("p20/edits.txt").exists(), "a finished folder is never a stage");
}

#[cfg(unix)]
#[test]
fn a_reuse_removes_a_stage_left_behind_too() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    unpack(&package).unwrap();
    let left = abandoned(dir.path());
    age(&left);
    assert!(unpack(&package).unwrap().reused);
    assert!(!left.exists());
}

#[test]
fn a_stage_removed_while_it_is_written_fails_the_unpack() {
    /// Removes the stage being written to once some bytes are counted, as another computer's
    /// cleanup could.
    struct Remover(PathBuf, std::sync::atomic::AtomicBool);
    impl progress::Probe for Remover {
        fn cancelled(&self) -> bool {
            false
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {
            if !self.1.swap(true, std::sync::atomic::Ordering::Relaxed) {
                for item in fs::read_dir(&self.0).unwrap().flatten() {
                    if item.file_name().to_string_lossy().contains(".unpacking-") {
                        fs::remove_dir_all(item.path()).unwrap();
                    }
                }
            }
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let remover = Arc::new(Remover(packages(&package), Default::default()));
    {
        let _g = progress::install(Some(remover.clone() as Arc<dyn progress::Probe>));
        assert!(unpack(&package).is_err(), "an unpack whose folder went doesn't finish");
    }
    assert!(remover.1.load(std::sync::atomic::Ordering::Relaxed));
    assert!(in_packages(dir.path()).is_empty(), "no folder is taken for finished");
    assert!(!unpack(&package).unwrap().reused, "the next open unpacks it whole");
}

#[test]
fn a_package_with_a_long_name_unpacks() {
    let dir = tempfile::tempdir().unwrap();
    // 250 bytes before the extension: a stage named after it all wouldn't fit in a file name.
    let package = dir.path().join(format!("{}.ppkx", "é".repeat(125)));
    fs::write(&package, archive(sample_entries())).unwrap();
    let unpacked = unpack(&package).unwrap();
    assert!(unpacked.folder.join("p20/dem.tif").is_file());
    let prefix = Staging::prefix(&unpacked.folder);
    assert!(prefix.len() + format!("{}-999", u32::MAX).len() <= 255, "{prefix}");
    assert_ne!(Staging::prefix(&dir.path().join("é".repeat(126))), prefix, "the hash tells long names apart");
}

#[test]
fn too_deep_or_too_long_a_path_is_refused() {
    for name in ["a/".repeat(MAX_DEPTH) + "x", format!("{}/x", "a".repeat(200)).repeat(MAX_PATH_BYTES / 200 + 1)] {
        let dir = tempfile::tempdir().unwrap();
        let mut entries = sample_entries();
        entries.push(file(&name, "deep"));
        refused(&package_in(dir.path(), entries), Limits::default(), "deeper than 64 folders or longer than 4096 bytes");
    }
}

#[test]
fn a_disk_failure_while_an_entry_is_read_is_the_computers() {
    /// Hands out some data, then fails as `error` says.
    struct Failing(u8, fn() -> std::io::Error);
    impl Read for Failing {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0 == 0 {
                return Err((self.1)());
            }
            self.0 -= 1;
            buf[0] = b'x';
            Ok(1)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let entry = ArchiveEntry::new_file("p20/data.bin");
    let relative = Path::new("p20/data.bin");
    let e = write_entry("Sample.ppkx", dir.path(), relative, &entry, &mut Failing(3, || std::io::Error::from_raw_os_error(5))).unwrap_err();
    assert!(
        matches!(&e, DataError::Io(io) if io.raw_os_error().is_none() && io.to_string().contains("Sample.ppkx: reading the package failed")),
        "{e}"
    );
    fs::remove_file(dir.path().join(relative)).unwrap();
    let e = write_entry(
        "Sample.ppkx",
        dir.path(),
        relative,
        &entry,
        &mut Failing(3, || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad block")),
    )
    .unwrap_err();
    assert!(e.to_string().contains("Sample.ppkx: the package is damaged: bad block"), "{e}");
}

#[test]
fn a_computer_failure_names_the_package() {
    let e = damaged("Sample.ppkx", sevenz_rust2::Error::Io(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied"), "".into()));
    assert!(matches!(&e, DataError::Io(io) if io.kind() == std::io::ErrorKind::PermissionDenied));
    let text = e.to_string();
    assert!(text.contains("Sample.ppkx: reading the package failed"), "{text}");
    assert!(text.contains("isn't allowed"), "the advice for its kind is kept: {text}");
}

#[test]
fn many_short_names_deep_are_refused_within_the_memory_they_are_given() {
    // 200,000 entries, each in its own chain 63 folders deep of one-letter names: millions of
    // paths, each costing more to keep than its few bytes.
    let entries: Vec<ArchiveEntry> = (0..199_999u32)
        .map(|i| ArchiveEntry::new_file(&format!("{i}/{}f", "a/".repeat(MAX_DEPTH - 2))))
        .chain([ArchiveEntry::new_file(PKINFO)])
        .collect();
    let names = 16 << 20;
    let e = plan("Sample.ppkx", &entries, Limits { names, ..Limits::default() }).err().unwrap().to_string();
    assert!(e.contains("more memory than there is room for"), "{e}");
}

#[test]
fn a_package_named_like_a_windows_device_is_refused() {
    for name in ["CON.ppkx", "aux.mpkx", "Com1.lpkx", "LPT³.ppkx"] {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join(name);
        fs::write(&package, archive(sample_entries())).unwrap();
        let e = unpack(&package).unwrap_err().to_string();
        assert!(e.contains("names a device on Windows"), "{name}: {e}");
        assert_eq!(names(dir.path()), [name]);
    }
}

#[test]
fn a_package_named_only_by_its_extension_is_refused() {
    // `..ppkx`'s stem is `.`; `....ppkx`'s and `   .ppkx`'s trim to nothing.
    for name in ["..ppkx", "....ppkx", "   .ppkx"] {
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join(name);
        fs::write(&package, archive(sample_entries())).unwrap();
        let e = unpack(&package).unwrap_err().to_string();
        assert!(e.contains("needs a file name"), "{name}: {e}");
        assert_eq!(names(dir.path()), [name], "{name}: nothing written");
    }
}

#[test]
fn a_package_without_an_extension_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("Sample");
    fs::write(&package, archive(sample_entries())).unwrap();
    let e = unpack(&package).unwrap_err().to_string();
    assert!(e.contains("extension"), "{e:?}");
    assert_eq!(names(dir.path()), ["Sample"]);
}

#[test]
fn a_second_open_takes_the_description_from_the_marker() {
    let dir = tempfile::tempdir().unwrap();
    let package = package_in(dir.path(), sample_entries());
    let first = unpack(&package).unwrap();
    // Damage the description's compressed data, the archive's first, just past the start header:
    // a reuse that decoded it would fail.
    let good = fs::read(&package).unwrap();
    let mut bytes = good.clone();
    bytes[40] ^= 0xFF;
    fs::write(&package, &bytes).unwrap();
    let second = unpack(&package).unwrap();
    assert!(second.reused);
    assert_eq!(second.info, first.info);

    // A marker without the description (this change's first format) decodes it again: here, the
    // damage shows; on the intact package, the folder is reused.
    let marker = first.folder.join(MARKER);
    let mut v: serde_json::Value = serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
    v["version"] = 1.into();
    v.as_object_mut().unwrap().remove("info");
    fs::write(&marker, v.to_string()).unwrap();
    let e = unpack(&package).unwrap_err().to_string();
    assert!(e.contains("damaged"), "{e:?}");
    fs::write(&package, &good).unwrap();
    let third = unpack(&package).unwrap();
    assert!(third.reused);
    assert_eq!(third.info, first.info);
}

#[test]
fn hostile_bytes_never_panic_or_leave_a_folder() {
    let good = archive(sample_entries());
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("Sample.ppkx");
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    for round in 0..200 {
        let mut bytes = good.clone();
        for _ in 0..1 + round % 4 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let at = (seed as usize) % bytes.len();
            bytes[at] = (seed >> 32) as u8;
        }
        fs::write(&package, &bytes).unwrap();
        if unpack(&package).is_ok() {
            fs::remove_dir_all(dir.path().join("Packages/Sample")).unwrap();
        }
        assert!(in_packages(dir.path()).is_empty(), "round {round}");
    }
}

/// A folder of `files` (empty ones; a name ending in `/` a folder).
fn folder_of(files: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for f in files {
        let path = dir.path().join(f);
        if f.ends_with('/') {
            fs::create_dir_all(&path).unwrap();
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
        }
    }
    dir
}

#[test]
fn a_package_s_contents_are_its_common_data_and_its_newest_version_folder() {
    let dir = folder_of(&[
        "esriinfo/item.pkinfo",
        "esriinfo/thumbnail/thumbnail.png",
        "commondata/shared.gdb/a00000001.gdbtable",
        "commondata/userdata/towns.shp",
        "commondata/userdata/towns.dbf",
        "commondata/userdata/towns.shx",
        "commondata/userdata/towns.shp.xml",
        "commondata/userdata/notes.txt",
        "commondata/userdata/lookup.dbf",
        "p20/old.aprx",
        "p20/chile.gdb/a00000001.gdbtable",
        "p30/chile.aprx",
        "p30/chile.mapx",
        "p30/chile.gdb/a00000001.gdbtable",
        "p30/rasters/dem.tif",
        "p30/rasters/dem.tif.aux.xml",
        "p30/rasters/photo.jpg",
        "p30/tools.atbx",
        "p30/styles/house.stylx",
        "other/stray.shp",
    ]);
    let found = contents(dir.path()).unwrap();
    let items: Vec<String> = found.items.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(
        items,
        [
            "commondata/shared.gdb",
            "commondata/userdata/lookup.dbf",
            "commondata/userdata/towns.shp",
            "p30/chile.gdb",
            "p30/rasters/dem.tif"
        ]
    );
    assert_eq!(found.version.as_deref(), Some("p30"));
    assert_eq!(found.other_versions, ["p20"]);
    // In the folders looked through: the project and map, a toolbox, a style; not p20's project.
    // `other/stray.shp` lies outside them and is counted; p20's data isn't (an older version). The
    // notes, a text file, are counted too: they may be a table.
    assert_eq!(
        found.left_out,
        [(LeftOut::Document, 2), (LeftOut::Toolbox, 1), (LeftOut::Style, 1), (LeftOut::Outside, 1), (LeftOut::Text, 1)]
    );
}

#[test]
fn versions_are_told_apart_by_number_and_a_package_without_them_is_looked_through_whole() {
    let dir = folder_of(&["v10/a.shp", "v107/b.shp", "V9/c.shp"]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.version.as_deref(), Some("v107"));
    assert_eq!(found.other_versions, ["v10", "V9"]);
    assert_eq!(found.items, [PathBuf::from("v107/b.shp")]);

    // RustGIS's own marker, and other hidden files and folders, aren't the package's data.
    let dir = folder_of(&["esriinfo/item.pkinfo", "data/roads.geojson", "parcels.gpkg", "readme.txt", MARKER, ".hidden/x.geojson"]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.version, None);
    assert_eq!(found.items, [PathBuf::from("data/roads.geojson"), PathBuf::from("parcels.gpkg")]);
    // The text file is counted (it may be a table), and the hidden folder holding a dataset; the
    // marker isn't.
    assert_eq!(found.left_out, [(LeftOut::Outside, 1), (LeftOut::Text, 1)]);
}

#[test]
fn data_outside_the_folders_looked_through_or_too_deep_is_counted() {
    let deep = format!("p30/{}x.geojson", "d/".repeat(MAX_CONTENT_DEPTH + 1));
    let deep_outside = format!("extras/{}y.geojson", "d/".repeat(MAX_CONTENT_DEPTH + 1));
    let dir = folder_of(&[
        "p30/a.geojson",
        "p20/old.geojson",
        "extras/b.geojson",
        "extras/more/c.shp",
        "empty/readme.txt",
        "parcels.gpkg",
        "extras/old.aprx",
        "house.stylx",
        "p30/legacy.mdb",
        "p30/a.prj",
        "p30/.hidden.geojson",
        "p30/.DS_Store",
        "p20/a.geojson",
        &deep,
        &deep_outside,
    ]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/a.geojson")]);
    // Two datasets in `extras`, one beside the folders and one only in the older version (not its
    // copy of `a.geojson`; an empty folder isn't counted), a folder past the depth in p30 and in
    // `extras`, a project in `extras` and a style beside the folders, a file no reader opens and a
    // hidden dataset (not `.DS_Store`), and a text file in `empty` (not the `.prj`, a companion).
    assert_eq!(
        found.left_out,
        [
            (LeftOut::Document, 1),
            (LeftOut::Style, 1),
            (LeftOut::Outside, 4),
            (LeftOut::TooDeep, 2),
            (LeftOut::Unrecognised, 2),
            (LeftOut::Text, 1)
        ]
    );
    // Without them, nothing: an older version's copy of the newest's data isn't counted.
    let dir = folder_of(&["p30/a.geojson", "p20/a.geojson"]);
    assert!(contents(dir.path()).unwrap().left_out.is_empty());
}

#[test]
fn a_text_file_or_an_xml_that_isn_t_metadata_is_counted_not_guessed() {
    let dir = folder_of(&[
        "p30/a.geojson",
        "p30/roads.shp",
        "p30/roads.dbf",
        "p30/roads.shp.xml",
        "p30/dem.tif",
        "p30/dem.tif.aux.xml",
        "p30/.cache/x.geojson",
        "p30/.empty/",
    ]);
    let write = |name: &str, text: &str| fs::write(dir.path().join("p30").join(name), text).unwrap();
    write("stations.txt", "id,name,x,y\n1,A,10,20\n2,B,11,21\n");
    write("readme.txt", "Surveyed in 2019, by Ana, Luis and Pedro.\nChecked, approved, filed.\n");
    write("gauges.dat", "id|level\n1|2.5\n");
    write("city.xml", "<CityModel/>");
    write("a.geojson.xml", "<metadata/>");
    let found = contents(dir.path()).unwrap();
    let names: Vec<String> = found.items.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    // Neither text file, nor the `.xml` (no CityGML namespace), nor what the hidden folder holds is added; the
    // datasets' metadata is passed over.
    assert_eq!(names, ["p30/a.geojson", "p30/dem.tif", "p30/roads.shp"]);
    // The hidden folder holding a dataset is counted, the empty one isn't.
    assert_eq!(found.left_out, [(LeftOut::Unrecognised, 2), (LeftOut::Text, 3)]);
}

/// A CityGML 2.0 city model's root, empty.
const CITY_MODEL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0" xmlns:gml="http://www.opengis.net/gml"/>"#;

#[test]
fn a_citygml_xml_is_a_dataset_and_other_xml_stays_counted() {
    let dir = folder_of(&["p30/a.geojson", "p30/roads.shp", "p30/roads.dbf", "p30/dem.tif"]);
    let write = |name: &str, text: &[u8]| fs::write(dir.path().join("p30").join(name), text).unwrap();
    write("city.xml", CITY_MODEL.as_bytes());
    write("CITY2.XML", CITY_MODEL.as_bytes());
    write("bom.xml", &[b"\xEF\xBB\xBF".as_slice(), CITY_MODEL.as_bytes()].concat());
    // Metadata beside its dataset, even when it would read as a model, is passed over.
    write("roads.shp.xml", b"<metadata/>");
    write("dem.tif.aux.xml", b"<PAMDataset/>");
    write("a.geojson.xml", CITY_MODEL.as_bytes());
    // Other XML, an empty file and GML that only mentions CityGML's namespace are counted.
    write("notes.xml", b"<notes/>");
    write("empty.xml", b"");
    write("wfs.xml", br#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs" xmlns:c="http://www.opengis.net/citygml/2.0"/>"#);
    write("wrapped.xml", format!("<wrap>{CITY_MODEL}</wrap>").as_bytes());
    let found = contents(dir.path()).unwrap();
    let names: Vec<String> = found.items.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(names, ["p30/CITY2.XML", "p30/a.geojson", "p30/bom.xml", "p30/city.xml", "p30/dem.tif", "p30/roads.shp"]);
    assert_eq!(found.left_out, [(LeftOut::Unrecognised, 4)]);

    // Only models and metadata: nothing is said to be left out.
    let clean = folder_of(&["p30/a.geojson", "p30/a.geojson.xml"]);
    fs::write(clean.path().join("p30/city.xml"), CITY_MODEL).unwrap();
    let found = contents(clean.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/a.geojson"), PathBuf::from("p30/city.xml")]);
    assert!(found.left_out.is_empty(), "{:?}", found.left_out);
}

/// A folder or an extensionless file isn't a dataset an `.xml` describes: a model sharing its name
/// is added, and other XML beside it is still passed over (#5183).
#[test]
fn a_citygml_model_named_like_a_folder_beside_it_is_added() {
    let dir = folder_of(&[
        "p30/a.geojson",
        "p30/city/b.geojson",
        "p30/v1.0/c.geojson",
        "p30/town",
        "p30/notes.v2",
        "p30/list.txt",
        "p30/other/d.geojson",
    ]);
    for model in ["p30/city.xml", "p30/v1.0.xml", "p30/town.xml", "p30/notes.v2.xml", "p30/list.txt.xml"] {
        fs::write(dir.path().join(model), CITY_MODEL).unwrap();
    }
    fs::write(dir.path().join("p30/other.xml"), "<metadata/>").unwrap();
    let found = contents(dir.path()).unwrap();
    let names: Vec<String> = found.items.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    for model in ["p30/city.xml", "p30/v1.0.xml", "p30/town.xml", "p30/notes.v2.xml", "p30/list.txt.xml"] {
        assert!(names.iter().any(|n| n == model), "{model}: {names:?}");
    }
    assert!(!names.iter().any(|n| n == "p30/other.xml"), "{names:?}");
    // The two files no reader opens and the text file are counted.
    assert_eq!(found.left_out, [(LeftOut::Unrecognised, 2), (LeftOut::Text, 1)]);
}

#[test]
fn a_citygml_xml_is_looked_at_only_at_its_start() {
    let dir = folder_of(&["p30/a.geojson"]);
    // The root comes after the bytes looked at: counted, whatever follows.
    let late = format!("<!--{}-->{CITY_MODEL}", " ".repeat(crate::citygml::HEAD_BYTES));
    fs::write(dir.path().join("p30/late.xml"), late).unwrap();
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/a.geojson")]);
    assert_eq!(found.left_out, [(LeftOut::Unrecognised, 1)]);
}

#[test]
fn a_citygml_xml_only_an_older_version_folder_holds_is_counted_as_outside() {
    let dir = folder_of(&["p30/a.geojson", "p20/a.geojson"]);
    fs::write(dir.path().join("p20/old.xml"), CITY_MODEL).unwrap();
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/a.geojson")]);
    assert_eq!(found.left_out, [(LeftOut::Outside, 1)]);
}

#[test]
fn cancel_stops_the_look_through_a_package() {
    let dir = folder_of(&["p30/a.geojson", "p30/b.geojson"]);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let _stop = crate::progress::also_stop_when(stop);
    assert!(matches!(contents(dir.path()), Err(DataError::Cancelled)));
}

#[test]
fn every_folder_that_couldn_t_be_removed_is_counted() {
    // A tracker of its own: the program's may be given folders by other tests meanwhile.
    let tracker = Unremoved::new();
    for i in 0..40 {
        tracker.record(PathBuf::from(format!("/p/.x.unpacking-1-{i}")));
    }
    let (named, total) = tracker.take();
    assert_eq!((named.len(), total), (MAX_UNREMOVED_NAMED, 40));
    assert_eq!(tracker.take(), (Vec::new(), 0));
}

#[test]
fn a_file_no_reader_opens_is_unrecognised() {
    let gone = Path::new("/nowhere/a.e00");
    let beside = crate::raster::world::LowercaseNames::new([]);
    assert!(matches!(judge("a", "e00", &beside, gone), Judged::Unrecognised));
    assert!(matches!(judge("a", "txt", &beside, gone), Judged::Text));
}

#[test]
fn a_raster_read_through_gdal_is_a_dataset_and_a_picture_without_a_world_file_isn_t() {
    let dir = folder_of(&["p30/elevation.img", "p30/elevation.rrd", "p30/scan.jp2", "p30/photo.png", "p30/photo.txt"]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/elevation.img"), PathBuf::from("p30/scan.jp2")]);
}

#[test]
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn a_picture_with_an_uppercase_non_ascii_name_finds_its_world_file() {
    const WGS84: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    let dir = tempfile::tempdir_in(".").unwrap();
    let pictures = dir.path().join("p30");
    fs::create_dir(&pictures).unwrap();
    image::RgbImage::new(4, 4).save(pictures.join("École.png")).unwrap();
    fs::write(pictures.join("École.pgw"), "0.5\n0\n0\n-0.5\n10.25\n49.75\n").unwrap();
    fs::write(pictures.join("École.prj"), WGS84).unwrap();

    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/École.png")]);
    assert!(found.left_out.is_empty(), "{:?}", found.left_out);
}

#[test]
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn a_shapefile_with_an_uppercase_non_ascii_name_keeps_its_companions() {
    let dir = folder_of(&["p30/École.shp", "p30/École.dbf", "p30/École.shx"]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/École.shp")]);
    assert!(found.left_out.is_empty(), "{:?}", found.left_out);
}

#[test]
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn metadata_with_an_uppercase_non_ascii_name_stays_with_its_dataset() {
    let dir = folder_of(&["p30/École.csv", "p30/École.csv.xml"]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/École.csv")]);
    assert!(found.left_out.is_empty(), "{:?}", found.left_out);
}

#[test]
#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn a_folder_of_pictures_with_mixed_case_world_files_is_listed_once() {
    const WGS84: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    // Put the fixture on the repository's file system; this test only runs on platforms whose
    // usual file systems distinguish `.Pgw` from `.pgw`, so the fallback index is exercised.
    let dir = tempfile::tempdir_in(".").unwrap();
    let pictures = dir.path().join("p30");
    fs::create_dir(&pictures).unwrap();
    for name in ["a", "b", "c"] {
        image::RgbImage::new(4, 4).save(pictures.join(format!("{name}.png"))).unwrap();
        fs::write(pictures.join(format!("{name}.Pgw")), "0.5\n0\n0\n-0.5\n10.25\n49.75\n").unwrap();
        fs::write(pictures.join(format!("{name}.prj")), WGS84).unwrap();
    }
    crate::raster::world::take_mixed_case_listings();
    let mut found = contents(dir.path()).unwrap().items;
    found.sort();
    assert_eq!(found, [PathBuf::from("p30/a.png"), PathBuf::from("p30/b.png"), PathBuf::from("p30/c.png")]);
    assert_eq!(crate::raster::world::take_mixed_case_listings(), 0, "the pictures' folder was listed again");
}

#[test]
fn a_folder_that_can_t_be_read_is_counted() {
    let dir = folder_of(&["p30/a.geojson"]);
    let mut left = Counts::new();
    // Not a folder, and a folder that isn't there: neither can be listed.
    assert!(listing(&dir.path().join("p30/a.geojson"), &mut left).unwrap().is_empty());
    assert!(listing(&dir.path().join("gone"), &mut left).unwrap().is_empty());
    assert_eq!(left.into_iter().collect::<Vec<_>>(), [(LeftOut::Unreadable, 2)]);
    // One that can be read counts nothing.
    let mut left = Counts::new();
    assert_eq!(listing(&dir.path().join("p30"), &mut left).unwrap().len(), 1);
    assert!(left.is_empty());
    assert!(contents(dir.path()).unwrap().left_out.is_empty());
}

#[test]
fn what_only_an_older_version_holds_is_counted_by_kind_and_a_copy_once() {
    let dir = folder_of(&[
        "p30/a.geojson",
        "p30/notes.txt",
        "p30/sub/b.geojson",
        "p20/a.geojson",
        "p20/notes.txt",
        "p20/stations.txt",
        "p20/legacy.mdb",
        "p20/old.aprx",
        "p20/sub/b.geojson",
        "p20/sub/c.geojson",
    ]);
    #[cfg(unix)]
    std::os::unix::fs::symlink("/nowhere", dir.path().join("p20/elsewhere")).unwrap();
    let found = contents(dir.path()).unwrap();
    let names: Vec<String> = found.items.iter().map(|p| p.to_string_lossy().replace('\\', "/")).collect();
    assert_eq!(names, ["p30/a.geojson", "p30/sub/b.geojson"]);
    // The newest's notes once; p20's own text file and `sub/c.geojson`, its file no reader opens
    // (and its link), counted; not its project, nor its copies of `a`, `notes` and `sub/b`.
    let links = usize::from(cfg!(unix));
    assert_eq!(found.left_out, [(LeftOut::Outside, 1), (LeftOut::Unrecognised, 1 + links), (LeftOut::Text, 2)]);
}

#[test]
fn an_older_version_s_file_is_judged_among_all_its_folder_holds() {
    const WGS84: &str = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    // Each file only p20 holds belongs to one p30 has a copy of: a Shapefile's table, a GeoJSON's
    // metadata. Neither is a dataset, nor a file no reader opens.
    let dir =
        folder_of(&["p30/roads.shp", "p30/towns.geojson", "p20/roads.shp", "p20/roads.dbf", "p20/towns.geojson", "p20/towns.geojson.xml"]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, [PathBuf::from("p30/roads.shp"), PathBuf::from("p30/towns.geojson")]);
    assert!(found.left_out.is_empty(), "{:?}", found.left_out);

    // A picture only p20 holds is a dataset by the world file and system beside it there, though
    // p30 has copies of both.
    let dir = folder_of(&["p30/a.geojson", "p20/a.geojson"]);
    for version in ["p20", "p30"] {
        fs::write(dir.path().join(version).join("scan.pgw"), "1\n0\n0\n-1\n0\n0\n").unwrap();
        fs::write(dir.path().join(version).join("scan.prj"), WGS84).unwrap();
    }
    image::RgbImage::new(4, 4).save(dir.path().join("p20/scan.png")).unwrap();
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.left_out, [(LeftOut::Outside, 1)]);
}

/// A folder nobody may list while this lives; dropped, it can be listed (and removed) again.
struct Unlistable(PathBuf);

impl Unlistable {
    /// `None` where the permission doesn't hold, as for root.
    fn new(folder: PathBuf) -> Option<Unlistable> {
        let made = Unlistable(folder);
        made.allow(false);
        fs::read_dir(&made.0).is_err().then_some(made)
    }

    #[cfg(unix)]
    fn allow(&self, listed: bool) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&self.0, fs::Permissions::from_mode(if listed { 0o755 } else { 0 })).unwrap();
    }

    /// For Everyone, by its SID, as its name is translated.
    #[cfg(windows)]
    fn allow(&self, listed: bool) {
        let rule: &[&str] = if listed { &["/remove:d", "*S-1-1-0"] } else { &["/deny", "*S-1-1-0:(RD)"] };
        assert!(std::process::Command::new("icacls").arg(&self.0).args(rule).output().unwrap().status.success());
    }
}

impl Drop for Unlistable {
    fn drop(&mut self) {
        self.allow(true);
    }
}

#[test]
fn a_folder_that_can_t_be_listed_is_counted_wherever_it_is() {
    for folder in ["p30/.hidden", "p30/shut", "p20/.hidden", "p20/shut", ".hidden", "extras/.hidden"] {
        let dir = folder_of(&["p30/a.geojson", "p20/a.geojson", &format!("{folder}/b.geojson")]);
        let Some(_shut) = Unlistable::new(dir.path().join(folder)) else { return };
        let found = contents(dir.path()).unwrap();
        assert_eq!(found.items, [PathBuf::from("p30/a.geojson")], "{folder}");
        assert_eq!(found.left_out, [(LeftOut::Unreadable, 1)], "{folder}");
    }
    // A hidden folder that can be listed and holds nothing isn't counted.
    let dir = folder_of(&["p30/a.geojson", "p30/.hidden/", "p20/.hidden/", ".hidden/"]);
    assert!(contents(dir.path()).unwrap().left_out.is_empty());
}

#[test]
fn a_style_beside_a_dataset_is_counted_once_and_one_beside_nothing_isn_t() {
    let dir = folder_of(&[
        "p30/roads.shp",
        "p30/roads.dbf",
        "p30/Roads.QML",
        "p30/dem.tif",
        "p30/dem.sld",
        "p30/chile.gdb/a00000001.gdbtable",
        "p30/chile.qml",
        "p30/stray.qml",
        "p30/stations.txt",
        "p30/stations.qml",
        "p20/roads.shp",
        "p20/roads.qml",
        "p20/old.geojson",
        "p20/old.qml",
    ]);
    let found = contents(dir.path()).unwrap();
    assert_eq!(found.items, ["p30/chile.gdb", "p30/dem.tif", "p30/roads.shp"].map(PathBuf::from));
    // The older folder's own dataset is counted; its styles are left out with it, which is said.
    assert_eq!(found.left_out, [(LeftOut::Style, 4), (LeftOut::Outside, 1), (LeftOut::Text, 1)]);
}
