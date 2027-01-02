//! Vector format capabilities shared by the readers, exporters and file pickers.
//! Read and write adapters are selected by extension.

use crate::io::vector_read::{self, FirstLayer, Reader};
use crate::io::vector_write::{self, ByteWriter, Losses, PathWriter, TextWriter};

/// How a writer records an output coordinate system.
#[derive(Clone, Copy)]
pub enum CrsSupport {
    /// Writes WGS 84 longitude and latitude.
    Wgs84,
    /// Writes the requested coordinates without naming their system.
    Coordinates,
    /// Records the system in the file, including supported custom definitions.
    Definition,
    /// Records the system in the file when it has a writable EPSG definition.
    Epsg,
}

impl CrsSupport {
    pub(crate) const fn records_system(self) -> bool {
        matches!(self, Self::Definition | Self::Epsg)
    }
}

/// Files a whole read of an existing linked source can name in advance.
#[derive(Clone, Copy)]
pub enum LinkedFiles {
    /// A whole read has no fixed set of paths to declare.
    Unbound,
    /// The data file alone.
    Single,
    /// The database file and its SQLite sidecars.
    GeoPackage,
    /// A Shapefile's parts beside it ([`shapefile_files`]).
    Shapefile,
}

/// The files a read of the Shapefile at `path` opens: the `.shp` as given and as its folder
/// spells it, and every entry its folder has for its `.shx`, `.dbf`, `.prj` and `.cpg`, in any
/// case, found as its readers find them. Its spatial indexes and `.cst` aren't listed: they
/// aren't read. Every one is named the `.shp`'s base name and a dot, beside it, so a run's open
/// guard checks each again as it is opened ([`crate::open_guard`]), one made after this listing
/// too. `None` when its folder holds more than `max` entries: it reads at most that many names.
pub fn shapefile_files(path: &std::path::Path, max: usize) -> Option<Vec<std::path::PathBuf>> {
    let (parts, past) = crate::sidecar::Sidecars::shapefile_within(path, max);
    if past {
        return None;
    }
    let mut files = vec![path.to_path_buf()];
    let found = std::iter::once(parts.file()).chain(crate::sidecar::SHAPEFILE_COMPANIONS.iter().flat_map(|ext| parts.spellings(ext)));
    for file in found {
        if !files.iter().any(|listed| listed == file) {
            files.push(file.to_path_buf());
        }
    }
    Some(files)
}

/// Where RustGIS offers a vector writer.
#[derive(Clone, Copy)]
pub struct Write {
    /// Position in the Export Features menu, under the first extension.
    pub dialog_order: Option<u8>,
    /// The format can be downloaded in the web app (Shapefile is zipped).
    pub web: bool,
    /// A linked source can be exported in chunks on the desktop.
    pub streamed: bool,
    pub crs: CrsSupport,
    pub(crate) bytes: ByteWriter,
    pub(crate) path: PathWriter,
    pub(crate) losses: Losses,
    /// For `Definition` writers, refuses a custom system when its WKT cannot be written.
    pub(crate) requires_wkt: bool,
}

impl Write {
    const fn binary(bytes: ByteWriter) -> Self {
        Self {
            dialog_order: None,
            web: true,
            streamed: true,
            crs: CrsSupport::Definition,
            bytes,
            path: PathWriter::Atomic,
            losses: Losses::None,
            requires_wkt: true,
        }
    }

    const fn text(writer: TextWriter) -> Self {
        Self { crs: CrsSupport::Wgs84, requires_wkt: false, ..Self::binary(ByteWriter::Text(writer)) }
    }
}

const ZIPPED_SHAPEFILE: Write =
    Write { losses: Losses::Dbf, requires_wkt: false, ..Write::binary(ByteWriter::Binary(vector_write::zipped_shapefile)) };

#[derive(Clone, Copy)]
pub(crate) enum ReadBackend {
    Native(Reader),
    Gdal,
    DuckDb,
}

/// A vector format RustGIS reads.
pub struct Format {
    pub name: &'static str,
    pub extensions: &'static [&'static str],
    /// Same-stem parts recognized when picked with this file.
    pub companions: &'static [&'static str],
    /// A name alone selects the multi-layer reader (some others need a content check).
    pub multi_layer_name: bool,
    pub(crate) read: Option<ReadBackend>,
    pub write: Option<Write>,
    /// The extension normally opens through a windowed provider.
    pub source: bool,
    /// Add Data offers to link the file or copy it into the project.
    pub ask_link: bool,
    pub linked_files: LinkedFiles,
    /// The format participates in folder batch runs.
    pub batch: bool,
}

