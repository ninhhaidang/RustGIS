//! The cases of `reading_loss_table.rs` that GDAL writes. Each converts a line or two of CSV (its
//! geometry as WKT) with `ogr2ogr`, once clean and once with the loss: an option or a value GDAL
//! writes, or a change GDAL won't make (a date's digits, a byte of a field name, a `.prj` left out).
//! They run where GDAL does, in `the_rows_gdal_writes_cases_for_are_checked`, which CI's GDAL step
//! requires; [`NAMES`] lets the table check its rows name them without GDAL.
use super::never_silent_reading::{Case, Expect, case};
use rustgis_engine::data::loss::LossCode::{self, *};
use rustgis_engine::data::source::gdal;
use std::path::{Path, PathBuf};

/// Files beside a case's file, by their names.
type Beside = Vec<(&'static str, Vec<u8>)>;

/// One case: its name, the code and words its lossy file says, and how GDAL writes its two files.
type Recipe = (&'static str, LossCode, &'static str, fn(&Path) -> Result<Files, String>);

/// A case's file name, its clean and lossy contents, and the files beside each.
struct Files(&'static str, Vec<u8>, Vec<u8>, [Beside; 2]);

const POINT: &str = "id,WKT\n1,\"POINT(1 2)\"\n";
const UTM: &str = "-a_srs=EPSG:32633";

#[rustfmt::skip]
const RECIPES: &[Recipe] = &[
    ("Shapefile: a field name that isn't valid in its code page", ChangedEncoding, "field name isn't valid", |dir| {
        let csv = "id,NAME,WKT\n1,x,\"POINT(1 2)\"\n";
        let (shp, clean) = shapefile(dir, "clean", csv, &[])?;
        let lossy = changed(&clean, "a.dbf", |dbf| replace(dbf, b"NAME", b"N\xc9ME"))?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: a .cpg RustGIS doesn't read", AssumedEncoding, "unsupported or empty .cpg", |dir| {
        let (shp, clean) = shapefile(dir, "clean", POINT, &[])?;
        let lossy = changed(&clean, "a.cpg", |_| Ok(b"x-unknown".to_vec()))?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: a date that isn't one", DroppedValue, "isn't a date", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,day,WKT\n1,2026-02-28,\"POINT(1 2)\"\n", &[])?;
        let lossy = changed(&clean, "a.dbf", |dbf| replace(dbf, b"20260228", b"20260230"))?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: a number that isn't finite", DroppedValue, "isn't finite", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,x,WKT\n1,1.5,\"POINT(1 2)\"\n", &[])?;
        let lossy = changed(&clean, "a.dbf", |dbf| replace(dbf, b"1.500000000000000", b"nan              "))?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: text in a number field that isn't a number", DroppedValue, "isn't a number", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,x,WKT\n1,1.5,\"POINT(1 2)\"\n", &[])?;
        let lossy = changed(&clean, "a.dbf", |dbf| replace(dbf, b"1.500000000000000", b"            12,50"))?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: text written as Null", AssumedNullMarker, "written as Null", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,name,WKT\n1,Main,\"POINT(1 2)\"\n", &[])?;
        let (_, lossy) = shapefile(dir, "lossy", "id,name,WKT\n1,<Null>,\"POINT(1 2)\"\n", &[])?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: a shape that can't be read", DroppedFeature, "unreadable or unsupported", |dir| {
        let csv = "id,WKT\n1,\"POINT(1 2)\"\n2,\"POINT(3 4)\"\n";
        let (shp, beside) = shapefile(dir, "clean", csv, &[])?;
        // The second record's shape type (after the 100-byte header, the first record's 28 bytes
        // and the second's 8-byte header) says a polygon, which its 20 bytes can't hold.
        let mut lossy = shp.clone();
        lossy.splice(136..140, 5i32.to_le_bytes());
        Ok(Files("a.shp", shp, lossy, [beside.clone(), beside]))
    }),
    ("Shapefile: more shapes than the .dbf has records", DroppedFeature, "past the .dbf's last record", |dir| {
        let (shp, clean) = shapefile(dir, "clean", POINT, &[])?;
        let (two, both) = shapefile(dir, "lossy", "id,WKT\n1,\"POINT(1 2)\"\n2,\"POINT(3 4)\"\n", &[])?;
        let lossy = both.into_iter().map(|(name, bytes)| if name == "a.dbf" { (name, file(&clean, name)) } else { (name, bytes) }).collect();
        Ok(Files("a.shp", shp, two, [clean, lossy]))
    }),
    ("Shapefile: a .shx that isn't one", AssumedShapefileOrder, "so shapes are paired with the .dbf's rows in the order the .shp holds them", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,WKT\n1,\"POINT(1 2)\"\n2,\"POINT(3 4)\"\n", &[])?;
        // Its file code (9994) gone: not a `.shx` a read can follow.
        let lossy = changed(&clean, "a.shx", |shx| Ok([&[0u8; 4][..], shx.get(4..).unwrap_or_default()].concat()))?;
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: a coordinate that isn't a number", DroppedGeometry, "isn't a number", |dir| {
        let (shp, beside) = shapefile(dir, "clean", POINT, &[])?;
        // The point's x, after the 100-byte header, the record's 8-byte header and its shape type.
        let mut lossy = shp.clone();
        lossy.splice(112..120, f64::NAN.to_le_bytes());
        Ok(Files("a.shp", shp, lossy, [beside.clone(), beside]))
    }),
    ("Shapefile: an infinite height", DroppedZm, "infinite Z or M values", |dir| {
        let (shp, beside) = shapefile(dir, "clean", "id,WKT\n1,\"POINT Z(1 2 3)\"\n", &[])?;
        // The point's height, after its x and y.
        let mut lossy = shp.clone();
        lossy.splice(128..136, f64::INFINITY.to_le_bytes());
        Ok(Files("a.shp", shp, lossy, [beside.clone(), beside]))
    }),
    ("Shapefile: projected coordinates without a .prj", AssumedCrs, "not longitude/latitude", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,WKT\n1,\"POINT(500000 4649776)\"\n", &[UTM])?;
        let lossy = clean.iter().filter(|(name, _)| *name != "a.prj").cloned().collect();
        Ok(Files("a.shp", shp.clone(), shp, [clean, lossy]))
    }),
    ("Shapefile: a shape with no place in longitude/latitude", DroppedGeometry, "longitude/latitude", |dir| {
        let (shp, clean) = shapefile(dir, "clean", "id,WKT\n1,\"POINT(500000 4649776)\"\n", &[UTM])?;
        let (far, lossy) = shapefile(dir, "lossy", "id,WKT\n1,\"POINT(1e15 4649776)\"\n", &[UTM])?;
        Ok(Files("a.shp", shp, far, [clean, lossy]))
    }),
    ("FileGDB: a curved segment", ApproximatedCurve, "curved segments", |dir| {
        let args = ["-nlt=MULTICURVE"];
        let clean = filegdb(dir, "clean", "id,WKT\n1,\"LINESTRING(0 0,1 1,2 0)\"\n", &args)?;
        Ok(Files("a.gdb", clean, filegdb(dir, "lossy", "id,WKT\n1,\"CIRCULARSTRING(0 0,1 1,2 0)\"\n", &args)?, Default::default()))
    }),
    ("FileGDB: a ring with no area", DroppedRing, "no area", |dir| {
        let polygon = |hole: &str| format!("id,WKT\n1,\"POLYGON((0 0,9 0,0 9,0 0),({hole}))\"\n");
        let clean = filegdb(dir, "clean", &polygon("1 1,2 1,1 2,1 1"), &["-nlt=POLYGON"])?;
        Ok(Files("a.gdb", clean, filegdb(dir, "lossy", &polygon("1 1,2 2,3 3,1 1"), &["-nlt=POLYGON"])?, Default::default()))
    }),
    ("FileGDB: a multipatch", ApproximatedMultipatch, "multipatches", |dir| {
        let clean = filegdb(dir, "clean", "id,WKT\n1,\"POLYGON((0 0,1 0,0 1,0 0))\"\n", &["-nlt=POLYGON"])?;
        let lossy = filegdb(dir, "lossy", "id,WKT\n1,\"TIN Z (((0 0 0,1 0 0,0 1 1,0 0 0)))\"\n", &["-nlt=GEOMETRYCOLLECTIONZ"])?;
        Ok(Files("a.gdb", clean, lossy, Default::default()))
    }),
    ("FileGDB: a multipatch without a footprint", DroppedGeometry, "no footprint", |dir| {
        let args = ["-nlt=GEOMETRYCOLLECTIONZ"];
        let clean = filegdb(dir, "clean", "id,WKT\n1,\"TIN Z (((0 0 0,1 0 0,0 1 1,0 0 0)))\"\n", &args)?;
        let lossy = filegdb(dir, "lossy", "id,WKT\n1,\"TIN Z (((0 0 0,1 1 0,2 2 1,0 0 0)))\"\n", &args)?;
        Ok(Files("a.gdb", clean, lossy, Default::default()))
    }),
    ("FileGDB: area and length fields", DroppedShapeMeasure, "Shape_Area", |dir| {
        let csv = "id,WKT\n1,\"POLYGON((0 0,1 0,0 1,0 0))\"\n";
        let clean = filegdb(dir, "clean", csv, &["-nlt=POLYGON"])?;
        let lossy = filegdb(dir, "lossy", csv, &["-nlt=POLYGON", "-lco=CREATE_SHAPE_AREA_AND_LENGTH_FIELDS=YES"])?;
        Ok(Files("a.gdb", clean, lossy, Default::default()))
    }),
    ("FileGDB: a coordinate system RustGIS can't read", AssumedCrs, "coordinate system", |dir| {
        // A system of its own (no code, so read from its WKT), then its projection given a name no
        // reader knows, in the table's and the catalog's copies.
        let clean = filegdb(dir, "clean", POINT, &["-a_srs=+proj=healpix +lon_0=0 +datum=WGS84 +units=m"])?;
        Ok(Files("a.gdb", clean.clone(), everywhere(&clean, "PROJECTION[", "PROJECTXON[")?, Default::default()))
    }),
    ("FileGDB: a field of a type RustGIS doesn't read", DroppedColumn, "(binary)", |dir| {
        let clean = filegdb(dir, "clean", POINT, &[])?;
        let lossy = filegdb(dir, "lossy", POINT, &["-dialect=SQLite", "-sql=SELECT *, CAST(X'0102' AS BLOB) AS b FROM src"])?;
        Ok(Files("a.gdb", clean, lossy, Default::default()))
    }),
    ("FileGDB: a vertical coordinate system", DroppedVerticalCrs, "vertical", |dir| {
        let clean = filegdb(dir, "clean", POINT, &[])?;
        Ok(Files("a.gdb", clean, filegdb(dir, "lossy", POINT, &["-a_srs=EPSG:4326+5703"])?, Default::default()))
    }),
    ("FileGDB: a feature with no place in longitude/latitude", DroppedGeometry, "longitude/latitude", |dir| {
        let clean = filegdb(dir, "clean", "id,WKT\n1,\"POINT(500000 4649776)\"\n", &[UTM])?;
        Ok(Files("a.gdb", clean, filegdb(dir, "lossy", "id,WKT\n1,\"POINT(1e15 4649776)\"\n", &[UTM])?, Default::default()))
    }),
    ("GeoPackage: a part that can't be read", DroppedGeometry, "lost parts of its geometry", |dir| {
        let args = ["-nlt=MULTILINESTRING"];
        let clean = gpkg(dir, "clean", "id,WKT\n1,\"MULTILINESTRING((0 0,1 1),(2 2,3 3))\"\n", &args, None)?;
        let lossy = gpkg(dir, "lossy", "id,WKT\n1,\"MULTILINESTRING((0 0,1 1),(2 2))\"\n", &args, None)?;
        Ok(Files("a.gpkg", clean, lossy, Default::default()))
    }),
    ("GeoPackage: a curve", ApproximatedCurve, "had curves", |dir| {
        let clean = gpkg(dir, "clean", "id,WKT\n1,\"LINESTRING(0 0,1 1,2 0)\"\n", &["-nlt=GEOMETRY"], None)?;
        let lossy = gpkg(dir, "lossy", "id,WKT\n1,\"CIRCULARSTRING(0 0,1 1,2 0)\"\n", &["-nlt=GEOMETRY"], None)?;
        Ok(Files("a.gpkg", clean, lossy, Default::default()))
    }),
    ("GeoPackage: an infinite height", DroppedZm, "infinite Z or M values", |dir| {
        let csv = "id,WKT\n1,\"POINT Z(1 2 3)\"\n";
        let clean = gpkg(dir, "clean", csv, &[], None)?;
        // The point's last eight bytes are its height.
        let sql = "UPDATE a SET geom = CAST(substr(geom, 1, length(geom) - 8) || X'000000000000F07F' AS BLOB)";
        Ok(Files("a.gpkg", clean, gpkg(dir, "lossy", csv, &[], Some(sql))?, Default::default()))
    }),
    ("GeoPackage: a coordinate epoch", DroppedEpoch, "epoch", |dir| {
        let clean = gpkg(dir, "clean", POINT, &["-a_srs=EPSG:9057"], None)?;
        Ok(Files("a.gpkg", clean, gpkg(dir, "lossy", POINT, &["-a_srs=EPSG:9057", "-a_coord_epoch=2021.5"], None)?, Default::default()))
    }),
    ("GeoPackage: a coordinate system RustGIS can't use", AssumedCrs, "coordinate system", |dir| {
        // A system of its own (not EPSG's), then its definition made one no reader knows.
        let healpix = ["-a_srs=+proj=healpix +lon_0=0 +datum=WGS84 +units=m"];
        let clean = gpkg(dir, "clean", POINT, &healpix, None)?;
        let sql = "UPDATE gpkg_spatial_ref_sys SET definition = 'not a coordinate system' WHERE organization = 'NONE'";
        let lossy = gpkg(dir, "lossy", POINT, &healpix, Some(sql))?;
        Ok(Files("a.gpkg", clean, lossy, Default::default()))
    }),
    ("GeoPackage: a BLOB column", DroppedColumn, "(binary)", |dir| {
        let clean = gpkg(dir, "clean", POINT, &[], None)?;
        let lossy = gpkg(dir, "lossy", POINT, &["-dialect=SQLite", "-sql=SELECT *, CAST(X'0102' AS BLOB) AS b FROM src"], None)?;
        Ok(Files("a.gpkg", clean, lossy, Default::default()))
    }),
    ("GeoPackage: a date that isn't one", DroppedValue, "isn't a date", |dir| {
        let csv = "id,day,WKT\n1,2026-02-28,\"POINT(1 2)\"\n";
        let clean = gpkg(dir, "clean", csv, &[], None)?;
        Ok(Files("a.gpkg", clean, gpkg(dir, "lossy", csv, &[], Some("UPDATE a SET day = 'not a date'"))?, Default::default()))
    }),
    ("GeoPackage: a date-time past the microsecond", ChangedRounded, "rounded to the microsecond", |dir| {
        let csv = "id,at,WKT\n1,2026-01-01T00:00:00Z,\"POINT(1 2)\"\n";
        let clean = gpkg(dir, "clean", csv, &[], None)?;
        let sql = Some("UPDATE a SET at = '2026-01-01T00:00:00.1234567Z'");
        Ok(Files("a.gpkg", clean, gpkg(dir, "lossy", csv, &[], sql)?, Default::default()))
    }),
    ("GeoPackage: text that isn't UTF-8", ChangedEncoding, "UTF-8", |dir| {
        let csv = "id,name,WKT\n1,Main,\"POINT(1 2)\"\n";
        let clean = gpkg(dir, "clean", csv, &[], None)?;
        Ok(Files("a.gpkg", clean, gpkg(dir, "lossy", csv, &[], Some("UPDATE a SET name = CAST(X'BB4F' AS TEXT)"))?, Default::default()))
    }),
];

