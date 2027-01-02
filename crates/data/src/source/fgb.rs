//! FlatGeobuf: features in a packed Hilbert R-tree, read with the pure-Rust `flatgeobuf` crate.
//!
//! Extent queries walk the file's spatial index and seek to just the matching features. Files
//! written without an index are scanned.
//!
//! A file by its web address is read the same way, by range: the index a level at a time (each
//! level's nodes in one round of requests), then the features a view needs. Features left out of a
//! sample are passed over without being fetched.

use super::remote::{self, Remote};
use super::{Batch, FeatureSampler, FeatureSource, GeometryLost, Lost, Reproject, Request, Sampler, SourceInfo, clamp_limit, stride};
use crate::file_crs::FileCrs;
use crate::raster::Crs;
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Shape, Value, ValueRef, Zm, wkb};
use flatgeobuf::geozero::{self, ColumnValue, CoordDimensions, GeomProcessor, GeozeroGeometry, PropertyProcessor, ToWkb, wkb::WkbWriter};
use flatgeobuf::{ColumnType, FeatureProperties};
use rustgis_geom::Extent;
use std::borrow::Cow;
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod checked;

/// The header's feature count, without scanning date columns or decoding features. GDAL
/// conversions use it to report features lost before RustGIS reads the converted file; they are
/// indexed, and an indexed FlatGeobuf always gives its count, so 0 is no features.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn header_feature_count(path: &Path) -> Result<u64> {
    let reader = open_reader(BufReader::new(std::fs::File::open(path)?))?;
    Ok(reader.header().features_count())
}

/// The system a FlatGeobuf header says, read as a GeoPackage row's is ([`super::declared_reproject`]).
fn header_reproject(header_crs: Option<flatgeobuf::Crs<'_>>, notes: &mut crate::loss::Notes) -> Result<Reproject> {
    // The header's system is read as a GeoPackage row's is ([`super::declared_reproject`]): by
    // its EPSG code, or by its WKT when the WKT gives another shift to WGS 84 or there is no
    // EPSG code (#1855). The code is an EPSG one only when the organization is EPSG (or not
    // given, which means EPSG); 0 is none.
    let organization = header_crs.and_then(|c| c.org());
    let epsg_org = organization.is_none_or(|o| o.eq_ignore_ascii_case("epsg"));
    let code = header_crs.map(|c| i64::from(c.code())).filter(|c| *c != 0);
    let declared = super::DeclaredCrs {
        what: "its coordinate system",
        organization,
        code,
        epsg: code.and_then(|c| u32::try_from(c).ok()).filter(|_| epsg_org),
        wkt1: super::defined(header_crs.and_then(|c| c.wkt())),
        wkt2: None,
    };
    Ok(match super::declared_reproject(declared, notes) {
        Some(reproject) => reproject?,
        // Nothing to read it by: longitude/latitude, said when another organization's code
        // names the system, or a negative code, which can't be an EPSG one.
        None => {
            if !epsg_org && let Some(org) = organization {
                notes.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("its coordinate system is defined by {org}, not EPSG; read as longitude/latitude"),
                ));
            } else if let Some(code) = code {
                notes.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("its coordinate system's code {code} isn't an EPSG code; read as longitude/latitude"),
                ));
            }
            Reproject::from_crs(Crs::LonLat, notes)
        }
    })
}

/// The system RustGIS reads a FlatGeobuf in, from its header alone (no feature is read): the
/// outer error when the header can't be read, the inner one when the system it says is refused
/// (another body's that can't be placed).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn header_coord_crs(path: &Path) -> Result<Result<Crs>> {
    let reader = open_reader(BufReader::new(std::fs::File::open(path)?))?;
    Ok(header_reproject(reader.header().crs(), &mut crate::loss::Notes::new()).map(|r| r.crs()))
}

/// Whether a FlatGeobuf's header says WGS 84 longitude/latitude or no system: EPSG:4326 (or no
/// organization with 4326), OGC CRS84, or a definition read as longitude/latitude.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn header_says_wgs84(path: &Path) -> bool {
    let Ok(reader) = std::fs::File::open(path).map_err(DataError::from).and_then(|f| open_reader(BufReader::new(f))) else { return false };
    let Some(crs) = reader.header().crs() else { return true };
    let org = crs.org().unwrap_or("EPSG");
    // WGS 84 3D (EPSG:4979) holds the same longitude/latitude, with heights.
    (org.eq_ignore_ascii_case("epsg") && matches!(crs.code(), 4326 | 4979))
        || (org.eq_ignore_ascii_case("ogc") && crs.code_string().is_some_and(|c| c.eq_ignore_ascii_case("CRS84")))
        || crs.wkt().is_some_and(|w| crate::raster::wkt::read_wkt(w).is_ok_and(|(c, _)| c == Crs::LonLat))
}

/// A file or an upload, read and seeked.
trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

#[derive(Clone, Debug)]
enum Input {
    /// A file, and for a conversion its original's fingerprints as they were when it was
    /// opened ([`crate::provenance::snapshot`]).
    Path(PathBuf, Option<Arc<Vec<crate::provenance::Fingerprint>>>),
    Bytes(super::Shared),
    /// A file by its web address.
    Remote(Arc<Remote>),
}

/// Opens the physical conversion while attributing reads to the original local input, as it was
/// when the conversion was opened: a later change to the original isn't what this conversion holds.
fn open_input_file(path: &Path, original: Option<&[crate::provenance::Fingerprint]>) -> std::io::Result<std::fs::File> {
    if let Some(original) = original {
        crate::provenance::record(original.iter().cloned());
        std::fs::File::open(path)
    } else {
        crate::provenance::open(path)
    }
}

/// A FlatGeobuf file.
pub struct FgbSource {
    info: SourceInfo,
    input: Input,
    reproject: Reproject,
    /// The field each of the header's columns is read into, `None` for one left out (binary).
    slots: Vec<Option<usize>>,
    /// The type of each of the header's columns, to check a feature's properties against
    /// ([`properties_fit`]).
    kinds: Vec<ColumnType>,
    /// Whether the header says geometries have heights, and measures.
    dims: Dims,
    /// Kept after the input so all readers close before the private workspace is removed.
    #[cfg(not(target_arch = "wasm32"))]
    _workspace: Option<Arc<super::gdal::ReloadWorkspace>>,
    /// The guard it was opened under, checked again at each read ([`crate::open_guard::Kept`]).
    guard: crate::open_guard::Kept,
}

/// A header read whose native date schema may still need a complete scan. It cannot read
/// features until finished, so a frame can schedule that work without publishing a text schema.
pub struct FgbOpen {
    source: FgbSource,
    date_columns: Vec<usize>,
}

impl FgbOpen {
    /// Whether completing this local open visits every feature.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn needs_scan(&self) -> bool {
        !self.date_columns.is_empty() && !matches!(self.source.input, Input::Remote(_))
    }

    /// Completes the schema, checking cancellation between features of a local date scan.
    pub fn finish(self) -> Result<FgbSource> {
        self.finish_for(false)
    }

    /// Area reads use the declared temporal schema on either transport. A file-wide inference
    /// pass would make a small remote area depend on data outside the requested box.
    fn finish_for(self, area: bool) -> Result<FgbSource> {
        let Self { source: mut src, date_columns } = self;
        if area {
            for i in date_columns {
                if let Some(field) = src.info.fields.get_mut(i) {
                    field.ty = FieldType::DateTime;
                }
            }
        } else if !date_columns.is_empty() {
            match &src.input {
                Input::Remote(_) => src.info.notes.push(format!(
                    "{} date/time columns are kept as ISO text to read this remote FlatGeobuf by range without scanning every feature",
                    date_columns.len()
                )),
                Input::Path(path, original) => {
                    src.classify_dates(BufReader::new(open_input_file(path, original.as_deref().map(Vec::as_slice))?), &date_columns)?
                }
                Input::Bytes(bytes) => src.classify_dates(Cursor::new(bytes.clone()), &date_columns)?,
            }
        }
        if src.info.geometry_type == GeometryType::None {
            src.info.geometry_type = src.peek_kind();
            // Cancel stops the conversion of a curve, which then gives no type.
            crate::progress::check()?;
        }
        Ok(src)
    }
}

