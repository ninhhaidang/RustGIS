//! Dispatch for native vector file readers.

use std::borrow::Cow;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use super::{BYTES_FLOOR, CsvOptions, LayerRead, check_size, is_citygml, is_cityjson, max_bytes};
use crate::formats::{self, ReadBackend};
use crate::{DataError, Dataset, ReadReport, Result};

/// A path, borrowed bytes, or bytes whose allocation a reader can take over.
pub enum ReadSource<'a> {
    Path(&'a Path),
    Bytes { file_name: &'a str, bytes: Cow<'a, [u8]> },
}

/// The options a format can use. `csv.crs` is the source CRS override for readers that take one.
#[derive(Default)]
#[non_exhaustive]
pub struct ReadOptions<'a> {
    pub encoding: Option<&'a str>,
    pub layer: Option<&'a str>,
    pub csv: CsvOptions,
    pub(super) split_collections: bool,
}

/// Input to the native vector reader.
pub struct ReadInput<'a> {
    pub source: ReadSource<'a>,
    pub options: ReadOptions<'a>,
}

impl<'a> ReadInput<'a> {
    /// A file on disk. The format can read it in place or resolve its companion files.
    pub fn path(path: &'a Path) -> Self {
        Self { source: ReadSource::Path(path), options: ReadOptions::default() }
    }

    /// Borrowed file bytes.
    pub fn bytes(file_name: &'a str, bytes: &'a [u8]) -> Self {
        Self { source: ReadSource::Bytes { file_name, bytes: Cow::Borrowed(bytes) }, options: ReadOptions::default() }
    }

    /// File bytes that can be moved into the provider.
    pub fn owned(file_name: &'a str, bytes: Vec<u8>) -> Self {
        Self { source: ReadSource::Bytes { file_name, bytes: Cow::Owned(bytes) }, options: ReadOptions::default() }
    }

    pub(super) fn for_import(mut self) -> Self {
        self.options.split_collections = true;
        self
    }

    pub(super) fn with_encoding(mut self, encoding: Option<&'a str>) -> Self {
        self.options.encoding = encoding;
        self
    }
}

pub(crate) struct BytesInput<'a> {
    file_name: &'a str,
    extension: &'a str,
    bytes: Cow<'a, [u8]>,
    options: ReadOptions<'a>,
    gml_application_members: bool,
}

impl BytesInput<'_> {
    fn text(&self) -> Result<&str> {
        std::str::from_utf8(&self.bytes).map_err(|_| DataError::Format(format!("{} is not UTF-8 text", self.file_name)))
    }

    fn stem(&self) -> &str {
        stem(Path::new(self.file_name), "layer")
    }
}

fn stem<'a>(path: &'a Path, fallback: &'a str) -> &'a str {
    path.file_stem().and_then(|s| s.to_str()).unwrap_or(fallback)
}

/// Format coverage of the original entry points.
#[derive(Clone, Copy)]
pub(crate) enum FirstLayer {
    Bytes,
    /// Plain XML is accepted only for CityGML by the original first-layer entry points.
    CityGmlXml,
    LayersOnly,
    /// The application's workbook commands already choose a sheet separately.
    GeneralOnly,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    First,
    Layers,
    ArchiveMember,
    General,
}