impl Format {
    /// Whether RustGIS reads the format without an external program.
    pub const fn reads_natively(&self) -> bool {
        matches!(self.read, Some(ReadBackend::Native(_)))
    }
}

const READ: Format = Format {
    name: "",
    extensions: &[],
    companions: &[],
    multi_layer_name: false,
    read: None,
    write: None,
    source: false,
    ask_link: false,
    linked_files: LinkedFiles::Unbound,
    batch: false,
};

const LAYERS: Format = Format { multi_layer_name: true, ..READ };

/// Formats in reader extension order. The `read_layers` fuzzer uses this order to route its inputs.
pub const FORMATS: &[Format] = &[
    Format {
        name: "GeoJSON",
        extensions: &["geojson"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::geojson, FirstLayer::Bytes).with_path(vector_read::geojson_path))),
        write: Some(Write { dialog_order: Some(0), losses: Losses::GeoJson, ..Write::text(TextWriter::GEOJSON) }),
        ask_link: true,
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "JSON",
        extensions: &["json"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::json, FirstLayer::Bytes).with_path(vector_read::json_path))),
        write: Some(Write { losses: Losses::GeoJson, ..Write::text(TextWriter::GEOJSON) }),
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "CSV",
        extensions: &["csv"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::delimited, FirstLayer::Bytes).with_path(vector_read::delimited_path))),
        write: Some(Write { dialog_order: Some(5), crs: CrsSupport::Coordinates, losses: Losses::Csv, ..Write::text(TextWriter::CSV) }),
        batch: true,
        ..READ
    },
    Format {
        name: "Delimited text",
        extensions: &["tsv", "txt", "dat"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::delimited, FirstLayer::Bytes).with_path(vector_read::delimited_path))),
        ..READ
    },
    Format {
        name: "Gzip",
        extensions: &["gz"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::gzip, FirstLayer::Bytes).with_path(vector_read::gzip_path))),
        ..READ
    },
    Format {
        name: "Shapefile",
        extensions: &["shp"],
        read: Some(ReadBackend::Native(Reader::path_only(
            vector_read::shp_path,
            "shp on its own: add it together with its .dbf, which it needs, and its .shx and .prj if it has them (pick or drop them at once), or add them zipped",
        ))),
        companions: &["dbf", "shx", "prj", "cpg", "cst"],
        write: Some(Write { dialog_order: Some(3), path: PathWriter::Shapefile, ..ZIPPED_SHAPEFILE }),
        ask_link: true,
        linked_files: LinkedFiles::Shapefile,
        batch: true,
        ..READ
    },
    Format {
        name: "dBASE",
        extensions: &["dbf"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::dbf, FirstLayer::Bytes).with_path(vector_read::dbf_path))),
        companions: &["cst"],
        ..READ
    },
    Format {
        name: "ZIP",
        extensions: &["zip"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::zip, FirstLayer::Bytes))),
        write: Some(Write { streamed: false, path: PathWriter::Archive, ..ZIPPED_SHAPEFILE }),
        ..LAYERS
    },
    Format {
        name: "KML",
        extensions: &["kml"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::kml, FirstLayer::Bytes).added_on_frame().with_path(vector_read::kml_path))),
        write: Some(Write { dialog_order: Some(6), losses: Losses::Kml, ..Write::text(TextWriter::KML) }),
        batch: true,
        ..LAYERS
    },
    Format {
        name: "KMZ",
        extensions: &["kmz"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::kml, FirstLayer::Bytes).added_on_frame().with_path(vector_read::kml_path))),
        write: Some(Write { dialog_order: Some(7), losses: Losses::Kml, ..Write::text(TextWriter::KMZ) }),
        batch: true,
        ..LAYERS
    },
    Format {
        name: "GPX",
        extensions: &["gpx"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::gpx, FirstLayer::Bytes))),
        write: Some(Write { dialog_order: Some(8), losses: Losses::Gpx, ..Write::text(TextWriter::GPX) }),
        batch: true,
        ..LAYERS
    },
    Format {
        name: "GeoPackage",
        extensions: &["gpkg"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::provider, FirstLayer::Bytes).with_path(vector_read::provider_path))),
        write: Some(Write {
            dialog_order: Some(1),
            web: false,
            path: PathWriter::Special(vector_write::geopackage),
            ..Write::binary(ByteWriter::PathOnly)
        }),
        linked_files: LinkedFiles::GeoPackage,
        source: true,
        ask_link: true,
        batch: true,
        ..READ
    },
    Format {
        name: "GeoParquet",
        extensions: &["parquet", "geoparquet"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::provider, FirstLayer::Bytes).with_path(vector_read::provider_path))),
        write: Some(Write { dialog_order: Some(2), crs: CrsSupport::Epsg, ..Write::binary(ByteWriter::Fed(vector_write::parquet)) }),
        source: true,
        ask_link: true,
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "FlatGeobuf",
        extensions: &["fgb"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::provider, FirstLayer::Bytes).with_path(vector_read::provider_path))),
        write: Some(Write { dialog_order: Some(4), ..Write::binary(ByteWriter::Fed(vector_write::flatgeobuf)) }),
        source: true,
        ask_link: true,
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "Excel",
        extensions: &["xlsx"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::workbook, FirstLayer::GeneralOnly))),
        // Attributes only, so no coordinates are converted here: an export asked for the places
        // (`"xy"`) writes them itself.
        write: Some(Write {
            dialog_order: Some(9),
            streamed: false,
            crs: CrsSupport::Coordinates,
            losses: Losses::Xlsx,
            ..Write::binary(ByteWriter::Binary(vector_write::xlsx))
        }),
        ..READ
    },
    Format {
        name: "Excel",
        extensions: &["xlsm", "xlsb", "xls"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::workbook, FirstLayer::GeneralOnly))),
        ..READ
    },
    Format {
        name: "OpenDocument Spreadsheet",
        extensions: &["ods"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::workbook, FirstLayer::GeneralOnly))),
        ..READ
    },
    Format {
        name: "GeoRSS",
        extensions: &["rss", "atom", "georss"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::georss, FirstLayer::LayersOnly).added_on_frame())),
        ..LAYERS
    },
    Format {
        name: "LandXML",
        extensions: &["landxml"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::landxml, FirstLayer::LayersOnly).added_on_frame())),
        ..LAYERS
    },
    Format {
        name: "XML",
        extensions: &["xml"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::xml, FirstLayer::CityGmlXml))),
        ..LAYERS
    },
    Format {
        name: "GML",
        extensions: &["gml"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::gml, FirstLayer::Bytes))),
        ..LAYERS
    },
    Format {
        name: "DXF",
        extensions: &["dxf"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::dxf, FirstLayer::Bytes))),
        ..LAYERS
    },
    Format {
        name: "MapInfo",
        extensions: &["mif"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::mif, FirstLayer::Bytes).with_path(vector_read::mif_path))),
        companions: &["mid"],
        ..READ
    },
    Format {
        name: "PBF",
        extensions: &["pbf"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::pbf, FirstLayer::Bytes))),
        ..LAYERS
    },
    Format {
        name: "TopoJSON",
        extensions: &["topojson"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::topojson, FirstLayer::Bytes))),
        ..LAYERS
    },
    Format {
        name: "LiDAR",
        extensions: &["las", "laz"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::lidar, FirstLayer::Bytes).with_path(vector_read::lidar_path))),
        source: true,
        linked_files: LinkedFiles::Single,
        ..READ
    },
    // A list of point cloud tiles: its files aren't known from its name, so none are bound.
    Format {
        name: "Virtual Point Cloud",
        extensions: &["vpc"],
        read: Some(ReadBackend::Native(Reader::path_only(vector_read::vpc_path, crate::vpc::NEEDS_ITS_TILES))),
        source: true,
        ..READ
    },
    Format { name: "DWG", extensions: &["dwg"], read: Some(ReadBackend::Gdal), ..READ },
    Format { name: "File Geodatabase", extensions: &["gdb"], read: Some(ReadBackend::Gdal), ..READ },
    Format { name: "MapInfo TAB", extensions: &["tab"], read: Some(ReadBackend::Gdal), ..READ },
    Format { name: "OpenStreetMap XML", extensions: &["osm"], read: Some(ReadBackend::Gdal), ..READ },
    Format { name: "GeoJSON Sequence", extensions: &["geojsonl", "geojsons"], read: Some(ReadBackend::Gdal), ..READ },
    Format { name: "GMT", extensions: &["gmt"], read: Some(ReadBackend::Gdal), ..READ },
    Format { name: "DuckDB", extensions: &["duckdb", "ddb"], read: Some(ReadBackend::DuckDb), ..READ },
];

