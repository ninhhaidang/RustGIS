//! Large GeoJSON FeatureCollections read in place, a view at a time.
//!
//! Opening reads the file once, a feature at a time, keeping each feature's place in the file and
//! bounding box (28 bytes a feature) and working out the schema; a read picks the features whose
//! boxes meet the request and parses just those from the file again. A file up to
//! [`io::BYTES_FLOOR`](crate::io::BYTES_FLOOR) is read into memory for that one pass (the quickest
//! way); a larger one is read through a buffer, so it's never held whole. Smaller files are loaded
//! whole by `io::read_path`.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use super::{Batch, FeatureSource, Reproject, Request, Sampler, SourceInfo, clamp_limit, stride};
use crate::columns::CellBytes;
use crate::io::{
    FeatureSink, Schema, declared_crs, geojson_attrs, geojson_decoded_bytes, geojson_geometry, geojson_geometry_workspace,
    geojson_has_extra, geojson_shape, json_decode_workspace, json_decode_workspace_bound, latitude_past_poles, swapped_latitude_note,
};
use crate::provenance::FileVersion;
use crate::{DataError, Feature, GeometryType, Result};
use rustgis_geom::Extent;
use serde_json::Value as Json;

fn bad(msg: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("GeoJSON: {msg}"))
}

/// GeoJSON files larger than this are read in place (smaller ones load whole faster).
pub const IN_PLACE_ABOVE: u64 = 32 << 20;

/// Where a feature's text is in the file.
#[derive(Clone, Copy)]
struct Place {
    offset: u64,
    len: u32,
}

/// A GeoJSON FeatureCollection read in place.
pub struct GeoJsonSource {
    info: SourceInfo,
    path: PathBuf,
    version: FileVersion,
    places: Vec<Place>,
    /// Each feature's box in the file's own coordinates, rounded outward (NaN for a feature
    /// without geometry).
    boxes: Vec<[f32; 4]>,
    /// Each feature's box in longitude/latitude, rounded outward, populated when the file declares
    /// a projected coordinate system so a view that cannot be bounded in that system still skips
    /// out-of-view features without re-parsing the whole file on every read.
    lonlat_boxes: Vec<[f32; 4]>,
    /// The coordinate system the file declares (its `crs`), converting what's read to
    /// longitude/latitude.
    reproject: Reproject,
    /// Features left out when it was opened for geometry that couldn't be read.
    unreadable: usize,
    /// Whether any feature skipped at open had a `GeometryCollection` geometry.
    skipped_collection: bool,
    /// The features (by place) kept with a place that can't be given in longitude/latitude: in a
    /// whole read and a read of a box in its own system, but no read of a box in
    /// longitude/latitude, which they meet none of. Sorted.
    unplaced: Vec<u32>,
    /// The guard it was opened under, checked again at each read ([`crate::open_guard::Kept`]).
    guard: crate::open_guard::Kept,
}

/// The features of a file as it's scanned.
#[derive(Default)]
struct Scan {
    schema: Schema,
    places: Vec<Place>,
    boxes: Vec<[f32; 4]>,
    extent: Extent,
    /// Points, lines and polygons seen.
    kinds: [usize; 3],
    skipped: usize,
    skipped_collection: bool,
    /// Features, as the file gives them, with a latitude past the poles.
    swapped: usize,
    /// Features with more numbers in a position than x, y and a height, which reading drops.
    extra: usize,
    /// The features that name a property first, read again for the order of their keys once the
    /// scan is done ([`order_fields`]): a parsed feature holds them sorted (#4196).
    naming: Vec<Naming>,
    /// Features [`paced`](Scan::pace) so far, and the byte the progress was counted to.
    paced: usize,
    paced_to: u64,
    /// Cancel was pressed: the scan stops.
    stopped: bool,
    /// A feature names a LAS or LAZ file among its assets ([`crate::vpc::NAMES_POINT_CLOUDS`]).
    names_point_clouds: bool,
}

/// Features between looks at Cancel (and progress counts) while a file is scanned or converted.
const PACE: usize = 4096;

impl Scan {
    /// Says the scan has come `at` bytes into the file, and looks at Cancel: at the first feature
    /// and every [`PACE`] after it (#2446).
    fn pace(&mut self, at: u64) -> Result<()> {
        let n = self.paced;
        self.paced += 1;
        if !n.is_multiple_of(PACE) {
            return Ok(());
        }
        let done = at.saturating_sub(self.paced_to);
        self.paced_to = self.paced_to.max(at);
        crate::progress::step(usize::try_from(done).unwrap_or(usize::MAX))
    }

    /// One element of `"features"`, read from `len` bytes at `offset` (with the comma and
    /// whitespace before it).
    fn feature(&mut self, f: &Json, offset: u64, len: u64) {
        self.names_point_clouds |= crate::vpc::names_point_cloud(f);
        // Other values than objects are kept as features without geometry or values, as when
        // read whole, so features have the same ids both ways.
        // Every feature's properties count in the schema, those with unreadable geometry too.
        if let Some(props) = f.get("properties").and_then(Json::as_object) {
            let known = self.schema.len();
            for (k, v) in props {
                self.schema.see(k, v);
            }
            if self.schema.len() > known {
                self.naming.push(match u32::try_from(len) {
                    Ok(len) => Naming::At(Place { offset, len }),
                    // Too long for a place (and skipped below), but its keys still keep their
                    // place among the others.
                    Err(_) => Naming::Long { offset, len },
                });
            }
        }
        let Ok(geom) = geojson_geometry(f) else {
            self.skipped += 1;
            if f.pointer("/geometry/type").and_then(Json::as_str) == Some("GeometryCollection") {
                self.skipped_collection = true;
            }
            return;
        };
        let Ok(len) = u32::try_from(len) else {
            self.skipped += 1;
            return;
        };
        let b = match &geom {
            Some(g) => {
                // Only a geometry kept counts.
                self.extra += usize::from(geojson_has_extra(f));
                let e = g.extent();
                self.swapped += usize::from(latitude_past_poles(g));
                self.extent = self.extent.union(&e);
                if let Some(slot) = self.kinds.get_mut(kind_slot(g.kind())) {
                    *slot += 1;
                }
                outward(&e)
            }
            None => [f32::NAN; 4],
        };
        self.places.push(Place { offset, len });
        self.boxes.push(b);
    }
}

/// Where in [`Scan::kinds`] a kind of geometry is counted.
fn kind_slot(kind: GeometryType) -> usize {
    match kind {
        GeometryType::Point => 0,
        GeometryType::Polyline => 1,
        _ => 2,
    }
}

