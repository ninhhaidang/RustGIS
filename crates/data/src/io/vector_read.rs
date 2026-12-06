//! Dispatch for vector readers that can return more than one layer.

use std::path::Path;

use super::{BYTES_FLOOR, CsvOptions, LayerRead, file_size_error, is_citygml, is_cityjson, max_bytes};
use crate::{DataError, Dataset, ReadReport, Result};

/// Bytes to read and the options inherited from the caller.
pub(crate) struct ReadInput<'a> {
    pub(super) file_name: &'a str,
    pub(super) bytes: &'a [u8],
    pub(super) encoding: Option<&'a str>,
    pub(super) gml_application_members: bool,
}

impl<'a> ReadInput<'a> {
    pub(super) fn new(file_name: &'a str, bytes: &'a [u8], encoding: Option<&'a str>) -> Self {
        Self { file_name, bytes, encoding, gml_application_members: true }
    }

    fn text(&self) -> Result<&'a str> {
        std::str::from_utf8(self.bytes).map_err(|_| DataError::Format(format!("{} is not UTF-8 text", self.file_name)))
    }
}

/// How the existing single-layer entry points reach a layered reader.
#[derive(Clone, Copy)]
pub(crate) enum FirstLayer {
    /// Reads the file as bytes.
    Bytes,
    /// Plain XML is accepted only for CityGML by the single-layer entry points.
    CityGmlXml,
    /// The file entry point checks UTF-8 while reading.
    JsonText,
    /// Requires the layered entry point.
    LayersOnly,
}

impl FirstLayer {
    pub(super) fn accepts(self, file_name: &str, bytes: &[u8]) -> bool {
        match self {
            Self::Bytes | Self::JsonText => true,
            Self::CityGmlXml => is_citygml(file_name, bytes),
            Self::LayersOnly => false,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct LayerReader {
    read: fn(&ReadInput<'_>) -> Result<Vec<LayerRead>>,
    pub(super) first: FirstLayer,
    added_on_frame: bool,
}

impl LayerReader {
    pub(crate) const fn new(read: fn(&ReadInput<'_>) -> Result<Vec<LayerRead>>, first: FirstLayer) -> Self {
        Self { read, first, added_on_frame: false }
    }

    /// The desktop reads this format as it adds it, within the fixed byte allowance (#2408).
    pub(crate) const fn added_on_frame(self) -> Self {
        Self { added_on_frame: true, ..self }
    }

    fn max_bytes(self, input: &ReadInput<'_>) -> u64 {
        // Plain XML stays within the same fixed allowance, unless it contains a city model.
        if self.added_on_frame || matches!(self.first, FirstLayer::CityGmlXml) && !crate::citygml::looks_like_citygml(input.bytes) {
            BYTES_FLOOR
        } else {
            max_bytes()
        }
    }
}

pub(super) fn layer_reader(ext: &str) -> Option<LayerReader> {
    crate::formats::by_extension(ext).and_then(|format| format.layer_reader)
}

/// Selects the reader by extension. Adapters for containers with several possible formats
/// distinguish their contents. The single-layer readers still being migrated take the fallback.
pub(super) fn read(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    let ext = Path::new(input.file_name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let reader = layer_reader(&ext);
    let max = reader.map_or_else(max_bytes, |reader| reader.max_bytes(input));
    if input.bytes.len() as u64 > max {
        return Err(DataError::Format(file_size_error(input.file_name, max)));
    }
    let mut layers = if let Some(reader) = reader {
        (reader.read)(input)?
    } else {
        plain([super::read_single_bytes(input.file_name, input.bytes, input.encoding, &ext)?])
    };
    if layers.is_empty() {
        return Err(DataError::Format(format!("{}: nothing to draw", input.file_name)));
    }
    for layer in &mut layers {
        layer.dataset.source.get_or_insert_with(|| input.file_name.to_string());
    }
    Ok(layers)
}

fn plain(data: impl IntoIterator<Item = (Dataset, ReadReport)>) -> Vec<LayerRead> {
    data.into_iter().map(|(dataset, report)| LayerRead { dataset, report, styles: Vec::new() }).collect()
}

pub(crate) fn zip(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    super::read_zip_layers_with_encoding(input.file_name, input.bytes, &CsvOptions::default(), input.encoding)
}

pub(crate) fn kml(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(crate::kml::read(input.file_name, input.bytes)?
        .into_iter()
        .map(|l| LayerRead { dataset: l.dataset, report: l.report, styles: l.styles })
        .collect())
}

pub(crate) fn gpx(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::gpx::read(input.file_name, input.bytes)?))
}

pub(crate) fn georss(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::georss::read(input.file_name, input.bytes)?))
}

pub(crate) fn landxml(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::landxml::read(input.file_name, input.bytes, None)?))
}