/// The names of the cases GDAL writes.
pub(super) const NAMES: [&str; RECIPES.len()] = {
    let mut names = [""; RECIPES.len()];
    let mut i = 0;
    while i < RECIPES.len() {
        names[i] = RECIPES[i].0;
        i += 1;
    }
    names
};

/// Writes the cases into `dir`, and says each GDAL couldn't write.
pub(super) fn cases(dir: &Path) -> (Vec<Case>, Vec<String>) {
    let mut out = (Vec::new(), Vec::new());
    for &(name, code, words, recipe) in RECIPES {
        let at = dir.join(name.replace([':', ' ', '/', '.', '\''], "_"));
        match recipe(&at) {
            Ok(Files(file, clean, lossy, beside)) => {
                let mut c = case(name, file, clean, lossy, Expect::Classified(code, words));
                c.beside = beside;
                out.0.push(c);
            }
            Err(e) => out.1.push(format!("GDAL didn't write {name}: {e}")),
        }
    }
    out
}

/// Converts `csv` (its geometry in the `WKT` column, as layer `src`) with `ogr2ogr` to layer `a` of
/// `dir/stem/out`, with these options (`-name=value`, so one with spaces is one argument) after
/// GDAL's own, and returns the folder.
fn ogr2ogr(dir: &Path, stem: &str, out: &str, csv: &str, args: &[&str]) -> Result<PathBuf, String> {
    let at = dir.join(stem);
    std::fs::create_dir_all(&at).map_err(|e| e.to_string())?;
    std::fs::write(at.join("src.csv"), csv).map_err(|e| e.to_string())?;
    let program = gdal::program("ogr2ogr").ok_or("no ogr2ogr")?;
    let mut command = std::process::Command::new(program);
    command.current_dir(&at).args([out, "src.csv", "-oo", "GEOM_POSSIBLE_NAMES=WKT", "-oo", "KEEP_GEOM_COLUMNS=NO"]);
    command.args(["-oo", "AUTODETECT_TYPE=YES", "-nln", "a"]);
    if !args.iter().any(|a| a.starts_with("-a_srs=")) {
        command.args(["-a_srs", "EPSG:4326"]);
    }
    for arg in args {
        let (name, value) = arg.split_once('=').ok_or("an option without a value")?;
        command.args([name, value]);
    }
    let done = command.output().map_err(|e| e.to_string())?;
    if !done.status.success() {
        return Err(format!("ogr2ogr {args:?}: {}", String::from_utf8_lossy(&done.stderr)));
    }
    Ok(at)
}