type ByteAdapter = fn(BytesInput<'_>) -> Result<Vec<LayerRead>>;
type PathAdapter = fn(&Path, ReadOptions<'_>) -> Result<Vec<LayerRead>>;

#[derive(Clone, Copy)]
enum ByteRead {
    Decode(ByteAdapter),
    PathOnly(&'static str),
}

#[derive(Clone, Copy)]
pub(crate) struct Reader {
    bytes: ByteRead,
    path: Option<PathAdapter>,
    first: FirstLayer,
    added_on_frame: bool,
}

impl Reader {
    pub(crate) const fn new(read: ByteAdapter, first: FirstLayer) -> Self {
        Self { bytes: ByteRead::Decode(read), path: None, first, added_on_frame: false }
    }

    pub(crate) const fn path_only(path: PathAdapter, reason: &'static str) -> Self {
        Self { bytes: ByteRead::PathOnly(reason), path: Some(path), first: FirstLayer::Bytes, added_on_frame: false }
    }

    pub(crate) const fn with_path(self, path: PathAdapter) -> Self {
        Self { path: Some(path), ..self }
    }

    /// The desktop reads this format as it adds it, within the fixed byte allowance (#2408).
    pub(crate) const fn added_on_frame(self) -> Self {
        Self { added_on_frame: true, ..self }
    }

    fn accepts(self, mode: Mode) -> bool {
        match self.first {
            FirstLayer::GeneralOnly => mode == Mode::General,
            FirstLayer::LayersOnly => mode != Mode::First,
            FirstLayer::Bytes | FirstLayer::CityGmlXml => true,
        }
    }

    fn max_bytes(self, bytes: &[u8]) -> u64 {
        // Plain XML stays within the same fixed allowance, unless it contains a city model.
        if self.added_on_frame || matches!(self.first, FirstLayer::CityGmlXml) && !crate::citygml::looks_like_citygml(bytes) {
            BYTES_FLOOR
        } else {
            max_bytes()
        }
    }
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn reader(ext: &str) -> Option<Reader> {
    match formats::by_extension(ext)?.read? {
        ReadBackend::Native(reader) => Some(reader),
        ReadBackend::Gdal | ReadBackend::DuckDb => None,
    }
}

fn unsupported(ext: &str) -> DataError {
    match ext {
        "shx" | "prj" | "cpg" => DataError::NoReader(format!("{ext} on its own: it is part of a Shapefile; add it together with its .shp")),
        // A package is read by unpacking it, which its callers say with their own code.
        _ => formats::esri_package(ext)
            .map_or_else(|| DataError::NoReader(ext.to_string()), |what| DataError::Unsupported(formats::package_text(what))),
    }
}

/// Reads native vector data. A recognised extension takes precedence; an unrecognised name can
/// be identified by content. Disk-only formats such as loose Shapefiles need a path. Formats
/// delegated to an external program use that program's file or connection entry point.
pub fn read(input: ReadInput<'_>) -> Result<Vec<LayerRead>> {
    read_named(input, Mode::General)
}

pub(super) fn read_named(input: ReadInput<'_>, mode: Mode) -> Result<Vec<LayerRead>> {
    match input.source {
        ReadSource::Bytes { file_name, bytes } => read_memory(file_name, bytes, input.options, mode),
        ReadSource::Path(path) => read_disk(path, input.options, mode),
    }
}

fn may_sniff(ext: &str, mode: Mode) -> bool {
    // An Esri package is refused by name, not read whole to look for a format it isn't (#4159).
    mode == Mode::General && formats::by_extension(ext).is_none() && !formats::is_companion(ext) && formats::esri_package(ext).is_none()
}

fn read_memory(file_name: &str, bytes: Cow<'_, [u8]>, options: ReadOptions<'_>, mode: Mode) -> Result<Vec<LayerRead>> {
    let ext = extension(Path::new(file_name));
    let inferred = if may_sniff(&ext, mode) {
        check_bytes(file_name, &bytes, max_bytes())?;
        formats::sniff_native_vector(&bytes)
    } else {
        None
    };
    let read_ext = inferred.unwrap_or(&ext);
    let reader = reader(read_ext);
    // A first-layer upload had the general memory cap before it reached any layered reader.
    if mode == Mode::First || reader.is_none_or(|reader| !reader.accepts(mode) || matches!(reader.bytes, ByteRead::PathOnly(_))) {
        check_bytes(file_name, &bytes, max_bytes())?;
    }
    let reader = reader.ok_or_else(|| unsupported(&ext))?;
    let layers = decode_bytes(
        reader,
        BytesInput { file_name, extension: read_ext, bytes, options, gml_application_members: mode != Mode::ArchiveMember },
        mode,
    )?;
    finish(layers, file_name, false)
}

fn read_disk(path: &Path, options: ReadOptions<'_>, mode: Mode) -> Result<Vec<LayerRead>> {
    let shp = super::shapefile_for_dbf(path);
    let path = shp.as_deref().unwrap_or(path);
    let ext = extension(path);
    let file_name = path.to_string_lossy();
    let layers = if let Some(reader) = reader(&ext).filter(|reader| reader.accepts(mode)) {
        if let Some(read_path) = reader.path {
            read_path(path, options)?
        } else {
            check_size(path)?;
            let bytes = if reader.added_on_frame {
                read_bounded(path, &file_name, BYTES_FLOOR.min(max_bytes()))?
            } else {
                crate::provenance::read(path)?
            };
            if mode == Mode::First && matches!(reader.first, FirstLayer::CityGmlXml) && !is_citygml(&file_name, &bytes) {
                return Err(unsupported(&ext));
            }
            if mode == Mode::First {
                check_bytes(&file_name, &bytes, max_bytes())?;
            }
            decode_bytes(
                reader,
                BytesInput { file_name: &file_name, extension: &ext, bytes: Cow::Owned(bytes), options, gml_application_members: true },
                mode,
            )?
        }
    } else if may_sniff(&ext, mode) {
        let bytes = read_bounded(path, &file_name, max_bytes())?;
        read_memory(&file_name, Cow::Owned(bytes), options, mode)?
    } else {
        return Err(unsupported(&ext));
    };
    finish(layers, &file_name, mode == Mode::First)
}

/// Rejects oversized files before allocating a buffer and also bounds the read if a file grows.
fn read_bounded(path: &Path, file_name: &str, limit: u64) -> Result<Vec<u8>> {
    crate::open_guard::check(path)?;
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    let size = metadata.len();
    if size > limit {
        return Err(DataError::Format(super::file_too_large(file_name, size, limit)));
    }
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size as usize).map_err(std::io::Error::other)?;
    (&file).take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    check_bytes(file_name, &bytes, limit)?;
    crate::provenance::bytes(path, Some(&metadata), &bytes);
    Ok(bytes)
}

fn decode_bytes(reader: Reader, input: BytesInput<'_>, mode: Mode) -> Result<Vec<LayerRead>> {
    if !reader.accepts(mode)
        || mode == Mode::First && matches!(reader.first, FirstLayer::CityGmlXml) && !is_citygml(input.file_name, &input.bytes)
    {
        return Err(unsupported(input.extension));
    }
    let adapt = match reader.bytes {
        ByteRead::Decode(adapt) => adapt,
        ByteRead::PathOnly(reason) => return Err(DataError::Unsupported(reason.into())),
    };
    check_bytes(input.file_name, &input.bytes, reader.max_bytes(&input.bytes))?;
    adapt(input)
}

fn check_bytes(file_name: &str, bytes: &[u8], max: u64) -> Result<()> {
    if bytes.len() as u64 > max { Err(DataError::Format(super::file_too_large(file_name, bytes.len() as u64, max))) } else { Ok(()) }
}

fn require_layers(layers: &[LayerRead], file_name: &str) -> Result<()> {
    if layers.is_empty() { Err(DataError::Format(format!("{file_name}: nothing to draw"))) } else { Ok(()) }
}

fn finish(mut layers: Vec<LayerRead>, file_name: &str, replace_source: bool) -> Result<Vec<LayerRead>> {
    require_layers(&layers, file_name)?;
    for layer in &mut layers {
        for ds in std::iter::once(&mut layer.dataset).chain(&mut layer.report.split) {
            if replace_source {
                ds.source = Some(file_name.to_string());
            } else {
                ds.source.get_or_insert_with(|| file_name.to_string());
            }
        }
    }
    Ok(layers)
}

pub(super) fn first(input: ReadInput<'_>) -> Result<(Dataset, ReadReport)> {
    let file_name = match &input.source {
        ReadSource::Path(path) => {
            let path = *path;
            // The JSON text reader uses this fallback when its leaf isn't UTF-8.
            if path.file_name().and_then(|leaf| leaf.to_str()).is_none() && extension(path) == "json" {
                Cow::Borrowed("layer.json")
            } else {
                path.to_string_lossy()
            }
        }
        ReadSource::Bytes { file_name, .. } => Cow::Borrowed(*file_name),
    };
    let layers = read_named(input, Mode::First)?;
    let mut layers = layers.into_iter();
    let mut first = layers.next().ok_or_else(|| DataError::Format(format!("{file_name}: empty")))?;
    let rest: Vec<_> = layers.map(|layer| layer.dataset.name).collect();
    if !rest.is_empty() {
        let leaf = Path::new(file_name.as_ref()).file_name().and_then(|n| n.to_str()).unwrap_or(&file_name);
        first.report.messages.push(format!("{leaf}: read its first layer; it also holds {}", rest.join(", ")));
    }
    Ok((first.dataset, first.report))
}

/// A city model's layers, each carrying the model's path for Add Data's group (#4135).
fn city_layers(file_name: &str, data: Vec<(Dataset, ReadReport)>) -> Vec<LayerRead> {
    plain(data).into_iter().map(|r| LayerRead { group: Some(file_name.to_string()), ..r }).collect()
}

fn plain(data: impl IntoIterator<Item = (Dataset, ReadReport)>) -> Vec<LayerRead> {
    data.into_iter().map(|(dataset, report)| LayerRead { dataset, report, styles: Vec::new(), group: None }).collect()
}

fn read_geojson(text: &str, name: &str, options: &ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    let read = if options.split_collections { super::read_geojson_for_import } else { super::read_geojson };
    Ok(plain([read(text, name)?]))
}

pub(crate) fn geojson(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    read_geojson(input.text()?, input.stem(), &input.options)
}

pub(crate) fn geojson_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    if let Some(read) = past_text_limit(path, &options)? {
        return Ok(read);
    }
    check_size(path)?;
    read_geojson(&crate::provenance::read_to_string(path)?, stem(path, "layer"), &options)
}

/// A GeoJSON file past what is read into memory as text ([`max_bytes`]) read from the file a
/// feature at a time instead, within the whole-read budget (`None` for a smaller one, read as
/// text). A TopoJSON or CityJSON file, which is read whole, keeps the limit: it is refused.
fn past_text_limit(path: &Path, options: &ReadOptions<'_>) -> Result<Option<Vec<LayerRead>>> {
    crate::open_guard::check(path)?;
    let len = std::fs::metadata(path)?.len();
    let max = max_bytes();
    if len <= max {
        return Ok(None);
    }
    let file_name = path.to_string_lossy();
    // The document's head, past any white space before it (read a piece at a time, Cancel looked
    // at between pieces).
    let mut file = std::io::BufReader::new(File::open(path)?);
    loop {
        crate::progress::check()?;
        let piece = std::io::BufRead::fill_buf(&mut file)?;
        if piece.is_empty() {
            break;
        }
        let blank = piece.iter().take_while(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')).count();
        let done = blank < piece.len();
        std::io::BufRead::consume(&mut file, blank);
        if done {
            break;
        }
    }
    let mut head = Vec::new();
    file.take(512).read_to_end(&mut head)?;
    let head = String::from_utf8_lossy(&head);
    // Only an object can be a FeatureCollection: another JSON value is read whole, so refused by size.
    let object = head.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']).starts_with('{');
    if !object || crate::cityjson::is_cityjson_name(&file_name) || crate::topojson::looks_like_topojson(&head) {
        return Err(DataError::Format(super::file_too_large(&file_name, len, max)));
    }
    Ok(Some(plain([super::geojson_file::read(path, stem(path, "layer"), options.split_collections)?])))
}

pub(crate) fn json_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    if let Some(read) = past_text_limit(path, &options)? {
        return Ok(read);
    }
    check_size(path)?;
    let text = crate::provenance::read_to_string(path)?;
    let leaf = path.file_name().and_then(|n| n.to_str()).unwrap_or("layer.json");
    if is_cityjson(leaf, text.as_bytes()) || crate::topojson::looks_like_topojson(&text) {
        check_bytes(leaf, text.as_bytes(), max_bytes())?;
        let layers = json(BytesInput {
            file_name: leaf,
            extension: "json",
            bytes: Cow::Borrowed(text.as_bytes()),
            options,
            gml_application_members: true,
        })?;
        require_layers(&layers, leaf)?;
        Ok(layers)
    } else {
        read_geojson(&text, stem(path, "layer"), &options)
    }
}

pub(crate) fn delimited(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain([super::read_delimited_bytes(input.file_name, &input.bytes, &input.options.csv)?]))
}

pub(crate) fn delimited_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    check_size(path)?;
    let leaf = path.file_name().and_then(|n| n.to_str()).unwrap_or("layer.csv");
    let (mut dataset, report) = super::read_delimited_bytes(leaf, &crate::provenance::read(path)?, &options.csv)?;
    dataset.source = Some(path.to_string_lossy().into_owned());
    Ok(plain([(dataset, report)]))
}

pub(crate) fn gzip(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain([super::read_gzip_text(input.bytes.as_ref(), input.file_name, &input.options.csv)?]))
}