fn citygml(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::citygml::read(input.file_name, input.bytes, None)?))
}

pub(crate) fn xml(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    let text = String::from_utf8_lossy(input.bytes.get(..input.bytes.len().min(8192)).unwrap_or(input.bytes));
    if crate::citygml::looks_like_citygml(input.bytes) {
        citygml(input)
    } else if crate::landxml::looks_like_landxml(&text) {
        landxml(input)
    } else if crate::georss::looks_like_georss(&text) {
        georss(input)
    } else if text.contains("<gpx") {
        gpx(input)
    } else if text.contains("<kml") {
        kml(input)
    } else {
        Err(DataError::Format(format!(
            "{}: an XML file RustGIS doesn't read (it reads GeoRSS, LandXML, CityGML, KML and GPX)",
            input.file_name
        )))
    }
}

pub(crate) fn gml(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    if crate::citygml::looks_like_citygml(input.bytes) {
        citygml(input)
    } else {
        Ok(plain(crate::gml::read_with_members(input.file_name, input.bytes, input.gml_application_members)?))
    }
}

pub(crate) fn dxf(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::dxf::read(input.file_name, input.bytes, &crate::dxf::Options::default())?))
}

pub(crate) fn pbf(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    if crate::osm::looks_like_osm_pbf(input.bytes) {
        Ok(plain(crate::osm::read(input.file_name, input.bytes)?))
    } else if crate::esripbf::is_esripbf(input.bytes) {
        let name = Path::new(input.file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
        Ok(plain([crate::esripbf::read(input.bytes, name)?]))
    } else {
        Err(DataError::Unsupported(format!(
            "{}: a .pbf that isn't OpenStreetMap data or an ArcGIS feature service's answer (vector tiles are added with Add Tile Layer)",
            input.file_name
        )))
    }
}

pub(crate) fn json(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    if is_cityjson(input.file_name, input.bytes) {
        return Ok(plain(crate::cityjson::read(input.file_name, input.bytes, None)?));
    }
    let text = input.text()?;
    if crate::topojson::looks_like_topojson(text) {
        return Ok(plain(crate::topojson::read(input.file_name, text)?));
    }
    let name = Path::new(input.file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("layer");
    Ok(plain([super::read_geojson(text, name)?]))
}

pub(crate) fn topojson(input: &ReadInput<'_>) -> Result<Vec<LayerRead>> {
    Ok(plain(crate::topojson::read(input.file_name, input.text()?)?))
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

    #[test]
    fn declared_layer_readers_accept_their_extensions() {
        let samples = samples();
        let declared = FORMATS.iter().filter(|format| format.layer_reader.is_some()).flat_map(|format| format.extensions);
        for ext in declared {
            assert!(samples.iter().any(|(sample, _)| sample == ext), "missing sample for .{ext}");
        }
        for (ext, bytes) in &samples {
            assert!(layer_reader(ext).is_some(), "missing adapter for .{ext}");
            let file_name = format!("sites.{ext}");
            let layers = read(&ReadInput::new(&file_name, bytes, None)).unwrap_or_else(|err| panic!("{file_name}: {err}"));
            assert!(layers.iter().any(|layer| !layer.dataset.features.is_empty()), "{file_name}");
        }
    }
}