/// An extent as `f32`s, rounded outward (NaN when it isn't finite, so no request meets it).
fn outward(e: &Extent) -> [f32; 4] {
    if e.is_empty() || ![e.min_x, e.min_y, e.max_x, e.max_y].iter().all(|v| v.is_finite()) {
        return [f32::NAN; 4];
    }
    let down = |v: f64| {
        let f = v as f32;
        if f64::from(f) > v { f.next_down() } else { f }
    };
    let up = |v: f64| {
        let f = v as f32;
        if f64::from(f) < v { f.next_up() } else { f }
    };
    [down(e.min_x), down(e.min_y), up(e.max_x), up(e.max_y)]
}

/// Rounds a request extent outward to `f32`, keeping infinite bounds (such as
/// [`Extent::whole_plane`]) as `f32` infinities instead of turning them into `NaN`.
fn request_box(e: &Extent) -> [f32; 4] {
    if e.is_empty() || [e.min_x, e.min_y, e.max_x, e.max_y].iter().any(|v| v.is_nan()) {
        return [f32::NAN; 4];
    }
    let down = |v: f64| {
        if !v.is_finite() {
            return v as f32;
        }
        let f = v as f32;
        if f64::from(f) > v { f.next_down() } else { f }
    };
    let up = |v: f64| {
        if !v.is_finite() {
            return v as f32;
        }
        let f = v as f32;
        if f64::from(f) < v { f.next_up() } else { f }
    };
    [down(e.min_x), down(e.min_y), up(e.max_x), up(e.max_y)]
}

fn not_a_collection() -> DataError {
    DataError::Unsupported("only GeoJSON FeatureCollections are read in place".into())
}

/// A file opened as a collection, or the text already read from a small file that must be loaded whole.
pub enum OpenedGeoJson {
    Collection(Box<GeoJsonSource>),
    Whole(String),
}

impl GeoJsonSource {
    /// Opens a GeoJSON FeatureCollection. Other GeoJSON documents (a single feature, a bare
    /// geometry) and TopoJSON aren't read in place: they fail here, to be read whole.
    pub fn open_path(path: &Path, name: &str) -> Result<GeoJsonSource> {
        Self::open_with(path, name, crate::io::BYTES_FLOOR)
    }

    /// Opens a linked collection with known property names first, in saved layer order.
    /// Other properties keep their inferred order. Missing names and changed types remain
    /// visible in the fresh schema for the caller to reject. Every read decodes by property
    /// name in this same order.
    pub(super) fn open_path_for_fields(path: &Path, name: &str, saved: &[crate::Field]) -> Result<Self> {
        let mut source = Self::open_path(path, name)?;
        if !saved.is_empty() {
            let positions: std::collections::HashMap<_, _> = saved.iter().enumerate().map(|(i, field)| (field.name.as_str(), i)).collect();
            source.info.fields.sort_by_cached_key(|field| positions.get(field.name.as_str()).copied().unwrap_or(usize::MAX));
        }
        Ok(source)
    }

    /// [`open_path`](Self::open_path), reading a file of at most `in_memory` bytes into memory to
    /// scan it, and a larger one through a buffer.
    pub(crate) fn open_with(path: &Path, name: &str, in_memory: u64) -> Result<GeoJsonSource> {
        match Self::open_or_read_with(path, name, in_memory)? {
            OpenedGeoJson::Collection(source) => Ok(*source),
            OpenedGeoJson::Whole(_) => Err(not_a_collection()),
        }
    }

    /// Opens a collection or returns the bytes already read, up to the whole-file size floor.
    pub fn open_or_read(path: &Path, name: &str) -> Result<OpenedGeoJson> {
        Self::open_or_read_with(path, name, crate::io::BYTES_FLOOR)
    }

    fn open_or_read_with(path: &Path, name: &str, in_memory: u64) -> Result<OpenedGeoJson> {
        use serde::de::DeserializeSeed;
        let mut file = crate::provenance::open(path)?;
        let version = FileVersion::of(&file.metadata()?);
        let mut scan = Scan::default();
        // How far the scan has come, in bytes of the file; Cancel stops it, said as such rather than
        // as the JSON error it ends with.
        crate::progress::begin(usize::try_from(version.len()).unwrap_or(usize::MAX));
        let failed = |e: serde_json::Error| if crate::progress::check().is_err() { DataError::Cancelled } else { bad(e) };
        let (rest, members) = if version.len() <= in_memory {
            let mut text = String::new();
            file.read_to_string(&mut text)?;
            crate::provenance::buffer(path, &file, text.as_bytes());
            // Its objects and vertices would all become a JSON tree, only to be refused below.
            if crate::cityjson::looks_like_cityjson(&text) {
                return Ok(OpenedGeoJson::Whole(text));
            }
            let (rest, members) = crate::io::stream_features(&text, &mut InText { scan: &mut scan, start: text.as_ptr() as usize })
                .map_err(|e| match e {
                    crate::io::GeoJsonStreamError::Syntax(e) => failed(e),
                    crate::io::GeoJsonStreamError::Read(e) => e,
                })?;
            if rest.get("type").and_then(Json::as_str) != Some("FeatureCollection") {
                return Ok(OpenedGeoJson::Whole(text));
            }
            (rest, members)
        } else {
            let read = std::rc::Rc::new(std::cell::Cell::new(0u64));
            let input = Counting { inner: BufReader::with_capacity(BUFFER, &mut file), read: read.clone() };
            let mut de = serde_json::Deserializer::from_reader(input);
            let rest = Top { scan: &mut scan, read }.deserialize(&mut de).map_err(failed)?;
            // Only whitespace may follow, as when read whole.
            de.end().map_err(failed)?;
            rest
        };
        if rest.get("type").and_then(Json::as_str) != Some("FeatureCollection") {
            return Err(not_a_collection());
        }
        let mut notes = crate::loss::Notes::new();
        members.report(scan.skipped, &mut notes);
        // A virtual point cloud's list under another name is read as its tiles' outlines, and said.
        if scan.names_point_clouds {
            notes.push(crate::loss::Note::plain(crate::vpc::NAMES_POINT_CLOUDS));
        }
        let reproject = Reproject::known(declared_crs(&rest, &mut notes)?);
        // The declaration may come after the features, so only now can each be tried: those with
        // a place the declared system can't give in longitude/latitude are counted and said, and
        // kept as the file holds them (they don't draw), as when the file is read whole; the
        // extent in longitude/latitude is that of the rest.
        let mut extent = scan.extent;
        let mut unplaced = Vec::new();
        let mut lonlat_boxes = Vec::new();
        if let Some(t) = reproject.transformer() {
            let crs = reproject.crs();
            file.rewind()?;
            let pass = convert_pass(&mut file, &scan.places, t)?;
            extent = pass.extent;
            notes.extend(crate::io::kept_unplaced_note("features", pass.unplaced, pass.placed == 0, crs));
            notes.extend(crate::io::beyond_lonlat_note("features", pass.beyond, crs));
            unplaced = pass.unplaced_at;
            lonlat_boxes = pass.lonlat_boxes;
        } else {
            // Only coordinates read as they are can be longitude/latitude with the two swapped;
            // a declared system's features were converted above, and those that don't fit left out.
            notes.extend(swapped_latitude_note(scan.swapped));
        }
        // The kind most features have, as a layer read whole takes.
        let geometry_type = match scan.kinds.iter().enumerate().max_by_key(|(_, n)| **n) {
            Some((_, 0)) | None => GeometryType::None,
            Some((0, _)) => GeometryType::Point,
            Some((1, _)) => GeometryType::Polyline,
            Some(_) => GeometryType::Polygon,
        };
        let mut fields = scan.schema.fields();
        order_fields(&mut file, &scan.naming, &mut fields)?;
        // Last, as a read of the whole file notes it.
        if scan.extra > 0 {
            notes.push(crate::io::extra_numbers_dropped(scan.extra));
        }
        let info = SourceInfo {
            name: name.to_string(),
            format: "GeoJSON",
            geometry_type,
            fields,
            extent,
            count: Some(scan.places.len() as u64),
            crs: reproject.label(),
            indexed: false,
            notes,
            zm_dropped: scan.extra > 0,
            crs_block: reproject.vertical(),
        };
        let unreadable = scan.skipped;
        let skipped_collection = scan.skipped_collection;
        version.check(&file, "GeoJSON")?;
        Ok(OpenedGeoJson::Collection(Box::new(GeoJsonSource {
            guard: crate::open_guard::Kept::now(),
            info,
            path: path.to_path_buf(),
            version,
            places: scan.places,
            boxes: scan.boxes,
            lonlat_boxes,
            reproject,
            unreadable,
            skipped_collection,
            unplaced,
        })))
    }