impl FgbSource {
    /// Reads a local header without classifying date columns; finish it on a worker when needed.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_path(path: &Path, name: &str) -> Result<FgbOpen> {
        Self::prepare(BufReader::new(crate::provenance::open(path)?), Input::Path(path.to_path_buf(), None), name)
    }

    /// Reads a GDAL conversion's header, retaining its source identity for later worker reads.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_converted_path(path: &Path, name: &str, original: &Path) -> Result<FgbOpen> {
        let ((), seen) = crate::provenance::snapshot(|| crate::provenance::path(original));
        let seen = Arc::new(seen);
        Self::prepare(BufReader::new(open_input_file(path, Some(&seen))?), Input::Path(path.to_path_buf(), Some(seen)), name)
    }

    /// Opens a GDAL conversion without treating its cache or workspace file as a user input.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_converted_path(
        path: &Path,
        name: &str,
        original: &Path,
        workspace: Option<Arc<super::gdal::ReloadWorkspace>>,
    ) -> Result<Self> {
        let mut source = Self::prepare_converted_path(path, name, original)?.finish()?;
        source._workspace = workspace;
        Ok(source)
    }

    /// The same staged open for bytes retained by a project, without copying them.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_shared(bytes: super::Shared, name: &str) -> Result<FgbOpen> {
        Self::prepare(Cursor::new(bytes.clone()), Input::Bytes(bytes), name)
    }

    pub fn open_path(path: &Path, name: &str) -> Result<Self> {
        let f = BufReader::new(crate::provenance::open(path)?);
        Self::new(f, Input::Path(path.to_path_buf(), None), name)
    }

    pub fn open_bytes(bytes: Vec<u8>, name: &str) -> Result<Self> {
        Self::open_shared(super::Shared(Arc::new(bytes)), name)
    }

    pub(super) fn open_area_bytes(bytes: Vec<u8>, name: &str) -> Result<Self> {
        let bytes = super::Shared(Arc::new(bytes));
        Self::prepare(Cursor::new(bytes.clone()), Input::Bytes(bytes), name)?.finish_for(true)
    }

    /// From bytes shared with the caller, without a copy.
    pub fn open_shared(bytes: super::Shared, name: &str) -> Result<Self> {
        Self::new(Cursor::new(bytes.clone()), Input::Bytes(bytes), name)
    }

    /// A file by its web address, read by range. Fails with [`remote::NEED`] until its header is
    /// fetched (run it with [`remote::drive`]); a file without the usual spatial index can't be
    /// read in place ([`remote::READ_WHOLE`]).
    pub fn open_remote(file: Arc<Remote>, name: &str) -> Result<Self> {
        Self::open_remote_for(file, name, false)
    }

    pub(super) fn open_remote_for(file: Arc<Remote>, name: &str, area: bool) -> Result<Self> {
        let src = Self::prepare(remote::Reader::new(file.clone()), Input::Remote(file), name)?.finish_for(area)?;
        if !src.info.indexed {
            return Err(DataError::Unsupported(format!("a FlatGeobuf without a spatial index {}", remote::READ_WHOLE)));
        }
        Ok(src)
    }

    /// Opens a FlatGeobuf from its header: schema, extent, coordinate system, and notes (including
    /// Z or M values, which reading drops).
    fn new<R: Read + Seek>(r: R, input: Input, name: &str) -> Result<Self> {
        Self::prepare(r, input, name)?.finish()
    }

    /// Reads only metadata; a caller must finish the native date scan before using the source.
    fn prepare<R: Read + Seek>(r: R, input: Input, name: &str) -> Result<FgbOpen> {
        let reader = open_reader(r)?;
        let h = reader.header();
        let mut notes = crate::loss::Notes::new();
        let reproject = header_reproject(h.crs(), &mut notes)?;
        let mut date_columns = Vec::new();
        let mut fields = Vec::new();
        let mut slots = Vec::new();
        let mut kinds = Vec::new();
        let mut left_out = Vec::new();
        for c in h.columns().iter().flat_map(|cols| cols.iter()) {
            kinds.push(c.type_());
            match field_type(c.type_()) {
                Some(ty) => {
                    if c.type_() == ColumnType::DateTime {
                        date_columns.push(fields.len());
                    }
                    slots.push(Some(fields.len()));
                    fields.push(Field::new(c.name().to_string(), ty));
                }
                None => {
                    slots.push(None);
                    left_out.push((c.name().to_string(), "binary".to_string()));
                }
            }
        }
        let geometry_type = {
            use flatgeobuf::GeometryType as G;
            match h.geometry_type() {
                G::Point | G::MultiPoint => GeometryType::Point,
                G::LineString | G::MultiLineString | G::CircularString | G::CompoundCurve | G::Curve | G::MultiCurve => {
                    GeometryType::Polyline
                }
                G::Polygon | G::MultiPolygon | G::CurvePolygon | G::Surface | G::MultiSurface => GeometryType::Polygon,
                _ => GeometryType::None,
            }
        };
        let extent = h
            .envelope()
            .and_then(|e| match (e.iter().next(), e.iter().nth(1), e.iter().nth(2), e.iter().nth(3)) {
                (Some(a), Some(b), Some(c), Some(d)) => Some(reproject.extent_to_lonlat(&Extent::new(a, b, c, d))),
                _ => None,
            })
            .unwrap_or(Extent::EMPTY);
        let count = h.features_count();
        // An index can't be written without the count, so 0 is no features there. A file without
        // one may say 0 for a count its writer didn't know: it may have features.
        let known_count = (count > 0 || h.index_node_size() > 0).then_some(count);
        let mut info = SourceInfo {
            name: h.name().filter(|n| !n.trim().is_empty()).unwrap_or(name).to_string(),
            format: "FlatGeobuf",
            geometry_type,
            fields,
            extent,
            count: known_count,
            crs: reproject.info_crs(),
            // The crate's index search assumes the default node size; other files are scanned.
            indexed: h.index_node_size() == flatgeobuf::packed_r_tree::PackedRTree::DEFAULT_NODE_SIZE && count > 0,
            notes,
            zm_dropped: false,
            crs_block: reproject.vertical(),
        };
        info.note_columns(
            &left_out,
            ["of a type RustGIS has no field for was left out", "of types RustGIS has no field for were left out"],
        );
        let src = FgbSource {
            guard: crate::open_guard::Kept::now(),
            info,
            input,
            reproject,
            slots,
            kinds,
            dims: Dims { z: h.has_z(), m: h.has_m() },
            #[cfg(not(target_arch = "wasm32"))]
            _workspace: None,
        };
        Ok(FgbOpen { source: src, date_columns })
    }

    /// Classifies local DateTime columns by a complete, cancellable pass. Time-only columns
    /// stay text; all-date columns become Date. Remote sources retain text to keep range reads.
    /// Checks Cancel after each decoded feature; reading and verifying one encoded feature
    /// cannot be interrupted midway.
    fn classify_dates<R: Read + Seek>(&mut self, reader: R, columns: &[usize]) -> Result<()> {
        crate::progress::begin(self.info.count.and_then(|n| usize::try_from(n).ok()).unwrap_or(0));
        let mut states = vec![0u8; self.info.fields.len()];
        let mut iter = open_reader(reader)?.select_all().map_err(err)?;
        let kind = iter.geometry_type();
        while let Some(feature) = iter.next().map_err(err)? {
            crate::progress::step(1)?;
            let mut props = Props {
                fields: &self.info.fields,
                slots: &self.slots,
                values: vec![Value::Null; self.info.fields.len()],
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
            };
            // Reads skip a feature with unreadable properties or geometry and report it in
            // Batch::skipped. Such a feature must not influence the inferred date type either: its
            // geometry is converted as a read converts it, which costs this pass one conversion of
            // each geometry. A cheaper check would have to copy what the conversion refuses.
            if geometry_of(feature, kind, self.dims)?.is_none()
                || !properties_fit(feature, &self.kinds)
                || feature.process_properties(&mut props).is_err()
            {
                continue;
            }
            for &k in columns {
                if let Some(Value::Text(s)) = props.values.get(k) {
                    let state = if crate::Date::parse(s).is_some() {
                        1
                    } else if crate::DateTime::parse_rounding(s).is_some() {
                        2
                    } else if is_clock(s) {
                        4
                    } else {
                        0
                    };
                    if let Some(v) = states.get_mut(k) {
                        *v |= state;
                    }
                }
            }
        }
        for &k in columns {
            if let Some(field) = self.info.fields.get_mut(k) {
                field.ty = match states.get(k).copied().unwrap_or(0) {
                    1 => FieldType::Date,
                    s if s & 4 != 0 => FieldType::Text,
                    _ => FieldType::DateTime,
                };
            }
        }
        Ok(())
    }

    /// Reads a request, its features kept within `bytes`; `scan` ignores the index. A full geometry
    /// scan for a spatial request counts features and checks Cancel between them.
    fn read_with<R: Read + Seek>(&self, open: &impl Fn() -> Result<R>, req: &Request, bytes: usize, scan: bool) -> Result<Batch> {
        let limit = clamp_limit(req.limit);
        let native = self.reproject.request_box(req);
        // Preserve ordinary candidate counts; a refused view needs a geometry scan to count.
        if limit == 0 && req.extent.is_some() && native.is_none() {
            return Err(super::unbounded_count());
        }
        let reader = open_reader(open()?)?;
        let indexed = native.filter(|_| self.info.indexed && !scan);
        // Feature numbers in the file, for ids that stay put between reads: the index search's
        // results, in the order the selection visits them.
        let numbers: Option<Vec<u64>> = match indexed {
            Some(e) => Some(self.search(open()?, &e)?),
            None => None,
        };
        let mut iter = match indexed {
            Some(e) => reader.select_bbox(e.min_x, e.min_y, e.max_x, e.max_y).map_err(err)?,
            None => reader.select_all().map_err(err)?,
        };
        // The ids come from a separate walk of the index: should it ever disagree with the
        // selection, scan instead rather than give features the wrong ids.
        if let Some(nums) = &numbers
            && iter.features_count() != Some(nums.len())
        {
            return self.read_with(open, req, bytes, true);
        }
        // Without an index, an extent is tested on each feature: sample the matches as they come.
        // That includes one the file's system couldn't bound (`native` is `None`).
        let late = req.extent.is_some() && indexed.is_none();
        let matched = iter.features_count().map(|n| n as u64).or(self.info.count).unwrap_or(0);
        let mut sample = if late || matched == 0 { Sampler::new(limit) } else { Sampler::with_total(limit, matched) }.within(bytes);
        let mut out = Batch::default();
        let mut n = 0u64;
        if late {
            crate::progress::begin(usize::try_from(matched).unwrap_or(0));
        }
        let kind = iter.geometry_type();
        while let Some(f) = iter.next().map_err(err)? {
            if late {
                crate::progress::step(1)?;
            } else {
                crate::progress::check()?;
            }
            n += 1;
            let id = numbers.as_ref().and_then(|v| v.get(usize::try_from(n - 1).unwrap_or(usize::MAX)).copied()).unwrap_or(n);
            // A cheap skip when the sample won't take this feature (the extent isn't tested yet).
            if !late && !sample.wants() {
                continue;
            }
            let room = (!late).then_some(&mut sample);
            let Some((geometry, zm, geometry_lost)) = self.place_feature(f, kind, req, false, room, None, &mut out.skipped, &mut 0)? else {
                continue;
            };
            if !geometry.inside || (late && !sample.wants()) {
                continue;
            }
            let geometry = geometry.geometry;
            let mut props = Props {
                fields: &self.info.fields,
                slots: &self.slots,
                values: vec![Value::Null; self.info.fields.len()],
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
            };
            if !properties_fit(f, &self.kinds) || f.process_properties(&mut props).is_err() {
                out.skipped += 1;
                continue;
            }
            let mut lost = Lost { unread_dates: props.unread_dates, rounded_dates: props.rounded_dates, ..Lost::default() };
            lost.geometry(geometry_lost);
            sample.keep_feature(Feature::with_shape(id, Some(shape(geometry, zm)?), props.values), lost)?;
        }
        out.matched = if late || matched == 0 { sample.seen() } else { matched };
        out.complete = sample.complete();
        take_sample(sample, &mut out);
        Ok(out)
    }

    /// Visits the features a complete [`FgbSource::read_with`] of `extent` gives, in the same
    /// order and with the same ids, a chunk at a time. An extent read through the index holds
    /// the feature numbers it finds (8 bytes each) for the ids, as a read does. Counts candidates
    /// and checks Cancel before filtering, including candidates the view does not keep.
    fn visit_with<R: Read + Seek>(
        &self,
        open: &impl Fn() -> Result<R>,
        req: &Request,
        area: bool,
        filter: Option<&super::AreaQuery>,
        rows: &mut super::chunk_memory::ReadRows<'_>,
    ) -> Result<Batch> {
        let reader = open_reader(open()?)?;
        let native = self.reproject.request_box(req);
        let indexed = native.filter(|_| self.info.indexed);
        let mut numbers: Option<Vec<u64>> = match indexed {
            Some(e) => Some(self.search(open()?, &e)?),
            None => None,
        };
        let mut iter = match indexed {
            Some(e) => reader.select_bbox(e.min_x, e.min_y, e.max_x, e.max_y).map_err(err)?,
            None => reader.select_all().map_err(err)?,
        };
        // As in a read: an index walk that disagrees with the selection is not trusted for ids.
        if let Some(nums) = &numbers
            && iter.features_count() != Some(nums.len())
        {
            numbers = None;
            iter = open_reader(open()?)?.select_all().map_err(err)?;
        }
        let mut out = Batch { complete: true, ..Batch::default() };
        let mut unlocated = 0;
        let mut part_kept = 0usize;
        let mut n = 0u64;
        crate::progress::begin(iter.features_count().unwrap_or(0));
        let kind = iter.geometry_type();
        while let Some(f) = iter.next().map_err(err)? {
            crate::progress::step(1)?;
            n += 1;
            let id = numbers.as_ref().and_then(|v| v.get(usize::try_from(n - 1).unwrap_or(usize::MAX)).copied()).unwrap_or(n);
            let Some((geometry, zm, GeometryLost { part, infinite, curved, .. })) =
                self.place_feature(f, kind, req, area, None, rows.workspace_check(), &mut out.skipped, &mut unlocated)?
            else {
                continue;
            };
            if !geometry.inside {
                continue;
            }
            let geometry = geometry.geometry;
            let mut props = Props {
                fields: &self.info.fields,
                slots: &self.slots,
                values: vec![Value::Null; self.info.fields.len()],
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
            };
            if !properties_fit(f, &self.kinds) || f.process_properties(&mut props).is_err() {
                out.skipped += 1;
                continue;
            }
            let feature = Feature::with_shape(id, Some(shape(geometry, zm)?), props.values);
            if filter.is_some_and(|query| !query.matches(&feature)) {
                continue;
            }
            super::add_unread_dates(&mut out.unread_dates, &props.unread_dates);
            super::add_unread_dates(&mut out.rounded_dates, &props.rounded_dates);
            out.notes.count_infinite_zm(infinite.into());
            out.notes.count_curves(curved.into());
            out.matched += 1;
            let body = match f.fbs_feature().geometry() {
                Some(g) if part && rows.split().is_some() => {
                    // Its encoding, made for the other types beside the feature read, is counted
                    // before it is made.
                    // It is written into a buffer that may grow to twice its length.
                    let encoding = wkb_bound(&g, self.dims, 0).saturating_mul(2);
                    let beside = encoding.saturating_add(super::split::feature_bytes(&feature));
                    rows.check_workspace(beside)?;
                    let body = encoded(f, self.dims);
                    // The copy with its curves as segments can take many times the memory of the encoding.
                    if curved && let Some(body) = &body {
                        rows.check_workspace(beside.saturating_add(wkb::decode_workspace(body)))?;
                    }
                    body
                }
                _ => None,
            };
            let plain = body.as_deref().map(wkb::straight).transpose()?.flatten();
            let copy = plain.as_ref().map_or(0, wkb::Straight::held);
            let held = body.as_ref().map_or(0, Vec::capacity).saturating_add(copy);
            let body = plain.as_ref().map(|plain| &*plain.bytes);
            part_kept += usize::from(super::split::push(rows, feature, part, body, held, true)?);
        }
        rows.finish()?;
        out.notes.extend(super::unlocated_area_note(unlocated));
        out.notes.extend(super::split::lost_note(rows, part_kept));
        Ok(out)
    }

    /// Places a decoded row and counts why it was left out. Area imports distinguish a missing
    /// location from a malformed record, while other reads keep their existing skipped count.
    /// Gives what the geometry lost too. A feature `sample` has no room for
    /// ([`FeatureSampler::has_room`]) is left out without counting as skipped. `check_workspace` is asked
    /// for the memory of one with curves before they are converted.
    fn place_feature(
        &self,
        feature: &flatgeobuf::FgbFeature,
        kind: GeometryKind,
        req: &Request,
        area: bool,
        sample: Option<&mut FeatureSampler>,
        check_workspace: Option<&dyn Fn(usize) -> Result<()>>,
        skipped: &mut usize,
        unlocated: &mut usize,
    ) -> Result<Option<(super::Fitted, Option<Zm>, GeometryLost)>> {
        let decoded = if area {
            area_geometry(feature, kind, self.dims)?
        } else {
            let body = geometry_wkb(feature, kind, self.dims);
            if let (Some(sample), Some(body)) = (sample, &body)
                && !sample.has_room(body)
            {
                return Ok(None);
            }
            // As segments they can take many times the memory of the encoding.
            if let (Some(check), Some(body)) = (check_workspace, &body)
                && wkb::has_curve(body)
            {
                check(crate::memory::allocation_block(body.capacity()).saturating_add(wkb::shape_workspace(body)))?;
            }
            body.map_or(Ok(None), |body| wkb::read(&body))?.map(Some)
        };
        if matches!(decoded, Some(None)) {
            *unlocated += 1;
            return Ok(None);
        }
        let placed = decoded.flatten().and_then(|shape| self.placed(shape, req));
        *skipped += usize::from(placed.is_none());
        Ok(placed)
    }

    /// A geometry [`geometry_of`] gives where `req` places it, with the heights and measures of its
    /// vertices ([`shape`] puts them together), and what it lost.
    fn placed(&self, (shape, lost): (Shape, GeometryLost), req: &Request) -> Option<(super::Fitted, Option<Zm>, GeometryLost)> {
        let (geometry, zm) = shape.into_parts();
        Some((self.reproject.place(geometry, req)?, zm, lost))
    }

    /// The geometry type of a file that declares none (mixed output), from its first features: a
    /// read that stops there, not a pass over the file.
    fn peek_kind(&self) -> GeometryType {
        let first = |r: Box<dyn ReadSeek>| -> Option<GeometryType> {
            let mut iter = open_reader(r).ok()?.select_all().ok()?;
            let kind = iter.geometry_type();
            for _ in 0..16 {
                let f = iter.next().ok()??;
                if let Ok(Some((shape, _))) = geometry_of(f, kind, self.dims) {
                    return Some(shape.geometry().kind());
                }
            }
            None
        };
        let r: Option<Box<dyn ReadSeek>> = match &self.input {
            Input::Path(p, original) => {
                open_input_file(p, original.as_deref().map(Vec::as_slice)).ok().map(|f| Box::new(BufReader::new(f)) as Box<dyn ReadSeek>)
            }
            Input::Bytes(b) => Some(Box::new(Cursor::new(b.clone()))),
            Input::Remote(f) => Some(Box::new(remote::Reader::new(f.clone()))),
        };
        r.and_then(first).unwrap_or(GeometryType::None)
    }

    /// The 1-based numbers of the features the index finds in a native extent, in file order.
    fn search<R: Read + Seek>(&self, mut r: R, e: &Extent) -> Result<Vec<u64>> {
        // The index follows the magic bytes, the header's size and the header.
        let mut head = [0u8; 12];
        r.read_exact(&mut head)?;
        let size = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
        r.seek(std::io::SeekFrom::Start(12 + u64::from(size)))?;
        let count = usize::try_from(self.info.count.unwrap_or(0)).unwrap_or(0);
        let hits = flatgeobuf::packed_r_tree::PackedRTree::stream_search(
            &mut r,
            count,
            flatgeobuf::packed_r_tree::PackedRTree::DEFAULT_NODE_SIZE,
            e.min_x,
            e.min_y,
            e.max_x,
            e.max_y,
        )
        .map_err(err)?;
        Ok(hits.into_iter().map(|h| h.index as u64 + 1).collect())
    }
}

