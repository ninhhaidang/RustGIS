//! How many coordinate systems typed in a command a run keeps, and that files' systems don't count
//! against them. In its own test binary: the table is global to the process.

use rustgis_data::raster::{Crs, wkt};

fn custom_proj(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    let x0 = 500_000 + i * 10;
    format!("+proj=tmerc +lat_0=0 +lon_0={lon} +k=0.9996 +x_0={x0} +y_0=0 +datum=WGS84 +units=m +no_defs")
}

/// Titled as a system typed as a PROJ string is: the title doesn't take the PROJ strings' room.
fn custom_wkt(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    let fe = 500_000 + i * 10;
    format!(
        r#"PROJCS["Custom PROJ",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",{lon}],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",{fe}],PARAMETER["false_northing",0],UNIT["metre",1]]"#
    )
}

/// Without its datum: read only once rewritten onto WGS 84, and kept in that form.
fn no_datum_wkt(i: usize) -> String {
    custom_wkt(i).replace(r#"DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],"#, "")
}

/// `wkt` with a `PROJ4` extension of another projection, which is read in its place.
fn with_extension(wkt: &str) -> String {
    let def = "+proj=tmerc +lat_0=0 +lon_0=33 +k=1 +x_0=0 +y_0=0 +datum=WGS84 +units=m +no_defs";
    format!(r#"{},EXTENSION["PROJ4","{def}"]]"#, wkt.strip_suffix(']').unwrap())
}

#[test]
fn typed_wkt_has_its_own_limit_and_files_do_not_count() {
    let mut typed = Vec::new();
    for i in 0..255 {
        let text = custom_wkt(i);
        let crs = if i % 2 == 0 {
            Crs::parse_coded(&text).unwrap_or_else(|e| panic!("typed WKT {i}: {e}"))
        } else {
            Crs::parse_typed(&text).unwrap_or_else(|e| panic!("typed WKT {i}: {e}"))
        };
        assert!(matches!(crs, Crs::Custom(_)), "typed WKT {i}: {crs:?}");
        if i == 0 {
            typed.push((text, crs));
        }
    }
    let rewritten = Crs::parse_typed(&no_datum_wkt(1000)).unwrap_or_else(|e| panic!("WKT without a datum: {e}"));
    assert!(matches!(rewritten, Crs::Custom(_)), "{rewritten:?}");
    typed.push((no_datum_wkt(1000), rewritten));
    for parse in [Crs::parse_coded, Crs::parse_typed] {
        let e = parse(&custom_wkt(256)).unwrap_err();
        assert!(e.starts_with("too many") && e.contains("WKT"), "{e}");
    }
    for (text, crs) in &typed {
        assert_eq!(Crs::parse_typed(text), Ok(*crs));
        assert_eq!(Crs::parse_coded(text), Ok(*crs));
    }

    // A system whose rewritten form is stored, but which its extension makes another, is refused.
    let e = Crs::parse_typed(&with_extension(&custom_wkt(0))).unwrap_err();
    assert!(e.starts_with("too many"), "{e}");

    // WKT with an EPSG code and its own shift past the limit: the limit error, not the code's system.
    let shifted = r#"GEOGCS["ED50",DATUM["European_Datum_1950",SPHEROID["International 1924",6378388,297],TOWGS84[-80,-90,-110,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4230"]]"#;
    let e = Crs::parse_typed(shifted).unwrap_err();
    assert!(e.starts_with("too many") && e.contains("WKT"), "{e}");

    // A file's WKT, a PROJ string, and the reload path of an ASCII grid still register and read.
    let from_parse = Crs::parse(&custom_wkt(300)).unwrap_or_else(|e| panic!("file parse WKT: {e}"));
    assert!(matches!(from_parse, Crs::Custom(_)), "{from_parse:?}");
    let (from_wkt, _) = wkt::read_wkt(&custom_wkt(301)).unwrap_or_else(|e| panic!("file read WKT: {e}"));
    assert!(matches!(from_wkt, Crs::Custom(_)), "{from_wkt:?}");
    let proj = Crs::parse(&custom_proj(302)).unwrap_or_else(|e| panic!("PROJ string: {e}"));
    assert!(matches!(proj, Crs::Custom(_)), "{proj:?}");
    let grid = "ncols 1\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\n7\n";
    let raster = rustgis_data::raster::read_ascii_bytes("grid.asc", grid.as_bytes(), Some(&custom_wkt(303)))
        .unwrap_or_else(|e| panic!("ASCII grid reload: {e}"));
    assert!(matches!(raster.crs, Crs::Custom(_)), "{:?}", raster.crs);
}
