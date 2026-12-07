//! Vector format capabilities shared by the readers, exporters and file pickers.
//! Read adapters distinguish the contents of container formats.

use crate::io::vector_read::{self, FirstLayer, Reader};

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
    /// A download can reproject and write one feature at a time.
    pub feature_at_a_time: bool,
    pub crs: CrsSupport,
}

const TEXT: Write = Write { dialog_order: None, web: true, streamed: true, feature_at_a_time: true, crs: CrsSupport::Wgs84 };

const BINARY: Write = Write { dialog_order: None, web: true, streamed: true, feature_at_a_time: false, crs: CrsSupport::Definition };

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
        write: Some(Write { dialog_order: Some(0), ..TEXT }),
        ask_link: true,
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "JSON",
        extensions: &["json"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::json, FirstLayer::Bytes).with_path(vector_read::json_path))),
        write: Some(TEXT),
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "CSV",
        extensions: &["csv"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::delimited, FirstLayer::Bytes).with_path(vector_read::delimited_path))),
        write: Some(Write { dialog_order: Some(5), crs: CrsSupport::Coordinates, ..TEXT }),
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
        write: Some(Write { dialog_order: Some(3), ..BINARY }),
        ask_link: true,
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
        write: Some(Write { streamed: false, ..BINARY }),
        ..LAYERS
    },
    Format {
        name: "KML",
        extensions: &["kml"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::kml, FirstLayer::Bytes).added_on_frame())),
        write: Some(Write { dialog_order: Some(6), ..TEXT }),
        batch: true,
        ..LAYERS
    },
    Format {
        name: "KMZ",
        extensions: &["kmz"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::kml, FirstLayer::Bytes).added_on_frame())),
        write: Some(Write { dialog_order: Some(7), ..TEXT }),
        batch: true,
        ..LAYERS
    },
    Format {
        name: "GPX",
        extensions: &["gpx"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::gpx, FirstLayer::Bytes))),
        write: Some(Write { dialog_order: Some(8), ..TEXT }),
        batch: true,
        ..LAYERS
    },
    Format {
        name: "GeoPackage",
        extensions: &["gpkg"],
        read: Some(ReadBackend::Native(Reader::new(vector_read::provider, FirstLayer::Bytes).with_path(vector_read::provider_path))),
        write: Some(Write { dialog_order: Some(1), web: false, ..BINARY }),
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
        write: Some(Write { dialog_order: Some(2), crs: CrsSupport::Epsg, ..BINARY }),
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
        write: Some(Write { dialog_order: Some(4), ..BINARY }),
        source: true,
        ask_link: true,
        linked_files: LinkedFiles::Single,
        batch: true,
        ..READ
    },
    Format {
        name: "Excel",
        extensions: &["xlsx", "xlsm", "xlsb", "xls"],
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