    /// The features a request matches, in file order: every one without an extent; otherwise
    /// those whose boxes meet it (features without geometry never do). `extent` is in the file's
    /// own coordinates; when it is `None` while `lonlat_fallback` is `Some`, filters against the
    /// cached longitude/latitude boxes so an unprojectable view still avoids re-parsing the whole
    /// file.
    fn matches(&self, extent: Option<Extent>, lonlat_fallback: Option<Extent>, lonlat_view: bool) -> impl Iterator<Item = u32> + '_ {
        self.candidates(extent, lonlat_fallback, lonlat_view).filter_map(|(i, matches)| matches.then_some(i))
    }

    /// Walks every index entry, exposing rejected entries too so a full visit can count
    /// progress and check Cancel even across a long stretch outside the requested extent.
    /// A `lonlat_view` (a box given in longitude/latitude) leaves out the features kept with no
    /// place there before they are counted or sampled.
    fn candidates(
        &self,
        extent: Option<Extent>,
        lonlat_fallback: Option<Extent>,
        lonlat_view: bool,
    ) -> impl Iterator<Item = (u32, bool)> + '_ {
        let (boxes, active) = match (extent, lonlat_fallback) {
            (Some(e), _) => (&self.boxes, Some(e)),
            (None, Some(e)) if self.lonlat_boxes.len() == self.boxes.len() => (&self.lonlat_boxes, Some(e)),
            _ => (&self.boxes, None),
        };
        // Rounded outward to f32: never past a box rounded outward that meets the extent, while
        // preserving infinite request bounds such as `Extent::whole_plane()`.
        let e = active.map(|e| (e.is_empty(), request_box(&e)));
        boxes.iter().enumerate().map(move |(i, b)| {
            let in_box = match e {
                None => true,
                Some((true, _)) => false,
                Some((false, [x0, y0, x1, y1])) => b[0] <= x1 && b[2] >= x0 && b[1] <= y1 && b[3] >= y0,
            };
            (i as u32, in_box && !(lonlat_view && self.unplaced.binary_search(&(i as u32)).is_ok()))
        })
    }
}

/// Bytes read ahead from the file: features near each other in a read share a fill.
const BUFFER: usize = 1 << 20;

