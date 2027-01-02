//! QGIS projects and layer styles: `project.importQgis` opens a `.qgs` (or `.qgz`) as a new map,
//! with its layers, their order, visibility and styles, its coordinate system and its view;
//! `style.importQgis` gives a layer a `.qml` style. Both say what they couldn't carry over
//! (`rustgis_map::qgis::Report`). `style.exportQgis` writes a feature layer's look as a `.qml`.

use rustgis_data::loss::LossCode;
use rustgis_geom::{Coord, Extent};
use rustgis_map::qgis::{self, NoteKind, Report, Source, listed};
use serde_json::{Value, json};

use super::{need_layer, ps};
use crate::{CmdResult, CommandSpec as C, Session};

#[cfg(target_arch = "wasm32")]
use super::reads::no_read as prepare_import;

#[cfg(not(target_arch = "wasm32"))]
fn prepare_import(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    Ok(import_ahead(s, p, ctx.native).into())
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("project.importQgis", "Import QGIS Project", "Project › Import", import_project).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved).with(crate::policy::Effect::Files).with(crate::policy::Effect::Network))
            .read_ahead("Import QGIS Project", true, prepare_import)
            .params(
            r#"{"path"?: "*.qgs|*.qgz", "text"?: "a .qgs file's text", "data"?: "a .qgs or .qgz file, base64", "dir"?: "the folder its relative paths start from (default: the file's)"} → the map, the layers added, the print layouts added (`layouts`, when any) and notes on what wasn't carried over; for Assistant, MCP and plugin calls, marker pictures named by file aren't read"#,
        ),
        C::new("style.importQgis", "Import QGIS Style", "Style › Styles", import_style).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).when(need_layer)
            .read_ahead("Import QGIS Style", false, |s, p, _| Ok(style_ahead(s, p).into()))
            .params(
            r#"{"layer"?, "path"?: "*.qml", "text"?: "a .qml file's text", "data"?: "a .qml file, base64"} → notes on what wasn't carried over; for Assistant, MCP and plugin calls, only marker pictures embedded in the style are read"#,
        ),
        C::new("style.exportQgis", "Export QGIS Style", "Style › Styles", export_style).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).when(need_layer)
            .view()
            .params(r#"{"layer"?, "path": "*.qml"} → the file written, and notes on what the style couldn't hold"#),
    ]
}

/// A QGIS file's text: a `.qgs` or `.qml` as it is, a `.qgz` (a zip archive) its `.qgs`.
fn qgis_text(p: &Value) -> Result<String, String> {
    let bytes = match (ps(p, "data"), ps(p, "text"), ps(p, "path")) {
        (Some(d), ..) => {
            // Base64 is 4 characters for 3 bytes: a payload past the file limit isn't decoded.
            if d.len() as u64 > MAX_FILE / 3 * 4 + 4 {
                return Err("data is too large for a QGIS file".into());
            }
            use base64::Engine;
            base64::engine::general_purpose::STANDARD.decode(d.trim()).map_err(|_| "data must be base64".to_string())?
        }
        (None, Some(t), _) if t.len() > MAX_XML => return Err("text is too large for a QGIS project or style".into()),
        (None, Some(t), _) => return Ok(t.to_string()),
        (None, None, Some(path)) => read_file(path)?,
        _ => return Err("path, text or data is required".into()),
    };
    if bytes.starts_with(b"PK") {
        let entries = rustgis_data::zip::read_matching_within(&bytes, |n| n.to_ascii_lowercase().ends_with(".qgs"), MAX_XML)?;
        let (_, qgs) = entries.into_iter().next().ok_or("the .qgz holds no .qgs project")?;
        return String::from_utf8(qgs).map_err(|_| "the .qgz's project isn't text".to_string());
    }
    if bytes.len() > MAX_XML {
        return Err("too large for a QGIS project or style".into());
    }
    String::from_utf8(bytes).map_err(|_| "not a QGIS file (it isn't text)".to_string())
}

/// The folder a project's relative paths start from: `dir` (a blank one is none, so they don't
/// start from the working directory), else the file's own (`.` for a file named without one).
pub(super) fn project_dir(p: &Value) -> Option<String> {
    ps(p, "dir").filter(|d| !d.trim().is_empty()).map(str::to_string).or_else(|| file_dir(p))
}

/// A project read and parsed, with what its parse noted (its markers' images read).
pub(super) struct Parsed {
    pub(super) project: qgis::Project,
    pub(super) report: Report,
}

/// Reads and parses the project `p` names: one read of its file (at most [`MAX_FILE`] bytes, a
/// `.qgz` unzipped) and one parse of its XML (within [`MAX_XML`]), its markers' images read; only
/// images embedded in their styles when `embedded_only`, with named files noted as not read.
fn parse(p: &Value, embedded_only: bool) -> Result<Parsed, String> {
    let text = qgis_text(p)?;
    let dir = project_dir(p);
    let mut report = Report::default();
    let project = qgis::read_project(
        &text,
        dir.as_deref().unwrap_or_default(),
        &mut marker_images(embedded_only.then_some(qgis::IMAGE_NOT_LISTED)),
        &mut report,
    )?;
    Ok(Parsed { project, report })
}

/// The folder of the file `path` names (`.` for a file named without one), which its relative
/// paths start from.
fn file_dir(p: &Value) -> Option<String> {
    ps(p, "path").and_then(|path| std::path::Path::new(path).parent()).map(|d| match d.to_string_lossy() {
        d if d.is_empty() => ".".to_string(),
        d => d.into_owned(),
    })
}

/// The most bytes of base64 of raster and SVG marker images one import reads: what a run keeps
/// (`MAX_PICTURES_BYTES`), counting those that turn out not to draw too, so a project naming many
/// files that aren't images reads no more than one of images (in tests, a few small images').
const MARKER_READ_BYTES: usize = if cfg!(test) { 1 << 10 } else { rustgis_map::symbology::MAX_PICTURES_BYTES };

/// The importer's reader of raster image and SVG markers' images ([`qgis::ReadImage`]): [`marker_image`]
/// within [`MARKER_READ_BYTES`] for the import. With `embedded_only`, a picture named by file is
/// not read and gives that reason. On the import's thread, as the rest of it is
/// (`import_project` says why; `import_style` reads on a thread of its own in the desktop app,
/// [`style_ahead`]): each read is one file of at most 1.5 MiB, only a regular file is opened (a
/// pipe or a device would wait for a writer), and the bound caps them all. Each looks at Cancel.
fn marker_images(
    embedded_only: Option<&'static str>,
) -> impl FnMut(&str, Option<&qgis::SvgColours>) -> Result<(String, f32, bool), (&'static str, bool)> {
    let mut read = 0;
    move |source, colours| {
        if let Some(reason) = embedded_only.filter(|_| !source.starts_with("base64:")) {
            return Err((reason, false));
        }
        // Under a Cancel (a style read on a thread of its own, a project imported by a script or model)
        // a Cancel stops the images here; the import notes each as skipped, so its caller looks at
        // Cancel again once the parse is done and gives the cancelled error. With none, nothing is asked.
        if rustgis_data::progress::check().is_err() {
            return Err(("cancelled", false));
        }
        if read >= MARKER_READ_BYTES {
            return Err(("past the bytes of images an import reads", false));
        }
        let mut own = false;
        marker_image(source, colours, &mut read, &mut own).map_err(|why| (why, own))
    }
}

/// Reads a raster image or SVG marker's image for the importer: its `base64:` text, or its file's,
/// within what a picture marker keeps (`symbology::MAX_PICTURE_BYTES` of base64, 2 MiB), an SVG
/// marker's `param(…)` values set from `colours`, then checked as `layer.marker` checks an image.
/// With it, its height over its width and whether any value was set; `own_refusal` is set when a
/// refusal is those colours' alone. Its base64's length is added
/// to `read`, or for a file that doesn't read (past the limit, or failing part way) what was read
/// of it, so the import's bound overshoots by one file at most. Checking it decodes it, within
/// `render::MARKER_PIXELS` and what the run has left of `render::RUN_MARKER_PIXELS`, as
/// `layer.marker` does.
fn marker_image(
    source: &str,
    colours: Option<&qgis::SvgColours>,
    read: &mut usize,
    own_refusal: &mut bool,
) -> Result<(String, f32, bool), &'static str> {
    use base64::Engine;
    use rustgis_map::symbology::MAX_PICTURE_BYTES as MARKER_PICTURE_BYTES;
    const TOO_LARGE: &str = "whose image is past 2 MiB of base64";
    const NOT_AN_IMAGE: &str = rustgis_render::MarkerRefusal::NotAnImage.whose();
    let b64 = match source.strip_prefix("base64:") {
        // Past the limit, refused before it is copied, and charged as a file past it is.
        Some(b64) if b64.trim().len() > MARKER_PICTURE_BYTES => {
            *read += MARKER_PICTURE_BYTES;
            return Err(TOO_LARGE);
        }
        Some(b64) => b64.trim().to_string(),
        // Base64 is 4 characters for 3 bytes.
        None => match super::graphics::read_picture_file(source, MARKER_PICTURE_BYTES / 4 * 3) {
            Ok(bytes) if bytes.is_empty() => return Err(NOT_AN_IMAGE),
            Ok(bytes) => base64::engine::general_purpose::STANDARD.encode(bytes),
            Err(e) => {
                use super::graphics::PictureFileError;
                // What was read of it is charged, as its base64 would be (none for one that
                // doesn't open).
                *read += e.read().div_ceil(3) * 4;
                return Err(match e {
                    PictureFileError::Unopened(_) => qgis::IMAGE_UNOPENED,
                    PictureFileError::TooLarge(_) => TOO_LARGE,
                    PictureFileError::Unread(..) => "whose image file fails as it is read",
                });
            }
        },
    };
    *read += b64.len();
    if b64.is_empty() {
        return Err("with no image");
    }
    if b64.len() > MARKER_PICTURE_BYTES {
        return Err(TOO_LARGE);
    }
    // An SVG marker's colours go in before the check, so what is checked is what is kept.
    let set = match colours {
        Some(colours) => rustgis_render::picture_marker_with_params(&b64, colours).map_err(rustgis_render::MarkerRefusal::whose)?,
        None => None,
    };
    let painted = set.is_some();
    let b64 = set.unwrap_or(b64);
    // As `layer.marker` checks one, decoded once for the run, where drawing it finds it.
    let aspect = rustgis_render::picture_marker_check(&b64).map_err(|why| {
        // A wider outline is more to draw, past the cap or past what the run has left: that
        // refusal is these colours' alone.
        use rustgis_render::MarkerRefusal::{PastRunPixels, TooMuchToDraw};
        *own_refusal = painted && matches!(why, TooMuchToDraw | PastRunPixels);
        why.whose()
    })?;
    Ok((b64, aspect, painted))
}

/// The most bytes of a QGIS file read (a `.qgz` can carry data files beside its project).
const MAX_FILE: u64 = 256 << 20;
/// The most bytes of a project's or style's XML parsed: its tree is several times larger than
/// the text, and real ones are a few megabytes.
const MAX_XML: usize = 64 << 20;

/// Reads at most [`MAX_FILE`] bytes of `path` (natively: the web app passes `text` or `data`).
fn read_file(path: &str) -> Result<Vec<u8>, String> {
    crate::project::read_file(std::path::Path::new(path), MAX_FILE)
}

/// Imports a QGIS project as a new map. It adds layers one after another, each through the command
/// that adds its kind, and later layers, groups and relations read those added before. For every
/// caller but the user's own, only marker pictures embedded in its styles are read
/// ([`style_pictures_embedded_only`]). In the
/// desktop app its file is first read and parsed on a thread of its own, with Cancel ([`scan`]),
/// the logins its services need are opened, and it then runs on a copy of the session, on a
/// thread of its own, with progress (layers done of the project's) and Cancel ([`import_ahead`]),
/// taking the project as parsed; the map it made is taken here. Run
/// anywhere else (the command line, a script, the browser) it runs here, on the thread that runs
/// it, looking at Cancel between layers (a script's or a model's). (A tile
/// archive goes through that command's add itself, `tiles::add_with_metadata_wait`, with no
/// wait for its metadata, as Add Data adds one.) Its work is bounded by the project: at most
/// [`qgis::MAX_LAYERS`] layers, each read once by the command that adds it (a file's layers, and
/// a virtual layer on one, each read their file), archives added without waiting for their
/// metadata, annotation pictures within [`MAX_PICTURE_BYTES`], raster image and SVG markers' images within
/// [`MARKER_READ_BYTES`] (each file once, at most 1,024 of them, before any layer is added: see
/// [`marker_images`]). A local archive's file is looked
/// for on this thread (`is_file`), which a slow network share can hold up, and a web service's
/// layer (WMS, WMTS, WFS, OGC API, ArcGIS, WCS) asks its service on this thread, through
/// `service.add`: its capabilities, then a WFS, OGC API or ArcGIS layer's features (each page
/// within the read limits) or a WCS coverage over the project's saved view. Cancel is looked at
/// between layers and by the reads within one (between a service's documents, a file's rows): one
/// document's download, one file's open, isn't.
fn import_project(s: &mut Session, p: &Value) -> CmdResult {
    import_document(s, p, false)
}

/// Shared landing for project readers. Each reader supplies its own source and loss policy.
pub(super) fn import_document(s: &mut Session, p: &Value, arcgis: bool) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(ahead) = super::reads::take::<ImportAhead>(s, if arcgis { super::arcgis_pro::ID } else { IMPORT_AHEAD }) {
        return land_import(s, ahead);
    }
    let dir = project_dir(p);
    // Read and parsed already on the copy's way ([`scan`]), or here.
    #[cfg(not(target_arch = "wasm32"))]
    let parsed = super::reads::take::<Parsed>(s, PARSED);
    #[cfg(target_arch = "wasm32")]
    let parsed: Option<Parsed> = None;
    // On the copy, its layouts keep their names: they are numbered where they land.
    let on_copy = parsed.is_some();
    let embedded_only = style_pictures_embedded_only(s);
    let Parsed { mut project, mut report } = match parsed {
        Some(parsed) => parsed,
        None if arcgis => super::arcgis_pro::parse(p)?,
        None => parse(p, embedded_only)?,
    };
    // A script or model runs this under its Cancel: one that came during the images was noted as a
    // skipped image, and no layer is added for a cancelled run.
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    // A map of its own, named as the project.
    s.run_part("map.new", &json!({"name": map_name(&project)}))?;
    // Numbered when a map has the project's name already, as the answer says.
    let name = s.map().name.clone();
    // QGIS draws a project on its canvas alone: no basemap, no graticule.
    let m = s.map_mut();
    m.basemap = rustgis_map::Basemap::Blank;
    m.graticule = false;
    let degrees = project.crs.as_deref().and_then(Geographic::of);
    // The map draws in the project's coordinate system (its saved view reads in it). Without one,
    // the saved view's coordinates are in no known system, so it isn't read.
    let mut projected = project.crs.is_some();
    if let Some(crs) = &project.crs {
        let shown = crs_display(project.crs_authid.as_deref(), crs);
        // A system given by its definition (WKT or PROJ, embedded for a `USER:…` code) becomes
        // the map's projection only where a code names it (EPSG, ESRI, Web Mercator): a map's
        // projection is saved as a code, and no code names a custom definition. Otherwise the
        // map stays in Web Mercator, said as a loss, while its layers keep the system (#3527).
        let definition = crs.contains('[') || crs.trim_start().starts_with('+');
        let code = match crs.as_str() {
            "EPSG:3857" | "EPSG:900913" => Some("mercator".to_string()),
            // QGIS draws a project in degrees as plate carrée: longitude and latitude as x and y.
            _ if degrees.is_some() => Some("equirectangular".to_string()),
            other if definition => map_code_of_definition(other),
            other => Some(other.to_string()),
        };
        let set = match code {
            Some(code) => s.run_part("map.projection", &json!({"type": code})).map(|_| ()),
            None => Err("a custom definition no projection code names".to_string()),
        };
        let fallback = match project.crs_fallback {
            Some(qgis::CrsFallback::Legacy) => "the legacy ProjectCrs",
            Some(qgis::CrsFallback::Canvas) | None => "the map canvas's system",
        };
        match set {
            Err(e) => {
                projected = false;
                // Web Mercator, as said, whatever projection a new map starts in.
                let _ = s.run_part("map.projection", &json!({"type": "mercator"}));
                let detail = match project.crs_error.as_deref() {
                    Some(err) => {
                        format!("the project's coordinate system ({err}) didn't read, and {fallback} {shown} ({e}), drawn in Web Mercator")
                    }
                    None => format!("the project's coordinate system {shown} ({e}), drawn in Web Mercator"),
                };
                report.lost("", NoteKind::Approximated, LossCode::ApproximatedMapProjection, detail);
                // Still said: what has no system of its own (annotations, bookmarks) is placed
                // from the project's.
                report_crs_note(&mut report, "", "the project's coordinate system", &project.crs_notes);
            }
            Ok(()) if degrees.is_some_and(|g| !g.wgs84 || !g.greenwich) => {
                let meridian = if degrees.is_some_and(|g| !g.greenwich) { ", its longitudes taken as from Greenwich" } else { "" };
                let detail = match project.crs_error.as_deref() {
                    Some(err) => format!(
                        "the project's coordinate system ({err}) didn't read; {fallback} {shown} is drawn in Equirectangular on WGS 84{meridian}"
                    ),
                    None => format!("the project's coordinate system {shown}, drawn in Equirectangular on WGS 84{meridian}"),
                };
                report.lost("", NoteKind::Approximated, LossCode::ApproximatedMapProjection, detail);
                report_crs_note(&mut report, "", "the project's coordinate system", &project.crs_notes);
            }
            Ok(()) => {
                if let Some(err) = project.crs_error.as_deref() {
                    report.lost(
                        "",
                        NoteKind::Approximated,
                        LossCode::ApproximatedMapProjection,
                        format!("the project's coordinate system ({err}) didn't read; drawn in {fallback} {shown} instead"),
                    );
                }
                report_crs_note(&mut report, "", "the project's coordinate system", &project.crs_notes);
            }
        }
    } else if let Some(err) = &project.crs_error {
        let shown = project.crs_authid.as_deref().map_or_else(String::new, |a| format!(" {a}"));
        let _ = s.run_part("map.projection", &json!({"type": "mercator"}));
        report.lost(
            if arcgis { &project.title } else { "" },
            NoteKind::Approximated,
            LossCode::ApproximatedMapProjection,
            format!("the project's coordinate system{shown} ({err}), drawn in Web Mercator"),
        );
    }
    // Bottom first, so each is added on top of the ones below it; the main annotation layer
    // over them all, as QGIS draws it.
    let mut added = Vec::new();
    // Layers without geometry that came in as standalone tables (counted in the summary notice,
    // kept out of `layers`).
    let mut tables_imported = 0usize;
    // The project layer each of `added` came from (none for the main annotations).
    let mut added_from: Vec<Option<usize>> = Vec::new();
    let crs = project.crs.as_deref();
    let mut pictures = Pictures::default();
    // Saved connections made for the project's database layers.
    let mut connections = 0usize;
    // The coordinates the map draws in, where QGIS fits a picture whose aspect is locked (on its
    // canvas): the map's projection as set above (Web Mercator where none was taken).
    let canvas_def = match &s.map().projection {
        rustgis_map::Projection::Custom(code) => rustgis_map::projection::lookup(code).ok().map(|(def, _)| def),
        _ => Some("EPSG:3857".to_string()),
    };
    let canvas = canvas_def.and_then(|d| rustgis_data::raster::crs::Crs::parse(&d).and_then(|c| c.transformer()).ok());
    // Each layer added, bottom first: whether it is drawn, and, for an annotation layer, its
    // texts over all its other graphics and whether it has any such.
    let mut drawn: Vec<(String, bool, Option<Drawn>)> = Vec::new();
    // What each of the project's layers came in as, by its index in `project.layers`.
    let mut came_in: Vec<CameIn> = Vec::new();
    // The view the project was saved with, in degrees: the area a WCS coverage is asked for (none
    // when the map couldn't take the project's coordinate system, which the view is in).
    let view = if projected { coverage_view(s, &project, degrees) } else { None };
    let tree_layers = project.layers.iter().enumerate().rev().map(|(i, l)| (Some(i), l));
    // Layers done of the project's: what each layer's add reads counts nothing of its own.
    rustgis_data::progress::begin(project.layers.len() + usize::from(project.main_annotations.is_some()));
    for (index, layer) in tree_layers.chain(project.main_annotations.iter().map(|l| (None, l))) {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let before: std::collections::HashSet<u32> = s.map().layers.iter().map(|l| l.id).collect();
        let tables_before = tables_imported;
        let project_tables_before = s.project.tables.len();
        let tiles = s.map().tiles.len();
        // The tiles a web tile layer landed on the map as, when it is one.
        let mut landed_on = None;
        let mut result = rustgis_data::progress::without_counting(|| {
            if layer.kind == "annotation" {
                add_annotations(s, layer, crs, canvas.as_ref(), dir.as_deref(), &mut pictures, &mut report)
                    .map(|(name, d)| Some((name, Some(d))))
            } else {
                add_layer(s, layer, dir.is_some(), view, &mut landed_on, &mut connections, &mut tables_imported, &mut report)
                    .map(|name| name.map(|name| (name, None)))
            }
        });
        // A layer whose read was cancelled ends the import: what it added goes with it.
        if let Err(e) = &result
            && e.contains(&rustgis_data::DataError::Cancelled.to_string())
        {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        let needs_placeholder =
            arcgis && !matches!(result, Ok(Some(_))) && s.map().layers.len() == before.len() && tables_imported == tables_before;
        if needs_placeholder {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            if result.is_err() {
                report.lost(&layer.name, NoteKind::Skipped, LossCode::DroppedArcgisLayer, super::arcgis_pro::source_failure(layer));
            }
            result = super::arcgis_pro::placeholder(s, layer).map(|name| Some((name, None)));
        }
        match result {
            Ok(Some((name, d))) => {
                if arcgis && !layer.style.field_display.is_empty() {
                    for added in s.map_mut().layers.iter_mut().filter(|l| !before.contains(&l.id)) {
                        super::arcgis_pro::apply_field_display(layer, &mut added.dataset.fields, needs_placeholder, &mut report)?;
                    }
                }
                drawn.push((layer.name.clone(), layer.visible, d));
                added.push(name);
                added_from.push(index);
                if let Some(index) = index {
                    let ids = s.map().layers.iter().map(|l| l.id).filter(|id| !before.contains(id)).collect();
                    // A web tile layer on the same tiles as one added before takes its place (the
                    // map keeps one tile layer of the same tiles): that one isn't on the map, nor
                    // among those added, said under its name.
                    let key = landed_on;
                    if let Some(k) = &key {
                        for c in came_in.iter_mut().filter(|c| c.key.as_ref() == Some(k)) {
                            c.tile = false;
                            c.key = None;
                            let Some(gone) = project.layers.get(c.index) else { continue };
                            // By the project layer it came from: names can repeat.
                            if let Some(at) = added_from.iter().position(|i| *i == Some(c.index)) {
                                added.remove(at);
                                added_from.remove(at);
                            }
                            report.skipped(
                                &gone.name,
                                format!("the layer: the same tiles as {}, which takes its place (RustGIS keeps one tile layer of the same tiles)", layer.name),
                            );
                        }
                    }
                    let tile = key.is_some() || s.map().tiles.len() > tiles;
                    came_in.push(CameIn { index, ids, tile, key });
                }
            }
            Ok(None) if arcgis && tables_imported > tables_before && !layer.style.field_display.is_empty() => {
                for table in s.project.tables.iter_mut().skip(project_tables_before) {
                    super::arcgis_pro::apply_field_display(layer, &mut table.dataset.fields, false, &mut report)?;
                }
            }
            Ok(None) => {}
            // A layer whose data wasn't read is data the import left out; an annotation layer is
            // drawing only.
            Err(e) if layer.kind == "annotation" => report.skipped(&layer.name, format!("the layer: {e}")),
            Err(e) => report.lost(&layer.name, NoteKind::Skipped, LossCode::DroppedFeature, format!("the layer: {e}")),
        }
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
    }
    note_texts_under_layers_above(&drawn, &mut report);
    add_groups(s, &project, &came_in, &mut report)?;
    add_relations(s, &project, &came_in, &mut report);
    go_to_view(s, &project, degrees, projected);
    add_bookmarks(s, &project, &mut report);
    let layouts = add_layouts(s, &mut project, dir.as_deref(), &came_in, &mut pictures, &mut report, !on_copy)?;
    let notes: Vec<Value> = report.notes.iter().map(note_json).collect();
    if arcgis {
        super::arcgis_pro::notify(s, &report);
        if added.is_empty() && tables_imported == 0 {
            return Err("No ArcGIS Pro layer could be opened".into());
        }
    } else if !report.notes.is_empty() {
        let left = report.notes.iter().filter(|n| n.kind == NoteKind::Skipped).count();
        s.notify(
            format!(
                "Imported {} of {} QGIS layers; {} things drawn differently, {left} left out (see Messages)",
                added.len() + tables_imported,
                project.layers.len() + usize::from(project.main_annotations.is_some()),
                report.notes.len() - left
            ),
            false,
        );
    }
    if !arcgis {
        notify_report(s, &report);
    }
    let mut answer = json!({"map": name, "layers": added, "notes": notes});
    if !layouts.is_empty() {
        answer["layouts"] = json!(layouts);
    }
    Ok(answer)
}

/// What one of a project's layers came in as.
struct CameIn {
    /// Its index in [`qgis::Project::layers`].
    index: usize,
    /// The map layers added for it (a file of several layers adds them all).
    ids: Vec<u32>,
    /// A web tile layer was added for it.
    tile: bool,
    /// The tiles it was added as (see [`landed`]), while its tile layer is on the map.
    key: Option<(String, rustgis_map::tiles::TileKind)>,
}

/// The tiles a web tile layer landed on the map as (the tile layer at the `index` an add
/// answers): its address and kind, as the map tells tile layers of the same tiles apart. (Adding
/// tiles replaces an overlay of the same address and kind with the same look or name,
/// `tiles.rs`'s `add`; imported ones are overlays with no look of their own, so two on the same
/// tiles always merge, whichever QGIS sources they came from: two map service layers drawn as the
/// same whole map, say. A change there changes this.)
fn landed(s: &Session, added: &Value) -> Option<(String, rustgis_map::tiles::TileKind)> {
    let index = usize::try_from(added.get("index")?.as_u64()?).ok()?;
    s.map().tiles.get(index).map(|t| (t.url.clone(), t.kind))
}

/// Makes the project's layer tree groups as layer groups, nested as in QGIS, and puts each layer
/// added in its own (`came_in`), its box checked as its own is in QGIS (the groups' apply on
/// top). A group is made even when none of its layers came in, as QGIS keeps empty groups. A
/// web tile layer can't be in a group: one that was in a group is noted, added outside it (shown
/// as the groups holding it showed it).
fn add_groups(s: &mut Session, project: &qgis::Project, came_in: &[CameIn], report: &mut Report) -> Result<(), String> {
    if project.groups.is_empty() {
        return Ok(());
    }
    let m = s.map_mut();
    // Every group made first, empty (parents before the groups in them, so each finds its
    // parent), then given its layers and gathered once: the layers came in in the tree's order,
    // so gathering moves none of them. Giving a group its layers as it is made would gather them
    // before its subgroups exist, moving a layer under a subgroup above that subgroup's layers.
    let mut made: Vec<u32> = Vec::with_capacity(project.groups.len());
    for g in &project.groups {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let mut group = rustgis_map::LayerGroup::new(g.name.as_str());
        group.visible = g.checked;
        group.expanded = g.expanded;
        group.transparency = g.transparency.unwrap_or(0.0).clamp(0.0, 100.0);
        group.min_scale = g.min_scale;
        group.max_scale = g.max_scale;
        group.parent = g.parent.and_then(|p| made.get(p).copied());
        made.push(m.add_group(group));
    }
    for c in came_in {
        let Some(id) = project.layers.get(c.index).and_then(|l| l.group).and_then(|g| made.get(g).copied()) else { continue };
        if let Some(group) = m.groups.iter_mut().find(|g| g.id == id) {
            group.children.extend(c.ids.iter().copied());
        }
    }
    let mut outside = Vec::new();
    for c in came_in {
        let Some(layer) = project.layers.get(c.index) else { continue };
        let Some(group) = layer.group.and_then(|g| project.groups.get(g)) else { continue };
        if c.tile && c.ids.is_empty() {
            // The opacity of a group drawn as one holding it, which the tile goes without.
            let mut chain = layer.group;
            let mut faded = false;
            for _ in 0..project.groups.len() {
                let Some(g) = chain.and_then(|g| project.groups.get(g)) else { break };
                faded |= g.transparency.is_some();
                chain = g.parent;
            }
            outside.push((layer.name.as_str(), group.name.as_str(), faded));
        }
        for id in &c.ids {
            if let Some(l) = m.layer_mut(*id) {
                l.visible = layer.checked;
            }
        }
    }
    // Parents come before the groups in them, so no link should be dropped; said if one is.
    let tidy = m.tidy_groups();
    if tidy.parents > 0 {
        report.approximated("", format!("groups whose place in another couldn't be kept ({}), put at the top level", tidy.parents));
    }
    if tidy.anchors > 0 {
        report
            .approximated("", format!("empty groups with an invalid position anchor ({}), moved to the end of their level", tidy.anchors));
    }
    for (name, group, faded) in outside {
        let opacity = if faded { " and the opacity of a group drawn as one holding it" } else { "" };
        report.approximated(name, format!("its place in the group {group}{opacity}: a web tile layer, added outside the group"));
    }
    Ok(())
}

/// What an annotation layer draws, as placed (bottom first): the texts over all its other
/// graphics, and whether it has any other graphics.
struct Drawn {
    texts_on_top: usize,
    others: bool,
}

/// Notes the texts of each annotation layer (`drawn`: the layers added, bottom first, each with
/// whether it is visible) that a visible layer above draws over in QGIS: RustGIS draws
/// graphics layers' texts after all layers, so over it. Those already under a shape or picture
/// of their own layer are noted with it, not again.
fn note_texts_under_layers_above(drawn: &[(String, bool, Option<Drawn>)], report: &mut Report) {
    let mut above = false;
    for (name, visible, d) in drawn.iter().rev() {
        // The layer noted hidden or not (shown later, it draws so); only one drawn covers it.
        if let Some(d) = d
            && above
            && d.texts_on_top > 0
        {
            let what = if d.texts_on_top == 1 {
                "an annotation text a layer above draws over in QGIS is drawn over that layer".to_string()
            } else {
                format!("{} annotation texts layers above draw over in QGIS are drawn over those layers", d.texts_on_top)
            };
            report.approximated(name, format!("{what}: RustGIS draws graphics layers' texts after all layers"));
        }
        above |= *visible && d.as_ref().is_none_or(|d| d.others);
    }
}

/// Adds one QGIS layer to the active map with its style: `Ok(Some(name))` when added, `Ok(None)`
/// when its source is one RustGIS doesn't read (noted). Without the project's folder (`has_dir`:
/// a project given as text or data with no `dir`), a relative path has nothing to start from and
/// is noted rather than looked for in the working directory. A web service's layer is added
/// through `service.add`, as Add Web Data adds one (a WCS coverage over `view`, the project's
/// saved view in degrees, or whole without one). A web tile layer's tiles go in `tile`.
fn add_layer(
    s: &mut Session,
    layer: &qgis::ProjectLayer,
    has_dir: bool,
    view: Option<Extent>,
    tile: &mut Option<(String, rustgis_map::tiles::TileKind)>,
    connections: &mut usize,
    tables_imported: &mut usize,
    report: &mut Report,
) -> Result<Option<String>, String> {
    let before = s.active_layer;
    let added = add_styled_layer(s, layer, has_dir, view, tile, connections, tables_imported, report);
    // A 2.5D renderer's notes on how the layer is raised stand only for a layer that was raised
    // (not a raster, tiles, a layer left out or one lying flat). Tiles leave the active layer as
    // it was, perhaps a layer raised before: only one this added counts.
    let this = matches!(added, Ok(Some(_))) && s.active_layer != before;
    if !(this && feature_layer(s, s.active_layer)) {
        layer.style.not_pictured(&layer.name, report);
    }
    if !(this && raised(s, s.active_layer)) {
        let features = this && feature_layer(s, s.active_layer);
        layer.style.left_flat(&layer.name, features, report);
    }
    // A heat map's notes likewise stand only for a layer drawn as one.
    if !(this && heated(s, s.active_layer)) {
        layer.style.not_heated(&layer.name, report);
        // A layer drawn as tiles takes no heat map: said, as its notes on one are taken back.
        if tile.is_some() && layer.style.heat.is_some() {
            report.lost(
                &layer.name,
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                "its heat map renderer: the layer is drawn as tiles, which take none",
            );
        }
    } else {
        heat_hides_diagram(s, s.active_layer, &layer.name, report);
    }
    // Clusters' and displacement's likewise, for a layer drawn so.
    if !(this && grouped(s, s.active_layer)) {
        layer.style.not_grouped(&layer.name, report);
        if let Some(what) = layer.style.grouping_renderer().filter(|_| tile.is_some()) {
            report.lost(
                &layer.name,
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                format!("its {what} renderer: the layer is drawn as tiles, which take none"),
            );
        }
    }
    added
}