/// A Shapefile of `csv` in UTF-8: its `.shp` and the files beside it.
fn shapefile(dir: &Path, stem: &str, csv: &str, args: &[&str]) -> Result<(Vec<u8>, Beside), String> {
    let at = ogr2ogr(dir, stem, "a.shp", csv, &[&["-lco=ENCODING=UTF-8"][..], args].concat())?;
    let read = |name: &str| std::fs::read(at.join(name)).map_err(|e| format!("{name}: {e}"));
    let beside = ["a.shx", "a.dbf", "a.prj", "a.cpg"].into_iter().filter(|name| at.join(name).exists()).map(|name| Ok((name, read(name)?)));
    Ok((read("a.shp")?, beside.collect::<Result<_, String>>()?))
}

/// A File Geodatabase of `csv`, as a ZIP of its files (what `read` takes for a `.gdb`).
fn filegdb(dir: &Path, stem: &str, csv: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    // GDAL creates a File Geodatabase layer only of a geometry type it is told.
    let point = ["-nlt=POINT"];
    let args = if args.iter().any(|a| a.starts_with("-nlt=")) { args.to_vec() } else { [args, &point[..]].concat() };
    let at = ogr2ogr(dir, stem, "a.gdb", csv, &args)?.join("a.gdb");
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&at).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        entries.push((name, std::fs::read(entry.path()).map_err(|e| e.to_string())?));
    }
    entries.sort();
    rustgis_engine::data::zip::write(&entries).map_err(|e| e.to_string())
}