impl GeoJsonSource {
    fn visit_rows(&self, extent: Option<Extent>, mut rows: super::chunk_memory::ReadRows<'_>) -> Result<Batch> {
        let req = Request { extent, limit: usize::MAX, own: None };
        let native = extent.and_then(|e| self.reproject.extent_from_lonlat(&e));
        rows.check_workspace(crate::memory::allocation_block(BUFFER))?;
        self.guard.check(&self.path)?;
        let mut f = BufReader::with_capacity(BUFFER, crate::provenance::open(&self.path)?);
        self.version.check(f.get_ref(), "GeoJSON")?;
        let mut pos = 0;
        let mut buf = Vec::new();
        let mut batch = Batch { complete: true, ..Batch::default() };
        let block = crate::memory::allocation_block;
        crate::progress::begin(self.places.len());
        for (i, matches) in self.candidates(native, extent, extent.is_some()) {
            crate::progress::step(1)?;
            if !matches {
                continue;
            }
            let Some(place) = self.places.get(i as usize) else {
                batch.skipped += 1;
                continue;
            };
            if rows.is_whole() {
                let size = place.len as usize;
                // Keep the usual buffer across similar records. Release a much larger one
                // before checking the workspace for this feature's text and decoded values.
                if buf.capacity() >= BUFFER && buf.capacity() > size.saturating_add(size / 2) {
                    buf = Vec::new();
                }
                if size > buf.capacity() {
                    let new_workspace = block(f.capacity()).saturating_add(block(size));
                    if rows.check_workspace(new_workspace.saturating_add(block(buf.capacity()))).is_err() {
                        // The next record overwrites all of the previous text.
                        buf = Vec::new();
                        rows.check_workspace(new_workspace)?;
                    }
                    buf.try_reserve_exact(size - buf.len()).map_err(|_| bad("not enough memory for a feature's text"))?;
                }
            }
            if !load_place(&mut f, &mut pos, &mut buf, place) {
                batch.skipped += 1;
                continue;
            }
            let buffers = block(f.capacity()).saturating_add(block(buf.capacity()));
            let raw = place_text(&buf);
            if rows.is_whole() {
                let check = |decode| rows.check_workspace(buffers.saturating_add(decode));
                if check(json_decode_workspace_bound(raw.len())).is_err() {
                    check(json_decode_workspace(raw))?;
                }
            }
            let Ok(mut json) = serde_json::from_slice::<Json>(raw) else {
                batch.skipped += 1;
                continue;
            };
            let decoder = if rows.is_whole() {
                let bytes = buffers.saturating_add(geojson_decoded_bytes(&json));
                rows.check_workspace(bytes.saturating_add(geojson_geometry_workspace(&json)))?;
                bytes
            } else {
                0
            };
            match self.feature_geometry(&json, &req, || true)? {
                Ok(Some(geometry)) => {
                    let live = decoder.saturating_add(geometry.heap_bytes(&block));
                    let attrs = geojson_attrs(&mut json, &self.info.fields, |bytes| rows.check_workspace(live.saturating_add(bytes)))?;
                    batch.matched += 1;
                    drop(json);
                    let feature = Feature::with_shape(u64::from(i) + 1, geometry, attrs);
                    rows.push(feature, || buffers)?;
                }
                Err(()) => batch.skipped += 1,
                Ok(None) => {}
            }
        }
        rows.finish()?;
        self.version.check(f.get_ref(), "GeoJSON")?;
        Ok(batch)
    }
    /// Re-reads the verified opened file version through the bounded whole-file collection
    /// importer when open-time indexing skipped a `GeometryCollection`, bounded by `budget`.
    fn materialize_collections_within(&self, budget: usize) -> Result<Option<(crate::Dataset, crate::ReadReport)>> {
        if !self.skipped_collection {
            return Ok(None);
        }
        self.guard.check(&self.path)?;
        let mut file = crate::provenance::open(&self.path)?;
        self.version.check(&file, "GeoJSON")?;
        let file_bytes = usize::try_from(self.version.len()).ok().map(crate::memory::allocation_block);
        let Some(remaining) = file_bytes.and_then(|bytes| budget.checked_sub(bytes)) else {
            return Ok(None);
        };
        if self.version.len() > crate::io::max_bytes() || remaining == 0 {
            return Ok(None);
        }
        let mut text = String::new();
        std::io::Read::by_ref(&mut file).take(self.version.len().saturating_add(1)).read_to_string(&mut text)?;
        self.version.check(&file, "GeoJSON")?;
        crate::provenance::buffer(&self.path, &file, text.as_bytes());
        let remaining = budget.saturating_sub(crate::memory::allocation_block(text.capacity()));
        if remaining == 0 {
            return Ok(None);
        }
        match crate::io::read_geojson_collections_within(&text, &self.info.name, remaining) {
            Err(DataError::Cancelled) => Err(DataError::Cancelled),
            Ok((ds, report)) if report.skipped < self.unreadable => Ok(Some((ds, report))),
            Ok(_) | Err(_) => Ok(None),
        }
    }
}

impl FeatureSource for GeoJsonSource {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// The unchanged file's open-time scan excluded unreadable features before numbering places.
    fn window_row_order(&self, batch: &Batch) -> Option<super::WindowRowOrder> {
        let metadata = std::fs::metadata(&self.path).ok()?;
        (batch.skipped == 0 && self.version == FileVersion::of(&metadata)).then_some(super::WindowRowOrder::IdsStartingAt(1))
    }

    fn reads_own_box(&self) -> bool {
        true
    }

    /// Its own system, in which it gives its features as the file holds them.
    fn coord_crs(&self) -> crate::raster::Crs {
        self.reproject.crs()
    }

    fn skipped_at_open(&self) -> usize {
        self.unreadable
    }

    /// Re-reads the verified opened file version through the bounded whole-file collection
    /// importer when open-time indexing skipped a `GeometryCollection`.
    fn materialize_collections(&self) -> Result<Option<(crate::Dataset, crate::ReadReport)>> {
        if !self.skipped_collection {
            return Ok(None);
        }
        let reserved = super::read_budget::reserve();
        let budget = usize::try_from(reserved.bytes()).unwrap_or(usize::MAX);
        self.materialize_collections_within(budget)
    }

    /// Counted when it was opened, as a file read whole counts them.
    fn says_unplaced_at_open(&self) -> bool {
        true
    }

    fn visits_extent_chunks(&self) -> bool {
        true
    }

    /// Visits the matching file records in order and retains only one batch of decoded rows.
    /// A changed file invalidates the saved bounds and offsets, even for records the bounds
    /// would skip. A successful visit uses the same file version as the index.
    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.visit_rows(extent, super::chunk_memory::ReadRows::Chunks(chunks))
    }

    fn visit_whole_rows(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.visit_rows(None, super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None }))
    }

    /// Reads a bounded sample; when native bounds are refused, filters geometry before sampling,
    /// counting records and checking Cancel between them. A whole read (no extent, every match:
    /// Add Data loading the file) counts and looks at Cancel likewise; other reads look at Cancel
    /// every [`PACE`] features. Samples use this row cap. The linked whole reader applies
    /// its separate workspace budget in [`Self::visit_rows`].
    fn read(&self, req: &Request) -> Result<Batch> {
        self.read_sample(req, |_| Ok(()))
    }
}

enum SampleFeature {
    Kept(Feature),
    Excluded,
    Unreadable,
}