/// Whether `id` is drawn as clusters or displaced (no heat map over them).
fn grouped(s: &Session, id: Option<u32>) -> bool {
    id.and_then(|id| s.map().layer(id))
        .is_some_and(|l| l.aggregation.as_ref().is_some_and(|a| a.heat.is_none() && (a.cluster.is_some() || a.displacement.is_some())))
}

/// Whether `id` is drawn as a heat map.
fn heated(s: &Session, id: Option<u32>) -> bool {
    id.and_then(|id| s.map().layer(id)).is_some_and(|l| l.aggregation.as_ref().is_some_and(|a| a.heat.is_some()))
}

/// Whether `id` is a feature layer (not a raster).
fn feature_layer(s: &Session, id: Option<u32>) -> bool {
    id.and_then(|id| s.map().layer(id)).is_some_and(|l| l.raster.is_none())
}

/// Whether the layer `id` is drawn raised (an extrusion).
fn raised(s: &Session, id: Option<u32>) -> bool {
    id.and_then(|id| s.map().layer(id)).is_some_and(|l| l.raster.is_none() && l.extrusion.is_some())
}

/// [`add_layer`], before the 2.5D notes are settled.
fn add_styled_layer(
    s: &mut Session,
    layer: &qgis::ProjectLayer,
    has_dir: bool,
    view: Option<Extent>,
    tile: &mut Option<(String, rustgis_map::tiles::TileKind)>,
    connections: &mut usize,
    tables_imported: &mut usize,
    report: &mut Report,
) -> Result<Option<String>, String> {
    let name = layer.name.as_str();
    if let Source::File { path, .. } | Source::Csv { path, .. } | Source::Archive { path, .. } = &layer.source {
        if !has_dir && qgis::is_relative(path) {
            report.lost(
                name,
                NoteKind::Skipped,
                LossCode::DroppedFeature,
                format!("the file {path}, relative to the project's folder, which the import wasn't given (pass dir)"),
            );
            return Ok(None);
        }
        // `C:roads.gpkg`: relative to the working directory on drive C, which no folder fixes.
        if qgis::is_drive_relative(path) {
            report.lost(
                name,
                NoteKind::Skipped,
                LossCode::DroppedFeature,
                format!("the file {path}, relative to a drive's working directory (give a full path in QGIS)"),
            );
            return Ok(None);
        }
    }
    // The filter a web feature layer's source sets, read as its definition query.
    let mut service_filter = None;
    match &layer.source {
        Source::File { path, layer: table, ignored, .. } => {
            if !ignored.is_empty() {
                // `layerid=2`: RustGIS opens a layer by name, so without one every layer of a file
                // that has several comes in; with one, the options are only not read.
                let why = if table.is_some() { "not read" } else { "not read: a file with several layers adds them all" };
                report.approximated(name, format!("its source options {} ({why})", ignored.join(", ")));
            }
            // The project's own style is applied to it, not a style beside its file.
            let mut q = json!({"path": path, "name": name, "qgisStyle": false});
            if let Some(t) = table {
                q["layer"] = json!(t);
            }
            // For sources that have no CRS of their own (an ASCII grid or Shapefile with no `.prj`
            // beside it, or a DXF), use the layer's embedded CRS from `maplayer/srs/spatialrefsys`.
            // Never override a real `.prj` sidecar on an ASCII grid or Shapefile; DXF is exempt
            // because the DXF reader never reads a `.prj` sidecar.
            let file_path = std::path::Path::new(path);
            let is_ascii = rustgis_data::raster::is_ascii_name(path);
            let is_shp = path.to_ascii_lowercase().ends_with(".shp");
            let is_dxf = rustgis_data::dxf::is_dxf_name(path);
            // Desktop only: in the browser the files aren't read by path here, so a `.prj` beside
            // one can't be seen, and the layer is added as before.
            let needs_crs =
                !cfg!(target_arch = "wasm32") && (is_dxf || ((is_ascii || is_shp) && !rustgis_data::raster::has_prj(file_path)));
            let mut crs_notes_to_report: Option<(Vec<rustgis_data::loss::Note>, bool)> = None;
            if needs_crs {
                if let Some(layer_crs) = layer.crs.as_deref() {
                    q["crs"] = json!(layer_crs);
                    // `read_ascii` already reports datum losses from `crs` via `r.lost`; for a
                    // Shapefile or DXF the definition's own note says them, WKT or PROJ. A vertical
                    // system dropped is kept in the returned import report for a grid too (#4859);
                    // when `crs` still names the heights (a custom compound WKT keeps its whole
                    // text), `read_ascii` notifies the session, so record it as already notified in
                    // `report` to avoid emitting a second session notice.
                    crs_notes_to_report = Some(if is_ascii {
                        let vertical = layer.crs_notes.iter().filter(|n| n.loss == Some(LossCode::DroppedVerticalCrs)).cloned().collect();
                        let reader_notifies = rustgis_data::raster::wkt::vertical_note(layer_crs).is_some();
                        (vertical, reader_notifies)
                    } else {
                        (layer.crs_notes.clone(), false)
                    });
                } else if let Some(err) = layer.crs_error.as_deref()
                    && file_path.is_file()
                {
                    let shown = layer.crs_authid.as_deref().map_or_else(String::new, |a| format!(" {a}"));
                    report.lost(
                        name,
                        NoteKind::Skipped,
                        LossCode::DroppedFeature,
                        format!("the layer: its coordinate system{shown} could not be used ({err})"),
                    );
                    return Ok(None);
                }
            }
            if only_tables(&s.run_part("layer.addData", &q)?, layer, report) {
                *tables_imported += 1;
                return Ok(None);
            }
            if let Some((notes, reader_notifies)) = crs_notes_to_report {
                report_crs_note_with(report, name, "its coordinate system", &notes, reader_notifies);
            }
        }
        Source::Csv { path, x, y, wkt, crs } => {
            let mut q = json!({"path": path, "name": name, "qgisStyle": false});
            for (k, v) in [("x", x), ("y", y), ("wkt", wkt)] {
                if let Some(v) = v {
                    q[k] = json!(v);
                }
            }
            // Prefer a resolvable CRS from the datasource URI; otherwise fall back to the layer's
            // embedded `<srs>` definition (e.g. when QGIS wrote `crs=USER:100001`).
            // Desktop only, as for a Shapefile: in the browser the layer is added as before.
            let embedded = !cfg!(target_arch = "wasm32");
            let uri_crs = crs.as_deref().filter(|c| rustgis_data::raster::Crs::parse(c).is_ok());
            if let Some(c) = uri_crs {
                q["crs"] = json!(c);
            } else if embedded && let Some(layer_crs) = layer.crs.as_deref() {
                q["crs"] = json!(layer_crs);
                // `read_delimited_bytes` does not report a WKT's missing datum shift; forward
                // the definition's own note here, WKT or PROJ, as for Shapefile and DXF.
                report_crs_note(report, name, "its coordinate system", &layer.crs_notes);
            } else if embedded
                && let Some(err) = layer.crs_error.as_deref()
                && std::path::Path::new(path).is_file()
            {
                let shown = layer.crs_authid.as_deref().or(crs.as_deref()).map_or_else(String::new, |a| format!(" {a}"));
                report.lost(
                    name,
                    NoteKind::Skipped,
                    LossCode::DroppedFeature,
                    format!("the layer: its coordinate system{shown} could not be used ({err})"),
                );
                return Ok(None);
            } else if let Some(c) = crs.as_deref() {
                q["crs"] = json!(c);
            }
            if only_tables(&s.run_part("layer.addData", &q)?, layer, report) {
                *tables_imported += 1;
                return Ok(None);
            }
        }
        Source::Xyz { url, zmin, zmax, vector, style } => {
            // An overlay, as a WMS layer is, so web layers keep the tree's order between them.
            let mut q = json!({"url": url, "name": name, "kind": if *vector { "vector" } else { "raster" }, "overlay": true});
            if let Some(z) = zmin {
                q["minZoom"] = json!(z);
            }
            // Said once the layer is added, and only when it took the level (at most MAX_ZOOM, so
            // map.addTiles fits nothing more): a source with a zoom range of its own, such as a
            // TileJSON, ignores the given one, and map.addTiles says so itself.
            let mut fitted = None;
            match (zmin, zmax) {
                // A zmin above its zmax: map.addTiles refuses a range that draws nothing, so the layer
                // would be lost. Kept at its zmax, as before #4336, and said.
                (Some(min), Some(z)) if *min > *z => {
                    let level = (*z).min(rustgis_map::tiles::MAX_ZOOM);
                    q["minZoom"] = json!(level);
                    q["maxZoom"] = json!(level);
                    fitted = Some((level, format!("its zmin {min} above its zmax {z}: drawn at level {level} only")));
                }
                (_, Some(z)) => q["maxZoom"] = json!(z),
                // A zmin above the default top level (14 for vector tiles, 19 for pictures), with no
                // zmax: map.addTiles would refuse the range, so the layer would be lost. Taken as
                // its only level, and said.
                (Some(min), None) => {
                    let top: u8 = if *vector { 14 } else { 19 };
                    if *min > top {
                        let level = (*min).min(rustgis_map::tiles::MAX_ZOOM);
                        q["minZoom"] = json!(level);
                        q["maxZoom"] = json!(level);
                        let text = format!("its zmin {min} with no zmax, above the default top level {top}: drawn at level {level} only");
                        fitted = Some((level, text));
                    }
                }
                (None, None) => {}
            }
            let before = s.active_layer;
            let added = s.run_part("map.addTiles", &q)?;
            if let Some((level, text)) = fitted {
                let index = added.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
                let took = index.and_then(|i| s.map().tiles.get(i)).is_some_and(|t| (t.min_zoom, t.max_zoom) == (level, level));
                if took {
                    report.lost(name, NoteKind::Approximated, LossCode::ChangedRepaired, text);
                }
            }
            *tile = landed(s, &added);
            web_settings(s, &added, before, layer, report);
            if *vector {
                note_vector_tile_style(name, style.is_some(), report);
            }
            return Ok(Some(name.to_string()));
        }
        Source::Archive { path, kind, vector, zoom: (zmin, zmax) } => {
            // RustGIS opens an MBTiles file on this computer, and an archive on a network share
            // by no address.
            // (A share's path, any that starts with two separators of either kind as Windows reads
            // it: `\\server\share\…`, `//server/share/…`, `/\server\share\…`, is refused before
            // the file is looked for: looking reaches the server, as `rustgis_map::tiles::check_path`
            // refuses it.)
            let sep = |b: Option<&u8>| matches!(b, Some(b'/' | b'\\'));
            let share = path.starts_with("file://") || (sep(path.as_bytes().first()) && sep(path.as_bytes().get(1)));
            if share || (*kind == "mbtiles" && path.contains("://")) {
                let at = if share { "on a network share" } else { "at a web address" };
                report.lost(
                    name,
                    NoteKind::Skipped,
                    LossCode::DroppedFeature,
                    format!(
                        "the tile archive {at}: RustGIS reads MBTiles files on this computer, and PMTiles archives there or on the web"
                    ),
                );
                return Ok(None);
            }
            // A file that isn't there is noted, not added to fail as it draws; the browser reads
            // no file by its path.
            #[cfg(not(target_arch = "wasm32"))]
            if !path.contains("://") && !std::path::Path::new(path).is_file() {
                report.lost(name, NoteKind::Skipped, LossCode::DroppedFeature, format!("the tile archive {path}: no file there"));
                return Ok(None);
            }
            #[cfg(target_arch = "wasm32")]
            if !path.contains("://") {
                report.lost(
                    name,
                    NoteKind::Skipped,
                    LossCode::DroppedFeature,
                    format!("the tile archive {path}, a file the browser doesn't read by its path (add it with Add Data)"),
                );
                return Ok(None);
            }
            let before = s.active_layer;
            // Without waiting for its metadata (it lands as the map draws), as Add Data adds a
            // local archive: an import of many archives doesn't hold the window a second for each.
            // (The import runs only in the user's own dispatch, which may read files and the web.)
            let q = json!({"url": path, "name": name, "kind": kind, "overlay": true});
            // The zoom levels QGIS limits it to: an archive shows its own levels in RustGIS.
            if zmin.is_some() || zmax.is_some() {
                let level = |z: &Option<u8>| z.map_or("…".to_string(), |z| z.to_string());
                report.approximated(
                    name,
                    format!("its zoom levels {}–{}: RustGIS shows a tile archive at the levels it has", level(zmin), level(zmax)),
                );
            }
            // (As run_part would, a refused add leaves the map's tile layers as they were: it may
            // drop the same archive's layer before it finds the map full.)
            let tiles = s.map().tiles.clone();
            let added = match super::tiles::add_with_metadata_wait(s, &q, web_time::Duration::ZERO) {
                Ok(added) => added,
                Err(e) => {
                    s.map_mut().tiles = tiles;
                    return Err(e);
                }
            };
            *tile = landed(s, &added);
            web_settings(s, &added, before, layer, report);
            if *vector {
                note_vector_tile_style(name, false, report);
            }
            return Ok(Some(name.to_string()));
        }
        Source::Memory { geometry, crs, fields, as_text: (as_text, texts), cut, unnamed, taken, zm, curved, unknown_geometry } => {
            // QGIS keeps none of a memory layer's features: it opens empty, with its fields, so
            // what these notes leave out held no data, and they stay plain.
            let mut ds = rustgis_data::Dataset::new(name, *geometry, fields.clone());
            if let Some(c) = layer.crs.as_deref().or(crs.as_deref()) {
                match rustgis_data::raster::crs::Crs::parse(c) {
                    // Empty, so held in its system at no cost: features drawn into it are kept
                    // there, as in a layer read from a file in it.
                    Ok(parsed) => {
                        // Refused, it stays in longitude/latitude with no system of its own.
                        if let Err(e) = ds.hold_as(parsed, Some(parsed)) {
                            report.approximated(name, format!("held in longitude/latitude, not in {} ({e})", parsed.label()));
                        } else if layer.crs.is_some() {
                            report_crs_note(report, name, "its coordinate system", &layer.crs_notes);
                        }
                    }
                    Err(e) => report.skipped(name, format!("its coordinate system {c}, which RustGIS can't read ({e})")),
                }
            } else if let Some(err) = layer.crs_error.as_deref() {
                let shown = layer.crs_authid.as_deref().map_or_else(String::new, |a| format!(" {a}"));
                report.skipped(name, format!("its coordinate system{shown}, which RustGIS can't read ({err})"));
            }
            super::layer::add_dataset(s, ds);
            if *texts > 0 {
                let more = if *texts > as_text.len() { ", …" } else { "" };
                report.approximated(name, format!("its fields of kinds RustGIS hasn't, as text ({texts}: {}{more})", as_text.join(", ")));
            }
            if let Some(g) = unknown_geometry {
                report.skipped(name, format!("its geometry ({g}), of a kind RustGIS hasn't: a table without geometry"));
            }
            if *unnamed > 0 {
                report.skipped(name, format!("its fields with no name ({unnamed})"));
            }
            if *taken > 0 {
                report.skipped(name, format!("its fields of a name an earlier field has ({taken})"));
            }
            if let Some(kind) = curved {
                report.approximated(name, format!("its geometry kind ({kind}): curves read as lines and polygons of their points"));
            }
            if *zm {
                report.approximated(name, "its geometry's Z and M values: RustGIS keeps x and y");
            }
            if *cut > 0 {
                report.skipped(name, format!("its fields past the first {} ({cut})", qgis::MAX_MEMORY_FIELDS));
            }
        }
        Source::Virtual { query, from, .. } => {
            let shown: String = query.chars().take(200).collect();
            let more = if query.chars().count() > 200 { "…" } else { "" };
            let why = match from {
                Some(qgis::VirtualFrom::Missing(why)) => why.clone(),
                Some(_) => {
                    "on a layer RustGIS doesn't read as a file's layer (a CSV, memory, database or web layer, or another virtual layer)"
                        .into()
                }
                None => "RustGIS reads one that selects every column of one layer, with or without a WHERE clause, as that layer".into(),
            };
            report.lost(name, NoteKind::Skipped, LossCode::DroppedFeature, format!("the virtual layer `{shown}{more}`: {why}"));
            return Ok(None);
        }
        Source::Wms { url, layer: wms, wmts, options, .. } => {
            note_web_options(name, options, report);
            if *wmts {
                report.approximated(
                    name,
                    "its tile matrix set: RustGIS takes the service's Web Mercator one where the layer has one, else one in its own system, which may not be the one QGIS chose",
                );
            }
            let before = s.active_layer;
            let kind = if *wmts { "wmts" } else { "wms" };
            let added = s.run_part("service.add", &json!({"url": url, "type": kind, "layer": wms, "name": name}))?;
            *tile = landed(s, &added);
            web_settings(s, &added, before, layer, report);
            return Ok(Some(name.to_string()));
        }
        Source::Wfs { url, layer: typename, ogc_api, filter, options } => {
            note_web_options(name, options, report);
            match filter {
                Some(Ok(clause)) => service_filter = Some(clause.as_str()),
                Some(Err(query)) => {
                    let shown: String = query.chars().take(200).collect();
                    let more = if query.chars().count() > 200 { "…" } else { "" };
                    report.skipped(
                        name,
                        format!("its filter `{shown}{more}`: RustGIS reads one that selects every column of the layer with a WHERE clause"),
                    );
                }
                None => {}
            }
            let kind = if *ogc_api { "ogcapi" } else { "wfs" };
            let before = s.active_layer;
            let added = s.run_part("service.add", &json!({"url": url, "type": kind, "layer": typename, "name": name}))?;
            // A QGIS OGC API layer is a collection's features, which its bare name names (a
            // collection without them isn't listed by it, and is noted). Should a service still
            // answer it with tiles: a web layer's settings, its filter and style noted.
            if added.get("index").is_some() {
                tiles_not_features(name, layer, service_filter, report);
                *tile = landed(s, &added);
                web_settings(s, &added, before, layer, report);
                return Ok(Some(name.to_string()));
            }
            added_one(s, before)?;
        }
        Source::ArcGis { url, layer: wanted, features, style, options } => {
            // Layers of a map service it doesn't draw alone (several, or by name): its whole map,
            // said as a change to what is drawn, not as a setting left unread.
            let mut options = options.clone();
            if wanted == "map"
                && let Some(i) = options.ignored.iter().position(|o| o == "layer=…")
            {
                options.ignored.remove(i);
                report
                    .approximated(name, "the layers QGIS draws of its map service (several, or by name): the whole map, every layer drawn");
            }
            note_web_options(name, &options, report);
            let before = s.active_layer;
            let add = |s: &mut Session, wanted: &str| {
                s.run_part("service.add", &json!({"url": url, "type": "arcgis", "layer": wanted, "name": name}))
            };
            let added = match (add(s, wanted), wanted.strip_prefix("map:")) {
                (Ok(added), _) => added,
                // A cached map draws no layer alone (it lists none): the whole map, said.
                (Err(e), Some(id)) if e.contains(&format!("no layer '{wanted}'")) => match add(s, "map") {
                    Ok(added) => {
                        report.approximated(name, format!("its map layer {id} alone, which the service doesn't list: the whole map"));
                        added
                    }
                    // Both causes said: the layer isn't listed, and the whole map failed too.
                    Err(whole) => return Err(format!("{e}; its whole map, tried instead: {whole}")),
                },
                (Err(e), _) => return Err(e),
            };
            if *style {
                report.approximated(name, "the vector tile style QGIS was given: drawn in the service's own style");
            }
            // A tile layer answers its index: its settings, and for features asked, what tiles
            // can't take. Anything else is a new map layer (features, or an image or a map drawn
            // as one), which takes the layer's style below, as a file's does.
            if added.get("index").is_some() {
                if *features {
                    tiles_not_features(name, layer, None, report);
                }
                *tile = landed(s, &added);
                web_settings(s, &added, before, layer, report);
                return Ok(Some(name.to_string()));
            }
            added_one(s, before)?;
        }
        Source::Wcs { url, coverage, options } => {
            note_web_options(name, options, report);
            let bbox = view.map_or_else(|| json!("full"), |v| json!([v.min_x, v.min_y, v.max_x, v.max_y]));
            let before = s.active_layer;
            s.run_part("service.add", &json!({"url": url, "type": "wcs", "layer": coverage, "name": name, "bbox": bbox}))?;
            added_one(s, before)?;
            if view.is_some() {
                report.approximated(
                    name,
                    "its coverage, read once over the view the project was saved with (wider where the view crosses the antimeridian or holds a pole): the layer has data only inside the box read",
                );
            } else {
                report.approximated(
                    name,
                    "its coverage, read once and whole (the project has no saved view RustGIS can use), at the resolution that fits it",
                );
            }
        }
        Source::Postgres { connection, table, dropped } => {
            database_note(s, name, "PostGIS", table, connection, dropped, connections, report);
            return Ok(None);
        }
        Source::SqlServer { connection, table, dropped } => {
            database_note(s, name, "SQL Server", table, connection, dropped, connections, report);
            return Ok(None);
        }
        Source::Other { provider } => {
            // A layer of no provider (an annotation layer, a group layer) is told by its kind.
            let what = if provider.is_empty() { format!("{} layers", layer.kind) } else { format!("{provider} sources") };
            // An annotation or group layer holds no data; any other layer's data is left out,
            // with or without a provider named.
            if matches!(layer.kind.as_str(), "annotation" | "group") {
                report.skipped(name, format!("the layer: RustGIS doesn't read QGIS's {what}"));
            } else {
                report.lost(name, NoteKind::Skipped, LossCode::DroppedFeature, format!("the layer: RustGIS doesn't read QGIS's {what}"));
            }
            return Ok(None);
        }
    }
    let id = s.active_layer.ok_or("the layer wasn't added")?;
    let Some(l) = s.map_mut().layer_mut(id) else { return Err("the layer wasn't added".into()) };
    let added_name = l.name.clone();
    l.visible = layer.visible;
    if l.raster.is_some() {
        // A raster takes its opacity, blending, scale range and colouring (when its bands are
        // there).
        if let Some(why) = l.raster.as_ref().and_then(|r| layer.style.raster_misfit(r)) {
            report.skipped(name, why);
        }
        if layer.style.heat.is_some() {
            report.lost(name, NoteKind::Approximated, LossCode::ApproximatedQgisImport, "its heat map renderer, which draws only points");
        }
        if let Some(what) = layer.style.grouping_renderer() {
            report.lost(
                name,
                NoteKind::Approximated,
                LossCode::ApproximatedQgisImport,
                format!("its {what} renderer, which groups only points"),
            );
        }
        // A raster draws as it did: a wrapper (or the two nested) is said as its twins above,
        // as `apply_style_to` says a feature style on a raster.
        raster_wrappers(&layer.style, name, report);
        layer.style.apply(l);
        return Ok(Some(added_name));
    }
    layer.style.apply(l);
    // What reads only against the layer's fields: its definition query (with the filter its web
    // source sets, both kept), and what the style names.
    let mut kept = Vec::new();
    for q in layer.definition_query.iter().map(String::as_str).chain(service_filter) {
        match parse_imported(q, &l.dataset) {
            Ok(_) => kept.push(q),
            Err(e) => report.skipped(name, format!("its filter `{q}` ({e})")),
        }
    }
    match kept.as_slice() {
        [] => {}
        [q] => l.definition_query = Some((*q).to_string()),
        both => l.definition_query = Some(both.iter().map(|q| format!("({q})")).collect::<Vec<_>>().join(" AND ")),
    }
    check_fields(l, name, &layer.style.rules, layer.style.categories_by.as_ref(), &layer.style.bool_classes, report);
    if layer.style.diagram.is_some() {
        layer.style.check_diagram_fields(l, name, report);
    }
    layer.style.check_extrusion(l, name, report);
    layer.style.check_heat(l, name, report);
    layer.style.check_grouping(l, name, report);
    layer.style.check_merged(l, name, report);
    layer.style.check_line_gradients(l, name, report);
    bind_time(l, name, layer.style.time.as_deref(), report);
    Ok(Some(added_name))
}

/// Whether `layer.addData`'s answer is standalone tables and no map layer (data without
/// geometry), said under the layer's name: its settings then go on no layer.
fn only_tables(added: &Value, layer: &qgis::ProjectLayer, report: &mut Report) -> bool {
    let only =
        added["layer"].is_null() && added.get("onOtherMaps").is_none() && (added.get("table").is_some() || added.get("tables").is_some());
    if only {
        report.approximated(&layer.name, "the layer: it has no geometry, so it is a standalone table");
        if let Some(q) = &layer.definition_query {
            report.skipped(
                &layer.name,
                format!("its filter `{q}`: not applied to the standalone table (set one with layer.definitionQuery and \"table\")"),
            );
        }
    }
    only
}

/// That `service.add` added a map layer (now the active one), which the layer's settings go on:
/// an answer that added none (one still waiting for its service) is an error, so no other layer
/// takes them.
fn added_one(s: &Session, before: Option<u32>) -> Result<(), String> {
    if s.active_layer.is_some() && s.active_layer != before { Ok(()) } else { Err("the service added no layer".into()) }
}

/// Notes what a feature layer that came in as tiles (an OGC API collection its service gives as
/// tiles) doesn't take: its filters and its QGIS style.
fn tiles_not_features(name: &str, layer: &qgis::ProjectLayer, service_filter: Option<&str>, report: &mut Report) {
    for q in layer.definition_query.iter().map(String::as_str).chain(service_filter) {
        report.skipped(name, format!("its filter `{q}`: the service gives the layer as tiles, which take none"));
    }
    // A style of its own (a renderer QGIS saved), not drawn: said; none, nothing to say (a heat
    // map is said where the layer is added, as on any tile layer).
    if layer.style.renderer.is_some() {
        report.approximated(name, "its style: the service gives the layer as tiles, drawn in RustGIS's colours");
    }
}

/// Notes what a web service layer's source says that RustGIS doesn't read: its other options, by
/// name, and its login, which isn't carried over (never its values).
fn note_web_options(name: &str, options: &qgis::WebOptions, report: &mut Report) {
    if !options.ignored.is_empty() {
        let more = if options.more > 0 { format!(" and {} more", options.more) } else { String::new() };
        report.approximated(name, format!("its source options {}{more} (not read)", options.ignored.join(", ")));
    } else if options.more > 0 {
        report.approximated(name, format!("{} of its source options (not read, not named)", options.more));
    }
    if options.login {
        report.approximated(
            name,
            "its login (a user name and password, a token or key, or QGIS's saved authentication): not carried over; the service is asked with the login saved in RustGIS for it, if there is one, else without one (add a web-service connection with the login to use one)",
        );
    }
}

/// Notes that a vector tile layer's own style (QGIS's, made in QGIS or from a MapLibre style,
/// `styled`) isn't read: RustGIS draws its tiles in its own colours. (The style's address isn't
/// shown: it may carry a key.)
fn note_vector_tile_style(name: &str, styled: bool, report: &mut Report) {
    let from = if styled { ", and the MapLibre style QGIS made it from" } else { "" };
    report.approximated(name, format!("its vector tile style{from}: drawn in RustGIS's colours, one for each of its tile layers"));
}

/// The most saved connections one import makes.
const MAX_IMPORTED_CONNECTIONS: usize = 16;

/// Notes a database table that isn't added (`what`: PostGIS, SQL Server): on the desktop, with
/// the saved connection to its database to log in to, made from the project's connection text
/// (its password left out, which the project text never keeps here) when no connection to it is
/// there yet. No connection is made to the database itself.
#[expect(clippy::too_many_arguments, reason = "the parts of one note, each from the layer's source")]
fn database_note(
    s: &mut Session,
    name: &str,
    what: &str,
    table: &str,
    connection: &str,
    dropped: &[String],
    made: &mut usize,
    report: &mut Report,
) {
    let saved = saved_database_connection(s, what, connection, made);
    // Why none could be saved, when making one was tried and refused.
    let (saved, refused) = match saved {
        Ok(c) => (Some(c), String::new()),
        Err(Some(e)) => (None, format!(" (no connection could be saved: {e})")),
        Err(None) => (None, String::new()),
    };
    // Where a login would go, so a project can't hide it behind a connection's name.
    // (A saved connection's text has no quoted values: the first `host=` setting is its host.)
    let host = connection.split(' ').find_map(|p| p.strip_prefix("host=")).unwrap_or_default();
    // How it is reached, when the project sets it (`sslmode=disable`): the login goes that way.
    let tls = connection.split(' ').find_map(|p| p.strip_prefix("sslmode=")).map(|m| format!(", sslmode {m}")).unwrap_or_default();
    // Its settings the saved connection, or the connection text, leaves out, by name
    // (`sslrootcert`, `authcfg`, …).
    let left = |what: &str| {
        if dropped.is_empty() {
            String::new()
        } else {
            format!("; {what} leaves out these settings of the project's: {}", dropped.join(", "))
        }
    };
    let text = match saved {
        Some(c) => format!(
            "the {what} table {table}: log in to the saved connection '{c}' (to {host}{tls}; Data Sources › Connections), then add the table from it{}",
            left("the saved connection")
        ),
        None => {
            format!("the {what} table {table} ({connection}): connect to the database to add it{refused}{}", left("the connection text"))
        }
    };
    report.lost(name, NoteKind::Skipped, LossCode::DroppedFeature, text);
}

/// The name of the saved connection to the database `connection` names (QGIS's `key=value`
/// text): one already saved, else one made now (at most [`MAX_IMPORTED_CONNECTIONS`] an import).
/// `Err(None)` in the browser (which reads no databases), for a connection RustGIS can't address
/// (a `service=` one, a value it would have to escape), or past the import's limit; `Err(Some)`
/// with why, when making one was refused.
fn saved_database_connection(s: &mut Session, what: &str, connection: &str, made: &mut usize) -> Result<String, Option<String>> {
    let room = *made < MAX_IMPORTED_CONNECTIONS;
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, what, connection, made, room);
        Err(None)
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        // A value QGIS quoted (it holds a space or a quote) isn't put into an address.
        if connection.contains('\'') {
            return Err(None);
        }
        let kv: Vec<(&str, &str)> = connection.split(' ').filter_map(|p| p.split_once('=')).collect();
        let get = |k: &str| kv.iter().find(|(n, _)| *n == k).map(|(_, v)| *v).filter(|v| !v.is_empty());
        let host = get("host").ok_or(None)?;
        // A service's settings (pg_service.conf) aren't in the address: no connection is made.
        if get("service").is_some() {
            return Err(None);
        }
        // Values an address would have to escape (a backslash, a control character) aren't
        // guessed at.
        if kv.iter().any(|(_, v)| v.chars().any(|c| c.is_control())) {
            return Err(None);
        }
        let (kind, address) = if what == "PostGIS" {
            if kv.iter().any(|(_, v)| v.contains('\\')) {
                return Err(None);
            }
            let parts: Vec<String> =
                ["host", "port", "dbname", "user", "sslmode"].iter().filter_map(|k| get(k).map(|v| format!("{k}={v}"))).collect();
            ("postgres", format!("postgres:{}", parts.join(" ")))
        } else {
            // QGIS writes a SQL Server's host as host, host,port or host\instance.
            let (host, instance) = host.split_once('\\').map_or((host, None), |(h, i)| (h, Some(i)));
            let (host, port) = host.split_once(',').map_or((host, get("port")), |(h, p)| (h, Some(p)));
            if host.is_empty() {
                return Err(None);
            }
            let (user, db) = (get("user"), get("dbname").unwrap_or_default());
            // Parts that would need escaping in an address (a DOMAIN\user, say) aren't guessed at.
            let plain = |p: &str| !p.contains(['@', '/', '?', '#', ':', '%', '\\', '&', '=']);
            if ![user.unwrap_or_default(), host, port.unwrap_or_default(), db, instance.unwrap_or_default()].into_iter().all(plain) {
                return Err(None);
            }
            let user = user.map(|u| format!("{u}@")).unwrap_or_default();
            let port = port.map(|p| format!(":{p}")).unwrap_or_default();
            let instance = instance.map(|i| format!("?instance={i}")).unwrap_or_default();
            ("sqlserver", format!("mssql://{user}{host}{port}/{db}{instance}"))
        };
        if let Some(c) = s.connections.matching_database(kind, &address).first() {
            return Ok(c.name.clone());
        }
        if !room {
            return Err(Some(format!("an import makes at most {MAX_IMPORTED_CONNECTIONS}")));
        }
        let new = s.run_part("connection.new", &json!({"kind": kind, "address": address})).map_err(Some)?;
        *made += 1;
        new.get("name").and_then(Value::as_str).map(str::to_string).ok_or(None)
    }
}

