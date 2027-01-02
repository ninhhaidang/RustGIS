//! Several layers of one file named together by Add Data's `"layers"` (#5089): tables of a
//! GeoPackage or a DuckDB database, feature classes of a File Geodatabase, geometry columns of a
//! GeoParquet, or layers of a file GDAL reads. Each is added as `"layer"` adds it by itself, all in
//! one command: one Undo step, one read with progress and Cancel, and the ones that fail said
//! together while the others are added. (A package's `"layers"` are [`super::packages`]'.)
//!
//! Native only, as the layer picker is.

use std::path::Path;

use serde_json::{Value, json};

use super::ps;
use crate::{CmdResult, Session};

const NAME: &str = "Add Data";

/// The most layers that couldn't be added that are named with why; the rest are counted.
const MAX_FAILURES_SAID: usize = 5;

/// The most names `"layers"` takes, each of which opens the file.
const MAX_LAYERS: usize = 10_000;

/// Whether Add Data takes several of the layers of the file at `path` in `"layers"`: the files the
/// layer picker lists the layers of, but for ArcGIS packages (which take `"layers"` their own way).
pub fn takes_layers(path: &str) -> bool {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    if rustgis_data::raster::aig::is_grid_path(trimmed) || super::packages::is_package(trimmed) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.ends_with(".gdb")
        || lower.ends_with(".gdbtable")
        || rustgis_data::raster::is_gpkg_name(trimmed)
        || super::layer::is_parquet_name(trimmed)
        || rustgis_data::source::duckdb::is_duckdb_name(&lower)
        || rustgis_data::source::gdal::is_gdal_name(&lower)
}

/// The names `"layers"` gives, as given and in that order, each once. Where the format's names
/// ignore case and outer spaces, as `"layer"` takes them, two that differ only in those are one; in
/// a file GDAL reads or a GeoParquet's columns they are two.
fn names(p: &Value, path: &str) -> Result<Vec<String>, String> {
    if p.get("layer").is_some_and(|v| !v.is_null() && !v.as_str().is_some_and(|s| s.trim().is_empty())) {
        return Err(format!("{path}: \"layer\" and \"layers\" were both given; give one"));
    }
    let given: Option<Vec<&str>> = p.get("layers").and_then(Value::as_array).and_then(|names| names.iter().map(Value::as_str).collect());
    let Some(given) = given else {
        return Err(format!("{path}: \"layers\" is a list of layer names, such as [\"roads\", \"rivers\"]"));
    };
    if given.is_empty() || given.iter().any(|n| n.trim().is_empty()) {
        return Err(format!(
            "{path}: \"layers\" is empty or holds a blank name; name the layers to add, or leave it out to add every layer"
        ));
    }
    if given.len() > MAX_LAYERS {
        return Err(format!("{path}: \"layers\" names more than {MAX_LAYERS} layers; add them in smaller groups"));
    }
    let lower = path.to_ascii_lowercase();
    let any_case = lower.ends_with(".gpkg")
        || rustgis_data::filegdb::is_geodatabase(Path::new(&*super::layer::gdb_path(path)))
        || rustgis_data::source::duckdb::is_duckdb_name(&lower);
    let mut seen = std::collections::HashSet::new();
    // ASCII case only, as the readers compare: tables `Ä` and `ä` are two.
    let key = |n: &str| if any_case { n.trim().to_ascii_lowercase() } else { n.to_string() };
    Ok(given.into_iter().filter(|n| seen.insert(key(n))).map(str::to_string).collect())
}

/// One layer to add: Add Data's parameters for it, and its read when one was made ahead.
struct Member {
    layer: String,
    params: Value,
    ready: Option<super::reads::Ready>,
    geodatabase: Option<rustgis_data::Result<rustgis_data::filegdb::Read>>,
}

/// What [`ahead`] read.
struct PicksRead {
    members: Result<Vec<Member>, String>,
}

/// The key the read is placed under: the whole call.
fn key(p: &Value) -> String {
    format!("layer-picks:{p}")
}