/// A packed R-tree node's size in bytes.
const NODE: u64 = 40;
/// The most index bytes one level of a search fetches (past it, branches are thinned).
const INDEX_BUDGET: u64 = if cfg!(target_arch = "wasm32") { 4 << 20 } else { 8 << 20 };
/// Neighbouring branches followed together when a search thins the tree.
const BRANCH_RUN: usize = 32;
/// The most bytes of features one read fetches (past it, a sample of runs of them).
const FEATURE_BUDGET: u64 = if cfg!(target_arch = "wasm32") { 12 << 20 } else { 24 << 20 };
/// Consecutive features taken together when a read samples (runs of them, evenly spread: their
/// bytes are fetched together, where single features spread out would mean the whole file).
const RUN: usize = 512;
/// A feature's bytes guessed when the index doesn't give its end (more are read if needed).
const FEATURE_GUESS: u64 = 16 << 10;
/// A feature size prefix and an empty flatbuffers table: the stand-in for a feature a sample
/// passes over (the reader needs something to step past; smaller than any real feature).
const STAND_IN: [u8; 16] = [12, 0, 0, 0, 8, 0, 0, 0, 4, 0, 4, 0, 4, 0, 0, 0];
#[cfg(test)]
pub(crate) const STAND_IN_FOR_TESTS: [u8; 16] = STAND_IN;

/// A packed R-tree's levels, leaves first: each one's first node and end (node numbers), as the
/// format lays them out (root first in the file). `None` for a count no index could have.
fn level_bounds(items: u64, node_size: u64) -> Option<Vec<(u64, u64)>> {
    if items == 0 || node_size < 2 || items > 1 << 40 {
        return None;
    }
    let mut counts = vec![items];
    let mut n = items;
    let mut total = items;
    while n > 1 {
        n = n.div_ceil(node_size);
        counts.push(n);
        total = total.checked_add(n)?;
    }
    let mut out = Vec::with_capacity(counts.len());
    let mut end = total;
    for c in counts {
        out.push((end - c, end));
        end -= c;
    }
    Some(out)
}

/// What an index search of a remote file found.
struct Hits {
    /// (offset in the feature section, feature number), in file order.
    items: Vec<(u64, u64)>,
    /// How many matches each hit stands for (more than one when the search had to thin the tree).
    thin: u64,
    /// The node runs the thinning passed over: (where in the file, how many nodes). The crate's
    /// own search reads them, so they are served as nodes that meet nothing.
    passed: Vec<(u64, u64)>,
}

impl FgbSource {
    /// The index's start and the feature section's, for a file whose header is held.
    fn sections(&self, f: &Remote) -> Result<(u64, u64)> {
        let head = f.bytes(8, 4).ok_or_else(remote::need)?;
        let size = head
            .get(..4)
            .and_then(|b| b.try_into().ok())
            .map(u32::from_le_bytes)
            .ok_or_else(|| err(flatgeobuf::Error::MissingMagicBytes))?;
        let index = 12 + u64::from(size);
        let count = self.info.count.unwrap_or(0);
        let levels = level_bounds(count, u64::from(flatgeobuf::packed_r_tree::PackedRTree::DEFAULT_NODE_SIZE))
            .ok_or_else(|| DataError::Format("FlatGeobuf: an index for an impossible number of features".into()))?;
        let nodes = levels.first().map(|l| l.1).unwrap_or(0);
        Ok((index, index.saturating_add(nodes.saturating_mul(NODE))))
    }

    /// The features a native extent meets, by the index, a level at a time: each level's nodes
    /// are asked for together, so a search takes as many rounds of fetching as the tree has
    /// levels. A level too large to fetch for one read is thinned (every n-th branch followed).
    fn remote_search(&self, f: &Remote, index: u64, e: &Extent, complete: bool) -> Result<Hits> {
        let count = self.info.count.unwrap_or(0);
        let node_size = u64::from(flatgeobuf::packed_r_tree::PackedRTree::DEFAULT_NODE_SIZE);
        let levels = level_bounds(count, node_size).ok_or_else(|| DataError::Format("FlatGeobuf: an impossible index".into()))?;
        let (leaf_start, leaf_end) = levels.first().copied().unwrap_or((0, 0));
        let bounds = flatgeobuf::packed_r_tree::NodeItem::bounds(e.min_x, e.min_y, e.max_x, e.max_y);
        let mut level = levels.len().saturating_sub(1);
        let mut queue: Vec<u64> = vec![levels.get(level).map(|l| l.0).unwrap_or(0)];
        let mut items = Vec::new();
        let mut thin = 1u64;
        let mut passed = Vec::new();
        while let Some(&(start, end)) = levels.get(level) {
            // Too many nodes to fetch for one view: follow an evenly spread part of them.
            let budget = usize::try_from(INDEX_BUDGET / (NODE * node_size)).unwrap_or(usize::MAX).max(1);
            if complete {
                crate::progress::check()?;
            }
            if queue.len() > budget {
                if complete {
                    return Err(area_budget());
                }
                // In runs of neighbouring branches: single ones spread out would be fetched as
                // one range (the gaps between them are smaller than a fetch).
                let step = queue.len().div_ceil(budget);
                let (kept, left): (Vec<(usize, u64)>, Vec<(usize, u64)>) =
                    queue.into_iter().enumerate().partition(|(i, _)| (i / BRANCH_RUN).is_multiple_of(step));
                for (_, n) in left {
                    passed.push((index + n * NODE, n.saturating_add(node_size).min(end).saturating_sub(n)));
                }
                queue = kept.into_iter().map(|(_, n)| n).collect();
                thin = thin.saturating_mul(step as u64);
            }
            let spans: Vec<(u64, u64)> =
                queue.iter().map(|&n| (n, n.saturating_add(node_size).min(end))).filter(|(a, b)| a < b && *a >= start).collect();
            // Every node of the level asked for before any is read.
            let mut held = true;
            for &(a, b) in &spans {
                held &= f.want(index + a * NODE, (b - a) * NODE);
            }
            if !held {
                return Err(remote::need());
            }
            let mut next = Vec::new();
            for (a, b) in spans {
                let bytes = f.bytes(index + a * NODE, (b - a) * NODE).ok_or_else(remote::need)?;
                for (k, raw) in bytes.as_chunks::<{ NODE as usize }>().0.iter().enumerate() {
                    let node = flatgeobuf::packed_r_tree::NodeItem::from_reader(raw.as_slice()).map_err(err)?;
                    if !bounds.intersects(&node) {
                        continue;
                    }
                    if level == 0 {
                        items.push((node.offset, a + k as u64 - leaf_start));
                    } else {
                        // A child must be a node of the level below.
                        let below = levels.get(level - 1).copied().unwrap_or((0, 0));
                        if node.offset < below.0 || node.offset >= below.1 {
                            return Err(DataError::Format("FlatGeobuf: an index node points outside its level".into()));
                        }
                        next.push(node.offset);
                    }
                }
            }
            if level == 0 || next.is_empty() {
                break;
            }
            queue = next;
            level -= 1;
        }
        let _ = leaf_end;
        Ok(Hits { items, thin, passed })
    }

    /// A request on a file by its web address: the index search, then the features the sample
    /// takes, fetched together before any is read; the others are passed over unread. An unbounded
    /// spatial read scans every candidate within the budget, counting features and checking Cancel.
    /// A sample is kept within `bytes`; a `complete` read is refused past a budget of its own.
    fn read_remote(
        &self,
        f: &Arc<Remote>,
        req: &Request,
        bytes: usize,
        complete: bool,
        area: bool,
        filter: Option<&super::AreaQuery>,
    ) -> Result<Batch> {
        let limit = clamp_limit(req.limit);
        let native = self.reproject.request_box(req);
        // Preserve ordinary candidate counts; a refused view needs a geometry scan to count.
        if limit == 0 && req.extent.is_some() && native.is_none() {
            return Err(super::unbounded_count());
        }
        let late = req.extent.is_some() && native.is_none();
        let native = native.unwrap_or(Extent::new(f64::MIN, f64::MIN, f64::MAX, f64::MAX));
        let (index, features) = self.sections(f)?;
        let hits = self.remote_search(f, index, &native, complete)?;
        if late && hits.thin > 1 {
            return Err(remote::view_budget());
        }
        let n = hits.items.len();
        if complete && filter.is_none() && n > limit {
            return Err(DataError::Format(format!(
                "FlatGeobuf: {n} index matches exceed the {limit} {}; use a smaller box",
                super::FEATURE_READ_LIMIT
            )));
        }
        // Each hit's bytes: to the next feature when that follows it, else a guess.
        let size = |k: usize| -> u64 {
            match (hits.items.get(k), hits.items.get(k + 1)) {
                (Some(&(a, i)), Some(&(b, j))) if j == i + 1 && b > a => (b - a).min(remote::READ_BUDGET),
                _ => FEATURE_GUESS,
            }
        };
        // A sample: runs of consecutive features, every `step`-th run (fewer when their bytes
        // would be more than a read may fetch).
        // A refused native view must match geometry before any feature is sampled away.
        let mut step = if late || complete { 1 } else { usize::try_from(stride(n as u64, limit)).unwrap_or(usize::MAX).max(1) };
        // Runs short enough for the sample to be spread over many places.
        let run = (limit / 256).clamp(1, RUN);
        let taken = |k: usize, step: usize| step == 1 || (k / run).is_multiple_of(step);
        loop {
            let fetched: u64 = (0..n).filter(|&k| taken(k, step)).map(size).sum();
            if fetched <= FEATURE_BUDGET {
                break;
            }
            if complete {
                return Err(area_budget());
            }
            if late {
                return Err(remote::view_budget());
            }
            if step >= n.max(1) {
                break;
            }
            step = step.saturating_mul(2);
        }
        let mut held = true;
        for k in (0..n).filter(|&k| taken(k, step)) {
            if let Some(&(off, _)) = hits.items.get(k) {
                held &= f.want(features + off, size(k));
            }
        }
        if !held {
            return Err(remote::need());
        }
        // The features passed over (and the first feature's size, read before any seek, when
        // the sample doesn't start there) are stand-ins.
        let feature = Arc::new(STAND_IN.to_vec());
        let mut at: std::collections::HashMap<u64, Arc<Vec<u8>>> = hits
            .items
            .iter()
            .enumerate()
            .filter(|(k, _)| !taken(*k, step))
            .map(|(_, (off, _))| (features + off, feature.clone()))
            .collect();
        if hits.items.first().is_none_or(|(off, _)| *off != 0) || !taken(0, step) {
            at.insert(features, feature.clone());
        }
        // Index nodes the search passed over: nodes that meet nothing (inverted bounds).
        let mut nothing = Vec::with_capacity(NODE as usize);
        for v in [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY] {
            nothing.extend_from_slice(&v.to_le_bytes());
        }
        nothing.extend_from_slice(&0u64.to_le_bytes());
        for &(pos, count) in &hits.passed {
            let bytes: Vec<u8> = nothing.iter().copied().cycle().take(usize::try_from(count * NODE).unwrap_or(0)).collect();
            at.insert(pos, Arc::new(bytes));
        }
        let stand_ins = Arc::new(remote::StandIns { at });
        let reader = open_reader(remote::Reader::with_stand_ins(f.clone(), stand_ins))?;
        let mut iter = reader.select_bbox(native.min_x, native.min_y, native.max_x, native.max_y).map_err(err)?;
        // The crate's search must find what this one did (it reads the nodes fetched for it).
        if iter.features_count() != Some(n) {
            return Err(DataError::Format("FlatGeobuf: the index search found a different set of features".into()));
        }
        let mut out = Batch::default();
        let mut unlocated = 0;
        let mut area_lost = Lost::default();
        let mut sample = Sampler::new(limit).within(bytes);
        let mut k = 0usize;
        let mut held_bytes = 0u64;
        let budget = complete.then(|| super::read_budget::bytes() / 2);
        // A sample is picked before geometries are read, unless they have to say what matches.
        let pick_first = !late && !complete;
        if late || complete {
            crate::progress::begin(n);
        }
        let kind = iter.geometry_type();
        while let Some(feat) = iter.next().map_err(err)? {
            if late || complete {
                crate::progress::step(1)?;
            }
            let this = k;
            k += 1;
            if !taken(this, step) {
                continue;
            }
            if pick_first {
                // The runs taken can hold a few more than the limit, which would halve the sample.
                if sample.seen() >= limit as u64 {
                    break;
                }
                if !sample.wants() {
                    continue;
                }
            }
            let id = hits.items.get(this).map(|(_, i)| i + 1).unwrap_or(this as u64 + 1);
            let room = pick_first.then_some(&mut sample);
            let Some((geometry, zm, geometry_lost)) =
                self.place_feature(feat, kind, req, area, room, None, &mut out.skipped, &mut unlocated)?
            else {
                continue;
            };
            if !geometry.inside || (late && !complete && !sample.wants()) {
                continue;
            }
            let geometry = geometry.geometry;
            let mut props = Props {
                fields: &self.info.fields,
                slots: &self.slots,
                values: vec![Value::Null; self.info.fields.len()],
                unread_dates: Vec::new(),
                rounded_dates: Vec::new(),
            };
            if !properties_fit(feat, &self.kinds) || feat.process_properties(&mut props).is_err() {
                out.skipped += 1;
                continue;
            }
            let feature = Feature::with_shape(id, Some(shape(geometry, zm)?), props.values);
            if filter.is_some_and(|query| !query.matches(&feature)) {
                continue;
            }
            if complete && out.features.len() == limit {
                return Err(DataError::Format(format!(
                    "FlatGeobuf: the requested area exceeds the {limit} {}; use a smaller box",
                    super::FEATURE_READ_LIMIT
                )));
            }
            if let Some(budget) = budget {
                held_bytes = held_bytes.saturating_add(super::memory::feature_bytes(&feature) as u64);
                let slots = (out.features.len() + 1).saturating_mul(2 * std::mem::size_of::<Feature>()) as u64;
                if held_bytes.saturating_add(slots) > budget {
                    return Err(area_budget());
                }
            }
            let mut lost = Lost { unread_dates: props.unread_dates, rounded_dates: props.rounded_dates, ..Lost::default() };
            lost.geometry(geometry_lost);
            if complete {
                area_lost.add(&lost);
                out.features.push(feature);
            } else {
                sample.keep_feature(feature, lost)?;
            }
        }
        out.complete = step == 1 && hits.thin == 1 && sample.complete();
        if complete {
            out.matched = out.features.len() as u64;
            area_lost.say(&mut out);
        } else {
            out.matched = if late { sample.seen() } else { (n as u64).saturating_mul(hits.thin) };
            take_sample(sample, &mut out);
        }
        out.notes.extend(super::unlocated_area_note(unlocated));
        Ok(out)
    }
}