/// A GeoPackage of `csv`, changed after by `sql` (run by `ogrinfo` on the file).
fn gpkg(dir: &Path, stem: &str, csv: &str, args: &[&str], sql: Option<&str>) -> Result<Vec<u8>, String> {
    let path = ogr2ogr(dir, stem, "a.gpkg", csv, args)?.join("a.gpkg");
    if let Some(sql) = sql {
        let done = std::process::Command::new(gdal::program("ogrinfo").ok_or("no ogrinfo")?)
            .arg(&path)
            .args(["-sql", sql])
            .output()
            .map_err(|e| e.to_string())?;
        if !done.status.success() {
            return Err(format!("ogrinfo {sql}: {}", String::from_utf8_lossy(&done.stderr)));
        }
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// A File Geodatabase (a ZIP of its files) with `from` as `to`, of the same length, wherever its
/// files hold it in UTF-8 or UTF-16.
fn everywhere(zip: &[u8], from: &str, to: &str) -> Result<Vec<u8>, String> {
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let mut changed = 0;
    let mut entries = rustgis_engine::data::zip::read(zip).map_err(|e| e.to_string())?;
    for (_, bytes) in &mut entries {
        for (from, to) in [(from.as_bytes().to_vec(), to.as_bytes().to_vec()), (utf16(from), utf16(to))] {
            while let Some(at) = bytes.windows(from.len()).position(|w| w == from) {
                bytes.splice(at..at + from.len(), to.iter().copied());
                changed += 1;
            }
        }
    }
    if changed == 0 {
        return Err(format!("no file holds {from:?}"));
    }
    rustgis_engine::data::zip::write(&entries).map_err(|e| e.to_string())
}

/// The contents of `name` in `files`, or nothing.
fn file(files: &Beside, name: &str) -> Vec<u8> {
    files.iter().find(|(n, _)| *n == name).map(|(_, bytes)| bytes.clone()).unwrap_or_default()
}

/// `files` with `name` changed by `change`.
fn changed(files: &Beside, name: &str, change: impl Fn(&[u8]) -> Result<Vec<u8>, String>) -> Result<Beside, String> {
    files.iter().map(|(n, bytes)| Ok((*n, if *n == name { change(bytes)? } else { bytes.clone() }))).collect()
}

/// `bytes` with the one place holding `from` holding `to`, of the same length.
fn replace(bytes: &[u8], from: &[u8], to: &[u8]) -> Result<Vec<u8>, String> {
    let at: Vec<usize> = bytes.windows(from.len()).enumerate().filter(|(_, w)| *w == from).map(|(i, _)| i).collect();
    let [at] = at[..] else { return Err(format!("{} places hold {:?}", at.len(), String::from_utf8_lossy(from))) };
    let mut out = bytes.to_vec();
    out.splice(at..at + from.len(), to.iter().copied());
    Ok(out)
}