/// Add Data's parameters for each layer `"layers"` names.
fn members(p: &Value, path: &str) -> Result<Vec<Member>, String> {
    let names = names(p, path)?;
    // A table has no geometry columns to name, and `"layer"` would give the whole table for each.
    if super::layer::is_parquet_name(path)
        && rustgis_data::source::open_path(Path::new(path), None)
            .is_ok_and(|source| source.info().format == rustgis_data::source::parquet::TABLE_FORMAT)
    {
        return Err(format!("{path}: a Parquet table with no geometry column has no layers to name; leave \"layers\" out"));
    }
    let mut template = p.clone();
    if let Some(template) = template.as_object_mut() {
        template.remove("layers");
        template.remove("layer");
        // A name given is one layer's.
        if names.len() > 1 {
            template.remove("name");
        }
        // Said ignored once, of the file ([`add`]), not again for each layer.
        for k in ["undef", "variable", "index"] {
            template.remove(k);
        }
        if !super::layer::takes_dbf_encoding(path) {
            template.remove("encoding");
        }
    }
    Ok(names
        .into_iter()
        .map(|layer| {
            let mut params = template.clone();
            if let Some(o) = params.as_object_mut() {
                o.insert("layer".into(), json!(layer));
            }
            Member { layer, params, ready: None, geodatabase: None }
        })
        .collect())
}

/// Add Data's read of the layers named, on its read thread: each layer's own read, one after
/// another, as Add Data makes it for that layer. The command takes them ([`add`]).
pub(crate) fn ahead(p: &Value, preview: bool) -> Option<super::reads::ReadWork> {
    let path = ps(p, "path")?.to_string();
    let p = p.clone();
    Some(super::reads::ahead(NAME, key(&p), move || {
        let members = members(&p, &path).and_then(|mut members| {
            for member in &mut members {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                // A layer's read that fails gives its failure to the command, as Add Data's own.
                member.ready = super::layer::add_data_ahead(&member.params, preview).and_then(|work| work.run_here().ok());
                // A geodatabase's feature class or table too, which Add Data would read as it adds
                // it.
                let gdb = super::layer::gdb_path(&path);
                // (A Zarr store is one whatever its name ends in, as Add Data reads it.)
                if !rustgis_data::raster::zarr::is_store(Path::new(&*gdb)) && rustgis_data::filegdb::is_geodatabase(Path::new(&*gdb)) {
                    let read = rustgis_data::filegdb::read_dir(Path::new(&*gdb), Some(member.layer.trim()));
                    super::missing_codes::look_through(read.iter().flat_map(|read| &read.layers));
                    member.geodatabase = Some(read);
                }
            }
            Ok(members)
        });
        PicksRead { members }
    }))
}

/// Add Data of the layers `"layers"` names: each added as `"layer"` adds it, the ones that fail
/// said together. It fails, adding nothing, when none is added or when it is cancelled.
pub(crate) fn add(s: &mut Session, p: &Value, path: &str) -> CmdResult {
    // Each layer's add says which of the parameters it ignores: once for them all.
    s.saying_once(|s| add_each(s, p, path))
}