/// Says what an area read through the spatial index can't count. A writer gives a row without a
/// location whatever box it likes in the index: an empty one, which no search meets, or the box of
/// the row before it. A search finds only those whose box meets the area, which it counts
/// ([`super::unlocated_area_note`]); the rest go unseen. A file read without its index counts all.
fn unindexed_rows_note(mut batch: Batch) -> Batch {
    batch.notes.push(crate::loss::Note::plain(
        "rows without a location are found only where the file's spatial index places them, so any it places outside the area may have been left out uncounted"
            .to_string(),
    ));
    batch
}

fn area_budget() -> DataError {
    DataError::Format(format!("FlatGeobuf: {}; use a smaller box", super::AREA_OVER_BUDGET))
}

impl FeatureSource for FgbSource {
    fn read_url_area(&self, req: &Request, filter: Option<&super::AreaQuery>) -> Result<Batch> {
        let input = match &self.input {
            Input::Remote(file) => return self.read_remote(file, req, usize::MAX, true, true, filter).map(unindexed_rows_note),
            Input::Bytes(input) => input,
            Input::Path(..) => return Err(DataError::Unsupported("a URL area read from a local path".into())),
        };
        let mut features: Vec<Feature> = Vec::new();
        let mut owned_bytes = 0usize;
        // The download, the current chunk, and row-to-column conversion also use memory.
        let budget = usize::try_from(super::read_budget::bytes() / 2).unwrap_or(usize::MAX);
        let mut collect = |mut chunk: Vec<Feature>| {
            let new_len = features.len() + chunk.len();
            if new_len > req.limit {
                return Err(DataError::Format(format!(
                    "FlatGeobuf: the requested area exceeds the {} {}; use a smaller box",
                    req.limit,
                    super::FEATURE_READ_LIMIT
                )));
            }
            owned_bytes = chunk.iter().fold(owned_bytes, |n, f| n.saturating_add(super::chunk_memory::feature_bytes(f)));
            let affordable = budget.saturating_sub(owned_bytes) / std::mem::size_of::<Feature>();
            if features.capacity().max(new_len) > affordable {
                return Err(area_budget());
            }
            if new_len > features.capacity() {
                // Grow in steps that amortize copies, charging the spare slots to the read.
                let capacity = features.capacity().saturating_mul(2).max(new_len).min(affordable.min(req.limit));
                features.try_reserve_exact(capacity - features.len()).map_err(|_| area_budget())?;
            }
            features.append(&mut chunk);
            Ok(())
        };
        let mut rows = super::chunk_memory::ReadRows::Chunks(super::chunk_memory::Chunker::new(64 << 10, &mut collect)?);
        let mut batch = self.visit_with(&|| Ok(Cursor::new(input.clone())), req, true, filter, &mut rows)?;
        batch.features = features;
        Ok(if self.info.indexed { unindexed_rows_note(batch) } else { batch })
    }

    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// A read assigns physical record ids even when records are skipped.
    fn window_row_order(&self, batch: &Batch) -> Option<super::WindowRowOrder> {
        super::dense_one_based_prefix(&batch.features)
    }

    fn reads_own_box(&self) -> bool {
        true
    }

    /// Its own system, in which it gives its features as the file holds them.
    fn coord_crs(&self) -> crate::raster::Crs {
        self.reproject.crs()
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        self.read_to_fit(req, usize::MAX)
    }

    fn read_to_fit(&self, req: &Request, bytes: usize) -> Result<Batch> {
        match &self.input {
            Input::Path(p, original) => self.read_with(
                &|| {
                    self.guard.check(p)?;
                    Ok(BufReader::new(open_input_file(p, original.as_deref().map(Vec::as_slice))?))
                },
                req,
                bytes,
                false,
            ),
            Input::Bytes(b) => self.read_with(&|| Ok(Cursor::new(b.clone())), req, bytes, false),
            Input::Remote(f) => self.read_remote(f, req, bytes, false, false, None),
        }
    }

    fn remote(&self) -> Option<Arc<Remote>> {
        match &self.input {
            Input::Remote(f) => Some(f.clone()),
            _ => None,
        }
    }

    /// A file or an upload; a file by its web address is read a view at a time, not in full.
    fn visits_chunks(&self) -> bool {
        !matches!(self.input, Input::Remote(_))
    }

    /// In file order, or the index's order for an extent, as a read; one feature decoded at a
    /// time from the file or upload.
    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.visit_file(extent, super::chunk_memory::ReadRows::Chunks(chunks))
    }

    fn splits_kinds(&self) -> bool {
        // A conversion's output has the types its converter gave it.
        !matches!(self.input, Input::Remote(_) | Input::Path(_, Some(_)))
    }

    fn visit_every_kind(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        split: &super::split::SplitProgress,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        let rows = super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: Some(split) };
        Some(self.visit_file(None, rows))
    }
}

impl FgbSource {
    /// [`FeatureSource::visit_chunks`], into `rows`.
    fn visit_file(&self, extent: Option<Extent>, mut rows: super::chunk_memory::ReadRows<'_>) -> Result<Batch> {
        let req = Request { extent, ..Request::all() };
        match &self.input {
            Input::Path(p, original) => self.visit_with(
                &|| {
                    self.guard.check(p)?;
                    Ok(BufReader::new(open_input_file(p, original.as_deref().map(Vec::as_slice))?))
                },
                &req,
                false,
                None,
                &mut rows,
            ),
            Input::Bytes(b) => self.visit_with(&|| Ok(Cursor::new(b.clone())), &req, false, None, &mut rows),
            Input::Remote(_) => Err(DataError::Unsupported("a whole FlatGeobuf by its web address read a chunk at a time".into())),
        }
    }
}

/// Every local and remote selection checks feature prefixes before allocating their bodies.
fn open_reader<R: Read + Seek>(r: R) -> Result<checked::Reader<R>> {
    checked::Reader::open(r)
}

fn err(e: flatgeobuf::Error) -> DataError {
    DataError::Format(format!("FlatGeobuf: {e}"))
}

/// Validates a complete ISO clock by supplying a neutral day. The original stays text,
/// so fractional digits past microseconds are checked as digits but never removed from values.
fn is_clock(s: &str) -> bool {
    let s = s.trim();
    if s.as_bytes().get(2) != Some(&b':') {
        return false;
    }
    let check = if let Some((head, tail)) = s.split_once('.') {
        let digits = tail.bytes().take_while(|c| c.is_ascii_digit()).count();
        format!("{head}.{}{}", tail.get(..digits.min(6)).unwrap_or_default(), tail.get(digits..).unwrap_or_default())
    } else {
        s.to_string()
    };
    crate::DateTime::parse(&format!("2000-01-01T{check}")).is_some()
}

/// The field type a column is read as; `None` for binary, which RustGIS has no field type for.
fn field_type(t: ColumnType) -> Option<FieldType> {
    Some(match t {
        ColumnType::Byte
        | ColumnType::UByte
        | ColumnType::Short
        | ColumnType::UShort
        | ColumnType::Int
        | ColumnType::UInt
        | ColumnType::Long
        | ColumnType::ULong => FieldType::Integer,
        ColumnType::Float | ColumnType::Double => FieldType::Double,
        ColumnType::Bool => FieldType::Boolean,
        ColumnType::Binary => return None,
        _ => FieldType::Text,
    })
}

/// Whether geometries have heights (Z) and measures (M).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Dims {
    z: bool,
    m: bool,
}

/// Writes a geometry as WKB with heights and measures, NaN for a vertex the file gives none: the
/// writer it passes the rest to would write 0, which is a height.
struct ZmWkb<'a>(WkbWriter<&'a mut Vec<u8>>);

/// The writer's own methods, called with what they are given.
macro_rules! pass_on {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        $(fn $name(&mut self, $($arg: $ty),*) -> geozero::error::Result<()> {
            self.0.$name($($arg),*)
        })*
    };
}

impl GeomProcessor for ZmWkb<'_> {
    fn dimensions(&self) -> CoordDimensions {
        self.0.dimensions()
    }

    fn coordinate(
        &mut self,
        x: f64,
        y: f64,
        z: Option<f64>,
        m: Option<f64>,
        t: Option<f64>,
        tm: Option<u64>,
        idx: usize,
    ) -> geozero::error::Result<()> {
        self.0.coordinate(x, y, z.or(Some(f64::NAN)), m.or(Some(f64::NAN)), t, tm, idx)
    }

    pass_on! {
        xy(x: f64, y: f64, idx: usize);
        empty_point(idx: usize);
        point_begin(idx: usize);
        point_end(idx: usize);
        multipoint_begin(size: usize, idx: usize);
        multipoint_end(idx: usize);
        linestring_begin(tagged: bool, size: usize, idx: usize);
        linestring_end(tagged: bool, idx: usize);
        multilinestring_begin(size: usize, idx: usize);
        multilinestring_end(idx: usize);
        polygon_begin(tagged: bool, size: usize, idx: usize);
        polygon_end(tagged: bool, idx: usize);
        multipolygon_begin(size: usize, idx: usize);
        multipolygon_end(idx: usize);
        geometrycollection_begin(size: usize, idx: usize);
        geometrycollection_end(idx: usize);
        circularstring_begin(size: usize, idx: usize);
        circularstring_end(idx: usize);
        compoundcurve_begin(size: usize, idx: usize);
        compoundcurve_end(idx: usize);
        curvepolygon_begin(size: usize, idx: usize);
        curvepolygon_end(idx: usize);
        multicurve_begin(size: usize, idx: usize);
        multicurve_end(idx: usize);
        multisurface_begin(size: usize, idx: usize);
        multisurface_end(idx: usize);
        triangle_begin(tagged: bool, size: usize, idx: usize);
        triangle_end(tagged: bool, idx: usize);
        polyhedralsurface_begin(size: usize, idx: usize);
        polyhedralsurface_end(idx: usize);
        tin_begin(size: usize, idx: usize);
        tin_end(idx: usize);
    }
}

/// A feature's geometry as WKB, with the heights and measures the file has (`dims`).
fn encoded(feature: &flatgeobuf::FgbFeature, dims: Dims) -> Option<Vec<u8>> {
    if dims == Dims::default() {
        return feature.to_wkb(CoordDimensions::xy()).ok();
    }
    let mut out = Vec::new();
    let of = CoordDimensions { z: dims.z, m: dims.m, t: false, tm: false };
    feature.process_geom(&mut ZmWkb(WkbWriter::with_opts(&mut out, geozero::wkb::WkbDialect::Wkb, of, None, Vec::new()))).ok()?;
    Some(out)
}

/// `geometry`, as a read placed it, with the heights and measures of its vertices.
fn shape(geometry: crate::Geometry, zm: Option<Zm>) -> Result<Shape> {
    Shape::try_of(geometry, zm).map_err(|_| DataError::Format("not enough memory for a FlatGeobuf geometry".into()))
}

/// Gives `out` the features a sample kept, and says what those lost.
fn take_sample(sample: FeatureSampler, out: &mut Batch) {
    let (features, lost) = sample.features();
    out.features = features;
    lost.say(out);
}

/// A feature's geometry as a read takes it, with its heights and measures, and what it lost, or
/// `None` when it can't be read: also when it doesn't hold what the reader indexes
/// ([`geometry_fits`]). `kind` is the file's geometry type and `dims` what its geometries have, from
/// its header. No memory for the heights or a curve's segments, or Cancel, is an error, not a feature to skip.
fn geometry_of(feature: &flatgeobuf::FgbFeature, kind: GeometryKind, dims: Dims) -> Result<Option<(Shape, GeometryLost)>> {
    geometry_wkb(feature, kind, dims).map_or(Ok(None), |bytes| wkb::read(&bytes))
}

/// The WKB [`geometry_of`] reads: `None` for a geometry it doesn't take. Views and the date pass
/// take it from here, so they skip the same features.
fn geometry_wkb(feature: &flatgeobuf::FgbFeature, kind: GeometryKind, dims: Dims) -> Option<Vec<u8>> {
    if geometry_fits(feature, kind) { encoded(feature, dims) } else { None }
}

/// Decodes area geometry as [`geometry_of`], distinguishing null and empty shapes from malformed geometry.
fn area_geometry(feature: &flatgeobuf::FgbFeature, kind: GeometryKind, dims: Dims) -> Result<Option<Option<(Shape, GeometryLost)>>> {
    use GeometryKind as K;
    let Some(g) = feature.fbs_feature().geometry() else { return Ok(Some(None)) };
    let kind = if kind == K::Unknown { g.type_() } else { kind };
    if geometry_part_fits(&g, kind, 0)
        && let Some(bytes) = encoded(feature, dims)
        && let Some(plain) = wkb::straight(&bytes)?
        && let Some(decoded) = wkb::decode_with_empty(&plain.bytes)
    {
        let Some(geometry) = decoded else { return Ok(Some(None)) };
        let part = wkb::drops_members(&plain.bytes, &geometry);
        let (shape, infinite) = wkb::shape(geometry, &plain.bytes)?;
        let lost = GeometryLost { part, infinite, curved: plain.curved, curve_type: plain.curve_type };
        return Ok(Some(Some((shape, lost))));
    }
    // The geometry converter requires coordinate or part vectors even for these empty shapes.
    let empty = match kind {
        K::Point | K::MultiPoint | K::LineString | K::CircularString | K::MultiLineString | K::Polygon => {
            g.xy().is_none_or(|xy| xy.is_empty()) && g.ends().is_none_or(|ends| ends.is_empty())
        }
        K::MultiPolygon | K::GeometryCollection | K::CompoundCurve | K::CurvePolygon | K::MultiCurve | K::MultiSurface => {
            g.parts().is_none_or(|parts| parts.is_empty())
        }
        _ => false,
    };
    Ok(empty.then_some(None))
}

type GeometryKind = flatgeobuf::GeometryType;

/// The most the WKB of `g`, nested `depth` deep, takes: a head and count for it and for each part,
/// line and ring, 21 bytes a coordinate (a multipoint's points each have a head), and 8 more for each
/// of the heights and measures the file has. Deeper
/// than [`geometry_part_fits`] reads is counted as nothing, as such a geometry isn't read.
fn wkb_bound(g: &flatgeobuf::Geometry<'_>, dims: Dims, depth: u32) -> usize {
    if depth > 32 {
        return 0;
    }
    let coords = g.xy().map_or(0, |xy| xy.len() / 2).saturating_mul(21 + 8 * (usize::from(dims.z) + usize::from(dims.m)));
    let ends = g.ends().map_or(1, |e| e.len().max(1)).saturating_mul(18);
    let parts = g.parts().map_or(0, |p| p.iter().fold(0usize, |n, part| n.saturating_add(wkb_bound(&part, dims, depth + 1))));
    crate::memory::allocation_block(coords.saturating_add(ends).saturating_add(parts).saturating_add(9))
}