/// Defensively validates a picture annotation path already resolved against `dir` before
/// filesystem access, without re-prefixing `dir`. Delegates to
/// [`qgis::check_resolved_image_source`], which keeps paths inside the user-opened project folder
/// `dir` (including UNC project folders) as file sources while refusing other shares and unsafe
/// paths.
fn checked_annotation_picture(picture: &str, dir: Option<&str>) -> Result<qgis::ImageSource, &'static str> {
    qgis::check_resolved_image_source(picture, dir.unwrap_or(""))
}

/// Adds a QGIS annotation layer as a graphics layer: its annotations taken from its coordinate
/// system (else the project's, `project_crs`) to longitude/latitude, its pictures read from their
/// files (a relative one only with the project's folder, `dir`), its opacity, blending and
/// scale range from its style. What can't be placed or read is noted.
///
/// On the thread that runs the import, as the import's other layers are: like opening a project,
/// it adds layers to the session as it goes, and no part of it runs on its own yet. Its work is
/// bounded: at most [`MAX_PICTURE_BYTES`] of pictures an import (each file at most what
/// `graphics::picture` reads), each read once, and at most [`qgis::MAX_ANNOTATIONS`] items a layer
/// placed. Running the whole import off the window, with Cancel and progress, is for the import
/// as a whole, not this layer kind.
fn add_annotations(
    s: &mut Session,
    layer: &qgis::ProjectLayer,
    project_crs: Option<&str>,
    canvas: Option<&rustgis_data::raster::crs::Transformer>,
    dir: Option<&str>,
    pictures: &mut Pictures,
    report: &mut Report,
) -> Result<(String, Drawn), String> {
    let name = layer.name.as_str();
    layer.style.not_pictured(name, report);
    let crs = match layer.crs.as_deref() {
        Some(c) => Some(c),
        // Its own system can't be read: the annotations aren't placed in the project's, and the
        // note below says so.
        None if layer.crs_error.is_some() => None,
        None => project_crs,
    };
    let transformer = match crs.map(|c| rustgis_data::raster::crs::Crs::parse(c).and_then(|c| c.transformer())) {
        Some(Ok(t)) => {
            if layer.crs.is_some() {
                report_crs_note(report, name, "its coordinate system", &layer.crs_notes);
            }
            Some(t)
        }
        Some(Err(_)) if layer.annotations.is_empty() => None,
        Some(Err(e)) => {
            let what = if layer.annotations.len() == 1 {
                "its annotation".to_string()
            } else {
                format!("its {} annotations", layer.annotations.len())
            };
            report.lost(
                name,
                NoteKind::Skipped,
                LossCode::DroppedFeature,
                format!("{what}, in a coordinate system RustGIS can't read ({e})"),
            );
            None
        }
        None if layer.annotations.is_empty() => None,
        None => {
            let what = if layer.annotations.len() == 1 {
                "its annotation".to_string()
            } else {
                format!("its {} annotations", layer.annotations.len())
            };
            match layer.crs_error.as_deref() {
                Some(err) => report.lost(
                    name,
                    NoteKind::Skipped,
                    LossCode::DroppedFeature,
                    format!("{what}, in a coordinate system RustGIS can't read ({err})"),
                ),
                None => report.lost(
                    name,
                    NoteKind::Skipped,
                    LossCode::DroppedFeature,
                    format!("{what}, in a coordinate system neither the layer nor the project names"),
                ),
            }
            None
        }
    };
    let added = s.run_part("graphics.newLayer", &json!({"name": name}))?;
    let id = added.get("layer").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()).ok_or("the layer wasn't added")?;
    let (mut unplaced, mut unread, mut first_error, mut over) = (0usize, 0usize, None::<String>, 0usize);
    // Pictures whose locked aspect couldn't be kept on the map (its coordinates don't take the
    // box), fitted in the layer's coordinates instead.
    let mut fitted_in_layer = 0usize;
    let mut graphics = Vec::new();
    // A geometry taken to longitude/latitude; `None` where a point doesn't take.
    let place = |geometry: &rustgis_data::Geometry| {
        let t = transformer.as_ref()?;
        let failed = std::cell::Cell::new(false);
        let out = geometry.map_coords(&|c| {
            t.to_lonlat(c).filter(|c| c.x.is_finite() && c.y.is_finite() && c.y.abs() <= 90.0).unwrap_or_else(|| {
                failed.set(true);
                c
            })
        });
        (!failed.get()).then_some(out)
    };
    for a in layer.annotations.iter().filter(|_| transformer.is_some()) {
        let mut g = a.graphic.clone();
        // Placed first: a picture is read only for a graphic that is.
        let Some(placed) = place(&g.geometry) else {
            unplaced += 1;
            continue;
        };
        g.geometry = placed;
        if let Some(picture) = &a.picture {
            let left = MAX_PICTURE_BYTES.saturating_sub(pictures.bytes);
            let mut fresh = false;
            // Each file read once while the budget has room, and kept only when it fits, so what
            // is kept stays within the budget; every row keeps its own copy, counted against it.
            let read = match pictures.read.get(picture) {
                _ if pictures.over.contains(picture) => None,
                Some(Ok(b64)) if b64.len() > left => None,
                Some(read) => Some(read.clone()),
                None => {
                    let read = match checked_annotation_picture(picture, dir) {
                        Err(why) => Err(format!("{}: {why}", qgis::picture_named(picture))),
                        Ok(source) => {
                            // Its size first, from its text or its file's length (base64 is 4 bytes for 3):
                            // one that can't fit isn't read.
                            let size = match &source {
                                qgis::ImageSource::Base64 => Some(picture.strip_prefix("base64:").unwrap_or_default().trim().len()),
                                qgis::ImageSource::File(path) => std::fs::metadata(path)
                                    .ok()
                                    .map(|m| usize::try_from(m.len()).unwrap_or(usize::MAX).div_ceil(3).saturating_mul(4)),
                            };
                            if size.is_some_and(|size| size > left) {
                                pictures.over.insert(picture.clone());
                                over += 1;
                                continue;
                            }
                            match source {
                                qgis::ImageSource::Base64 => {
                                    super::graphics::picture(&json!({"image": picture.strip_prefix("base64:").unwrap_or_default()}))
                                }
                                qgis::ImageSource::File(path) => super::graphics::picture(&json!({"path": path})),
                            }
                        }
                    };
                    if read.as_ref().is_ok_and(|b64| b64.len() > left) {
                        pictures.over.insert(picture.clone());
                        None
                    } else {
                        pictures.read.insert(picture.clone(), read.clone());
                        fresh = true;
                        Some(read)
                    }
                }
            };
            match read {
                None => {
                    over += 1;
                    continue;
                }
                Some(Ok(b64)) => {
                    if a.keep_aspect
                        && let Some(size) = rustgis_render::picture_size(&b64)
                    {
                        // Fitted where QGIS fits it, on the map (`canvas`), then back to
                        // longitude/latitude; else in the layer's coordinates (noted). Inside the
                        // box placed above, so it takes too unless the transform is odd there
                        // (then a picture just read isn't kept, as it is charged to nothing).
                        let on_canvas = canvas.and_then(|c| {
                            // The placed box's own corners on the canvas (a box across ±180° is
                            // fitted in the layer's coordinates instead).
                            let e = g.geometry.extent();
                            if e.max_x - e.min_x > 180.0 {
                                return None;
                            }
                            let failed = std::cell::Cell::new(false);
                            let on = g.geometry.map_coords(&|p| {
                                c.from_lonlat(p).filter(|p| p.x.is_finite() && p.y.is_finite()).unwrap_or_else(|| {
                                    failed.set(true);
                                    p
                                })
                            });
                            if failed.get() {
                                return None;
                            }
                            let fit = fitted(&on, size);
                            failed.set(false);
                            let back = fit.map_coords(&|p| {
                                c.to_lonlat(p).filter(|p| p.x.is_finite() && p.y.is_finite() && p.y.abs() <= 90.0).unwrap_or_else(|| {
                                    failed.set(true);
                                    p
                                })
                            });
                            (!failed.get()).then_some(back)
                        });
                        let fit = match on_canvas {
                            Some(fit) => Some(fit),
                            None => {
                                fitted_in_layer += 1;
                                place(&fitted(&a.graphic.geometry, size))
                            }
                        };
                        let Some(fit) = fit else {
                            if fresh {
                                pictures.read.remove(picture);
                            }
                            unplaced += 1;
                            continue;
                        };
                        g.geometry = fit;
                    }
                    pictures.bytes += b64.len();
                    g.image = Some(b64);
                }
                Some(Err(e)) => {
                    unread += 1;
                    first_error.get_or_insert(e);
                    continue;
                }
            }
        }
        graphics.push(g);
    }
    let n = |count: usize, one: &str, many: &str| if count == 1 { one.to_string() } else { format!("{count} {many}") };
    if unplaced > 0 {
        report.skipped(
            name,
            n(
                unplaced,
                "an annotation that doesn't take to longitude and latitude",
                "annotations that don't take to longitude and latitude",
            ),
        );
    }
    if fitted_in_layer > 0 {
        let what = n(fitted_in_layer, "a picture whose aspect is locked keeps it", "pictures whose aspect is locked keep it");
        report
            .approximated(name, format!("{what} in the layer's coordinates, not on the map as QGIS keeps it (the map's coordinates don't take its box, or it lies across ±180°)"));
    }
    // Texts over shapes or pictures drawn after them (RustGIS draws a layer's texts last), and
    // those over all other graphics, which a layer above may cover: from what is placed.
    let last_other = graphics.iter().rposition(|g| g.kind != "text");
    let under = last_other.map_or(0, |i| graphics.iter().take(i).filter(|g| g.kind == "text").count());
    let drawn = Drawn {
        texts_on_top: graphics.iter().skip(last_other.map_or(0, |i| i + 1)).filter(|g| g.kind == "text").count(),
        others: last_other.is_some(),
    };
    // Hidden or not: shown later, it draws so.
    if under > 0 {
        let what = n(
            under,
            "an annotation text QGIS draws under other annotations is drawn over them",
            "annotation texts QGIS draws under other annotations are drawn over them",
        );
        report.approximated(name, format!("{what}: RustGIS draws a layer's texts after its shapes and pictures"));
    }
    if let Some(e) = first_error {
        // Its background and frame are still drawn.
        let what = n(unread, "a picture annotation's picture, which doesn't read", "picture annotations' pictures, which don't read");
        report.skipped(name, format!("{what} (the first: {e})"));
    }
    if over > 0 {
        let what = n(over, "a picture annotation's picture", "picture annotations' pictures");
        report.skipped(name, format!("{what} past the {} of pictures an import takes", size_text(MAX_PICTURE_BYTES)));
    }
    let Some(l) = s.map_mut().layer_mut(id) else { return Err("the layer wasn't added".into()) };
    for g in graphics {
        rustgis_map::graphics::push(&mut l.dataset, g);
    }
    l.touch_geometry();
    l.visible = layer.visible;
    // Only what an annotation layer has: its opacity, blending and scale range (a renderer or
    // labels in an odd file would restyle the graphics).
    let st = &layer.style;
    qgis::Style {
        transparency: st.transparency,
        blend: st.blend,
        feature_blend: st.feature_blend,
        min_scale: st.min_scale,
        max_scale: st.max_scale,
        ..Default::default()
    }
    .apply(l);
    Ok((l.name.clone(), drawn))
}

/// How many shown scale bars of `layout` keep a division length (#3741) that needs a wider box
/// than theirs, on this session's maps: drawn whole, past their box's right edge. A hidden bar
/// isn't drawn, so isn't counted.
fn bars_past_box(s: &Session, layout: &rustgis_map::layout::Layout) -> usize {
    layout
        .elements
        .iter()
        .filter(|e| e.visible && rustgis_render::layout::scale_bar_needed_width_mm(layout, &s.project.maps, e).is_some())
        .count()
}

/// The note on `n` imported scale bars drawn past their boxes ([`bars_past_box`]).
fn bars_past_box_note(n: usize) -> String {
    format!("its print layouts' scale bars whose kept divisions need a wider box, drawn past their boxes' right edges ({n})")
}

/// Adds the project's print layouts ([`qgis::ProjectLayout`]), each named as QGIS names it (a
/// name a layout has is numbered): its map frames showing the map the import made (`s`'s
/// active one), each placed where its QGIS map item's extent is, in the item's coordinate system
/// (else the project's), and its pictures read from their files within the import's picture
/// budget (`pictures`). A frame that can't be placed shows the map's view; a picture that can't
/// be read is left out; both noted, as are layouts past the project's limit. Their names, in
/// order.
///
/// On the thread that runs the import. Its work is bounded: at most [`qgis::MAX_LAYOUTS`] layouts
/// of at most 500 elements, their coordinate systems parsed once each (at most
/// [`MAX_BOOKMARK_CRS`]), and their pictures within [`MAX_PICTURE_BYTES`], each use of a file
/// read and counted. Cancel is looked at before each layout and each picture. The layouts are
/// taken out of `project`; each is named as the QGIS page, `number`ed when a layout has the name.
fn add_layouts(
    s: &mut Session,
    project: &mut qgis::Project,
    dir: Option<&str>,
    came_in: &[CameIn],
    pictures: &mut Pictures,
    report: &mut Report,
    number: bool,
) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    let read_layouts = std::mem::take(&mut project.layouts);
    if read_layouts.is_empty() {
        return Ok(names);
    }
    let map = s.map().name.clone();
    let (mut unplaced, mut over, mut too_many, mut unread, mut past_failed) = (0usize, 0usize, 0usize, 0usize, 0usize);
    let mut repairs = rustgis_map::layout::LayoutRepairs::default();
    let (mut scaled, mut cut_names, mut past_box) = (0usize, 0usize, 0usize);
    let mut tables = Tables::default();
    let mut series = Series::default();
    // Whether the atlas of the last first page with a series landed, its next page's not yet.
    let mut stepping = false;
    // What the pictures that came in are drawn as otherwise than QGIS draws them, kind by kind.
    let mut picture_notes: Vec<(&'static str, usize)> = Vec::new();
    let mut first_error: Option<String> = None;
    let mut transformers: std::collections::HashMap<String, Option<rustgis_data::raster::crs::Transformer>> =
        std::collections::HashMap::new();
    let (w, _) = s.view_size;
    let view = (s.map().center_lonlat(), s.map().ground_res() * w);
    for read in read_layouts {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        // At most what a project holds: counted against this project's layouts, or, on a copy
        // of it, against the layouts made, since the project they land in is counted at landing
        // (one deleted meanwhile leaves room).
        let held = if number { s.project.layouts.len() } else { names.len() };
        if held >= crate::project::MAX_LAYOUTS {
            too_many += 1;
            continue;
        }
        let mut layout = read.layout;
        for f in &read.frames {
            let crs = f.crs.as_deref().or(project.crs.as_deref());
            let t = crs.and_then(|crs| {
                if !transformers.contains_key(crs) && transformers.len() >= MAX_BOOKMARK_CRS {
                    return None;
                }
                transformers
                    .entry(crs.to_string())
                    .or_insert_with(|| rustgis_data::raster::crs::Crs::parse(crs).and_then(|c| c.transformer()).ok())
                    .clone()
            });
            let Some(e) = layout.element_mut(f.element) else { continue };
            let placed = t.as_ref().and_then(|t| frame_place(s.map(), t, f.extent, e.w));
            if placed.is_none() {
                unplaced += 1;
            }
            let (c, scale) = placed.unwrap_or_else(|| {
                let (c, ground_w) = view;
                (c, ground_w / (e.w.max(1.0) / 1000.0))
            });
            let kept = scale.clamp(rustgis_map::layout::MIN_FRAME_SCALE, rustgis_map::layout::MAX_FRAME_SCALE);
            // A placed frame whose scale a frame can't take shows less or more than QGIS's item.
            scaled += usize::from(placed.is_some() && kept != scale);
            if let rustgis_map::layout::ElementKind::MapFrame { map: m, center, scale: sc, .. } = &mut e.kind {
                m.clone_from(&map);
                *center = c;
                *sc = kept;
            }
        }
        for p in &read.pictures {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let untried = pictures.untried;
            match layout_picture(pictures, &p.source, dir) {
                Some(Ok(b64)) => {
                    if let Some(e) = layout.element_mut(p.element) {
                        let source = (!p.source.starts_with("base64:")).then(|| p.source.clone());
                        e.kind = rustgis_map::layout::ElementKind::picture(b64, source);
                        for note in &p.notes {
                            match picture_notes.iter_mut().find(|(n, _)| n == note) {
                                Some((_, count)) => *count += 1,
                                None => picture_notes.push((note, 1)),
                            }
                        }
                    }
                }
                Some(Err(e)) => {
                    unread += 1;
                    first_error.get_or_insert(e);
                    layout.remove(p.element);
                }
                None => {
                    if pictures.untried > untried {
                        past_failed += 1;
                    } else {
                        over += 1;
                    }
                    layout.remove(p.element);
                }
            }
        }
        land_tables(s.map(), &mut layout, &read.tables, came_in, &mut tables)?;
        if let Some(r) = &read.series {
            let name = project.layers.get(r.layer).map_or("", |l| l.name.as_str());
            let landed = land_series(s.map(), &mut layout, (r, name), came_in, &mut series);
            // An atlas's pages land one after another, its first first: a second page's series
            // landing after it steps on its own.
            if r.first {
                stepping = landed;
            } else if landed && stepping {
                series.paged += 1;
                stepping = false;
            }
        }
        if number {
            let (named, cut) = layout_named(&layout.name, |n| s.project.layouts.iter().any(|l| l.name.eq_ignore_ascii_case(n)));
            layout.name = named;
            cut_names += usize::from(cut);
        }
        // Within what a layout keeps (its page, its elements' sizes and texts): what changed is said.
        let r = layout.clamp();
        repairs.elements_adjusted += r.elements_adjusted;
        repairs.elements_cut += r.elements_cut;
        repairs.elements_removed += r.elements_removed;
        repairs.page_adjusted += r.page_adjusted;
        repairs.series_removed += r.series_removed;
        // A bar that keeps QGIS's fixed division length (#3741) is drawn whole: where this map's
        // scale makes it longer than its box, it runs past the box's right edge, said. On a copy,
        // counted where the layout lands ([`land_import`]), since one may not.
        if number {
            past_box += bars_past_box(s, &layout);
        }
        names.push(layout.name.clone());
        s.project.layouts.push(layout);
    }
    if past_box > 0 {
        report.approximated("", bars_past_box_note(past_box));
    }
    if unplaced > 0 {
        report.approximated(
            "",
            format!("its print layouts' map items whose extent can't be placed on the map, showing the map's view ({unplaced})"),
        );
    }
    if let Some(e) = first_error {
        report.skipped("", format!("its print layouts' pictures that don't read ({unread}; the first: {e})"));
    }
    for (note, n) in picture_notes {
        report.approximated("", format!("its print layouts' {note} ({n})"));
    }
    if over > 0 {
        report.skipped(
            "",
            format!("its print layouts' pictures past the {} of pictures an import takes ({over})", size_text(MAX_PICTURE_BYTES)),
        );
    }
    if past_failed > 0 {
        report.skipped(
            "",
            format!(
                "its print layouts' pictures not read, past the {} of pictures that don't read an import tries ({past_failed})",
                size_text(MAX_PICTURE_BYTES)
            ),
        );
    }
    if too_many > 0 {
        report.skipped("", format!("its print layouts past the {} a project holds ({too_many})", crate::project::MAX_LAYOUTS));
    }
    tables.say(report);
    series.say(report);
    if cut_names > 0 {
        report.approximated("", names_cut(cut_names));
    }
    let brought = [
        (scaled, "map items whose scale was brought within a frame's range (2:1 to 1:10,000,000,000)"),
        (repairs.page_adjusted, "pages or papers brought within what a layout takes (20 mm to 5 m a side, an opaque paper)"),
        (repairs.elements_adjusted, "elements whose sizes or settings were brought within a layout's limits"),
        (repairs.elements_cut, "elements whose names or texts were cut to a layout's limits"),
    ];
    for (n, what) in brought {
        if n > 0 {
            report.approximated("", format!("its print layouts' {what} ({n})"));
        }
    }
    if repairs.series_removed > 0 {
        report.skipped("", format!("its print layouts' map series whose map frame was left out ({})", repairs.series_removed));
    }
    if repairs.elements_removed > 0 {
        report.skipped("", format!("its print layouts' elements past what a layout holds ({})", repairs.elements_removed));
    }
    Ok(names)
}

/// What landing the layouts' attribute tables on the map's layers left out ([`land_tables`]).
#[derive(Default)]
struct Tables {
    /// Tables whose layer isn't a feature layer of the map: left out.
    unlayered: usize,
    /// Columns that aren't a field of their layer (an expression, a field it doesn't have) or show
    /// one again: left out.
    columns: usize,
    /// Tables left with no column: left out.
    fieldless: usize,
    /// Tables sorted by what isn't a field of their layer: in their layer's order.
    sorts: usize,
    /// Tables widened to hold their columns as RustGIS draws them.
    widened: usize,
    /// Columns past what their table's page holds: listed, but not drawn.
    unfitted: usize,
}

impl Tables {
    fn say(&self, report: &mut Report) {
        // What they list of their layers' data, said with its code.
        let skipped = [
            (self.unlayered, LossCode::DroppedFeature, "attribute tables of a layer that didn't come in as a feature layer"),
            (
                self.columns,
                LossCode::DroppedColumn,
                "attribute tables' columns of an expression, of a field their layer hasn't (such as a GeoPackage's fid) or of a field shown again",
            ),
            (self.fieldless, LossCode::DroppedFeature, "attribute tables with no column of a field of their layer"),
            (self.unfitted, LossCode::DroppedColumn, "attribute tables' columns past what their page holds, not drawn"),
        ];
        for (n, code, what) in skipped {
            if n > 0 {
                report.lost("", NoteKind::Skipped, code, format!("its print layouts' {what} ({n})"));
            }
        }
        let approximated = [
            (self.sorts, "attribute tables sorted by an expression or a field their layer hasn't, in their layer's order"),
            (
                self.widened,
                "attribute tables widened to hold their columns as RustGIS draws them (QGIS sizes a table's columns to their text)",
            ),
        ];
        for (n, what) in approximated {
            if n > 0 {
                report.approximated("", format!("its print layouts' {what} ({n})"));
            }
        }
    }
}

/// The QGIS layout's attribute tables against the layers of `map` they list: a column that isn't
/// a field of its layer is left out, a field kept as the layer spells it; a table of a layer that
/// isn't a feature layer of the map, or with no column left, is left out; a sort by what isn't a
/// field is dropped; a table narrower than its columns as RustGIS draws them (QGIS sizes its
/// columns to their text, and its frame to them) is widened to hold them, within its page. Each
/// counted in `tables`. Cancel is looked at before each table.
fn land_tables(
    map: &rustgis_map::Map,
    layout: &mut rustgis_map::layout::Layout,
    read: &[qgis::LayoutTable],
    came_in: &[CameIn],
    tables: &mut Tables,
) -> Result<(), String> {
    use rustgis_map::layout::ElementKind;
    let ids: Vec<u32> = layout.elements.iter().filter(|e| matches!(e.kind, ElementKind::Table { .. })).map(|e| e.id).collect();
    let page = (layout.width, layout.height);
    for id in ids {
        // The feature layer its QGIS layer came in as: of those added for it, the one of its name,
        // else the topmost (a file of several layers adds them all). None when it didn't come in,
        // even with another layer of its name on the map.
        let from = read.iter().find(|t| t.element == id).and_then(|t| came_in.iter().find(|c| c.index == t.layer));
        let Some(e) = layout.element_mut(id) else { continue };
        let (w, h, across) = (e.w, e.h, e.width_within(page));
        let ElementKind::Table { layer, fields, sort, descending, text_size, .. } = &mut e.kind else { continue };
        let added = || from.into_iter().flat_map(|c| c.ids.iter()).filter_map(|i| map.layer(*i)).filter(|l| !l.is_raster());
        let came = added().find(|l| l.name == *layer).or_else(|| added().next());
        // The layer a table of its name lists, as it is drawn (the topmost of the name): another
        // of the same name, listing the first, is said where it is read; one that isn't a
        // feature layer leaves it out.
        let Some(shown) = came.and_then(|c| map.layer_by_name(&c.name)).filter(|l| !l.is_raster()) else {
            tables.unlayered += 1;
            layout.remove(id);
            continue;
        };
        layer.clone_from(&shown.name);
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let ds = &shown.dataset;
        // The layer's fields by name, spelled exactly, else in any ASCII case, as `table_field`
        // finds one (each name's first field): looked up once a column.
        let mut exact: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut any_case: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for (i, f) in ds.fields.iter().enumerate() {
            exact.entry(f.name.as_str()).or_insert(i);
            any_case.entry(f.name.to_ascii_lowercase()).or_insert(i);
        }
        let named = |name: &str| exact.get(name).or_else(|| any_case.get(&name.to_ascii_lowercase())).and_then(|i| ds.fields.get(*i));
        // A column as QGIS wrote it: a field of that name, else one named in double quotes.
        let field = |name: &str| named(name).or_else(|| qgis::unquoted_field(name).and_then(|n| named(&n)));
        let mut kept: Vec<String> = Vec::new();
        let mut shown = std::collections::HashSet::new();
        let mut dropped = 0usize;
        for name in fields.iter() {
            match field(name) {
                Some(f) if shown.insert(f.name.as_str()) => kept.push(f.name.clone()),
                _ => dropped += 1,
            }
        }
        // Left out with no column of a field: said as that alone.
        if kept.is_empty() {
            tables.fieldless += 1;
            layout.remove(id);
            continue;
        }
        tables.columns += dropped;
        if let Some(by) = sort.as_deref() {
            match field(by) {
                Some(f) => *sort = Some(f.name.clone()),
                None => {
                    tables.sorts += 1;
                    (*sort, *descending) = (None, false);
                }
            }
        }
        // A hair over, so the columns' count isn't lost to rounding where it is drawn.
        let column = rustgis_map::layout::table_column_mm(*text_size) * 1.001;
        let need = column * kept.len() as f64;
        let count = kept.len();
        *fields = kept;
        if w + 1e-6 < need {
            // Up to its page's edge along its top (its right one, upright), no narrower than it is:
            // the columns past it are listed but not drawn (the renderer draws those that fit, at
            // least one).
            let room = across.max(w);
            tables.widened += usize::from(room > w + 1e-6);
            // As the renderer fits them: by a column's own width (the hair over is for `need`).
            let fit = ((room + 1e-6) / rustgis_map::layout::table_column_mm(*text_size)).floor().max(1.0) as usize;
            tables.unfitted += count.saturating_sub(fit);
            e.resize_from_corner(need.min(room), h);
        }
    }
    Ok(())
}

/// What landing the layouts' map series on the map's layers left out or approximated
/// ([`land_series`]).
#[derive(Default)]
struct Series {
    /// Of a layer that didn't come in as a feature layer, read in place, or with no feature:
    /// left out.
    unlayered: usize,
    in_place: usize,
    /// Whose coverage layer's source failed to read: left out.
    unread: usize,
    empty: usize,
    /// Pages named by what isn't a field of the layer: by their numbers.
    names: usize,
    /// Of points: zoomed to an area around each.
    points: usize,
    /// Texts printing the page of an atlas left out, printing a first page.
    texts: usize,
    /// Maps following an atlas whose first feature, with its margin, is smaller than a frame
    /// shows at its largest scale: shown at that scale. Counted for each map (each page's frame
    /// fits it to its own size), as the reader counts maps following an atlas.
    small: usize,
    /// Whose first feature has no geometry, or none the map can place: its map kept at QGIS's
    /// saved extent.
    unplaced: usize,
    /// Whose first feature, past `SERIES_DRAWN_MAX_VERTICES` places on a map in another system,
    /// was fitted by the box round it, converted as a box.
    boxed: usize,
    /// Landed over several pages, each page's series stepping on its own where QGIS draws every
    /// page for the same feature.
    paged: usize,
}

impl Series {
    fn say(&self, report: &mut Report) {
        let skipped = [
            (self.unlayered, "atlases whose coverage layer didn't come in as a feature layer"),
            (self.in_place, "atlases whose coverage layer is read in place, which a map series can't step through"),
            (self.unread, "atlases whose coverage layer couldn't be read in full"),
            (self.empty, "atlases whose coverage layer has no features"),
        ];
        for (n, what) in skipped {
            if n > 0 {
                report.skipped("", format!("its print layouts' {what} ({n})"));
            }
        }
        let approximated = [
            (self.names, "atlases naming their pages by an expression or a field their layer hasn't, named by their numbers"),
            (self.points, "atlases of points, zoomed to an area around each where QGIS keeps its map's scale"),
            (self.texts, qgis::ATLAS_TEXTS_LEFT),
            (self.small, "maps following an atlas whose first feature is too small for a frame's largest scale (2:1), shown at 2:1"),
            (self.paged, "atlases over several pages, a map series on each page stepping through their features on its own"),
        ];
        for (n, what) in approximated {
            if n > 0 {
                report.approximated("", format!("its print layouts' {what} ({n})"));
            }
        }
        // As stepping the series says them (`changed.series-frame`, `approximated.series-fit`).
        if self.unplaced > 0 {
            report.lost(
                "",
                NoteKind::Approximated,
                LossCode::ChangedSeriesFrame,
                format!(
                    "its print layouts' atlases whose first feature has no geometry, or none the map can place, their map at its extent in QGIS until a page with one ({})",
                    self.unplaced
                ),
            );
        }
        if self.boxed > 0 {
            report.lost(
                "",
                NoteKind::Approximated,
                LossCode::ApproximatedSeriesFit,
                format!(
                    "its print layouts' atlases whose first feature has more than 20,000 places or places the map can't convert, its map fitted to the box round it, with more room round it than its margin ({})",
                    self.boxed
                ),
            );
        }
    }
}