pub(crate) fn gzip_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    check_size(path)?;
    Ok(plain([super::read_gzip_text(BufReader::new(crate::provenance::open(path)?), &path.to_string_lossy(), &options.csv)?]))
}

/// A Shapefile whose `.shp` or `.dbf` is past what the whole-file reader takes
/// ([`super::max_bytes`]) is read through its in-place reader, within the whole-read budget, as
/// Add Data copies it (#4678 B7): refused by what its rows hold, not by the size of its files.
pub(crate) fn shp_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    let name = stem(path, "layer");
    #[cfg(not(target_arch = "wasm32"))]
    {
        let past = |f: &Path| std::fs::metadata(f).is_ok_and(|m| m.len() > super::max_bytes());
        if past(path) || past(&super::dbf_sidecar(path)) {
            // Refused for its rows before its index is built, where its `.shx` counts them.
            crate::source::shp::refuse_whole_read_before_open(path, name)?;
            let src = crate::source::shp::ShpSource::open_path_with_encoding(path, name, options.csv.crs, options.encoding)?;
            // A tool reads only the messages: the records skipped are said there.
            let (ds, mut report) = crate::source::materialize(&src)?;
            // Its rows are read with the layout read at open: files replaced since are refused, as
            // the read itself refuses those replaced while it reads.
            if !crate::source::FeatureSource::same_as_opened(&src)? {
                return Err(crate::source::shp::changed_while_read(path));
            }
            crate::source::say_skipped(&src, &mut report);
            return Ok(plain([(ds, report)]));
        }
    }
    Ok(plain([super::read_shapefile_with_encoding(path, name, options.csv.crs, options.encoding)?]))
}