/// Checks coordinate counts and ring or line ends before decoding geometry, including each
/// nested part. The decoder follows the stored ends and takes only the first coordinate of a
/// point. Check before decoding to bound nesting and reject malformed geometry, including a
/// point with extra ordinates that would otherwise be dropped (#3006).
fn geometry_fits(feature: &flatgeobuf::FgbFeature, kind: GeometryKind) -> bool {
    // As the reader does: the file's type, or the feature's own when the file says Unknown.
    feature.fbs_feature().geometry().is_none_or(|g| {
        let kind = if kind == GeometryKind::Unknown { g.type_() } else { kind };
        geometry_part_fits(&g, kind, 0)
    })
}

/// [`geometry_fits`] for `g`, read as `kind`.
fn geometry_part_fits(g: &flatgeobuf::Geometry<'_>, kind: GeometryKind, depth: u32) -> bool {
    use GeometryKind as K;
    // Parts within parts are a collection's; a file nesting them deeper is refused, not followed.
    if depth > 32 {
        return false;
    }
    // These are read from their parts alone: their own xy and ends are never looked at.
    let from_parts = matches!(
        kind,
        K::MultiPolygon
            | K::PolyhedralSurface
            | K::GeometryCollection
            | K::MultiCurve
            | K::MultiSurface
            | K::CompoundCurve
            | K::CurvePolygon
    );
    if !from_parts {
        let values = g.xy().map_or(0, |xy| xy.len());
        // A point holds exactly one pair; the decoder only reads its first pair.
        if !values.is_multiple_of(2) || (kind == K::Point && values != 2) {
            return false;
        }
        // Ends are read only for these kinds, and only when there are two or more of them.
        let reads_ends = matches!(kind, K::Polygon | K::MultiLineString | K::Triangle | K::TIN);
        if let Some(ends) = g.ends().filter(|ends| reads_ends && ends.len() > 1) {
            let mut last = 0usize;
            for end in ends.iter() {
                let end = usize::try_from(end).unwrap_or(usize::MAX);
                if end < last || end.saturating_mul(2) > values {
                    return false;
                }
                last = end;
            }
        }
        // Read from its own xy alone: parts it carries are never looked at.
        return true;
    }
    // A multi-polygon's parts are read as polygons whatever they say; the rest by their own type.
    g.parts().is_none_or(|parts| {
        parts.iter().all(|part| {
            let read_as = if matches!(kind, K::MultiPolygon | K::PolyhedralSurface) { K::Polygon } else { part.type_() };
            geometry_part_fits(&part, read_as, depth + 1)
        })
    })
}

/// Whether a feature's property bytes hold what they say, laid out as FlatGeobuf has them: each a
/// column index (`u16`), then the value, its width fixed by the column's type, or a `u32` length
/// and that many bytes for text, JSON, date-times and binary. A feature that fails this check
/// is skipped as unreadable before any of its properties are processed.
fn properties_fit(feature: &flatgeobuf::FgbFeature, kinds: &[ColumnType]) -> bool {
    let Some(bytes) = feature.fbs_feature().properties().map(|p| p.bytes()) else { return true };
    let mut at = 0usize;
    // As the reader does, a single byte left at the end is ignored.
    while at.saturating_add(1) < bytes.len() {
        let Some(&[lo, hi]) = bytes.get(at..at + 2) else { return false };
        at += 2;
        // An index past the columns is the reader's own error, not a panic.
        let Some(kind) = kinds.get(usize::from(u16::from_le_bytes([lo, hi]))) else { return true };
        let width = match *kind {
            ColumnType::Byte | ColumnType::UByte | ColumnType::Bool => 1,
            ColumnType::Short | ColumnType::UShort => 2,
            ColumnType::Int | ColumnType::UInt | ColumnType::Float => 4,
            ColumnType::Long | ColumnType::ULong | ColumnType::Double => 8,
            ColumnType::String | ColumnType::Json | ColumnType::DateTime | ColumnType::Binary => {
                let Some(&[a, b, c, d]) = bytes.get(at..at.saturating_add(4)) else { return false };
                at += 4;
                usize::try_from(u32::from_le_bytes([a, b, c, d])).unwrap_or(usize::MAX)
            }
            // A type the reader doesn't know: it reads nothing for it, and neither does this.
            _ => 0,
        };
        match at.checked_add(width) {
            Some(end) if end <= bytes.len() => at = end,
            _ => return false,
        }
    }
    true
}

/// Collects a feature's properties into values in field order.
struct Props<'a> {
    fields: &'a [Field],
    /// The field of each header column (see [`FgbSource::slots`]).
    slots: &'a [Option<usize>],
    values: Vec<Value>,
    unread_dates: Vec<usize>,
    rounded_dates: Vec<usize>,
}

impl PropertyProcessor for Props<'_> {
    fn property(&mut self, idx: usize, _name: &str, v: &ColumnValue) -> flatgeobuf::geozero::error::Result<bool> {
        // A column left out (binary), or past the header's.
        let Some(&Some(idx)) = self.slots.get(idx) else { return Ok(false) };
        let value = match v {
            ColumnValue::Byte(x) => Value::Int(i64::from(*x)),
            ColumnValue::UByte(x) => Value::Int(i64::from(*x)),
            ColumnValue::Bool(x) => Value::Bool(*x),
            ColumnValue::Short(x) => Value::Int(i64::from(*x)),
            ColumnValue::UShort(x) => Value::Int(i64::from(*x)),
            ColumnValue::Int(x) => Value::Int(i64::from(*x)),
            ColumnValue::UInt(x) => Value::Int(i64::from(*x)),
            ColumnValue::Long(x) => Value::Int(*x),
            ColumnValue::ULong(x) => i64::try_from(*x).map(Value::Int).unwrap_or(Value::Float(*x as f64)),
            ColumnValue::Float(x) => Value::Float(f64::from(*x)),
            ColumnValue::Double(x) => Value::Float(*x),
            ColumnValue::String(s) | ColumnValue::Json(s) | ColumnValue::DateTime(s) => Value::Text((*s).to_string()),
            ColumnValue::Binary(_) => Value::Null,
        };
        // Integers in a Double column stay numbers of the column's type.
        let value = match (self.fields.get(idx).map(|f| f.ty), value) {
            (Some(FieldType::Double), Value::Int(i)) => Value::Float(i as f64),
            (Some(ty @ (FieldType::Date | FieldType::DateTime)), Value::Text(s)) => {
                let (value, rounded) = Value::parse_stored_counted(&s, ty);
                if !s.trim().is_empty() && value.is_null() {
                    super::unread_date(&mut self.unread_dates, idx);
                } else if rounded {
                    super::unread_date(&mut self.rounded_dates, idx);
                }
                value
            }
            (_, v) => v,
        };
        if let Some(slot) = self.values.get_mut(idx) {
            *slot = value;
        }
        Ok(false)
    }
}

/// Writes a dataset as FlatGeobuf, with a spatial index (WGS 84 longitude/latitude).
pub fn write(ds: &crate::Dataset) -> Result<Vec<u8>> {
    write_in(ds, Crs::LonLat)
}

/// Writes a dataset whose geometry is in `crs`'s coordinates as FlatGeobuf, with a spatial index,
/// the file saying `crs`.
pub fn write_in(ds: &crate::Dataset, crs: Crs) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    write_features(&ds.name, ds.geometry_type, &ds.fields, FileCrs::of(ds, crs), &mut out, &mut |add| ds.features.visit_row_chunks(add))?;
    Ok(out)
}

/// Counts from the completed pass only. Rows without geometry write no values.
#[derive(Debug)]
pub(crate) struct Written {
    pub left_out: usize,
    pub rounded: Vec<usize>,
    pub unfit: Vec<usize>,
}

/// Writes FlatGeobuf with a spatial index to `out`, in `crs`'s coordinates: the features `feed`
/// hands to the function it is given, a run at a time, their attributes named by `fields`.
/// Returns the omitted row count and per-column numeric losses. The writer keeps each feature in a
/// temporary file on native targets and holds the encoded features in memory on wasm. Index
/// construction also holds bounds and an index entry per written feature on both targets.
///
/// A point layer's file takes the type of its first point. Should a later one be of the other
/// kind (a multipoint after points, or a point after multipoints), the export starts again
/// (feeding the features again) with each feature's type in the file, which a file of one type
/// can't hold. It starts again too when a feature has the first heights, or the first measures: the
/// file says at its start whether its geometries have them, and then each one gives them, NaN for a
/// vertex without one. Nothing reaches `out` before the last feature, so the first run leaves it empty.
pub(crate) fn write_features(
    name: &str,
    geometry_type: GeometryType,
    fields: &[Field],
    crs: FileCrs,
    out: &mut dyn std::io::Write,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[Feature]) -> Result<()>) -> Result<()>,
) -> Result<Written> {
    let crs = &crs;
    let mut holds = Holds::default();
    // Each run that starts again finds one of the three it didn't know of.
    for _ in 0..4 {
        match write_run(name, geometry_type, fields, crs, holds, out, feed)? {
            Ok(written) => return Ok(written),
            Err(found) => holds = found,
        }
    }
    Err(DataError::Format("FlatGeobuf: the export didn't settle on a geometry type".into()))
}

/// The browser has no physical-memory figure for the planner. Use a fixed share of wasm
/// memory for staging alongside the separate feature-read and download buffers.
#[cfg(any(target_arch = "wasm32", test))]
const STAGING_BUDGET: usize = 256 << 20;

#[cfg(any(target_arch = "wasm32", test))]
fn stage_row(staging: usize, row_bytes: usize) -> Result<usize> {
    // The encoder doesn't expose its staging size ahead of time. Allow twice the row
    // estimate for the encoded data and buffer growth, plus 128 bytes for index bookkeeping.
    let staging = staging.saturating_add(row_bytes.saturating_mul(2).saturating_add(128));
    if staging > STAGING_BUDGET {
        return Err(DataError::Format(
            "FlatGeobuf: the layer exceeds the browser's 256 MiB writer memory budget; export a smaller layer or use the desktop app"
                .into(),
        ));
    }
    Ok(staging)
}

#[cfg(test)]
#[test]
fn browser_staging_accepts_its_limit_and_refuses_the_next_row() {
    let full = stage_row((256 << 20) - 256, 64).unwrap();
    assert_eq!(full, 256 << 20);
    let error = stage_row(full, 1).unwrap_err().to_string();
    assert!(error.contains("256 MiB writer memory budget"), "{error}");
    assert!(stage_row(0, usize::MAX).is_err());
}

/// What a FlatGeobuf file says of its features before the first: whether each gives its own geometry
/// type, as points and multipoints together do, and whether they have heights and measures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Holds {
    mixed_points: bool,
    dims: Dims,
}

/// The heights and measures of a geometry of `n` vertices as a file with `dims` gives them, NaN where
/// `zm` has none: a reader takes a geometry without them there for a damaged one.
fn filled(zm: Option<&Zm>, dims: Dims, n: usize) -> Option<Zm> {
    let list = |has: bool, values: Option<&[f64]>| has.then(|| values.map_or_else(|| vec![f64::NAN; n], <[f64]>::to_vec));
    Zm::new(list(dims.z, zm.and_then(Zm::z)), list(dims.m, zm.and_then(Zm::m))).ok()
}

/// What [`filled`] adds to a row whose own values are `zm`: a number for each of its `n` vertices in
/// each list the file has and the row doesn't.
#[cfg(any(target_arch = "wasm32", test))]
fn filled_bytes(zm: Option<&Zm>, dims: Dims, n: usize) -> usize {
    let lists = usize::from(dims.z && zm.and_then(Zm::z).is_none()) + usize::from(dims.m && zm.and_then(Zm::m).is_none());
    n.saturating_mul(lists).saturating_mul(size_of::<f64>())
}

/// `value` as a number or yes/no column of type `ty` holds it, `None` for null and for one it can't
/// hold. A Double column takes a NaN or an infinity as it is.
fn typed(ty: FieldType, value: ValueRef<'_>) -> Option<Value> {
    match ty {
        FieldType::Integer => super::parquet::int_cell(value).map(Value::Int),
        FieldType::Double => match value {
            ValueRef::Float(x) => Some(Value::Float(x)),
            _ => value.as_f64().map(Value::Float),
        },
        FieldType::Boolean => super::parquet::bool_cell(value).map(Value::Bool),
        FieldType::Text | FieldType::Date | FieldType::DateTime => None,
    }
}