/// The QGIS layout's atlas as the layout's map series, `name` the project's name for its coverage
/// layer: stepping through that layer as it came in (as it is drawn, the topmost of its name), its
/// pages named by the field the atlas's page name expression names, its frame shown on its first
/// page as a series shows it. Left out when the layer didn't come in as a feature layer, is read
/// in place or has no feature, its texts printing its page counted. An atlas (its pages' series
/// alike: the same layer and page names) is counted in `series` on its first page. Whether it
/// landed.
fn land_series(
    map: &rustgis_map::Map,
    layout: &mut rustgis_map::layout::Layout,
    (read, name): (&qgis::LayoutSeries, &str),
    came_in: &[CameIn],
    series: &mut Series,
) -> bool {
    use rustgis_map::layout::ElementKind;
    let once = usize::from(read.first);
    // Left out: its texts printing its page print a first page of one, unnamed.
    let left = |series: &mut Series, layout: &rustgis_map::layout::Layout| series.texts += qgis::atlas_texts(layout);
    // As `land_tables` finds a table's layer.
    let from = came_in.iter().find(|c| c.index == read.layer);
    let added = || from.into_iter().flat_map(|c| c.ids.iter()).filter_map(|i| map.layer(*i)).filter(|l| !l.is_raster());
    let came = added().find(|l| l.name == name).or_else(|| added().next());
    let Some(shown) = came.and_then(|c| map.layer_by_name(&c.name)).filter(|l| !l.is_raster()) else {
        series.unlayered += once;
        left(series, layout);
        return false;
    };
    if let Err(incomplete) = rustgis_map::layout::require_series_index(shown) {
        if incomplete.source_error.is_some() {
            series.unread += once;
        } else {
            series.in_place += once;
        }
        left(series, layout);
        return false;
    }
    if shown.dataset.features.is_empty() {
        series.empty += once;
        left(series, layout);
        return false;
    }
    let ds = &shown.dataset;
    // A field of that name, spelled exactly, else in any ASCII case, else one named in double quotes.
    let named = |n: &str| {
        ds.fields.iter().find(|f| f.name == n).or_else(|| ds.fields.iter().find(|f| f.name.eq_ignore_ascii_case(n))).map(|f| f.name.clone())
    };
    let name_field = if read.name.is_empty() {
        String::new()
    } else {
        named(&read.name).or_else(|| qgis::unquoted_field(&read.name).and_then(|n| named(&n))).unwrap_or_else(|| {
            series.names += once;
            String::new()
        })
    };
    series.points += once * usize::from(shown.geometry_type() == rustgis_data::geometry::GeometryType::Point);
    // Its first page's feature with the margin, as `layout.seriesPage` frames it (one without
    // geometry leaves the frame where it is). A series whose frame is gone is removed by the
    // layout's clamp, said there.
    if let Some(e) = layout.element_mut(read.frame) {
        let placeable = shown.dataset.features.row(0).is_some_and(|f| !f.extent().is_empty());
        let fit = placeable
            .then(|| {
                let bearing = match &e.kind {
                    ElementKind::MapFrame { bearing, .. } => *bearing,
                    _ => 0.0,
                };
                let plane = rustgis_map::layout::series_plane(shown, &map.flat(), 0, read.margin);
                rustgis_map::layout::fit_scale_plane_exact(map, &plane.extent, (e.w, e.h), bearing).map(|fit| (fit, plane.boxed))
            })
            .flatten();
        series.unplaced += once * usize::from(fit.is_none());
        series.boxed += once * usize::from(fit.is_some_and(|(_, boxed)| boxed));
        let fit = fit.map(|(fit, _)| fit);
        if let (ElementKind::MapFrame { center, scale, .. }, Some((c, sc))) = (&mut e.kind, fit) {
            *center = c;
            *scale = sc;
            // Brought up to a frame's largest scale (one fitting it exactly is said alike).
            series.small += usize::from(sc <= rustgis_map::layout::MIN_FRAME_SCALE);
        }
    }
    layout.series =
        Some(rustgis_map::layout::MapSeries { frame: read.frame, layer: shown.name.clone(), name_field, margin: read.margin, page: 0 });
    true
}

/// `name` numbered as [`super::numbered`] numbers a name `taken` (`Plan 2`), a page's number kept
/// whole (`Plan (page 2) 2`, the name cut before it to fit); and whether the number cut it.
fn layout_named(name: &str, taken: impl Fn(&str) -> bool) -> (String, bool) {
    if !taken(name) {
        return (name.to_string(), false);
    }
    let page_number = |i: usize| {
        name.ends_with(')') && name.get(i + 7..name.len() - 1).is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
    };
    // A page's number too long to leave room for any of the name is no page's number to keep.
    let (base, page) = match name.rfind(" (page ") {
        Some(i) if page_number(i) && name.len() - i < super::MAX_NAME / 2 => name.split_at(i),
        _ => (name, ""),
    };
    let mut k = 1u64;
    loop {
        k += 1;
        let suffix = format!("{page} {k}");
        let room = super::MAX_NAME.saturating_sub(suffix.chars().count());
        let kept: String = base.chars().take(room).collect();
        let candidate = format!("{}{suffix}", kept.trim_end());
        if !taken(&candidate) {
            return (candidate, kept.chars().count() < base.chars().count());
        }
    }
}

/// The note for `n` layout names cut to fit the number telling them apart.
fn names_cut(n: usize) -> String {
    format!("its print layouts' names cut to fit the number telling them from a layout of that name ({n})")
}

/// The centre (longitude/latitude) and scale at which a frame `w_mm` wide shows `extent` (in the
/// coordinate system `t` reads) on `m`: its corners and centre taken to the map's flat
/// projection, the frame as wide as their extent there. `None` where they don't all take.
fn frame_place(m: &rustgis_map::Map, t: &rustgis_data::raster::crs::Transformer, extent: [f64; 4], w_mm: f64) -> Option<(Coord, f64)> {
    let [x0, y0, x1, y1] = extent;
    let flat = m.flat();
    let mut e = Extent::EMPTY;
    for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1), ((x0 + x1) / 2.0, (y0 + y1) / 2.0)] {
        let ll = t.to_lonlat(Coord::new(x, y)).filter(|c| c.x.is_finite() && c.y.is_finite() && c.y.abs() <= 90.0)?;
        let p = flat.forward_checked(ll)?;
        e.expand(p);
    }
    if e.is_empty() || e.width() <= 0.0 || w_mm <= 0.0 {
        return None;
    }
    let center = flat.inverse(e.center())?;
    let per = m.ground_per_unit(e.center()).max(1e-9);
    let scale = e.width() * per / (w_mm / 1000.0);
    scale.is_finite().then_some((center, scale))
}

/// A layout picture's image (base64), read for each use within the import's picture budget (a
/// failed read is kept, not tried again):
/// `None` past the budget, an error where it doesn't read.
fn layout_picture(pictures: &mut Pictures, picture: &str, dir: Option<&str>) -> Option<Result<String, String>> {
    let left = MAX_PICTURE_BYTES.saturating_sub(pictures.bytes);
    // An inline picture is its own text: never copied into the caches, nor hashed to look it up.
    let inline = picture.starts_with("base64:");
    if inline && picture.len() - "base64:".len() > left {
        return None;
    }
    if !inline && pictures.over.contains(picture) {
        return None;
    }
    let cached = if inline { None } else { pictures.read.get(picture) };
    // Reads that failed are bounded too: past [`MAX_PICTURE_BYTES`] of them, a picture not yet
    // read isn't tried (`None`, counted in `untried`).
    if cached.is_none() && pictures.failed >= MAX_PICTURE_BYTES {
        pictures.untried += 1;
        return None;
    }
    let read = match cached {
        Some(read) => read.clone(),
        None => {
            // The image, and the bytes reading it takes (a file's, or the inline text's).
            let (read, tried) = match checked_annotation_picture(picture, dir) {
                Err(why) => (Err(format!("{}: {why}", qgis::picture_named(picture))), 0),
                Ok(qgis::ImageSource::Base64) => {
                    (super::graphics::picture(&json!({"image": picture.strip_prefix("base64:").unwrap_or_default()})), picture.len())
                }
                Ok(qgis::ImageSource::File(path)) => {
                    let len = std::fs::metadata(&path).ok().map(|m| usize::try_from(m.len()).unwrap_or(usize::MAX));
                    // Its size first, from its length (base64 is 4 bytes for 3): one that can't fit isn't read.
                    if len.is_some_and(|len| len.div_ceil(3).saturating_mul(4) > left) {
                        pictures.over.insert(picture.to_string());
                        return None;
                    }
                    (super::graphics::picture(&json!({"path": path})), len.unwrap_or(0))
                }
            };
            // Only a failure is kept for the next use: an image read is held by its element, and
            // read again for another (a second copy here would outlive the import's budget).
            if read.is_err() {
                pictures.failed = pictures.failed.saturating_add(tried);
                if !inline {
                    pictures.read.insert(picture.to_string(), read.clone());
                }
            }
            read
        }
    };
    match read {
        Ok(b64) if b64.len() > left => {
            if !inline {
                pictures.over.insert(picture.to_string());
            }
            None
        }
        Ok(b64) => {
            pictures.bytes += b64.len();
            Some(Ok(b64))
        }
        Err(e) => Some(Err(e)),
    }
}

/// The most bytes of pictures (base64) one import adds to graphics layers (in tests, a few
/// small pictures').
const MAX_PICTURE_BYTES: usize = if cfg!(test) { 1 << 10 } else { 64 << 20 };

/// `bytes` in MiB, or KiB below one.
fn size_text(bytes: usize) -> String {
    if bytes >= 1 << 20 { format!("{} MiB", bytes >> 20) } else { format!("{} KiB", bytes >> 10) }
}

/// The pictures an import has read, by file (or `base64:` text), and the bytes it has added to
/// placed graphics.
#[derive(Default)]
struct Pictures {
    /// Those read that fit the budget when read, and those that don't read.
    read: std::collections::HashMap<String, Result<String, String>>,
    /// Those read that didn't fit what was left of the budget, not kept.
    over: std::collections::HashSet<String>,
    bytes: usize,
    /// The bytes of the pictures that were read and didn't read as an image.
    failed: usize,
    /// Uses of pictures not tried, past [`MAX_PICTURE_BYTES`] of failed reads.
    untried: usize,
}

/// The box `rect` (a rectangle's polygon) shrunk to a picture's aspect (`size`: its width and
/// height in pixels), centred in it, as QGIS fits a picture whose aspect is locked.
fn fitted(rect: &rustgis_data::Geometry, (w, h): (u32, u32)) -> rustgis_data::Geometry {
    let e = rect.extent();
    let (bw, bh) = (e.max_x - e.min_x, e.max_y - e.min_y);
    if w == 0 || h == 0 || !(bw > 0.0 && bh > 0.0) {
        return rect.clone();
    }
    let aspect = f64::from(w) / f64::from(h);
    let (fw, fh) = if bw / bh > aspect { (bh * aspect, bh) } else { (bw, bw / aspect) };
    let (cx, cy) = ((e.min_x + e.max_x) / 2.0, (e.min_y + e.max_y) / 2.0);
    let (x0, x1, y0, y1) = (cx - fw / 2.0, cx + fw / 2.0, cy - fh / 2.0, cy + fh / 2.0);
    rustgis_data::Geometry::Polygon(vec![vec![vec![
        Coord::new(x0, y0),
        Coord::new(x1, y0),
        Coord::new(x1, y1),
        Coord::new(x0, y1),
        Coord::new(x0, y0),
    ]]])
}

/// An imported QGIS expression read on `ds`. QGIS measures `$area`, `$perimeter` and `$length`
/// in the project's units, which aren't read yet, so an expression using them doesn't read.
fn parse_imported(text: &str, ds: &rustgis_data::Dataset) -> Result<rustgis_data::query::Expr, String> {
    if qgis::reads_measure(text) {
        return Err("it measures in the QGIS project's units, which RustGIS doesn't read yet".into());
    }
    rustgis_data::query::parse(text, ds)
}

/// Checks what a style names against the layer's fields: its label classes' clauses and fields
/// (a class that can't label is switched off), the field a Unique Values or Graduated Colors
/// renderer classes by, and the expression its classes (rules or categories, `by`) are picked by.
fn check_fields(
    l: &mut rustgis_map::Layer,
    name: &str,
    rules: &[qgis::RuleFilter],
    by: Option<&qgis::CategoriesBy>,
    bool_classes: &[String],
    report: &mut Report,
) {
    for c in std::iter::once(&mut l.labels.default).chain(l.labels.classes.iter_mut()) {
        if let Some(w) = c.where_.clone()
            && let Err(e) = parse_imported(&w, &l.dataset)
        {
            report.skipped(name, format!("the label class \"{}\", whose clause `{w}` doesn't fit the layer ({e})", c.name));
            c.visible = false;
        }
        // Its data-defined text, size, colour and angle: an expression that doesn't read here is
        // left out, as the symbol's are below.
        for (what, slot) in [("text", &mut c.by.text), ("size", &mut c.by.size), ("colour", &mut c.by.color), ("angle", &mut c.by.angle)] {
            if let Some(text) = slot.as_deref()
                && let Err(e) = parse_imported(text, &l.dataset)
            {
                report.skipped(name, format!("the label {what} `{text}` of the class \"{}\" ({e})", c.name));
                *slot = None;
            }
        }
        // (A class with no field set labels nothing, and isn't noted; one whose text is an
        // expression needs none.)
        if c.visible && c.by.text.is_none() && !c.field.is_empty() && l.dataset.field_index(&c.field).is_none() {
            report.skipped(name, format!("labels from the field {}, which the layer hasn't", c.field));
            c.visible = false;
        }
    }
    // Classes by expression (the style's rule-based renderer's): a rule whose filter doesn't read
    // here is left out, the rest kept.
    // (Whether the categories were set aside for one symbol, or nothing, below.)
    let mut fell_back = false;
    if l.renderer.expression().is_some() && !rules.is_empty() {
        let kept = fit_rules(l, name, rules, report);
        note_overlapping_rules(l, name, &kept, report);
    } else if let Some(by) = by
        && l.renderer.expression().is_some()
        && let Some(fi) = l.dataset.field_index(&by.qgis)
    {
        // QGIS classes by a field when its attribute names one, as it writes a name with spaces
        // or other characters (unquoted): classed by that field.
        if let Some(field) = l.dataset.fields.get(fi)
            && let rustgis_map::Renderer::Unique { field: f, expression, .. } = &mut l.renderer
        {
            *f = field.name.clone();
            *expression = None;
        }
    } else if let Some(by) = by
        && let Some(e) = l.renderer.expression().map(str::to_string)
        && let Err(why) = parse_imported(&e, &l.dataset)
    {
        // The style's categorized renderer by an expression that doesn't read here: every
        // feature drawn with its first drawn category's symbol, as before such renderers were
        // classed (none: as the rest).
        fell_back = true;
        let mut drawn = "as the rest, which draws nothing: no category is drawn";
        if let Some((symbol, strokes, fills)) = &by.first {
            l.renderer = rustgis_map::Renderer::Single(*symbol);
            l.line_strokes.clone_from(strokes);
            // (Only a polygon layer's fills draw, as `Style::apply` sets them.)
            if l.geometry_type() == rustgis_data::GeometryType::Polygon {
                l.fill_layers.clone_from(fills);
            }
            drawn = "with its first category's symbol (of those switched on)";
        }
        report.approximated(
            name,
            format!(
                "its classes by the expression `{}`, which doesn't fit the layer ({why}): every feature drawn {drawn}",
                // Redacted whole before it is cut (`qgis::set_redactor`), so a login it holds can't
                // be cut past the redactor.
                rustgis_map::qgis::quoted_expression(&by.qgis)
            ),
        );
    }
    // The style's boolean categories, matching values as they print: by an expression, a
    // boolean's (`True`); by a field, its own (a boolean field's `True`, a text field's `true`).
    // A value another category already has, or two categories share, stays as written.
    if let rustgis_map::Renderer::Unique { field, expression, .. } = &l.renderer
        && !fell_back
        && !bool_classes.is_empty()
        && let Some(printed) = match expression {
            Some(_) => Some(true),
            None => l.dataset.field_index(field).and_then(|i| l.dataset.fields.get(i)).map(|f| f.ty == rustgis_data::FieldType::Boolean),
        }
    {
        let (mut taken, mut shared): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        for k in bool_classes {
            let Some(to) = qgis::bool_key(k, printed) else { continue };
            if to == k {
                continue;
            }
            let twice =
                matches!(&l.renderer, rustgis_map::Renderer::Unique { classes, .. } if classes.iter().filter(|c| c.0 == *k).count() > 1);
            if twice {
                shared.push(k);
            } else if !qgis::rename_class(&mut l.renderer, k, to) {
                taken.push(k);
            }
        }
        let count = |n: usize| if n == 1 { "1 boolean category".to_string() } else { format!("{n} boolean categories") };
        if let Some(first) = taken.first() {
            report.approximated(
                name,
                format!(
                    "{} kept as written (the first: {first}), as another category has the value it would match: its features take that category's symbol",
                    count(taken.len())
                ),
            );
        }
        if let Some(first) = shared.first() {
            report.approximated(
                name,
                format!(
                    "{} kept as written (the first: {first}), its value listed by more than one category: its features drawn as the rest",
                    count(shared.len())
                ),
            );
        }
    }
    let field = match &l.renderer {
        rustgis_map::Renderer::Unique { expression: Some(_), .. } => None,
        rustgis_map::Renderer::Unique { field, .. } | rustgis_map::Renderer::Graduated { field, .. } => Some(field.clone()),
        _ => None,
    };
    if let Some(f) = field.filter(|f| l.dataset.field_index(f).is_none()) {
        report.approximated(name, format!("classes by the field {f}, which the layer hasn't: every feature draws as the rest"));
    }
    // Its sizes (or a line's widths) by a field's range of values.
    let sized = match &l.renderer {
        rustgis_map::Renderer::Proportional { field, .. } => Some(field.clone()),
        _ => l.size_by.as_ref().map(|by| by.field.clone()),
    };
    if let Some(f) = sized.filter(|f| l.dataset.field_index(f).is_none()) {
        let what = if rustgis_map::symbol_by::SizeBy::sets_widths(l) { "widths" } else { "sizes" };
        report.lost(
            name,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            format!("its {what} by the values of the field {f}, which the layer hasn't: drawn at its symbols' own"),
        );
        l.size_by = None;
        if let rustgis_map::Renderer::Proportional { base, .. } = &l.renderer {
            l.renderer = rustgis_map::Renderer::Single(*base);
        }
    }
    // The symbol's data-defined settings: an expression that doesn't read here (a QGIS function
    // or variable RustGIS lacks, a field the layer hasn't) is left out.
    let by = &mut l.symbol_by;
    for (what, slot) in [
        ("size", &mut by.size),
        ("fill colour", &mut by.fill),
        ("outline colour", &mut by.stroke),
        ("outline width", &mut by.stroke_width),
        ("angle", &mut by.angle),
    ] {
        if let Some(text) = slot.as_deref()
            && let Err(e) = parse_imported(text, &l.dataset)
        {
            report.skipped(name, format!("its data-defined symbol {what} `{text}` ({e})"));
            *slot = None;
        }
    }
}

/// Leaves the rules of a rule-based renderer (classed by expression) that don't read on `l`'s
/// fields out of its classes, each noted; none left: the first rule's symbol for every feature,
/// noted. The rules kept.
fn fit_rules(l: &mut rustgis_map::Layer, name: &str, rules: &[qgis::RuleFilter], report: &mut Report) -> Vec<qgis::RuleFilter> {
    let mut kept = Vec::new();
    // Those that don't fit, said once: how many, and the first.
    let mut unfit: Option<(String, usize)> = None;
    for r in rules {
        match parse_imported(&r.when, &l.dataset) {
            Ok(_) => kept.push(r.clone()),
            Err(e) => match &mut unfit {
                Some((_, n)) => *n += 1,
                None => unfit = Some((format!("\"{}\", whose filter `{}` doesn't fit the layer ({e})", r.key, r.condition), 1)),
            },
        }
    }
    if let Some((first, n)) = unfit {
        let what =
            if n == 1 { format!("the rule {first}") } else { format!("{n} rules whose filters don't fit the layer, the first {first}") };
        report.skipped(name, what);
    }
    if kept.len() == rules.len() {
        return kept;
    }
    let rustgis_map::Renderer::Unique { classes, class_strokes, class_fills, expression, .. } = &mut l.renderer else { return kept };
    if kept.is_empty() {
        // As before rules were classed: the first rule's symbol, strokes and fills.
        let first = rules.first().and_then(|r| classes.iter().find(|c| c.0 == r.key)).cloned();
        if let Some((key, sym)) = first {
            let strokes = class_strokes.get(&key).cloned().unwrap_or_default();
            let fills = class_fills.get(&key).cloned().unwrap_or_default();
            l.renderer = rustgis_map::Renderer::Single(sym);
            l.line_strokes = strokes;
            l.fill_layers = fills;
        }
        report.approximated(name, "its rules, none of whose filters fit the layer, drawn with the first rule's symbol");
        return kept;
    }
    let keys: std::collections::HashSet<&str> = kept.iter().map(|r| r.key.as_str()).collect();
    classes.retain(|c| keys.contains(c.0.as_str()));
    class_strokes.retain(|k, _| keys.contains(k.as_str()));
    class_fills.retain(|k, _| keys.contains(k.as_str()));
    *expression = Some(qgis::rules_expression(&kept));
    kept
}

/// The most rule checks counted (rules × features): past it, the features that several rules
/// pick are noted as a possibility.
const MAX_RULE_CHECKS: usize = 20_000_000;

/// Notes the features of `l` that more than one of a rule-based renderer's `rules` picks at some
/// scale: QGIS draws such a feature with each rule's symbol, RustGIS with the first's.
fn note_overlapping_rules(l: &rustgis_map::Layer, name: &str, rules: &[qgis::RuleFilter], report: &mut Report) {
    let ds = &l.dataset;
    let mut compiled: Vec<_> = rules.iter().filter_map(|r| Some((r, parse_imported(&r.condition, ds).ok()?))).collect();
    // Only rules some scale draws together can pick a feature together: in the order of where
    // they start zoomed in, a rule meets one before it when it starts within the farthest out
    // any of those reaches (a sweep over their scale ranges).
    compiled.sort_by(|a, b| a.0.inside.unwrap_or(0.0).total_cmp(&b.0.inside.unwrap_or(0.0)));
    if !together(compiled.iter().map(|c| c.0)) {
        return;
    }
    let what = "each with the first rule that picks it, where QGIS draws it with every one";
    // Rules read at no map scale can't be counted for one that reads it (an else rule beside a
    // rule with a scale range does too).
    let scaled = compiled.iter().any(|(r, _)| qgis::reads_scale(&r.condition));
    if scaled || compiled.len().saturating_mul(ds.features.len()) > MAX_RULE_CHECKS || l.source.is_some() {
        report.approximated(name, format!("features that more than one of its rules picks (if any), drawn {what}"));
        return;
    }
    let env = rustgis_data::query::Env::default();
    // (Only the features its definition query keeps are drawn.)
    let shown = l.visible_rows();
    let n = (0..ds.features.len())
        .filter(|row| shown.get(*row).copied().unwrap_or(false) && ds.features.has_geometry(*row))
        .filter(|row| together(compiled.iter().filter(|(_, e)| rustgis_data::query::matches(e, ds, *row, &env)).map(|c| c.0)))
        .count();
    if n > 0 {
        report.approximated(name, format!("{n} features that more than one of its rules picks, drawn {what}"));
    }
}

/// Whether two of `rules` (in the order of where they start zoomed in) are drawn at some scale
/// together: one starts within the farthest out any rule before it reaches.
fn together<'a>(rules: impl Iterator<Item = &'a qgis::RuleFilter>) -> bool {
    let mut reach: Option<f64> = None;
    // (A range that starts in beyond where it ends out is never drawn.)
    for r in rules.filter(|r| r.inside.unwrap_or(0.0) <= r.out.unwrap_or(f64::INFINITY)) {
        if reach.is_some_and(|out| r.inside.unwrap_or(0.0) <= out) {
            return true;
        }
        reach = Some(reach.unwrap_or(f64::NEG_INFINITY).max(r.out.unwrap_or(f64::INFINITY)));
    }
    false
}

/// Gives what a QGIS web layer was added as the layer's visibility, opacity and blending mode.
/// `added` is what `map.addTiles` or `service.add` answered: a tile layer's `index`, or no index
/// when the service offered the layer as features or a coverage, which come in as a map layer
/// (the active one, if it isn't `before` any more), which takes the scale range too. A tile layer
/// has no scale range, so one is noted.
pub(crate) fn web_settings(s: &mut Session, added: &Value, before: Option<u32>, layer: &qgis::ProjectLayer, report: &mut Report) {
    let name = layer.name.as_str();
    let st = &layer.style;
    let transparency = st.transparency.filter(|t| t.is_finite() && *t > 0.0);
    let index = added.get("index").and_then(Value::as_u64).and_then(|i| usize::try_from(i).ok());
    if index.is_none()
        && let Some(id) = s.active_layer.filter(|id| Some(*id) != before)
        && let Some(l) = s.map_mut().layer_mut(id)
    {
        l.visible = layer.visible;
        if let Some(tr) = transparency {
            l.transparency = tr.clamp(0.0, 100.0);
        }
        if let Some(blend) = st.blend {
            l.blend = blend;
        }
        if l.is_raster() {
            unblended_features(st, name, report);
        } else if let Some(blend) = st.feature_blend {
            l.feature_blend = blend;
        }
        if let Some(m) = st.min_scale {
            l.min_scale = m;
        }
        if let Some(m) = st.max_scale {
            l.max_scale = m;
        }
        return;
    }
    unblended_features(st, name, report);
    match index.and_then(|i| s.map_mut().tiles.get_mut(i)) {
        Some(t) => {
            t.visible = layer.visible;
            if let Some(blend) = st.blend {
                t.blend = blend;
            }
            if let Some(tr) = transparency {
                t.opacity = (1.0 - tr / 100.0).clamp(0.0, 1.0);
            }
        }
        None => {
            if !layer.visible {
                report.approximated(name, "a hidden web layer, added shown");
            }
            if transparency.is_some() {
                report.approximated(name, "its transparency: added opaque");
            }
            if st.blend.is_some_and(|b| b != rustgis_map::effects::Blend::default()) {
                report.approximated(name, "its blending mode: added as normal");
            }
        }
    }
    if st.min_scale.flatten().is_some() || st.max_scale.flatten().is_some() {
        report.approximated(name, "its scale range: a web layer draws at every scale");
    }
}

/// Goes to the project's saved view, or to its layers when that view shows none of them or cannot
/// be read in the map's projection.
fn go_to_view(s: &mut Session, project: &qgis::Project, degrees: Option<Geographic>, projected: bool) {
    let data = s.map().full_extent();
    let saved = if projected { saved_view(s, project, degrees) } else { None };
    let target = match saved {
        Some(e) if !e.is_empty() && (data.is_empty() || e.intersects(&data)) => e,
        _ => data,
    };
    if !target.is_empty() {
        s.zoom_to(&target);
    }
    // QGIS turns the map clockwise; a bearing faces the top of the view east of north.
    if project.rotation != 0.0 {
        s.map_mut().camera.set_bearing(-project.rotation);
    }
}

/// The area a WCS coverage is asked for over: the project's saved view in degrees. A view in
/// degrees is [`saved_view`]'s. A projected one is read along its edges (where a polar view's
/// farthest latitude can be, not only at its corners), all the way round where it crosses the
/// antimeridian or holds a pole (one that projects to a point inside it; a pole drawn as a line,
/// as Web Mercator's, is no point). `None` (the whole coverage) when it has no area.
fn coverage_view(s: &Session, project: &qgis::Project, degrees: Option<Geographic>) -> Option<Extent> {
    let area = |v: &Extent| v.width() > 0.0 && v.height() > 0.0;
    if degrees.is_some() {
        // A view in degrees past ±180° crosses the antimeridian: its longitudes on both sides of
        // it are asked for (all of them), not only the part `saved_view` keeps for the map.
        let across = project.extent.is_some_and(|[x0, _, x1, _]| x0 < -180.0 || x1 > 180.0);
        return saved_view(s, project, degrees).map(|v| if across { Extent::new(-180.0, v.min_y, 180.0, v.max_y) } else { v }).filter(area);
    }
    let [x0, y0, x1, y1] = project.extent?;
    let m = s.map();
    const STEPS: u32 = 16;
    let mut view: Option<Extent> = None;
    for i in 0..=STEPS {
        let t = f64::from(i) / f64::from(STEPS);
        let (x, y) = (x0 + t * (x1 - x0), y0 + t * (y1 - y0));
        for (x, y) in [(x, y0), (x, y1), (x0, y), (x1, y)] {
            // A place of the view's edge the map can't give in degrees (past its projection's
            // edge): the box would fall short of the view, so the coverage is read whole.
            let c = m.to_lonlat(Coord::new(x, y))?;
            view = Some(view.unwrap_or(Extent::EMPTY).union(&Extent::new(c.x, c.y, c.x, c.y)));
        }
    }
    let mut view = view?;
    // Edges more than half way round: across the antimeridian (the box between them would be the
    // other side of the world).
    if view.width() > 180.0 {
        view = Extent::new(-180.0, view.min_y, 180.0, view.max_y);
    }
    let inside = |p: Coord| p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1;
    let holds = |lat: f64| {
        let at = |lon: f64| m.to_map(Coord::new(lon, lat));
        match (at(0.0), at(90.0), at(180.0)) {
            (Some(a), Some(b), Some(c)) => {
                let near = |p: Coord, q: Coord| (p.x - q.x).abs() + (p.y - q.y).abs() <= 1e-6 * (1.0 + a.x.abs() + a.y.abs());
                near(a, b) && near(a, c) && inside(a)
            }
            _ => false,
        }
    };
    if holds(90.0) {
        view = Extent::new(-180.0, view.min_y, 180.0, 90.0);
    }
    if holds(-90.0) {
        view = Extent::new(-180.0, -90.0, 180.0, view.max_y);
    }
    // Longitudes past ±180° (a view across the antimeridian, given unwrapped): both sides of it,
    // all the way round, rather than the part the clamp below would keep.
    if view.min_x < -180.0 || view.max_x > 180.0 {
        view = Extent::new(-180.0, view.min_y, 180.0, view.max_y);
    }
    // A place on the antimeridian or a pole, brought back a rounding step past it, is on it.
    let view = Extent::new(view.min_x.max(-180.0), view.min_y.max(-90.0), view.max_x.min(180.0), view.max_y.min(90.0));
    Some(view).filter(area)
}

/// The view `project` was saved with, in degrees (on the map's projection, as the import set it).
fn saved_view(s: &Session, project: &qgis::Project, degrees: Option<Geographic>) -> Option<Extent> {
    project.extent.and_then(|[x0, y0, x1, y1]| match degrees {
        // In degrees already (from Greenwich: the view of a project on another prime meridian
        // is left to its data).
        Some(g) if g.greenwich => Some(Extent::new(x0.max(-180.0), y0.max(-90.0), x1.min(180.0), y1.min(90.0))).filter(|e| !e.is_empty()),
        Some(_) => None,
        None => {
            let m = s.map();
            let corners = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)].map(|(x, y)| m.to_lonlat(Coord::new(x, y)));
            corners
                .iter()
                .flatten()
                .fold(None, |e: Option<Extent>, c| Some(e.unwrap_or(Extent::EMPTY).union(&Extent::new(c.x, c.y, c.x, c.y))))
        }
    })
}

/// Binds `l` to the time slider on `field` (from a QGIS layer's time settings), when it has the
/// field and its values read as dates; noted when not. A streamed layer's rows aren't read yet,
/// so it is bound on the field alone, its dates read as its features are. Whether it was bound.
fn bind_time(l: &mut rustgis_map::Layer, name: &str, field: Option<&str>, report: &mut Report) -> bool {
    let Some(field) = field else { return false };
    match l.dataset.field_index(field).and_then(|i| l.dataset.fields.get(i)) {
        Some(f) if l.is_streamed() || rustgis_map::time::field_span(&l.dataset, &f.name).is_some() => {
            if l.is_streamed() {
                report.approximated(
                    name,
                    format!("its time settings, by the field {field}, bound before its features are read: one whose value isn't a date is hidden while the slider is on, or every one shows when none reads as one"),
                );
            }
            l.time = Some(rustgis_map::time::TimeBinding::new(f.name.clone()));
            true
        }
        Some(_) => {
            report.skipped(name, format!("its time settings, by the field {field}, none of whose values read as dates"));
            false
        }
        None => {
            report.skipped(name, format!("its time settings, by the field {field}, which the layer hasn't"));
            false
        }
    }
}