pub(crate) fn dbf(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain([super::read_dbf(
        input.bytes.into_owned(),
        None,
        stem(Path::new(input.file_name), "layer"),
        &mut super::csv_memory_budget(),
        input.options.encoding,
    )?]))
}

pub(crate) fn dbf_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    check_size(path)?;
    let name = stem(path, "layer");
    let mut notes = crate::loss::Notes::new();
    let bytes = std::fs::read(path)?;
    let ldid = bytes.get(29).copied().unwrap_or(0);
    let cpg = crate::dbf::cpg_for_read(path, ldid, options.encoding, &mut notes)?;
    let (ds, mut report) = super::read_dbf(bytes, cpg.as_deref(), name, &mut super::csv_memory_budget(), options.encoding)?;
    report.messages.extend(notes.prefixed(name));
    Ok(plain([(ds, report)]))
}

pub(crate) fn mif(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain([crate::mapinfo::read_bytes(&input.bytes, None, input.stem())?]))
}

pub(crate) fn mif_path(path: &Path, _: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    check_size(path)?;
    let mid = ["mid", "MID", "Mid"].iter().map(|e| path.with_extension(e)).find(|p| p.is_file());
    let mid = match mid {
        Some(m) => {
            check_size(&m)?;
            Some(crate::provenance::read(m)?)
        }
        None => None,
    };
    Ok(plain([crate::mapinfo::read_bytes(&crate::provenance::read(path)?, mid.as_deref(), stem(path, "layer"))?]))
}