impl GeoJsonSource {
    fn read_sample(&self, req: &Request, check_attrs: impl Fn(usize) -> Result<()>) -> Result<Batch> {
        let limit = clamp_limit(req.limit);
        // Counted first, then sampled, unless the native box is refused: no list of every match.
        let extent = self.reproject.request_box(req);
        // Preserve ordinary candidate counts; a refused view needs a geometry scan to count.
        if limit == 0 && req.extent.is_some() && extent.is_none() {
            return Err(super::unbounded_count());
        }
        // A box given in longitude/latitude: features with no place there don't meet it.
        let lonlat_view = req.extent.is_some() && self.reproject.own_box(req).is_none();
        let lonlat_fallback = lonlat_view.then_some(req.extent).flatten();
        let matched = self.matches(extent, lonlat_fallback, lonlat_view).count();
        // A refused native box needs geometry filtering before sampling, just as an unindexed source does.
        let late = req.extent.is_some() && extent.is_none();
        let step = if late { 1 } else { stride(matched as u64, limit).max(1) as usize };
        let mut sample = Sampler::new(limit);
        self.guard.check(&self.path)?;
        let mut f = BufReader::with_capacity(BUFFER, crate::provenance::open(&self.path)?);
        let mut pos = 0u64;
        let mut buf = Vec::new();
        let mut features = Vec::with_capacity(matched.div_ceil(step).min(limit));
        let mut skipped = 0;
        // A whole read counts its features as a refused box does; a view's sample only looks.
        let counted = late || (req.extent.is_none() && step == 1);
        if counted {
            crate::progress::begin(if late { matched } else { matched.min(limit) });
        }
        for (n, i) in
            self.matches(extent, lonlat_fallback, lonlat_view).step_by(step).take(if late { usize::MAX } else { limit }).enumerate()
        {
            if counted {
                crate::progress::step(1)?;
            } else if n.is_multiple_of(PACE) {
                crate::progress::check()?;
            }
            let feature = match self.read_feature((&mut f, &mut pos, &mut buf), i, req, || !late || sample.wants(), &check_attrs)? {
                SampleFeature::Kept(feature) => feature,
                SampleFeature::Unreadable => {
                    skipped += 1;
                    continue;
                }
                SampleFeature::Excluded => continue,
            };
            if late {
                sample.keep(feature);
            } else {
                features.push(feature);
            }
        }
        let (matched, complete) = if late {
            features = std::mem::take(&mut sample.items);
            (sample.seen(), sample.complete())
        } else {
            (matched as u64, step == 1)
        };
        Ok(Batch {
            features,
            matched,
            complete,
            skipped,
            unread_dates: Vec::new(),
            rounded_dates: Vec::new(),
            null_text: Vec::new(),
            notes: Default::default(),
            not_utf8: Vec::new(),
            every_row: None,
        })
    }
    /// Decodes one indexed record. A missing or malformed record is unreadable, while a
    /// record past the request's bounds (including rounding in the index) is excluded.
    fn read_feature(
        &self,
        (f, pos, buf): (&mut BufReader<File>, &mut u64, &mut Vec<u8>),
        i: u32,
        req: &Request,
        wanted: impl FnOnce() -> bool,
        check_attrs: impl Fn(usize) -> Result<()>,
    ) -> Result<SampleFeature> {
        let Some(mut json) = self.places.get(i as usize).and_then(|place| read_place(f, pos, buf, place)) else {
            return Ok(SampleFeature::Unreadable);
        };
        let geometry = match self.feature_geometry(&json, req, wanted)? {
            Ok(Some(geometry)) => geometry,
            Ok(None) => return Ok(SampleFeature::Excluded),
            Err(()) => return Ok(SampleFeature::Unreadable),
        };
        let attrs = geojson_attrs(&mut json, &self.info.fields, check_attrs)?;
        Ok(SampleFeature::Kept(Feature::with_shape(u64::from(i) + 1, geometry, attrs)))
    }

    /// A matching feature's optional geometry. A null shape still belongs in a whole read.
    fn feature_geometry(
        &self,
        json: &Json,
        req: &Request,
        wanted: impl FnOnce() -> bool,
    ) -> Result<std::result::Result<Option<Option<crate::Shape>>, ()>> {
        let Ok(shape) = geojson_shape(json)? else { return Ok(Err(())) };
        let geometry = shape.as_ref().map(crate::Shape::geometry);
        // Kept as the file holds it, in its own system; its own box answers a request given in
        // that system ([`Request::own`]), else its box in longitude/latitude. One without
        // geometry, or with a place that can't be given in longitude/latitude, doesn't meet a
        // box in longitude/latitude; a read with no box takes it.
        let own = self.reproject.own_box(req);
        let outside = match (own, req.extent) {
            (Some(r), _) => geometry.is_none_or(|g| !g.extent().intersects(&r)),
            (None, None) => false,
            (None, Some(r)) => {
                let placed = match (self.reproject.transformer(), geometry) {
                    (Some(t), Some(g)) => crate::io::places_lonlat_extent(g, t),
                    (None, g) => g.map(crate::Geometry::extent),
                    (_, None) => None,
                };
                placed.is_none_or(|e| !e.intersects(&r))
            }
        };
        Ok(Ok((!outside && wanted()).then_some(shape)))
    }
}

/// A feature that names a property first ([`Scan::naming`]).
enum Naming {
    /// Where it is, to read its keys in its text's order.
    At(Place),
    /// Where one too long for a [`Place`] is, its keys read as its text streams by.
    Long { offset: u64, len: u64 },
}

/// Puts `fields` in the order the features at `naming` first give their keys, as a file read
/// whole has them (#4196): each of those features is read again, its keys in its text's order.
/// One that can't be read again as it was (the file changed, or a read failed) fails the open.
/// It looks at Cancel at each feature but counts no progress: the scan's own count has spent
/// the total, and it reads at most one feature per field the file names.
fn order_fields(file: &mut std::fs::File, naming: &[Naming], fields: &mut [crate::Field]) -> Result<()> {
    if naming.is_empty() {
        return Ok(());
    }
    file.rewind()?;
    let mut f = BufReader::with_capacity(BUFFER, file);
    let (mut pos, mut buf) = (0u64, Vec::new());
    let mut first = std::collections::HashMap::new();
    for naming in naming {
        crate::progress::check()?;
        let place = match *naming {
            Naming::At(ref place) => place,
            Naming::Long { offset, len } => {
                let keys = long_property_keys(&mut f, offset, len)
                    .ok_or_else(|| bad("the file couldn't be read again as it was opened. Reopen the layer and try again"))?;
                pos = f.stream_position()?;
                for key in keys {
                    if !first.contains_key(key.as_str()) {
                        let at = first.len();
                        first.insert(key, at);
                    }
                }
                continue;
            }
        };
        if !load_place(&mut f, &mut pos, &mut buf, place) {
            return Err(bad("the file couldn't be read again as it was opened. Reopen the layer and try again"));
        }
        let text = std::str::from_utf8(place_text(&buf))
            .map_err(|_| bad("the file couldn't be read again as it was opened. Reopen the layer and try again"))?;
        for key in crate::io::property_keys(text) {
            if !first.contains_key(&*key) {
                first.insert(key.into_owned(), first.len());
            }
        }
    }
    fields.sort_by_key(|field| first.get(field.name.as_str()).copied().unwrap_or(usize::MAX));
    Ok(())
}

