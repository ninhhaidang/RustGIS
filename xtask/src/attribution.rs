//! `cargo xtask attribution`: every image, font, data and test file in the repository has a row in
//! `ATTRIBUTION.md`.
//!
//! AGENTS.md says every asset file has a row. This checks images, icons, fonts and data formats
//! anywhere, and every file but source and notes below a `tests`, `testdata` or `fixtures`
//! directory. It can't tell that a row is right, and a `.json`, `.tsv` or `.txt` file anywhere else
//! may be configuration, so those are for review. A file is covered when a backticked path in
//! `ATTRIBUTION.md` (one with a `/`) names it, names a directory above it (a trailing `/` is optional), or matches
//! it as a pattern, in which `*` stands for any characters, `/` included. In a row that ends in `/`
//! (a directory), a `*` stands for one level instead: `crates/*/fixtures/` covers
//! `crates/x/fixtures/a/b.png`, not `crates/x/y/fixtures/a.png`. A bare file name (or a
//! pattern with no `/`) covers only a file at the repository root, so a row can't cover a
//! same-named file somewhere else.

use std::path::Path;

/// The extensions of image, icon and font files.
const ASSET_EXTENSIONS: &[&str] =
    &["png", "jpg", "jpeg", "gif", "webp", "avif", "bmp", "ico", "icns", "svg", "ttf", "otf", "ttc", "woff", "woff2", "eot"];

/// The extensions of data files, which need a row wherever they are, separated by spaces.
const DATA_EXTENSIONS: &str = "\
    asc cpg csv dat dbf ddb dem dt0 dt1 dt2 duckdb dwg dxf fgb gdbtable geojson geojsonl geojsons geoparquet \
    georss gml gpkg gpx grb grb2 grib grib2 gz h5 hdf hdf5 hgt img j2k jp2 kml kmz landxml las laz lpkx mbtiles \
    mif mpkx mvt nc nc4 ods osm parquet pbf pdf pmtiles points ppkx prj qgs qgz qml rgis rgispkg sde shp shx sld \
    sqlite tab tif tiff topojson vpc xls xlsb xlsm xlsx zip";

/// The directories that hold test files, in which every file but source and notes needs a row.
const TEST_DIRECTORIES: &[&str] = &["tests", "testdata", "fixtures"];

/// The extensions of the code beside test files.
const SOURCE_EXTENSIONS: &[&str] = &["java", "js", "mjs", "py", "rs", "sh", "ts"];

/// Whether `text` matches `pattern`, in which `*` stands for any run of characters.
fn wildcard(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let [first, rest @ ..] = parts.as_slice() else { return false };
    let Some(mut at) = text.strip_prefix(first) else { return false };
    let Some((last, middle)) = rest.split_last() else { return at.is_empty() };
    for part in middle {
        let Some(found) = at.find(part) else { return false };
        at = &at[found + part.len()..];
    }
    at.ends_with(last)
}

/// Whether `file` lies below the directory `dir`, each `*` in `dir` matching within one level
/// (`crates/*/fixtures` holds `crates/x/fixtures/a/b.png`, not `crates/x/y/fixtures/a.png`).
fn below(dir: &str, file: &str) -> bool {
    let (levels, parts): (Vec<&str>, Vec<&str>) = (dir.split('/').collect(), file.split('/').collect());
    parts.len() > levels.len() && levels.iter().zip(&parts).all(|(level, part)| wildcard(level, part))
}

/// The paths and patterns `ATTRIBUTION.md` names: everything in backticks that has a `/` in it (the
/// path of a file may hold spaces) or is a single word with a `.` or `*` (a file at the root), each with
/// a trailing `/` taken off, whether it had a `/` at all, and whether it ended in one (a directory).
fn named(attribution: &str) -> Vec<(&str, bool, bool)> {
    // Backticks pair up within a line, so a stray one can't shift the pairing of every later row.
    attribution
        .lines()
        .flat_map(|line| line.split('`').skip(1).step_by(2))
        .filter(|t| !t.contains(['\n', '\t']) && !t.starts_with('/'))
        .filter(|t| t.contains('/') || ((t.contains('.') || t.contains('*')) && !t.contains(' ')))
        .map(|t| (t.trim_end_matches('/'), t.contains('/'), t.ends_with('/')))
        .filter(|(t, _, _)| !t.is_empty())
        .collect()
}

/// The asset files in `files` that no row of `attribution` covers.
fn uncovered<'a>(files: &[&'a str], attribution: &str) -> Vec<&'a str> {
    let named = named(attribution);
    files
        .iter()
        .copied()
        .filter(|f| is_asset(f))
        .filter(|f| {
            !named.iter().any(|(n, path, dir)| {
                // A directory row (`icons/`, `crates/*/fixtures/`) covers what is below it, its
                // `*`s one level each; a path or pattern without the `/` (`assets/fonts/*.otf`)
                // covers what it matches, and what is below it when it names a directory.
                if *dir {
                    below(n, f)
                } else if *path {
                    f == n || f.starts_with(&format!("{n}/")) || wildcard(n, f)
                } else {
                    !f.contains('/') && wildcard(n, f)
                }
            })
        })
        .collect()
}