/// Looks up a lowercase extension without the leading dot.
pub fn by_extension(ext: &str) -> Option<&'static Format> {
    FORMATS.iter().find(|format| format.extensions.contains(&ext))
}

/// Esri's packages, archives of data with the project, map or layer that uses it, which Add Data
/// unpacks on the desktop for the data inside and refuses in the browser (#4159): each extension with what it names. ArcGIS Pro's are
/// 7z archives; ArcMap's are 7z or ZIP, so only what opens them is said.
const ESRI_PACKAGES: &[(&str, &str)] = &[
    ("ppkx", "an ArcGIS Pro project package (a 7z archive)"),
    ("mpkx", "an ArcGIS Pro map package (a 7z archive)"),
    ("lpkx", "an ArcGIS Pro layer package (a 7z archive)"),
    ("mpk", "an ArcMap map package (an archive that 7-Zip opens)"),
    ("lpk", "an ArcMap layer package (an archive that 7-Zip opens)"),
];

/// What an Esri package named with lowercase extension `ext` is, with the kind of archive ("an
/// ArcGIS Pro project package (a 7z archive)"), or `None` for any other extension.
pub fn esri_package(ext: &str) -> Option<&'static str> {
    ESRI_PACKAGES.iter().find(|(e, _)| *e == ext).map(|(_, what)| *what)
}