pub(crate) fn lidar(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain([crate::lidar::read_bytes(&input.bytes, input.stem(), input.options.csv.crs)?]))
}

pub(crate) fn lidar_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain([crate::lidar::read(BufReader::new(crate::provenance::open(path)?), stem(path, "layer"), options.csv.crs)?]))
}

pub(crate) fn vpc_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    let source = crate::source::lidar::LidarSource::open_vpc(path, stem(path, "layer"), options.csv.crs, false)?;
    Ok(plain([crate::source::materialize(&source)?]))
}

pub(crate) fn provider(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    // The provider uses the suffix to select its decoder and the stem for the layer's name.
    let name = if Path::new(input.file_name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case(input.extension)) {
        Cow::Borrowed(input.file_name)
    } else {
        Cow::Owned(format!("{}.{}", input.stem(), input.extension))
    };
    let source = crate::source::open_bytes(&name, input.bytes.into_owned(), input.options.layer)?;
    Ok(plain([crate::source::materialize(source.as_ref())?]))
}

pub(crate) fn provider_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    let source = crate::source::open_path(path, options.layer)?;
    Ok(plain([crate::source::materialize(source.as_ref())?]))
}

pub(crate) fn workbook(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    let name = stem(Path::new(input.file_name), "sheet");
    Ok(plain([crate::sheets::read(&input.bytes, name, input.options.layer, &input.options.csv)?]))
}

pub(crate) fn zip(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    super::read_zip_layers_with_encoding(input.file_name, &input.bytes, &input.options.csv, input.options.encoding)
}

/// A KML or KMZ file: past the size every computer reads whole, read from the file a placemark at
/// a time ([`crate::kml::read_layers`]; its ground overlays aren't layers, so a KMZ's pictures
/// aren't copied), else read whole within it.
pub(crate) fn kml_path(path: &Path, options: ReadOptions<'_>) -> Result<Vec<LayerRead>> {
    crate::open_guard::check(path)?;
    if crate::kml::reads_from_file(path) {
        return Ok(crate::kml::read_layers(path)?
            .into_iter()
            .map(|l| LayerRead { dataset: l.dataset, report: l.report, styles: l.styles, group: None })
            .collect());
    }
    let file_name = path.to_string_lossy();
    let bytes = read_bounded(path, &file_name, BYTES_FLOOR.min(max_bytes()))?;
    let ext = extension(path);
    kml(BytesInput { file_name: &file_name, extension: &ext, bytes: Cow::Owned(bytes), options, gml_application_members: true })
}

pub(crate) fn kml(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(crate::kml::read(input.file_name, &input.bytes)?
        .into_iter()
        .map(|l| LayerRead { dataset: l.dataset, report: l.report, styles: l.styles, group: None })
        .collect())
}

pub(crate) fn gpx(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::gpx::read(input.file_name, &input.bytes)?))
}

pub(crate) fn georss(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::georss::read(input.file_name, &input.bytes)?))
}

pub(crate) fn landxml(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::landxml::read(input.file_name, &input.bytes, input.options.csv.crs)?))
}

fn citygml(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(city_layers(input.file_name, crate::citygml::read(input.file_name, &input.bytes, input.options.csv.crs)?))
}