/// Adds the project's relations between layers that came in as RustGIS relationships (origin:
/// the referenced, parent layer; destination: the referencing, child layer). A relation whose
/// layers didn't come in, or haven't its fields, is noted; one whose name is taken is numbered.
/// One to a layer that came in as several tables is related to the one with the field, noted, as
/// QGIS's own table (by `layerid`) isn't known; a relation of such a layer to itself whose two
/// fields are in two of its tables isn't made, and is noted.
fn add_relations(s: &mut Session, project: &qgis::Project, came_in: &[CameIn], report: &mut Report) {
    // The map layer a project layer came in as, with the field. A file of several layers (one
    // QGIS names by `layerid`, which isn't read) adds them all: when more than one has the field,
    // which the relation means isn't known (`Err`), rather than taking the first; when one has
    // it, it is taken, said to be a guess (`true`).
    let find = |s: &Session, id: &str, field: &str| -> Option<Result<(String, String, bool), ()>> {
        let index = project.layers.iter().position(|l| l.id == id)?;
        let c = came_in.iter().find(|c| c.index == index)?;
        let mut with: Vec<(String, String)> = c
            .ids
            .iter()
            .filter_map(|lid| {
                let l = s.map().layer(*lid).filter(|l| !l.is_raster())?;
                let f = l.dataset.field_index(field).and_then(|i| l.dataset.fields.get(i))?;
                Some((l.name.clone(), f.name.clone()))
            })
            .collect();
        // Several vector tables came in for it (a raster beside one can't be QGIS's vector layer).
        let guessed = c.ids.iter().filter(|lid| s.map().layer(**lid).is_some_and(|l| !l.is_raster())).count() > 1;
        match with.len() {
            0 => None,
            1 => with.pop().map(|(layer, field)| Ok((layer, field, guessed))),
            _ => Some(Err(())),
        }
    };
    let mut missing = Vec::new();
    // Those between layers that came in as several, either of which could be meant.
    let mut ambiguous = Vec::new();
    // Those related to the one table of several that has the field.
    let mut guesses = Vec::new();
    // Those of a layer to itself whose fields are each in another of the tables it came in as.
    let mut split = Vec::new();
    let mut names = Names::new(s.map().editing.relationships.iter().map(|r| r.name.as_str()), MAX_RELATION_NAME);
    for r in &project.relations {
        let (origin, destination) = (find(s, &r.referenced, &r.referenced_field), find(s, &r.referencing, &r.referencing_field));
        let (Some(Ok((origin, origin_key, origin_guessed))), Some(Ok((destination, destination_key, destination_guessed)))) =
            (&origin, &destination)
        else {
            // (A layer that didn't come in, or hasn't the field, is the reason first.)
            if origin.is_none() || destination.is_none() {
                missing.push(r.name.as_str());
            } else {
                ambiguous.push(r.name.as_str());
            }
            continue;
        };
        // A relation of a layer to itself relates one table: two tables of it, each with one of
        // the fields, can't both be QGIS's layer.
        if r.referenced == r.referencing && origin != destination {
            split.push(r.name.as_str());
            continue;
        }
        if *origin_guessed || *destination_guessed {
            guesses.push(r.name.as_str());
        }
        let (origin, origin_key, destination, destination_key) =
            (origin.clone(), origin_key.clone(), destination.clone(), destination_key.clone());
        // A relationship names its layers: their names are unique (a layer added under a taken
        // name, ignoring case, is numbered), so it relates the ones that came in.
        let name = names.take(&r.name);
        s.map_mut().editing.relationships.push(rustgis_map::design::Relationship {
            name,
            origin,
            origin_key,
            destination,
            destination_key,
        });
    }
    if !missing.is_empty() {
        report.skipped("", format!("its relations between layers that didn't come in or haven't the fields ({})", listed(&missing)));
    }
    if !ambiguous.is_empty() {
        report.skipped(
            "",
            format!(
                "its relations to a layer that came in as several tables with the field, any of which it could mean ({})",
                listed(&ambiguous)
            ),
        );
    }
    if !split.is_empty() {
        report.skipped(
            "",
            format!(
                "its relations of a layer to itself whose two fields are in two of the tables it came in as, neither holding both ({})",
                listed(&split)
            ),
        );
    }
    if !guesses.is_empty() {
        report.approximated(
            "",
            format!(
                "its relations to a layer that came in as several tables, related to the one table with the field, QGIS's own not being known ({})",
                listed(&guesses)
            ),
        );
    }
    if names.cut > 0 {
        report.approximated("", format!("relation names cut to {MAX_RELATION_NAME} characters ({})", names.cut));
    }
}

/// The longest relationship name an import keeps.
const MAX_RELATION_NAME: usize = 200;

/// Names made unique as they are taken, ignoring case: a taken one numbered (`Name 2`, `Name 3`,
/// …), kept to `max` characters. Each name's next number is remembered, so many alike don't
/// count up from 2 every time.
struct Names {
    taken: std::collections::HashSet<String>,
    next: std::collections::HashMap<String, u64>,
    max: usize,
    /// Names taken that were cut to `max`.
    cut: usize,
}

impl Names {
    fn new<'a>(taken: impl Iterator<Item = &'a str>, max: usize) -> Names {
        Names { taken: taken.map(str::to_lowercase).collect(), next: std::collections::HashMap::new(), max, cut: 0 }
    }

    fn take(&mut self, base: &str) -> String {
        let mut cut = base.chars().nth(self.max).is_some();
        let base: String = base.chars().take(self.max).collect();
        let key = base.to_lowercase();
        let mut k = self.next.get(&key).copied().unwrap_or(1);
        let name = loop {
            let name = if k <= 1 {
                base.clone()
            } else {
                let suffix = format!(" {k}");
                let room = self.max.saturating_sub(suffix.len());
                // (A name shortened to make room for its number is cut too.)
                cut |= base.chars().nth(room).is_some();
                base.chars().take(room).chain(suffix.chars()).collect()
            };
            if self.taken.insert(name.to_lowercase()) {
                if cut {
                    self.cut += 1;
                }
                break name;
            }
            k = k.saturating_add(1);
        };
        self.next.insert(key, k.saturating_add(1));
        name
    }
}

/// The most coordinate systems an import's bookmarks are read in: each is parsed, and a PROJ
/// string stays in the run's table of systems.
const MAX_BOOKMARK_CRS: usize = 100;

/// Adds the project's bookmarks, each the place its extent shows (in its own coordinate system,
/// else the project's), turned as QGIS turns it. One whose coordinate system doesn't read, or
/// past the bookmarks a map keeps, is noted.
///
/// On the UI thread, with the rest of `project.importQgis`, which replaces the session's map: the
/// work is bounded (at most 10,000 bookmarks, in at most [`MAX_BOOKMARK_CRS`] coordinate systems,
/// each parsed once), well under a second.
fn add_bookmarks(s: &mut Session, project: &qgis::Project, report: &mut Report) {
    if project.bookmarks.is_empty() {
        return;
    }
    let (w, h) = s.view_size;
    let m = s.map_mut();
    let view = m.camera;
    // Names compare ignoring case, as a map's bookmarks do; a taken one is numbered.
    let mut names = Names::new(m.bookmarks.iter().map(|b| b.name.as_str()), super::navigate::MAX_BOOKMARK_NAME);
    // Those with no coordinate system, in one RustGIS can't read, and those whose place
    // doesn't all lie in theirs.
    let (mut none, mut unread, mut outside) = (Vec::new(), Vec::new(), Vec::new());
    // Those the map's projection doesn't reach.
    let mut beyond = Vec::new();
    // Those in coordinate systems past the first `MAX_BOOKMARK_CRS`.
    let mut many = Vec::new();
    // Those read in the project's coordinate system, having none of their own.
    let mut assumed = Vec::new();
    // Those reaching past the latitudes a Web Mercator map shows (about 85°), fitted to the part
    // it does.
    let mut polar = Vec::new();
    let mercator = matches!(m.flat(), rustgis_map::projection::Flat::Mercator);
    let mut over = 0usize;
    // One transformer per coordinate system.
    let mut transformers: std::collections::HashMap<&str, Option<rustgis_data::raster::crs::Transformer>> =
        std::collections::HashMap::new();
    for b in &project.bookmarks {
        let Some(crs) = b.crs.as_deref().or(project.crs.as_deref()) else {
            none.push(b.name.as_str());
            continue;
        };
        let own_crs = b.crs.is_some();
        if !transformers.contains_key(crs) && transformers.len() >= MAX_BOOKMARK_CRS {
            many.push(b.name.as_str());
            continue;
        }
        let t = transformers.entry(crs).or_insert_with(|| rustgis_data::raster::crs::Crs::parse(crs).and_then(|c| c.transformer()).ok());
        let Some(t) = t.as_ref() else {
            unread.push(b.name.as_str());
            continue;
        };
        let [x0, y0, x1, y1] = b.extent;
        let corners: Vec<Coord> = [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
            .into_iter()
            .filter_map(|(x, y)| t.to_lonlat(Coord::new(x, y)))
            .filter(|c| (-180.0..=180.0).contains(&c.x) && (-90.0..=90.0).contains(&c.y))
            .collect();
        let e = corners.iter().fold(Extent::EMPTY, |e, c| e.union(&Extent::new(c.x, c.y, c.x, c.y)));
        if corners.len() < 4 || e.is_empty() {
            outside.push(b.name.as_str());
            continue;
        }
        if m.bookmarks.len() >= super::navigate::MAX_BOOKMARKS {
            over += 1;
            continue;
        }
        // QGIS's extent is the view's own rectangle, turned with it (measured: turning the map
        // keeps its scale): fitted facing north, then turned.
        m.camera.set_bearing(0.0);
        // (Not one wholly past a Web Mercator map's 85°, nor one its projection doesn't reach.)
        if !m.fit_lonlat(&e, w, h) {
            beyond.push(b.name.as_str());
            continue;
        }
        m.camera.set_bearing(-b.rotation);
        if !own_crs {
            assumed.push(b.name.as_str());
        }
        if mercator && (e.max_y > rustgis_geom::MAX_LAT || e.min_y < -rustgis_geom::MAX_LAT) {
            polar.push(b.name.as_str());
        }
        let name = names.take(&b.name);
        m.bookmarks.push(rustgis_map::Bookmark::new(name, m.camera));
    }
    m.camera = view;
    if !none.is_empty() {
        report.skipped("", format!("its bookmarks with no coordinate system, in a project without one ({})", listed(&none)));
    }
    if !unread.is_empty() {
        report.skipped("", format!("its bookmarks in a coordinate system RustGIS can't read ({})", listed(&unread)));
    }
    if !assumed.is_empty() {
        report.approximated(
            "",
            format!("its bookmarks with no coordinate system of their own, read in the project's ({})", listed(&assumed)),
        );
    }
    if !polar.is_empty() {
        report.approximated(
            "",
            format!("its bookmarks reaching past the 85° a Web Mercator map shows, fitted to the part it does ({})", listed(&polar)),
        );
    }
    if !many.is_empty() {
        report.skipped("", format!("its bookmarks in coordinate systems past the first {MAX_BOOKMARK_CRS} ({})", listed(&many)));
    }
    if !outside.is_empty() {
        report.skipped("", format!("its bookmarks whose place lies outside their coordinate system's area ({})", listed(&outside)));
    }
    if !beyond.is_empty() {
        report.skipped("", format!("its bookmarks whose place the map's projection doesn't reach ({})", listed(&beyond)));
    }
    if names.cut > 0 {
        report.approximated("", format!("bookmark names cut to {} characters ({})", super::navigate::MAX_BOOKMARK_NAME, names.cut));
    }
    if over > 0 {
        report.skipped("", format!("its bookmarks past those a map keeps ({over})"));
    }
}

/// The map projection code a coordinate system given by its definition (WKT or PROJ) is
/// known by: Web Mercator, or an EPSG or ESRI code. `None` for a custom system, which no code
/// names (a definition's title is not taken for a code), so the map's saved projection stays a
/// code an older RustGIS reads too.
fn map_code_of_definition(def: &str) -> Option<String> {
    use rustgis_data::raster::{Crs, wkt};
    match Crs::parse(def).ok()? {
        Crs::WebMercator => Some("mercator".to_string()),
        Crs::Engineering => Some(rustgis_map::Projection::Engineering.code().to_string()),
        Crs::Epsg(n) => Some(format!("EPSG:{n}")),
        Crs::Custom(_) => wkt::esri_code(def).map(|n| format!("ESRI:{n}")),
        Crs::LonLat => None,
    }
}

/// Short label for a resolved CRS in import notes: the original `<authid>` when present, else
/// the parsed CRS's label (avoiding dumping full WKT strings into notes).
fn crs_display(authid: Option<&str>, crs: &str) -> String {
    if let Some(a) = authid {
        return a.to_string();
    }
    if crs.contains('[')
        && let Ok(parsed) = rustgis_data::raster::Crs::parse(crs)
    {
        return parsed.label();
    }
    crs.to_string()
}

/// Records the notes from resolving an embedded `<spatialrefsys>` definition (a datum or
/// transformation approximated, a vertical system dropped) into `report`, each keeping its
/// [`LossCode`] when it has one.
fn report_crs_note(report: &mut Report, layer: &str, what: &str, notes: &[rustgis_data::loss::Note]) {
    report_crs_note_with(report, layer, what, notes, false);
}

/// [`report_crs_note`], marking coded losses already notified to the session when `already_notified`.
fn report_crs_note_with(report: &mut Report, layer: &str, what: &str, notes: &[rustgis_data::loss::Note], already_notified: bool) {
    for note in notes {
        let text = format!("{what}: {}", note.as_str());
        match note.loss {
            Some(code @ LossCode::DroppedVerticalCrs) if already_notified => {
                report.lost_notified(layer, NoteKind::Skipped, code, text);
            }
            Some(code @ LossCode::DroppedVerticalCrs) => report.lost(layer, NoteKind::Skipped, code, text),
            Some(code) if already_notified => report.lost_notified(layer, NoteKind::Approximated, code, text),
            Some(code) => report.lost(layer, NoteKind::Approximated, code, text),
            None => report.approximated(layer, text),
        }
    }
}

/// A coordinate system in degrees (EPSG:4326, ETRS89, NAD83, …), which QGIS draws as plate carrée.
#[derive(Clone, Copy, Debug)]
struct Geographic {
    /// On WGS 84, or a datum PROJ takes as the same (no shift to WGS 84).
    wgs84: bool,
    /// Longitudes from Greenwich (not from another prime meridian, such as Paris's).
    greenwich: bool,
}

impl Geographic {
    /// `None` for a coordinate system that isn't in degrees, or isn't known: an `EPSG:` code,
    /// `OGC:CRS84`, WKT, or a PROJ string (a project QGIS saved without a known authority code).
    fn of(crs: &str) -> Option<Geographic> {
        if crs.eq_ignore_ascii_case("OGC:CRS84") {
            return Some(Geographic { wgs84: true, greenwich: true });
        }
        if crs.contains('[') {
            let parsed = rustgis_data::raster::Crs::parse(crs).ok()?;
            if !parsed.is_geographic() || (rustgis_data::raster::wkt::angle_unit_degrees(crs) - 1.0).abs() > 1e-6 {
                return None;
            }
            if parsed == rustgis_data::raster::Crs::LonLat {
                return Some(Geographic { wgs84: true, greenwich: true });
            }
            // The meridian from the parsed parameters, else the `+pm=` of its PROJ form; neither
            // known: not taken as degrees (the view falls back as for other systems).
            let pm = parsed.transformer().ok().and_then(|t| t.params().map(|p| p.prime_meridian));
            let greenwich = match pm {
                Some(pm) => pm.abs() < 1e-12,
                None => greenwich_pm(&parsed.custom_def()?.proj4),
            };
            let wgs84 = !parsed.lacks_datum_shift()
                && parsed.custom_def().is_some_and(|d| {
                    let has = |p: &str| d.proj4.split_whitespace().any(|t| t == p);
                    has("+datum=WGS84") || has("+datum=NAD83") || has("+towgs84=0,0,0,0,0,0,0") || has("+towgs84=0,0,0")
                });
            return Some(Geographic { wgs84, greenwich });
        }
        let def = if crs.trim_start().starts_with('+') {
            crs
        } else {
            let code = crs.strip_prefix("EPSG:")?.trim().parse::<u16>().ok()?;
            rustgis_data::raster::crs::epsg_proj4(code)?
        };
        let has = |p: &str| def.split_whitespace().any(|t| t == p);
        ["+proj=longlat", "+proj=latlong", "+proj=lonlat", "+proj=latlon"].iter().any(|p| has(p)).then(|| Geographic {
            wgs84: has("+datum=WGS84") || has("+datum=NAD83") || has("+towgs84=0,0,0,0,0,0,0") || has("+towgs84=0,0,0"),
            greenwich: greenwich_pm(def),
        })
    }
}

/// A PROJ string's longitudes count from Greenwich: no `+pm=`, or one that names Greenwich or
/// gives a zero offset in degrees (`0`, `0.0`).
fn greenwich_pm(def: &str) -> bool {
    def.split_whitespace()
        .filter_map(|t| t.strip_prefix("+pm="))
        .all(|pm| pm.eq_ignore_ascii_case("greenwich") || pm.parse::<f64>().is_ok_and(|d| d == 0.0))
}

fn note_json(n: &qgis::Note) -> Value {
    let mut note = json!({"layer": n.layer, "kind": n.kind, "text": n.text, "count": n.count});
    if let (Some(code), Some(note)) = (n.loss, note.as_object_mut()) {
        note.insert("loss".into(), json!(code.spec().id));
    }
    note
}

/// The returned report serves CLI and Python callers; the app also needs every coalesced
/// approximation and omission in its Messages pane. Report bounds and groups these notes,
/// excluding counts already notified to the session by a layer reader.
fn notify_report(s: &mut Session, report: &Report) {
    let bounded = |text: &str, limit| {
        let mut chars = text.chars();
        let mut text: String = chars.by_ref().take(limit).collect();
        if chars.next().is_some() {
            text.push_str("… [truncated]");
        }
        text
    };
    let pending: Vec<(&qgis::Note, usize)> = report
        .notes
        .iter()
        .enumerate()
        .filter_map(|(i, note)| {
            let count = report.unnotified_count(i);
            (count > 0).then_some((note, count))
        })
        .collect();
    // A notice is about one kind of note and one loss code, so a note that reports a loss never
    // shares a notice with a plain one (or with another code's): plain notes first, then each
    // code in the order its first note came.
    let mut groups: Vec<(NoteKind, Option<LossCode>)> = Vec::new();
    for kind in [NoteKind::Approximated, NoteKind::Skipped] {
        for (note, _) in pending.iter().filter(|(note, _)| note.kind == kind) {
            if !groups.contains(&(kind, note.loss)) {
                groups.push((kind, note.loss));
            }
        }
    }
    groups.sort_by_key(|(kind, loss)| (*kind == NoteKind::Skipped, loss.is_some()));
    let say = |s: &mut Session, loss: Option<LossCode>, text: crate::notice_text::NoticeText| match loss {
        Some(code) => s.notify_loss(code, text),
        None => s.notify_text(text, false),
    };
    for (kind, loss) in groups {
        let notes: Vec<_> = pending.iter().filter(|(note, _)| note.kind == kind && note.loss == loss).collect();
        let Some(&(first, first_count)) = notes.first() else { continue };
        if notes.len() == 1 {
            let template = match kind {
                NoteKind::Approximated => "QGIS import, {layer}: {detail} (drawn differently; count {count})",
                NoteKind::Skipped => "QGIS import, {layer}: {detail} (left out; count {count})",
            };
            say(
                s,
                loss,
                crate::notice_text::NoticeText::format(
                    template,
                    [
                        ("layer", bounded(if first.layer.is_empty() { "project" } else { &first.layer }, 80).into()),
                        ("detail", bounded(&first.text, 320).into()),
                        ("count", first_count.to_string().into()),
                    ],
                ),
            );
            continue;
        }
        // One notification per kind across layers. The command result retains the complete
        // report; the app gets a bounded sample and the total, including notes beyond the sample.
        let count = notes.iter().fold(0usize, |count, (_, c)| count.saturating_add(*c));
        let layers = notes.iter().map(|(note, _)| &note.layer).collect::<std::collections::HashSet<_>>().len();
        let mut samples = notes
            .iter()
            .take(8)
            .map(|(note, c)| {
                format!(
                    "{}: {} (count {})",
                    bounded(if note.layer.is_empty() { "project" } else { &note.layer }, 80),
                    bounded(&note.text, 320),
                    c
                )
            })
            .collect::<Vec<_>>()
            .join("; ");
        if notes.len() > 8 {
            samples.push_str(&format!("; {} additional notes not listed here", notes.len() - 8));
        }
        let template = match kind {
            NoteKind::Approximated => "QGIS import: {count} approximations; affected layers: {layers}. {samples}",
            NoteKind::Skipped => "QGIS import: {count} omissions; affected layers: {layers}. {samples}",
        };
        say(
            s,
            loss,
            crate::notice_text::NoticeText::format(
                template,
                [("count", count.to_string().into()), ("layers", layers.to_string().into()), ("samples", samples.into())],
            ),
        );
    }
}

/// A QGIS style file read and parsed: the style and what it couldn't carry over.
type StyleRead = Result<(qgis::Style, Report), String>;

/// Reads and parses the style file `p` names (or gives) for the layer called `layer`: its raster
/// and SVG image markers' relative files start from the style file's folder. Only images embedded
/// in the style are read when `embedded_only`; one it names by file is noted, not read
/// ([`qgis::IMAGE_NOT_LISTED`]).
fn read_style_file_with(p: &Value, layer: &str, embedded_only: bool) -> StyleRead {
    let text = qgis_text(p)?;
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let mut report = Report::default();
    let mut read = marker_images(embedded_only.then_some(qgis::IMAGE_NOT_LISTED));
    let style = qgis::read_style(&text, layer, &file_dir(p).unwrap_or_default(), &mut read, &mut report)?;
    // A Cancel that came during the images was noted as a skipped image: the read is cancelled.
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    Ok((style, report))
}

/// A style read ahead: for the layer it was read for, as it was called then.
struct StyleAhead {
    layer: String,
    read: StyleRead,
}

/// The key a style read ahead is taken by (see [`super::reads`]).
fn ahead_key(id: u32) -> String {
    format!("style.importQgis:{id}")
}

/// A QGIS style file found beside a data file and read (`roads.qml` beside `roads.shp`), which Add
/// Data applies to the layers it adds from that file, as QGIS applies it when it opens the file
/// (#882 piece 15). Its notes name the file's base name until they are given each layer's.
pub(crate) struct StyleBeside {
    file: String,
    stem: String,
    read: StyleRead,
}

/// The `.qml` of `path`'s base name beside it (`landuse.tif` → `landuse.qml`), when there is one,
/// as QGIS looks for it. Not for a folder (a File Geodatabase) or an archive of files (a ZIP or
/// KMZ, whose members QGIS would look for inside it), nor for files that are styles or projects
/// themselves.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn style_beside(path: &str) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(path);
    if !takes_style_beside(path) {
        return None;
    }
    let qml = style_path(path);
    (std::fs::metadata(path).is_ok_and(|m| m.is_file()) && std::fs::metadata(&qml).is_ok_and(|m| m.is_file())).then_some(qml)
}

/// Where [`style_beside`] looks for the style of the file at `path`: its base name with `.qml`.
pub(crate) fn style_path(path: &std::path::Path) -> std::path::PathBuf {
    path.with_extension("qml")
}

/// Whether a file of `path`'s kind takes a style beside it ([`style_beside`]): not an archive, a
/// style or a project, whose layers keep their own.
pub(crate) fn takes_style_beside(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| !["zip", "kmz", "qml", "qgs", "qgz", "rgislyr"].contains(&ext.to_ascii_lowercase().as_str()))
}

/// Why a picture a style given with a file's contents names by its file isn't read: that style
/// has no folder, and Add Data from contents reads no files. The picture is reported with
/// [`LossCode::DroppedMarkerPicture`], for the user's own call and every other caller.
const NOT_EMBEDDED: &str = "whose image is a file (a style given with a file's contents reads only images embedded in it)";

/// Whether a QGIS style read for the call running in `s` reads only the images embedded in it:
/// for every caller but the user's own (an Assistant, an agent, a plugin), whatever it was allowed
/// or approved, since a picture the style names by file may be anywhere and isn't among the files
/// its call lists. This covers the import commands and Add Data's style beside a file. Also true
/// under an open guard, which only such callers get, so a read on a thread of its own keeps the rule.
pub(crate) fn style_pictures_embedded_only(s: &Session) -> bool {
    !s.policy_caller_is_user() || rustgis_data::open_guard::current().is_some()
}

/// Reads a style given as text with a file's contents (`"qgisStyleText"`, [`with_style_text`]) for
/// the layer called `layer`: only images embedded in it (`base64:`) are read, within
/// [`MARKER_READ_BYTES`]; one it names by its file is noted, not read.
fn read_style_text(text: &str, layer: &str) -> StyleRead {
    if text.len() > MAX_XML {
        return Err("text is too large for a QGIS project or style".into());
    }
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    let mut embedded_only = marker_images(Some(NOT_EMBEDDED));
    let mut report = Report::default();
    let style = qgis::read_style(text, layer, "", &mut embedded_only, &mut report)?;
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    Ok((style, report))
}

/// Runs Add Data from a file's contents (`add`: `layer.addDataBytes`, `layer.addDataText`), then
/// applies the QGIS style given with it as text (`"qgisStyleText"`, named `"qgisStyleFile"`, else
/// the file's base name with `.qml`) to the layers it added, as Add Data applies a style beside a
/// file (#882 piece 15): the browser gives a `.qml` picked or dropped together with a file of its
/// base name this way, since a picked file has no folder to look in. Within the one command, so
/// one Undo removes both. The style's notes, the notice and the answer's `qgisStyle` are as Add
/// Data's ([`apply_style_beside`]). Read where the command runs: the text is already in memory,
/// bounded as Import QGIS Style's text is, and reads no files, only images embedded in it.
pub(crate) fn with_style_text(s: &mut Session, p: &Value, add: impl FnOnce(&mut Session, &Value) -> CmdResult) -> CmdResult {
    let Some(text) = ps(p, "qgisStyleText") else { return add(s, p) };
    let stem = ps(p, "fileName")
        .and_then(|name| std::path::Path::new(name.trim()).file_stem())
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let file = ps(p, "qgisStyleFile").map(str::trim).filter(|f| !f.is_empty()).map_or_else(|| format!("{stem}.qml"), str::to_string);
    let before: std::collections::HashSet<u32> = s.map().layers.iter().map(|l| l.id).collect();
    let mut result = add(s, p)?;
    let added: Vec<u32> = s.map().layers.iter().map(|l| l.id).filter(|id| !before.contains(id)).collect();
    // A file that added no layer (a table) has nothing to style: said.
    if added.is_empty() {
        let text = crate::notice_text::NoticeText::format(
            "The QGIS style given with the file ({file}) wasn't applied: the file added no layer",
            [("file", file.into())],
        );
        s.notify_text(text, false);
        return Ok(result);
    }
    let read = read_style_text(text, &stem);
    let style = apply_style_beside(s, StyleBeside { file, stem, read }, &added);
    if let Some(answer) = result.as_object_mut() {
        answer.insert("qgisStyle".into(), style);
    }
    super::raster::refresh_file_rgb(s, &mut result);
    Ok(result)
}

/// Reads the style beside `path` ([`style_beside`]), when there is one: with only the images
/// embedded in it when `embedded_only` ([`style_pictures_embedded_only`]), each one it names by
/// file then noted as not read.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_style_beside(path: &str, embedded_only: bool) -> Option<StyleBeside> {
    let qml = style_beside(path)?;
    let stem = std::path::Path::new(path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let file = qml.display().to_string();
    let read = read_style_file_with(&json!({"path": &file}), &stem, embedded_only);
    Some(StyleBeside { file, stem, read })
}

/// The refusal of a style beside a file that the run's guard refused to open
/// ([`rustgis_data::open_guard::check`]): it stops Add Data, saying why, rather than adding the
/// file without its style (#4005). `Ok` for a style read, or one that can't be read otherwise.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn style_refused(beside: &StyleBeside) -> Result<(), String> {
    if beside.read.is_ok() {
        return Ok(());
    }
    rustgis_data::open_guard::check(std::path::Path::new(&beside.file)).map_err(|e| rustgis_data::io_text(&e))
}

/// Applies a style read beside a file ([`read_style_beside`]) to each of `layers`, the layers Add
/// Data made from that file, as Import QGIS Style applies it to one, and says so; one that can't
/// be read is said instead, leaving the layers as they were added. Gives what goes in Add Data's
/// answer: the style file and its notes, layer by layer.
pub(crate) fn apply_style_beside(s: &mut Session, beside: StyleBeside, layers: &[u32]) -> Value {
    let StyleBeside { file, stem, read } = beside;
    let (style, read_report) = match read {
        Ok(read) => read,
        Err(e) => {
            let text = crate::notice_text::NoticeText::format(
                "The QGIS style beside the file ({file}) wasn't applied: {error}",
                [("file", file.clone().into()), ("error", e.clone().into())],
            );
            s.notify_text(text, true);
            return json!({"file": file, "error": e});
        }
    };
    let mut report = Report::default();
    let mut applied = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    for &id in layers {
        let Some(name) = s.map().layer(id).map(|l| l.name.clone()) else { continue };
        // The notes made as it was read name the file's base name: each layer's own name here.
        let mut own = read_report.clone();
        own.rename_layer(&stem, &name);
        // A raster the style doesn't fit is left as it was: its note says so, the notice doesn't
        // name it as styled.
        match apply_style(s, id, &name, &style, &mut own) {
            Ok(true) => applied.push(name),
            Ok(false) => {}
            Err(e) => failed.push((name, e)),
        }
        report.notes.append(&mut own.notes);
    }
    // Said once for all the layers it failed on, with the first reason.
    if let Some((_, error)) = failed.first() {
        let names: Vec<String> = failed.iter().map(|(name, _)| name.clone()).collect();
        let text = crate::notice_text::NoticeText::format(
            "The QGIS style beside the file ({file}) wasn't applied to the layers it added ({count}: {layers}): {error}",
            [
                ("file", file.clone().into()),
                ("count", failed.len().to_string().into()),
                ("layers", super::layer::first_names(&names).into()),
                ("error", error.clone().into()),
            ],
        );
        s.notify_text(text, true);
    }
    if !applied.is_empty() {
        let text = crate::notice_text::NoticeText::format(
            "Applied the QGIS style beside the file ({file}) to {layers}",
            [("file", file.clone().into()), ("layers", super::layer::first_names(&applied).into())],
        );
        s.notify_text(text, false);
    }
    notify_report(s, &report);
    json!({"file": file, "notes": report.notes.iter().map(note_json).collect::<Vec<_>>()})
}

/// What an import read ahead is taken by.
#[cfg(not(target_arch = "wasm32"))]
const IMPORT_AHEAD: &str = "project.importQgis";

/// A project imported on a copy of the session ([`import_ahead`]), for `project.importQgis` to
/// take: what the copy made, or why it stopped, and what it said either way.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ImportAhead {
    result: Result<Imported, String>,
    notices: Vec<crate::Notice>,
    losses: Vec<crate::LossNotice>,
    /// The saved connections when the copy was made: the ones it made are made again here only
    /// while these are as they were.
    connections: Vec<crate::connections::Connection>,
    /// Keeps the logins opened for it pending ([`crate::service_logins::borrow_for`]).
    held: std::sync::Arc<()>,
}

/// What an import on a copy made: its map, its tables, the layer it left active, the saved
/// connections it made (kind, address and name) and its answer.
#[cfg(not(target_arch = "wasm32"))]
struct Imported {
    map: rustgis_map::Map,
    /// What the map is named for: the project's title, or "QGIS project".
    base: String,
    /// The standalone tables it added (data without geometry), in the order it added them.
    tables: Vec<rustgis_data::Dataset>,
    active_layer: Option<u32>,
    /// A tile archive's framing still waiting for its bounds, on the map made.
    style_view: Option<(rustgis_map::TileLayer, rustgis_map::Camera, u64)>,
    made: Vec<(String, String, String)>,
    /// The print layouts it added, their map frames showing its map by its name on the copy.
    layouts: Vec<rustgis_map::layout::Layout>,
    answer: Value,
}