/// One run of [`write_features`] of a file that `holds` what is known so far: how many were left
/// out, or, when the features turned out to need more, what the file holds then. With
/// `mixed_points`, a point layer's geometry of another kind (a line, a polygon) is refused: a
/// file of mixed types is read as the layer of its first feature's kind.
fn write_run(
    name: &str,
    geometry_type: GeometryType,
    fields: &[Field],
    crs: &FileCrs,
    holds: Holds,
    out: &mut dyn std::io::Write,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[Feature]) -> Result<()>) -> Result<()>,
) -> Result<std::result::Result<Written, Holds>> {
    let Holds { mixed_points, dims } = holds;
    use flatgeobuf::geozero::wkb::Wkb;
    use flatgeobuf::{FgbCrs, FgbWriter, FgbWriterOptions, GeometryType as G};
    let ty = match geometry_type {
        GeometryType::Point => G::Unknown,
        GeometryType::Polyline => G::MultiLineString,
        GeometryType::Polygon => G::MultiPolygon,
        GeometryType::None => {
            return Err(DataError::Unsupported("a table without geometry as FlatGeobuf (export it to CSV instead)".into()));
        }
    };
    let wkt = crs.wkt();
    let code = i32::from(crs.epsg());
    let options = FgbWriterOptions {
        crs: FgbCrs { org: (code > 0).then_some("EPSG"), code, wkt: wkt.as_deref(), ..Default::default() },
        detect_type: !mixed_points,
        has_z: dims.z,
        has_m: dims.m,
        ..Default::default()
    };
    let mut w = FgbWriter::create_with_options(name, ty, options).map_err(err)?;
    for f in fields {
        let t = match f.ty {
            FieldType::Integer => ColumnType::Long,
            FieldType::Double => ColumnType::Double,
            FieldType::Boolean => ColumnType::Bool,
            FieldType::Text => ColumnType::String,
            FieldType::Date | FieldType::DateTime => ColumnType::DateTime,
        };
        w.add_column(&f.name, t, |_, c| c.nullable = true);
    }
    let mut written = Written { left_out: 0, rounded: vec![0; fields.len()], unfit: vec![0; fields.len()] };
    let (mut first_multi, mut again) = (None, None);
    #[cfg(target_arch = "wasm32")]
    let mut staging = 0usize;
    let fed = feed(&mut |features| {
        let found =
            features.iter().filter_map(|f| f.zm()).fold(dims, |d, zm| Dims { z: d.z || zm.z().is_some(), m: d.m || zm.m().is_some() });
        if found != dims {
            again = Some(Holds { dims: found, ..holds });
            // Stops the traversal; the export starts again.
            return Err(DataError::Format("FlatGeobuf: starting again".into()));
        }
        for feat in features {
            crate::progress::step(1)?;
            let Some(g) = &feat.geometry else {
                written.left_out += 1;
                continue;
            };
            if geometry_type == GeometryType::Point {
                let multi = match g {
                    crate::Geometry::Point(_) => Some(false),
                    crate::Geometry::MultiPoint(_) => Some(true),
                    _ => None,
                };
                match (multi, mixed_points) {
                    (Some(m), false) if *first_multi.get_or_insert(m) != m => {
                        again = Some(Holds { mixed_points: true, ..holds });
                        // Stops the traversal; the export starts again.
                        return Err(DataError::Format("FlatGeobuf: starting again".into()));
                    }
                    (None, true) => {
                        return Err(DataError::Format(format!(
                            "FlatGeobuf: feature {} of a point layer isn't a point or multipoint",
                            feat.id
                        )));
                    }
                    _ => {}
                }
            }
            #[cfg(target_arch = "wasm32")]
            {
                let row_bytes = crate::Features::held_bytes_for_rows(std::slice::from_ref(feat));
                let filled = filled_bytes(feat.zm(), dims, g.coord_count());
                staging = stage_row(staging, row_bytes.saturating_add(filled))?;
            }
            // Refuse an invalid date before writing its native column: otherwise another reader
            // could replace it with null, while this writer reported a successful, lossless export.
            // A date is what a read takes as one (digits past the microsecond included: the text
            // is written as it is, and a read rounds it and says so).
            for (field, value) in fields.iter().zip(&feat.attrs) {
                if field.ty.is_temporal() && !value.is_null() && Value::parse_stored_counted(&value.to_string(), field.ty).0.is_null() {
                    return Err(DataError::Format(format!(
                        "FlatGeobuf: feature {} has an invalid date in '{}'",
                        feat.id,
                        crate::io::dbf_notice_name(&field.name)
                    )));
                }
            }
            let mut failed = None;
            w.add_feature_geom(Wkb(wkb::encode_with(g, filled(feat.zm(), dims, g.coord_count()).as_ref())), |out| {
                use flatgeobuf::geozero::PropertyProcessor;
                for (i, (f, v)) in fields.iter().zip(&feat.attrs).enumerate() {
                    // The column says how its bytes are read, whatever kind the value is.
                    let held = match f.ty {
                        FieldType::Integer | FieldType::Double | FieldType::Boolean => match typed(f.ty, v.view()) {
                            Some(held) => {
                                if f.ty == FieldType::Double && matches!(v, Value::Int(_)) && v.view().rounds_as_double() {
                                    super::rounded_at(&mut written.rounded, i);
                                }
                                Cow::Owned(held)
                            }
                            None => {
                                if !v.asks_null()
                                    && let Some(count) = written.unfit.get_mut(i)
                                {
                                    *count += 1;
                                }
                                continue;
                            }
                        },
                        FieldType::Text if !v.is_null() && !matches!(v, Value::Text(_)) => Cow::Owned(Value::Text(v.to_string())),
                        _ => Cow::Borrowed(v),
                    };
                    let v = held.as_ref();
                    let r = match v {
                        Value::Null => continue,
                        Value::Int(x) => out.property(i, &f.name, &ColumnValue::Long(*x)),
                        Value::Float(x) => out.property(i, &f.name, &ColumnValue::Double(*x)),
                        Value::Bool(x) => out.property(i, &f.name, &ColumnValue::Bool(*x)),
                        // A date field's text as its day (a midnight `…T00:00:00` too), so a read
                        // still finds a column of dates; a date-time's text as it is.
                        Value::Text(x) if f.ty == FieldType::Date => match Value::parse_stored_counted(x, f.ty).0 {
                            Value::Date(d) => out.property(i, &f.name, &ColumnValue::DateTime(&d.to_string())),
                            _ => out.property(i, &f.name, &ColumnValue::DateTime(x)),
                        },
                        Value::Text(x) if f.ty == FieldType::DateTime => out.property(i, &f.name, &ColumnValue::DateTime(x)),
                        Value::Text(x) => out.property(i, &f.name, &ColumnValue::String(x)),
                        // A midnight in a date field as its day, as text that is one.
                        Value::DateTime(t) if f.ty == FieldType::Date && t.is_date() => {
                            out.property(i, &f.name, &ColumnValue::DateTime(&t.date().to_string()))
                        }
                        Value::Date(_) | Value::DateTime(_) => out.property(i, &f.name, &ColumnValue::DateTime(&v.to_string())),
                    };
                    if let Err(e) = r {
                        failed = Some(e.to_string());
                    }
                }
            })
            .map_err(|e| DataError::Format(format!("FlatGeobuf: {e}")))?;
            if let Some(e) = failed {
                return Err(DataError::Format(format!("FlatGeobuf: {e}")));
            }
        }
        Ok(())
    });
    if let Some(found) = again {
        return Ok(Err(found));
    }
    fed?;
    w.write(out).map_err(err)?;
    Ok(Ok(written))
}

#[cfg(test)]
mod geometry_fits_tests {
    use super::{GeometryKind, geometry_part_fits};
    use flatbuffers::FlatBufferBuilder;
    use flatgeobuf::{Geometry, GeometryArgs};

    /// `g`, built in a buffer of its own, as the reader would see it.
    fn fits(build: impl FnOnce(&mut FlatBufferBuilder<'static>) -> flatbuffers::WIPOffset<Geometry<'static>>, kind: GeometryKind) -> bool {
        let mut fbb = FlatBufferBuilder::new();
        let root = build(&mut fbb);
        fbb.finish(root, None);
        let g = flatbuffers::root::<Geometry>(fbb.finished_data()).unwrap();
        geometry_part_fits(&g, kind, 0)
    }

    fn square<'a>(fbb: &mut FlatBufferBuilder<'a>) -> flatbuffers::WIPOffset<Geometry<'a>> {
        let xy = fbb.create_vector(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
        Geometry::create(fbb, &GeometryArgs { xy: Some(xy), type_: GeometryKind::Polygon, ..Default::default() })
    }