/// The keys of the `len` bytes of a feature's text at `offset` (with the comma and whitespace
/// before it), read as they stream by rather than held: `None` when they can't be read.
fn long_property_keys(f: &mut BufReader<impl Read + Seek>, offset: u64, len: u64) -> Option<Vec<String>> {
    use std::io::BufRead;
    f.seek(SeekFrom::Start(offset)).ok()?;
    let mut left = len;
    while left > 0 {
        match f.fill_buf().ok()?.first() {
            Some(b) if b.is_ascii_whitespace() || *b == b',' => {
                f.consume(1);
                left -= 1;
            }
            Some(_) => break,
            None => return None,
        }
    }
    crate::io::property_keys_from(f.take(left)).filter(|keys| !keys.is_empty())
}

/// The feature at `place`, read through `f` (at `pos`, which is kept up to date): `None` when the
/// file has changed since it was opened.
fn read_place(f: &mut BufReader<impl Read + Seek>, pos: &mut u64, buf: &mut Vec<u8>, place: &Place) -> Option<Json> {
    if load_place(f, pos, buf, place) { serde_json::from_slice(place_text(buf)).ok() } else { None }
}

fn load_place(f: &mut BufReader<impl Read + Seek>, pos: &mut u64, buf: &mut Vec<u8>, place: &Place) -> bool {
    // Ahead and near: through the buffer; otherwise a seek.
    let read = (|| -> std::io::Result<()> {
        match i64::try_from(place.offset.wrapping_sub(*pos)) {
            Ok(0) => {}
            Ok(d) if place.offset > *pos && d < BUFFER as i64 => f.seek_relative(d)?,
            _ => {
                f.seek(SeekFrom::Start(place.offset))?;
            }
        }
        buf.resize(place.len as usize, 0);
        f.read_exact(buf)
    })();
    if read.is_err() {
        // Where the file is now is unknown.
        *pos = u64::MAX;
        return false;
    }
    *pos = place.offset + u64::from(place.len);
    true
}

/// Past the comma and whitespace before the feature.
fn place_text(buf: &[u8]) -> &[u8] {
    buf.iter().position(|b| !b.is_ascii_whitespace() && *b != b',').and_then(|at| buf.get(at..)).unwrap_or_default()
}

/// What a pass over a file's features converts to longitude/latitude finds.
struct Pass {
    /// Features with geometry the transformer can't give in longitude/latitude (see
    /// [`crate::io::places_lonlat_extent`]), and those it can, with their box there.
    unplaced: usize,
    placed: usize,
    /// Those of them whose places come out beyond longitude/latitude.
    beyond: usize,
    /// Where the features with no place are, sorted.
    unplaced_at: Vec<u32>,
    /// The extent, in longitude/latitude, of every place that converts.
    extent: Extent,
    /// Each feature's longitude/latitude box, rounded outward (NaN when empty or unplaced).
    lonlat_boxes: Vec<[f32; 4]>,
}

/// A second pass over the file, made only for a declared coordinate system.
fn convert_pass(file: &mut File, places: &[Place], t: &crate::raster::Transformer) -> Result<Pass> {
    let mut f = BufReader::with_capacity(BUFFER, file);
    let (mut pos, mut buf) = (0u64, Vec::new());
    let mut pass = Pass {
        unplaced: 0,
        placed: 0,
        beyond: 0,
        unplaced_at: Vec::new(),
        extent: Extent::EMPTY,
        lonlat_boxes: vec![[f32::NAN; 4]; places.len()],
    };
    // Counted as a step of its own, a feature at a time every so many.
    crate::progress::begin(places.len());
    let mut read_failed = false;
    for (i, place) in places.iter().enumerate() {
        if i.is_multiple_of(PACE) {
            crate::progress::step(if i == 0 { 0 } else { PACE })?;
        }
        // A feature that can't be read now is left to the reads, which skip it.
        let Some(json) = read_place(&mut f, &mut pos, &mut buf, place) else {
            read_failed = true;
            continue;
        };
        if let Ok(Some(g)) = geojson_geometry(&json) {
            // The extent as a layer read whole gives it ([`crate::Dataset::lonlat_extent`]):
            // every place that converts to a finite one, beyond longitude/latitude too; each
            // place converted once.
            let (mut all, mut e) = (true, Extent::EMPTY);
            // Boxes and a count, the places kept as the file holds them: not a missing grid's loss.
            g.for_each_coord(|c| match t.to_lonlat_unnoted(c).filter(|l| l.is_finite()) {
                Some(l) => {
                    pass.extent.expand(l);
                    e.expand(l);
                }
                None => all = false,
            });
            if all {
                pass.placed += 1;
                pass.beyond += usize::from(e.beyond_lonlat());
                if let Some(slot) = pass.lonlat_boxes.get_mut(i) {
                    *slot = outward(&e);
                }
            } else {
                pass.unplaced += 1;
                pass.unplaced_at.push(i as u32);
            }
        }
    }
    if read_failed {
        // Do not cache partial longitude/latitude boxes when a transient read error occurred, so
        // later lonlat-fallback reads still retry the record instead of skipping it from a NaN slot.
        pass.lonlat_boxes.clear();
    }
    Ok(pass)
}

/// A reader counting the bytes read through it, for features' places in the file. The JSON reader
/// takes a byte at a time and looks at most one ahead, which it doesn't after a feature's last
/// byte, so the count after one is where it ends.
struct Counting<R> {
    inner: R,
    read: std::rc::Rc<std::cell::Cell<u64>>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.read.set(self.read.get() + n as u64);
        Ok(n)
    }
}

/// The top level of the file: its members, but for `"features"`, which are scanned as they're
/// read.
struct Top<'a> {
    scan: &'a mut Scan,
    read: std::rc::Rc<std::cell::Cell<u64>>,
}

impl<'de> serde::de::DeserializeSeed<'de> for Top<'_> {
    type Value = (serde_json::Map<String, Json>, crate::io::FeatureMembers);

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_map(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Top<'_> {
    type Value = (serde_json::Map<String, Json>, crate::io::FeatureMembers);

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a GeoJSON FeatureCollection")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
        let mut rest = serde_json::Map::new();
        let mut members = crate::io::FeatureMembers::default();
        while let Some(key) = map.next_key::<String>()? {
            if key == "features" {
                // The last of repeated members wins, as when read whole.
                *self.scan = Scan::default();
                let count = map.next_value_seed(Elements { scan: &mut *self.scan, read: self.read.clone() })?;
                members.record(count);
            } else if key == "type" || key == "crs" {
                rest.insert(key, map.next_value()?);
            } else {
                // All that's looked at above: another document's members, such as a CityJSON
                // model's objects and vertices, mustn't become a JSON tree only to be refused.
                map.next_value::<serde::de::IgnoredAny>()?;
            }
        }
        Ok((rest, members))
    }
}

