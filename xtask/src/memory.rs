//! `cargo xtask memory [--cli <rustgis-cli>] [--update]`: checks that the command line's peak
//! memory for a fixed set of workflows has not grown (Linux only).
//!
//! It writes a generated point table (`ROWS` rows, 60 mixed fields) and a join table into a
//! temporary directory and has the command line turn the point table into FlatGeobuf, whose reader
//! peaks little above the table it reads (reading CSV briefly holds about twice the table, which
//! would hide a later copy under the load's peak), and into a zipped Shapefile for the scenario
//! that reads one; it packs the FlatGeobuf and the join table into a map package for the scenario
//! that opens one. Then it runs `rustgis-cli run` once per scenario, each in its own process under
//! GNU `time` (`/usr/bin/time`, which reports the child's peak resident memory), and subtracts the
//! peak of the scenario that only loads the table from each scenario's: what the workflow adds over
//! loading, in MiB. That leaves out what every scenario shares (the program's own pages, the loaded
//! table), so a cheaper load doesn't move it, and it varies less between runs and machines than the
//! peak does. These, the load peak itself and the growth from 24 to 32 edits are checked against
//! `xtask/memory-limits.txt`. Each scenario's peak as a multiple of the load's is printed too, for
//! a pull request to give what a change holds as a multiple of the layer.
//!
//! A value over its limit is measured twice more, and its middle value of the three is checked: one
//! peak moves by several MiB between runs of the same build, so a value near its limit would
//! otherwise fail now and then on changes that hold nothing more. A value still over its limit
//! fails the check: something now holds more memory than it did. One well under its limit is
//! reported, so the limit can come down with the fix that lowered it (`--update` writes the
//! measured values plus their headroom). The limits only ever move down.
//!
//! Without `--cli`, it builds the dev `rustgis-cli` first, the build CI measures. A release build
//! adds within 1.5 MiB of it in each scenario, but its load peaks 36 MiB lower, so a local run
//! would pass a `load_mib` CI fails, and `--update` would write a load limit CI can't meet. A
//! `--cli` given by hand with `--update` should be a dev build for the same reason.
//!
//! `cargo xtask memory --formats` only reports (#4648): what each file format takes once read, as
//! a multiple of its size on disk, for the sizing of an ArcGIS package's datasets
//! (`crates/engine/src/cmd/packages.rs`, `read_tenths`). It writes two generated tables (the wide
//! one above and a narrow one of 90,000 bare points) in each format the command line writes
//! without GDAL, and as a File Geodatabase it writes itself (the narrow one there with 900,000
//! points); and two uncompressed GeoTIFFs, also its own, of bytes and of floats. It reads each
//! alone in its own process and divides the peak above an idle run's by the size on disk. It checks
//! and changes no limit.

mod inputs;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Rows in the generated table: enough that the table dominates the process's own memory, few
/// enough that every scenario takes a few seconds.
const ROWS: usize = 60_000;
/// A number some row of each 2000 has in every numeric field, for "set_null" to change.
const SET_NULL: u64 = 5000;
/// Rows in the join table, keyed on every other row of the main table.
const JOIN_ROWS: usize = ROWS / 2;
/// Tiles of the generated virtual point cloud, and the points in each (#4900): all of them shown,
/// as the list holds fewer than its sample's cap.
const TILES: usize = 4;
const TILE_POINTS: usize = 60_000;
/// Lines of the layer with heights, and the vertices in each (#726): 48 MiB of places and 24 MiB of
/// heights, so that a second copy of the heights alone is past the headroom.
const TALL_LINES: usize = 1_500;
const TALL_VERTICES: usize = 2_000;
/// Attribute fields besides the coordinates: text, whole numbers and decimals in turn.
const FIELDS: usize = 60;
/// The memory the command line plans its limits for (`RUSTGIS_MEMORY_BYTES`), whatever the
/// machine has: an 8 GB laptop's, the computer RustGIS should work on at county scale. Its Undo
/// history then keeps up to 2 GiB of copies.
const MEMORY: u64 = 8 << 30;
/// Threads the command line may use, so a runner's core count doesn't change the peak.
const THREADS: &str = "4";
/// Headroom over what a scenario adds, in MiB: 15 plus 5% of it, about what the earlier limits on
/// ratios allowed (0.10 plus 5% of a ratio, at a load peak of 106 MiB). Over 40 runs on GitHub
/// runners what a scenario adds moved by up to 14 MiB between runs, and a release build adds within
/// 1.5 MiB of the dev build this check and CI run, though its peaks are 36 MiB lower. A copy of
/// half the table (the export scenario) adds about 26 MiB, past every limit's headroom.
fn margin(added: f64) -> f64 {
    15.0 + added * 0.05
}

/// The load peak in MiB, the one absolute limit: every other value subtracts it, so a loader that
/// held twice as much would lower them all and pass. The generated table is the same every run,
/// so its load peak is too, within a few MiB of the program's own pages (106 MiB on a GitHub
/// runner's dev build).
const LOAD: &str = "load_mib";

/// The growth from 24 to 32 one-cell edits in MiB, once Undo's memory budget is full (#2431).
const GROWTH: &str = "edits_growth_mib";

/// The scenario that opens a package, unpacked anew each time it runs.
const PACKAGE: &str = "package";

/// The name of a scenario's line in [`LIMITS`]: what it adds over loading, in MiB.
fn key(scenario: &str) -> String {
    if scenario == "load" { LOAD.to_string() } else { format!("{scenario}_added_mib") }
}

/// Headroom over a measured value: 15% for the load peak, else [`margin`].
fn headroom(name: &str, value: f64) -> f64 {
    if name == LOAD { value * 0.15 } else { margin(value) }
}
/// The file of limits, from the workspace root.
pub(crate) const LIMITS: &str = "xtask/memory-limits.txt";

/// One workflow, run in its own process: the commands and whether to save their project.
struct Scenario {
    name: &'static str,
    what: &'static str,
    cmds: Vec<String>,
    save: bool,
}

