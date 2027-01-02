//! Basemaps of the other celestial bodies (#223): Web Mercator raster tiles of the Moon, Mars,
//! Mercury, Venus, the Galilean moons, Titan, Pluto and Charon, from OpenPlanetaryMap, NASA Solar System Treks and USGS
//! Astrogeology. The body switcher puts one under a map when it moves the map to its body.
//!
//! Where they come from:
//! - OpenPlanetaryMap's CARTO composites send CORS headers and are read directly.
//! - OpenPlanetaryMap's single-layer mosaics sit in S3 buckets that send no CORS headers, which the
//!   browser build can't read, so they go through the opengeos tile service (`tiles.geolibre.app`,
//!   shared with GeoLibre), which adds them and caches the tiles at the edge. They are TMS.
//! - NASA Solar System Treks serves the lunar WAC mosaic directly as geographic WMTS tiles.
//! - USGS Astrogeology serves the other bodies as WMS in equirectangular lon/lat only, with CORS
//!   headers; each map tile is one GetMap picture in EPSG:4326 warped to Web Mercator
//!   (`rustgis_data::ogc::warp`), as a WMS layer offered only in lon/lat is.

/// A planetary basemap: XYZ (or TMS) raster tiles of one body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanetBasemap {
    /// Its id, the tile layer's catalog id.
    pub id: &'static str,
    /// The [`rustgis_geom::Body`] it shows.
    pub body: &'static str,
    pub name: &'static str,
    pub url: &'static str,
    /// Rows counted from the south.
    pub tms: bool,
    /// The deepest zoom the source has (deeper ones are drawn from it).
    pub max_zoom: u8,
    pub attribution: &'static str,
}

/// Imagery selected when the celestial body switcher returns to the Earth. Kept separate
/// from the planetary catalog so `basemap: false` continues to preserve Earth web basemaps.
pub const EARTH_BASEMAP: PlanetBasemap = PlanetBasemap {
    id: "usgs-imagery",
    body: "earth",
    name: "USGS Imagery",
    url: "https://basemap.nationalmap.gov/arcgis/rest/services/USGSImageryOnly/MapServer/tile/{z}/{y}/{x}",
    tms: false,
    max_zoom: 16,
    attribution: "USGS The National Map",
};

/// An OpenPlanetaryMap mosaic the opengeos tile service passes through with CORS headers, `$id`
/// its dataset.
macro_rules! served {
    ($id:literal, $body:literal, $name:literal, $tms:literal, $max:literal, $attr:literal) => {
        PlanetBasemap {
            id: concat!("planet-", $id),
            body: $body,
            name: $name,
            url: concat!("https://tiles.geolibre.app/opm/", $id, "/{z}/{x}/{y}.png"),
            tms: $tms,
            max_zoom: $max,
            attribution: $attr,
        }
    };
}

/// A USGS Astrogeology WMS layer, `$layer` of the map file `/maps/$map_simp_cyl.map`, warped from
/// EPSG:4326 to Web Mercator: the address the WMS add path makes for a layer offered only in
/// lon/lat (#1446). `$attr` is credited with USGS Astrogeology.
macro_rules! usgs {
    ($id:literal, $body:literal, $name:literal, $map:literal, $layer:literal, $max:literal, $attr:literal) => {
        PlanetBasemap {
            id: concat!("planet-", $id),
            body: $body,
            name: $name,
            url: concat!(
                "https://planetarymaps.usgs.gov/cgi-bin/mapserv?map=/maps/",
                $map,
                "_simp_cyl.map&SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS=",
                $layer,
                "&STYLES=&SRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}&FORMAT=image%2Fpng&TRANSPARENT=TRUE",
                "#rustgis-warp={z}/{x}/{y};crs=4326;sys=4326|e|EPSG:4326;map=east"
            ),
            tms: false,
            max_zoom: $max,
            attribution: concat!($attr, " · USGS Astrogeology"),
        }
    };
}

