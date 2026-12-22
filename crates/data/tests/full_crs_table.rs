//! A table full of files' systems: what it holds is still found, and what it can't take is said.
//! In its own test binary: the table of custom systems is global to the process.

use rustgis_data::gcp_file;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::Crs;

fn custom_wkt(i: usize) -> String {
    let lon = 10.0 + i as f64 * 0.01;
    let fe = 500_000 + i * 10;
    format!(
        r#"PROJCS["Custom {i}",GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",0],PARAMETER["central_meridian",{lon}],PARAMETER["scale_factor",0.9996],PARAMETER["false_easting",{fe}],PARAMETER["false_northing",0],UNIT["metre",1]]"#
    )
}

/// ED50 with a shift of its own: read by EPSG:4230 alone when the table has no room for it.
const SHIFTED: &str = r#"GEOGCS["ED50",DATUM["European_Datum_1950",SPHEROID["International 1924",6378388,297],TOWGS84[-80,-90,-110,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4230"]]"#;

#[test]
fn a_full_table_finds_what_it_holds_and_says_what_it_cannot_take() {
    let no_datum = custom_wkt(2000).replace(r#"DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],"#, "");
    let rewritten = Crs::parse(&no_datum).unwrap();
    for i in 0..1024 {
        if Crs::parse(&custom_wkt(i)).is_err() {
            break;
        }
    }
    assert!(Crs::parse(&custom_wkt(3000)).unwrap_err().starts_with("too many"));

    // A file's rewritten WKT is found again.
    assert_eq!(Crs::parse(&no_datum), Ok(rewritten));

    // A control point file's fallback to its EPSG code is said.
    let loaded = gcp_file::read(&format!("#CRS: {SHIFTED}\n1,2,3,4\n"), None).unwrap();
    assert_eq!(loaded.crs, Some(Crs::Epsg(4230)));
    assert!(
        matches!(loaded.notes.as_slice(), [n] if n.loss == Some(LossCode::ApproximatedTransformation) && n.text.starts_with("#CRS")),
        "{:?}",
        loaded.notes
    );
    assert!(gcp_file::read("#CRS: EPSG:4326\n1,2,3,4\n", None).unwrap().notes.is_empty());
}