    /// A multi-polygon whose own `xy` is there but empty reads from its parts, so it fits; a point
    /// with an empty or absent `xy` doesn't, nor a collection's point part (#3006).
    #[test]
    fn a_point_is_held_to_its_coordinate_and_a_multi_part_geometry_is_not() {
        let multi = |kind| {
            fits(
                |fbb| {
                    let part = square(fbb);
                    let parts = fbb.create_vector(&[part]);
                    let xy = fbb.create_vector::<f64>(&[]);
                    Geometry::create(fbb, &GeometryArgs { xy: Some(xy), parts: Some(parts), type_: kind, ..Default::default() })
                },
                kind,
            )
        };
        assert!(multi(GeometryKind::MultiPolygon));
        assert!(multi(GeometryKind::GeometryCollection), "its polygon part fits");
        // Read as a point, as a file whose header says Point reads it: refused.
        assert!(!multi(GeometryKind::Point));
        let empty_point = |fbb: &mut FlatBufferBuilder<'static>| {
            let xy = fbb.create_vector::<f64>(&[]);
            Geometry::create(fbb, &GeometryArgs { xy: Some(xy), type_: GeometryKind::Point, ..Default::default() })
        };
        assert!(!fits(empty_point, GeometryKind::Point));
        let no_xy = |fbb: &mut FlatBufferBuilder<'static>| {
            Geometry::create(fbb, &GeometryArgs { type_: GeometryKind::Point, ..Default::default() })
        };
        assert!(!fits(no_xy, GeometryKind::Point), "a point with no xy at all is refused too");
        let collection = fits(
            |fbb| {
                let point = empty_point(fbb);
                let parts = fbb.create_vector(&[point]);
                Geometry::create(fbb, &GeometryArgs { parts: Some(parts), type_: GeometryKind::GeometryCollection, ..Default::default() })
            },
            GeometryKind::GeometryCollection,
        );
        assert!(!collection, "a collection reads its point part as a point");
        assert!(fits(square, GeometryKind::Polygon));
        // A multi-polygon's own xy, odd or not, is never read; a polygon's is, parts or not.
        let odd_own = |kind| {
            fits(
                |fbb| {
                    let part = square(fbb);
                    let parts = fbb.create_vector(&[part]);
                    let xy = fbb.create_vector(&[1.0, 2.0, 3.0]);
                    Geometry::create(fbb, &GeometryArgs { xy: Some(xy), parts: Some(parts), type_: kind, ..Default::default() })
                },
                kind,
            )
        };
        assert!(odd_own(GeometryKind::MultiPolygon));
        assert!(!odd_own(GeometryKind::Polygon));
        // A polygon's parts are never read, so a broken one doesn't refuse it.
        let polygon_with_broken_part = fits(
            |fbb| {
                let xy = fbb.create_vector(&[1.0, 2.0, 3.0]);
                let part = Geometry::create(fbb, &GeometryArgs { xy: Some(xy), type_: GeometryKind::Point, ..Default::default() });
                let parts = fbb.create_vector(&[part]);
                let xy = fbb.create_vector(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
                Geometry::create(
                    fbb,
                    &GeometryArgs { xy: Some(xy), parts: Some(parts), type_: GeometryKind::Polygon, ..Default::default() },
                )
            },
            GeometryKind::Polygon,
        );
        assert!(polygon_with_broken_part);
        // Stray ends are refused only where the reader follows them: on a polygon, two or more.
        let with_ends = |kind, ends: &'static [u32]| {
            fits(
                |fbb| {
                    let xy = fbb.create_vector(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
                    let ends = fbb.create_vector(ends);
                    Geometry::create(fbb, &GeometryArgs { xy: Some(xy), ends: Some(ends), type_: kind, ..Default::default() })
                },
                kind,
            )
        };
        assert!(with_ends(GeometryKind::LineString, &[9, 2]));
        assert!(with_ends(GeometryKind::MultiPoint, &[9, 2]));
        assert!(with_ends(GeometryKind::Polygon, &[9]), "one end is never read");
        assert!(!with_ends(GeometryKind::Polygon, &[2, 9]));
        assert!(!with_ends(GeometryKind::MultiLineString, &[3, 2]));
        assert!(with_ends(GeometryKind::Polygon, &[2, 4]));
    }

    /// A point or a line whose `xy` holds a stray third value is refused (and counted), not read
    /// with the value dropped unsaid (#3017).
    #[test]
    fn a_point_or_a_line_with_an_odd_xy_is_refused() {
        let odd = |kind| {
            fits(
                |fbb| {
                    let xy = fbb.create_vector(&[1.0, 2.0, 3.0]);
                    Geometry::create(fbb, &GeometryArgs { xy: Some(xy), type_: kind, ..Default::default() })
                },
                kind,
            )
        };
        assert!(!odd(GeometryKind::Point));
        assert!(!odd(GeometryKind::LineString));
    }

    /// The layer reader keeps a point with one pair of ordinates and counts a point with
    /// extra ordinates as skipped (#3017).
    #[test]
    fn a_point_with_extra_ordinates_is_skipped_and_said() {
        use flatgeobuf::{Feature, FeatureArgs, Header, HeaderArgs};
        let mut fbb = FlatBufferBuilder::new();
        let name = fbb.create_string("p");
        let header = Header::create(
            &mut fbb,
            &HeaderArgs {
                name: Some(name),
                geometry_type: GeometryKind::Point,
                features_count: 1,
                index_node_size: 0,
                ..Default::default()
            },
        );
        fbb.finish_size_prefixed(header, None);
        let header = fbb.finished_data().to_vec();
        for (coords, expected) in [(&[1.0, 2.0][..], (1, 0)), (&[1.0, 2.0, 3.0][..], (0, 1)), (&[1.0, 2.0, 3.0, 4.0][..], (0, 1))] {
            let mut fbb = FlatBufferBuilder::new();
            let xy = fbb.create_vector(coords);
            let g = Geometry::create(&mut fbb, &GeometryArgs { xy: Some(xy), ..Default::default() });
            let f = Feature::create(&mut fbb, &FeatureArgs { geometry: Some(g), ..Default::default() });
            fbb.finish_size_prefixed(f, None);
            let file = [&[b'f', b'g', b'b', flatgeobuf::VERSION, b'f', b'g', b'b', 0][..], &header, fbb.finished_data()].concat();
            let (ds, report) = crate::io::read_bytes("p.fgb", &file).unwrap();
            let kept = ds.features.iter().filter(|f| f.geometry.is_some()).count();
            assert_eq!((kept, report.skipped), expected, "{coords:?}: {report:?}");
        }
    }

    /// An indexed file whose header says 0 features has none, and is said to: 0, not an unknown
    /// count, and no Z values dropped (#5798). Without an index a 0 may be a count its writer
    /// didn't know.
    #[test]
    fn an_empty_indexed_file_reports_no_features() {
        for index in [true, false] {
            let options = flatgeobuf::FgbWriterOptions { write_index: index, has_z: true, ..Default::default() };
            let writer = flatgeobuf::FgbWriter::create_with_options("empty", GeometryKind::Point, options).unwrap();
            let mut bytes = Vec::new();
            writer.write(&mut bytes).unwrap();
            // An indexed file with data after its header isn't empty: it is refused, not read as such.
            let more = [&bytes[..], &[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]].concat();
            let read = super::super::open_bytes("more.fgb", more, None).and_then(|s| super::super::materialize(s.as_ref()));
            assert!(!index || read.is_err());
            let source = super::super::open_bytes("empty.fgb", bytes, None).unwrap();
            assert_eq!(source.info().count, index.then_some(0), "index: {index}");
            assert!(source.info().notes.is_empty(), "index: {index}: {:?}", source.info().notes);
            assert!(super::super::materialize(source.as_ref()).unwrap().0.features.is_empty());
        }
    }

    /// A collection of a point and a polygon keeps its point, which every read of the file says
    /// with the count (#4837), unless a sample leaves that feature out; one of two points keeps
    /// both, and nothing is said.
    #[test]
    fn a_collection_of_several_kinds_says_what_it_loses() {
        use super::super::{Request, materialize, open_bytes};
        use crate::loss::LossCode;
        let wkb = |second: Vec<u8>| {
            let mut wkb = vec![1u8, 7, 0, 0, 0, 2, 0, 0, 0];
            wkb.extend(crate::wkb::encode(&crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))));
            wkb.extend(second);
            wkb
        };
        let c = rustgis_geom::Coord::new;
        let ring = vec![c(3.0, 3.0), c(4.0, 3.0), c(4.0, 4.0), c(3.0, 3.0)];
        for (second, want) in [(crate::Geometry::Polygon(vec![vec![ring]]), 1), (crate::Geometry::Point(c(3.0, 3.0)), 0)] {
            let mut writer = flatgeobuf::FgbWriter::create("c", GeometryKind::GeometryCollection).unwrap();
            // A feature that loses nothing, stored first: an index needs two.
            for other in [&crate::Geometry::Point(c(2.0, 2.0)), &second] {
                writer.add_feature_geom(flatgeobuf::geozero::wkb::Wkb(wkb(crate::wkb::encode(other))), |_| {}).unwrap();
            }
            let mut bytes = Vec::new();
            writer.write(&mut bytes).unwrap();
            let lost = |notes: &crate::loss::Notes| {
                let lost: Vec<_> = notes.iter().filter(|n| n.loss == Some(LossCode::DroppedGeometry)).collect();
                assert_eq!(lost.len(), want, "{notes:?}");
                assert!(lost.iter().all(|n| n.contains("1 feature lost parts of its geometry")), "{notes:?}");
            };
            let source = open_bytes("c.fgb", bytes.clone(), None).unwrap();
            lost(&materialize(source.as_ref()).unwrap().1.messages);
            // Split, the polygon has a layer of its own and nothing is lost.
            let (points, report) = super::super::split::materialize(source.as_ref()).unwrap();
            assert_eq!((points.features.len(), report.split.len()), (2, want));
            assert!(report.split.iter().all(|l| l.name == "c polygons" && l.features[0].geometry.as_ref() == Some(&second)));
            assert!(report.messages.iter().all(|n| n.loss.is_none()), "{:?}", report.messages);
            let extent = crate::Extent::new(0.0, 0.0, 5.0, 5.0);
            lost(&source.read(&Request { extent: None, limit: 10, own: None }).unwrap().notes);
            lost(&source.read(&Request { extent: Some(extent), limit: 10, own: None }).unwrap().notes);
            let url = format!("https://test.example/collection-{want}.fgb");
            super::super::remote::testing::serve(&url, bytes.clone());
            let (send, receive) = std::sync::mpsc::channel();
            super::super::read_url_extent(&url, extent, None, Vec::new(), None, Box::new(move |result| send.send(result).unwrap()));
            // test-wait: a range reader that fails to deliver its result should fail the test.
            lost(&receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap().1.messages);
        }
    }

    /// A geometry to store: its kind, its coordinates, and its parts.
    #[derive(Clone)]
    struct Stored(GeometryKind, Vec<f64>, Vec<Stored>);

    impl Stored {
        /// Writes it with each vertex's index as its height.
        fn put<'a>(&self, fbb: &mut FlatBufferBuilder<'a>) -> flatbuffers::WIPOffset<Geometry<'a>> {
            let parts: Vec<_> = self.2.iter().map(|part| part.put(fbb)).collect();
            let parts = (!parts.is_empty()).then(|| fbb.create_vector(&parts));
            let heights: Vec<f64> = (0..self.1.len() / 2).map(|i| i as f64).collect();
            let [xy, z] = [&self.1, &heights].map(|v| (!v.is_empty()).then(|| fbb.create_vector(v)));
            Geometry::create(fbb, &GeometryArgs { xy, z, parts, type_: self.0, ..Default::default() })
        }
    }

    /// A FlatGeobuf named `c`, written by hand: the crate's writer refuses compound curves.
    fn stored_file(kind: GeometryKind, rows: &[Stored]) -> Vec<u8> {
        use flatgeobuf::{Feature, FeatureArgs, Header, HeaderArgs};
        let mut fbb = FlatBufferBuilder::new();
        let name = Some(fbb.create_string("c"));
        let features_count = rows.len() as u64;
        let args = HeaderArgs { name, geometry_type: kind, has_z: true, features_count, index_node_size: 0, ..Default::default() };
        let header = Header::create(&mut fbb, &args);
        fbb.finish_size_prefixed(header, None);
        let mut bytes = [&[b'f', b'g', b'b', flatgeobuf::VERSION, b'f', b'g', b'b', 0][..], fbb.finished_data()].concat();
        for row in rows {
            fbb.reset();
            let geometry = Some(row.put(&mut fbb));
            let row = Feature::create(&mut fbb, &FeatureArgs { geometry, ..Default::default() });
            fbb.finish_size_prefixed(row, None);
            bytes.extend_from_slice(fbb.finished_data());
        }
        bytes
    }

    /// A half circle, and a curve polygon of it.
    fn curves() -> [Stored; 2] {
        use GeometryKind as K;
        let arc = Stored(K::CircularString, vec![0.0, 0.0, 5.0, 5.0, 10.0, 0.0], vec![]);
        let ring = Stored(K::CompoundCurve, vec![], vec![arc.clone(), Stored(K::LineString, vec![10.0, 0.0, 0.0, 0.0], vec![])]);
        [arc, Stored(K::CurvePolygon, vec![], vec![ring])]
    }

    /// Every curve type is read as segments, which every read says with the count.
    #[test]
    fn a_curve_is_read_as_segments_and_said() {
        use super::super::{Request, materialize, open_bytes};
        use crate::GeometryType::{Polygon, Polyline};
        use GeometryKind as K;
        let [arc, surface] = curves();
        for (kind, curve, ty, size) in [
            (K::CircularString, arc.clone(), Polyline, 65),
            (K::CompoundCurve, surface.2[0].clone(), Polyline, 67),
            (K::CurvePolygon, surface.clone(), Polygon, 67),
            (K::MultiCurve, Stored(K::MultiCurve, vec![], vec![arc.clone(), arc]), Polyline, 130),
            (K::MultiSurface, Stored(K::MultiSurface, vec![], vec![surface]), Polygon, 67),
        ] {
            let source = open_bytes("c.fgb", stored_file(kind, &[curve.clone(), curve]), None).unwrap();
            assert_eq!(source.info().geometry_type, ty, "{kind:?}");
            let read = |extent| source.read(&Request { extent, limit: 10, own: None }).unwrap();
            let (all, near) = (read(None), read(Some(crate::Extent::new(0.0, 0.0, 10.0, 5.0))));
            let (ds, report) = materialize(source.as_ref()).unwrap();
            for (features, notes) in [(all.features, &all.notes), (near.features, &near.notes), (ds.features.to_vec(), &report.messages)] {
                let sizes: Vec<_> = features.iter().map(|f| f.geometry.as_ref().map_or(0, crate::Geometry::coord_count)).collect();
                assert_eq!(sizes, [size, size], "{kind:?}");
                let said: Vec<_> = notes.iter().filter(|n| n.contains("2 features had curves")).collect();
                assert_eq!(said.len(), 1, "{kind:?}: {notes:?}");
            }
        }
    }

    /// A whole read asks for the memory of a curve's segments before it makes them, and for nothing of the
    /// kind for a line.
    #[test]
    fn a_whole_read_asks_for_the_room_of_a_curve_before_it_is_converted() {
        use super::super::{
            open_bytes,
            split::{SplitProgress, feature_bytes},
        };
        use std::cell::{Cell, RefCell};
        let [arc, surface] = curves();
        let line = Stored(GeometryKind::LineString, arc.1.clone(), vec![]);
        // What was asked for before each feature, and its size.
        let read = |row: &Stored, left: usize| {
            let source = open_bytes("c.fgb", stored_file(row.0, &[row.clone(), row.clone()]), None).unwrap();
            let (asked, given) = (Cell::new(0), RefCell::new(Vec::new()));
            let check = |bytes: usize| {
                asked.set(asked.get().max(bytes));
                if bytes > left { Err(crate::DataError::Format("no room".into())) } else { Ok(()) }
            };
            let read = source
                .visit_every_kind(&check, &|| left, &SplitProgress::default(), &mut |feature, _| {
                    given.borrow_mut().push((asked.take(), feature_bytes(&feature)));
                    Ok(())
                })
                .unwrap();
            (read.map(|_| ()).map_err(|e| e.to_string()), given.into_inner())
        };
        for row in [&arc, &surface] {
            let (whole, given) = read(row, usize::MAX);
            whole.unwrap();
            assert_eq!(given.len(), 2);
            assert!(given.iter().all(|(asked, held)| asked >= held), "{given:?}");
            let most = given[0].0;
            assert_eq!(read(row, most), (Ok(()), given));
            assert_eq!(read(row, most - 1), (Err("no room".into()), vec![]));
        }
        assert!(matches!(&read(&line, 0), (Ok(()), given) if given.len() == 2 && given.iter().all(|(asked, _)| *asked == 0)));
    }

    /// An opening that Cancel reaches while it looks for the type of a file that declares none says so,
    /// rather than giving a source without one.
    #[test]
    fn cancel_ends_an_opening_that_looks_for_the_type() {
        use crate::progress::{install, tests::Counted};
        let arcs = (0..=6_000).flat_map(|i| [f64::from(i), f64::from(i % 2)]).collect();
        let bytes = stored_file(GeometryKind::Unknown, &[Stored(GeometryKind::CircularString, arcs, vec![])]);
        let mut stop = 0;
        let source = loop {
            let _run = install(Some(std::sync::Arc::new(Counted { after_checks: Some(stop), ..Default::default() })));
            match super::super::open_bytes("c.fgb", bytes.clone(), None) {
                Ok(source) => break source,
                Err(e) => assert!(matches!(e, crate::DataError::Cancelled), "look {stop}: {e}"),
            }
            stop += 1;
        };
        assert_eq!(source.info().geometry_type, crate::GeometryType::Polyline, "look {stop}");
        assert!(stop >= 2, "{stop}");
    }

    /// A view of curves is kept within its budget, from a file and by its address.
    #[test]
    fn a_view_keeps_curves_within_its_budget() {
        use std::sync::Arc;
        let mut rows = vec![curves()[0].clone(); 20];
        // Two points of an arc, in the box of the others: the index keeps rows of one box in order.
        rows[1].1 = vec![0.0, 0.0, 10.0, 5.0];
        let mut writer = flatgeobuf::FgbWriter::create("c", GeometryKind::CircularString).unwrap();
        for Stored(_, points, _) in &rows {
            let count = (points.len() / 2) as u32;
            let points: Vec<u8> = points.iter().flat_map(|v| v.to_le_bytes()).collect();
            let wkb = [&[1, 8, 0, 0, 0][..], &count.to_le_bytes(), &points].concat();
            writer.add_feature_geom(flatgeobuf::geozero::wkb::Wkb(wkb), |_| {}).unwrap();
        }
        let mut file = Vec::new();
        writer.write(&mut file).unwrap();
        let url = "https://test.example/curves.fgb";
        super::super::remote::testing::serve(url, file.clone());
        for source in [super::super::open_bytes("c.fgb", file, None), super::super::open_url_blocking(url)] {
            super::super::memory::assert_curves_kept_within_budget(&Arc::from(source.unwrap()), None);
        }
    }

    /// An area read of a file says its curves and leaves out a malformed one. A curve without
    /// vertices or parts has no location, as a line without any has none.
    #[test]
    fn flatgeobuf_area_says_curves_and_that_empty_ones_have_no_location() {
        use GeometryKind as K;
        let [arc, _] = curves();
        let even = Stored(K::CircularString, vec![0.0, 0.0, 5.0, 5.0], vec![]);
        let empty = [K::CircularString, K::CompoundCurve, K::CurvePolygon, K::MultiCurve, K::MultiSurface];
        let rows: Vec<_> = [arc, even].into_iter().chain(empty.map(|kind| Stored(kind, vec![], vec![]))).collect();
        let extent = crate::Extent::new(0.0, 0.0, 4.0, 4.0);
        let bytes = stored_file(K::Unknown, &rows);
        let (ds, report) = super::super::read_downloaded_extent("https://example.com/c.fgb", bytes, extent, None, &[], None).unwrap();
        let z = ds.features.to_vec()[0].zm().and_then(crate::Zm::z).map(|z| (z.len(), z[16]));
        assert_eq!((ds.features.len(), z, report.skipped), (1, Some((65, 0.5)), 1));
        for said in ["5 features without a location and 1 unreadable row were left out of the area", "1 feature had curves"] {
            assert!(report.messages.iter().any(|n| n.contains(said)), "{:?}", report.messages);
        }
    }

    /// A collection of a point and a curve polygon, split, gives the polygon a layer of its own.
    #[test]
    fn a_curve_beside_a_point_is_split_from_it() {
        use GeometryKind as K;
        let [_, surface] = curves();
        let point = Stored(K::Point, vec![1.0, 2.0], vec![]);
        // A feature of a point alone, stored first, makes the points the layer.
        let rows = [point.clone(), Stored(K::GeometryCollection, vec![], vec![point, surface])];
        let source = super::super::open_bytes("c.fgb", stored_file(K::Unknown, &rows), None).unwrap();
        let (_, report) = super::super::split::materialize(source.as_ref()).unwrap();
        let polygon = &report.split[0].features[0].geometry;
        assert!(matches!(polygon, Some(crate::Geometry::Polygon(p)) if p[0][0].len() == 67), "{polygon:?}");
    }

    /// This writer gives a row without a location the box of the row before it in the index, or
    /// an empty box, which no search meets, when it comes first: read through the index, by range
    /// or after a download, the area counts those found and says others may be uncounted.
    #[test]
    fn indexed_flatgeobuf_area_says_unlocated_rows_go_uncounted() {
        use crate::Extent;
        use crate::loss::LossCode;
        struct NoGeometry;
        impl flatgeobuf::geozero::GeozeroDatasource for NoGeometry {
            fn process<P: flatgeobuf::geozero::FeatureProcessor>(&mut self, _: &mut P) -> flatgeobuf::geozero::error::Result<()> {
                Ok(())
            }
        }
        for unlocated_first in [false, true] {
            let mut writer = flatgeobuf::FgbWriter::create("points", GeometryKind::Point).unwrap();
            let mut point = vec![1u8, 1, 0, 0, 0];
            point.extend(1f64.to_le_bytes());
            point.extend(1f64.to_le_bytes());
            if unlocated_first {
                writer.add_feature(NoGeometry).unwrap();
            }
            writer.add_feature_geom(flatgeobuf::geozero::wkb::Wkb(point), |_| {}).unwrap();
            if !unlocated_first {
                writer.add_feature(NoGeometry).unwrap();
            }
            let mut bytes = Vec::new();
            writer.write(&mut bytes).unwrap();
            let url = format!("https://test.example/indexed-unlocated-{unlocated_first}.fgb");
            super::super::remote::testing::serve(&url, bytes.clone());
            let extent = Extent::new(0.0, 0.0, 4.0, 4.0);
            let (send, receive) = std::sync::mpsc::channel();
            super::super::read_url_extent(&url, extent, None, Vec::new(), None, Box::new(move |result| send.send(result).unwrap()));
            // test-wait: a range reader that fails to deliver its result should fail the test.
            let ranged = receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
            let fallback = super::super::read_downloaded_extent(&url, bytes, extent, None, &[], None).unwrap();
            // After the point, the row shares its box and is found and counted; first, its box is
            // empty and nothing finds it. Both reads go through the index and agree.
            let counted = (!unlocated_first).then_some("points: 1 feature without a location was left out of the area");
            for (ds, report) in [ranged, fallback] {
                assert_eq!(ds.features.len(), 1);
                let losses: Vec<_> =
                    report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).map(|n| n.as_str()).collect();
                assert_eq!(losses, counted.into_iter().collect::<Vec<_>>(), "{unlocated_first}");
                assert!(report.messages.iter().any(|n| n.as_str().contains("left out uncounted")), "{report:?}");
            }
        }
    }

    /// An empty line has no location; a one-vertex line has a place but no shape, so it is
    /// unreadable. Both are said in one notice.
    #[test]
    fn flatgeobuf_area_tells_an_empty_line_from_a_one_vertex_line() {
        use crate::Extent;
        use crate::loss::LossCode;
        use flatgeobuf::{Feature, FeatureArgs, Header, HeaderArgs};
        let records: [&[f64]; 3] = [&[1.0, 1.0, 2.0, 2.0], &[], &[1.5, 1.5]];
        let mut fbb = FlatBufferBuilder::new();
        let name = fbb.create_string("lines");
        let header = Header::create(
            &mut fbb,
            &HeaderArgs {
                name: Some(name),
                geometry_type: GeometryKind::LineString,
                features_count: records.len() as u64,
                index_node_size: 0,
                ..Default::default()
            },
        );
        fbb.finish_size_prefixed(header, None);
        let mut bytes = [b'f', b'g', b'b', flatgeobuf::VERSION, b'f', b'g', b'b', 0].to_vec();
        bytes.extend_from_slice(fbb.finished_data());
        for xy in records {
            fbb.reset();
            let xy = fbb.create_vector(xy);
            let geometry = Some(Geometry::create(&mut fbb, &GeometryArgs { xy: Some(xy), ..Default::default() }));
            let row = Feature::create(&mut fbb, &FeatureArgs { geometry, ..Default::default() });
            fbb.finish_size_prefixed(row, None);
            bytes.extend_from_slice(fbb.finished_data());
        }
        let extent = Extent::new(0.0, 0.0, 4.0, 4.0);
        let (ds, report) = super::super::read_downloaded_extent("https://example.com/lines.fgb", bytes, extent, None, &[], None).unwrap();
        assert_eq!(ds.features.len(), 1);
        let losses: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).map(|n| n.as_str()).collect();
        assert_eq!(losses, ["lines: 1 feature without a location and 1 unreadable row were left out of the area"]);
    }

    #[test]
    fn flatgeobuf_area_distinguishes_unlocated_and_unreadable_rows() {
        use crate::Extent;
        use crate::loss::LossCode;
        use flatgeobuf::{Feature, FeatureArgs, Header, HeaderArgs};
        let points: [Option<&[f64]>; 4] = [Some(&[1.0, 1.0]), None, Some(&[]), Some(&[2.0, 2.0, 3.0])];
        for records in [&points[..1], &points[..]] {
            let mut fbb = FlatBufferBuilder::new();
            let name = fbb.create_string("points");
            let header = Header::create(
                &mut fbb,
                &HeaderArgs {
                    name: Some(name),
                    geometry_type: GeometryKind::Point,
                    features_count: records.len() as u64,
                    index_node_size: 0,
                    ..Default::default()
                },
            );
            fbb.finish_size_prefixed(header, None);
            let mut bytes = [b'f', b'g', b'b', flatgeobuf::VERSION, b'f', b'g', b'b', 0].to_vec();
            bytes.extend_from_slice(fbb.finished_data());
            for coords in records {
                fbb.reset();
                let geometry = coords.map(|xy| {
                    let xy = fbb.create_vector(xy);
                    Geometry::create(&mut fbb, &GeometryArgs { xy: Some(xy), ..Default::default() })
                });
                let row = Feature::create(&mut fbb, &FeatureArgs { geometry, ..Default::default() });
                fbb.finish_size_prefixed(row, None);
                bytes.extend_from_slice(fbb.finished_data());
            }
            let extent = Extent::new(0.0, 0.0, 4.0, 4.0);
            let (ds, report) =
                super::super::read_downloaded_extent("https://example.com/points.fgb", bytes, extent, None, &[], None).unwrap();
            assert_eq!(ds.features.len(), 1);
            assert!(report.messages.iter().all(|n| !n.as_str().contains("uncounted")), "read without an index, they are counted");
            let losses: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).map(|n| n.as_str()).collect();
            if records.len() == 1 {
                assert!(losses.is_empty(), "{losses:?}");
                assert_eq!(report.skipped, 0);
            } else {
                // One notice, both counts named.
                assert_eq!(losses, ["points: 2 features without a location and 1 unreadable row were left out of the area"]);
                assert_eq!(report.skipped, 1);
            }
        }
    }

    /// Collections nested around a point are followed 32 levels deep and refused past that, so a
    /// file can't make the reader recurse without end (#3017).
    #[test]
    fn collections_nest_no_deeper_than_the_limit() {
        let nested = |levels: usize| {
            fits(
                |fbb| {
                    let xy = fbb.create_vector(&[1.0, 2.0]);
                    let mut g = Geometry::create(fbb, &GeometryArgs { xy: Some(xy), type_: GeometryKind::Point, ..Default::default() });
                    for _ in 0..levels {
                        let parts = fbb.create_vector(&[g]);
                        g = Geometry::create(
                            fbb,
                            &GeometryArgs { parts: Some(parts), type_: GeometryKind::GeometryCollection, ..Default::default() },
                        );
                    }
                    g
                },
                GeometryKind::GeometryCollection,
            )
        };
        assert!(nested(32));
        assert!(!nested(33));
    }

    /// A multi-polygon's parts are read as polygons, so a part's ring end past its coordinates
    /// refuses the whole feature (#3017).
    #[test]
    fn a_multi_polygon_part_with_a_bad_ring_end_is_refused() {
        let multi = |ends: &'static [u32]| {
            fits(
                |fbb| {
                    let first = square(fbb);
                    let xy = fbb.create_vector(&[0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 0.0, 0.0]);
                    let ends = fbb.create_vector(ends);
                    let second = Geometry::create(
                        fbb,
                        &GeometryArgs { xy: Some(xy), ends: Some(ends), type_: GeometryKind::Polygon, ..Default::default() },
                    );
                    let parts = fbb.create_vector(&[first, second]);
                    Geometry::create(fbb, &GeometryArgs { parts: Some(parts), type_: GeometryKind::MultiPolygon, ..Default::default() })
                },
                GeometryKind::MultiPolygon,
            )
        };
        assert!(!multi(&[2, 9]));
        assert!(multi(&[2, 4]));
    }
}