/// A project's import prepared for its run on a copy ([`open_import_logins`]): the request it is
/// for, the project as parsed, what its map is named for, and the logins the copy borrows.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct ImportOpened {
    params: Value,
    parsed: Parsed,
    base: String,
    logins: crate::service_logins::SessionLogins,
    held: std::sync::Arc<()>,
    /// The files its scan read, logged as the import's inputs.
    inputs: Vec<rustgis_data::provenance::Fingerprint>,
}

/// The key a project parsed ahead is given to the copy's import under ([`import_project`]).
#[cfg(not(target_arch = "wasm32"))]
const PARSED: &str = "project.importQgis/parsed";

/// A project read and parsed for its import before the import starts ([`scan`]), on a thread of
/// its own in the desktop app: with the web addresses its layers name, whose logins are opened
/// before the import is approved ([`open_import_logins`]).
#[cfg(not(target_arch = "wasm32"))]
pub struct ImportScan {
    params: Value,
    parsed: Parsed,
    addresses: Vec<String>,
    /// The files read for it, for the processing log ([`super::reads::scan_import`]).
    inputs: Vec<rustgis_data::provenance::Fingerprint>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ImportScan {
    pub(crate) fn with_inputs(mut self, inputs: Vec<rustgis_data::provenance::Fingerprint>) -> Self {
        self.inputs = inputs;
        self
    }
}

/// Reads and parses the project an import of `p` imports, and finds the web addresses its layers
/// name: the import's first part, which the desktop app runs on a thread of its own, with Cancel,
/// before it opens their logins and starts the import ([`super::reads::scan_import`]). Only the
/// native UI calls this scan, so its project belongs to the user's own dispatch. One read of the
/// file and one parse, its markers' images read between them looking at Cancel; the import then
/// reads its layers from the project as parsed here, without parsing it again.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn scan(p: &Value) -> Result<ImportScan, String> {
    let parsed = parse(p, false)?;
    let addresses = parsed.project.layers.iter().filter_map(|l| web_address(&l.source)).map(str::to_string).collect();
    Ok(ImportScan { params: p.clone(), parsed, addresses, inputs: Vec::new() })
}

/// Opens, for an import about to run on a copy ([`import_ahead`]), the login of each web address
/// the project's layers name, as a request to it would open it (a saved login read, a choice of
/// connection asked for): before the read records the session's accounts, which an import that
/// opened one later would find changed when it lands. `None` for a project that doesn't read: the
/// import, run here, says why.
///
/// It takes the project scanned for `p` on a thread of its own ([`scan`]; the desktop app's
/// way), which leaves it nothing to read. A caller that scanned none (a test) is scanned here,
/// on the thread that asks.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn open_import_logins(s: &mut Session, p: &Value) -> Option<ImportOpened> {
    let scanned = s.import_scanned.take().filter(|scan| scan.params == *p);
    let ImportScan { parsed, addresses, inputs, .. } = match scanned {
        Some(scan) => scan,
        None => scan(p).ok()?,
    };
    let (logins, held) = crate::service_logins::borrow_for(s, addresses.iter().map(String::as_str));
    let base = map_name(&parsed.project).to_string();
    Some(ImportOpened { params: p.clone(), parsed, base, logins, held, inputs })
}

/// What an imported project's map is named for: its title, or "QGIS project".
fn map_name(project: &qgis::Project) -> &str {
    if project.title.is_empty() { "QGIS project" } else { project.title.as_str() }
}

/// The import `project.importQgis` makes in the desktop app, on a copy of the session on a
/// thread of its own, with progress and Cancel: the map it makes, its layers read from their files
/// and services, is taken by the command, which adds it as a map of this session's
/// ([`land_import`]); a cancelled or failed one leaves the session as it was. The logins its
/// services need were opened before ([`open_import_logins`]); the copy borrows them and opens none
/// of its own ([`crate::service_logins::borrow_for`]). Only for the user's own dispatch
/// (`native`): anything else runs the import as it always has, and so does a project that
/// couldn't be read, to say why.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn import_ahead(s: &mut Session, p: &Value, native: bool) -> Option<super::reads::ReadWork> {
    // Opened for this very request before its accounts were recorded ([`open_import_logins`]).
    let mut opened = s.import_opened.take().filter(|o| native && o.params == *p)?;
    Some(import_worker(s, std::mem::take(&mut opened.params), Some(opened)))
}

/// ArcGIS file layers do not need logins. Read their document inside the worker.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn import_worker(s: &mut Session, q: Value, opened: Option<ImportOpened>) -> super::reads::ReadWork {
    let (command, label, logins, held, prepared) = match opened {
        Some(ImportOpened { parsed, logins, base, held, inputs, .. }) => {
            (IMPORT_AHEAD, "Import QGIS Project", logins, held, Some((parsed, base, inputs)))
        }
        None => {
            (super::arcgis_pro::ID, super::arcgis_pro::LABEL, crate::service_logins::SessionLogins::new(), std::sync::Arc::new(()), None)
        }
    };
    let selections: Vec<(String, String)> =
        s.database_logins.web_selections().into_iter().map(|(origin, id)| (origin.to_string(), id.to_string())).collect();
    let (project, connections, extensions) = (s.project.clone(), s.connections.clone(), s.extensions().clone());
    let (view_size, active_layer, opened) = (s.view_size, s.active_layer, s.opened);
    // The desktop's own settings, so what the copy adds is what an import here adds.
    let (in_place_wait, raster_defaults, grids, auto_cache) =
        (s.in_place_wait, s.raster_defaults.clone(), s.offers_grid_downloads, s.auto_cache);
    let readers = s.undo_memory.readers();
    // Rows the copy shares stay counted while it holds them, should this session let them go.
    let retained = readers.retain(crate::undo_memory::allocations(&project));
    // What it asks of servers and files goes in this session's Diagnostics, as when it runs here.
    let requests = s.diagnostics.capture();
    super::reads::ahead(label, command.into(), move || {
        // Held until the copy, made after it, is gone.
        let _retained = retained;
        let before = connections.connections.clone();
        let mut copy = Session::new(project);
        copy.requests_into = Some(requests);
        copy.set_extensions(extensions);
        copy.connections = connections;
        copy.web_logins = logins;
        for (origin, id) in &selections {
            copy.database_logins.select(crate::connections::WEB, origin, id);
        }
        (copy.view_size, copy.active_layer, copy.opened) = (view_size, active_layer, opened);
        (copy.in_place_wait, copy.raster_defaults, copy.offers_grid_downloads, copy.auto_cache) =
            (in_place_wait, raster_defaults, grids, auto_cache);
        // The copy shares this session's rows, which this session already counts (#2431).
        copy.undo_memory.memory = None;
        copy.undo_memory.use_readers(readers);
        copy.sync_policy_generation();
        let maps = copy.project.maps.len();
        let tables: Vec<u32> = copy.project.tables.iter().map(|t| t.id).collect();
        let layouts = copy.project.layouts.len();
        // The copy imports the project as parsed already, reading nothing of it again: the files
        // read for it are its inputs too.
        let parsed = match prepared {
            Some((parsed, base, inputs)) => {
                rustgis_data::provenance::record(inputs);
                Ok((parsed, base))
            }
            None => super::arcgis_pro::parse(&q).map(|p| {
                let base = p.project.title.clone();
                (p, base)
            }),
        };
        let result = parsed.and_then(|(parsed, base)| {
            let answer = super::reads::taking(&mut copy, PARSED, parsed, |copy| copy.run(command, &q))?;
            // The map it made, the last: one more than the copy had.
            if copy.project.maps.len() != maps + 1 {
                return Err("the import made no map".to_string());
            }
            let map = copy.project.maps.pop().ok_or("the import made no map")?;
            let made = copy
                .connections
                .connections
                .iter()
                .filter(|c| !before.iter().any(|b| b.id == c.id))
                .map(|c| (c.kind.clone(), c.address.clone(), c.name.clone()))
                .collect();
            let added = copy.project.tables.iter().filter(|t| !tables.contains(&t.id)).map(|t| t.dataset.clone()).collect();
            let style_view = copy.style_view.take().filter(|(_, _, on)| *on == map.instance_id());
            let layouts = copy.project.layouts.split_off(layouts.min(copy.project.layouts.len()));
            Ok(Imported { map, base: base.clone(), tables: added, active_layer: copy.active_layer, style_view, made, layouts, answer })
        });
        let losses = std::mem::take(&mut copy.loss_notices);
        ImportAhead { result, notices: copy.take_said(crate::notice_text::NoticeText::term(label)), losses, connections: before, held }
    })
}

/// A web address a project layer's source names, which a login may be needed for.
#[cfg(not(target_arch = "wasm32"))]
fn web_address(source: &Source) -> Option<&str> {
    match source {
        Source::Wms { url, .. }
        | Source::Wfs { url, .. }
        | Source::ArcGis { url, .. }
        | Source::Wcs { url, .. }
        | Source::Xyz { url, .. } => Some(url),
        Source::Archive { path, .. } | Source::File { path, .. } | Source::Csv { path, .. } => Some(path).filter(|p| p.contains("://")),
        _ => None,
    }
    .map(String::as_str)
}

/// Takes a project imported on a copy ([`import_ahead`]): says what the copy said, makes the saved
/// connections it made (while the saved ones are as they were when it started; otherwise it is
/// refused, to be imported again), and adds its map as the active map, as `map.new` adds one.
#[cfg(not(target_arch = "wasm32"))]
fn land_import(s: &mut Session, ahead: ImportAhead) -> CmdResult {
    let say = |s: &mut Session, losses: Vec<crate::LossNotice>, notices: Vec<crate::Notice>| {
        for loss in losses {
            s.notify_counted(loss.code, loss.template, loss.count);
        }
        for notice in notices {
            s.relay_notice(notice);
        }
    };
    let imported = match ahead.result {
        Ok(imported) => imported,
        Err(e) => {
            say(s, ahead.losses, ahead.notices);
            return Err(e);
        }
    };
    // (Refused, it says nothing of an import that added nothing.)
    if s.connections.connections != ahead.connections && !imported.made.is_empty() {
        return Err("the saved connections changed while the QGIS project was read: import it again".into());
    }
    // Each tried first on a copy of the saved connections, so that none is saved unless all are,
    // with the names the import gave them.
    let changed = || "the saved connections changed while the QGIS project was read: import it again".to_string();
    let mut trial = s.connections.clone();
    for (kind, address, name) in &imported.made {
        let c = crate::connections::Connection { kind: kind.clone(), address: address.clone(), ..Default::default() };
        if trial.add(c, false)?.0.name != *name {
            return Err(changed());
        }
    }
    let saved = s.connections.clone();
    for (kind, address, name) in &imported.made {
        let made = match s.run_part("connection.new", &json!({"kind": kind, "address": address})) {
            Ok(made) if made.get("name").and_then(Value::as_str) == Some(name.as_str()) => Ok(()),
            Ok(_) => Err(changed()),
            Err(e) => Err(e),
        };
        if let Err(e) = made {
            s.connections = saved;
            return Err(e);
        }
    }
    say(s, ahead.losses, ahead.notices);
    for table in imported.tables {
        s.project.add_table(table);
    }
    let mut map = imported.map;
    let copied_name = map.name.clone();
    // Named as `map.new` names one here: for the project, unless a map has that name.
    let mut name = imported.base.clone();
    let mut i = 1;
    while s.project.maps.iter().any(|m| m.name.eq_ignore_ascii_case(&name)) {
        i += 1;
        name = format!("{}{i}", imported.base);
    }
    map.name.clone_from(&name);
    s.project.maps.push(map);
    s.project.active_map = s.project.maps.len() - 1;
    s.active_layer = imported.active_layer;
    s.table_layer = None;
    if imported.style_view.is_some() {
        s.style_view = imported.style_view;
    }
    // The logins opened for it are this session's now: they rebind the layers already using them.
    crate::service_logins::release_held(s, &ahead.held);
    let mut answer = imported.answer;
    answer["map"] = json!(name);
    // Its layouts, named as the QGIS pages (numbered here, against this project's layouts), their
    // frames showing the map by its name here.
    let mut layouts = Vec::new();
    let (mut too_many, mut cut_names, mut past_box) = (0usize, 0usize, 0usize);
    for mut layout in imported.layouts {
        if s.project.layouts.len() >= crate::project::MAX_LAYOUTS {
            too_many += 1;
            continue;
        }
        let (named, cut) = layout_named(&layout.name, |n| s.project.layouts.iter().any(|l| l.name.eq_ignore_ascii_case(n)));
        layout.name = named;
        cut_names += usize::from(cut);
        for e in &mut layout.elements {
            if let rustgis_map::layout::ElementKind::MapFrame { map: m, .. } = &mut e.kind
                && m.eq_ignore_ascii_case(&copied_name)
            {
                m.clone_from(&name);
            }
        }
        // Counted here, on the layouts that land, its frames now showing the map by its name here.
        past_box += bars_past_box(s, &layout);
        layouts.push(layout.name.clone());
        s.project.layouts.push(layout);
    }
    if past_box > 0 {
        s.notify(
            format!(
                "{past_box} of the QGIS project's scale bars drawn past their boxes' right edges: their kept divisions need wider boxes"
            ),
            false,
        );
        let mut past = Report::default();
        past.approximated("", bars_past_box_note(past_box));
        if let Some(notes) = answer.get_mut("notes").and_then(Value::as_array_mut) {
            notes.extend(past.notes.iter().map(note_json));
        }
    }
    if too_many > 0 {
        let said =
            format!("{too_many} of the QGIS project's print layouts left out: a project holds at most {}", crate::project::MAX_LAYOUTS);
        // The import is usable: what fitted landed, as its other losses are said.
        s.notify(said, false);
        // In the answer's notes too, as the import's own are.
        let mut left = Report::default();
        left.skipped("", format!("its print layouts past the {} a project holds ({too_many})", crate::project::MAX_LAYOUTS));
        if let Some(notes) = answer.get_mut("notes").and_then(Value::as_array_mut) {
            notes.extend(left.notes.iter().map(note_json));
        }
    }
    if cut_names > 0 {
        s.notify(format!("{cut_names} of the QGIS project's print layout names cut to fit the number telling them apart"), false);
        let mut cut = Report::default();
        cut.approximated("", names_cut(cut_names));
        if let Some(notes) = answer.get_mut("notes").and_then(Value::as_array_mut) {
            notes.extend(cut.notes.iter().map(note_json));
        }
    }
    // The copy's names, or none where none came in here.
    if layouts.is_empty() {
        if let Some(a) = answer.as_object_mut() {
            a.remove("layouts");
        }
    } else {
        answer["layouts"] = json!(layouts);
    }
    Ok(answer)
}

/// The read `style.importQgis` makes before it runs in the desktop app: on a thread of its own, with
/// Cancel. A request that is wrong gives nothing, or its error: the command says why. It holds a
/// copy of the command's own `text` or `data` (at most [`MAX_XML`] bytes or their base64) while it
/// reads, none of the layer's. The caller's embedded-only rule is captured before the work moves
/// to its thread.
pub(crate) fn style_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let id = s.layer_id(p).ok()?;
    let layer = s.map().layer(id)?.name.clone();
    let p = p.clone();
    let embedded_only = style_pictures_embedded_only(s);
    Some(super::reads::ahead("Import QGIS Style", ahead_key(id), move || StyleAhead {
        read: read_style_file_with(&p, &layer, embedded_only),
        layer,
    }))
}

/// `style.exportQgis`: a feature layer's look written as a QGIS layer style (`.qml`), saying
/// what the style couldn't hold, each with its loss code (#882 piece 14a). It runs on the thread
/// that runs it, without Cancel: its work is one pass over the renderer's classes (not the
/// layer's features), stopped at the room it may take and at the 64 MiB ([`MAX_XML`]) a style is
/// read back at, so it is as short as writing a style file (`style.save`).
fn export_style(s: &mut Session, p: &Value) -> CmdResult {
    super::exports::file_command(s, "style.exportQgis", p, |s, out| {
        let (_, bytes, notes) = style_file(s, p, out)?;
        let listed: Vec<Value> = notes.iter().map(|n| json!({"text": n.text, "loss": n.loss.map(|c| c.spec().id)})).collect();
        Ok(super::exports::Made { notes, ..super::exports::Made::new(bytes, json!({"path": out.path, "notes": listed})) })
    })
}

/// The layer `p` names, its look as a QGIS layer style: its name, the file, and what the style
/// couldn't hold, each note after the layer's name. For `style.exportQgis` and Save As's
/// `qgisStyle` item; stopped as soon as it passes `out`'s room.
pub(crate) fn style_file(
    s: &Session,
    p: &Value,
    out: super::exports::Output<'_>,
) -> Result<(String, Vec<u8>, rustgis_data::loss::Notes), String> {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    // Past MAX_XML, Import QGIS Style (this reader) wouldn't read it back.
    let written = qgis::write_style_within(layer, out.most().min(MAX_XML))?.ok_or_else(|| {
        if out.most() < MAX_XML {
            out.refusal()
        } else {
            format!("the style would be larger than the {} MiB a QGIS style may be read at", MAX_XML >> 20)
        }
    })?;
    let notes = written.notes.prefixed(&rustgis_data::loss::shown(&layer.name));
    Ok((layer.name.clone(), written.text.into_bytes(), notes))
}

/// Imports a QGIS style onto a layer. For every caller but the user's own, only marker pictures
/// embedded in the style are read ([`style_pictures_embedded_only`]). Its reads are made before it
/// runs where the app can make them on a thread of its own ([`super::reads`]: the desktop app, with Cancel, no progress count;
/// the style is applied only when they are done, so a cancelled import leaves the layer as it was);
/// run anywhere else (the command line, a script, the browser) it reads here, on the thread that
/// runs it. Its work is bounded by the style: one file of at most [`MAX_FILE`] bytes, its XML
/// parsed within [`MAX_XML`], and its raster image and SVG markers' images within [`MARKER_READ_BYTES`],
/// each file read once and decoded once to check it (see [`marker_images`] and [`marker_image`]).
/// Cancel is looked at before each image: the file's one read and the XML's one parse don't.
fn import_style(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let name = s.map().layer(id).map(|l| l.name.clone()).ok_or("no such layer")?;
    // The name is the only layer input `read_style` uses, so a style read for another name is read again by the user.
    let embedded_only = style_pictures_embedded_only(s);
    let (style, mut report) = match super::reads::take::<StyleAhead>(s, &ahead_key(id)) {
        Some(a) if a.layer == name => a.read?,
        Some(_) => return Err("the layer was renamed while its style was read: import it again".into()),
        None => read_style_file_with(p, &name, embedded_only)?,
    };
    let binned = |s: &Session| s.map().layer(id).is_some_and(rustgis_map::Layer::bins_points);
    let before = binned(s);
    apply_style(s, id, &name, &style, &mut report)?;
    notify_report(s, &report);
    // A style that turns the points into a heat map hides what legends keep for the classes, as
    // `layer.aggregation` does (#6580).
    if !before {
        super::layout::bar_settings_notice(s, id);
    }
    Ok(json!({"notes": report.notes.iter().map(note_json).collect::<Vec<_>>()}))
}

/// Applies a QGIS style read for the layer `id` (called `name`), noting in `report` what it
/// couldn't carry over to that layer: a raster's colouring onto a raster, symbols, labels and
/// the rest onto a feature layer, each layer's opacity and scale range onto either.
fn apply_style(s: &mut Session, id: u32, name: &str, style: &qgis::Style, report: &mut Report) -> Result<bool, String> {
    let applied = apply_style_to(s, id, name, style, report);
    // Marker-picture losses are provisional until the destination is known. A raster never takes
    // feature symbols, a graphics layer keeps each graphic's own and a failed apply takes nothing,
    // so none of them lost the parsed pictures.
    let graphics = s.map().layer(id).is_some_and(|l| l.graphics);
    if !matches!(applied, Ok(true)) || graphics || !feature_layer(s, Some(id)) {
        style.not_pictured(name, report);
    }
    // A 2.5D renderer's notes on how the layer is raised stand only for a layer that was raised.
    if !raised(s, Some(id)) {
        style.left_flat(name, feature_layer(s, Some(id)), report);
    }
    if !heated(s, Some(id)) {
        style.not_heated(name, report);
    } else {
        heat_hides_diagram(s, Some(id), name, report);
    }
    if !grouped(s, Some(id)) {
        style.not_grouped(name, report);
    }
    applied
}

/// A layer drawn as a heat map shows no diagram, where QGIS draws its diagrams over the heat map:
/// noted.
fn heat_hides_diagram(s: &Session, id: Option<u32>, name: &str, report: &mut Report) {
    if id.and_then(|id| s.map().layer(id)).is_some_and(|l| super::diagram::hidden_text(l).is_some()) {
        report.approximated(name, "its diagrams, which RustGIS doesn't draw over a heat map");
    }
}

/// A raster draws as it did: an inverted polygon or merged feature renderer (or the two nested)
/// in its style is said, as on a layer of points. (One around a renderer that draws nothing is
/// said already, as it is read.) So is its features' blending mode.
fn raster_wrappers(style: &qgis::Style, name: &str, report: &mut Report) {
    unblended_features(style, name, report);
    let around = style.renderer.is_some();
    if (style.inverted && around) || style.inverted_around_merged {
        report.lost(
            name,
            NoteKind::Approximated,
            LossCode::ApproximatedPolygonsInverted,
            "its inverted polygon renderer, which fills only around polygons",
        );
    }
    if style.merged && around {
        report.lost(
            name,
            NoteKind::Approximated,
            LossCode::ApproximatedMergedFeatures,
            "its merged feature renderer, which merges only lines and polygons",
        );
    }
}

/// Says a style's features' blending mode where there are no features to blend: on a raster or on
/// tiles.
fn unblended_features(style: &qgis::Style, name: &str, report: &mut Report) {
    if style.feature_blend.is_some_and(|b| !b.is_normal()) {
        report.lost(
            name,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "its features' blending mode, which blends only a feature layer's features",
        );
    }
}