/// NASA Solar System Treks' global LRO WAC WMTS, expressed in angular degrees for the existing
/// geographic warp path. Its advertised IAU lunar CRS has the same longitude/latitude grid, but
/// is not in the CRS table RustGIS can transform. The nine 256 px matrices span 2 × 1 tiles at
/// level 0, doubling each level through the service's level 8. On the Earth-sized Web Mercator
/// tile grid, that finest matrix aligns with map zoom 9.
const MOON_LRO_WAC: &str = concat!(
    "https://trek.nasa.gov/tiles/Moon/EQ/LRO_WAC_Mosaic_Global_303ppd_v02/1.0.0/default/default028mm/{nm}/{nrow}/{ncol}.jpg",
    "#rustgis-warp={z}/{x}/{y};crs=4326;in=-180,-90,180,90;tiles=",
    "0|-180|90|0.703125|256|256|2|1~",
    "1|-180|90|0.3515625|256|256|4|2~",
    "2|-180|90|0.17578125|256|256|8|4~",
    "3|-180|90|0.087890625|256|256|16|8~",
    "4|-180|90|0.0439453125|256|256|32|16~",
    "5|-180|90|0.02197265625|256|256|64|32~",
    "6|-180|90|0.010986328125|256|256|128|64~",
    "7|-180|90|0.0054931640625|256|256|256|128~",
    "8|-180|90|0.00274658203125|256|256|512|256",
);

/// Every planetary basemap, grouped by body; a body's first is the one the switcher picks.
pub const BASEMAPS: [PlanetBasemap; 21] = [
    // The Moon.
    served!("moon-hillshaded-albedo", "moon", "Hillshaded Albedo", true, 6, "NASA / LOLA / USGS · OpenPlanetaryMap"),
    PlanetBasemap {
        id: "planet-moon-basemap-v0-1",
        body: "moon",
        name: "OpenPlanetaryMap Basemap",
        url: "https://cartocdn-gusc.global.ssl.fastly.net/opmbuilder/api/v1/map/named/opm-moon-basemap-v0-1/all/{z}/{x}/{y}.png",
        tms: false,
        max_zoom: 6,
        attribution: "OpenPlanetaryMap",
    },
    PlanetBasemap {
        id: "planet-moon-lro-wac-global",
        body: "moon",
        name: "LRO WAC Global Mosaic",
        url: MOON_LRO_WAC,
        tms: false,
        max_zoom: 9,
        attribution: "NASA/GSFC/Intuitive Machines",
    },
    // Mars.
    served!("mars-viking-mdim21", "mars", "Viking MDIM2.1", true, 7, "NASA / Viking / USGS · OpenPlanetaryMap"),
    PlanetBasemap {
        id: "planet-mars-basemap-v0-2",
        body: "mars",
        name: "OpenPlanetaryMap Basemap",
        url: "https://cartocdn-gusc.global.ssl.fastly.net/opmbuilder/api/v1/map/named/opm-mars-basemap-v0-2/all/{z}/{x}/{y}.png",
        tms: false,
        max_zoom: 6,
        attribution: "OpenPlanetaryMap",
    },
    served!("mars-mola-color-noshade", "mars", "MOLA Colour Elevation", true, 6, "NASA / MOLA · OpenPlanetaryMap"),
    served!("mars-mola-color", "mars", "MOLA Shaded Colour Elevation", true, 6, "NASA / MOLA · OpenPlanetaryMap"),
    served!("mars-mola-gray", "mars", "MOLA Shaded Grey Elevation", true, 9, "NASA / MOLA · OpenPlanetaryMap"),
    served!("mars-hillshade", "mars", "Hillshade", true, 6, "NASA / MOLA · OpenPlanetaryMap"),
    // The other bodies, by name.
    usgs!("callisto-galileo-voyager", "callisto", "Galileo / Voyager", "jupiter/callisto", "GALILEO_VOYAGER", 6, "NASA / JPL"),
    usgs!("charon-mosaic", "charon", "New Horizons Mosaic", "pluto/charon", "NEWHORIZONS_CHARON_MOSAIC", 6, "NASA / JHU APL / SwRI"),
    usgs!("europa-galileo-voyager", "europa", "Galileo / Voyager", "jupiter/europa", "GALILEO_VOYAGER", 6, "NASA / JPL"),
    usgs!("ganymede-galileo-voyager", "ganymede", "Galileo / Voyager", "jupiter/ganymede", "GALILEO_VOYAGER", 6, "NASA / JPL"),
    usgs!("io-galileo-color", "io", "Galileo SSI Colour", "jupiter/io", "SSI_color", 6, "NASA / JPL"),
    usgs!("mercury-messenger-color", "mercury", "MESSENGER Colour Mosaic", "mercury/mercury", "MESSENGER_Color", 7, "NASA / JHU APL / CIW"),
    usgs!("mercury-messenger", "mercury", "MESSENGER Basemap", "mercury/mercury", "MESSENGER", 7, "NASA / JHU APL"),
    usgs!("pluto-mosaic", "pluto", "New Horizons Mosaic", "pluto/pluto", "NEWHORIZONS_PLUTO_MOSAIC", 7, "NASA / JHU APL / SwRI"),
    usgs!(
        "pluto-color",
        "pluto",
        "New Horizons Colour Shaded Relief",
        "pluto/pluto",
        "NEWHORIZONS_PLUTO_ClrSHADE",
        7,
        "NASA / JHU APL / SwRI"
    ),
    usgs!("titan-cassini", "titan", "Cassini ISS Mosaic", "saturn/titan", "Titan_ISS_Controlled_Mosaic", 6, "NASA / JPL / SSI"),
    usgs!("titan-hisar", "titan", "Cassini HiSAR Mosaic", "saturn/titan", "Titan_HiSAR_Mosaic", 6, "NASA / JPL / USGS"),
    usgs!("venus-magellan-color", "venus", "Magellan C3-MDIR Colour", "venus/venus", "MAGELLAN_color", 6, "NASA / JPL"),
];