/// The refusal of an Esri package named `path` ([`esri_package`]): what it is and how to get at
/// its data, or `None` for a file of any other kind. Nothing is read.
pub fn package_refusal(path: &std::path::Path) -> Option<crate::DataError> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    esri_package(&ext).map(|what| crate::DataError::Unsupported(package_text(what)))
}

pub(crate) fn package_text(what: &str) -> String {
    format!("{what}: unpack it, with 7-Zip for one, and add the data inside, such as its .gdb folder")
}

/// Files often beside a Shapefile that RustGIS doesn't read: spatial indexes and metadata.
const SHAPEFILE_UNREAD: [&str; 8] = ["sbn", "sbx", "qix", "qpj", "qmd", "shp.xml", "shp.iso.xml", "shp.ea.iso.xml"];

/// The name without its extension of an unread Shapefile part: `roads` for `roads.sbn` or
/// `roads.shp.xml`, in any case; `None` for any other file.
pub fn unread_shapefile_part(name: &str) -> Option<&str> {
    SHAPEFILE_UNREAD.iter().find_map(|ext| {
        let at = name.len().checked_sub(ext.len() + 1)?;
        let tail = name.get(at..)?.strip_prefix('.')?;
        tail.eq_ignore_ascii_case(ext).then(|| name.get(..at)).flatten()
    })
}

/// Companion files keep belonging to their primary format when named on their own.
pub(crate) fn is_companion(ext: &str) -> bool {
    FORMATS.iter().any(|format| format.companions.contains(&ext))
}

/// Guesses a native vector extension from the supplied bytes.
pub(crate) fn sniff_native_vector(bytes: &[u8]) -> Option<&'static str> {
    let ext = crate::io::sniff_extension(bytes)?;
    // An unnamed JSON document might be GeoJSON, TopoJSON or CityJSON.
    let ext = if ext == "geojson" { "json" } else { ext };
    by_extension(ext).filter(|format| format.reads_natively()).map(|_| ext)
}

#[derive(Clone, Copy)]
pub(crate) enum ExtensionList {
    Readable,
    Projected,
    Source,
    Streamed,
    #[cfg(not(target_arch = "wasm32"))]
    Gdal,
    #[cfg(not(target_arch = "wasm32"))]
    DuckDb,
}

impl ExtensionList {
    const fn includes(self, format: &Format) -> bool {
        match self {
            Self::Readable => format.reads_natively(),
            #[cfg(not(target_arch = "wasm32"))]
            Self::Gdal => matches!(format.read, Some(ReadBackend::Gdal)),
            #[cfg(not(target_arch = "wasm32"))]
            Self::DuckDb => matches!(format.read, Some(ReadBackend::DuckDb)),
            Self::Projected => match format.write {
                Some(write) => write.crs.records_system(),
                None => false,
            },
            Self::Source => format.source,
            Self::Streamed => matches!(format.write, Some(write) if write.streamed),
        }
    }

    pub(crate) const fn count(self) -> usize {
        let mut count = 0;
        let mut i = 0;
        while i < FORMATS.len() {
            if self.includes(&FORMATS[i]) {
                count += FORMATS[i].extensions.len();
            }
            i += 1;
        }
        count
    }