/// Whether the file needs a row: an image, font or data file by its extension, or a test file that
/// is not source, a dotfile such as `.gitattributes`, or notes: Markdown named in capitals, such as
/// `README.md`.
fn is_asset(file: &str) -> bool {
    let (dir, name) = file.rsplit_once('/').unwrap_or(("", file));
    let ext = name.rsplit_once('.').map_or(String::new(), |(_, ext)| ext.to_ascii_lowercase());
    let is = |list: &[&str]| list.contains(&ext.as_str());
    let notes = name.strip_suffix(".md").is_some_and(|stem| !stem.contains(|c: char| c.is_lowercase()));
    let in_tests = dir.split('/').any(|d| TEST_DIRECTORIES.contains(&d));
    let test_file = in_tests && !name.starts_with('.') && !notes && !is(SOURCE_EXTENSIONS);
    is(ASSET_EXTENSIONS) || DATA_EXTENSIONS.split_whitespace().any(|e| e == ext) || test_file
}

/// The names in `git ls-files -z` output, or an error naming one that needs a row and isn't valid
/// UTF-8: the output was decoded lossily, so such a file would otherwise look missing and be
/// skipped. (A name whose bad bytes are in its extension can't be told from an asset, so it counts; one with no extension counts
/// only among test files.)
fn names(listed: &str) -> Result<Vec<&str>, String> {
    let names: Vec<&str> = listed.split('\0').filter(|f| !f.is_empty()).collect();
    let unreadable = |f: &str| {
        let file = f.rsplit('/').next().unwrap_or(f);
        f.contains('\u{FFFD}') && (is_asset(f) || file.rsplit_once('.').is_some_and(|(_, ext)| ext.contains('\u{FFFD}')))
    };
    match names.iter().copied().find(|f| unreadable(f)) {
        Some(bad) => Err(format!("attribution: `{bad}` is not a valid UTF-8 file name, so it can't be checked: rename it")),
        None => Ok(names),
    }
}