/// A body's basemaps (none for the Earth, whose are the ordinary ones).
pub fn basemaps_of(body: &str) -> impl Iterator<Item = &'static PlanetBasemap> + '_ {
    BASEMAPS.iter().filter(move |b| b.body == body)
}

/// The planetary basemap with this id (with or without its `planet-` prefix).
pub fn basemap(id: &str) -> Option<&'static PlanetBasemap> {
    let id = id.trim();
    BASEMAPS.iter().find(|b| b.id == id || b.id.strip_prefix("planet-") == Some(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    use rustgis_data::ogc::warp::{Grid, Warp};

    const SERVICE: &str = "https://tiles.geolibre.app/";
    const USGS: &str = "https://planetarymaps.usgs.gov/cgi-bin/mapserv?map=/maps/";

    #[test]
    fn every_body_but_the_earth_has_basemaps() {
        for body in rustgis_geom::BODIES {
            assert_eq!(basemaps_of(body.id).next().is_some(), !body.is_earth(), "{}", body.id);
        }
        for (i, b) in BASEMAPS.iter().enumerate() {
            assert!(rustgis_geom::Body::find(b.body).is_some(), "{}", b.id);
            assert!(b.url.starts_with("https://") && b.url.contains("{z}/{x}/{y}"), "{}", b.url);
            assert!(BASEMAPS.iter().skip(i + 1).all(|o| o.id != b.id), "{}", b.id);
            // The mosaics passed through are TMS; the warped WMS layers and CARTO's are XYZ.
            assert_eq!(b.url.starts_with(&format!("{SERVICE}opm/")), b.tms, "{}", b.id);
            // USGS's WMS layers are asked for directly, one EPSG:4326 GetMap a tile (#1446).
            if b.url.starts_with(USGS) {
                let tile = b.url.replace("{z}/{x}/{y}", "3/3/2");
                let (base, _, warp) = Warp::parse(&tile).unwrap();
                assert_eq!((warp.epsg, &warp.grid), (4326, &Grid::Map { lat_first: false }), "{}", b.id);
                let system = warp.system(4326).unwrap();
                let picture = Warp::map_address(base, system, [-90.0, -45.0, 0.0, 45.0], 256, 256);
                assert!(
                    picture.ends_with("&SRS=EPSG:4326&BBOX=-90,-45,0,45&WIDTH=256&HEIGHT=256&FORMAT=image%2Fpng&TRANSPARENT=TRUE"),
                    "{picture}"
                );
            }
        }
        assert_eq!(BASEMAPS.iter().filter(|b| b.url.starts_with(USGS)).count(), 12);
        assert_eq!(basemap("mars-hillshade").map(|b| b.body), Some("mars"));
        assert_eq!(basemaps_of("moon").next().map(|b| b.id), Some("planet-moon-hillshaded-albedo"));
        assert!(basemap("planet-titan-cassini").is_some() && basemap("usgs-imagery").is_none());
    }

    #[test]
    fn moon_lro_wac_warps_its_top_origin_wmts_tiles() {
        let Some(source) = basemap("moon-lro-wac-global") else { panic!("LRO WAC basemap missing") };
        assert_eq!((source.body, source.max_zoom, source.tms), ("moon", 9, false));
        assert_eq!(source.attribution, "NASA/GSFC/Intuitive Machines");

        let address = source.url.replace("{z}/{x}/{y}", "0/0/0");
        let Some((base, _, warp)) = Warp::parse(&address) else { panic!("LRO WAC warp address didn't parse") };
        assert_eq!(
            base,
            "https://trek.nasa.gov/tiles/Moon/EQ/LRO_WAC_Mosaic_Global_303ppd_v02/1.0.0/default/default028mm/{nm}/{nrow}/{ncol}.jpg"
        );
        assert_eq!(warp.epsg, 4326);
        assert_eq!(warp.area, Some([-180.0, -90.0, 180.0, 90.0]));
        let Grid::Tiles(matrices) = &warp.grid else { panic!("LRO WAC isn't a tiled WMTS grid") };
        assert_eq!(matrices.len(), 9);
        for (z, matrix) in matrices.iter().enumerate() {
            let side = 1u32 << z;
            assert_eq!(matrix.id, z.to_string());
            assert_eq!((matrix.left, matrix.top), (-180.0, 90.0));
            assert_eq!((matrix.tile_w, matrix.tile_h, matrix.cols, matrix.rows), (256, 256, 2 * side, side));
            assert_eq!(matrix.cell, 360.0 / f64::from(512 * side));
        }

        let transformer = rustgis_data::ogc::warp::transformer(u32::from(warp.epsg)).unwrap();
        let half = std::f64::consts::PI * 6_378_137.0;
        let world = warp.plan(base, [-half, -half, half, half], 256, &transformer);
        assert!(world.parts.iter().any(|p| p.url.ends_with("/0/0/0.jpg") && p.tile == Some((0, 0))), "{:?}", world.parts);
        assert!(world.parts.iter().any(|p| p.url.ends_with("/0/0/1.jpg") && p.tile == Some((1, 0))), "{:?}", world.parts);

        let address = source.url.replace("{z}/{x}/{y}", "9/256/255");
        let Some((base, _, warp)) = Warp::parse(&address) else { panic!("LRO WAC zoom 9 address didn't parse") };
        let map_span = 2.0 * half / 512.0;
        let west = -half + 256.0 * map_span;
        let north = half - 255.0 * map_span;
        let equator = warp.plan(base, [west, north - map_span, west + map_span, north], 256, &transformer);
        assert_eq!(equator.matrix.as_ref().map(|m| m.id.as_str()), Some("8"));
        assert!(equator.parts.iter().any(|p| p.url.ends_with("/8/127/256.jpg") && p.tile == Some((256, 127))), "{:?}", equator.parts);
    }
}