    /// Materializes extension slices at compile time for callers that need a slice.
    pub(crate) const fn extensions<const N: usize>(self) -> [&'static str; N] {
        let mut extensions = [""; N];
        let mut i = 0;
        let mut n = 0;
        while i < FORMATS.len() {
            let format = &FORMATS[i];
            if self.includes(format) {
                let mut j = 0;
                while j < format.extensions.len() {
                    extensions[n] = format.extensions[j];
                    n += 1;
                    j += 1;
                }
            }
            i += 1;
        }
        extensions
    }
}

#[cfg(test)]
mod unread_part_tests {
    use super::*;

    /// Only a Shapefile's unread parts are recognised, by their whole extension and in any case;
    /// short, bare and non-ASCII names are no trouble.
    #[test]
    fn unread_shapefile_parts_are_named_by_their_whole_extension() {
        for (name, base) in [
            ("roads.sbn", Some("roads")),
            ("a.b.SHP.XML", Some("a.b")),
            ("roads.shp.ea.iso.xml", Some("roads")),
            (".sbn", Some("")),
            ("\u{e9}.sbn", Some("\u{e9}")),
            ("", None),
            ("sbn", None),
            ("shp.xml", None),
            ("\u{e9}sbn", None),
            ("roads.xml", None),
            ("roads.qml", None),
            ("roads.dbf", None),
        ] {
            assert_eq!(unread_shapefile_part(name), base, "{name}");
        }
    }
}

#[cfg(test)]
mod package_tests {
    use super::*;

    /// Each Esri package is named for what it is; another extension, or none, is no package.
    #[test]
    fn esri_packages_are_named_and_nothing_else_is() {
        for (name, what) in [
            ("a.ppkx", "an ArcGIS Pro project package (a 7z archive)"),
            ("a.MPKX", "an ArcGIS Pro map package (a 7z archive)"),
            ("a.lpkx", "an ArcGIS Pro layer package (a 7z archive)"),
            ("a.mpk", "an ArcMap map package (an archive that 7-Zip opens)"),
            ("dir/a.Lpk", "an ArcMap layer package (an archive that 7-Zip opens)"),
        ] {
            let refused = package_refusal(std::path::Path::new(name)).map(|e| e.to_string());
            assert_eq!(
                refused.as_deref(),
                Some(
                    format!(
                        "unsupported file type: {what}: unpack it, with 7-Zip for one, and add the data inside, such as its .gdb folder"
                    )
                    .as_str()
                )
            );
        }
        for name in ["a.zip", "a.rgismpk", "a.gdb", "ppkx", "a.ppkx.zip", ""] {
            assert!(package_refusal(std::path::Path::new(name)).is_none(), "{name}");
        }
        // No readable format claims a package's extension.
        assert!(ESRI_PACKAGES.iter().all(|(ext, _)| by_extension(ext).is_none() && !is_companion(ext)));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod shapefile_files_tests {
    use super::*;

    /// A Shapefile's listed files are its parts beside it, in whichever case the folder spells
    /// them, and no file it doesn't read: not its spatial index, not another file's parts.
    #[test]
    fn shapefile_files_are_its_parts_in_any_case_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["roads.shp", "roads.SHX", "roads.dbf", "Roads.prj", "roads.qix", "roads.qml", "rivers.dbf"] {
            std::fs::write(at(name), b"").unwrap();
        }
        let files = shapefile_files(&at("roads.shp"), 10).unwrap();
        let ignores_case = at("ROADS.SHP").exists();
        for listed in ["roads.shp", "roads.SHX", "roads.dbf"] {
            assert!(files.contains(&at(listed)), "{listed}: {files:?}");
        }
        // A part named in another case than the `.shp`'s stem is one of its parts only where the
        // folder ignores case, as its reader takes it.
        assert_eq!(files.contains(&at("Roads.prj")), ignores_case, "{files:?}");
        for unread in ["roads.qix", "roads.qml", "rivers.dbf"] {
            assert!(!files.contains(&at(unread)), "{unread}: {files:?}");
        }
        assert!(matches!(by_extension("shp").map(|f| f.linked_files), Some(LinkedFiles::Shapefile)));
        // Seven entries: past a limit of six, nothing is listed.
        assert_eq!(shapefile_files(&at("roads.shp"), 6), None);
    }
}