#[cfg(test)]
mod zm_tests;

#[cfg(test)]
mod write_tests {
    use super::*;

    /// A header naming WGS 84 3D (EPSG:4979) with no definition says longitude/latitude, so GDAL's
    /// copy of it isn't said to be converted; another system's code doesn't.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_wgs84_3d_header_says_wgs84() {
        use flatgeobuf::{FgbCrs, FgbWriter, FgbWriterOptions};
        let dir = tempfile::tempdir().unwrap();
        let header = |code: i32| {
            let options = FgbWriterOptions { crs: FgbCrs { org: Some("EPSG"), code, ..Default::default() }, ..Default::default() };
            let w = FgbWriter::create_with_options("h", flatgeobuf::GeometryType::Point, options).unwrap();
            let path = dir.path().join(format!("{code}.fgb"));
            let mut out = Vec::new();
            w.write(&mut out).unwrap();
            std::fs::write(&path, out).unwrap();
            header_says_wgs84(&path)
        };
        assert!(header(4979));
        assert!(header(4326));
        assert!(!header(32611));
    }

    /// A wide layer whose values pack small is read whole a chunk at a time within a budget its
    /// values alone fill: the parts read count what they keep, typed, not each value as a value.
    /// A budget below what it keeps still refuses it.
    #[test]
    fn a_wide_packed_layer_is_read_within_what_it_keeps() {
        use crate::{Coord, Dataset, Geometry};
        let (width, rows) = (24, 24 * crate::columns::PART);
        let fields = (0..width).map(|i| Field::new(format!("f{i}"), if i % 2 == 0 { FieldType::Integer } else { FieldType::Text }));
        let mut wide = Dataset::new("wide", GeometryType::Point, fields.collect());
        for r in 0..rows {
            let attrs = (0..width).map(|i| if i % 2 == 0 { Value::Int((r % 7) as i64) } else { Value::Text(format!("kind {}", r % 5)) });
            wide.push_next(Some(Geometry::Point(Coord::new(r as f64, 0.0))), attrs.collect());
        }
        let source = super::super::open_bytes("wide.fgb", write_in(&wide, Crs::LonLat).unwrap(), None).unwrap();
        drop(wide);
        // What the values take as values, before their text and the rows they come in.
        let budget = (rows * width * size_of::<Value>()) as u64;
        let (loaded, _) = super::super::materialize_up_to(source.as_ref(), budget, "wide budget").unwrap();
        assert_eq!(loaded.features.len(), rows);
        let kept = loaded.features.held_bytes() as u64;
        assert!(kept < budget / 2, "the layer keeps {kept} bytes");
        let refused = super::super::materialize_up_to(source.as_ref(), kept - 1, "wide budget").map(|_| ()).map_err(|e| e.to_string());
        // Its own refusal, then what reading it whole needs (#4678 B7).
        let said = crate::DataError::Format("wide budget Read whole, it needs ".into()).to_string();
        assert!(refused.as_ref().is_err_and(|e| e.starts_with(&said)), "{refused:?}");
    }

    /// A point layer with points and multipoints (as a GeoJSON file gives) is written whole,
    /// each feature its own kind; a layer of points alone keeps its one geometry type.
    #[test]
    fn a_point_layer_mixing_points_and_multipoints_is_written() {
        use crate::{Coord, Dataset, Geometry};
        let mut ds = Dataset::new("m", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        ds.push(Some(Geometry::MultiPoint(vec![Coord::new(3.0, 4.0), Coord::new(5.0, 6.0)])), vec![Value::Int(2)]);
        let bytes = write_in(&ds, Crs::LonLat).unwrap();
        let (back, _) = crate::io::read_bytes("m.fgb", &bytes).unwrap();
        let mut got: Vec<(Value, Option<Geometry>)> = back.features.iter().map(|f| (f.attrs[0].clone(), f.geometry.clone())).collect();
        got.sort_by_key(|(n, _)| n.as_f64().map(|n| n as i64));
        let want: Vec<(Value, Option<Geometry>)> = ds.features.iter().map(|f| (f.attrs[0].clone(), f.geometry.clone())).collect();
        assert_eq!(got, want);
        let mut points = Dataset::new("p", GeometryType::Point, vec![]);
        points.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
        let header = flatgeobuf::FgbReader::open(std::io::Cursor::new(write_in(&points, Crs::LonLat).unwrap())).unwrap();
        assert_eq!(header.header().geometry_type(), flatgeobuf::GeometryType::Point);
    }

    /// Fed a chunk at a time (a layer read in place), the multipoint arrives after the point
    /// has set the file's type: the export starts again and writes both. A line in a point layer
    /// isn't written into a file of mixed types, which would read back as a line layer.
    #[test]
    fn a_streamed_point_layer_mixing_points_and_multipoints_starts_again() {
        use crate::{Coord, Geometry};
        let chunks = [
            vec![Feature::new(1, Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![])],
            vec![Feature::new(2, Some(Geometry::MultiPoint(vec![Coord::new(3.0, 4.0), Coord::new(5.0, 6.0)])), vec![])],
        ];
        let mut runs = 0;
        let mut out = Vec::new();
        write_features("m", GeometryType::Point, &[], Crs::LonLat.into(), &mut out, &mut |add| {
            runs += 1;
            chunks.iter().try_for_each(|c| add(c))
        })
        .unwrap();
        assert_eq!(runs, 2);
        let (back, _) = crate::io::read_bytes("m.fgb", &out).unwrap();
        let mut got: Vec<_> = back.features.iter().filter_map(|f| f.geometry.clone()).collect();
        got.sort_by_key(|g| matches!(g, Geometry::MultiPoint(_)));
        assert_eq!(got, chunks.iter().flatten().filter_map(|f| f.geometry.clone()).collect::<Vec<_>>());
        let line = Feature::new(3, Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), vec![]);
        let with_line = [chunks[0].clone(), chunks[1].clone(), vec![line]];
        let e = write_features("m", GeometryType::Point, &[], Crs::LonLat.into(), &mut Vec::new(), &mut |add| {
            with_line.iter().try_for_each(|c| add(c))
        });
        assert!(matches!(&e, Err(DataError::Format(m)) if m.contains("feature 3 of a point layer isn't a point")), "{e:?}");
    }
}