/// The `"features"` array, a feature at a time.
struct Elements<'a> {
    scan: &'a mut Scan,
    read: std::rc::Rc<std::cell::Cell<u64>>,
}

impl<'de> serde::de::DeserializeSeed<'de> for Elements<'_> {
    type Value = u64;

    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> serde::de::Visitor<'de> for Elements<'_> {
    type Value = u64;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an array of features")
    }

    /// Scans each feature with its place in the file, ending with an error once Cancel is pressed.
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error> {
        let mut count = 0;
        loop {
            let start = self.read.get();
            let Some(f) = seq.next_element::<Json>()? else { break };
            count += 1;
            self.scan.feature(&f, start, self.read.get().saturating_sub(start));
            self.scan.pace(self.read.get()).map_err(|_| serde::de::Error::custom("cancelled"))?;
        }
        Ok(count)
    }
}

/// The scan of a file read into memory: each feature's place is where its text is in the file's.
struct InText<'a> {
    scan: &'a mut Scan,
    /// Where the file's text starts in memory.
    start: usize,
}

impl FeatureSink for InText<'_> {
    fn restart(&mut self) {
        *self.scan = Scan::default();
    }

    /// Scans one feature, its place where its text is in the file's; Cancel pressed stops the read.
    fn feature(&mut self, raw: &str) -> Result<()> {
        let offset = (raw.as_ptr() as usize).saturating_sub(self.start) as u64;
        match serde_json::from_str::<Json>(raw) {
            Ok(f) => self.scan.feature(&f, offset, raw.len() as u64),
            // Valid JSON, but with a number that doesn't fit.
            Err(_) => self.scan.skipped += 1,
        }
        if self.scan.pace(offset + raw.len() as u64).is_err() {
            self.scan.stopped = true;
        }
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.scan.stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ordering the fields fails when a feature that names them can't be read again, rather than
    /// leaving them sorted with nothing said (#4196).
    #[test]
    fn fields_are_not_left_unordered_when_a_naming_feature_cant_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("short.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let mut fields = vec![crate::Field::new("b", crate::FieldType::Integer), crate::Field::new("a", crate::FieldType::Integer)];
        let past_the_end = [Naming::At(Place { offset: 1000, len: 10 })];
        let error = order_fields(&mut file, &past_the_end, &mut fields).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(error.contains("couldn't be read again"), "{error}");
        assert!(order_fields(&mut file, &[], &mut fields).is_ok());
        // Nor when its text is no longer UTF-8 (the file changed since it was scanned).
        let bytes = b"{\"properties\":{\"a\":1,\"b\":\"\xff\"}}";
        std::fs::write(&path, bytes).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let whole = [Naming::At(Place { offset: 0, len: bytes.len() as u32 })];
        let error = order_fields(&mut file, &whole, &mut fields).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(error.contains("couldn't be read again"), "{error}");
        // A feature too long for a place keeps its keys' place among the others, in its text's
        // order, read as it streams by.
        let long = r#"{"properties":{"z":1,"a":2}}"#;
        let short = r#"{"properties":{"b":1}}"#;
        std::fs::write(&path, format!(" ,\n{long}{short}")).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        let mut fields: Vec<_> = ["b", "a", "z"].map(|n| crate::Field::new(n, crate::FieldType::Integer)).to_vec();
        let at = 3 + long.len() as u64;
        let naming = [Naming::Long { offset: 0, len: at }, Naming::At(Place { offset: at, len: short.len() as u32 })];
        order_fields(&mut file, &naming, &mut fields).unwrap();
        assert_eq!(fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["z", "a", "b"]);
        // One that can't be read again fails the open too.
        let past_the_end = [Naming::Long { offset: 1000, len: 10 }];
        assert!(order_fields(&mut file, &past_the_end, &mut fields).is_err());
    }

    /// A GeoJSON file read in place has its fields in the order its features first give them,
    /// read into memory or through a buffer (#4196), and each row's values under the right ones.
    #[test]
    fn geojson_in_place_fields_come_in_the_files_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fields.geojson");
        std::fs::write(
            &path,
            r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{"name":"a","zeta":1,"Beta":2,"alpha":3},"geometry":{"type":"Point","coordinates":[1,2]}},
            {"type":"Feature","properties":{"omega":1,"name":"b"},"geometry":{"type":"Point","coordinates":["x",4]}},
            {"type":"Feature","properties":{"Beta":5,"zed":1},"geometry":{"type":"Point","coordinates":[3,4]}}]}"#,
        )
        .unwrap();
        for limit in [0, u64::MAX] {
            let source = GeoJsonSource::open_with(&path, "fields", limit).unwrap();
            let names: Vec<_> = source.info().fields.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["name", "zeta", "Beta", "alpha", "omega", "zed"], "{limit}");
            let result = source.read(&Request::all()).unwrap();
            assert_eq!(result.features.len(), 2);
            assert_eq!(
                result.features[0].attrs[..4],
                [crate::Value::Text("a".into()), crate::Value::Int(1), crate::Value::Int(2), crate::Value::Int(3)]
            );
            assert_eq!(result.features[1].attrs[2], crate::Value::Int(5));
            assert_eq!(result.features[1].attrs[5], crate::Value::Int(1));
        }
    }

    #[test]
    fn geojson_linked_reports_overwritten_features() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.geojson");
        let clean = r#"{"type":"FeatureCollection","features":[{"geometry":null,"properties":{"id":3}}]}"#;
        let empty_then_populated = r#"{"type":"FeatureCollection","features":[],"features":[{"geometry":null,"properties":{"id":3}}]}"#;
        let duplicate =
            r#"{"type":"FeatureCollection","features":[{},{}],"features":[{}],"featur\u0065s":[{"geometry":null,"properties":{"id":3}}]}"#;
        for (text, lost) in [(clean, None), (empty_then_populated, None), (duplicate, Some(3))] {
            std::fs::write(&path, text).unwrap();
            for limit in [0, u64::MAX] {
                let source = GeoJsonSource::open_with(&path, "points", limit).unwrap();
                let result = source.read(&Request::all()).unwrap();
                assert_eq!(result.features.len(), 1);
                assert_eq!(result.features[0].attrs, [crate::Value::Int(3)]);
                if lost.is_none() {
                    assert!(source.info().notes.is_empty(), "{:?}", source.info().notes);
                }
                let expected = lost.map(|count| format!("Repeated GeoJSON \"features\" member: dropped {count} earlier features"));
                let notes = source.info().notes.iter().filter(|note| note.loss == Some(crate::loss::LossCode::DroppedFeature));
                assert_eq!(notes.map(|note| note.as_str()).collect::<Vec<_>>(), expected.as_deref().into_iter().collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn geojson_whole_read_releases_previous_text_when_growth_needs_the_room() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.geojson");
        let first = " ".repeat(330 << 10);
        let second = " ".repeat(480 << 10);
        std::fs::write(
            &path,
            format!(r#"{{"type":"FeatureCollection","features":[{{{first}"geometry":null}},{{{second}"geometry":null}}]}}"#),
        )
        .unwrap();
        let source = GeoJsonSource::open_path(&path, "records").unwrap();
        // The file buffer and either record fit, while both records together do not.
        let (_, features) = super::super::read_chunks(&source, (BUFFER + (600 << 10)) as u64, None).unwrap();
        assert_eq!(features.len(), 2);
    }

    #[test]
    fn geojson_whole_read_releases_spare_nested_text_capacity_between_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("records.geojson");
        let cell = serde_json::json!(vec!["x".repeat(1024); 63]);
        let row = format!(r#"{{"geometry":null,"properties":{{"nested":{cell}}}}}"#);
        let records = [row.as_str(); 12].join(",");
        std::fs::write(&path, format!(r#"{{"type":"FeatureCollection","features":[{records}]}}"#)).unwrap();
        let source = GeoJsonSource::open_path(&path, "records").unwrap();
        let (_, features) = super::super::read_chunks(&source, 2 << 20, None).unwrap();
        assert_eq!(features.len(), 12);
        let expected = crate::Value::Text(cell.to_string());
        assert_eq!(features.value(11, 0), &expected);
    }

    #[test]
    fn a_sample_attribute_refusal_ends_the_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("points.geojson");
        std::fs::write(
            &path,
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{"name":"one"}}]}"#,
        )
        .unwrap();
        let source = GeoJsonSource::open_path(&path, "points").unwrap();
        let req = Request::all();
        assert_eq!(source.read(&req).unwrap().features.len(), 1);
        let failed = source.read_sample(&req, |held| if held > 1 { Err(bad("sample attribute budget")) } else { Ok(()) });
        assert!(failed.is_err_and(|error| error.to_string().contains("sample attribute budget")));
    }

    #[test]
    fn indexed_geojson_split_materialize_preserves_collections_and_checks_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixed.geojson");
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"label":"one"},"geometry":{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]},{"type":"LineString","coordinates":[[2,3],[3,4]]},{"type":"Polygon","coordinates":[[[4,4],[5,4],[5,5],[4,4]]]}]}}]}"#;
        std::fs::write(&path, text).unwrap();

        let source = GeoJsonSource::open_path(&path, "sites").unwrap();
        assert_eq!(source.skipped_at_open(), 1);
        assert!(source.skipped_collection);

        // Whole materialization recovers the collection into 3 layers with shared ID and attributes.
        let (ds, report) = super::super::split::materialize(&source).unwrap();
        assert_eq!(report.split.len(), 2);
        assert_eq!(report.skipped, 0);
        assert!(report.messages.iter().all(|m| m.loss.is_none()), "{:?}", report.messages);
        for layer in std::iter::once(&ds).chain(&report.split) {
            let row = layer.features.row(0).unwrap();
            assert_eq!(row.id(), 1);
            assert_eq!(row.value(0), &crate::Value::Text("one".into()));
        }

        // A whole-read budget smaller than the decoded/split rows returns `None` so the ordinary
        // bounded read path handles the file within its configured cap.
        assert!(source.materialize_collections_within(text.len() + 64).unwrap().is_none());

        // Below max_bytes, falls back cleanly to the indexed read with its DroppedFeature loss.
        let (fallback_ds, fallback_report) =
            crate::io::with_max_bytes(text.len() as u64 - 1, || super::super::split::materialize(&source)).unwrap();
        assert!(fallback_report.split.is_empty());
        assert_eq!(fallback_ds.features.len(), 0);
        assert_eq!(
            fallback_report.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedFeature)).count(),
            1,
            "{:?}",
            fallback_report.messages
        );

        // Replacing the file on disk (even with the same byte length) must be rejected rather than
        // committing a dataset from a different file version.
        let replacement = dir.path().join("replacement.geojson");
        let alt = text.replace("\"one\"", "\"two\"");
        assert_eq!(alt.len(), text.len());
        std::fs::write(&replacement, &alt).unwrap();
        std::fs::rename(&replacement, &path).unwrap();
        let err = super::super::split::materialize(&source).unwrap_err().to_string();
        assert!(err.contains("changed on disk"), "{err}");

        // A file whose only skipped feature is not a GeometryCollection skips the whole-file retry.
        let bad_path = dir.path().join("bad.geojson");
        std::fs::write(
            &bad_path,
            r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":["x",2]}}]}"#,
        )
        .unwrap();
        let bad_source = GeoJsonSource::open_path(&bad_path, "bad").unwrap();
        assert_eq!(bad_source.skipped_at_open(), 1);
        assert!(!bad_source.skipped_collection);
        assert!(bad_source.materialize_collections().unwrap().is_none());
    }

    #[test]
    fn projected_geojson_caches_lonlat_boxes_for_unbounded_native_views() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projected.geojson");
        // EPSG:3857 points: one near (0, 0), one far east near (10 deg, 0).
        let text = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::3857"}},"features":[{"type":"Feature","properties":{"n":"origin"},"geometry":{"type":"Point","coordinates":[0,0]}},{"type":"Feature","properties":{"n":"east"},"geometry":{"type":"Point","coordinates":[1113194.9,0]}}]}"#;
        std::fs::write(&path, text).unwrap();
        let source = GeoJsonSource::open_path(&path, "projected").unwrap();
        assert_eq!(source.lonlat_boxes.len(), 2);
        // A view box near (0, 0) skips the eastern feature via cached lonlat_boxes even when native
        // extent is None (unprojectable in native CRS).
        let near_origin = Extent::new(-1.0, -1.0, 1.0, 1.0);
        let kept: Vec<u32> = source.matches(None, Some(near_origin), true).collect();
        assert_eq!(kept, vec![0]);
        // An infinite native request keeps infinite bounds instead of turning them into NaN, so
        // every finite feature matches.
        let unbounded = Extent::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::INFINITY);
        let all: Vec<u32> = source.matches(Some(unbounded), None, false).collect();
        assert_eq!(all, vec![0, 1]);
    }
}