pub(crate) fn xml(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    let adapt: ByteAdapter = {
        let text = String::from_utf8_lossy(input.bytes.get(..input.bytes.len().min(8192)).unwrap_or(&input.bytes));
        if crate::citygml::looks_like_citygml(&input.bytes) {
            citygml
        } else if crate::landxml::looks_like_landxml(&text) {
            landxml
        } else if crate::georss::looks_like_georss(&text) {
            georss
        } else if text.contains("<gpx") {
            gpx
        } else if text.contains("<kml") {
            kml
        } else {
            return Err(DataError::Format(format!(
                "{}: an XML file RustGIS doesn't read (it reads GeoRSS, LandXML, CityGML, KML and GPX)",
                input.file_name
            )));
        }
    };
    adapt(input)
}

pub(crate) fn gml(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    if crate::citygml::looks_like_citygml(&input.bytes) {
        citygml(input)
    } else {
        Ok(plain(crate::gml::read_with_members(input.file_name, &input.bytes, input.gml_application_members)?))
    }
}

pub(crate) fn dxf(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    let options = crate::dxf::Options { crs: input.options.csv.crs, layer: input.options.layer, ..Default::default() };
    Ok(plain(crate::dxf::read(input.file_name, &input.bytes, &options)?))
}

pub(crate) fn pbf(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    if crate::osm::looks_like_osm_pbf(&input.bytes) {
        Ok(plain(crate::osm::read(input.file_name, &input.bytes)?))
    } else if crate::esripbf::is_esripbf(&input.bytes) {
        let name = Path::new(input.file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
        Ok(plain([crate::esripbf::read(&input.bytes, name)?]))
    } else {
        Err(DataError::Unsupported(format!(
            "{}: a .pbf that isn't OpenStreetMap data or an ArcGIS feature service's answer (vector tiles are added with Add Tile Layer)",
            input.file_name
        )))
    }
}

pub(crate) fn json(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    if crate::cityjson::is_cityjson_name(input.file_name)
        || std::str::from_utf8(&input.bytes).is_ok_and(crate::cityjson::looks_like_cityjson)
    {
        return Ok(city_layers(input.file_name, crate::cityjson::read(input.file_name, &input.bytes, input.options.csv.crs)?));
    }
    let text = input.text()?;
    if crate::topojson::looks_like_topojson(text) {
        return topojson(input);
    }
    read_geojson(text, input.stem(), &input.options)
}

pub(crate) fn topojson(input: BytesInput<'_>) -> Result<Vec<LayerRead>> {
    let read = if input.options.split_collections { crate::topojson::read_for_import } else { crate::topojson::read };
    Ok(plain(read(input.file_name, input.text()?)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::FORMATS;

    const KML: &[u8] = br##"<kml><Document><Style id="red"><IconStyle><color>ff0000ff</color></IconStyle></Style>
<Placemark><styleUrl>#red</styleUrl><Point><coordinates>1,2,3</coordinates></Point></Placemark>
<Placemark><LineString><coordinates>1,2 3,4</coordinates></LineString></Placemark></Document></kml>"##;
    const GPX: &[u8] = br#"<gpx><wpt lat="1" lon="2"><name>Site</name></wpt></gpx>"#;
    const RSS: &[u8] = br#"<rss xmlns:georss="http://www.georss.org/georss"><channel>
<item><title>Site</title><georss:point>1 2</georss:point></item></channel></rss>"#;
    const ATOM: &[u8] = br#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:georss="http://www.georss.org/georss">
<entry><title>Site</title><georss:point>1 2</georss:point></entry></feed>"#;
    const LANDXML: &[u8] =
        br#"<LandXML><CoordinateSystem epsgCode="4326"/><CgPoints><CgPoint name="site">1 2</CgPoint></CgPoints></LandXML>"#;
    const GML: &[u8] = br#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="urn:example">
<wfs:member><app:sites gml:id="1"><app:geometry><gml:Point srsName="EPSG:4326"><gml:pos>1 2</gml:pos></gml:Point></app:geometry></app:sites></wfs:member></wfs:FeatureCollection>"#;
    const TOPO: &[u8] = br#"{"type":"Topology","arcs":[],"objects":{"site":{"type":"Point","coordinates":[1,2]}}}"#;
    const DXF: &[u8] = b"0\nSECTION\n2\nENTITIES\n0\nPOINT\n8\n0\n10\n1\n20\n2\n0\nENDSEC\n0\nEOF\n";

    fn samples() -> [(&'static str, Vec<u8>); 14] {
        let kmz = crate::zip::write(&[("doc.kml".into(), KML.to_vec())]).unwrap();
        let zip = crate::zip::write(&[("sites.gpx".into(), GPX.to_vec())]).unwrap();
        [
            ("json", TOPO.to_vec()),
            ("zip", zip),
            ("kml", KML.to_vec()),
            ("kmz", kmz),
            ("gpx", GPX.to_vec()),
            ("rss", RSS.to_vec()),
            ("atom", ATOM.to_vec()),
            ("georss", RSS.to_vec()),
            ("landxml", LANDXML.to_vec()),
            ("xml", LANDXML.to_vec()),
            ("gml", GML.to_vec()),
            ("dxf", DXF.to_vec()),
            ("pbf", crate::esripbf::tests::page(&[1], false, "OBJECTID")),
            ("topojson", TOPO.to_vec()),
        ]
    }

    fn native_samples() -> Vec<(&'static str, Vec<u8>)> {
        use std::io::Write as _;

        let mut samples = samples().to_vec();
        let las = crate::lidar::tests::las(2, 0, &[(1.0, 2.0, 3.0, 2)], None);
        let csv = b"x,y\n1,2\n";
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gzip.write_all(csv).unwrap();
        let xlsx: &[u8] = include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsx");
        samples.extend([
            ("geojson", br#"{"type":"Point","coordinates":[1,2]}"#.to_vec()),
            ("csv", csv.to_vec()),
            ("tsv", b"x\ty\n1\t2\n".to_vec()),
            ("txt", csv.to_vec()),
            ("dat", csv.to_vec()),
            ("gz", gzip.finish().unwrap()),
            ("parquet", include_bytes!("../../../engine/testdata/reading-losses/xy.parquet").to_vec()),
            ("geoparquet", include_bytes!("../../../engine/testdata/reading-losses/xy.parquet").to_vec()),
            ("fgb", include_bytes!("../../../engine/testdata/reading-losses/xy.fgb").to_vec()),
            ("xlsx", xlsx.to_vec()),
            ("xlsm", xlsx.to_vec()),
            ("xlsb", include_bytes!("../../../engine/testdata/reading-losses/book-clean.xlsb").to_vec()),
            ("xls", include_bytes!("../../../engine/testdata/reading-losses/book-clean.xls").to_vec()),
            ("ods", include_bytes!("../../../engine/testdata/reading-losses/book-clean.ods").to_vec()),
            ("mif", b"Version 300\nCoordSys Earth Projection 1, 104\nColumns 1\n  id Integer\nData\nPoint 1 2\n".to_vec()),
            ("las", las.clone()),
            ("laz", las),
        ]);
        samples
    }

    /// The files made by a coverage test, including sidecars.
    struct SampleDirectory(std::path::PathBuf);

    impl SampleDirectory {
        fn new() -> Self {
            let path = super::super::temp_beside(&std::env::temp_dir().join("rustgis-vector-readers")).unwrap();
            std::fs::create_dir(path.as_path()).unwrap();
            Self(path)
        }
    }

    impl Drop for SampleDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sample_name(stem: &str, ext: &str) -> String {
        let suffix = if ext == "gz" { "csv.gz" } else { ext };
        format!("{stem}.{suffix}")
    }

    fn has_data(file: &str, layers: Result<Vec<LayerRead>>) {
        let layers = layers.unwrap_or_else(|err| panic!("{file}: {err}"));
        assert!(layers.iter().any(|layer| !layer.dataset.features.is_empty()), "{file}");
    }

    #[test]
    fn declared_native_readers_accept_their_extensions() {
        let samples = native_samples();
        let dir = SampleDirectory::new();
        let mut point = Dataset::new("sites", crate::GeometryType::Point, vec![]);
        point.push(Some(crate::Geometry::Point(crate::Coord::new(1.0, 2.0))), vec![]);
        crate::io::write_path(&point, &dir.0.join("sites.shp")).unwrap();
        crate::io::write_path(&point, &dir.0.join("sites.gpkg")).unwrap();
        // A list names its tiles by path, so it and one of them are files.
        std::fs::write(dir.0.join("tile.las"), crate::lidar::tests::las(2, 0, &[(1.0, 2.0, 3.0, 2)], None)).unwrap();
        let list = r#"{"type":"FeatureCollection","features":[{"assets":{"data":{"href":"tile.las"}}}]}"#;
        std::fs::write(dir.0.join("sites.vpc"), list).unwrap();

        let declared = FORMATS.iter().filter(|format| format.reads_natively()).flat_map(|format| format.extensions);
        for &ext in declared {
            let file_name = sample_name("sites", ext);
            let layers = match ext {
                "shp" | "gpkg" | "vpc" => read(ReadInput::path(&dir.0.join(&file_name))),
                "dbf" => read(ReadInput::owned(&file_name, std::fs::read(dir.0.join(&file_name)).unwrap())),
                _ => {
                    let (_, bytes) = samples.iter().find(|(sample, _)| *sample == ext).expect(ext);
                    read(ReadInput::bytes(&file_name, bytes))
                }
            };
            has_data(&file_name, layers);
        }
    }

    #[test]
    fn read_dxf_uses_source_crs_and_layer() {
        let drawing = b"0\nSECTION\n2\nENTITIES\n0\nPOINT\n8\nSites\n10\n500000\n20\n4500000\n\
                        0\nPOINT\n8\nOther\n10\n500001\n20\n4500001\n0\nENDSEC\n0\nEOF\n";
        let crs = crate::raster::Crs::from_epsg(32618).unwrap();
        let mut input = ReadInput::bytes("sites.dxf", drawing);
        input.options.csv.crs = Some(crs);
        input.options.layer = Some("Sites");

        let layers = read(input).unwrap();
        let layer = &layers[0];
        assert_eq!(layer.dataset.coord_crs(), crs);
        assert_eq!(layer.dataset.features.len(), 1);
        let point = crate::Geometry::Point(crate::Coord::new(500_000.0, 4_500_000.0));
        assert_eq!(layer.dataset.features.row(0).unwrap().geometry().as_deref(), Some(&point));
        assert!(!layer.report.messages.iter().any(|note| note.loss == Some(crate::loss::LossCode::AssumedCrs)));

        let (_, report) = crate::io::read_bytes("sites.dxf", drawing).unwrap();
        assert!(report.messages.iter().any(|note| note.loss == Some(crate::loss::LossCode::AssumedCrs)));
    }

    #[test]
    fn frame_added_format_is_rejected_before_buffering() {
        let dir = SampleDirectory::new();
        // (A KML past the floor is read from its file instead, a placemark at a time.)
        let path = dir.0.join("sites.rss");
        std::fs::File::create(&path).unwrap().set_len(BYTES_FLOOR + 1).unwrap();
        let capture = crate::provenance::Capture::start();
        let err = super::super::with_max_bytes(2 * BYTES_FLOOR, || read(ReadInput::path(&path))).err().unwrap();
        assert_eq!(err.to_string(), super::super::file_too_large(path.to_str().unwrap(), BYTES_FLOOR + 1, BYTES_FLOOR));
        assert!(capture.inputs().is_empty());
    }

    #[test]
    fn read_sniffs_unknown_names_and_prefers_known_extensions() {
        let layers = read(ReadInput::bytes("download.bin", TOPO)).unwrap();
        assert_eq!(layers[0].dataset.features.len(), 1);
        assert_eq!(layers[0].dataset.source.as_deref(), Some("download.bin"));

        let table = b"x,y\n1,2\n";
        let layers = read(ReadInput::bytes("download.bin", table)).unwrap();
        assert_eq!(layers[0].dataset.source.as_deref(), Some("download.bin"));
        let dir = SampleDirectory::new();
        let path = dir.0.join("sites.csv");
        std::fs::write(&path, table).unwrap();
        let layers = read(ReadInput::path(&path)).unwrap();
        assert_eq!(layers[0].dataset.source.as_deref(), path.to_str());

        let path = dir.0.join("download.bin");
        std::fs::write(&path, table).unwrap();
        let capture = crate::provenance::Capture::start();
        let layers = read(ReadInput::path(&path)).unwrap();
        assert_eq!(layers[0].dataset.features.len(), 1);
        assert_eq!(capture.inputs()[0].size, Some(table.len() as u64));

        let companion = read(ReadInput::bytes("parcels.mid", table));
        assert!(matches!(companion, Err(DataError::NoReader(ext)) if ext == "mid"));

        // An Esri package says what it is and how to get at its data, by path or by bytes, and
        // isn't read to look for another format (#4159); in any letter case.
        let package = dir.0.join("Chile.PPKX");
        std::fs::write(&package, b"7z\xBC\xAF\x27\x1C\x00\x04").unwrap();
        for refused in [read(ReadInput::path(&package)), read(ReadInput::bytes("Chile.mpk", b"7z\xBC\xAF\x27\x1C"))] {
            let Err(DataError::Unsupported(why)) = refused else { panic!("not refused as unsupported") };
            assert!(why.contains("): unpack it, with 7-Zip") && why.contains(".gdb folder"), "{why}");
        }
        let Err(why) = read(ReadInput::path(&package)) else { panic!("read") };
        assert!(why.to_string().starts_with("unsupported file type: an ArcGIS Pro project package (a 7z archive)"), "{why}");

        let known = read(ReadInput::bytes("download.gpx", TOPO));
        assert!(matches!(known, Err(DataError::Format(_))));
        let unknown = super::super::read_layers("download.bin", TOPO);
        assert!(matches!(&unknown, Err(DataError::NoReader(_))));
        assert_eq!(unknown.err().and_then(|e| e.code()), Some(crate::error::ErrorCode::UnsupportedFormat));
    }
}