/// `edit.setValue` on the first `k` rows, one command each.
fn edits(k: usize) -> Vec<String> {
    (0..k).map(|i| format!(r#"edit.setValue={{"layer":"rows","row":{i},"field":"f1","value":{i}}}"#)).collect()
}

/// `path` as a JSON string.
fn quoted(path: &Path) -> String {
    serde_json::Value::String(path.display().to_string()).to_string()
}

fn scenarios(dir: &Path) -> Vec<Scenario> {
    let path = |f: &str| quoted(&dir.join(f));
    let join = format!(r#"layer.addData={{"path":{},"name":"j"}}"#, path("join.csv"));
    let mut scenarios = vec![
        Scenario { name: "load", what: "load the table (the baseline)", cmds: vec![], save: false },
        Scenario {
            name: "join",
            what: "Join Field from a second table into a new layer",
            cmds: vec![
                join,
                r#"gp.run={"tool":"joinField","params":{"target":"rows","targetField":"key","joinTable":"j","joinField":"key","fields":"j1,j2,j3","duplicates":"First","output":"joined"}}"#.into(),
            ],
            save: false,
        },
        Scenario {
            name: "calculate",
            what: "Add Field, then Calculate Field",
            cmds: vec![
                r#"edit.addField={"layer":"rows","name":"calc","type":"double"}"#.into(),
                r#"edit.calculateField={"layer":"rows","field":"calc","expression":"f1 * 2 + f2"}"#.into(),
            ],
            save: false,
        },
        Scenario {
            name: "export",
            what: "Export Features with a filter, written to CSV",
            cmds: vec![
                r#"gp.run={"tool":"exportFeatures","params":{"input":"rows","where":"f1 < 500000","output":"half"}}"#.into(),
                format!(r#"share.exportLayer={{"layer":"half","path":{}}}"#, path("half.csv")),
            ],
            save: false,
        },
        Scenario {
            name: "export_filtered",
            what: "Set a definition query, then Export Features to CSV without cloning",
            cmds: vec![
                r#"layer.definitionQuery={"layer":"rows","where":"f1 < 500000"}"#.into(),
                format!(r#"share.exportLayer={{"layer":"rows","path":{}}}"#, path("filtered.csv")),
            ],
            save: false,
        },
        // Each part is written into the archive as it is made: neither the parts nor the archive
        // is held, so this adds a few batches of records, not a copy of the table.
        Scenario {
            name: "export_zip",
            what: "Export the table to a zipped Shapefile",
            cmds: vec![format!(r#"share.exportLayer={{"layer":"rows","path":{}}}"#, path("export.zip"))],
            save: false,
        },
        Scenario {
            name: "select",
            what: "a click and a rectangle select, through the index of the points' boxes (#2330)",
            cmds: vec![
                r#"select.atPoint={"lon":-93.3,"lat":45.0,"tolerancePx":50}"#.into(),
                r#"select.byRect={"minLon":-93.35,"minLat":44.95,"maxLon":-93.25,"maxLat":45.05}"#.into(),
            ],
            save: false,
        },
        Scenario { name: "edits_2", what: "2 one-cell edits", cmds: edits(2), save: false },
        Scenario { name: "edits_24", what: "24 one-cell edits: Undo holds as much as its budget", cmds: edits(24), save: false },
        Scenario { name: "edits_32", what: "32 one-cell edits", cmds: edits(32), save: false },
        Scenario { name: "save", what: "1 one-cell edit, then save the project", cmds: edits(1), save: true },
        // Every field changes: a copy that shares the points and the text columns (#5911).
        Scenario {
            name: "set_null",
            what: "Set Values To Null in the 40 numeric fields, each with values changed in every part",
            cmds: vec![
                r#"gp.run={"tool":"setValuesToNull","params":{"input":"rows","values":SET_NULL,"output":"nulled"}}"#
                    .replace("SET_NULL", &serde_json::Value::from((0..100).map(|i| SET_NULL + i * 10_000).collect::<Vec<u64>>()).to_string()),
            ],
            save: false,
        },
        // The output copies every attribute of each point (#5504).
        Scenario {
            name: "hot_spot",
            what: "Hot Spot Analysis of every point",
            cmds: vec![r#"gp.run={"tool":"getisOrdGiStar","params":{"input":"rows","field":"f1","output":"hot"}}"#.into()],
            save: false,
        },
        // What a list of tiles holds once read beside the table, as a multiple of the layer (#4900).
        Scenario {
            name: "vpc",
            what: "add a virtual point cloud of 4 LAS tiles, 240,000 points",
            cmds: vec![format!(r#"layer.addData={{"path":{},"name":"cloud"}}"#, path("cloud.vpc"))],
            save: false,
        },
        // A layer whose vertices have heights holds them once beside its places (#726), through an
        // edit that Undo can take back too.
        Scenario {
            name: "heights",
            what: "add 1,500 lines with heights, 3,000,000 vertices, and 1 one-cell edit",
            cmds: vec![
                format!(r#"layer.addData={{"path":{},"name":"tall","stream":false}}"#, path("tall.fgb")),
                r#"edit.setValue={"layer":"tall","row":0,"field":"n","value":-1}"#.into(),
            ],
            save: false,
        },
        // A fifth of the table: a publish in the dev build CI runs takes about a minute for all of it.
        Scenario {
            name: "publish_geojson",
            what: "a fifth of the table to GeoJSON, add it, 1 one-cell edit, then Publish to Source",
            cmds: vec![
                r#"gp.run={"tool":"exportFeatures","params":{"input":"rows","where":"f1 < 200000","output":"part"}}"#.into(),
                format!(r#"share.exportLayer={{"layer":"part","path":{}}}"#, path("part.geojson")),
                format!(r#"layer.addData={{"path":{},"name":"g","stream":false}}"#, path("part.geojson")),
                r#"edit.setValue={"layer":"g","row":0,"field":"f1","value":0}"#.into(),
                r#"source.publish={"layer":"g"}"#.into(),
            ],
            save: false,
        },
        // The same fifth to a Shapefile: Publish to Source writes it twice in memory and reads it
        // back, so what it adds is a few times the file.
        Scenario {
            name: "publish_shapefile",
            what: "a fifth of the table to a Shapefile, add it, 1 one-cell edit, then Publish to Source",
            cmds: vec![
                r#"gp.run={"tool":"exportFeatures","params":{"input":"rows","where":"f1 < 200000","output":"part"}}"#.into(),
                format!(r#"share.exportLayer={{"layer":"part","path":{}}}"#, path("part.shp")),
                format!(r#"layer.addData={{"path":{},"name":"s"}}"#, path("part.shp")),
                r#"edit.setValue={"layer":"s","row":0,"field":"f1","value":0}"#.into(),
                r#"source.publish={"layer":"s"}"#.into(),
            ],
            save: false,
        },
    ];
    let load = format!(r#"layer.addData={{"path":{},"name":"rows"}}"#, path("rows.fgb"));
    for scenario in &mut scenarios {
        scenario.cmds.insert(0, load.clone());
    }
    // The preceding save scenario writes this project with the generated table embedded.
    scenarios.push(Scenario {
        name: "project_open_embedded",
        what: "open the saved project with its embedded table",
        cmds: vec![format!(r#"project.open={{"path":{}}}"#, path("saved.rgis"))],
        save: false,
    });
    // The same table from a zipped Shapefile, read without the FlatGeobuf before it: the zip's
    // members are read as they inflate, so it holds about what loading the table does.
    scenarios.push(Scenario {
        name: "load_zip",
        what: "load the table from a zipped Shapefile",
        cmds: vec![format!(r#"layer.addData={{"path":{},"name":"z"}}"#, path("rows.zip"))],
        save: false,
    });
    // The same table and the join table from a map package: unpacked, then each read (#5088). A
    // package is added though one of its datasets fails, so each is then used by name.
    scenarios.push(Scenario {
        name: PACKAGE,
        what: "open a map package of the table and the join table",
        cmds: vec![
            format!(r#"layer.addData={{"path":{}}}"#, path(inputs::PACKAGE)),
            r#"table.statistics={"layer":"rows","field":"f1"}"#.into(),
            r#"table.remove={"table":"join"}"#.into(),
        ],
        save: false,
    });
    scenarios
}

/// A small deterministic generator (SplitMix64), so every run writes the same tables.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

/// Writes `rows.csv` (points with a `key` and `FIELDS` attributes) and `join.csv` into `dir`.
/// CSV because it is simple to write here; the scenarios read the points from FlatGeobuf.
fn write_tables(dir: &Path) -> Result<(), String> {
    let mut rng = Rng(1);
    let mut csv = String::from("x,y,key");
    for i in 0..FIELDS {
        let _ = write!(csv, ",f{i}");
    }
    csv.push('\n');
    for row in 0..ROWS {
        // A row in each part of a column whose numbers are all ones "set_null" looks for.
        let coded = row % 2000 == 0;
        let x = -93.5 + rng.below(400_000) as f64 / 1e6;
        let y = 44.8 + rng.below(400_000) as f64 / 1e6;
        let _ = write!(csv, "{x:.6},{y:.6},{row}");
        for i in 0..FIELDS {
            let _ = match i % 3 {
                0 => write!(csv, ",text {}", rng.below(1000)),
                1 => write!(csv, ",{}", if coded { SET_NULL } else { rng.below(1_000_000) }),
                _ => write!(csv, ",{:.3}", if coded { SET_NULL as f64 } else { rng.below(10_000_000) as f64 / 1000.0 }),
            };
        }
        csv.push('\n');
    }
    std::fs::write(dir.join("rows.csv"), csv).map_err(|e| format!("rows.csv: {e}"))?;
    let mut join = String::from("key,j1,j2,j3\n");
    for k in 0..JOIN_ROWS {
        let _ = writeln!(join, "{},{},code {},{:.2}", k * 2, rng.below(1_000_000), rng.below(100), rng.below(100_000) as f64 / 100.0);
    }
    std::fs::write(dir.join("join.csv"), join).map_err(|e| format!("join.csv: {e}"))?;
    write_tiles(dir, &mut rng)
}

/// Writes `tall.geojson`, [`TALL_LINES`] lines of [`TALL_VERTICES`] vertices, each with a height,
/// into `dir`; the scenario reads them from a FlatGeobuf, as the points.
fn write_tall(dir: &Path) -> Result<(), String> {
    let mut rng = Rng(2);
    let mut text = String::from(r#"{"type":"FeatureCollection","features":["#);
    for line in 0..TALL_LINES {
        let start = if line == 0 { "" } else { "," };
        let _ = write!(text, r#"{start}{{"type":"Feature","properties":{{"n":{line}}},"geometry":{{"type":"LineString","coordinates":["#);
        let y = 44.8 + line as f64 / 1e4;
        for vertex in 0..TALL_VERTICES {
            let start = if vertex == 0 { "" } else { "," };
            let _ = write!(text, "{start}[{:.4},{y:.4},{:.1}]", -93.5 + vertex as f64 / 1e4, rng.below(10_000) as f64 / 10.0);
        }
        text.push_str("]}}");
    }
    text.push_str("]}");
    std::fs::write(dir.join("tall.geojson"), text).map_err(|e| format!("tall.geojson: {e}"))
}

/// Writes [`TILES`] LAS 1.2 tiles of [`TILE_POINTS`] points (format 0, in longitude/latitude) and
/// `cloud.vpc`, the list naming them, into `dir`.
fn write_tiles(dir: &Path, rng: &mut Rng) -> Result<(), String> {
    const HEADER: usize = 227;
    const RECORD: usize = 20;
    const SCALE: f64 = 1e-7;
    let mut features = Vec::new();
    for tile in 0..TILES {
        let mut b = vec![0u8; HEADER];
        b[0..4].copy_from_slice(b"LASF");
        b[24] = 1;
        b[25] = 2;
        b[94..96].copy_from_slice(&(HEADER as u16).to_le_bytes());
        b[96..100].copy_from_slice(&(HEADER as u32).to_le_bytes());
        b[105..107].copy_from_slice(&(RECORD as u16).to_le_bytes());
        b[107..111].copy_from_slice(&(TILE_POINTS as u32).to_le_bytes());
        for i in 0..3 {
            b[131 + i * 8..139 + i * 8].copy_from_slice(&SCALE.to_le_bytes());
        }
        let (x0, y0) = (-93.5 + 0.1 * tile as f64, 44.8);
        // max x, min x, max y, min y, max z, min z.
        for (at, v) in [(179, x0 + 0.1), (187, x0), (195, y0 + 0.1), (203, y0), (211, 1.0), (219, 0.0)] {
            b[at..at + 8].copy_from_slice(&f64::to_le_bytes(v));
        }
        for _ in 0..TILE_POINTS {
            let mut r = [0u8; RECORD];
            let x = ((x0 + rng.below(100_000) as f64 / 1e6) / SCALE).round() as i32;
            let y = ((y0 + rng.below(100_000) as f64 / 1e6) / SCALE).round() as i32;
            let z = (rng.below(10_000_000) as f64 / 1e7 / SCALE).round() as i32;
            for (k, v) in [x, y, z].into_iter().enumerate() {
                r[k * 4..k * 4 + 4].copy_from_slice(&v.to_le_bytes());
            }
            r[12..14].copy_from_slice(&(rng.below(4096) as u16).to_le_bytes());
            r[14] = 0x09;
            r[15] = 2 + (rng.below(2) as u8) * 4;
            b.extend_from_slice(&r);
        }
        let name = format!("tile{tile}.las");
        std::fs::write(dir.join(&name), b).map_err(|e| format!("{name}: {e}"))?;
        features.push(serde_json::json!({"type": "Feature", "properties": {"pc:count": TILE_POINTS}, "assets": {"data": {"href": format!("./{name}")}}}));
    }
    let list = serde_json::json!({"type": "FeatureCollection", "features": features});
    std::fs::write(dir.join("cloud.vpc"), list.to_string()).map_err(|e| format!("cloud.vpc: {e}"))
}

/// `rustgis-cli run`'s options for every measured run: no installed plugins, the built-in
/// worldview (another one is downloaded first), and a fixed thread count.
const RUN: [&str; 6] = ["run", "--no-plugins", "--worldview", "default", "--threads", THREADS];

/// RustGIS's own directory and worldview overrides, which would bring the person's plugins,
/// settings or downloads into the run.
const UNSET: [&str; 6] =
    ["RUSTGIS_PLUGINS_DIR", "RUSTGIS_APP_DATA_DIR", "RUSTGIS_CONFIG_DIR", "RUSTGIS_CACHE_DIR", "RUSTGIS_WORLDVIEW", "RUSTGIS_LANGUAGE"];

/// Gives `cmd` a clean home in `dir` and [`MEMORY`], so neither the person's settings (threads,
/// plugins) nor the machine's memory change the result.
fn isolate(cmd: &mut Command, dir: &Path) -> Result<(), String> {
    let home = dir.join("home");
    std::fs::create_dir_all(&home).map_err(|e| format!("{}: {e}", home.display()))?;
    cmd.env("HOME", &home).env("XDG_CONFIG_HOME", home.join(".config")).env("XDG_DATA_HOME", home.join(".local/share"));
    for var in UNSET {
        cmd.env_remove(var);
    }
    cmd.env("RUSTGIS_MEMORY_BYTES", MEMORY.to_string());
    // Packages unpack here, not into the folder the person named or their documents.
    cmd.env("RUSTGIS_PACKAGES_DIR", dir.join("packages"));
    Ok(())
}

/// Prints the notices a successful run gave (fields cut, rows skipped, a CRS assumed), so a
/// change in what the generated tables load as shows in the log beside the peaks.
fn echo_notices(label: &str, stderr: &[u8]) {
    for line in String::from_utf8_lossy(stderr).lines().filter(|l| !l.trim().is_empty()) {
        println!("  {label}: {line}");
    }
}

/// Runs one scenario and returns its peak resident memory in KiB.
fn peak_kib(cli: &Path, dir: &Path, s: &Scenario) -> Result<u64, String> {
    let saved = dir.join("saved.rgis");
    if s.name == "project_open_embedded" && !saved.exists() {
        return Err(format!("scenario {} opens {}, which the save scenario writes: run save before it", s.name, saved.display()));
    }
    // Measured again, the save finds its own earlier project, which `--save` refuses to replace.
    if s.save && saved.exists() {
        std::fs::remove_file(&saved).map_err(|e| format!("{}: {e}", saved.display()))?;
    }
    // A package unpacked before is reused, which would leave the unpack out of the peak.
    let unpacked = dir.join("packages");
    if s.name == PACKAGE && unpacked.exists() {
        std::fs::remove_dir_all(&unpacked).map_err(|e| format!("{}: {e}", unpacked.display()))?;
    }
    peak_of(cli, dir, s.name, &s.cmds, s.save.then_some(saved.as_path()))
}

/// Runs `cmds` in one `rustgis-cli run` process (saving the project to `save` when given) and
/// returns its peak resident memory in KiB; `name` names its report file.
fn peak_of(cli: &Path, dir: &Path, name: &str, cmds: &[String], save: Option<&Path>) -> Result<u64, String> {
    let report = dir.join(format!("{name}.peak"));
    let mut cmd = Command::new("/usr/bin/time");
    cmd.args(["-f", "%M", "-o"]).arg(&report).arg(cli).args(RUN);
    isolate(&mut cmd, dir)?;
    for c in cmds {
        cmd.arg("--cmd").arg(c);
    }
    if let Some(saved) = save {
        cmd.arg("--save").arg(saved);
    }
    let out = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("/usr/bin/time: {e}; this check needs GNU time (on Debian or Ubuntu: apt install time)"))?;
    let text = std::fs::read_to_string(&report).unwrap_or_default();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(20).collect();
        return Err(format!("scenario {name} failed ({}):\n{}", out.status, tail.into_iter().rev().collect::<Vec<_>>().join("\n")));
    }
    echo_notices(name, &out.stderr);
    text.lines()
        .rev()
        .find_map(|l| l.trim().parse::<u64>().ok())
        .ok_or_else(|| format!("scenario {name}: no peak memory in /usr/bin/time's report: {text:?}"))
}

/// The limits file: `name = MiB` lines; `#` starts a comment.
pub(crate) fn parse_limits(text: &str) -> Result<Vec<(String, f64)>, String> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or_else(|| format!("{LIMITS}:{}: expected `name = MiB`", n + 1))?;
        let value: f64 = value.trim().parse().map_err(|e| format!("{LIMITS}:{}: {e}", n + 1))?;
        if !(value.is_finite() && value > 0.0) {
            return Err(format!("{LIMITS}:{}: the limit must be a positive number", n + 1));
        }
        out.push((name.trim().to_string(), value));
    }
    Ok(out)
}

/// The values to check, in MiB: the load peak, what each other scenario adds over it, and the growth
/// from 24 to 32 edits. Each edit's Undo step holds a copy of the table (about 0.75 of the load
/// peak), and from about 21 edits on the 2 GiB the Undo history keeps at [`MEMORY`] is full, so
/// more edits should add nothing.
pub(crate) fn measures(peaks: &[(&str, u64)]) -> Result<Vec<(String, f64)>, String> {
    let mib = |kib: u64| kib as f64 / 1024.0;
    let get = |n: &str| peaks.iter().find(|(p, _)| *p == n).map(|(_, kib)| mib(*kib));
    let base = get("load").filter(|b| *b > 0.0).ok_or("no baseline peak")?;
    let mut out: Vec<(String, f64)> = vec![(LOAD.to_string(), base)];
    out.extend(peaks.iter().filter(|(n, _)| *n != "load").map(|(n, kib)| (key(n), (mib(*kib) - base).max(0.0))));
    if let (Some(full), Some(more)) = (get("edits_24"), get("edits_32")) {
        out.push((GROWTH.into(), (more - full).max(0.0)));
    }
    Ok(out)
}

/// Measured values by name, in MiB.
type Values = Vec<(String, f64)>;

/// How many times a value over its limit is measured in all.
const ROUNDS: usize = 3;

/// The measured values over their limits, which are measured again before they fail.
fn past_limit(measured: &[(String, f64)], limits: &[(String, f64)]) -> Vec<String> {
    let over = |name: &str, value: f64| limits.iter().any(|(n, limit)| n == name && value > *limit);
    measured.iter().filter(|(name, value)| over(name, *value)).map(|(name, _)| name.clone()).collect()
}

/// Whether the scenario named `scenario` is run again for the values `names`: those it gives, the
/// load every other value subtracts, both edit runs the growth compares, and every scenario when
/// the load itself is over its limit (since every added value subtracted that first load).
fn runs_again(scenario: &str, names: &[String]) -> bool {
    let load = names.iter().any(|n| n == LOAD);
    let growth = names.iter().any(|n| n == GROWTH) && matches!(scenario, "edits_24" | "edits_32");
    scenario == "load" || load || growth || names.contains(&key(scenario))
}

/// Puts in `measured`, for the values `names` (and every added value when the load itself is in
/// `names`), the middle of each one's first reading and its `rounds`, and returns what to say of
/// each.
fn settle(measured: &mut [(String, f64)], names: &[String], rounds: &[Vec<(String, f64)>]) -> Vec<String> {
    let load = names.iter().any(|n| n == LOAD);
    let mut said = Vec::new();
    for (name, value) in measured.iter_mut().filter(|(n, _)| names.contains(n) || (load && n != GROWTH)) {
        let again = rounds.iter().filter_map(|round| round.iter().find(|(n, _)| n == name).map(|(_, v)| *v));
        let mut values: Vec<f64> = std::iter::once(*value).chain(again).collect();
        let all = values.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>().join(", ");
        values.sort_by(f64::total_cmp);
        *value = values.get(values.len() / 2).copied().unwrap_or(*value);
        if names.contains(name) {
            said.push(format!("{name}: over its limit at first, so measured {} times: {all} MiB; {value:.1} is checked", values.len()));
        } else {
            said.push(format!("{name}: measured {} times with {LOAD}: {all} MiB; {value:.1} is checked", values.len()));
        }
    }
    said
}

/// Compares measured values with the limits: the failures, and the notes on limits that could
/// come down.
pub(crate) fn compare(measured: &[(String, f64)], limits: &[(String, f64)]) -> (Vec<String>, Vec<String>) {
    let (mut over, mut under) = (Vec::new(), Vec::new());
    for (name, value) in measured {
        match limits.iter().find(|(n, _)| n == name) {
            None => over.push(format!("{name}: {value:.1} MiB, but {LIMITS} has no limit for it")),
            Some((_, limit)) if *value > *limit => {
                over.push(format!("{name}: {value:.1} MiB, over its limit of {limit:.1} MiB by {:.1} MiB", value - limit))
            }
            Some((_, limit)) if *value + 2.0 * headroom(name, *value) < *limit => {
                under.push(format!("{name}: {value:.1} MiB, well under its limit of {limit:.1} MiB"))
            }
            Some(_) => {}
        }
    }
    for (name, _) in limits {
        if !measured.iter().any(|(n, _)| n == name) {
            over.push(format!("{name}: in {LIMITS} but not measured; remove it"));
        }
    }
    (over, under)
}

/// The limits file `--update` writes: each measured value plus its headroom, rounded up to 5 MiB,
/// never above the current limit.
fn updated(text: &str, measured: &[(String, f64)], limits: &[(String, f64)]) -> String {
    let mut out: String = text.lines().take_while(|l| l.starts_with('#') || l.trim().is_empty()).map(|l| format!("{l}\n")).collect();
    for (name, value) in measured {
        let new = ((value + headroom(name, *value)) / 5.0).ceil() * 5.0;
        let limit = limits.iter().find(|(n, _)| n == name).map_or(new, |(_, l)| l.min(new));
        let _ = writeln!(out, "{name} = {limit:.2}");
    }
    out
}

/// Builds the dev `rustgis-cli`, the one CI measures, when no `--cli` is given, and returns the
/// executable Cargo reports for it, wherever the target directory is configured.
fn build_cli(root: &Path) -> Result<PathBuf, String> {
    println!("$ cargo build --locked -p rustgis-cli");
    let out = Command::new(env!("CARGO"))
        .args(["build", "--locked", "-p", "rustgis-cli", "--message-format=json-render-diagnostics"])
        .current_dir(root)
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("cargo build -p rustgis-cli failed".into());
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "rustgis-cli")
        .find_map(|m| m["executable"].as_str().map(PathBuf::from))
        .ok_or_else(|| "cargo built rustgis-cli but reported no executable for it".into())
}

/// `cargo xtask memory`: writes the data, runs every scenario once under GNU time with the memory
/// override, prints what each adds over loading against its limit, and fails when one is over;
/// `--update` lowers limits that fell, never raising one.
pub fn run(root: &Path, args: &[String]) -> Result<(), String> {
    const USAGE: &str = "usage: cargo xtask memory [--cli <rustgis-cli>] [--update] [--formats]";
    if !cfg!(target_os = "linux") {
        return Err("cargo xtask memory runs on Linux only (it reads peak memory through GNU time)".into());
    }
    let (mut cli, mut update, mut formats) = (None, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--cli" => cli = Some(PathBuf::from(it.next().ok_or(USAGE)?)),
            "--update" => update = true,
            "--formats" => formats = true,
            _ => return Err(USAGE.into()),
        }
    }
    if formats && update {
        return Err("--formats only reports; it changes no limit".into());
    }
    let cli = match cli {
        Some(c) => resolve_cli(c, std::env::var_os("PATH").as_deref()),
        None => build_cli(root)?,
    };
    if formats {
        return read_formats(&cli);
    }
    let limits_path = root.join(LIMITS);
    let limits_text = std::fs::read_to_string(&limits_path).map_err(|e| format!("{LIMITS}: {e}"))?;
    let limits = parse_limits(&limits_text)?;

    let dir = std::env::temp_dir().join(format!("rustgis-memory-{}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let result = measure(&cli, &dir).and_then(|peaks| {
        let (measured, said) = checked(&cli, &dir, &peaks, &limits)?;
        Ok((peaks, measured, said))
    });
    let _ = std::fs::remove_dir_all(&dir);
    let (peaks, measured, said) = result?;

    let named: Vec<(&str, u64)> = peaks.iter().map(|(s, kib)| (s.name, *kib)).collect();
    let first = measures(&named)?;
    let base = named.iter().find(|(n, _)| *n == "load").map_or(1.0, |(_, kib)| (*kib).max(1) as f64);
    let fmt = |v: Option<f64>| v.map_or("-".to_string(), |v| format!("{v:.1}"));
    let limit_of = |name: &str| limits.iter().find(|(n, _)| n == name).map(|(_, l)| *l);
    // The value checked is the added MiB, or the peak for the load; × load is for pull requests.
    // The table holds the first reading of each; the lines after it say what was measured again.
    println!("{:<22} {:>8} {:>9} {:>7} {:>8}  what", "scenario", "peak MiB", "added MiB", "× load", "limit");
    for (s, kib) in &peaks {
        let added = (s.name != "load").then(|| first.iter().find(|(n, _)| *n == key(s.name)).map_or(0.0, |(_, v)| *v));
        let limit = limit_of(&key(s.name));
        let times = *kib as f64 / base;
        println!("{:<22} {:>8.1} {:>9} {:>7.2} {:>8}  {}", s.name, *kib as f64 / 1024.0, fmt(added), times, fmt(limit), s.what);
    }
    if let Some((_, g)) = first.iter().find(|(n, _)| n == GROWTH) {
        println!(
            "{:<22} {:>8} {:>9.1} {:>7} {:>8}  the peak's growth from 24 to 32 edits",
            "edits_growth",
            "",
            g,
            "",
            fmt(limit_of(GROWTH))
        );
    }

    for s in &said {
        println!("memory: {s}");
    }
    let (mut over, under) = compare(&measured, &limits);
    if update {
        let text = updated(&limits_text, &measured, &limits);
        std::fs::write(&limits_path, text).map_err(|e| format!("{LIMITS}: {e}"))?;
        println!("memory: wrote {LIMITS}; a limit only comes down, so check the diff");
        for (name, _) in limits.iter().filter(|(n, _)| !measured.iter().any(|(m, _)| m == n)) {
            println!("memory: dropped {name} from {LIMITS}: no scenario measures it");
        }
        // The file now matches the scenarios, new ones included; a value over its limit still fails.
        over.retain(|o| !o.ends_with("not measured; remove it") && !o.ends_with("has no limit for it"));
    }
    for u in &under {
        println!("memory: {u}: if a change lowered it on purpose, run `cargo xtask memory --update` and commit {LIMITS}");
    }
    if over.is_empty() {
        println!("memory: ok");
        Ok(())
    } else {
        Err(format!(
            "memory: the peak grew past its limit\n  {}\nFind what allocates or retains more memory in the listed scenario and reduce its peak. \
             A deliberate, unavoidable increase in {LIMITS} needs a maintainer's approval comment using the line printed by CI's No limit raised check.",
            over.join("\n  ")
        ))
    }
}

/// Rows in the narrow table of `--formats`: bare points, where each row's own cost dominates.
/// Under 100,000, past which a Shapefile, GeoPackage, FlatGeobuf or GeoJSON is read in place a view
/// at a time instead of into memory (docs/user-guide/data-formats.md), which would measure no read.
const NARROW_ROWS: usize = 90_000;
/// Rows in the narrow table's File Geodatabase, which is read whole however large: 90,000 points
/// take so little disk that the read's fixed cost would be most of their multiple.
const GEODATABASE_NARROW_ROWS: usize = 900_000;
/// How many times each read is measured: the highest peak counts, the lowest idle run.
const REPEATS: usize = 3;
/// The formats `--formats` writes each table in and reads back, by extension: all written without
/// GDAL, the File Geodatabase (`gdb`) by [`inputs::write_geodatabase`], the rest by the command
/// line.
const FORMATS: [&str; 8] = ["csv", "geojson", "shp", "gpkg", "fgb", "parquet", "kml", "gdb"];
/// The pixels on a side of each GeoTIFF `--formats` reads: enough that the read's fixed cost is a
/// small part of the multiple.
const RASTER_SIDE: u32 = 8000;

/// Writes the narrow table `name` into `dir`: `rows` points with a `key`.
fn write_narrow(dir: &Path, name: &str, rows: usize) -> Result<(), String> {
    let mut rng = Rng(2);
    let mut csv = String::from("x,y,key\n");
    for row in 0..rows {
        let x = -93.5 + rng.below(400_000) as f64 / 1e6;
        let y = 44.8 + rng.below(400_000) as f64 / 1e6;
        let _ = writeln!(csv, "{x:.6},{y:.6},{row}");
    }
    std::fs::write(dir.join(name), csv).map_err(|e| format!("{name}: {e}"))
}

/// The bytes of the files in `folder`, which holds one dataset (a Shapefile's parts together).
fn folder_bytes(folder: &Path) -> Result<u64, String> {
    let mut total = 0u64;
    for entry in std::fs::read_dir(folder).map_err(|e| format!("{}: {e}", folder.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", folder.display()))?;
        let path = entry.path();
        let meta = entry.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    Ok(total)
}

/// How many times its size on disk a read took: the peak over an idle process's, in bytes, over
/// the bytes on disk. 0 for a file with no bytes, and for a peak under the idle one.
fn read_multiple(peak_kib: u64, idle_kib: u64, disk: u64) -> f64 {
    if disk == 0 {
        return 0.0;
    }
    peak_kib.saturating_sub(idle_kib) as f64 * 1024.0 / disk as f64
}

/// `cargo xtask memory --formats`: what each format takes once read, as a multiple of its size on
/// disk, for the sizing of a package's datasets (`read_tenths` in the engine's `cmd/packages.rs`).
fn read_formats(cli: &Path) -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("rustgis-memory-formats-{}", std::process::id()));
    std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let result = read_formats_in(cli, &dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn read_formats_in(cli: &Path, dir: &Path) -> Result<(), String> {
    write_tables(dir)?;
    write_narrow(dir, "narrow.csv", NARROW_ROWS)?;
    write_narrow(dir, "narrow-gdb.csv", GEODATABASE_NARROW_ROWS)?;
    // Idle: the process with nothing to do, the baseline each read's peak is over. A first run of
    // a program not yet in the page cache peaks some 9 MiB lower, which as the lowest would raise
    // every multiple, so one run comes before those counted.
    peak_of(cli, dir, "idle", &[], None)?;
    let mut idle = u64::MAX;
    for _ in 0..REPEATS {
        idle = idle.min(peak_of(cli, dir, "idle", &[], None)?);
    }
    println!("idle process: {:.0} MiB (lowest of {REPEATS} runs); each read's highest of {REPEATS}", idle as f64 / 1024.0);
    println!("{:<8} {:<7} {:>9} {:>9} {:>8}", "shape", "format", "disk MiB", "peak MiB", "x disk");
    let mut highest: Vec<(&str, f64, usize)> = Vec::new();
    // Reads `file` (of `disk` bytes) alone, says what it took and keeps its format's highest.
    let mut read = |shape: &str, ext: &'static str, file: &Path, disk: u64| -> Result<(), String> {
        let cmds = [format!(r#"layer.addData={{"path":{},"name":"t"}}"#, quoted(file))];
        let mut peak = 0;
        for _ in 0..REPEATS {
            peak = peak.max(peak_of(cli, dir, "read", &cmds, None)?);
        }
        let multiple = read_multiple(peak, idle, disk);
        println!("{shape:<8} {ext:<7} {:>9.1} {:>9.0} {multiple:>8.2}", disk as f64 / (1 << 20) as f64, peak as f64 / 1024.0);
        match highest.iter_mut().find(|(e, _, _)| *e == ext) {
            Some((_, h, n)) => {
                *h = h.max(multiple);
                *n += 1;
            }
            None => highest.push((ext, multiple, 1)),
        }
        Ok(())
    };
    for (shape, stem) in [("wide", "rows"), ("narrow", "narrow")] {
        let csv = dir.join(format!("{stem}.csv"));
        let source = quoted(&csv);
        for ext in FORMATS {
            let folder = dir.join(format!("{stem}-{ext}"));
            std::fs::create_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
            let file = folder.join(format!("t.{ext}"));
            if ext == "gdb" {
                let table = if shape == "narrow" { dir.join("narrow-gdb.csv") } else { csv.clone() };
                inputs::write_geodatabase(&table, &file)?;
            } else if ext != "csv" {
                let mut write = Command::new(cli);
                isolate(&mut write, dir)?;
                let out = write
                    .args(RUN)
                    .arg("--cmd")
                    .arg(format!(r#"layer.addData={{"path":{source},"name":"t"}}"#))
                    .arg("--cmd")
                    .arg(format!(r#"share.exportLayer={{"layer":"t","path":{}}}"#, quoted(&file)))
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .output()
                    .map_err(|e| format!("{}: {e}", cli.display()))?;
                if !out.status.success() {
                    println!("{shape:<8} {ext:<7} not measured: writing it failed: {}", String::from_utf8_lossy(&out.stderr).trim());
                    continue;
                }
            } else {
                std::fs::copy(&csv, &file).map_err(|e| format!("{}: {e}", file.display()))?;
            }
            // A geodatabase is the files in its folder; every other dataset, those beside `file`.
            let disk = folder_bytes(if ext == "gdb" { &file } else { &folder })?;
            read(shape, ext, &file, disk)?;
        }
    }
    // Three bands of bytes, as imagery is, and one of floats, as an elevation grid is.
    for (shape, bands, float) in [("byte", 3, false), ("float32", 1, true)] {
        let folder = dir.join(format!("{shape}-tif"));
        std::fs::create_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        let file = folder.join("t.tif");
        inputs::write_geotiff(&file, RASTER_SIDE, bands, float)?;
        read(shape, "tif", &file, folder_bytes(&folder)?)?;
    }
    println!("highest of the two shapes, rounded up to 0.5 (tenths for read_tenths):");
    for (ext, multiple, shapes) in highest {
        if shapes == 2 {
            println!("  {ext:<8} {:>3}", (multiple * 2.0).ceil() as u64 * 5);
        } else {
            println!("  {ext:<8} incomplete ({shapes} of 2 shapes measured; max {multiple:.2}x)");
        }
    }
    Ok(())
}

/// Runs every scenario on freshly written tables.
fn measure(cli: &Path, dir: &Path) -> Result<Vec<(Scenario, u64)>, String> {
    write_tables(dir)?;
    write_tall(dir)?;
    let mut convert = Command::new(cli);
    isolate(&mut convert, dir)?;
    let out = convert
        .args(RUN)
        .arg("--cmd")
        .arg(format!(r#"layer.addData={{"path":{},"name":"rows"}}"#, quoted(&dir.join("rows.csv"))))
        .arg("--cmd")
        .arg(format!(r#"share.exportLayer={{"layer":"rows","path":{}}}"#, quoted(&dir.join("rows.fgb"))))
        .arg("--cmd")
        .arg(format!(r#"share.exportLayer={{"layer":"rows","path":{}}}"#, quoted(&dir.join("rows.zip"))))
        .arg("--cmd")
        .arg(format!(r#"layer.addData={{"path":{},"name":"tall","stream":false}}"#, quoted(&dir.join("tall.geojson"))))
        .arg("--cmd")
        .arg(format!(r#"share.exportLayer={{"layer":"tall","path":{}}}"#, quoted(&dir.join("tall.fgb"))))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(|e| format!("{}: {e}", cli.display()))?;
    if !out.status.success() {
        return Err(format!(
            "writing rows.fgb, rows.zip and tall.fgb failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    echo_notices("rows.fgb, rows.zip and tall.fgb", &out.stderr);
    inputs::write_package(dir)?;
    // As before each later round ([`checked`]), so that their readings compare.
    if let Err(e) = evict(cli) {
        println!("memory: measuring with the program in the page cache: {e}");
    }
    let mut out = Vec::new();
    for s in scenarios(dir) {
        let kib = peak_kib(cli, dir, &s)?;
        out.push((s, kib));
    }
    Ok(out)
}

/// The values of `peaks` to check, those over their limits measured again ([`ROUNDS`] in all), and
/// what to say of these.
fn checked(cli: &Path, dir: &Path, peaks: &[(Scenario, u64)], limits: &[(String, f64)]) -> Result<(Values, Vec<String>), String> {
    let named: Vec<(&str, u64)> = peaks.iter().map(|(s, kib)| (s.name, *kib)).collect();
    let mut measured = measures(&named)?;
    let names = past_limit(&measured, limits);
    if names.is_empty() {
        return Ok((measured, Vec::new()));
    }
    let mut rounds = Vec::new();
    for _ in 1..ROUNDS {
        // The load runs first in each round, the first one's too with the program's pages dropped
        // from the page cache. With them all there its peak comes out some 3 MiB higher (115 to
        // 116 MiB against 112 to 113), which would lower every value of the round. Where they
        // can't be dropped the first readings are checked.
        if let Err(e) = evict(cli) {
            return Ok((measured, vec![format!("{}: over the limit and not measured again: {e}", names.join(", "))]));
        }
        let mut round = Vec::new();
        for (s, _) in peaks.iter().filter(|(s, _)| runs_again(s.name, &names)) {
            round.push((s.name, peak_kib(cli, dir, s)?));
        }
        rounds.push(measures(&round)?);
    }
    let said = settle(&mut measured, &names, &rounds);
    Ok((measured, said))
}

/// Whether `meta` is a regular file the OS can execute.
fn is_executable(meta: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Resolves a bare executable name (`--cli rustgis-cli`) against `path` once, so both execution
/// and `dd`'s page-cache eviction open the same file. Paths with a directory component stay as
/// given.
fn resolve_cli(cli: PathBuf, path: Option<&std::ffi::OsStr>) -> PathBuf {
    let mut parts = cli.components();
    if !matches!((parts.next(), parts.next()), (Some(std::path::Component::Normal(_)), None)) {
        return cli;
    }
    let Some(path) = path else { return cli };
    std::env::split_paths(path)
        .map(|dir| if dir.as_os_str().is_empty() { Path::new(".").join(&cli) } else { dir.join(&cli) })
        .find(|candidate| std::fs::metadata(candidate).is_ok_and(|m| is_executable(&m)))
        .unwrap_or(cli)
}

/// GNU `dd`, as [`peak_of`] runs GNU time: by its own path.
const DD: &str = "/usr/bin/dd";

/// Drops `file` from the page cache, through GNU `dd`, which needs no rights for it.
/// A file system kept in memory (tmpfs) keeps its pages, the same before every round.
fn evict(file: &Path) -> Result<(), String> {
    let mut from = std::ffi::OsString::from("if=");
    from.push(file);
    let out = Command::new(DD).arg(from).args(["iflag=nocache", "count=0"]).output().map_err(|e| format!("{DD}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{DD} (GNU coreutils is needed): {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_over_its_limit_is_judged_by_the_middle_of_three_rounds() {
        let v = |vpc: f64, growth: f64| vec![(LOAD.to_string(), 108.0), ("vpc_added_mib".to_string(), vpc), (GROWTH.to_string(), growth)];
        let limits = [(LOAD.to_string(), 125.0), ("vpc_added_mib".to_string(), 65.0), (GROWTH.to_string(), 10.0)];
        // One high reading of a build that holds no more: what CI measured, 65.2 among 56 to 63.
        let mut measured = v(65.2, 0.1);
        let names = past_limit(&measured, &limits);
        assert_eq!(names, ["vpc_added_mib"]);
        let said = settle(&mut measured, &names, &[v(57.0, 40.0), v(58.8, 40.0)]);
        assert_eq!(measured, v(58.8, 0.1), "a value within its limit keeps its first reading");
        assert_eq!(said, ["vpc_added_mib: over its limit at first, so measured 3 times: 65.2, 57.0, 58.8 MiB; 58.8 is checked"]);
        assert!(compare(&measured, &limits).0.is_empty());
        // One that holds more fails still, though one reading comes out under the limit.
        let mut measured = v(70.0, 0.1);
        settle(&mut measured, &names, &[v(64.0, 0.1), v(69.0, 0.1)]);
        let (over, _) = compare(&measured, &limits);
        assert_eq!(over, ["vpc_added_mib: 69.0 MiB, over its limit of 65.0 MiB by 4.0 MiB"]);
    }

    #[test]
    fn a_round_runs_the_load_and_what_its_values_need() {
        let ran = |names: &[&str]| -> Vec<&str> {
            let names: Vec<String> = names.iter().map(ToString::to_string).collect();
            scenarios(Path::new("/x")).iter().map(|s| s.name).filter(|s| runs_again(s, &names)).collect()
        };
        assert_eq!(ran(&["vpc_added_mib"]), ["load", "vpc"]);
        assert_eq!(ran(&[GROWTH]), ["load", "edits_24", "edits_32"]);
        let all: Vec<&str> = scenarios(Path::new("/x")).iter().map(|s| s.name).collect();
        assert_eq!(ran(&[LOAD]), all);
    }

    #[test]
    fn remeasuring_load_also_settles_added_values() {
        let v = |load: f64, vpc: f64, growth: f64| {
            vec![(LOAD.to_string(), load), ("vpc_added_mib".to_string(), vpc), (GROWTH.to_string(), growth)]
        };
        let limits = [(LOAD.to_string(), 125.0), ("vpc_added_mib".to_string(), 65.0), (GROWTH.to_string(), 10.0)];
        // A high first load reading lowers every added value computed against it; rerunning load
        // alone would let a real regression in vpc_added_mib pass once load settles down.
        let mut measured = v(126.0, 55.0, 0.1);
        let names = past_limit(&measured, &limits);
        assert_eq!(names, [LOAD]);
        let said = settle(&mut measured, &names, &[v(110.0, 71.0, 40.0), v(110.0, 71.0, 40.0)]);
        assert_eq!(measured, v(110.0, 71.0, 0.1), "added values settle with load; edits_growth_mib keeps its first reading");
        assert_eq!(
            said,
            [
                "load_mib: over its limit at first, so measured 3 times: 126.0, 110.0, 110.0 MiB; 110.0 is checked",
                "vpc_added_mib: measured 3 times with load_mib: 55.0, 71.0, 71.0 MiB; 71.0 is checked",
            ]
        );
        let (over, _) = compare(&measured, &limits);
        assert_eq!(over, ["vpc_added_mib: 71.0 MiB, over its limit of 65.0 MiB by 6.0 MiB"]);
    }

    #[test]
    fn a_bare_cli_name_is_resolved_against_path() {
        let dir = std::env::temp_dir().join(format!("rustgis-memory-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dir_entry = dir.join("dir_entry");
        let nonexec = dir.join("nonexec");
        let exec = dir.join("exec");
        std::fs::create_dir_all(dir_entry.join("tool")).unwrap();
        std::fs::create_dir_all(&nonexec).unwrap();
        std::fs::create_dir_all(&exec).unwrap();
        std::fs::write(nonexec.join("tool"), b"nope").unwrap();
        let target = exec.join("tool");
        std::fs::write(&target, b"ok").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(nonexec.join("tool"), std::fs::Permissions::from_mode(0o644)).unwrap();
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(unix)]
        let search = std::env::join_paths([&dir_entry, &nonexec, &exec]).unwrap();
        #[cfg(not(unix))]
        let search = std::env::join_paths([&dir_entry, &exec]).unwrap();

        assert_eq!(resolve_cli(PathBuf::from("tool"), Some(search.as_os_str())), target);
        assert_eq!(resolve_cli(PathBuf::from("./tool"), Some(search.as_os_str())), PathBuf::from("./tool"));
        assert_eq!(resolve_cli(PathBuf::from("sub/tool"), Some(search.as_os_str())), PathBuf::from("sub/tool"));
        assert_eq!(resolve_cli(PathBuf::from("missing"), Some(search.as_os_str())), PathBuf::from("missing"));
        assert_eq!(resolve_cli(PathBuf::from("tool"), None), PathBuf::from("tool"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A package is opened by a scenario of its own, so CI sees what unpacking and reading one
    /// holds (#5088). Each dataset is then used by name, so one that didn't load fails the run
    /// rather than leaving it to measure less.
    #[test]
    fn a_scenario_opens_a_package() {
        let all = scenarios(Path::new("/x"));
        let package = all.iter().find(|s| s.name == "package");
        let cmds = package.map(|s| s.cmds.as_slice()).unwrap_or_default();
        assert!(cmds.first().is_some_and(|c| c.starts_with("layer.addData=") && c.contains(".mpkx")), "no scenario opens a package");
        // The join table has no coordinates, so it is a standalone table: named by `"table"`.
        for used in [r#""layer":"rows""#, r#""table":"join""#] {
            assert!(cmds.iter().skip(1).any(|c| c.contains(used)), "nothing needs {used} to have loaded: {cmds:?}");
        }
    }

    #[test]
    fn the_committed_limits_cover_every_scenario() {
        let text = include_str!("../memory-limits.txt");
        let limits = parse_limits(text).unwrap();
        let mut names: Vec<String> = vec![LOAD.to_string()];
        names.extend(scenarios(Path::new("/x")).iter().filter(|s| s.name != "load").map(|s| key(s.name)));
        names.push(GROWTH.into());
        let limited: Vec<String> = limits.iter().map(|(n, _)| n.clone()).collect();
        assert_eq!(names, limited);
    }

    #[test]
    fn added_memory_compares_with_its_limits() {
        // Peaks in KiB: loading 100 MiB, two edits 150 MiB, 24 edits 150 MiB, 32 edits 300 MiB.
        let peaks = [("load", 100 << 10), ("edits_2", 150 << 10), ("edits_24", 150 << 10), ("edits_32", 300 << 10)];
        let measured = measures(&peaks).unwrap();
        assert_eq!(
            measured,
            vec![
                (LOAD.into(), 100.0),
                ("edits_2_added_mib".into(), 50.0),
                ("edits_24_added_mib".into(), 50.0),
                ("edits_32_added_mib".into(), 200.0),
                (GROWTH.into(), 150.0)
            ]
        );
        let limits = parse_limits(
            "# c\nload_mib = 120\nedits_2_added_mib = 90\nedits_24_added_mib = 60\nedits_32_added_mib = 150 # grows\nedits_growth_mib = 160\n",
        )
        .unwrap();
        let (over, under) = compare(&measured, &limits);
        assert_eq!(over.len(), 1, "{over:?}");
        assert!(over[0].starts_with("edits_32_added_mib: 200.0 MiB, over its limit of 150.0 MiB by 50.0 MiB"), "{over:?}");
        assert_eq!(under.len(), 1, "{under:?}");
        assert!(under[0].starts_with("edits_2_added_mib"), "{under:?}");
        assert!(parse_limits("edits_2_added_mib = -1").is_err() && parse_limits("edits_2_added_mib").is_err());

        // A loader holding twice as much lowers what every scenario adds, but its own limit catches it.
        let (over, _) = compare(&[(LOAD.into(), 344.0)], &[(LOAD.into(), 200.0)]);
        assert!(over[0].starts_with("load_mib: 344.0 MiB, over its limit of 200.0 MiB"), "{over:?}");
    }

    #[test]
    fn a_cheaper_load_leaves_what_a_scenario_adds_alone() {
        // The same 60 MiB on top of a load of 150 MiB and of 100: a peak ratio would rise from 1.40
        // to 1.60 and fail a limit set before the load got cheaper; what the scenario adds stays.
        let before = measures(&[("load", 150 << 10), ("publish_geojson", 210 << 10)]).unwrap();
        let after = measures(&[("load", 100 << 10), ("publish_geojson", 160 << 10)]).unwrap();
        assert_eq!(before[1], ("publish_geojson_added_mib".to_string(), 60.0));
        assert_eq!(after[1], before[1]);
    }

    #[test]
    fn update_only_lowers_limits() {
        let text = "# head\n\nedits_2_added_mib = 40.00\nedits_8_added_mib = 20.00\n";
        let limits = parse_limits(text).unwrap();
        let measured = vec![("edits_2_added_mib".to_string(), 12.0), ("edits_8_added_mib".to_string(), 30.0)];
        // 12 MiB gets 15 plus 5% and rounds up to 5 MiB; 30 MiB would get 50, over its limit of 20.
        assert_eq!(updated(text, &measured, &limits), "# head\n\nedits_2_added_mib = 30.00\nedits_8_added_mib = 20.00\n");
        // The load peak gets 15% and rounds up to 5 MiB.
        assert_eq!(updated("", &[(LOAD.into(), 172.0)], &[]), "load_mib = 200.00\n");
    }

    #[test]
    fn a_read_is_a_multiple_of_its_size_on_disk() {
        // 3 MiB over an idle 1 MiB, for a file of 1 MiB: read took three times its size.
        assert_eq!(read_multiple(4096, 1024, 1 << 20), 3.0);
        assert_eq!(read_multiple(4096, 1024, 0), 0.0, "no bytes on disk, no multiple");
        assert_eq!(read_multiple(512, 1024, 1 << 20), 0.0, "under the idle peak is none");
    }

    #[test]
    fn folder_bytes_reports_missing_folder() {
        let missing = std::env::temp_dir().join(format!("rustgis-memory-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&missing);
        assert!(folder_bytes(&missing).is_err());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn formats_only_report() {
        let args = ["--formats".to_string(), "--update".to_string()];
        assert_eq!(run(Path::new("."), &args).unwrap_err(), "--formats only reports; it changes no limit");
    }

    #[test]
    fn the_tables_are_the_same_every_time() {
        let mut a = Rng(1);
        let mut b = Rng(1);
        assert!((0..100).all(|_| a.next() == b.next()));
    }
}