/// [`apply_style`], before the 2.5D notes are settled.
fn apply_style_to(s: &mut Session, id: u32, name: &str, style: &qgis::Style, report: &mut Report) -> Result<bool, String> {
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    if l.raster.is_some() {
        // A style that doesn't fit leaves the raster as it was, its opacity and scale range too.
        if let Some(why) = l.raster.as_ref().and_then(|r| style.raster_misfit(r)) {
            report.skipped(name, why);
            return Ok(false);
        } else {
            // Pixels still on their way (a remote raster) can't be checked: the style is applied,
            // and a band it reads that the file hasn't is drawn from the file's last band.
            if style.raster.is_some() && l.raster.as_ref().is_some_and(|r| r.drawing_grid().is_none()) {
                report.approximated(
                    name,
                    "its raster colouring, applied before the raster's bands could be checked (a band the file hasn't is drawn from its last)",
                );
            }
            if style.heat.is_some() {
                report.lost(
                    name,
                    NoteKind::Approximated,
                    LossCode::ApproximatedQgisImport,
                    "its heat map renderer, which draws only points",
                );
            } else if let Some(what) = style.grouping_renderer() {
                report.lost(
                    name,
                    NoteKind::Approximated,
                    LossCode::ApproximatedQgisImport,
                    format!("its {what} renderer, which groups only points"),
                );
            } else if style.raster.is_none() && style.renderer.is_some() {
                report.skipped(
                    name,
                    "a feature layer's symbols and labels, which a raster hasn't (only its opacity and scale range are taken)",
                );
            }
            raster_wrappers(style, name, report);
            style.apply(l);
        }
    } else {
        if style.raster.is_some() && style.renderer.is_none() {
            report.skipped(name, "a raster's colouring, which a feature layer hasn't (only its opacity and scale range are taken)");
        }
        // Its symbols' own fills are drawn, as with Apply Style; a style without symbols leaves
        // No Fill on.
        let no_fill_dropped = style.renderer.as_ref().and_then(|_| super::layer::end_no_fill_for_new_renderer(l));
        // How the layer drew its points, which the style's own of the same kind may replace
        // (said after `check_heat`).
        let before = l.aggregation.clone();
        let merge_before = (l.merged, l.inverted);
        // Its renderer, or its own heat map, clusters or displacement, takes the place of the
        // layer's, as in QGIS: said.
        if let Some(text) = style.replaced_effect(l) {
            report.approximated(name, text);
        }
        style.apply(l);
        check_fields(l, name, &style.rules, style.categories_by.as_ref(), &style.bool_classes, report);
        if style.diagram.is_some() {
            style.check_diagram_fields(l, name, report);
        }
        style.check_extrusion(l, name, report);
        style.check_heat(l, name, report);
        style.check_grouping(l, name, report);
        style.check_merged(l, name, report);
        style.check_line_gradients(l, name, report);
        if let Some(text) = style.own_merge_replaced(merge_before, l) {
            report.approximated(name, text);
        }
        // The layer's own settings of the same kind, replaced by the style's where they differ:
        // said.
        if let Some(text) = style.own_effect_replaced(before.as_ref(), l) {
            report.approximated(name, text);
        }
        // Bound: the layer shows the slider's window at once (nothing changes while it is off).
        if bind_time(l, name, style.time.as_deref(), report) {
            s.map_mut().apply_time();
        }
        // Last: `l` borrows `s`, so the notice waits until the layer's last use.
        super::layer::notify_no_fill_dropped(s, no_fill_dropped);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Picture losses parsed for a project layer belong only to that layer, even when another
    /// layer has its name. A feature layer uses its circle approximation; layers that use no
    /// feature symbols take their provisional losses back.
    #[test]
    fn a_projects_picture_losses_stay_with_the_same_named_layer_that_uses_them() {
        let marker = r#"<renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0"><layer class="SvgMarker"><Option type="Map"><Option name="name" value="/no/such/marker.svg"/></Option></layer></symbol></symbols></renderer-v2>"#;
        let qgs = format!(
            r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs>
            <layer-tree-group><layer-tree-group checked="Qt::Checked" groupLayer="places-group" name="Places"/></layer-tree-group>
            <projectlayers>
            <maplayer type="vector" geometry="Point"><id>shown</id><layername>Places</layername><datasource>Point</datasource><provider>memory</provider>{marker}</maplayer>
            <maplayer type="vector"><id>left-out</id><layername>Places</layername><datasource>anything</datasource><provider>not-supported</provider>{marker}</maplayer>
            <maplayer type="raster"><id>tiles</id><layername>Places</layername><datasource>type=xyz&amp;url=https://tiles.example/%7Bz%7D/%7Bx%7D/%7By%7D.png</datasource><provider>wms</provider>{marker}</maplayer>
            <maplayer type="annotation"><id>notes</id><layername>Places</layername>{marker}<items><item type="pointtext" text="note" x="1" y="2"/></items></maplayer>
            <maplayer type="group"><id>places-group</id><layername>Places</layername>{marker}</maplayer>
            </projectlayers>
            <main-annotation-layer>{marker}<items><item type="pointtext" text="main note" x="3" y="4"/></items></main-annotation-layer>
            </qgis>"#
        );
        let mut s = Session::new(crate::Project::default());
        let answer = import_project(&mut s, &json!({"text": qgs})).unwrap();
        let code = LossCode::DroppedMarkerPicture.spec().id;
        let picture: Vec<_> = answer["notes"].as_array().unwrap().iter().filter(|note| note["loss"] == code).collect();
        assert_eq!(picture.len(), 1, "{answer}");
        assert_eq!(picture[0]["count"], 1, "{answer}");
        assert_eq!(answer["layers"], json!(["Places", "Places", "Places (2)", "Annotations"]));
        assert_eq!(s.map().layers.iter().filter(|l| l.graphics).count(), 2, "both annotation layers come in");
        assert!(s.map().groups.iter().any(|g| g.name == "Places"), "the group comes in");
        assert_eq!(s.losses_given().iter().filter(|(loss, _)| *loss == LossCode::DroppedMarkerPicture).count(), 1);
    }

    /// A style beside a file of many tables names the first few layers in its notice and counts
    /// the rest.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_style_notice_names_a_few_layers_and_counts_the_rest() {
        let names: Vec<String> = (1..=7).map(|i| format!("t{i}")).collect();
        let first_names = crate::cmd::layer::first_names;
        assert_eq!(first_names(&names[..2]), "t1, t2");
        assert_eq!(first_names(&names[..5]), "t1, t2, t3, t4, t5");
        assert_eq!(first_names(&names), "t1, t2, t3, t4, t5 and 2 more");
    }

    /// An XYZ layer whose zmin is above its zmax, or above the default top level with no zmax, is
    /// kept at one level and said with a loss code, not lost to map.addTiles's refusal of a range
    /// that draws nothing.
    #[test]
    fn an_xyz_zmin_above_its_zmax_or_the_default_top_level_keeps_the_layer() {
        let url = "https://e.org/{z}/{x}/{y}.pbf";
        // Placeholders written %7Bz%7D, read as {z} as map.addTiles reads them.
        let encoded = "https://e.org/%7Bz%7D/%7Bx%7D/%7By%7D.pbf";
        for (url, vector, zmin, zmax, kept, said) in [
            (url, true, 16, None, (16, 16), Some("with no zmax")),
            (url, false, 20, None, (20, 20), Some("with no zmax")),
            (url, false, 15, Some(10), (10, 10), Some("above its zmax 10")),
            (encoded, true, 16, Some(15), (15, 15), Some("above its zmax 15")),
            // Past the deepest level: kept at it, said once with the level drawn.
            (url, false, 30, None, (24, 24), Some("drawn at level 24 only")),
            (url, false, 40, Some(30), (24, 24), Some("drawn at level 24 only")),
            (url, true, 12, None, (12, 14), None),
            // Not a web address: its placeholders aren't decoded, so map.addTiles ignores the
            // range (and says so itself); nothing said here of a level it didn't take.
            ("s3://b/%7Bz%7D/%7Bx%7D/%7By%7D.pbf", true, 16, Some(15), (0, 14), None),
        ] {
            let layer = qgis::ProjectLayer {
                id: "l".into(),
                name: "deep".into(),
                provider: "wms".into(),
                source: qgis::Source::Xyz { url: url.into(), zmin: Some(zmin), zmax, vector, style: None },
                crs: None,
                crs_authid: None,
                crs_error: None,
                crs_notes: Vec::new(),
                kind: if vector { "vector" } else { "raster" }.into(),
                vector: false,
                visible: true,
                group: None,
                checked: true,
                definition_query: None,
                style: qgis::Style::default(),
                annotations: Vec::new(),
            };
            let mut s = Session::new(crate::Project::default());
            let (mut tile, mut connections, mut tables, mut report) = (None, 0, 0, Report::default());
            add_layer(&mut s, &layer, false, None, &mut tile, &mut connections, &mut tables, &mut report).unwrap();
            let t = s.map().tiles.first().unwrap();
            assert_eq!((t.min_zoom, t.max_zoom), kept, "{vector} {zmin}");
            // A loss with its code, so --strict sees it; nothing said for a range kept as given.
            let notes: Vec<_> = report.notes.iter().filter(|n| n.text.contains("zmin")).collect();
            match said {
                Some(words) => assert!(
                    notes.len() == 1 && notes[0].text.contains(words) && notes[0].loss == Some(LossCode::ChangedRepaired),
                    "{vector} {zmin}: {:?}",
                    report.notes
                ),
                None => assert!(notes.is_empty(), "{vector} {zmin}: {:?}", report.notes),
            }
        }
    }

    /// A heat map style on a layer drawn as tiles isn't drawn: said where the layer is added.
    #[test]
    fn a_heat_map_on_a_tile_layer_is_said() {
        let layer = qgis::ProjectLayer {
            id: "l".into(),
            name: "spots".into(),
            provider: "wms".into(),
            source: qgis::Source::Xyz { url: "https://e.org/{z}/{x}/{y}.png".into(), zmin: None, zmax: None, vector: false, style: None },
            crs: None,
            crs_authid: None,
            crs_error: None,
            crs_notes: Vec::new(),
            kind: "raster".into(),
            vector: false,
            visible: true,
            group: None,
            checked: true,
            definition_query: None,
            style: qgis::Style { heat: Some(rustgis_map::effects::HeatMap::default()), ..Default::default() },
            annotations: Vec::new(),
        };
        let mut s = Session::new(crate::Project::default());
        let (mut tile, mut connections, mut tables, mut report) = (None, 0, 0, Report::default());
        add_layer(&mut s, &layer, false, None, &mut tile, &mut connections, &mut tables, &mut report).unwrap();
        assert!(tile.is_some());
        assert!(
            report.notes.iter().any(|n| n.text == "its heat map renderer: the layer is drawn as tiles, which take none"
                && n.loss == Some(LossCode::ApproximatedQgisImport)),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn a_numbered_layout_name_stays_within_a_name() {
        // A page's number too long to keep: the name numbered as any, within a name's characters.
        let name = format!("x (page {})", "9".repeat(191));
        let (named, cut) = layout_named(&name, |n| n == name);
        assert!(named.chars().count() == super::super::MAX_NAME && named.starts_with("x (page") && named.ends_with(" 2"), "{named}");
        assert!(cut);
        let (named, cut) = layout_named("Plan (page 2)", |n| n == "Plan (page 2)");
        assert_eq!((named.as_str(), cut), ("Plan (page 2) 2", false));
    }

    /// A layout picture read is held by its element, not kept again for the import: each use
    /// reads and counts its own; a failure is kept, not read again.
    #[test]
    fn layout_pictures_keep_no_second_copy() {
        let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data/picture.png");
        let png = png.display().to_string();
        let mut pictures = Pictures::default();
        let first = layout_picture(&mut pictures, &png, None).unwrap().unwrap();
        assert!(pictures.read.is_empty());
        assert_eq!(pictures.bytes, first.len());
        layout_picture(&mut pictures, &png, None).unwrap().unwrap();
        assert_eq!(pictures.bytes, 2 * first.len());
        let missing = "/no/such/picture.png";
        assert!(layout_picture(&mut pictures, missing, None).unwrap().is_err());
        assert!(pictures.read.get(missing).is_some_and(Result::is_err));
    }

    /// Pictures that don't read are bounded too: past the budget of failed reads, the next
    /// distinct file isn't read, and that is said.
    #[test]
    fn failed_picture_reads_are_bounded() {
        let dir = std::env::temp_dir().join(format!("rustgis-failed-pictures-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut pictures = Pictures::default();
        let mut project = qgis::Project::default();
        let mut layout = rustgis_map::layout::Layout::new("P".to_string(), 210.0, 297.0);
        let mut list = Vec::new();
        for i in 0..4 {
            let path = dir.join(format!("bad{i}.png"));
            std::fs::write(&path, vec![b'x'; 600]).unwrap();
            let element =
                layout.add(format!("Picture {i}"), (1.0, 1.0, 5.0, 5.0), rustgis_map::layout::ElementKind::picture(String::new(), None));
            list.push(qgis::LayoutPicture { element, source: path.display().to_string(), notes: Vec::new() });
        }
        project.layouts.push(qgis::ProjectLayout { layout, frames: Vec::new(), pictures: list, tables: Vec::new(), series: None });
        let mut s = Session::new(crate::Project::default());
        let mut report = Report::default();
        add_layouts(&mut s, &mut project, None, &[], &mut pictures, &mut report, true).unwrap();
        std::fs::remove_dir_all(&dir).ok();
        // 600 bytes each: two are read (1,200 bytes, past the 1 KiB of tests), two aren't.
        assert_eq!(pictures.failed, 1200);
        assert_eq!(pictures.untried, 2);
        let said = |part: &str| report.notes.iter().any(|n| n.text.contains(part));
        assert!(said("that don't read an import tries (2)"), "{:?}", report.notes);
        assert!(said("pictures that don't read (2;"), "{:?}", report.notes);
    }

    /// An inline picture is read from its own text, never kept in the caches; one past the budget
    /// isn't read.
    #[test]
    fn inline_layout_pictures_are_never_cached() {
        use base64::Engine as _;
        let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data/picture.png");
        let inline = format!("base64:{}", base64::engine::general_purpose::STANDARD.encode(std::fs::read(png).unwrap()));
        let mut pictures = Pictures::default();
        assert!(layout_picture(&mut pictures, &inline, None).unwrap().is_ok());
        assert!(pictures.read.is_empty() && pictures.over.is_empty());
        let big = format!("base64:{}", "A".repeat(MAX_PICTURE_BYTES + 4));
        assert!(layout_picture(&mut pictures, &big, None).is_none());
        assert!(pictures.read.is_empty() && pictures.over.is_empty());
    }

    /// A picture's notes are said only when it comes in: a turned picture whose file doesn't read
    /// is left out and says nothing else; one that reads says it. A refused picture's note names
    /// its file, not its folder.
    #[test]
    fn a_pictures_notes_are_said_only_when_it_comes_in() {
        let png = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/data/picture.png");
        let turned = "pictures whose image is turned inside their box, drawn upright";
        for (source, comes_in) in [(png.display().to_string(), true), ("/home/someone/no/such/x.png".to_string(), false)] {
            let mut layout = rustgis_map::layout::Layout::new("P".to_string(), 210.0, 297.0);
            let element =
                layout.add("Picture".to_string(), (1.0, 1.0, 5.0, 5.0), rustgis_map::layout::ElementKind::picture(String::new(), None));
            let mut project = qgis::Project::default();
            project.layouts.push(qgis::ProjectLayout {
                layout,
                frames: Vec::new(),
                pictures: vec![qgis::LayoutPicture { element, source, notes: vec![turned] }],
                tables: Vec::new(),
                series: None,
            });
            let mut s = Session::new(crate::Project::default());
            let mut report = Report::default();
            add_layouts(&mut s, &mut project, None, &[], &mut Pictures::default(), &mut report, true).unwrap();
            let said = |part: &str| report.notes.iter().any(|n| n.text.contains(part));
            assert_eq!(said(&format!("{turned} (1)")), comes_in, "{:?}", report.notes);
            assert!(!said("someone"), "{:?}", report.notes);
            assert_eq!(said("x.png: "), !comes_in, "{:?}", report.notes);
        }
    }

    /// On a copy of a full project, the layouts are made anyway (bounded by what a project
    /// holds): the project they land in is counted at landing.
    #[test]
    fn layouts_made_on_a_full_copy_wait_for_landing() {
        let mut project = crate::Project::default();
        for i in 0..crate::project::MAX_LAYOUTS {
            project.layouts.push(rustgis_map::layout::Layout::new(format!("L{i}"), 210.0, 297.0));
        }
        let mut s = Session::new(project);
        let mut read = qgis::Project::default();
        for i in 0..crate::project::MAX_LAYOUTS + 1 {
            read.layouts.push(qgis::ProjectLayout {
                layout: rustgis_map::layout::Layout::new(format!("Q{i}"), 210.0, 297.0),
                frames: Vec::new(),
                pictures: Vec::new(),
                tables: Vec::new(),
                series: None,
            });
        }
        let mut report = Report::default();
        let names = add_layouts(&mut s, &mut read, None, &[], &mut Pictures::default(), &mut report, false).unwrap();
        assert_eq!(names.len(), crate::project::MAX_LAYOUTS);
        let note = format!("its print layouts past the {} a project holds (1)", crate::project::MAX_LAYOUTS);
        assert!(report.notes.iter().any(|n| n.text.contains(&note)), "{:?}", report.notes);
        // In the project itself, those past what it holds are left out there.
        let mut report = Report::default();
        let mut again = qgis::Project::default();
        again.layouts.push(qgis::ProjectLayout {
            layout: rustgis_map::layout::Layout::new("R".to_string(), 210.0, 297.0),
            frames: Vec::new(),
            pictures: Vec::new(),
            tables: Vec::new(),
            series: None,
        });
        let mut s = Session::new(crate::Project::default());
        s.project.layouts =
            (0..crate::project::MAX_LAYOUTS).map(|i| rustgis_map::layout::Layout::new(format!("L{i}"), 210.0, 297.0)).collect();
        assert!(add_layouts(&mut s, &mut again, None, &[], &mut Pictures::default(), &mut report, true).unwrap().is_empty());
    }

    #[test]
    fn add_annotations_refuses_unsafe_picture_paths_defensively() {
        let mut s = Session::new(crate::Project::default());
        let rect = rustgis_data::Geometry::Polygon(vec![vec![vec![
            rustgis_geom::Coord::new(0.0, 0.0),
            rustgis_geom::Coord::new(1.0, 0.0),
            rustgis_geom::Coord::new(1.0, 1.0),
            rustgis_geom::Coord::new(0.0, 1.0),
            rustgis_geom::Coord::new(0.0, 0.0),
        ]]]);
        let layer = qgis::ProjectLayer {
            id: "a".into(),
            name: "Direct".into(),
            provider: String::new(),
            kind: "annotation".into(),
            vector: false,
            visible: true,
            checked: true,
            group: None,
            definition_query: None,
            crs: Some("EPSG:4326".into()),
            crs_authid: None,
            crs_error: None,
            crs_notes: Vec::new(),
            source: qgis::Source::Other { provider: String::new() },
            style: qgis::Style::default(),
            annotations: vec![
                qgis::Annotation {
                    graphic: rustgis_map::graphics::Graphic::new("picture", rect.clone()),
                    picture: Some(r"\\server\share\a.png".into()),
                    keep_aspect: false,
                },
                qgis::Annotation {
                    graphic: rustgis_map::graphics::Graphic::new("picture", rect.clone()),
                    picture: Some(r"/\server\share\b.png".into()),
                    keep_aspect: false,
                },
                qgis::Annotation {
                    graphic: rustgis_map::graphics::Graphic::new("picture", rect),
                    picture: Some("C:rel.png".into()),
                    keep_aspect: false,
                },
            ],
        };
        let mut pictures = Pictures::default();
        let mut report = Report::default();
        add_annotations(&mut s, &layer, Some("EPSG:4326"), None, Some("/tmp"), &mut pictures, &mut report).unwrap();
        let added = s.map().layer_by_name("Direct").unwrap();
        assert!(added.dataset.features.is_empty());
        assert!(report.notes.iter().any(|n| n.text.contains("network share")), "{:?}", report.notes);
    }

    #[test]
    fn add_annotations_keeps_relative_pictures_under_unc_project_folder_and_uses_resolved_path() {
        let unc_dir = r"\\server\share\proj";
        let qgs = r#"<qgis><projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs><projectlayers>
          <maplayer type="annotation"><id>a</id><layername>UncPics</layername><items>
            <item type="picture" path="pic.png" xMin="0" yMin="0" xMax="1" yMax="1"/>
          </items></maplayer></projectlayers></qgis>"#;
        let mut report = Report::default();
        let project = qgis::read_project(qgs, unc_dir, &mut |_, _| Err(("unused", false)), &mut report).unwrap();
        assert_eq!(project.layers[0].annotations.len(), 1);
        let resolved = project.layers[0].annotations[0].picture.as_deref().unwrap();
        assert_eq!(resolved, r"\\server\share\proj/pic.png");
        assert_eq!(checked_annotation_picture(resolved, Some(unc_dir)), Ok(qgis::ImageSource::File(r"\\server\share\proj/pic.png".into())));
        // A different network share is still refused even when the project itself lives on a UNC folder.
        assert!(checked_annotation_picture(r"\\other\share\pic.png", Some(unc_dir)).is_err());
        assert!(checked_annotation_picture(r"\\server\share\proj//other/pic.png", Some(unc_dir)).is_err());
        assert!(checked_annotation_picture(r"\\server\share\proj/\other/pic.png", Some(unc_dir)).is_err());

        // Resolved filenames under the project folder stay File sources even if the basename looks like a prefix.
        assert_eq!(
            checked_annotation_picture("/tmp/base64:logo.png", Some("/tmp")),
            Ok(qgis::ImageSource::File("/tmp/base64:logo.png".into()))
        );
        assert_eq!(checked_annotation_picture("/tmp/C:logo.png", Some("/tmp")), Ok(qgis::ImageSource::File("/tmp/C:logo.png".into())));

        // Already-resolved relative project paths are not double-prefixed with `dir`.
        assert_eq!(checked_annotation_picture("data/../pic.png", Some("data")), Ok(qgis::ImageSource::File("data/../pic.png".into())));
        assert!(checked_annotation_picture("pic.png", None).is_err());

        // Round-trip through add_annotations: not rejected as a network share.
        let mut s = Session::new(crate::Project::default());
        let mut pictures = Pictures::default();
        add_annotations(&mut s, &project.layers[0], Some("EPSG:4326"), None, Some(unc_dir), &mut pictures, &mut report).unwrap();
        assert!(!report.notes.iter().any(|n| n.text.contains("network share")), "{:?}", report.notes);

        // A relative picture climbing out of the project's folder on the share is refused, read
        // and checked again in `add_annotations`, with a note that says it leaves the folder.
        let up = qgs.replace(r#"path="pic.png""#, r#"path="../img/x.png""#);
        let mut up_report = Report::default();
        let up_project = qgis::read_project(&up, unc_dir, &mut |_, _| Err(("unused", false)), &mut up_report).unwrap();
        assert!(up_project.layers[0].annotations.is_empty());
        assert!(up_report.notes.iter().any(|n| n.text.contains("leaves the project's folder")), "{:?}", up_report.notes);
        let mut escaping = project.layers[0].clone();
        if let Some(a) = escaping.annotations.first_mut() {
            a.picture = Some(r"\\server\share\proj/../img/x.png".into());
        }
        let mut s_up = Session::new(crate::Project::default());
        let mut up_pics = Pictures::default();
        let mut up_report = Report::default();
        add_annotations(&mut s_up, &escaping, Some("EPSG:4326"), None, Some(unc_dir), &mut up_pics, &mut up_report).unwrap();
        assert!(up_report.notes.iter().any(|n| n.text.contains("leaves the project's folder")), "{:?}", up_report.notes);

        // Round-trip read_project -> add_annotations with a real file under `dir`.
        let dir = std::env::temp_dir().join(format!("rustgis-qgis-ann-rel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let png = tiny_skia::Pixmap::new(2, 2).unwrap().encode_png().unwrap();
        std::fs::write(dir.join("pic.png"), &png).unwrap();
        let dir_str = dir.to_string_lossy();
        let mut rel_report = Report::default();
        let rel_project = qgis::read_project(qgs, &dir_str, &mut |_, _| Err(("unused", false)), &mut rel_report).unwrap();
        let mut s_rel = Session::new(crate::Project::default());
        let mut rel_pics = Pictures::default();
        add_annotations(&mut s_rel, &rel_project.layers[0], Some("EPSG:4326"), None, Some(&dir_str), &mut rel_pics, &mut rel_report)
            .unwrap();
        let added = s_rel.map().layer_by_name("UncPics").unwrap();
        assert_eq!(added.dataset.features.len(), 1, "{:?}", rel_report.notes);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Annotations dropped because no coordinate system places them are a coded loss
    /// (`dropped.feature`), so `--strict`, Python and MCP see them; placed ones give none.
    /// An annotation layer whose own `<srs>` can't be read never falls back to the project CRS.
    #[test]
    fn annotations_with_no_usable_system_are_a_coded_drop() {
        let item = r#"<item type="pointtext" text="Hi" x="8" y="60"/>"#;
        let drop_code = LossCode::DroppedFeature.spec().id;
        let project_wgs84 = "<projectCrs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></projectCrs>";
        let bad_srs = "<srs><spatialrefsys><authid>USER:1</authid><wkt>NOT WKT[</wkt></spatialrefsys></srs>";
        for (project_crs, srs, dropped, want_cant_read) in [
            ("", "", true, false),
            ("", bad_srs, true, true),
            ("", "<srs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></srs>", false, false),
            (project_wgs84, bad_srs, true, true),
            (project_wgs84, "", false, false),
        ] {
            let qgs = format!(
                r#"<qgis>{project_crs}<projectlayers><maplayer type="annotation"><id>a</id><layername>N</layername>{srs}<items>{item}</items></maplayer></projectlayers></qgis>"#
            );
            let mut s = Session::new(crate::Project::default());
            let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
            let note = out["notes"].as_array().unwrap().iter().find(|n| n["layer"] == "N" && n["loss"] == drop_code);
            assert_eq!(note.is_some(), dropped, "{project_crs} {srs}: {out}");
            if want_cant_read {
                assert!(note.unwrap()["text"].as_str().unwrap().contains("can't read"), "{project_crs} {srs}: {out}");
            }
            let placed = s.map().layer_by_name("N").map_or(0, |l| l.dataset.features.len());
            assert_eq!(placed, usize::from(!dropped), "{project_crs} {srs}: {out}");
        }
    }

    /// Issue #3527: QGIS projects with QGIS-local (`USER:…`) or blank authority codes resolve
    /// embedded `<wkt>` (preferred) or `<proj4>` definitions for layers without a standalone
    /// `.prj`, preserving `TOWGS84`/`+towgs84` datum shifts and reporting unusable definitions or
    /// missing datum shifts without ever overriding a real `.prj`. The map stays in Web Mercator
    /// for a custom system (approximated.map-projection), so no new projection kind is saved.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn qgis_import_uses_embedded_custom_crs_for_layers_and_saves_no_new_projection() {
        use base64::Engine;

        const PULKOVO_WKT: &str = r#"PROJCS["Pulkovo 1942 / Custom GK7",GEOGCS["Pulkovo 1942",DATUM["Pulkovo_1942",SPHEROID["Krassowsky 1940",6378245,298.3],TOWGS84[23.57,-140.95,-79.8,0,0.35,0.79,-0.22]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",39],PARAMETER["scale_factor",1],PARAMETER["false_easting",7500000],PARAMETER["false_northing",-1000000],UNIT["metre",1]]"#;
        const PULKOVO_PROJ4: &str = "+proj=tmerc +lat_0=0 +lon_0=39 +k=1 +x_0=7500000 +y_0=-1000000 +ellps=krass +towgs84=23.57,-140.95,-79.8,0,0.35,0.79,-0.22 +units=m +no_defs";
        const UNSHIFTED_PROJ4: &str = "+proj=tmerc +lat_0=0 +lon_0=39 +k=1 +x_0=7500000 +y_0=-1000000 +ellps=krass +units=m +no_defs";
        const UNSHIFTED_WKT: &str = r#"PROJCS["Custom Krass Unshifted",GEOGCS["Custom",DATUM["Custom_Unshifted",SPHEROID["Krassowsky 1940",6378245,298.3]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",39],PARAMETER["scale_factor",1],PARAMETER["false_easting",7500000],PARAMETER["false_northing",-1000000],UNIT["metre",1]]"#;

        let dir = std::env::temp_dir().join(format!("rustgis-qgis-embedded-crs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Grid 1: no .prj sidecar, coordinates in custom Pulkovo 1942 / GK7 metres near 39°E, 55°N.
        let asc_no_prj = dir.join("dem_custom.asc");
        std::fs::write(
            &asc_no_prj,
            "ncols 3\nnrows 2\nxllcorner 7500000\nyllcorner 5096000\ncellsize 100\nNODATA_value -9999\n10 20 30\n40 -9999 60\n",
        )
        .unwrap();

        // Grid 2: has its own real .prj (EPSG:32637, UTM 37N) near 39°E, 55°N.
        let asc_with_prj = dir.join("dem_utm.asc");
        std::fs::write(&asc_with_prj, "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 6095000\ncellsize 100\n1 2\n3 4\n").unwrap();
        let utm37_wkt = rustgis_data::raster::wkt::to_wkt(rustgis_data::raster::Crs::Epsg(32637)).unwrap();
        std::fs::write(dir.join("dem_utm.prj"), &utm37_wkt).unwrap();

        let srs_both = format!(
            "<spatialrefsys nativeFormat=\"Wkt\"><wkt>{PULKOVO_WKT}</wkt><proj4>{PULKOVO_PROJ4}</proj4><authid>USER:100001</authid></spatialrefsys>"
        );
        let srs_proj_only = format!(
            "<spatialrefsys nativeFormat=\"Proj4\"><wkt></wkt><proj4>{PULKOVO_PROJ4}</proj4><authid>USER:100001</authid></spatialrefsys>"
        );

        let build_qgs = |project_srs: &str, layer_srs: &str, grid_rel: &str| {
            format!(
                r#"<qgis version="3.40.0"><title>Custom CRS</title>
                <projectCrs>{project_srs}</projectCrs>
                <projectlayers>
                  <maplayer type="raster">
                    <id>g1</id>
                    <layername>CustomGrid</layername>
                    <provider>gdal</provider>
                    <datasource>{grid_rel}</datasource>
                    <srs>{layer_srs}</srs>
                  </maplayer>
                </projectlayers></qgis>"#
            )
        };

        // 1. Both <wkt> and <proj4> present with USER:100001: the ASCII grid without a .prj takes
        //    the embedded system (its datum shift kept) and loads in place with its values; the
        //    map, which no code can name the custom system for, stays in Web Mercator, said once
        //    with approximated.map-projection (#3527, narrowed: no new projection kind is saved).
        let qgs_both = build_qgs(&srs_both, &srs_both, "./dem_custom.asc");
        let qgs_path = dir.join("custom_both.qgs");
        std::fs::write(&qgs_path, &qgs_both).unwrap();
        let mut s = Session::new(crate::Project::default());
        let out = s.run("project.importQgis", &json!({"path": qgs_path.display().to_string()})).unwrap();
        assert_eq!(out["layers"], json!(["CustomGrid"]), "{out}");
        let notes = out["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "only the map projection is said: {out}");
        assert_eq!(notes[0]["layer"], "", "{out}");
        assert_eq!(notes[0]["loss"], LossCode::ApproximatedMapProjection.spec().id, "{out}");
        assert!(notes[0]["text"].as_str().unwrap().contains("USER:100001"), "{out}");
        assert!(
            !s.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedDatum),
            "TOWGS84 present must not report ApproximatedDatum: {:?}",
            s.losses_given()
        );
        assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator);
        // Check loaded ASCII grid dimensions, values, nodata, and geographic position.
        let layer = s.map().layer_by_name("CustomGrid").expect("CustomGrid loaded");
        let raster = layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert_eq!((raster.width, raster.height), (3, 2));
        assert_eq!(raster.value(0, 0, 0), Some(10.0));
        assert_eq!(raster.value(0, 1, 0), Some(20.0));
        assert_eq!(raster.value(0, 2, 0), Some(30.0));
        assert_eq!(raster.value(0, 0, 1), Some(40.0));
        assert_eq!(raster.value(0, 1, 1), None);
        assert_eq!(raster.value(0, 2, 1), Some(60.0));
        assert!(!raster.crs_assumed);
        let custom_crs = raster.crs;
        assert!(matches!(custom_crs, rustgis_data::raster::Crs::Custom(_)), "{custom_crs:?}");
        let ext = layer.extent();
        assert!((ext.min_x - 39.0).abs() < 0.05 && (ext.min_y - 55.0).abs() < 0.05, "grid extent should land near (39E, 55N): {ext:?}");

        // Saved and reopened: the map's projection is saved as before (no new kind), and the
        // layer keeps the embedded system.
        let saved_path = dir.join("custom_both.rgis");
        s.run("project.saveAs", &json!({"path": saved_path.display().to_string()})).unwrap();
        let saved_text = std::fs::read_to_string(&saved_path).unwrap();
        assert!(!saved_text.contains("\"crs:"), "no crs: projection code is saved");
        let mut reopened = Session::new(crate::Project::default());
        reopened.run("project.open", &json!({"path": saved_path.display().to_string()})).unwrap();
        assert_eq!(reopened.map().projection, rustgis_map::Projection::WebMercator);
        let back = reopened.map().layer_by_name("CustomGrid").expect("CustomGrid reopened");
        let back_raster = back.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert_eq!(back_raster.crs, custom_crs);
        let back_ext = back.extent();
        assert!((back_ext.min_x - ext.min_x).abs() < 1e-9 && (back_ext.min_y - ext.min_y).abs() < 1e-9, "{back_ext:?} vs {ext:?}");

        // 2. Twin route: .qgz zip archive (both via path and via base64 `data` + `dir`) behaves identically.
        let qgz_bytes = rustgis_data::zip::write(&[("custom_both.qgs".to_string(), qgs_both.as_bytes().to_vec())]).unwrap();
        let qgz_path = dir.join("custom_both.qgz");
        std::fs::write(&qgz_path, &qgz_bytes).unwrap();
        let mut s_qgz = Session::new(crate::Project::default());
        let out_qgz = s_qgz.run("project.importQgis", &json!({"path": qgz_path.display().to_string()})).unwrap();
        assert_eq!(out_qgz["layers"], json!(["CustomGrid"]), "{out_qgz}");
        assert_eq!(s_qgz.map().projection, s.map().projection);
        let qgz_b64 = base64::engine::general_purpose::STANDARD.encode(&qgz_bytes);
        let mut s_data = Session::new(crate::Project::default());
        let out_data = s_data.run("project.importQgis", &json!({"data": qgz_b64, "dir": dir.display().to_string()})).unwrap();
        assert_eq!(out_data["layers"], json!(["CustomGrid"]), "{out_data}");
        assert_eq!(s_data.map().projection, s.map().projection);

        // 3. Only <proj4> present (no <wkt>): the grid lands where the WKT put it.
        let qgs_proj = build_qgs(&srs_proj_only, &srs_proj_only, "./dem_custom.asc");
        let mut s_proj = Session::new(crate::Project::default());
        let out_proj = s_proj.run("project.importQgis", &json!({"text": qgs_proj, "dir": dir.display().to_string()})).unwrap();
        assert_eq!(out_proj["layers"], json!(["CustomGrid"]), "{out_proj}");
        assert!(!s_proj.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedDatum), "{:?}", s_proj.losses_given());
        let proj_ext = s_proj.map().layer_by_name("CustomGrid").unwrap().extent();
        assert!((proj_ext.min_x - ext.min_x).abs() < 1e-6 && (proj_ext.min_y - ext.min_y).abs() < 1e-6, "{proj_ext:?} vs {ext:?}");

        // 4. ASCII grid WITH its own .prj keeps the .prj's CRS even when maplayer/srs disagrees,
        //    with no extra mismatch noise.
        let qgs_keep_prj = build_qgs(&srs_both, &srs_both, "./dem_utm.asc");
        let mut s_prj = Session::new(crate::Project::default());
        let out_prj = s_prj.run("project.importQgis", &json!({"text": qgs_keep_prj, "dir": dir.display().to_string()})).unwrap();
        assert_eq!(out_prj["layers"], json!(["CustomGrid"]), "{out_prj}");
        assert!(
            out_prj["notes"].as_array().unwrap().iter().all(|n| n["loss"] == LossCode::ApproximatedMapProjection.spec().id),
            "no extra mismatch noise: {out_prj}"
        );
        let utm_layer = s_prj.map().layer_by_name("CustomGrid").unwrap();
        let utm_raster = utm_layer.raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
        assert_eq!(utm_raster.crs, rustgis_data::raster::Crs::Epsg(32637));

        // 5. Unusable definition (garbage WKT and proj4) -> map falls back to Web Mercator with
        //    reason naming both definition kinds and parser errors; ASCII grid without .prj is
        //    skipped with reason and DroppedFeature loss code; no panic.
        let srs_bad = "<spatialrefsys><authid>USER:100009</authid><wkt>not valid wkt</wkt><proj4>not valid proj</proj4></spatialrefsys>";
        let qgs_bad = build_qgs(srs_bad, srs_bad, "./dem_custom.asc");
        let mut s_bad = Session::new(crate::Project::default());
        let out_bad = s_bad.run("project.importQgis", &json!({"text": qgs_bad, "dir": dir.display().to_string()})).unwrap();
        assert_eq!(s_bad.map().projection, rustgis_map::Projection::WebMercator);
        assert!(s_bad.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedMapProjection), "{:?}", s_bad.losses_given());
        assert!(out_bad["layers"].as_array().unwrap().is_empty(), "layer should be skipped: {out_bad}");
        let notes = out_bad["notes"].as_array().unwrap();
        let proj_note = notes.iter().find(|n| n["layer"] == "").expect("project CRS fallback note");
        let proj_text = proj_note["text"].as_str().unwrap();
        assert!(
            proj_text.contains("USER:100009") && proj_text.contains("WKT:") && proj_text.contains("PROJ:"),
            "project note must name definition kinds and parser errors: {proj_text}"
        );
        let layer_note = notes.iter().find(|n| n["layer"] == "CustomGrid").expect("layer skip note");
        let layer_text = layer_note["text"].as_str().unwrap();
        assert!(
            layer_text.contains("WKT:") && layer_text.contains("PROJ:"),
            "layer note must name definition kinds and parser errors: {layer_text}"
        );
        assert_eq!(layer_note["kind"], "skipped");
        assert_eq!(layer_note["loss"], LossCode::DroppedFeature.spec().id);

        // 6. Never silent on missing datum shift: unshifted Krassowsky WKT and PROJ both emit
        //    LossCode::ApproximatedDatum notices.
        for (label, srs_unshifted) in [
            ("wkt", format!("<spatialrefsys><wkt>{UNSHIFTED_WKT}</wkt><authid>USER:100010</authid></spatialrefsys>")),
            ("proj4", format!("<spatialrefsys><proj4>{UNSHIFTED_PROJ4}</proj4><authid>USER:100011</authid></spatialrefsys>")),
        ] {
            let qgs_lossy = build_qgs(&srs_unshifted, &srs_unshifted, "./dem_custom.asc");
            let mut s_lossy = Session::new(crate::Project::default());
            let out_lossy = s_lossy.run("project.importQgis", &json!({"text": qgs_lossy, "dir": dir.display().to_string()})).unwrap();
            assert_eq!(out_lossy["layers"], json!(["CustomGrid"]), "{label}: {out_lossy}");
            assert!(
                s_lossy.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedDatum),
                "{label}: unshifted custom ellipsoid must emit ApproximatedDatum: {:?}",
                s_lossy.losses_given()
            );
        }

        // 7. A DXF (which has no system of its own) takes a WKT embedded for it, and the WKT's
        //    datum approximation is said both ways: with no TOWGS84, approximated.datum; with it, none.
        std::fs::write(
            dir.join("lines.dxf"),
            "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  8\nRoads\n 10\n7500000\n 20\n6096000\n 11\n7500100\n 21\n6096000\n  0\nENDSEC\n  0\nEOF\n",
        )
        .unwrap();
        for (wkt, datum_noted) in [(UNSHIFTED_WKT, true), (PULKOVO_WKT, false)] {
            let qgs_dxf = format!(
                r#"<qgis version="3.40.0"><projectlayers><maplayer type="vector"><id>d</id><layername>Lines</layername><provider>ogr</provider>
                <datasource>./lines.dxf</datasource><srs><spatialrefsys><wkt>{wkt}</wkt><authid>USER:100012</authid></spatialrefsys></srs></maplayer></projectlayers></qgis>"#
            );
            let mut s_dxf = Session::new(crate::Project::default());
            let out_dxf = s_dxf.run("project.importQgis", &json!({"text": qgs_dxf, "dir": dir.display().to_string()})).unwrap();
            assert_eq!(out_dxf["layers"], json!(["Lines"]), "{out_dxf}");
            let datum = s_dxf.losses_given().iter().filter(|(code, _)| *code == LossCode::ApproximatedDatum).count();
            assert_eq!(datum, usize::from(datum_noted), "{wkt}: {:?}", s_dxf.losses_given());
        }

        // 8. A CSV whose URI gives an unresolved `USER:…` code takes its embedded WKT, and the
        //    WKT's datum approximation is said once (never twice) when unshifted and omitted when
        //    shifted or given as an EPSG code.
        std::fs::write(dir.join("points.csv"), "name,x,y\nA,7500000,6096000\n").unwrap();
        for (srs, datum_noted) in [
            (format!("<wkt>{UNSHIFTED_WKT}</wkt><authid>USER:100013</authid>"), true),
            (format!("<wkt>{PULKOVO_WKT}</wkt><authid>USER:100013</authid>"), false),
            ("<authid>EPSG:32637</authid>".to_string(), false),
        ] {
            let qgs_csv = format!(
                r#"<qgis version="3.40.0"><projectlayers><maplayer type="vector"><id>c</id><layername>Points</layername><provider>delimitedtext</provider>
                <datasource>file:./points.csv?type=csv&amp;xField=x&amp;yField=y&amp;crs=USER:100013</datasource><srs><spatialrefsys>{srs}</spatialrefsys></srs></maplayer></projectlayers></qgis>"#
            );
            let mut s_csv = Session::new(crate::Project::default());
            let out_csv = s_csv.run("project.importQgis", &json!({"text": qgs_csv, "dir": dir.display().to_string()})).unwrap();
            assert_eq!(out_csv["layers"], json!(["Points"]), "{out_csv}");
            let datum = s_csv.losses_given().iter().filter(|(code, _)| *code == LossCode::ApproximatedDatum).count();
            assert_eq!(datum, usize::from(datum_noted), "{srs}: {:?}", s_csv.losses_given());
            let datum_notes = out_csv["notes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|n| n["layer"] == "Points" && n["loss"] == LossCode::ApproximatedDatum.spec().id)
                .count();
            assert_eq!(datum_notes, usize::from(datum_noted), "{srs}: {out_csv}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue #4859: a layer's or the project's embedded WKT naming a vertical system for heights
    /// is imported as its horizontal system, with one `dropped.vertical-crs` notice per system: for
    /// an ASCII grid without a `.prj`, a DXF, annotation layers (including `main-annotation-layer`),
    /// and a custom compound system whose kept text still names the heights (reported in `out["notes"]`
    /// without duplicating the session notice). A system without heights gives none.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn qgis_import_says_an_embedded_vertical_system_is_dropped() {
        struct TempDir(std::path::PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = TempDir(std::env::temp_dir().join(format!("rustgis-qgis-vertical-crs-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        let dir = &dir.0;
        std::fs::write(dir.join("dem.asc"), "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 5000000\ncellsize 100\n1 2\n3 4\n").unwrap();
        std::fs::write(
            dir.join("lines.dxf"),
            "  0\nSECTION\n  2\nENTITIES\n  0\nLINE\n  8\nRoads\n 10\n500000\n 20\n5000000\n 11\n500100\n 21\n5000000\n  0\nENDSEC\n  0\nEOF\n",
        )
        .unwrap();

        let utm = rustgis_data::raster::wkt::to_wkt(rustgis_data::raster::Crs::Epsg(32631)).unwrap();
        let vert_cs = r#"VERT_CS["NAVD88 height",VERT_DATUM["North American Vertical Datum 1988",2005],UNIT["metre",1],AXIS["Up",UP]]"#;
        let custom = r#"PROJCS["Custom TM",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",3.5],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",500000],PARAMETER["false_northing",0],UNIT["metre",1]]"#;
        let custom_compound = format!(r#"COMPD_CS["Custom + NAVD88 height",{custom},{vert_cs}]"#);
        let vertical = LossCode::DroppedVerticalCrs.spec().id;
        for (wkt, said) in [
            (format!(r#"COMPD_CS["UTM 31N + NAVD88 height",{utm},{vert_cs}]"#), true),
            (format!("{utm},{vert_cs}"), true),
            (custom_compound.clone(), true),
            (utm.clone(), false),
            (custom.to_string(), false),
        ] {
            let srs = format!("<srs><spatialrefsys><authid>USER:100001</authid><wkt>{wkt}</wkt></spatialrefsys></srs>");
            let qgs = format!(
                r#"<qgis version="3.40.0"><projectCrs><spatialrefsys><authid>USER:100000</authid><wkt>{wkt}</wkt></spatialrefsys></projectCrs><projectlayers>
                <maplayer type="raster"><id>g</id><layername>Grid</layername><provider>gdal</provider><datasource>./dem.asc</datasource>{srs}</maplayer>
                <maplayer type="vector"><id>d</id><layername>Lines</layername><provider>ogr</provider><datasource>./lines.dxf</datasource>{srs}</maplayer>
                <maplayer type="annotation"><id>a</id><layername>Notes</layername>{srs}<items><item type="pointtext" text="note" x="500000" y="5000000"/></items></maplayer>
                </projectlayers><main-annotation-layer>{srs}<items><item type="pointtext" text="main" x="500000" y="5000000"/></items></main-annotation-layer></qgis>"#
            );
            let mut s = Session::new(crate::Project::default());
            let out = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
            assert_eq!(out["layers"], json!(["Notes", "Lines", "Grid", "Annotations"]), "{out}");
            let notes = out["notes"].as_array().unwrap();
            for layer in ["", "Grid", "Lines", "Notes", "Annotations"] {
                let n = notes.iter().filter(|n| n["layer"] == layer && n["loss"] == vertical).count();
                assert_eq!(n, usize::from(said), "{layer} {wkt}: {out}");
            }
            let given = s.losses_given().iter().any(|(code, _)| *code == LossCode::DroppedVerticalCrs);
            assert_eq!(given, said, "{wkt}: {:?}", s.losses_given());
        }

        // A lone ASCII grid with a custom compound WKT keeps its returned `Grid` note without
        // emitting a duplicate session notice (the grid reader already notified the session).
        let lone_qgs = format!(
            r#"<qgis version="3.40.0"><projectCrs><spatialrefsys><authid>EPSG:32631</authid></spatialrefsys></projectCrs><projectlayers>
            <maplayer type="raster"><id>g</id><layername>Grid</layername><provider>gdal</provider><datasource>./dem.asc</datasource>
            <srs><spatialrefsys><authid>USER:100001</authid><wkt>{custom_compound}</wkt></spatialrefsys></srs></maplayer>
            </projectlayers></qgis>"#
        );
        let mut s = Session::new(crate::Project::default());
        let out = s.run("project.importQgis", &json!({"text": lone_qgs, "dir": dir.display().to_string()})).unwrap();
        let grid_notes = out["notes"].as_array().unwrap().iter().filter(|n| n["layer"] == "Grid" && n["loss"] == vertical).count();
        assert_eq!(grid_notes, 1, "{out}");
        let session_count = s.losses_given().iter().find(|(code, _)| *code == LossCode::DroppedVerticalCrs).map_or(0, |(_, n)| *n);
        assert_eq!(session_count, 1, "must not duplicate session notice: {:?}", s.losses_given());
    }

    /// An embedded project WKT carrying a known ESRI authority (`AUTHORITY["ESRI",n]` in WKT1 or
    /// `ID["ESRI",n]` in WKT2) sets the map projection to `ESRI:n` with no
    /// `approximated.map-projection` notice; an unknown ESRI code or a modified shift still falls
    /// back to Web Mercator with `approximated.map-projection`.
    #[test]
    fn qgis_import_accepts_embedded_wkt_esri_identity_for_map_projection() {
        const ESRI_102033_WKT1: &str = r#"PROJCS["South_America_Albers_Equal_Area_Conic",GEOGCS["GCS_South_American_1969",DATUM["D_South_American_1969",SPHEROID["GRS_1967_Truncated",6378160,298.25]],PRIMEM["Greenwich",0],UNIT["Degree",0.017453292519943295]],PROJECTION["Albers"],PARAMETER["False_Easting",0],PARAMETER["False_Northing",0],PARAMETER["central_meridian",-60],PARAMETER["Standard_Parallel_1",-5],PARAMETER["Standard_Parallel_2",-42],PARAMETER["latitude_of_origin",-32],UNIT["Meter",1],AUTHORITY["ESRI","102033"]]"#;
        const ESRI_54030_WKT2: &str = r#"PROJCRS["World_Robinson",BASEGEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]]],CONVERSION["World_Robinson",METHOD["Robinson"],PARAMETER["Longitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433]],PARAMETER["False easting",0,LENGTHUNIT["metre",1]],PARAMETER["False northing",0,LENGTHUNIT["metre",1]]],CS[Cartesian,2],AXIS["(E)",east,ORDER[1],LENGTHUNIT["metre",1]],AXIS["(N)",north,ORDER[2],LENGTHUNIT["metre",1]],ID["ESRI",54030]]"#;
        const ESRI_UNKNOWN_WKT1: &str = r#"PROJCS["Custom_Albers",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Albers_Conic_Equal_Area"],PARAMETER["latitude_of_origin",-32],PARAMETER["central_meridian",-60],PARAMETER["standard_parallel_1",-5],PARAMETER["standard_parallel_2",-42],PARAMETER["false_easting",0],PARAMETER["false_northing",0],UNIT["metre",1],AUTHORITY["ESRI","999999"]]"#;
        const ESRI_SHIFTED_WKT1: &str = r#"PROJCS["South_America_Albers_Equal_Area_Conic",GEOGCS["GCS_South_American_1969",DATUM["D_South_American_1969",SPHEROID["GRS_1967_Truncated",6378160,298.25],TOWGS84[500,500,500,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["Degree",0.017453292519943295]],PROJECTION["Albers"],PARAMETER["False_Easting",0],PARAMETER["False_Northing",0],PARAMETER["central_meridian",-60],PARAMETER["Standard_Parallel_1",-5],PARAMETER["Standard_Parallel_2",-42],PARAMETER["latitude_of_origin",-32],UNIT["Meter",1],AUTHORITY["ESRI","102033"]]"#;
        let esri_54030_shifted_lon =
            ESRI_54030_WKT2.replace(r#"PARAMETER["Longitude of natural origin",0,"#, r#"PARAMETER["Longitude of natural origin",30,"#);

        assert_eq!(map_code_of_definition(ESRI_102033_WKT1).as_deref(), Some("ESRI:102033"));
        assert_eq!(map_code_of_definition(ESRI_54030_WKT2).as_deref(), Some("ESRI:54030"));
        assert_eq!(map_code_of_definition(&esri_54030_shifted_lon), None);
        assert_eq!(map_code_of_definition(ESRI_UNKNOWN_WKT1), None);
        assert_eq!(map_code_of_definition(ESRI_SHIFTED_WKT1), None);

        for (label, wkt, expected_code) in [
            ("wkt1-102033", ESRI_102033_WKT1, Some("ESRI:102033")),
            ("wkt2-54030", ESRI_54030_WKT2, Some("ESRI:54030")),
            ("wkt2-54030-lon30", esri_54030_shifted_lon.as_str(), None),
            ("unknown-esri", ESRI_UNKNOWN_WKT1, None),
            ("shifted-esri", ESRI_SHIFTED_WKT1, None),
        ] {
            let qgs = format!(
                r#"<qgis version="3.40.0"><projectCrs><spatialrefsys><authid>USER:100020</authid><wkt>{wkt}</wkt></spatialrefsys></projectCrs><projectlayers/></qgis>"#
            );
            let mut s = Session::new(crate::Project::default());
            let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
            let map_proj_loss = s.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedMapProjection);
            match expected_code {
                Some(code) => {
                    assert_eq!(s.map().projection, rustgis_map::Projection::Custom(code.to_string()), "{label}: {out}");
                    assert!(!map_proj_loss, "{label} should not emit ApproximatedMapProjection: {out}");
                }
                None => {
                    assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator, "{label}: {out}");
                    assert!(map_proj_loss, "{label} should emit ApproximatedMapProjection: {out}");
                }
            }
        }
    }

    /// The same view, up to the rounding of a projection round trip.
    fn same_view(a: &rustgis_map::Camera, b: &rustgis_map::Camera) -> bool {
        (a.center.x - b.center.x).abs() < 1e-6 && (a.center.y - b.center.y).abs() < 1e-6 && a.res == b.res
    }

    /// A geographic WKT whose prime meridian is Paris isn't read as degrees from Greenwich.
    #[test]
    fn geographic_wkt_with_paris_meridian_is_not_greenwich() {
        const PARIS_WKT: &str = r#"GEOGCS["NTF (Paris)",DATUM["Nouvelle_Triangulation_Francaise_Paris",SPHEROID["Clarke 1880 (IGN)",6378249.2,293.4660212936269]],PRIMEM["Paris",2.33722917],UNIT["degree",0.0174532925199433]]"#;
        assert!(Geographic::of(PARIS_WKT).is_some_and(|g| !g.greenwich));
    }

    /// Geographic WKT whose angular unit isn't degrees (grads, radians) must not take the degrees
    /// shortcut: its saved extent isn't treated as degrees, while a degree-based WKT still is.
    #[test]
    fn geographic_wkt_in_non_degree_units_skips_degrees_shortcut() {
        const GRADS_WKT: &str = r#"GEOGCS["WGS 84 (grads)",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["grad",0.015707963267948967]]"#;
        const RADIANS_WKT: &str = r#"GEOGCS["WGS 84 (radians)",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["radian",1]]"#;
        const DEGREES_WKT: &str = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;

        assert!(Geographic::of(GRADS_WKT).is_none());
        assert!(Geographic::of(RADIANS_WKT).is_none());
        assert!(Geographic::of(DEGREES_WKT).is_some_and(|g| g.wgs84 && g.greenwich));

        let qgs = |wkt: &str| {
            format!(
                r#"<qgis version="3.40.0"><projectCrs><spatialrefsys><authid>USER:100030</authid><wkt>{wkt}</wkt></spatialrefsys></projectCrs><mapcanvas><extent><xmin>0</xmin><ymin>40</ymin><xmax>10</xmax><ymax>50</ymax></extent></mapcanvas><projectlayers/></qgis>"#
            )
        };

        let mut s_grads = Session::new(crate::Project::default());
        let out_grads = s_grads.run("project.importQgis", &json!({"text": qgs(GRADS_WKT)})).unwrap();
        assert_eq!(s_grads.map().projection, rustgis_map::Projection::WebMercator, "{out_grads}");
        assert!(
            s_grads.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedMapProjection),
            "grads WKT should fall back from degrees shortcut: {out_grads}"
        );
        // Saved view is not used when the project's system falls back (no layers -> default camera).
        assert!(
            same_view(&s_grads.map().camera, &Session::new(crate::Project::default()).map().camera),
            "grads saved view must not be applied when the map falls back to Web Mercator"
        );

        let mut s_deg = Session::new(crate::Project::default());
        s_deg.run("project.importQgis", &json!({"text": qgs(DEGREES_WKT)})).unwrap();
        assert_eq!(s_deg.map().projection, rustgis_map::Projection::Custom("equirectangular".to_string()));
        let deg_proj = qgis::Project { extent: Some([0.0, 40.0, 10.0, 50.0]), ..Default::default() };
        let deg_view = saved_view(&s_deg, &deg_proj, Geographic::of(DEGREES_WKT));
        assert_eq!(deg_view, Some(Extent::new(0.0, 40.0, 10.0, 50.0)));
        let center = s_deg.map().to_lonlat(s_deg.map().camera.center).unwrap();
        assert!((center.x - 5.0).abs() < 0.5 && (center.y - 45.0).abs() < 0.5, "degree saved view should centre near (5, 45): {center:?}");
    }

    /// When a QGIS project's CRS falls back to Web Mercator (custom definition no code names, or
    /// an unreadable definition), its `mapcanvas` extent is in project coordinates and must not be
    /// interpreted as Web Mercator metres: the view falls back to the layers' extent (or the
    /// default camera when there are no layers).
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn qgis_import_skips_saved_view_when_project_crs_falls_back() {
        const PULKOVO_WKT: &str = r#"PROJCS["Pulkovo 1942 / Custom GK7",GEOGCS["Pulkovo 1942",DATUM["Pulkovo_1942",SPHEROID["Krassowsky 1940",6378245,298.3],TOWGS84[23.57,-140.95,-79.8,0,0.35,0.79,-0.22]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",39],PARAMETER["scale_factor",1],PARAMETER["false_easting",7500000],PARAMETER["false_northing",-1000000],UNIT["metre",1]]"#;

        let dir = std::env::temp_dir().join(format!("rustgis-qgis-fallback-view-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Layer spanning [35°E..75°E, 45°N..56°N] (centred at 55°E, 50.5°N). Its extent overlaps
        // (~67.4°E, ~48.0°N), which is where the Pulkovo GK7 mapcanvas box [7.5e6, 6.095e6]..
        // [7.51e6, 6.105e6] would wrongly land if read as Web Mercator metres.
        std::fs::write(
            dir.join("region.geojson"),
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Polygon","coordinates":[[[35,45],[75,45],[75,56],[35,56],[35,45]]]},"properties":{"name":"Region"}}]}"#,
        )
        .unwrap();

        let extent_xml =
            "<mapcanvas><extent><xmin>7500000</xmin><ymin>6095000</ymin><xmax>7510000</xmax><ymax>6105000</ymax></extent></mapcanvas>";
        let layer_xml = r#"<projectlayers><maplayer type="vector"><id>r1</id><layername>Region</layername><provider>ogr</provider><datasource>./region.geojson</datasource></maplayer></projectlayers>"#;

        let custom_srs = format!("<spatialrefsys><authid>USER:100001</authid><wkt>{PULKOVO_WKT}</wkt></spatialrefsys>");
        let invalid_srs = "<spatialrefsys><authid>USER:100009</authid><wkt>not valid wkt</wkt></spatialrefsys>";

        for (label, srs) in [("custom-fallback", custom_srs.as_str()), ("crs-error-fallback", invalid_srs)] {
            let qgs = format!(r#"<qgis version="3.40.0"><projectCrs>{srs}</projectCrs>{extent_xml}{layer_xml}</qgis>"#);
            let mut s = Session::new(crate::Project::default());
            let out = s.run("project.importQgis", &json!({"text": qgs, "dir": dir.display().to_string()})).unwrap();
            assert_eq!(out["layers"], json!(["Region"]), "{label}: {out}");
            assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator, "{label}: {out}");
            assert!(
                s.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedMapProjection),
                "{label}: expected ApproximatedMapProjection: {out}"
            );
            let imported_camera = s.map().camera;
            let center = s.map().to_lonlat(imported_camera.center).unwrap();
            assert!(
                (center.x - 55.0).abs() < 0.5 && (center.y - 50.5).abs() < 1.0,
                "{label}: view should fall back to layers (~55E, 50.5N), not saved extent in Web Mercator: {center:?}"
            );
            let full = s.map().full_extent();
            s.zoom_to(&full);
            assert_eq!(imported_camera, s.map().camera, "{label}: camera should match full layer extent");

            // With no layers, the saved extent is still skipped (camera stays at default).
            let qgs_empty = format!(r#"<qgis version="3.40.0"><projectCrs>{srs}</projectCrs>{extent_xml}<projectlayers/></qgis>"#);
            let mut s_empty = Session::new(crate::Project::default());
            s_empty.run("project.importQgis", &json!({"text": qgs_empty})).unwrap();
            assert!(
                same_view(&s_empty.map().camera, &Session::new(crate::Project::default()).map().camera),
                "{label} (empty): camera should stay default"
            );
        }

        // Control: when the project CRS actually is Web Mercator, the same saved extent IS used
        // (confirming it intersects the layer and would have hijacked the view above).
        let qgs_merc = format!(
            r#"<qgis version="3.40.0"><projectCrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></projectCrs>{extent_xml}{layer_xml}</qgis>"#
        );
        let mut s_merc = Session::new(crate::Project::default());
        s_merc.run("project.importQgis", &json!({"text": qgs_merc, "dir": dir.display().to_string()})).unwrap();
        let merc_center = s_merc.map().to_lonlat(s_merc.map().camera.center).unwrap();
        assert!(
            (merc_center.x - 67.42).abs() < 0.2 && (merc_center.y - 47.97).abs() < 0.2,
            "EPSG:3857 project should use saved extent near (67.4E, 48.0N): {merc_center:?}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Shapefiles without a `.prj` sidecar take the layer's embedded CRS definition from
    /// `maplayer/srs/spatialrefsys`, reporting exactly one `approximated.datum` note when
    /// `TOWGS84` is absent and none when `TOWGS84` is present; a Shapefile with its own `.prj`
    /// keeps that sidecar CRS instead of taking the embedded one.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn qgis_import_uses_embedded_crs_for_shapefile_without_prj() {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Attr};

        const PULKOVO_WKT: &str = r#"PROJCS["Pulkovo 1942 / Custom GK7",GEOGCS["Pulkovo 1942",DATUM["Pulkovo_1942",SPHEROID["Krassowsky 1940",6378245,298.3],TOWGS84[23.57,-140.95,-79.8,0,0.35,0.79,-0.22]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",39],PARAMETER["scale_factor",1],PARAMETER["false_easting",7500000],PARAMETER["false_northing",-1000000],UNIT["metre",1]]"#;
        const UNSHIFTED_WKT: &str = r#"PROJCS["Custom Krass Unshifted",GEOGCS["Custom",DATUM["Custom_Unshifted",SPHEROID["Krassowsky 1940",6378245,298.3]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",39],PARAMETER["scale_factor",1],PARAMETER["false_easting",7500000],PARAMETER["false_northing",-1000000],UNIT["metre",1]]"#;

        let dir = std::env::temp_dir().join(format!("rustgis-qgis-shp-crs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let pulkovo_crs = rustgis_data::raster::Crs::parse(PULKOVO_WKT).unwrap();
        let pulkovo_pt = rustgis_data::raster::Crs::LonLat.to(pulkovo_crs).unwrap().point(Coord::new(39.0, 55.0)).unwrap();

        // Shapefile 1: no `.prj` sidecar, coordinates in Pulkovo 1942 / GK7 metres near 39°E, 55°N.
        let shp_no_prj = dir.join("sites_custom.shp");
        let mut ds_custom = Dataset::new("sites_custom", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds_custom.push(Some(Geometry::Point(pulkovo_pt)), vec![Attr::Text("A".into())]);
        rustgis_data::io::write_path(&ds_custom, &shp_no_prj).unwrap();
        let _ = std::fs::remove_file(shp_no_prj.with_extension("prj"));
        assert!(!rustgis_data::raster::has_prj(&shp_no_prj));

        // Shapefile 2: has its own `.prj` sidecar (EPSG:32637, UTM 37N) near 39°E, 55°N.
        let shp_with_prj = dir.join("sites_utm.shp");
        let mut ds_utm = Dataset::new("sites_utm", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds_utm.push(Some(Geometry::Point(Coord::new(39.0, 55.0))), vec![Attr::Text("B".into())]);
        rustgis_data::io::write_path_in(&ds_utm, &shp_with_prj, rustgis_data::raster::Crs::Epsg(32637)).unwrap();
        assert!(rustgis_data::raster::has_prj(&shp_with_prj));

        let build_qgs = |shp_rel: &str, wkt: &str| {
            format!(
                r#"<qgis version="3.40.0"><projectlayers><maplayer type="vector"><id>s1</id><layername>Sites</layername><provider>ogr</provider>
                <datasource>{shp_rel}</datasource><srs><spatialrefsys><wkt>{wkt}</wkt><authid>USER:100014</authid></spatialrefsys></srs></maplayer></projectlayers></qgis>"#
            )
        };

        // 1 & 2. Shapefile without `.prj`: unshifted WKT emits exactly one `approximated.datum`
        //        note; WKT with `TOWGS84` emits none.
        for (label, wkt, datum_noted) in [("unshifted", UNSHIFTED_WKT, true), ("shifted", PULKOVO_WKT, false)] {
            let mut s = Session::new(crate::Project::default());
            let out = s
                .run("project.importQgis", &json!({"text": build_qgs("./sites_custom.shp", wkt), "dir": dir.display().to_string()}))
                .unwrap();
            assert_eq!(out["layers"], json!(["Sites"]), "{label}: {out}");
            let datum = s.losses_given().iter().filter(|(code, _)| *code == LossCode::ApproximatedDatum).count();
            assert_eq!(datum, usize::from(datum_noted), "{label}: {:?}", s.losses_given());
            let datum_notes = out["notes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|n| n["layer"] == "Sites" && n["loss"] == LossCode::ApproximatedDatum.spec().id)
                .count();
            assert_eq!(datum_notes, usize::from(datum_noted), "{label}: {out}");
            let layer = s.map().layer_by_name("Sites").expect("Sites loaded");
            assert!(matches!(layer.dataset.crs, Some(rustgis_data::raster::Crs::Custom(_))), "{label}: {:?}", layer.dataset.crs);
            let ext = layer.extent();
            assert!((ext.min_x - 39.0).abs() < 0.05 && (ext.min_y - 55.0).abs() < 0.05, "{label}: expected near (39E, 55N): {ext:?}");
        }

        // 3. Shapefile WITH its own `.prj` keeps its `.prj` system (EPSG:32637) and ignores the
        //    embedded WKT, emitting no `approximated.datum` note.
        let mut s_prj = Session::new(crate::Project::default());
        let out_prj = s_prj
            .run("project.importQgis", &json!({"text": build_qgs("./sites_utm.shp", UNSHIFTED_WKT), "dir": dir.display().to_string()}))
            .unwrap();
        assert_eq!(out_prj["layers"], json!(["Sites"]), "{out_prj}");
        assert!(out_prj["notes"].as_array().unwrap().is_empty(), "expected no notes when .prj is kept: {out_prj}");
        assert!(
            !s_prj.losses_given().iter().any(|(code, _)| *code == LossCode::ApproximatedDatum),
            "kept .prj must not emit ApproximatedDatum: {:?}",
            s_prj.losses_given()
        );
        let utm_layer = s_prj.map().layer_by_name("Sites").expect("Sites loaded");
        assert_eq!(utm_layer.dataset.crs, Some(rustgis_data::raster::Crs::Epsg(32637)));
        let utm_ext = utm_layer.extent();
        assert!((utm_ext.min_x - 39.0).abs() < 0.05 && (utm_ext.min_y - 55.0).abs() < 0.05, "expected near (39E, 55N): {utm_ext:?}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When `<projectCrs>` holds an unreadable definition and `mapcanvas/destinationsrs` holds a
    /// usable system (EPSG:3857), the project imports in the canvas's system and emits exactly one
    /// `approximated.map-projection` notice naming the substitution; with no `<projectCrs>`, the
    /// canvas's system is used silently.
    #[test]
    fn qgis_import_reports_unreadable_project_crs_substituted_by_canvas_crs() {
        let qgs = r#"<qgis version="3.40.0">
            <projectCrs><spatialrefsys><authid>USER:100009</authid><wkt>not valid wkt</wkt></spatialrefsys></projectCrs>
            <mapcanvas><destinationsrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></destinationsrs></mapcanvas>
            <projectlayers/>
        </qgis>"#;
        let mut s = Session::new(crate::Project::default());
        let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
        assert_eq!(s.map().projection, rustgis_map::Projection::WebMercator, "{out}");
        let notes = out["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "expected one substitution notice: {out}");
        assert_eq!(notes[0]["layer"], "", "{out}");
        assert_eq!(notes[0]["loss"], LossCode::ApproximatedMapProjection.spec().id, "{out}");
        let text = notes[0]["text"].as_str().unwrap();
        assert!(
            text.contains("USER:100009") && text.contains("WKT:") && text.contains("EPSG:3857") && text.contains("map canvas"),
            "notice should name failed projectCrs and canvas substitution: {text}"
        );
        let losses: Vec<_> = s.losses_given().iter().filter(|(c, _)| *c == LossCode::ApproximatedMapProjection).collect();
        assert_eq!(losses.len(), 1, "{losses:?}");

        // Clean control: without `<projectCrs>` (QGIS 2 style), `destinationsrs` is used silently.
        let clean = r#"<qgis version="2.18.0">
            <mapcanvas><destinationsrs><spatialrefsys><authid>EPSG:3857</authid></spatialrefsys></destinationsrs></mapcanvas>
            <projectlayers/>
        </qgis>"#;
        let mut s_clean = Session::new(crate::Project::default());
        let out_clean = s_clean.run("project.importQgis", &json!({"text": clean})).unwrap();
        assert_eq!(s_clean.map().projection, rustgis_map::Projection::WebMercator, "{out_clean}");
        assert!(out_clean["notes"].as_array().unwrap().is_empty(), "expected no notice without failed projectCrs: {out_clean}");
        assert!(s_clean.losses_given().is_empty(), "{:?}", s_clean.losses_given());
    }

    /// When `<projectCrs>` holds an unreadable definition and `mapcanvas/destinationsrs` holds no
    /// usable system, a usable legacy `properties/SpatialRefSys/ProjectCrs` stands in with exactly
    /// one `approximated.map-projection` notice naming the substitution; with no legacy element
    /// either, the project falls back to Web Mercator with one notice; with no `<projectCrs>`, the
    /// legacy system is used silently.
    #[test]
    fn qgis_import_reports_unreadable_project_crs_substituted_by_legacy_crs() {
        for canvas_xml in [
            "",
            "<mapcanvas><destinationsrs><spatialrefsys><authid>USER:100010</authid><wkt>bad canvas wkt</wkt></spatialrefsys></destinationsrs></mapcanvas>",
        ] {
            let qgs = format!(
                r#"<qgis version="3.40.0">
                <projectCrs><spatialrefsys><authid>USER:100009</authid><wkt>not valid wkt</wkt></spatialrefsys></projectCrs>
                {canvas_xml}
                <properties><SpatialRefSys><ProjectCrs type="QString">EPSG:32633</ProjectCrs></SpatialRefSys></properties>
                <projectlayers/>
            </qgis>"#
            );
            let mut s = Session::new(crate::Project::default());
            let out = s.run("project.importQgis", &json!({"text": qgs})).unwrap();
            assert_eq!(s.map().projection, rustgis_map::Projection::Custom("EPSG:32633".into()), "{out}");
            let notes = out["notes"].as_array().unwrap();
            assert_eq!(notes.len(), 1, "expected one substitution notice: {out}");
            assert_eq!(notes[0]["layer"], "", "{out}");
            assert_eq!(notes[0]["loss"], LossCode::ApproximatedMapProjection.spec().id, "{out}");
            let text = notes[0]["text"].as_str().unwrap();
            assert!(
                text.contains("USER:100009") && text.contains("WKT:") && text.contains("EPSG:32633") && text.contains("legacy ProjectCrs"),
                "notice should name failed projectCrs and legacy substitution: {text}"
            );
            let losses: Vec<_> = s.losses_given().iter().filter(|(c, _)| *c == LossCode::ApproximatedMapProjection).collect();
            assert_eq!(losses.len(), 1, "{losses:?}");
        }

        // Clean control: without `<projectCrs>` or canvas CRS, legacy `ProjectCrs` is used silently.
        let clean = r#"<qgis version="2.18.0">
            <properties><SpatialRefSys><ProjectCrs type="QString">EPSG:32633</ProjectCrs></SpatialRefSys></properties>
            <projectlayers/>
        </qgis>"#;
        let mut s_clean = Session::new(crate::Project::default());
        let out_clean = s_clean.run("project.importQgis", &json!({"text": clean})).unwrap();
        assert_eq!(s_clean.map().projection, rustgis_map::Projection::Custom("EPSG:32633".into()), "{out_clean}");
        assert!(out_clean["notes"].as_array().unwrap().is_empty(), "expected no notice without failed projectCrs: {out_clean}");
        assert!(s_clean.losses_given().is_empty(), "{:?}", s_clean.losses_given());

        // Without any usable legacy element either, falls back to Web Mercator with one notice as before.
        let no_legacy = r#"<qgis version="3.40.0">
            <projectCrs><spatialrefsys><authid>USER:100009</authid><wkt>not valid wkt</wkt></spatialrefsys></projectCrs>
            <projectlayers/>
        </qgis>"#;
        let mut s_none = Session::new(crate::Project::default());
        let out_none = s_none.run("project.importQgis", &json!({"text": no_legacy})).unwrap();
        assert_eq!(s_none.map().projection, rustgis_map::Projection::WebMercator, "{out_none}");
        let notes = out_none["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1, "expected one Web Mercator fallback notice: {out_none}");
        assert_eq!(notes[0]["layer"], "", "{out_none}");
        assert_eq!(notes[0]["loss"], LossCode::ApproximatedMapProjection.spec().id, "{out_none}");
        let text = notes[0]["text"].as_str().unwrap();
        assert!(
            text.contains("USER:100009") && text.contains("WKT:") && text.contains("Web Mercator"),
            "notice should name failed projectCrs and Web Mercator fallback: {text}"
        );
        let losses: Vec<_> = s_none.losses_given().iter().filter(|(c, _)| *c == LossCode::ApproximatedMapProjection).collect();
        assert_eq!(losses.len(), 1, "{losses:?}");
    }
}