fn add_each(s: &mut Session, p: &Value, path: &str) -> CmdResult {
    let PicksRead { members } = match super::reads::take::<PicksRead>(s, &key(p)) {
        Some(read) => read,
        None => PicksRead { members: members(p, path) },
    };
    let members = members?;
    let asked = members.len();
    // What is checked of the file is said once: each layer's own add then has nothing to say.
    super::layer::add_data_checks(s, p, path)?;
    if let Some(name) = ps(p, "name").map(str::trim).filter(|n| !n.is_empty() && asked > 1) {
        s.notify(format!("{path}: the name '{name}' was not used: the {asked} layers keep their own names"), false);
    }
    let (mut added, mut landed, mut tables) = (Vec::new(), Vec::new(), Vec::new());
    let maps_before = s.project.maps.len();
    let mut failed: Vec<(String, String)> = Vec::new();
    let (mut features, mut streamed) = (0u64, false);
    for Member { layer, params, ready, geodatabase } in members {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let began = s.project.active_map;
        // A layer that fails leaves nothing of itself behind, and is said below with the others,
        // not on its own.
        let said_before = s.said_once.clone();
        let result = super::reads::placing(s, ready, |s| {
            s.savepoint(NAME, |s| {
                let gdb = super::layer::gdb_path(path);
                let out = match geodatabase {
                    Some(read) => super::layer::add_data_checks(s, &params, &gdb)
                        .and_then(|_| super::layer::add_geodatabase_with(s, &params, &gdb, Some(read))),
                    None => super::layer::add_data_file(s, &params),
                };
                s.quiet_failure = out.is_err();
                out
            })
        });
        // One that failed for Cancel isn't one left out: the whole add is cancelled.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        match result {
            Ok(result) => {
                landed.extend(super::layer::landed_layers(s, began, &result));
                tables.extend(result.get("tables").and_then(Value::as_array).into_iter().flatten().cloned());
                tables.extend(result.get("table").cloned());
                features = features.saturating_add(result.get("features").and_then(Value::as_u64).unwrap_or(0));
                streamed |= result.get("streamed") == Some(&Value::Bool(true));
                added.push(json!({"layer": layer, "result": result}));
            }
            Err(e) => {
                // Its notices went with it, so the next layer says its own.
                s.said_once = said_before;
                failed.push((layer, e));
            }
        }
    }
    let said = |failed: &[(String, String)]| {
        let mut said: Vec<String> =
            failed.iter().take(MAX_FAILURES_SAID).map(|(layer, e)| format!("{}: {e}", rustgis_data::loss::shown(layer))).collect();
        if failed.len() > MAX_FAILURES_SAID {
            said.push(format!("and {} more", failed.len() - MAX_FAILURES_SAID));
        }
        said.join("; ")
    };
    if added.is_empty() {
        // One layer's failure is its own, as `"layer"` says it.
        return Err(match failed.as_slice() {
            [(_, e)] => e.clone(),
            [(_, first), ..] => rustgis_data::error::ErrorCode::with_context(
                first,
                format!("{path}: none of the {asked} layers was added ({})", said(&failed)),
            ),
            [] => format!("{path}: nothing was added"),
        });
    }
    if !failed.is_empty() {
        let n = failed.len();
        let were = if n == 1 { "wasn't" } else { "weren't" };
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!("{path}: {n} of the {asked} layers {were} added: {}", said(&failed)).into(),
        );
    }
    super::layer::frame_made_maps(s, maps_before, None);
    // Layer ids are each map's (#1971): those on the map in view are `layers`, the rest named by map.
    let (layers, elsewhere) = super::layer::layers_by_view(s, &landed);
    let mut out = json!({
        "layer": layers.first(),
        "layers": layers,
        "added": added,
        "features": features,
        "streamed": streamed,
    });
    if let Some(o) = out.as_object_mut() {
        if !tables.is_empty() {
            o.insert("tables".into(), Value::Array(tables));
        }
        if !elsewhere.is_empty() {
            o.insert("onOtherMaps".into(), Value::Array(elsewhere));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of a test's own, holding `junk.gdb`, removed after it.
    struct Dir(std::path::PathBuf);
    impl Dir {
        fn junk_geodatabase(name: &str) -> Dir {
            let dir = Dir(std::env::temp_dir().join(format!("rustgis-picks-{name}-{}", std::process::id())));
            let gdb = dir.0.join("junk.gdb");
            std::fs::create_dir_all(&gdb).unwrap();
            std::fs::write(gdb.join("a00000001.gdbtable"), "not a table").unwrap();
            std::fs::write(gdb.join("a00000001.gdbtablx"), "not an index").unwrap();
            dir
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A geodatabase named by one of its tables is the geodatabase, whose names ignore case.
    #[test]
    fn a_geodatabase_named_by_a_table_in_it_takes_its_names_as_the_folder_does() {
        let dir = Dir::junk_geodatabase("table");
        let folder = dir.0.join("junk.gdb");
        for path in [folder.clone(), folder.join("a00000001.gdbtable")] {
            let names = names(&json!({"layers": ["a", " A "]}), &path.display().to_string()).unwrap();
            assert_eq!(names, ["a"], "{}", path.display());
        }
    }

    /// A geodatabase's layers are read on the read thread, not as the command adds them.
    #[test]
    fn a_geodatabases_layers_are_read_ahead() {
        let dir = Dir::junk_geodatabase("ahead");
        let gdb = dir.0.join("junk.gdb");
        let p = json!({"path": gdb.display().to_string(), "layers": ["a", "b"]});
        let ready = ahead(&p, true).unwrap().run_here().unwrap();
        let read = ready.value.downcast_ref::<PicksRead>().unwrap();
        let members = read.members.as_ref().unwrap();
        assert_eq!(members.len(), 2);
        assert!(members.iter().all(|m| m.geodatabase.as_ref().is_some_and(Result::is_err)), "read, and failed, there");
    }
}