/// Runs `cargo xtask attribution`: fails listing each image, font, data or test file that is tracked
/// (or new and not ignored) without a row.
pub fn run(root: &Path) -> Result<(), String> {
    let attribution = std::fs::read_to_string(root.join("ATTRIBUTION.md")).map_err(|e| format!("ATTRIBUTION.md: {e}"))?;
    let listed = super::changed::git(root, &["ls-files", "--cached", "--others", "--exclude-standard", "-z"])?;
    // A file removed from the working tree but not yet from the index doesn't need a row.
    let files: Vec<&str> = names(&listed)?.into_iter().filter(|f| root.join(f).is_file()).collect();
    let missing = uncovered(&files, &attribution);
    if missing.is_empty() {
        println!("attribution: ok");
        return Ok(());
    }
    Err(format!(
        "{}\nattribution: the files above are images, fonts, data or test files with no row in ATTRIBUTION.md. Add a row \
         that names each one (or its directory, or a pattern like `dir/*.png`) by its full path in backticks, with its author or source and its licence",
        missing.iter().map(|f| format!("{f}: no row in ATTRIBUTION.md")).collect::<Vec<_>>().join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "| Icon (`assets/logo.png`) | us | MIT |\n\
        | Fonts (`assets/fonts/*.otf`) | a foundry | OFL |\n\
        | Spaced (`assets/fonts/My Font.ttf`) | a foundry | OFL |\n\
        | Top level (`icons/`) | us | MIT |\n\
        | Test corpus (`crates/map/testdata/generated/`: styles and sample data) | us | MIT |\n\
        | Test images (`crates/x/tests/a.png`, `b.png`) | us | MIT |\n\
        | Root logo (`logo.svg`) | us | MIT |\n\
        | Every crate's fixtures (`crates/*/fixtures/`) | us | MIT |\n\
        | Prose (`cargo xtask notices`, `tl!(\"x\")`, `/etc/hosts`) | n/a | n/a |\n";

    #[test]
    fn a_file_a_row_names_is_covered() {
        let files = [
            "assets/logo.png",
            "assets/fonts/hack.otf",
            "assets/fonts/My Font.ttf",
            "icons/a.svg",
            "icons/deep/b.png",
            "crates/map/testdata/generated/data/marker.png",
            "crates/x/tests/a.png",
            "crates/x/fixtures/a/b.png",
        ];
        assert_eq!(uncovered(&files, TABLE), Vec::<&str>::new());
    }

    #[test]
    fn an_image_or_font_without_a_row_is_found() {
        let files =
            ["assets/new-logo.png", "assets/fonts/hack.ttf", "assets/icon.SVG", "crates/map/testdata/other/marker.png", "docs/shot.webp"];
        assert_eq!(uncovered(&files, TABLE), files.to_vec());
    }

    #[test]
    fn a_bare_file_name_covers_only_a_file_at_the_root() {
        // `b.png` and `logo.svg` are named in rows: they cover the root's files, not same-named ones below.
        let files = ["crates/y/tests/b.png", "b.png", "logo.svg", "assets/logo.svg", "other.svg"];
        assert_eq!(uncovered(&files, TABLE), vec!["crates/y/tests/b.png", "assets/logo.svg", "other.svg"]);
    }

    #[test]
    fn data_anywhere_and_every_test_file_but_source_needs_a_row() {
        let files = [
            "crates/x/data/areas.GeoJSON",
            "docs/example.rgis",
            "crates/x/data/tile.hgt",
            "crates/x/testdata/server.sde",
            "crates/x/tests/data/expected.json",
            "schema/fixtures/plain.rgis",
            "crates/x/tests/no-extension",
            "crates/x/tests/data/catalog.v2.md",
            "crates/x/y/fixtures/expected.toml",
        ];
        assert_eq!(uncovered(&files, TABLE), files.to_vec());
        let source = [
            "crates/x/tests/reads.rs",
            "crates/x/tests/helpers.ts",
            "crates/x/testdata/make.py",
            "crates/x/testdata/README.md",
            "crates/x/testdata/.gitattributes",
            "crates/x/src/words.tsv",
            "crates/x/contests/a.json",
            "server.json",
        ];
        assert_eq!(uncovered(&source, TABLE), Vec::<&str>::new());
    }

    #[test]
    fn other_files_and_lookalike_directories_are_not_asset_files() {
        let files = ["crates/data/src/lib.rs", "README.md", "crates/map/testdata/generated-more/x.png", "iconsx/a.png"];
        assert_eq!(uncovered(&files, TABLE), vec!["crates/map/testdata/generated-more/x.png", "iconsx/a.png"]);
        // A file pattern names files, not what a directory of that name holds.
        assert_eq!(uncovered(&["assets/fonts/x.otf/a.png"], TABLE), vec!["assets/fonts/x.otf/a.png"]);
        // A directory row's `*` stands for one level, not for a path below another directory.
        assert_eq!(uncovered(&["crates/x/y/fixtures/a.png"], TABLE), vec!["crates/x/y/fixtures/a.png"]);
        let ending_in_a_star = "| All of a crate's top level (`crates/*/`) | us | MIT |\n";
        assert_eq!(uncovered(&["crates/a/b.png", "crates/a/b/c.png"], ending_in_a_star), Vec::<&str>::new());
        assert_eq!(uncovered(&["crates/a.png"], ending_in_a_star), vec!["crates/a.png"]);
    }

    #[test]
    fn a_file_name_that_is_not_utf8_is_an_error_not_a_skip() {
        assert_eq!(names("a/b.png\0c.otf\0").unwrap(), vec!["a/b.png", "c.otf"]);
        let lossy = String::from_utf8_lossy(b"a/ok.png\0a/bad\xff.png\0");
        assert!(names(&lossy).unwrap_err().contains("bad\u{FFFD}.png"));
        // A name that is no image or font is none of this check's business, however it is spelt.
        for name in [&b"src/bad\xff.rs"[..], b"bin/bad\xff", b"a.d/bad\xff", b".github/bad\xff"] {
            assert_eq!(names(&String::from_utf8_lossy(name)).unwrap().len(), 1, "{}", String::from_utf8_lossy(name));
        }
        assert!(names(&String::from_utf8_lossy(b"a/b.p\xffg\0")).is_err());
    }

    #[test]
    fn a_root_pattern_without_a_dot_covers_only_root_files() {
        let table = "| Logos (`logo*`) | us |\n";
        assert_eq!(uncovered(&["logo.png", "logo-dark.svg", "assets/logo.png"], table), vec!["assets/logo.png"]);
    }

    #[test]
    fn a_stray_backtick_does_not_shift_later_rows() {
        let table = "| Odd ` row | x |\n| Icon (`assets/logo.png`) | us |\n";
        assert_eq!(uncovered(&["assets/logo.png", "assets/other.png"], table), vec!["assets/other.png"]);
    }

    #[test]
    fn a_pattern_matches_the_whole_path() {
        assert!(wildcard("a/*.png", "a/b/c.png"));
        assert!(wildcard("a/b*", "a/b"));
        assert!(!wildcard("a/*.png", "a/b.png.bak"));
        assert!(!wildcard("a/*.png", "b/a/c.png"));
        assert!(wildcard("x*y*z", "x1y2z"));
        assert!(!wildcard("x*y*z", "x1z"));
        assert!(!wildcard("ab*b", "ab"));
    }
}
