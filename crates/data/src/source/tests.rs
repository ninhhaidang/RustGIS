use super::*;
use crate::raster::Crs;
use crate::raster::wkt::tests::{PlacementCase, metres_apart, placement_cases};
use crate::{Dataset, Field, FieldType, Geometry, Value, wkb};
use rustgis_geom::{Coord, lonlat_to_merc};
use std::path::PathBuf;
use std::sync::Arc;

#[test]
fn unread_values_view_leads_match_their_note_kinds() {
    let fields = [Field::new("issued", FieldType::Date), Field::new("open", FieldType::Boolean), Field::new("area", FieldType::Double)];
    let cases = [
        (
            [1, 0, 0],
            "some values in its date fields aren't dates and show as empty",
            "1 value isn't a date and was read as empty, in 'issued'",
        ),
        (
            [0, 1, 0],
            "some values in its yes/no fields aren't yes or no and show as empty",
            "1 value isn't yes or no and was read as empty, in 'open'",
        ),
        (
            [0, 0, 1],
            "some values in its number fields aren't numbers and show as empty",
            "1 value isn't a number and was read as empty, in 'area'",
        ),
        (
            [1, 1, 1],
            "some values in its fields aren't of their field's type and show as empty",
            "3 values aren't dates, yes/no values or numbers and were read as empty, in 'issued', 'open', 'area'",
        ),
    ];
    for (counts, lead, note) in cases {
        assert_eq!(unread_dates_view_lead(&fields, &counts), Some(lead));
        assert_eq!(unread_dates_note(&fields, &counts).map(|n| n.text), Some(note.to_string()));
    }
    assert_eq!(unread_dates_view_lead(&fields, &[0, 0, 0]), None);

    let fields = [Field::new("issued", FieldType::Date), Field::new("area", FieldType::Double)];
    let counts = [0, 2, 4];
    assert_eq!(unread_dates_kinds(&fields, &counts), [UnreadKind::Dates, UnreadKind::Numbers]);
    assert_eq!(unread_dates_view_lead(&fields, &counts), Some("some values in its fields aren't of their field's type and show as empty"));
    assert_eq!(
        unread_dates_note(&fields, &counts).map(|n| n.text),
        Some("6 values aren't dates or numbers and were read as empty, in 'area'".to_string())
    );
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn other_srid_losses_are_counted_and_clean_columns_are_silent() {
    assert!(other_srid_note(4326, 0).is_none());
    let one = other_srid_note(4326, 1).unwrap();
    assert_eq!(one.loss, Some(crate::loss::LossCode::DroppedFeature));
    assert_eq!(one.text, "the column doesn't fix a coordinate system: 1 row was left out because its SRID isn't EPSG:4326");
    let several = other_srid_note(3857, 7).unwrap();
    assert_eq!(several.loss, Some(crate::loss::LossCode::DroppedFeature));
    assert!(several.text.contains("7 rows were left out") && several.text.ends_with("EPSG:3857"), "{}", several.text);

    assert!(other_srid_note(0, 0).is_none());
    let zero = other_srid_note(0, 2).unwrap();
    assert_eq!(zero.loss, Some(crate::loss::LossCode::DroppedFeature));
    assert!(
        zero.text.contains("2 rows were left out") && zero.text.ends_with("0 (unspecified)") && !zero.text.contains("EPSG:0"),
        "{}",
        zero.text
    );

    let timed_out = other_srid_unchecked_note(26910, OtherSridUnchecked::TimedOut(10));
    assert!(timed_out.contains("couldn't be checked within 10 s") && timed_out.contains("EPSG:26910"), "{timed_out}");
    let failed = other_srid_unchecked_note(26910, OtherSridUnchecked::Error("permission denied"));
    assert!(failed.contains("permission denied") && !failed.contains("within") && failed.contains("EPSG:26910"), "{failed}");
    let large = other_srid_unchecked_note(4326, OtherSridUnchecked::LargeTable);
    assert!(large.contains("large tables aren't scanned") && large.contains("EPSG:4326"), "{large}");
    let no_count = other_srid_unchecked_note(0, OtherSridUnchecked::NoCount);
    assert!(no_count.contains("couldn't be checked") && no_count.contains("0 (unspecified)") && !no_count.contains("EPSG:0"), "{no_count}");
}

/// Builds a minimal synthetic X.509 v3 CA certificate in DER and PEM for offline CA-loader tests.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn synthetic_ca_cert() -> (Vec<u8>, String) {
    use base64::Engine;
    fn tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 128 {
            out.push(body.len() as u8);
        } else {
            out.push(0x81);
            out.push(body.len() as u8);
        }
        out.extend_from_slice(body);
        out
    }
    let alg = tlv(0x30, &[0x06, 0x03, 0x2b, 0x65, 0x70]); // Ed25519 OID 1.3.101.112
    let cn = tlv(0x30, &[0x06, 0x03, 0x55, 0x04, 0x03, 0x0c, 0x02, b'c', b'a']);
    let name = tlv(0x30, &tlv(0x31, &cn));
    let mut times = Vec::new();
    times.extend(tlv(0x17, b"250101000000Z"));
    times.extend(tlv(0x17, b"350101000000Z"));
    let validity = tlv(0x30, &times);
    let mut pk_bits = vec![0x00];
    pk_bits.extend_from_slice(&[0x11; 32]);
    let mut spki_body = alg.clone();
    spki_body.extend(tlv(0x03, &pk_bits));
    let spki = tlv(0x30, &spki_body);
    // BasicConstraints CA=TRUE (OID 2.5.29.19)
    let bc_val = tlv(0x04, &tlv(0x30, &[0x01, 0x01, 0xff]));
    let mut bc_ext = vec![0x06, 0x03, 0x55, 0x1d, 0x13, 0x01, 0x01, 0xff];
    bc_ext.extend(bc_val);
    let exts = tlv(0xa3, &tlv(0x30, &tlv(0x30, &bc_ext)));
    let mut tbs_body = vec![0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x01, 0x01];
    tbs_body.extend(&alg);
    tbs_body.extend(&name);
    tbs_body.extend(&validity);
    tbs_body.extend(&name);
    tbs_body.extend(&spki);
    tbs_body.extend(&exts);
    let tbs = tlv(0x30, &tbs_body);
    let mut sig_bits = vec![0x00];
    sig_bits.extend_from_slice(&[0x22; 64]);
    let mut cert_body = tbs;
    cert_body.extend(&alg);
    cert_body.extend(tlv(0x03, &sig_bits));
    let der = tlv(0x30, &cert_body);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&der);
    let pem = format!("-----BEGIN CERTIFICATE-----\n{b64}\n-----END CERTIFICATE-----\n");
    (der, pem)
}

#[test]
fn explicit_method_1028_warns_for_known_geopackage_authorities() {
    let wkt = r#"PROJCRS["World EQC",BASEGEOGCRS["WGS 84",DATUM["WGS_1984",ELLIPSOID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0]],CONVERSION["EQC",METHOD["Equidistant Cylindrical",ID["EPSG",1028]]],CS[Cartesian,2],AXIS["Easting",east],AXIS["Northing",north],LENGTHUNIT["metre",1]]"#;
    let sphere = wkt.replace("298.257223563", "0");
    let wkt1 = crate::raster::wkt::to_wkt(Crs::from_epsg(4087).unwrap()).unwrap();
    for (definition, code, warned) in [(wkt, 4087, true), (&sphere, 4087, false), (&wkt1, 4087, false), (wkt, 3857, false)] {
        let mut notes = crate::loss::Notes::new();
        let row = GpkgSrs {
            organization: Some("EPSG".into()),
            code: Some(code),
            definition: Some(definition.into()),
            definition_12_063: None,
            epoch: None,
        };
        let read = gpkg_reproject(100001, Some(row), &mut notes).unwrap();
        assert_eq!(notes.iter().filter(|n| n.contains("EPSG method 1028")).count(), usize::from(warned), "{definition}: {notes:?}");
        if warned {
            assert!(
                notes[0].contains("srs_id 100001")
                    && notes[0].contains("PROJ 9.8")
                    && notes[0].contains("using EPSG:4087 parameters in preference to the WKT definition"),
                "{notes:?}"
            );
            let point = Geometry::Point(Coord::new(0.0, 4_984_944.377_977_743));
            let Geometry::Point(at) = read.to_lonlat_geometry(point).unwrap() else { panic!("not a point") };
            assert!(at.x.abs() < 1e-9 && (at.y - 45.0).abs() < 1e-9, "{at:?}");
        }
    }
    // The WKT1 names the method when the WKT2 can't be parsed: still said. A WKT2 that is read
    // counts, also when the WKT1 says otherwise (here, on a sphere: nothing to say).
    for (wkt2, warned) in
        [("GEOGCRS[", true), (r#"ENGCRS["site",EDATUM["site"]]"#, true), (&wkt.replace(r#",ID["EPSG",1028]"#, ""), true), (&sphere, false)]
    {
        assert_ne!(wkt2, wkt);
        let mut notes = crate::loss::Notes::new();
        let row = GpkgSrs {
            organization: Some("EPSG".into()),
            code: Some(4087),
            definition: Some(wkt.into()),
            definition_12_063: Some(wkt2.into()),
            epoch: None,
        };
        gpkg_reproject(100001, Some(row), &mut notes).unwrap();
        assert_eq!(notes.iter().filter(|n| n.contains("EPSG method 1028")).count(), usize::from(warned), "{wkt2}: {notes:?}");
    }
}

/// PROJ 9.8.1's WKT2 for EPSG:23031 (ED50 / UTM zone 31N), without its usage.
pub(crate) const ED50_UTM31: &str = r#"PROJCRS["ED50 / UTM zone 31N",BASEGEOGCRS["ED50",DATUM["European Datum 1950",ELLIPSOID["International 1924",6378388,297,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4230]],CONVERSION["UTM zone 31N",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["Latitude of natural origin",0,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",3,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",0.9996,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",500000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",0,LENGTHUNIT["metre",1],ID["EPSG",8807]]],CS[Cartesian,2],AXIS["(E)",east,ORDER[1],LENGTHUNIT["metre",1]],AXIS["(N)",north,ORDER[2],LENGTHUNIT["metre",1]],ID["EPSG",23031]]"#;

/// NAD 27 longitude/latitude in WKT2. Its shift to WGS 84 is a grid, so RustGIS knows none.
const NAD27_WKT2: &str = r#"GEOGCRS["NAD27",DATUM["North American Datum 1927",ELLIPSOID["Clarke 1866",6378206.4,294.978698213898]],CS[ellipsoidal,2],AXIS["lat",north],AXIS["lon",east],ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",4267]]"#;

/// [`ED50_UTM31`] bound to WGS 84 by Spain's NTv2 grid from ED50 (PROJ reads it).
pub(crate) fn ed50_utm31_bound() -> String {
    format!(
        r#"BOUNDCRS[SOURCECRS[{ED50_UTM31}],TARGETCRS[GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],CS[ellipsoidal,2],AXIS["latitude",north,ORDER[1],ANGLEUNIT["degree",0.0174532925199433]],AXIS["longitude",east,ORDER[2],ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",4326]]],ABRIDGEDTRANSFORMATION["ED50 to WGS 84 (NTv2)",METHOD["NTv2",ID["EPSG",9615]],PARAMETERFILE["Latitude and longitude difference file","SPED2ETV2.gsb",ID["EPSG",8656]]]]"#
    )
}

/// A GeoPackage row read by its EPSG code (ED50 / UTM zone 31N, EPSG:23031) whose definition binds
/// it to WGS 84 by an NTv2 grid (Spain's, from ED50) is still read by the code, and says the grid
/// isn't applied, as `read_wkt` would; with the system alone as its definition it says nothing
/// (#1678).
#[test]
fn a_geopackage_row_read_by_its_code_says_its_definitions_grid() {
    let bound = ed50_utm31_bound();
    // Read by its code, whose own Helmert shift stands in for the grid.
    let said = "its coordinate system (srs_id 100001): the definition's NTv2 transformation to WGS 84 (SPED2ETV2.gsb) isn't applied; EPSG:23031's own shift to WGS 84 is used in its place, so positions may be off by the difference between the two";
    // Near Barcelona, where EPSG:23031 (and its own Helmert shift) places it.
    let xy = Coord::new(430_000.0, 4_580_000.0);
    let by_code = Crs::from_epsg(23031).unwrap().transformer().unwrap().to_lonlat(xy).unwrap();
    for (definition, wkt2, notice) in [(bound.as_str(), false, true), (bound.as_str(), true, true), (ED50_UTM31, false, false)] {
        let mut notes = crate::loss::Notes::new();
        let row = GpkgSrs {
            organization: Some("EPSG".into()),
            code: Some(23031),
            definition: (!wkt2).then(|| definition.into()),
            definition_12_063: wkt2.then(|| definition.into()),
            epoch: None,
        };
        let read = gpkg_reproject(100001, Some(row), &mut notes).unwrap();
        assert_eq!(
            notes,
            if notice { vec![crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, said)] } else { vec![] },
            "{definition}"
        );
        let Geometry::Point(at) = read.to_lonlat_geometry(Geometry::Point(xy)).unwrap() else { panic!("not a point") };
        assert!((at.x - by_code.x).abs() < 1e-9 && (at.y - by_code.y).abs() < 1e-9, "{at:?} {by_code:?}");
    }
}

/// EPSG:27700's own shift to WGS 84, as RustGIS writes it in WKT1.
const BNG_SHIFT: &str = "TOWGS84[446.448,-125.157,542.06,0.15,0.247,0.842,-20.489]";

/// A GeoPackage row's EPSG code is used as a `.prj`'s own `AUTHORITY` is (#1677): when its
/// definition gives no shift to WGS 84, or the code's own, with nothing to say. Another shift is
/// read from the definition: a `TOWGS84`, a WKT2 `BOUNDCRS`'s over a WKT1 with the code's own, or
/// a shift of zero, which is said. A definition that can't be read with its shift leaves the code,
/// said; so does one that can't be parsed, as it is without a code. One that parses but whose
/// system can't be read from its parameters leaves the code silently: its shift is the code's.
#[test]
fn a_geopackage_rows_code_gives_way_to_its_definitions_shift() {
    use crate::raster::wkt::tests::{WGS84_WKT2, bound_crs};
    use crate::raster::wkt::{read_wkt, to_wkt};
    let row = |code: i64, definition: &str, wkt2: Option<&str>| GpkgSrs {
        organization: Some("EPSG".into()),
        code: Some(code),
        definition: Some(definition.into()),
        definition_12_063: wkt2.map(Into::into),
        epoch: None,
    };
    let read = |row: GpkgSrs| {
        let mut notes = crate::loss::Notes::new();
        let read = gpkg_reproject(100001, Some(row), &mut notes).unwrap();
        (read, notes)
    };
    // Where a reading puts `xy`, and where a `.prj` of `wkt` would.
    let at = |r: &Reproject, xy: Coord| match r.to_lonlat_geometry(Geometry::Point(xy)) {
        Some(Geometry::Point(c)) => c,
        g => panic!("{g:?}"),
    };
    let prj = |wkt: &str, xy: Coord| read_wkt(wkt).unwrap().0.transformer().unwrap().to_lonlat(xy).unwrap();
    // In England, in British National Grid metres.
    let xy = Coord::new(450_000.0, 250_000.0);
    let by_code = Crs::Epsg(27700).transformer().unwrap().to_lonlat(xy).unwrap();
    let bng = crate::raster::wkt::tests::bng_wkt1();
    assert!(bng.contains(BNG_SHIFT), "{bng}");
    let unshifted = bng.replace(&format!(",{BNG_SHIFT}"), "");
    assert_ne!(unshifted, bng);
    for definition in [&bng, &unshifted] {
        let (r, notes) = read(row(27700, definition, None));
        assert_eq!(r.crs, Crs::Epsg(27700));
        assert!(notes.is_empty(), "{notes:?}");
    }
    // Another `TOWGS84` puts the point some 4 m from where the code's does.
    let other = bng.replace(BNG_SHIFT, "TOWGS84[375,-111,431,0,0,0,0]");
    let (r, notes) = read(row(27700, &other, None));
    assert!(metres_apart(at(&r, xy), prj(&other, xy)) < 0.001 && metres_apart(at(&r, xy), by_code) > 1.0, "{:?}", at(&r, xy));
    assert!(notes.is_empty(), "{notes:?}");
    // A WKT2 `BOUNDCRS` (ED50 / UTM zone 31N, near Barcelona) with another Helmert shift than
    // EPSG:23031's counts over the code's own WKT1.
    let xy = Coord::new(430_000.0, 4_580_000.0);
    let bound = bound_crs(ED50_UTM31, WGS84_WKT2, &[-100.0, -100.0, -100.0]);
    let (r, notes) = read(row(23031, &to_wkt(Crs::Epsg(23031)).unwrap(), Some(&bound)));
    let by_code = Crs::Epsg(23031).transformer().unwrap().to_lonlat(xy).unwrap();
    assert!(metres_apart(at(&r, xy), prj(&bound, xy)) < 0.001 && metres_apart(at(&r, xy), by_code) > 1.0, "{:?}", at(&r, xy));
    assert!(notes.is_empty(), "{notes:?}");
    // A shift of zero where the code has one.
    let (r, notes) = read(row(27700, &bng.replace(BNG_SHIFT, "TOWGS84[0,0,0,0,0,0,0]"), None));
    assert!(matches!(r.crs, Crs::Custom(_)), "{:?}", r.crs);
    assert_eq!(
        notes,
        [
            "its coordinate system (srs_id 100001): the file gives a shift of zero to WGS 84, which is used in place of EPSG:27700's transformation"
        ]
    );
    // A projection that can't be read from its parameters, with its own shift: the code, said.
    let unread = other.replace(r#"PROJECTION["Transverse_Mercator"]"#, r#"PROJECTION["Unheard_Of"]"#);
    assert_ne!(unread, other);
    let (r, notes) = read(row(27700, &unread, None));
    assert_eq!(r.crs, Crs::Epsg(27700));
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0]
            .starts_with("its coordinate system (srs_id 100001): the file's own shift to WGS 84 is set aside for EPSG:27700's, because"),
        "{notes:?}"
    );
    // Text that isn't WKT, said as without a code.
    let (r, notes) = read(row(27700, "PROJCS[", None));
    assert_eq!(r.crs, Crs::Epsg(27700));
    let e = read_wkt("PROJCS[").unwrap_err();
    assert_eq!(notes, [format!("its coordinate system (srs_id 100001): its definition can't be read ({e}), so EPSG:27700 is used")]);
    // Hungary's EOV (EPSG:23700) as ArcGIS writes it: the method isn't read from its parameters, but
    // the code names the system.
    let (r, notes) = read(row(23700, EOV_ESRI, None));
    assert!(read_wkt(EOV_ESRI).is_err());
    assert_eq!(r.crs, Crs::Epsg(23700));
    assert!(notes.is_empty(), "{notes:?}");
}

/// EPSG:23700 in Esri's WKT, with no `AUTHORITY`, by a method `read_wkt` doesn't read.
const EOV_ESRI: &str = r#"PROJCS["Hungarian_1972_Egyseges_Orszagos_Vetuleti",GEOGCS["GCS_Hungarian_1972",DATUM["D_Hungarian_1972",SPHEROID["GRS_1967",6378160.0,298.247167427]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Hotine_Oblique_Mercator_Azimuth_Center"],PARAMETER["False_Easting",650000.0],PARAMETER["False_Northing",200000.0],PARAMETER["Scale_Factor",0.99993],PARAMETER["Azimuth",90.0],PARAMETER["Longitude_Of_Center",19.0485717777778],PARAMETER["Latitude_Of_Center",47.1443937222222],UNIT["Meter",1.0]]"#;

/// A GeoPackage row's WKT2 that can't be read is said as it is without a code (#1677), with what is
/// used in its place: the WKT1 when it is read in place of the row's code, else the code. A WKT2
/// that is read says nothing of the kind.
#[test]
fn a_geopackage_rows_unread_wkt2_is_said_beside_its_code() {
    use crate::raster::wkt::tests::{WGS84_WKT2, bound_crs};
    use crate::raster::wkt::{read_wkt, to_wkt};
    let row = |code: Option<i64>, definition: &str, wkt2: &str| GpkgSrs {
        organization: code.map(|_| "EPSG".into()),
        code,
        definition: Some(definition.into()),
        definition_12_063: Some(wkt2.into()),
        epoch: None,
    };
    let read = |row: GpkgSrs| {
        let mut notes = crate::loss::Notes::new();
        let read = gpkg_reproject(100001, Some(row), &mut notes).unwrap();
        (read, notes)
    };
    let other = crate::raster::wkt::tests::bng_wkt1().replace(BNG_SHIFT, "TOWGS84[375,-111,431,0,0,0,0]");
    assert!(other.contains("TOWGS84[375,"), "{other}");
    let (r, notes) = read(row(Some(27700), &other, "PROJCRS["));
    assert_eq!(Ok(r.crs), read_wkt(&other).map(|r| r.0));
    assert!(matches!(r.crs, Crs::Custom(_)), "{:?}", r.crs);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("its coordinate system (srs_id 100001): its WKT2 definition can't be read (")
            && notes[0].ends_with("), so its WKT1 definition is used"),
        "{notes:?}"
    );
    // The same notice as without a code.
    assert_eq!(read(row(None, &other, "PROJCRS[")).1, notes);
    // And when the code is used: the WKT1 gives the code's own shift, or none, or there is none.
    let by_code = notes[0].as_str().replace("so its WKT1 definition is used", "so EPSG:27700 is used");
    let bng = crate::raster::wkt::tests::bng_wkt1();
    for wkt1 in [Some(bng.clone()), Some(bng.replace(&format!(",{BNG_SHIFT}"), "")), None] {
        let (r, used) = read(GpkgSrs { definition: wkt1, ..row(Some(27700), "", "PROJCRS[") });
        assert_eq!(r.crs, Crs::Epsg(27700));
        assert_eq!(used, [by_code.as_str()]);
    }
    // A WKT2 bound to a system whose shift to WGS 84 isn't known can't be read either. Its
    // transformation is passed over with it, which the notice says.
    let unknown = bound_crs(ED50_UTM31, NAD27_WKT2, &[-100.0, -100.0, -100.0]);
    let ed50 = to_wkt(Crs::Epsg(23031)).unwrap();
    let (r, notes) = read(row(Some(23031), &ed50, &unknown));
    assert_eq!(r.crs, Crs::Epsg(23031));
    assert_eq!(
        notes,
        [
            "its coordinate system (srs_id 100001): its WKT2 definition can't be read (the shift from NAD27 to WGS 84 isn't known), so EPSG:23031 is used"
        ]
    );
    // A WKT2 that is read, with another shift than the code's, says nothing of the WKT1.
    let bound = bound_crs(ED50_UTM31, WGS84_WKT2, &[-100.0, -100.0, -100.0]);
    let (r, notes) = read(row(Some(23031), &other, &bound));
    assert_eq!(Ok(r.crs), read_wkt(&bound).map(|r| r.0));
    assert!(notes.is_empty(), "{notes:?}");
    // Nor does one that leaves the code in use, whatever the WKT1 beside it.
    for wkt1 in [ed50.as_str(), "PROJCS["] {
        let (r, notes) = read(row(Some(23031), wkt1, ED50_UTM31));
        assert_eq!(r.crs, Crs::Epsg(23031));
        assert!(notes.is_empty(), "{notes:?}");
    }
}

/// A GeoPackage row whose only definition is a `BOUNDCRS` that can't be read with its
/// transformation (to a system whose shift to WGS 84 isn't known) is read by its code, and says
/// that the definition's shift is set aside (#1677). Without a code it is read as
/// longitude/latitude, said.
#[test]
fn a_geopackage_rows_unread_bound_definition_is_said_beside_its_code() {
    use crate::raster::wkt::tests::bound_crs;
    let row = |code: Option<i64>, definition: &str, wkt2: Option<&str>| GpkgSrs {
        organization: code.map(|_| "EPSG".into()),
        code,
        definition: Some(definition.into()),
        definition_12_063: wkt2.map(Into::into),
        epoch: None,
    };
    let read = |row: GpkgSrs| {
        let mut notes = crate::loss::Notes::new();
        let read = gpkg_reproject(100001, Some(row), &mut notes).unwrap();
        (read, notes)
    };
    let unknown = bound_crs(ED50_UTM31, NAD27_WKT2, &[-100.0, -100.0, -100.0]);
    let set_aside = "its coordinate system (srs_id 100001): the file's own shift to WGS 84 is set aside for EPSG:23031's, because the shift from NAD27 to WGS 84 isn't known";
    // As the WKT2 beside a `definition` that defines nothing, and as the `definition` itself.
    for (definition, wkt2) in [("undefined", Some(unknown.as_str())), (unknown.as_str(), None)] {
        let (r, notes) = read(row(Some(23031), definition, wkt2));
        assert_eq!(r.crs, Crs::Epsg(23031));
        assert_eq!(notes, [crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, set_aside)]);
        let (r, notes) = read(row(None, definition, wkt2));
        assert_eq!(r.crs, Crs::LonLat);
        assert_eq!(
            notes.texts().collect::<Vec<_>>(),
            [
                "its coordinate system (srs_id 100001) can't be read (the shift from NAD27 to WGS 84 isn't known); read as longitude/latitude"
            ]
        );
    }
    // A definition that can't be read and holds a transformation bound to no system gives no
    // shift to set aside: the code, said only as a definition that can't be read.
    let unbound = r#"COMPOUNDCRS["no horizontal part",ABRIDGEDTRANSFORMATION["t",PARAMETER["X-axis translation",375]]]"#;
    let (r, notes) = read(row(Some(23031), unbound, None));
    assert_eq!(r.crs, Crs::Epsg(23031));
    assert_eq!(
        notes,
        [
            "its coordinate system (srs_id 100001): its definition can't be read (the compound coordinate system has no horizontal part), so EPSG:23031 is used"
        ]
    );
}

/// A database layer's `crs` is read by its EPSG code. WKT whose system has one but binds it to WGS
/// 84 by a grid (ED50 / UTM zone 31N, by Spain's) says the grid isn't applied; a code, or the
/// system alone, says nothing; text without a code is refused, as before (#1678).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_database_crs_read_by_its_code_says_its_definitions_grid() {
    let said = "crs: the definition's NTv2 transformation to WGS 84 (SPED2ETV2.gsb) isn't applied; EPSG:23031's own shift to WGS 84 is used in its place, so positions may be off by the difference between the two";
    assert_eq!(
        given_epsg(&ed50_utm31_bound()).unwrap(),
        (23031, Some(crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, said)))
    );
    assert_eq!(given_epsg(ED50_UTM31).unwrap(), (23031, None));
    assert_eq!(given_epsg("EPSG:23031").unwrap(), (23031, None));
    // So does one whose own shift is set aside, as the code has none (#5426).
    let shifted = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563],TOWGS84[1,2,3,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4326"]]"#;
    let said = "crs: the definition's own shift to WGS 84 is set aside, as EPSG:4326 has none, as in PROJ";
    assert_eq!(
        given_epsg(shifted).unwrap(),
        (4326, Some(crate::loss::Note::loss(crate::loss::LossCode::ApproximatedTransformation, said)))
    );
    assert_eq!(given_epsg(&shifted.replace("1,2,3", "0,0,0")).unwrap(), (4326, None));
    for refused in [crate::raster::wkt::tests::BOUND_BY_A_GRID, "Mercator"] {
        let said = format!("'{refused}': give the coordinate system as an EPSG code (EPSG:4326)");
        assert_eq!(given_epsg(refused).unwrap_err().to_string(), said);
    }
    // The refusal reaches the user whole (a WKT's own brackets are another matter).
    let said = given_epsg("Mercator").unwrap_err().to_string();
    assert_eq!(crate::diagnostics::redact(&said), said);
}

#[test]
fn file_geodatabase_names() {
    assert!(is_gdb_name("/x/roads.gdb") && is_gdb_name("Roads.GDB/") && is_gdb_name(r"C:\x\roads.gdb\"));
    assert!(!is_gdb_name("roads.gdbtable") && !is_gdb_name("gdb") && !is_gdb_name("roads.shp"));
    // A file picked inside a geodatabase stands for the geodatabase.
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/a00000001.gdbtable")), Some(Path::new("/x/roads.gdb")));
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/gdb")), Some(Path::new("/x/roads.gdb")));
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/a0000000A.spx")), Some(Path::new("/x/roads.gdb")));
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/a00000004.CatItemsByType.atx")), Some(Path::new("/x/roads.gdb")));
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/timestamps")), Some(Path::new("/x/roads.gdb")));
    // A file named like a table, but of another kind, is itself.
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/a00000001.csv")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/a0000000b.bak")), None);
    // Other files kept in the folder are themselves.
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/readme.txt")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/export.csv")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/a1.gdbtable")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/x0000000a.gdbtable")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.gdb")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.gdb/")), None);
    assert_eq!(gdb_of(Path::new("/x/roads.shp")), None);
    assert_eq!(gdb_of(Path::new("a00000001.gdbtable")), None);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[expect(deprecated, reason = "the MySQL client builds with the process-wide provider, which is what this checks")]
fn tls_provider_builds_client_config() {
    tls_provider();
    let _ = rustls::ClientConfig::builder();
}

/// SQLite's upload copies never replace the original input in provenance, including later scans.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_provenance_excludes_temporary_copies() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("original.gpkg");
    write_gpkg(&path, true);
    let captured = crate::provenance::Capture::start();
    let bytes = crate::provenance::read(&path).unwrap();
    let upload = gpkg::GpkgUpload::new(&bytes).unwrap();
    assert!(upload.unsupported_table_counts().unwrap().is_empty());
    let source = upload.open(None).unwrap();
    assert!(!source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.is_empty());
    assert_eq!(captured.inputs().len(), 1);
    assert_eq!(captured.inputs()[0].path, path.display().to_string());
    assert!(captured.inputs()[0].sha256.is_some());
    drop(captured);
    let captured = crate::provenance::Capture::start();
    assert!(!source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.is_empty());
    let mut count = 0;
    source
        .visit_chunks(None, 1 << 20, &mut |features| {
            count += features.len();
            Ok(())
        })
        .unwrap();
    assert_eq!(count, points().len());
    assert!(captured.inputs().is_empty(), "in-memory inputs have no local path to observe");
}

/// A retained SQLite connection must not describe the replacement at its former path.
#[cfg(unix)]
#[test]
fn geopackage_provenance_skips_a_replaced_path() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("original.gpkg");
    write_gpkg(&path, true);
    let source = open_path(&path, None).unwrap();
    let captured = crate::provenance::Capture::start();
    source.read(&Request { extent: None, limit: 1, own: None }).unwrap();
    assert!(captured.inputs().iter().any(|i| i.path == path.display().to_string()));
    drop(captured);
    std::fs::rename(&path, folder.path().join("retained.gpkg")).unwrap();
    std::fs::write(&path, b"replacement").unwrap();
    let captured = crate::provenance::Capture::start();
    assert!(!source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.is_empty());
    assert!(captured.inputs().is_empty());
}

/// A GeoPackage reached through a linked folder is recorded at the path opened, as macOS's
/// temporary folder (`/var` → `/private/var`) is, its SQLite companions too; through a link to the
/// file itself, the companions are found where SQLite puts them, beside the target.
#[cfg(unix)]
#[test]
fn geopackage_provenance_keeps_a_linked_path() {
    let folder = tempfile::tempdir().unwrap();
    let real = folder.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let target = real.join("original.gpkg");
    write_gpkg(&target, true);
    std::fs::write(real.join("original.gpkg-wal"), b"wal").unwrap();
    let inputs = |path: &Path| {
        let source = open_path(path, None).unwrap();
        let captured = crate::provenance::Capture::start();
        assert!(!source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.is_empty());
        captured.inputs().into_iter().map(|i| i.path).collect::<Vec<String>>()
    };
    let resolved = std::fs::canonicalize(&target).unwrap();
    let link = folder.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let path = link.join("original.gpkg");
    let paths = inputs(&path);
    assert!(paths.contains(&path.display().to_string()), "{paths:?}");
    assert!(paths.contains(&format!("{}-wal", path.display())), "{paths:?}");
    assert!(!paths.iter().any(|p| p.starts_with(&resolved.display().to_string())), "{paths:?}");
    let alias = folder.path().join("alias.gpkg");
    std::os::unix::fs::symlink(&target, &alias).unwrap();
    let paths = inputs(&alias);
    assert!(paths.contains(&alias.display().to_string()), "{paths:?}");
    assert!(paths.contains(&format!("{}-wal", resolved.display())), "{paths:?}");
}

/// A retained conversion read after its original changed names the original as it was when the
/// conversion was opened, not as it is now; a DuckDB database's write-ahead log with it (#2639).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_conversion_names_its_original_as_it_was_when_opened() {
    use crate::provenance::{Capture, Fingerprint};
    let folder = tempfile::tempdir().unwrap();
    let original = folder.path().join("drawing.dwg");
    std::fs::write(&original, b"first").unwrap();
    let converted = folder.path().join("cache.fgb");
    write_fgb(&converted);
    let source = super::fgb::FgbSource::open_converted_path(&converted, "grid", &original, None).unwrap();
    let inputs = || {
        let captured = Capture::start();
        assert!(!source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.is_empty());
        captured.inputs()
    };
    let before = inputs();
    assert!(before.len() == 1 && before[0].size == Some(5) && before[0].path == original.display().to_string(), "{before:?}");
    std::fs::write(&original, b"changed since").unwrap();
    assert_eq!(inputs(), before, "the conversion holds the original as it was");
    // GeoParquet from a DuckDB database: the database and its log as they were.
    let db = folder.path().join("places.duckdb");
    std::fs::write(&db, b"db").unwrap();
    std::fs::write(folder.path().join("places.duckdb.wal"), b"wal").unwrap();
    let parquet = folder.path().join("cache.parquet");
    write_parquet(&parquet, true);
    let source = super::parquet::ParquetSource::open_converted_path(&parquet, "grid", Some(&db), None).unwrap();
    let inputs = || {
        let captured = Capture::start();
        assert!(!source.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.is_empty());
        captured.inputs()
    };
    let before: Vec<Fingerprint> = inputs();
    assert_eq!(before.len(), 2, "{before:?}");
    assert!(before.iter().any(|i| i.path.ends_with("places.duckdb.wal") && i.size == Some(3)), "{before:?}");
    assert!(!before.iter().any(|i| i.path.ends_with("cache.parquet")), "{before:?}");
    std::fs::write(folder.path().join("places.duckdb.wal"), b"more changes").unwrap();
    assert_eq!(inputs(), before);
}

/// 30 × 20 points over the world, named and numbered.
fn points() -> Vec<(Coord, String, i64)> {
    let mut v = Vec::new();
    for i in 0..30 {
        for j in 0..20 {
            let c = Coord::new(-174.0 + 12.0 * i as f64, -76.0 + 8.0 * j as f64);
            v.push((c, format!("p{i}_{j}"), (i * 20 + j) as i64));
        }
    }
    v
}

fn in_box(e: &Extent) -> usize {
    points().iter().filter(|(c, ..)| e.contains(*c)).count()
}

fn dir() -> PathBuf {
    let d = std::env::temp_dir().join(format!("rustgis-source-tests-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_parquet(path: &Path, covering: bool) {
    write_parquet_typed(path, covering, r#"["Point"]"#);
}

/// [`write_parquet`], with the `geo` metadata's `geometry_types` (a JSON list) given.
fn write_parquet_typed(path: &Path, covering: bool, types: &str) {
    use arrow_array::{BinaryArray, Float32Array, Int64Array, RecordBatch, StringArray, StructArray};
    use arrow_schema::{DataType, Field as AField, Schema};
    let pts = points();
    let wkbs: Vec<Vec<u8>> = pts.iter().map(|(c, ..)| wkb::encode(&Geometry::Point(*c))).collect();
    let bbox_fields = ["xmin", "ymin", "xmax", "ymax"].map(|n| Arc::new(AField::new(n, DataType::Float32, false)));
    let coord = |f: fn(&Coord) -> f64| Arc::new(Float32Array::from(pts.iter().map(|(c, ..)| f(c) as f32).collect::<Vec<_>>()));
    let bbox =
        StructArray::new(bbox_fields.iter().cloned().collect(), vec![coord(|c| c.x), coord(|c| c.y), coord(|c| c.x), coord(|c| c.y)], None);
    let mut fields = vec![
        AField::new("name", DataType::Utf8, false),
        AField::new("value", DataType::Int64, false),
        AField::new("geometry", DataType::Binary, false),
    ];
    let mut cols: Vec<arrow_array::ArrayRef> = vec![
        Arc::new(StringArray::from(pts.iter().map(|p| p.1.clone()).collect::<Vec<_>>())),
        Arc::new(Int64Array::from(pts.iter().map(|p| p.2).collect::<Vec<_>>())),
        Arc::new(BinaryArray::from(wkbs.iter().map(|w| w.as_slice()).collect::<Vec<_>>())),
    ];
    let geo = if covering {
        fields.push(AField::new("geometry_bbox", DataType::Struct(bbox_fields.iter().cloned().collect()), false));
        cols.push(Arc::new(bbox));
        format!(
            r#"{{"version":"1.1.0","primary_column":"geometry","columns":{{"geometry":{{"encoding":"WKB","geometry_types":{types},
            "covering":{{"bbox":{{"xmin":["geometry_bbox","xmin"],"ymin":["geometry_bbox","ymin"],"xmax":["geometry_bbox","xmax"],"ymax":["geometry_bbox","ymax"]}}}}}}}}}}"#
        )
    } else {
        format!(
            r#"{{"version":"1.0.0","primary_column":"geometry","columns":{{"geometry":{{"encoding":"WKB","geometry_types":{types}}}}}}}"#
        )
    };
    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema.clone(), cols).unwrap();
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_max_row_group_row_count(Some(50))
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut w = ::parquet::arrow::ArrowWriter::try_new(std::fs::File::create(path).unwrap(), schema, Some(props)).unwrap();
    w.write(&batch).unwrap();
    w.close().unwrap();
}

fn write_fgb(path: &Path) {
    use flatgeobuf::geozero::{ColumnValue, PropertyProcessor};
    use flatgeobuf::{ColumnType, FgbWriter, GeometryType as G};
    let mut w = FgbWriter::create("grid", G::Point).unwrap();
    w.add_column("name", ColumnType::String, |_, _| {});
    w.add_column("value", ColumnType::Long, |_, _| {});
    for (c, name, v) in points() {
        let g = flatgeobuf::geozero::wkb::Wkb(wkb::encode(&Geometry::Point(c)));
        w.add_feature_geom(g, |f| {
            f.property(0, "name", &ColumnValue::String(&name)).unwrap();
            f.property(1, "value", &ColumnValue::Long(v)).unwrap();
        })
        .unwrap();
    }
    w.write(std::fs::File::create(path).unwrap()).unwrap();
}

/// A GeoPackage of the points in Web Mercator, with an R-tree index (or without).
pub(super) fn write_gpkg(path: &Path, rtree: bool) {
    let _ = std::fs::remove_file(path);
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER, definition TEXT, description TEXT);
         INSERT INTO gpkg_spatial_ref_sys VALUES ('Web Mercator', 3857, 'EPSG', 3857, '', '');
         CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT, description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
         CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z TINYINT, m TINYINT);
         INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('grid \"q\"', 'features', 3857);
         INSERT INTO gpkg_geometry_columns VALUES ('grid \"q\"', 'geom', 'POINT', 3857, 0, 0);
         CREATE TABLE \"grid \"\"q\"\"\" (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom BLOB, name TEXT, value MEDIUMINT, ok BOOLEAN);",
    )
    .unwrap();
    if rtree {
        c.execute_batch("CREATE VIRTUAL TABLE \"rtree_grid \"\"q\"\"_geom\" USING rtree(id, minx, maxx, miny, maxy);").unwrap();
    }
    // One transaction: a commit per row is slow on Windows (minutes for the fixture).
    let tx = c.unchecked_transaction().unwrap();
    for (i, (p, name, v)) in points().into_iter().enumerate() {
        let m = lonlat_to_merc(p);
        // A header with an xy envelope, then WKB.
        let mut blob = b"GP\x00\x03".to_vec();
        blob.extend_from_slice(&3857i32.to_le_bytes());
        for x in [m.x, m.x, m.y, m.y] {
            blob.extend_from_slice(&x.to_le_bytes());
        }
        blob.extend(wkb::encode(&Geometry::Point(m)));
        let fid = i as i64 + 1;
        tx.execute("INSERT INTO \"grid \"\"q\"\"\" VALUES (?1, ?2, ?3, ?4, ?5)", rusqlite::params![fid, blob, name, v, v % 2]).unwrap();
        if rtree {
            tx.execute("INSERT INTO \"rtree_grid \"\"q\"\"_geom\" VALUES (?1, ?2, ?3, ?4, ?5)", rusqlite::params![fid, m.x, m.x, m.y, m.y])
                .unwrap();
        }
    }
    tx.commit().unwrap();
}

/// A read's features in longitude/latitude, from the system the source gives them in
/// ([`FeatureSource::coord_crs`]), for a test to say where they are.
fn in_lonlat(src: &dyn FeatureSource, mut batch: Batch) -> Batch {
    for f in &mut batch.features {
        f.geometry = lonlat_of(src, f.geometry.take());
    }
    batch
}

/// A geometry a source gave, in longitude/latitude ([`in_lonlat`]).
fn lonlat_of(src: &dyn FeatureSource, g: Option<Geometry>) -> Option<Geometry> {
    let to = src.coord_crs().to(Crs::LonLat).unwrap();
    g.map(|g| to.geometry(&g))
}

/// The same checks for every provider.
fn check(src: &dyn FeatureSource, expect_indexed: bool) {
    let info = src.info();
    assert_eq!(info.geometry_type, GeometryType::Point, "{}", info.format);
    assert_eq!(info.count, Some(600), "{}", info.format);
    assert_eq!(info.indexed, expect_indexed, "{}", info.format);
    assert!(info.fields.iter().any(|f| f.name == "name" && f.ty == FieldType::Text), "{:?}", info.fields);
    let vi = info.fields.iter().position(|f| f.name == "value").unwrap();
    assert_eq!(info.fields[vi].ty, FieldType::Integer);

    // Everything.
    let all = in_lonlat(src, src.read(&Request::all()).unwrap());
    assert_eq!(all.features.len(), 600, "{}", info.format);
    assert!(all.complete);
    let f = all.features.iter().find(|f| f.attrs.contains(&Value::Text("p3_4".into()))).unwrap();
    let c = match f.geometry {
        Some(Geometry::Point(c)) => c,
        _ => panic!("not a point"),
    };
    assert!((c.x - (-138.0)).abs() < 1e-4 && (c.y - (-44.0)).abs() < 1e-4, "{c:?} in {}", info.format);
    assert_eq!(f.attrs[vi], Value::Int(64));
    // Ids stay put between reads.
    let near =
        in_lonlat(src, src.read(&Request { extent: Some(Extent::new(-140.0, -46.0, -130.0, -40.0)), limit: 100, own: None }).unwrap());
    let g = near.features.iter().find(|g| g.attrs.contains(&Value::Text("p3_4".into()))).unwrap();
    assert_eq!(g.id, f.id, "{}", info.format);

    // An extent: exactly the points in it.
    let e = Extent::new(-60.0, -10.0, 40.0, 50.0);
    let got = in_lonlat(src, src.read(&Request { extent: Some(e), limit: 10_000, own: None }).unwrap());
    assert_eq!(got.features.len(), in_box(&e), "{}", info.format);
    assert!(got.complete);
    assert!(got.features.iter().all(|f| f.geometry.as_ref().is_some_and(|g| e.contains(g.extent().center()))));
    // Every feature keeps the id a whole read gives it.
    let id_of: std::collections::HashMap<String, u64> =
        all.features.iter().map(|f| (f.attrs[0].to_string() + &f.attrs[1].to_string(), f.id)).collect();
    for f in &got.features {
        assert_eq!(id_of.get(&(f.attrs[0].to_string() + &f.attrs[1].to_string())), Some(&f.id), "{}", info.format);
    }

    // A limit: a sample spread over the whole extent, not the first rows.
    let s = in_lonlat(src, src.read(&Request { extent: None, limit: 60, own: None }).unwrap());
    assert!(!s.complete);
    assert!(s.features.len() <= 60 && s.features.len() >= 50, "{} of {}", s.features.len(), info.format);
    let xs: Vec<f64> = s.features.iter().filter_map(|f| f.geometry.as_ref()).map(|g| g.extent().min_x).collect();
    assert!(xs.iter().any(|x| *x < -100.0) && xs.iter().any(|x| *x > 100.0), "{} sample isn't spread", info.format);
    assert!(s.matched >= 600);

    // An extent outside the data.
    let none = in_lonlat(src, src.read(&Request { extent: Some(Extent::new(-179.9, 80.0, -179.0, 84.0)), limit: 100, own: None }).unwrap());
    assert!(none.features.is_empty());

    // A whole read into a dataset.
    let (ds, report) = materialize(src).unwrap();
    assert_eq!(ds.features.len(), 600);
    assert!(report.messages.is_empty());
}

#[test]
fn materialize_refuses_oversized_and_incomplete_sources() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Source {
        info: SourceInfo,
        batch: Option<Batch>,
        read: AtomicBool,
    }
    impl FeatureSource for Source {
        fn info(&self) -> &SourceInfo {
            &self.info
        }

        fn read(&self, _: &Request) -> Result<Batch> {
            self.read.store(true, Ordering::Relaxed);
            self.batch.clone().ok_or_else(|| DataError::Format("read reached".into()))
        }
    }
    let mut src = Source {
        info: SourceInfo {
            name: "large".into(),
            format: "Test",
            geometry_type: GeometryType::None,
            fields: vec![],
            extent: Extent::EMPTY,
            count: Some(MAX_LIMIT as u64 + 1),
            crs: "EPSG:4326".into(),
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
            crs_block: None,
        },
        batch: None,
        read: AtomicBool::new(false),
    };
    let error = materialize(&src).unwrap_err().to_string();
    assert!(error.contains(&(MAX_LIMIT + 1).to_string()) && error.contains(&MAX_LIMIT.to_string()), "{error}");
    assert!(!src.read.load(Ordering::Relaxed), "an oversized source must be refused before reading");

    // Exactly the limit is allowed through to the provider; no huge allocation needed to check.
    src.info.count = Some(MAX_LIMIT as u64);
    assert!(materialize(&src).unwrap_err().to_string().contains("read reached"));
    assert!(src.read.load(Ordering::Relaxed));

    // Unknown or stale metadata must not allow an incomplete batch to become a dataset.
    for count in [None, Some(1)] {
        src.info.count = count;
        src.batch = Some(Batch { matched: MAX_LIMIT as u64 + 1, complete: false, ..Batch::default() });
        let error = materialize(&src).unwrap_err().to_string();
        assert!(error.contains(&(MAX_LIMIT + 1).to_string()) && error.contains(&MAX_LIMIT.to_string()), "{error}");
    }
    // Even an incomplete answer below the cap isn't a whole read.
    src.batch = Some(Batch { matched: 1, complete: false, ..Batch::default() });
    let error = materialize(&src).unwrap_err().to_string();
    assert!(error.contains("large") && error.contains(&MAX_LIMIT.to_string()), "{error}");

    // Unreadable rows reported by a complete scan still follow ReadReport's skip contract.
    src.batch = Some(Batch { matched: 1, complete: true, skipped: 1, ..Batch::default() });
    let (ds, report) = materialize(&src).unwrap();
    assert!(ds.features.is_empty());
    assert_eq!(report.skipped, 1);
}

#[test]
fn whole_read_budget_includes_padding_when_a_later_batch_widens() {
    struct Ragged(SourceInfo);
    impl FeatureSource for Ragged {
        fn info(&self) -> &SourceInfo {
            &self.0
        }
        fn read(&self, _: &Request) -> Result<Batch> {
            let mut features = Vec::new();
            let batch = self.visit_chunks(None, usize::MAX, &mut |chunk| {
                features.extend(chunk);
                Ok(())
            })?;
            Ok(Batch { features, ..batch })
        }
        fn visit_chunks(&self, _: Option<Extent>, _: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
            visit((0..16).map(|id| Feature::new(id, None, vec![])).collect())?;
            visit(vec![Feature::new(16, None, vec![Value::Null; 64])])?;
            Ok(Batch { matched: 17, complete: true, ..Batch::default() })
        }
    }
    let source = Ragged(SourceInfo {
        name: "ragged".into(),
        format: "Test",
        geometry_type: GeometryType::None,
        fields: vec![],
        extent: Extent::EMPTY,
        count: Some(17),
        crs: "EPSG:4326".into(),
        indexed: false,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    });
    assert!(
        matches!(read_chunks(&source, 4096, Some("padding exceeds the budget")), Err(DataError::Format(e)) if e == "padding exceeds the budget")
    );
    assert!(
        matches!(materialize_up_to(&source, 4096, "padding exceeds the budget"), Err(DataError::Format(e)) if e == "padding exceeds the budget")
    );
    let (_, read) = read_chunks(&source, 1 << 20, None).unwrap();
    assert_eq!((read.len(), read.width()), (17, 64));
    assert_eq!(read.value(0, 63), &Value::Null);
}

/// A chunk that finishes a part packed by the chunk before is refused when the packed text, held
/// while the part is decoded to take the new rows, would take the read past its budget.
#[test]
fn whole_read_budget_includes_the_packed_tail_a_chunk_decodes() {
    struct Texts(SourceInfo);
    fn chunk(from: u64) -> Vec<Feature> {
        (from..from + 100).map(|id| Feature::new(id, None, vec![Value::Text(format!("{id:010000}"))])).collect()
    }
    impl FeatureSource for Texts {
        fn info(&self) -> &SourceInfo {
            &self.0
        }
        fn read(&self, _: &Request) -> Result<Batch> {
            Ok(Batch { features: [chunk(0), chunk(100)].concat(), matched: 200, complete: true, ..Batch::default() })
        }
        fn visit_chunks(&self, _: Option<Extent>, _: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
            visit(chunk(0))?;
            visit(chunk(100))?;
            Ok(Batch { matched: 200, complete: true, ..Batch::default() })
        }
    }
    let source = Texts(SourceInfo {
        name: "texts".into(),
        format: "Test",
        geometry_type: GeometryType::None,
        fields: vec![Field::new("t", FieldType::Text)],
        extent: Extent::EMPTY,
        count: Some(200),
        crs: "EPSG:4326".into(),
        indexed: false,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    });
    // Exactly what the rows hold as read (a clone would trim their text's spare room): enough
    // without the first part's packed text, which leaves room to pack it.
    let (first, second) = (chunk(0), chunk(100));
    let values = first.iter().chain(&second).map(|f| chunk_memory::feature_bytes(f) + size_of::<Feature>()).sum::<usize>() as u64;
    let error = read_chunks(&source, values, None).unwrap_err().to_string();
    assert!(error.contains("Clip or filter it first"), "{error}");
    // The refused chunk holds the last rows: every row is in hand, so nothing is judged from a part.
    assert!(!error.contains(" judged from the first "), "{error}");
    let (_, read) = read_chunks(&source, values + (2 << 20), None).unwrap();
    assert_eq!(read.to_rows(), [first, second].concat());
}

/// A chunk whose row brings the first heights to an unfinished part is refused when padding the
/// vertices already there, and moving them to a larger buffer, would take the read past its budget.
#[test]
fn whole_read_budget_includes_the_heights_a_chunk_pads() {
    struct Lines(SourceInfo);
    fn flat(id: u64) -> Feature {
        let line = Geometry::Line(vec![(0..500).map(|j| Coord::new(f64::from(j), id as f64)).collect()]);
        Feature::new(id, Some(line), vec![])
    }
    fn tall() -> Feature {
        let line = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]);
        let zm = crate::Zm::new(Some(vec![1.0, 2.0]), None).unwrap();
        Feature::with_shape(100, Some(crate::Shape::with_zm(line, zm).unwrap()), vec![])
    }
    impl FeatureSource for Lines {
        fn info(&self) -> &SourceInfo {
            &self.0
        }
        fn read(&self, _: &Request) -> Result<Batch> {
            Err(DataError::Format("not read".into()))
        }
        fn visit_chunks(&self, _: Option<Extent>, _: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
            for from in (0..100).step_by(10) {
                visit((from..from + 10).map(flat).collect())?;
            }
            visit(vec![tall()])?;
            Ok(Batch { matched: 101, complete: true, ..Batch::default() })
        }
    }
    let source = Lines(SourceInfo {
        name: "lines".into(),
        format: "Test",
        geometry_type: GeometryType::Polyline,
        fields: vec![],
        extent: Extent::EMPTY,
        count: Some(101),
        crs: "EPSG:4326".into(),
        indexed: false,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    });
    // The vertices read take 800,000 bytes. The last chunk makes 400,000 of heights for them while
    // they are moved: 2,000,000 in all, where the chunks before never need more than 1,650,000.
    let error = read_chunks(&source, 1_800_000, None).unwrap_err().to_string();
    assert!(error.contains("Clip or filter it first"), "{error}");
    let (_, read) = read_chunks(&source, 2_050_000, None).unwrap();
    assert_eq!(read.len(), 101);
    assert!(read.held_bytes() > 1_200_000 && read.held_bytes() <= 2_050_000, "{}", read.held_bytes());
}

/// A whole read of a source that can be read a chunk at a time holds what one read gives, and is
/// refused once its features outgrow the memory budget (#1111).
#[test]
fn whole_reads_by_chunk_stay_within_the_memory_budget() {
    let d = dir().join("budget");
    std::fs::create_dir_all(&d).unwrap();
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for i in 0..200 {
        let x = f64::from(i) * 0.01;
        ds.push_next(Some(Geometry::Line(vec![vec![Coord::new(x, 1.0), Coord::new(x, 2.0)]])), vec![Value::Text(format!("line {i}"))]);
    }
    for ext in ["gpkg", "fgb", "parquet", "shp"] {
        let p = d.join(format!("lines.{ext}"));
        let _ = std::fs::remove_file(&p);
        crate::io::write_path(&ds, &p).unwrap();
        let src = open_path(&p, None).unwrap();
        assert!(src.visits_chunks(), "{ext}");
        let once = src.read(&Request::all()).unwrap().features;
        let (whole, report) = materialize(src.as_ref()).unwrap();
        assert_eq!(whole.features.to_vec(), once, "{ext}");
        assert_eq!(report.skipped, 0, "{ext}");
        let half = chunk_memory::features_bytes(&once) as u64 / 2;
        let error = read_chunks(src.as_ref(), half, None).unwrap_err().to_string();
        assert!(error.contains("Clip or filter it first"), "{ext}: {error}");
    }
}

/// A whole read refused for its budget says what reading it whole needs (#4678 B7): at least what
/// its rows' count holds, refused before they are read, and about what the rows read held, scaled
/// to all of them, refused partway (at least what was asked for, refused before any row was taken).
#[test]
fn a_refused_whole_read_says_what_it_needs() {
    let d = dir().join("need");
    std::fs::create_dir_all(&d).unwrap();
    let n = 20_000;
    let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for i in 0..n {
        let x = f64::from(i) * 0.01;
        ds.push_next(Some(Geometry::Line(vec![vec![Coord::new(x, 1.0), Coord::new(x, 2.0)]])), vec![Value::Text(format!("line {i}"))]);
    }
    let rows = (n as u64) * size_of::<Feature>() as u64;
    for (ext, partway) in [("gpkg", true), ("fgb", true), ("parquet", false), ("shp", false)] {
        let p = d.join(format!("lines.{ext}"));
        let _ = std::fs::remove_file(&p);
        crate::io::write_path(&ds, &p).unwrap();
        let src = open_path(&p, None).unwrap();
        let error = read_chunks(src.as_ref(), rows - 1, None).unwrap_err().to_string();
        assert!(error.ends_with(&format!(" Read whole, it needs at least {} MiB.", rows.div_ceil(1 << 20))), "{ext}: {error}");
        // Refused partway: about what the rows read held, scaled to all; refused as it read the
        // first rows (a GeoParquet's one row group or Shapefile's read buffers), at least what
        // that asked for.
        let error = read_chunks(src.as_ref(), rows, None).unwrap_err().to_string();
        assert!(error.contains("Clip or filter it first"), "{ext}: {error}");
        if partway {
            assert!(error.contains(" Read whole, it needs about ") && error.ends_with("% read."), "{ext}: {error}");
        } else {
            assert!(error.contains(" Read whole, it needs at least "), "{ext}: {error}");
        }
    }
    // Nothing more is said where nothing of it was read, or all of it.
    let refused = || DataError::Format("refused".into());
    for need in [
        Need::Judged { held: 1 << 20, fixed: 0, read: 0, of: 10 },
        Need::Judged { held: 1 << 20, fixed: 0, read: 10, of: 10 },
        Need::Judged { held: 0, fixed: 2 << 20, read: 1, of: 10 },
    ] {
        assert_eq!(needing(refused(), need).to_string(), refused().to_string(), "{need:?}");
    }
    // One refused with all of it read isn't said, but is known.
    assert_eq!(Need::Judged { held: 5, fixed: 2, read: 4, of: 4 }.bytes(), Some(7));
    assert_eq!(Need::Judged { held: 0, fixed: 2, read: 0, of: 4 }.bytes(), None);
    let said = needing(refused(), Need::Judged { held: 3 << 20, fixed: 0, read: 1, of: 4 }).to_string();
    assert!(said.ends_with("refused Read whole, it needs about 12 MiB, judged from the first 25% read."), "{said}");
    let with_fixed = needing(refused(), Need::Judged { held: 3 << 20, fixed: 2 << 20, read: 1, of: 4 }).to_string();
    assert!(with_fixed.ends_with("refused Read whole, it needs about 14 MiB, judged from the first 25% read."), "{with_fixed}");
}

/// A workspace refusal partway through a read scales only what the rows held (never the budget),
/// falling back to "at least" when transient workspace dominates; a recovered workspace probe
/// never leaks its abandoned bound into a later refusal or unrelated error.
#[test]
fn workspace_refusal_uses_held_bytes_and_drops_recovered_probes() {
    #[derive(Clone, Copy)]
    enum Scenario {
        /// 100 of 1000 rows held (~1 MiB); transient 40 MiB workspace trips a 32 MiB budget.
        /// Scaled rows (~10 MiB) < budget, so it must say "at least" (not 32 MiB * 10 = 320 MiB).
        TransientDominates,
        /// 100 of 1000 rows held (~4 MiB); transient 30 MiB workspace trips a 32 MiB budget.
        /// Scaled rows (~40 MiB) > asked (34 MiB), so it says "about ~40 MiB" (not 320 MiB).
        RowsDominate,
        /// A probe check_workspace(50 MiB) fails and recovers, then row 0 fails push on budget:
        /// the abandoned 50 MiB probe must not be reported.
        RecoveredProbeThenPushFail,
        /// A probe check_workspace(50 MiB) fails and recovers, then an unrelated format error
        /// occurs: no "Read whole, it needs" suffix may be attached.
        RecoveredProbeThenOtherError,
    }
    struct ProbeSource {
        info: SourceInfo,
        scenario: Scenario,
    }
    impl FeatureSource for ProbeSource {
        fn info(&self) -> &SourceInfo {
            &self.info
        }
        fn read(&self, _: &Request) -> Result<Batch> {
            Ok(Batch::default())
        }
        fn visit_whole_rows(
            &self,
            check_workspace: &dyn Fn(usize) -> Result<()>,
            visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
        ) -> Option<Result<Batch>> {
            Some((|| {
                match self.scenario {
                    Scenario::TransientDominates => {
                        let text = "x".repeat(8 << 10);
                        for i in 0..100u64 {
                            visit(Feature::new(i + 1, Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text(text.clone())]), 0)?;
                        }
                        check_workspace(40 << 20)?;
                    }
                    Scenario::RowsDominate => {
                        let text = "x".repeat(40 << 10);
                        for i in 0..100u64 {
                            visit(Feature::new(i + 1, Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text(text.clone())]), 0)?;
                        }
                        check_workspace(30 << 20)?;
                    }
                    Scenario::RecoveredProbeThenPushFail => {
                        assert!(check_workspace(50 << 20).is_err());
                        check_workspace(1 << 20)?;
                        visit(
                            Feature::new(1, Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".repeat(1 << 20))]),
                            32 << 20,
                        )?;
                    }
                    Scenario::RecoveredProbeThenOtherError => {
                        assert!(check_workspace(50 << 20).is_err());
                        return Err(DataError::Format("corrupt source".into()));
                    }
                }
                Ok(Batch::default())
            })())
        }
    }
    let info = SourceInfo {
        name: "probe".into(),
        format: "Probe",
        geometry_type: GeometryType::Point,
        fields: vec![Field::new("t", FieldType::Text)],
        extent: Extent::EMPTY,
        count: Some(1000),
        crs: String::new(),
        indexed: false,
        notes: crate::loss::Notes::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let budget = 32u64 << 20;

    let err = read_chunks(&ProbeSource { info: info.clone(), scenario: Scenario::TransientDominates }, budget, Some("over"))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Read whole, it needs at least 41 MiB.") || err.contains("Read whole, it needs at least 42 MiB."), "{err}");
    assert!(!err.contains("about "), "{err}");

    let err =
        read_chunks(&ProbeSource { info: info.clone(), scenario: Scenario::RowsDominate }, budget, Some("over")).unwrap_err().to_string();
    assert!(err.contains("Read whole, it needs about ") && err.ends_with("judged from the first 10% read."), "{err}");
    // Held was ~4 MiB (scaled ~40 MiB), nowhere near budget * 10 = 320 MiB.
    let mib: u64 =
        err.split("Read whole, it needs about ").nth(1).and_then(|s| s.split(" MiB").next()).and_then(|n| n.parse().ok()).unwrap();
    assert!((35..=60).contains(&mib), "expected ~40 MiB, got {mib}: {err}");

    let err = read_chunks(&ProbeSource { info: info.clone(), scenario: Scenario::RecoveredProbeThenPushFail }, budget, Some("over"))
        .unwrap_err()
        .to_string();
    assert_eq!(err, DataError::Format("over".into()).to_string(), "{err}");

    let err =
        read_chunks(&ProbeSource { info, scenario: Scenario::RecoveredProbeThenOtherError }, budget, Some("over")).unwrap_err().to_string();
    assert_eq!(err, DataError::Format("corrupt source".into()).to_string(), "{err}");
}

/// A source as its provider answers, counting its whole reads and the features it walks.
struct Counted {
    inner: Box<dyn FeatureSource>,
    reads: std::sync::atomic::AtomicUsize,
    walked: std::sync::atomic::AtomicUsize,
}

impl Counted {
    /// `inner`, nothing read yet.
    fn new(inner: Box<dyn FeatureSource>) -> Counted {
        Counted { inner, reads: Default::default(), walked: Default::default() }
    }
}

impl FeatureSource for Counted {
    fn info(&self) -> &SourceInfo {
        self.inner.info()
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.read(req)
    }

    fn visits_chunks(&self) -> bool {
        self.inner.visits_chunks()
    }

    fn visits_extent_chunks(&self) -> bool {
        self.inner.visits_extent_chunks()
    }

    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        self.inner.visit_chunks(extent, bytes, &mut |chunk| {
            self.walked.fetch_add(chunk.len(), std::sync::atomic::Ordering::Relaxed);
            visit(chunk)
        })
    }

    fn remote(&self) -> Option<Arc<remote::Remote>> {
        self.inner.remote()
    }
}

/// A budgeted read of a GeoJSON read in place, whose few features hold large geometries its count
/// says nothing of, is refused as it is walked: it is never read at once, nor walked to its end.
/// Within the budget it gives what one read gives.
#[test]
fn a_budgeted_read_of_a_geojson_stops_before_all_its_geometry_is_held() {
    use std::sync::atomic::Ordering::Relaxed;
    const FEATURES: usize = 12;
    // 960 kB of coordinates a feature: more than a chunk in all.
    let line = vec!["[1,2]"; 60_000].join(",");
    let feature = format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"LineString","coordinates":[{line}]}}}}"#);
    let p = dir().join("budget-lines.geojson");
    std::fs::write(&p, format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, vec![feature; FEATURES].join(","))).unwrap();
    let src = Counted::new(open_path(&p, None).unwrap());
    assert_eq!(src.info().count, Some(FEATURES as u64));
    let error = materialize_up_to(&src, 1 << 20, "over the budget").unwrap_err().to_string();
    assert!(error.contains("over the budget"), "{error}");
    assert_eq!(src.reads.load(Relaxed), 0, "refused without a read of the whole source");
    let walked = src.walked.load(Relaxed);
    assert!(walked > 0 && walked < FEATURES, "{walked} features walked");

    let (ds, report) = materialize_up_to(&src, MAX_READ_BYTES, "over the budget").unwrap();
    assert_eq!(ds.features.to_vec(), src.inner.read(&Request::all()).unwrap().features);
    assert_eq!(report.skipped, 0);
    assert!(report.messages.is_empty(), "{:?}", report.messages);
}

#[test]
fn linked_geojson_budget_counts_the_decoded_tree_beside_serialized_properties() {
    let nested = format!(r#"["{}"]"#, "x".repeat(768 << 10));
    let feature = format!(r#"{{"type":"Feature","geometry":null,"properties":{{"nested":{nested}}}}}"#);
    let path = dir().join("budget-nested.geojson");
    std::fs::write(&path, format!(r#"{{"type":"FeatureCollection","features":[{feature}]}}"#)).unwrap();
    let source = open_path(&path, None).unwrap();
    // The file buffer, feature text and output string fit, but the decoded JSON tree also
    // holds the nested string until the property has been serialized into the output row.
    let kept_bytes = (1 << 20) + feature.len() + nested.len();
    let budget = kept_bytes as u64 + (128 << 10);
    assert!(matches!(
        materialize_up_to(source.as_ref(), budget, "over the budget"),
        Err(DataError::Format(e)) if e.starts_with("over the budget Read whole, it needs ")
    ));
    let (ds, report) = materialize_up_to(source.as_ref(), budget + (1 << 20), "over the budget").unwrap();
    assert_eq!(ds.features.value(0, 0), &Value::Text(nested));
    assert!(report.messages.is_empty());
}

#[test]
fn geojson_review_boundary_releases_oversized_linked_record_text() {
    let metadata = "m".repeat(1280 << 10);
    let nested = format!(r#"["{}"]"#, "x".repeat(768 << 10));
    let path = dir().join("budget-buffer.geojson");
    std::fs::write(
        &path,
        format!(
            r#"{{"type":"FeatureCollection","features":[{{"geometry":null,"foreign":"{metadata}"}},{{"geometry":null,"properties":{{"nested":{nested}}}}}]}}"#
        ),
    )
    .unwrap();
    let source = open_path(&path, None).unwrap();
    // Both rows fit on their own. The larger raw buffer and the second row's decoded
    // and serialized text together exceed the budget.
    let budget = (3 << 20) + (640 << 10);
    let (ds, _) = materialize_up_to(source.as_ref(), budget, "over the budget").unwrap();
    assert_eq!(ds.features.len(), 2);
    assert_eq!(ds.features.value(1, 0), &Value::Text(nested));
}

/// A file read by its web address can only be read at once, and its count doesn't say what its
/// geometry and text decode to: a budgeted read refuses it, even with its bytes already fetched.
#[test]
fn a_budgeted_read_refuses_a_file_by_its_web_address_before_reading_it() {
    for (url, parquet) in [("https://test.example/budget.fgb", false), ("https://test.example/budget.geoparquet", true)] {
        remote::testing::serve(url, big(4, parquet));
        // Fetched whole, as a view of its whole extent leaves it: a read now needs nothing more.
        let view: Arc<dyn FeatureSource> = Arc::from(open_url_blocking(url).unwrap());
        assert!(read_blocking(&view, &Request::all()).unwrap().complete, "{url}");
        let src = Counted::new(open_url_blocking(url).unwrap());
        assert!(src.inner.read(&Request::all()).unwrap().complete, "{url}");
        let error = materialize_up_to(&src, MAX_READ_BYTES, "over the budget").unwrap_err().to_string();
        assert!(error.contains("by its web address") && error.contains("download"), "{url}: {error}");
        assert_eq!(src.reads.load(std::sync::atomic::Ordering::Relaxed), 0, "{url}");
    }
}

/// A GeoParquet column in another body's system (PROJJSON, as PROJ writes IAU_2015) is read as
/// its longitude/latitude with a notice, refused when its coordinates are projected or count west,
/// and an EPSG one says nothing of bodies.
#[test]
fn geoparquet_planetary_systems_are_said_or_refused() {
    let d = dir().join("parquet-planetary");
    std::fs::create_dir_all(&d).unwrap();
    let body = |m: &String| m.contains("belongs to another body than the Earth");
    let mars = |kind: &str, code: u32, lon: &str| {
        format!(
            r#"["Point"],"crs":{{"type":"{kind}","name":"Mars (2015)","datum":{{"type":"GeodeticReferenceFrame","name":"Mars (2015) - Sphere","ellipsoid":{{"name":"Mars (2015) - Sphere","radius":3396190}}}},"coordinate_system":{{"subtype":"ellipsoidal","axis":[{{"name":"Geodetic latitude","direction":"north","unit":"degree"}},{{"name":"Geodetic longitude","direction":"{lon}","unit":"degree"}}]}},"id":{{"authority":"IAU","version":2015,"code":{code}}}}}"#
        )
    };
    let p = d.join("mars.parquet");
    write_parquet_typed(&p, false, &mars("GeographicCRS", 49900, "east"));
    let src = open_path(&p, None).unwrap();
    assert_eq!(src.info().notes.iter().filter(|m| body(&m.text)).count(), 1, "{:?}", src.info().notes);
    assert!(!src.info().notes.iter().any(|m| m.contains("no EPSG code")), "{:?}", src.info().notes);
    let (ds, _) = materialize(src.as_ref()).unwrap();
    assert_eq!(
        ds.features.iter().filter_map(|f| f.geometry.as_ref()?.label_point()).collect::<Vec<_>>(),
        points().iter().map(|p| p.0).collect::<Vec<_>>()
    );
    // The definition goes before the code: a projected or mirrored one under a planetocentric
    // code is refused too.
    for (kind, code, lon, why) in [
        ("ProjectedCRS", 49910, "east", "metres"),
        ("GeographicCRS", 49901, "west", "west"),
        ("ProjectedCRS", 49900, "east", "metres"),
        ("GeographicCRS", 49900, "west", "west"),
    ] {
        write_parquet_typed(&p, false, &mars(kind, code, lon));
        let e = open_path(&p, None).err().unwrap().to_string();
        assert!(e.contains("belongs to another body than the Earth") && e.contains(why), "{kind} {code} {lon}: {e}");
    }
    let no_id = |s: String| s.replace(r#","id":{"authority":"IAU","version":2015,"code":49900}"#, "");
    // Latitudes counted south, by code or by ellipsoid.
    for crs in [mars("GeographicCRS", 49900, "east"), no_id(mars("GeographicCRS", 49900, "east"))] {
        write_parquet_typed(&p, false, &crs.replace(r#""direction":"north""#, r#""direction":"south""#));
        let e = open_path(&p, None).err().unwrap().to_string();
        assert!(e.contains("belongs to another body than the Earth") && e.contains("south"), "{e}");
    }
    // By its ellipsoid alone (no IAU code): said by the ellipsoid, not by a code it hasn't; and an
    // Earth one.
    write_parquet_typed(&p, false, &no_id(mars("GeographicCRS", 49900, "east")));
    let notes = open_path(&p, None).unwrap().info().notes.clone();
    let said: Vec<&crate::loss::Note> = notes.iter().filter(|m| body(&m.text)).collect();
    assert_eq!(said.len(), 1, "{notes:?}");
    assert!(said[0].contains("as only its ellipsoid says") && !said[0].contains("code"), "{said:?}");
    write_parquet_typed(&p, false, r#"["Point"],"crs":{"type":"GeographicCRS","name":"WGS 84","id":{"authority":"EPSG","code":4326}}"#);
    assert!(open_path(&p, None).unwrap().info().notes.is_empty());

    // Its coordinate system's own axes, by code or by ellipsoid: geocentric X/Y/Z, and
    // longitude/latitude in another unit than degrees, would be read as degrees, so are refused.
    let axes = |kind: &str, id: &str, cs: &str| {
        format!(
            r#"["Point"],"crs":{{"type":"{kind}","name":"Mars (2015)","datum":{{"type":"GeodeticReferenceFrame","name":"Mars (2015) - Sphere","ellipsoid":{{"name":"Mars (2015) - Sphere","radius":3396190}}}},"coordinate_system":{cs}{id}}}"#
        )
    };
    const IAU: &str = r#","id":{"authority":"IAU","version":2015,"code":49900}"#;
    let lonlat = |lat: &str, lon: &str| {
        format!(
            r#"{{"subtype":"ellipsoidal","axis":[{{"name":"Geodetic latitude","abbreviation":"Lat","direction":"north","unit":{lat}}},{{"name":"Geodetic longitude","abbreviation":"Lon","direction":"east","unit":{lon}}}]}}"#
        )
    };
    let xyz = r#"{"subtype":"Cartesian","axis":[{"name":"Geocentric X","abbreviation":"X","direction":"geocentricX","unit":"metre"},{"name":"Geocentric Y","abbreviation":"Y","direction":"geocentricY","unit":"metre"},{"name":"Geocentric Z","abbreviation":"Z","direction":"geocentricZ","unit":"metre"}]}"#;
    let grad = r#"{"type":"AngularUnit","name":"grad","conversion_factor":0.015707963267949}"#;
    let degree = r#"{"type":"AngularUnit","name":"degree","conversion_factor":0.0174532925199433}"#;
    for id in ["", IAU] {
        for (kind, cs, why) in [
            ("GeodeticCRS", xyz.to_string(), "geocentric X/Y/Z"),
            ("GeographicCRS", lonlat(r#""radian""#, r#""radian""#), "in radian, not degrees"),
            ("GeographicCRS", lonlat(r#""degree""#, grad), "in grad, not degrees"),
        ] {
            write_parquet_typed(&p, false, &axes(kind, id, &cs));
            let e = open_path(&p, None).err().unwrap().to_string();
            assert!(e.contains("belongs to another body than the Earth") && e.contains(why), "{kind} {id}: {e}");
            let bytes = std::fs::read(&p).unwrap();
            assert!(open_bytes("mars.parquet", bytes, None).err().unwrap().to_string().contains(why), "{kind} {id}");
        }
        // Degrees, by name or by factor; a geodetic system on ellipsoidal or spherical axes; and an
        // ellipsoidal height in metres: read, with the notice.
        let height = lonlat(r#""degree""#, r#""degree""#)
            .replace("]}", r#",{"name":"Ellipsoidal height","abbreviation":"h","direction":"up","unit":"metre"}]}"#);
        for (kind, cs) in [
            ("GeodeticCRS", lonlat(r#""degree""#, r#""degree""#)),
            ("GeodeticCRS", lonlat(r#""degree""#, r#""degree""#).replace("ellipsoidal", "spherical")),
            ("GeographicCRS", lonlat(degree, r#"{"name":"degree"}"#)),
            ("GeographicCRS", lonlat(r#""Degree""#, r#""deg""#)),
            ("GeographicCRS", height),
        ] {
            write_parquet_typed(&p, false, &axes(kind, id, &cs));
            let src = open_path(&p, None).unwrap_or_else(|e| panic!("{kind} {cs} {id}: {e}"));
            assert_eq!(src.info().notes.iter().filter(|m| body(&m.text)).count(), 1, "{kind} {cs} {id}: {:?}", src.info().notes);
            let (ds, _) = materialize(src.as_ref()).unwrap();
            assert_eq!(ds.features.len(), points().len());
        }
    }
    // An Earth system, in radians or as X/Y/Z, says nothing of bodies (it is read as before).
    for cs in [lonlat(r#""radian""#, r#""radian""#), xyz.to_string()] {
        write_parquet_typed(&p, false, &axes("GeographicCRS", "", &cs).replace("3396190", "6378137"));
        let notes = open_path(&p, None).unwrap().info().notes.clone();
        assert!(!notes.iter().any(|m| body(&m.text)), "{notes:?}");
    }
}

#[test]
fn geoparquet_with_and_without_a_covering() {
    let d = dir();
    let p = d.join("grid.parquet");
    write_parquet(&p, true);
    let src = open_path(&p, None).unwrap();
    check(src.as_ref(), true);
    // The covering's row-group statistics give the extent.
    assert!(src.info().extent.min_x <= -174.0 && src.info().extent.max_x >= 174.0);
    let bytes = std::fs::read(&p).unwrap();
    check(open_bytes("grid.parquet", bytes, None).unwrap().as_ref(), true);

    let p2 = d.join("plain.parquet");
    write_parquet(&p2, false);
    check(open_path(&p2, None).unwrap().as_ref(), false);
}

/// Rewrites a valid file's footer, preserving its pages and schema.
fn parquet_with_bad_chunk(original: &[u8], column: usize, kind: usize) -> Vec<u8> {
    use ::parquet::file::reader::{FileReader, SerializedFileReader};
    let reader = SerializedFileReader::new(bytes::Bytes::copy_from_slice(original)).unwrap();
    let md = reader.metadata().clone();
    let mut groups = md.row_groups().to_vec();
    let mut cols = groups[0].columns().to_vec();
    let data = cols[column].data_page_offset();
    let builder = cols[column].clone().into_builder();
    cols[column] = match kind {
        0 => builder.set_dictionary_page_offset(Some(-1)),
        1 => builder.set_dictionary_page_offset(None).set_data_page_offset(-1),
        2 => builder.set_total_compressed_size(-1),
        3 => builder.set_dictionary_page_offset(Some(data + 1)),
        _ => builder.set_dictionary_page_offset(None).set_data_page_offset(i64::MAX).set_total_compressed_size(1),
    }
    .build()
    .unwrap();
    groups[0] = groups[0].clone().into_builder().set_column_metadata(cols).build().unwrap();
    let md = md.into_builder().set_row_groups(groups).build();
    let end = original.len() - 8;
    let len = u32::from_le_bytes(original[end..end + 4].try_into().unwrap()) as usize;
    let mut bytes = original[..end - len].to_vec();
    ::parquet::file::metadata::ParquetMetaDataWriter::new(&mut bytes, &md).finish().unwrap();
    bytes
}

#[test]
fn geoparquet_refuses_invalid_column_ranges() {
    let path = dir().join("bad-chunk.parquet");
    write_parquet(&path, true);
    let original = std::fs::read(&path).unwrap();
    // Attribute, geometry and bbox columns all pass through the same metadata check.
    for col in [0, 2, 3] {
        for kind in 0..5 {
            let bytes = parquet_with_bad_chunk(&original, col, kind);
            let error = open_bytes("bad.parquet", bytes.clone(), None).err().unwrap().to_string();
            // `parquet` refuses a negative offset or size itself; RustGIS refuses the other bad ranges.
            let said = if kind < 3 { "must not be negative" } else { "column chunk" };
            assert!(error.contains(said), "{col}/{kind}: {error}");
            assert!(crate::io::read_layers("bad.parquet", &bytes).is_err());
            std::fs::write(&path, &bytes).unwrap();
            assert!(matches!(open_path(&path, None), Err(DataError::Format(_))));
            let url = format!("https://test.example/bad-chunk-{col}-{kind}.parquet");
            remote::testing::serve(&url, bytes);
            assert!(matches!(open_url_blocking(&url), Err(DataError::Format(_))));
        }
    }
}

/// A dictionary page whose header says it holds two billion values is refused before the `parquet`
/// crate makes room for them (64 GB for a binary column; fuzzing, #1498). The page patched is the
/// file's last column chunk, so no other chunk moves.
#[test]
fn geoparquet_refuses_dictionary_counts_its_page_cannot_hold() {
    use ::parquet::file::reader::{FileReader, SerializedFileReader};
    let path = dir().join("dictionary-count.parquet");
    write_parquet(&path, false);
    let original = std::fs::read(&path).unwrap();
    assert!(crate::io::read_layers("x.parquet", &original).is_ok());
    let md = SerializedFileReader::new(bytes::Bytes::copy_from_slice(&original)).unwrap().metadata().clone();
    let mut groups = md.row_groups().to_vec();
    let last = groups.len() - 1;
    let mut cols = groups[last].columns().to_vec();
    let geometry = cols.len() - 1;
    let start = cols[geometry].dictionary_page_offset().unwrap() as usize;
    // In the page header, the dictionary page header (field 7, a struct) and its first field, the
    // count (an i32 varint).
    let at = start + original[start..].windows(2).position(|w| w == [0x4c, 0x15]).unwrap() + 2;
    let end = at + original[at..].iter().position(|b| b & 0x80 == 0).unwrap() + 1;
    let count = [0x80, 0xd0, 0xac, 0xf3, 0x0e]; // zigzag(2_000_000_000)
    let grown = (count.len() - (end - at)) as i64;
    let mut bytes = [&original[..at], &count, &original[end..start + cols[geometry].compressed_size() as usize]].concat();
    let size = cols[geometry].compressed_size() + grown;
    cols[geometry] = cols[geometry].clone().into_builder().set_total_compressed_size(size).build().unwrap();
    groups[last] = groups[last].clone().into_builder().set_column_metadata(cols).build().unwrap();
    let md = md.into_builder().set_row_groups(groups).build();
    ::parquet::file::metadata::ParquetMetaDataWriter::new(&mut bytes, &md).finish().unwrap();
    let error = crate::io::read_layers("x.parquet", &bytes).err().unwrap().to_string();
    // The refusal names the column, so a file of several is told apart.
    assert!(error.contains("column geometry: a dictionary page says it holds 2000000000 values"), "{error}");
}

#[test]
fn flatgeobuf_refuses_feature_sizes_before_allocating() {
    let path = dir().join("bad-feature-size.fgb");
    write_fgb(&path);
    let original = std::fs::read(&path).unwrap();
    let h = flatgeobuf::size_prefixed_root_as_header(&original[8..]).unwrap();
    let index = flatgeobuf::packed_r_tree::PackedRTree::index_size(h.features_count() as usize, h.index_node_size());
    let start = 12 + u32::from_le_bytes(original[8..12].try_into().unwrap()) as usize + index;
    // Both the first prefix (read by selection) and a later prefix (read by next()).
    let second = start + 4 + u32::from_le_bytes(original[start..start + 4].try_into().unwrap()) as usize;
    for (which, offset) in [start, second].into_iter().enumerate() {
        let mut bytes = original.clone();
        bytes[offset..offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&path, &original).unwrap();
        let src = open_path(&path, None).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        for extent in [None, Some(Extent::WORLD_LONLAT)] {
            let error = src.read(&Request { extent, ..Request::all() }).unwrap_err().to_string();
            assert!(error.contains("feature size"), "{error}");
            let error = src.visit_chunks(extent, 1 << 20, &mut |_| Ok(())).unwrap_err().to_string();
            assert!(error.contains("feature size"), "{error}");
        }
        let src = open_bytes("bad.fgb", bytes.clone(), None).unwrap();
        assert!(src.read(&Request::all()).is_err());
        assert!(src.visit_chunks(None, 1 << 20, &mut |_| Ok(())).is_err());
        assert!(crate::io::read_layers("bad.fgb", &bytes).is_err());
        let url = format!("https://test.example/bad-feature-{which}.fgb");
        remote::testing::serve(&url, bytes);
        let src = open_driven(&url);
        assert!(src.read(&Request::all()).is_err());
    }
}

#[test]
fn flatgeobuf_refuses_impossible_index_counts() {
    let path = dir().join("impossible-index.fgb");
    write_fgb(&path);
    let original = std::fs::read(&path).unwrap();
    let header = flatgeobuf::size_prefixed_root_as_header(&original[8..]).unwrap();
    let slot = header._tab.vtable().get(flatgeobuf::Header::VT_FEATURES_COUNT) as usize;
    assert_ne!(slot, 0);
    let offset = 8 + header._tab.loc() + slot;
    for count in [1u64 << 63, u64::MAX, (1u64 << 40) + 1] {
        let mut bytes = original.clone();
        bytes[offset..offset + 8].copy_from_slice(&count.to_le_bytes());
        assert!(matches!(open_bytes("impossible.fgb", bytes.clone(), None), Err(DataError::Format(_))));
        assert!(crate::io::read_layers("impossible.fgb", &bytes).is_err());
        std::fs::write(&path, &original).unwrap();
        let opened = open_path(&path, None).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(matches!(open_path(&path, None), Err(DataError::Format(_))));
        // A path is reopened on every request: validate again if its file changed.
        for extent in [None, Some(Extent::WORLD_LONLAT)] {
            assert!(matches!(opened.read(&Request { extent, ..Request::all() }), Err(DataError::Format(_))));
        }
        let url = format!("https://test.example/impossible-index-{count}.fgb");
        remote::testing::serve(&url, bytes);
        assert!(matches!(open_url_blocking(&url), Err(DataError::Format(_))));
    }
}

#[test]
fn flatgeobuf() {
    let p = dir().join("grid.fgb");
    write_fgb(&p);
    let src = open_path(&p, None).unwrap();
    check(src.as_ref(), true);
    assert_eq!(src.info().name, "grid");
    check(open_bytes("grid.fgb", std::fs::read(&p).unwrap(), None).unwrap().as_ref(), true);
}

#[test]
fn geopackage_reprojects_and_uses_its_rtree() {
    let d = dir();
    let p = d.join("grid.gpkg");
    write_gpkg(&p, true);
    assert_eq!(layers(&p).unwrap(), vec!["grid \"q\"".to_string()]);
    let src = open_path(&p, Some("GRID \"Q\"")).unwrap();
    assert_eq!(src.info().crs, "EPSG:3857");
    check(src.as_ref(), true);
    // Booleans from integers.
    let all = src.read(&Request::all()).unwrap();
    let ok = src.info().fields.iter().position(|f| f.name == "ok").unwrap();
    assert!(all.features.iter().any(|f| f.attrs[ok] == Value::Bool(true)));
    check(open_bytes("grid.gpkg", std::fs::read(&p).unwrap(), None).unwrap().as_ref(), true);

    let p2 = d.join("scan.gpkg");
    write_gpkg(&p2, false);
    check(open_path(&p2, None).unwrap().as_ref(), false);
    assert!(open_path(&p2, Some("missing")).is_err());
}

/// A read through the R-tree gives its features in the table's order, as a whole read does,
/// though the index lists them in another: the map draws them in it, each over the ones before.
#[test]
fn geopackage_view_reads_keep_the_tables_order() {
    // Places scattered against the ids, in more than one fetch of them.
    let mut ds = Dataset::new("scattered", GeometryType::Point, vec![]);
    for i in 0..1200u32 {
        let at = i * 719 % 1200;
        ds.push(Some(Geometry::Point(Coord::new(f64::from(at % 40), f64::from(at / 40)))), vec![]);
    }
    // The table as written, keyed by its rowid as a GeoPackage asks; then made again with other
    // keys, `fid` numbering the places against the order they were added in.
    let layouts = [
        None,
        // A key of its own, apart from the rowid.
        Some("(fid INT PRIMARY KEY, geom MULTIPOINT)"),
        // And a column that takes one of the rowid's names, holding the keys.
        Some("(fid INT PRIMARY KEY, geom MULTIPOINT, rowid INTEGER)"),
        // No rowid: the table is in its key's order, here downward.
        Some("(fid INTEGER PRIMARY KEY DESC, geom MULTIPOINT) WITHOUT ROWID"),
    ];
    for (n, layout) in layouts.into_iter().enumerate() {
        let p = dir().join(format!("scattered-{n}.gpkg"));
        crate::io::write_path(&ds, &p).unwrap();
        if let Some(layout) = layout {
            let taken = if layout.contains("rowid INTEGER") { ", 1201 - fid" } else { "" };
            let new_fid = if layout.contains("DESC") { "fid" } else { "1201 - fid" };
            rusqlite::Connection::open(&p)
                .unwrap()
                .execute_batch(&format!(
                    "CREATE TABLE rows AS SELECT * FROM scattered;
                     CREATE TABLE places AS SELECT * FROM rtree_scattered_geom;
                     DROP TABLE scattered;
                     CREATE TABLE scattered {layout};
                     INSERT INTO scattered SELECT {new_fid}, geom{taken} FROM rows ORDER BY fid;
                     DELETE FROM rtree_scattered_geom;
                     INSERT INTO rtree_scattered_geom SELECT {}, minx, maxx, miny, maxy FROM places;",
                    new_fid.replace("fid", "id")
                ))
                .unwrap();
        }
        let src = open_path(&p, None).unwrap();
        let read = |extent, limit| -> Vec<u64> {
            src.read(&Request { extent, limit, own: None }).unwrap().features.iter().map(|f| f.id).collect()
        };
        let whole = read(None, 10_000);
        assert_eq!(whole.len(), 1200);
        // The table's order is the keys' only where the first is written.
        assert_eq!(whole.first(), Some(if n == 0 { &1 } else { &1200 }), "{layout:?}");
        let all = Some(Extent::new(-1.0, -1.0, 41.0, 31.0));
        assert_eq!(read(all, 10_000), whole, "{layout:?}");
        // A sample of them, in the same order.
        let sample = read(all, 700);
        assert_eq!(sample.len(), 600);
        assert!(sample.is_sorted_by_key(|id| whole.iter().position(|w| w == id)), "{layout:?}");
        // A read of some fields alone keeps this order only where it names it: without an ORDER
        // BY, SQLite could read fewer columns down an index, in its order.
        assert_eq!(reads_fields(src.as_ref(), &[]), !layout.is_some_and(|l| l.contains("WITHOUT ROWID")), "{layout:?}");
    }
}

/// The browser's GeoPackage reader (pure Rust) gives what SQLite gives, without the R-tree.
#[test]
fn geopackage_in_memory() {
    let p = dir().join("mem.gpkg");
    write_gpkg(&p, true);
    let bytes = Shared(Arc::new(std::fs::read(&p).unwrap()));
    assert_eq!(gpkg_mem::layers(bytes.clone()).unwrap(), vec!["grid \"q\"".to_string()]);
    let src = gpkg_mem::GpkgMemSource::open_shared(bytes.clone(), Some("GRID \"Q\"")).unwrap();
    assert_eq!(src.info().crs, "EPSG:3857");
    check(&src, false);
    // The same features, ids and values as SQLite reads.
    let sql = open_path(&p, None).unwrap();
    let (mut a, mut b) = (src.read(&Request::all()).unwrap().features, sql.read(&Request::all()).unwrap().features);
    a.sort_by_key(|f| f.id);
    b.sort_by_key(|f| f.id);
    assert_eq!(a, b);
    // SQLite's R-tree keeps 32-bit floats; the headers' envelopes are exact.
    let (e, f) = (src.info().extent, sql.info().extent);
    assert!([e.min_x - f.min_x, e.min_y - f.min_y, e.max_x - f.max_x, e.max_y - f.max_y].iter().all(|d| d.abs() < 1e-4), "{e:?} {f:?}");
    assert!(gpkg_mem::GpkgMemSource::open_shared(bytes.clone(), Some("missing")).is_err());
    // Every truncation is an error or a short read, never a panic.
    for n in (0..bytes.0.len()).step_by(131) {
        if let Ok(s) = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(bytes.0[..n].to_vec())), None) {
            let _ = s.read(&Request::all());
        }
    }
}

#[test]
fn geopackage_in_memory_handles_mutated_headers() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("mutated.gpkg");
    write_gpkg(&path, false);
    let original = std::fs::read(path).unwrap();
    let mut offsets: Vec<usize> = (0..100).collect();
    // SQLite pages have a short header; exercise the beginning of each one.
    for page in (4096..original.len()).step_by(4096) {
        offsets.extend(page..(page + 12).min(original.len()));
    }
    // Exercise flags and envelope metadata in actual GeoPackage geometry blobs.
    let geometries: Vec<_> =
        original.windows(4).enumerate().filter_map(|(i, bytes)| (bytes == b"GP\x00\x03").then_some(i)).take(3).collect();
    assert_eq!(geometries.len(), 3);
    for i in geometries {
        offsets.extend(i..i + 8);
    }
    offsets.sort_unstable();
    offsets.dedup();
    for offset in offsets {
        let mut bytes = original.clone();
        bytes[offset] ^= 0xff;
        if let Ok(source) = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(bytes)), None) {
            let _ = source.read(&Request::all());
        }
    }
}

#[test]
fn an_unknown_coordinate_system_is_reported() {
    let p = dir().join("unknown_crs.gpkg");
    write_gpkg(&p, true);
    {
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute("UPDATE gpkg_spatial_ref_sys SET organization_coordsys_id = 9999999, srs_id = 3857", []).unwrap();
    }
    let src = open_path(&p, None).unwrap();
    assert!(src.info().notes.iter().any(|n| n.contains("EPSG:9999999")), "{:?}", src.info().notes);
    let (_, report) = materialize(src.as_ref()).unwrap();
    assert!(report.messages.iter().any(|m| m.contains("read as longitude/latitude")), "{:?}", report.messages);
}

/// MAGNA-SIRGAS / Origen-Nacional (EPSG:9377) as a GeoPackage writer may define it: no authority.
const ORIGEN_NACIONAL: &str = r#"PROJCS["MAGNA-SIRGAS / Origen-Nacional",GEOGCS["MAGNA-SIRGAS",DATUM["Marco_Geocentrico_Nacional_de_Referencia",SPHEROID["GRS 1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["false_easting",5000000.0],PARAMETER["false_northing",2000000.0],PARAMETER["central_meridian",-73.0],PARAMETER["scale_factor",0.9992],PARAMETER["latitude_of_origin",4.0],UNIT["Metre",1.0]]"#;

/// A GeoPackage with one point in srs_id 300001, defined by `organization`, `code` and
/// `definition`, at Origen-Nacional metres (4 874 000, 2 580 000).
fn write_custom_srs_gpkg(path: &Path, organization: &str, code: i64, definition: &str) {
    let _ = std::fs::remove_file(path);
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER, definition TEXT, description TEXT);
         CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT, description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
         CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z TINYINT, m TINYINT);
         INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('via', 'features', 300001);
         INSERT INTO gpkg_geometry_columns VALUES ('via', 'geom', 'POINT', 300001, 0, 0);
         CREATE TABLE via (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom BLOB);",
    )
    .unwrap();
    c.execute(
        "INSERT INTO gpkg_spatial_ref_sys VALUES ('Custom', 300001, ?1, ?2, ?3, '')",
        rusqlite::params![organization, code, definition],
    )
    .unwrap();
    let p = Coord::new(4_874_000.0, 2_580_000.0);
    let mut blob = b"GP\x00\x01".to_vec();
    blob.extend_from_slice(&300_001i32.to_le_bytes());
    blob.extend(wkb::encode(&Geometry::Point(p)));
    c.execute("INSERT INTO via (geom) VALUES (?1)", [blob]).unwrap();
}

/// The point of [`write_custom_srs_gpkg`] and the notes, from the desktop and the browser readers.
fn custom_srs_reads(path: &Path) -> Vec<(Option<Geometry>, Vec<String>)> {
    let desktop = open_path(path, None).unwrap();
    let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(path).unwrap())), None).unwrap();
    [desktop.as_ref(), &browser as &dyn FeatureSource]
        .into_iter()
        .map(|src| {
            let batch = src.read(&Request::all()).unwrap();
            (
                lonlat_of(src, batch.features.first().and_then(|f| f.geometry.clone())),
                src.info().notes.texts().map(str::to_string).collect(),
            )
        })
        .collect()
}

/// A definition that gives a vertical system after its own (#4785) has it recorded (#726), whether
/// the definition or the EPSG code beside it places the layer; one that isn't EPSG's is said not to
/// be kept, and without one nothing is recorded or said.
#[test]
fn a_gpkg_definition_with_heights_after_its_system_has_them_recorded_or_said() {
    let grid = r#"PROJCS["Hong_Kong_1980_Grid",GEOGCS["GCS_Hong_Kong_1980",DATUM["D_Hong_Kong_1980",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",836694.05],PARAMETER["False_Northing",819069.8],PARAMETER["Central_Meridian",114.1785555555556],PARAMETER["Scale_Factor",1.0],PARAMETER["Latitude_Of_Origin",22.31213333333334],UNIT["Meter",1.0]]"#;
    let heights = format!(
        r#"{grid},VERTCS["Hong_Kong_Principal_Datum",VDATUM["Hong_Kong_Principal_Datum"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#
    );
    let p = dir().join("vertcs_beside_a_code.gpkg");
    for (organization, code) in [("EPSG", 2326), ("CUSTOM", 0)] {
        let local = heights.replace("Hong_Kong_Principal_Datum", "Site_Datum");
        let navd88 = format!(
            r#"{grid},VERTCS["NAVD88_height_(ftUS)",VDATUM["North_American_Vertical_Datum_1988"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["US survey foot",0.304800609601219],AUTHORITY["EPSG","6360"]]"#
        );
        for (definition, said, recorded) in [(local.as_str(), 1, None), (navd88.as_str(), 0, Some("NAVD88 height (ftUS)")), (grid, 0, None)]
        {
            write_custom_srs_gpkg(&p, organization, code, definition);
            let desktop = open_path(&p, None).unwrap();
            let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&p).unwrap())), None).unwrap();
            for src in [desktop.as_ref(), &browser as &dyn FeatureSource] {
                let notes = &src.info().notes;
                let dropped: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
                assert_eq!(dropped.len(), said, "{organization} {code}: {:?}", notes.texts().collect::<Vec<_>>());
                assert!(dropped.iter().all(|n| n.text.contains("'Site_Datum'")), "{dropped:?}");
                assert_eq!(src.info().crs_block.as_ref().and_then(|b| b.name()), recorded, "{organization} {code}");
            }
        }
    }
}

/// A compound definition (`COMPD_CS`) in a GeoPackage or a FlatGeobuf header has its vertical system
/// recorded in the layer's coordinate system block (#4753), beside a horizontal code, a compound one
/// or none. Without one, nothing is recorded. Nothing is lost, so nothing is said.
#[test]
fn a_gpkg_compound_definition_has_its_heights_recorded() {
    let grid = r#"PROJCS["Hong_Kong_1980_Grid",GEOGCS["GCS_Hong_Kong_1980",DATUM["D_Hong_Kong_1980",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",836694.05],PARAMETER["False_Northing",819069.8],PARAMETER["Central_Meridian",114.1785555555556],PARAMETER["Scale_Factor",1.0],PARAMETER["Latitude_Of_Origin",22.31213333333334],UNIT["Meter",1.0]]"#;
    let compound = format!(
        r#"COMPD_CS["Hong Kong 1980 Grid + HKPD height",{grid},VERT_CS["HKPD height",VERT_DATUM["Hong Kong Principal Datum",2005],UNIT["metre",1]]]"#
    );
    // A compound code beside its own catalog WKT1, a `COMPD_CS` (EPSG:7410).
    let compound_code = terrio_crs::SpatialRef::from_epsg(7410).ok().and_then(|sr| sr.to_wkt1_strict()).unwrap();
    assert!(compound_code.starts_with("COMPD_CS["), "{compound_code}");
    let p = dir().join("compound_definition.gpkg");
    let of = crate::crs_block::CrsBlock::of_epsg;
    assert!(of(5738).is_some() && of(7410).is_some());
    for (organization, code, definition, recorded) in [
        ("EPSG", 2326, compound.as_str(), of(5738)),
        ("CUSTOM", 0, compound.as_str(), of(5738)),
        ("EPSG", 2326, grid, None),
        ("EPSG", 7410, compound_code.as_str(), of(7410)),
    ] {
        write_custom_srs_gpkg(&p, organization, code, definition);
        let desktop = open_path(&p, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&p).unwrap())), None).unwrap();
        // A FlatGeobuf header with the same code and definition reads them as a GeoPackage does.
        let fgb_path = dir().join("compound_definition.fgb");
        let org = (organization == "EPSG").then_some("EPSG");
        write_header_fgb(&fgb_path, org, i32::try_from(code).unwrap(), Some(definition), Coord::new(836_694.0, 819_070.0));
        let fgb_desktop = open_path(&fgb_path, None).unwrap();
        let fgb_browser = open_shared("point.fgb", Arc::new(std::fs::read(&fgb_path).unwrap()), None).unwrap();
        for src in [desktop.as_ref(), &browser as &dyn FeatureSource, fgb_desktop.as_ref(), fgb_browser.as_ref()] {
            let notes = &src.info().notes;
            let dropped: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
            assert!(dropped.is_empty(), "{organization} {code}: {:?}", notes.texts().collect::<Vec<_>>());
            assert_eq!(src.info().crs_block, recorded, "{organization} {code}");
        }
    }
}

/// GDAL writes a compound system whose horizontal part is geographic as WKT2 alone, in
/// `definition_12_063`, with `definition` left `undefined` (#4859): its vertical system is recorded
/// there too, beside its EPSG code.
#[test]
fn a_gpkg_wkt2_compound_definition_has_its_heights_recorded() {
    let wgs84 = r#"GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],CS[ellipsoidal,2],AXIS["geodetic latitude (Lat)",north,ORDER[1]],AXIS["geodetic longitude (Lon)",east,ORDER[2]],ANGLEUNIT["degree",0.0174532925199433]]"#;
    let compound = format!(
        r#"COMPOUNDCRS["WGS 84 + EGM2008 height",{wgs84},VERTCRS["EGM2008 height",VDATUM["EGM2008 geoid"],CS[vertical,1],AXIS["gravity-related height (H)",up,LENGTHUNIT["metre",1]]],ID["EPSG",9518]]"#
    );
    let p = dir().join("wkt2_compound_definition.gpkg");
    for (code, wkt2, recorded) in [(9518, compound.as_str(), Some("EGM2008 height")), (4326, wgs84, None)] {
        write_wkt2_srs_gpkg(&p, "undefined", Some(wkt2), Coord::new(-149.9, 61.2));
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute("UPDATE gpkg_spatial_ref_sys SET organization = 'EPSG', organization_coordsys_id = ?1", [code]).unwrap();
        drop(c);
        let desktop = open_path(&p, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&p).unwrap())), None).unwrap();
        for src in [desktop.as_ref(), &browser as &dyn FeatureSource] {
            let notes = &src.info().notes;
            let dropped: Vec<_> = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
            assert!(dropped.is_empty(), "EPSG:{code}: {:?}", notes.texts().collect::<Vec<_>>());
            assert_eq!(src.info().crs_block.as_ref().and_then(|b| b.name()), recorded, "EPSG:{code}");
        }
    }
}

#[test]
fn a_gpkg_system_without_an_epsg_code_is_read_from_its_definition() {
    // #1476: a custom row (organization CUSTOM, code 0) with the WKT of Origen-Nacional.
    let p = dir().join("origen_nacional.gpkg");
    write_custom_srs_gpkg(&p, "CUSTOM", 0, ORIGEN_NACIONAL);
    for (geometry, notes) in custom_srs_reads(&p) {
        let Some(Geometry::Point(c)) = geometry else { panic!("{geometry:?}") };
        // Northern Colombia, where EPSG:9377 puts those metres.
        let expected =
            crate::raster::Crs::from_epsg(9377).unwrap().transformer().unwrap().to_lonlat(Coord::new(4_874_000.0, 2_580_000.0)).unwrap();
        assert!((c.x - expected.x).abs() < 1e-6 && (c.y - expected.y).abs() < 1e-6, "{c:?} vs {expected:?}");
        assert!((-74.3..-74.0).contains(&c.x) && (9.1..9.4).contains(&c.y), "{c:?}");
        // Nothing to say: MAGNA-SIRGAS needs no datum shift.
        assert!(notes.is_empty(), "{notes:?}");
    }
    // The layer keeps that system as its own (Layer Properties, Define Projection, exports), in a
    // whole read too, on both readers.
    let desktop = open_path(&p, None).unwrap();
    let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&p).unwrap())), None).unwrap();
    for src in [desktop.as_ref(), &browser as &dyn FeatureSource] {
        let crs = src.info().coordinate_system();
        assert!(crs.is_some_and(|c| c.custom_def().is_some_and(|d| d.proj4.contains("+proj=tmerc"))), "{:?}", src.info().crs);
        assert_eq!(materialize(src).unwrap().0.crs, crs);
    }
    drop((desktop, browser));
    // A row without a definition is still said to be read as longitude/latitude.
    write_custom_srs_gpkg(&p, "NONE", 300001, "undefined");
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.iter().any(|n| n.contains("srs_id 300001") && n.contains("has no EPSG code")), "{notes:?}");
    }
    // No row for the id at all: said too.
    rusqlite::Connection::open(&p).unwrap().execute("DELETE FROM gpkg_spatial_ref_sys WHERE srs_id = 300001", []).unwrap();
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.iter().any(|n| n.contains("srs_id 300001") && n.contains("has no EPSG code")), "{notes:?}");
    }
    // A writer's "undefined …" text defines nothing: the same note, not a parse failure.
    write_custom_srs_gpkg(&p, "NONE", 300001, "undefined geographic coordinate system");
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.iter().any(|n| n.contains("has no EPSG code")) && !notes.iter().any(|n| n.contains("can't be read")), "{notes:?}");
    }
    // A definition that can't be read says so, and why.
    write_custom_srs_gpkg(&p, "CUSTOM", 0, "PROJCS[");
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.iter().any(|n| n.contains("srs_id 300001") && n.contains("can't be read")), "{notes:?}");
    }
    // The spec's undefined ids: -1 (cartesian) is a local engineering system in metres, said
    // (#1971); 0 (geographic) is longitude/latitude, nothing to say.
    for (id, said) in [(-1, "undefined Cartesian system; read as a local engineering system in metres"), (0, "")] {
        write_custom_srs_gpkg(&p, "NONE", 300001, "undefined");
        rusqlite::Connection::open(&p)
            .unwrap()
            .execute_batch(&format!(
                "UPDATE gpkg_spatial_ref_sys SET srs_id = {id}, organization_coordsys_id = {id};
                 UPDATE gpkg_contents SET srs_id = {id};
                 UPDATE gpkg_geometry_columns SET srs_id = {id};"
            ))
            .unwrap();
        for (_, notes) in custom_srs_reads(&p) {
            let found: Vec<_> = notes.iter().filter(|n| n.contains(&format!("srs_id {id})"))).collect();
            match said {
                "" => assert!(found.is_empty(), "{id}: {notes:?}"),
                said => assert!(found.len() == 1 && found[0].contains(said), "{id}: {notes:?}"),
            }
        }
        let desktop = open_path(&p, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&p).unwrap())), None).unwrap();
        for src in [desktop.as_ref(), &browser as &dyn FeatureSource] {
            let engineering = src.info().coordinate_system() == Some(crate::raster::Crs::Engineering);
            assert_eq!(engineering, id == -1, "{id}");
            let assumed = src.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::AssumedEngineeringCrs)).count();
            assert_eq!(assumed, usize::from(id == -1), "{id}: {:?}", src.info().notes.texts().collect::<Vec<_>>());
        }
        drop((desktop, browser));
    }
    // A row naming neither organization nor code but defining the system is read by its
    // definition, not as the system its id happens to be.
    write_custom_srs_gpkg(&p, "NONE", 0, ORIGEN_NACIONAL);
    rusqlite::Connection::open(&p)
        .unwrap()
        .execute_batch(
            "UPDATE gpkg_spatial_ref_sys SET srs_id = 3857, organization = NULL, organization_coordsys_id = NULL;
             UPDATE gpkg_contents SET srs_id = 3857;
             UPDATE gpkg_geometry_columns SET srs_id = 3857;",
        )
        .unwrap();
    for (geometry, notes) in custom_srs_reads(&p) {
        assert!(matches!(geometry, Some(Geometry::Point(c)) if (-74.3..-74.0).contains(&c.x)), "{geometry:?}");
        assert!(notes.is_empty(), "{notes:?}");
    }
    // MAGNA-SIRGAS on an ellipsoid other than its own keeps that ellipsoid, and PROJ 9.8.1's
    // MAGNA-SIRGAS to WGS 84 (1), a null transformation on it: nothing to say.
    write_custom_srs_gpkg(
        &p,
        "CUSTOM",
        0,
        &ORIGEN_NACIONAL.replace(r#"SPHEROID["GRS 1980",6378137.0,298.257222101]"#, r#"SPHEROID["International 1924",6378388.0,297.0]"#),
    );
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.is_empty(), "{notes:?}");
    }
    // EPSG code 0 is no code: said, not read as longitude/latitude in silence.
    write_custom_srs_gpkg(&p, "EPSG", 0, "undefined");
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.iter().any(|n| n.contains("srs_id 300001") && n.contains("has no EPSG code")), "{notes:?}");
    }
    // A row naming neither organization nor code leaves Web Mercator to its id, as a missing row.
    write_custom_srs_gpkg(&p, "NONE", 0, "undefined");
    rusqlite::Connection::open(&p)
        .unwrap()
        .execute_batch(
            "UPDATE gpkg_spatial_ref_sys SET srs_id = 3857, organization = NULL, organization_coordsys_id = NULL;
             UPDATE gpkg_contents SET srs_id = 3857;
             UPDATE gpkg_geometry_columns SET srs_id = 3857;",
        )
        .unwrap();
    for (geometry, notes) in custom_srs_reads(&p) {
        // Those metres in Web Mercator: about 43.8° E, 22.6° N.
        assert!(matches!(geometry, Some(Geometry::Point(c)) if (43.0..45.0).contains(&c.x) && (22.0..23.0).contains(&c.y)), "{geometry:?}");
        assert!(notes.is_empty(), "{notes:?}");
    }
    // An EPSG code stored as a REAL (9377.0, in a column a writer declared DOUBLE) is that code on
    // both readers, with no definition.
    write_custom_srs_gpkg(&p, "EPSG", 0, "undefined");
    rusqlite::Connection::open(&p)
        .unwrap()
        .execute_batch(
            "DROP TABLE gpkg_spatial_ref_sys;
             CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id DOUBLE, definition TEXT, description TEXT);
             INSERT INTO gpkg_spatial_ref_sys VALUES ('Origen-Nacional', 300001, 'EPSG', 9377.0, 'undefined', '');",
        )
        .unwrap();
    for (geometry, notes) in custom_srs_reads(&p) {
        assert!(matches!(geometry, Some(Geometry::Point(c)) if (-74.3..-74.0).contains(&c.x)), "{geometry:?}");
        assert!(notes.is_empty(), "{notes:?}");
    }
    // An EPSG code this build doesn't know falls back to the definition.
    write_custom_srs_gpkg(&p, "EPSG", 9_999_999, ORIGEN_NACIONAL);
    for (geometry, notes) in custom_srs_reads(&p) {
        assert!(matches!(geometry, Some(Geometry::Point(c)) if (-74.3..-74.0).contains(&c.x)), "{geometry:?}");
        assert!(notes.is_empty(), "{notes:?}");
    }
}

/// [`write_custom_srs_gpkg`] with its point at `xy` and, when given, `wkt2` in the column
/// GeoPackage 1.2's `gpkg_crs_wkt` extension adds for WKT2, `definition_12_063`.
fn write_wkt2_srs_gpkg(path: &Path, definition: &str, wkt2: Option<&str>, xy: Coord) {
    write_custom_srs_gpkg(path, "CUSTOM", 0, definition);
    let c = rusqlite::Connection::open(path).unwrap();
    let mut blob = b"GP\x00\x01".to_vec();
    blob.extend_from_slice(&300_001i32.to_le_bytes());
    blob.extend(wkb::encode(&Geometry::Point(xy)));
    c.execute("UPDATE via SET geom = ?1", [blob]).unwrap();
    if let Some(wkt2) = wkt2 {
        c.execute("ALTER TABLE gpkg_spatial_ref_sys ADD COLUMN definition_12_063 TEXT", []).unwrap();
        c.execute("UPDATE gpkg_spatial_ref_sys SET definition_12_063 = ?1", [wkt2]).unwrap();
    }
}

/// The point a reader read, said to be within a centimetre of `lonlat`.
fn assert_placed(what: &str, geometry: Option<&Geometry>, lonlat: Coord) {
    let Some(Geometry::Point(c)) = geometry else { panic!("{what}: {geometry:?}") };
    let off = metres_apart(*c, lonlat);
    assert!(off < 0.01, "{what}: {off} m off");
}

/// #1486: the placement cases, each read from a Shapefile's `.prj` (in place and whole), a
/// GeoPackage's definition and a FlatGeobuf header's WKT without a code (#1855), on the desktop and
/// in the browser: WKT1 in `definition`, WKT2 in `definition_12_063`.
#[test]
fn placement_cases_are_placed_from_a_prj_a_geopackage_and_a_flatgeobuf() {
    let d = dir().join("placement");
    std::fs::create_dir_all(&d).unwrap();
    for (i, PlacementCase { what, wkt, xy, lonlat }) in placement_cases().into_iter().enumerate() {
        let p = d.join(format!("case{i}.shp"));
        let mut ds = Dataset::new("case", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(xy)), vec![Value::Text(what.into())]);
        write_shapefile(&ds, &p);
        std::fs::write(p.with_extension("prj"), &wkt).unwrap();
        let src = open_path(&p, None).unwrap();
        let read = in_lonlat(src.as_ref(), src.read(&Request::all()).unwrap());
        assert_placed(what, read.features.first().and_then(|f| f.geometry.as_ref()), lonlat);
        assert!(src.info().notes.is_empty(), "{what}: {:?}", src.info().notes);
        let (whole, report) = crate::io::read_path(&p).unwrap();
        // Held as the file holds it, in the system its `.prj` gives.
        let whole = whole.in_lonlat().unwrap();
        assert_placed(what, whole.features.first().and_then(|f| f.geometry.as_ref()), lonlat);
        assert!(report.messages.is_empty(), "{what}: {:?}", report.messages);

        let g = d.join(format!("case{i}.gpkg"));
        if wkt.starts_with("PROJCS[") || wkt.starts_with("GEOGCS[") {
            write_wkt2_srs_gpkg(&g, &wkt, None, xy);
        } else {
            write_wkt2_srs_gpkg(&g, "undefined", Some(&wkt), xy);
        }
        for (geometry, notes) in custom_srs_reads(&g) {
            assert_placed(what, geometry.as_ref(), lonlat);
            assert!(notes.is_empty(), "{what}: {notes:?}");
        }

        let f = d.join(format!("case{i}.fgb"));
        write_header_fgb(&f, None, 0, Some(&wkt), xy);
        for (geometry, notes) in fgb_reads(&f) {
            assert_placed(what, geometry.as_ref(), lonlat);
            assert!(notes.is_empty(), "{what}: {notes:?}");
        }
    }
}

/// A FlatGeobuf of one point at `xy` whose header names its system by `org` and `code`, with
/// `wkt`.
fn write_header_fgb(path: &Path, org: Option<&str>, code: i32, wkt: Option<&str>, xy: Coord) {
    use flatgeobuf::{FgbCrs, FgbWriter, FgbWriterOptions, GeometryType as G};
    let options = FgbWriterOptions { crs: FgbCrs { org, code, wkt, ..Default::default() }, ..Default::default() };
    let mut w = FgbWriter::create_with_options("point", G::Point, options).unwrap();
    w.add_feature_geom(flatgeobuf::geozero::wkb::Wkb(wkb::encode(&Geometry::Point(xy))), |_| {}).unwrap();
    w.write(std::fs::File::create(path).unwrap()).unwrap();
}

/// A FlatGeobuf's first geometry and notes, as the desktop opens the file and as the browser opens
/// its bytes.
fn fgb_reads(path: &Path) -> Vec<(Option<Geometry>, Vec<String>)> {
    let desktop = open_path(path, None).unwrap();
    let browser = open_shared("point.fgb", Arc::new(std::fs::read(path).unwrap()), None).unwrap();
    [desktop, browser]
        .into_iter()
        .map(|src| {
            let batch = src.read(&Request::all()).unwrap();
            (
                lonlat_of(src.as_ref(), batch.features.first().and_then(|f| f.geometry.clone())),
                src.info().notes.texts().map(str::to_string).collect(),
            )
        })
        .collect()
}

/// #1855: a FlatGeobuf header's system is read as a GeoPackage row's is, on the desktop and in the
/// browser. Its EPSG code is used when its WKT gives no other shift to WGS 84, and the WKT
/// otherwise, where a `.prj` of it places the point. A grid the WKT gives beside the code is said.
/// Without an EPSG code the WKT is read; one that can't be read is said. A code without a WKT is
/// read as before. A negative code without a WKT is longitude/latitude, said.
#[test]
fn a_flatgeobuf_headers_system_is_read_as_a_geopackage_rows_is() {
    use crate::raster::wkt::{read_wkt, to_wkt};
    let d = dir().join("fgb_header");
    std::fs::create_dir_all(&d).unwrap();
    let prj = |wkt: &str, xy: Coord| read_wkt(wkt).unwrap().0.transformer().unwrap().to_lonlat(xy).unwrap();
    let mut n = 0;
    let mut read = |org: Option<&str>, code: i32, wkt: Option<&str>, xy: Coord| {
        n += 1;
        let p = d.join(format!("case{n}.fgb"));
        write_header_fgb(&p, org, code, wkt, xy);
        fgb_reads(&p)
    };
    // British National Grid, in England: its own shift is the code's; another `TOWGS84` puts the
    // point some 4 m away, where a `.prj` of it does.
    let xy = Coord::new(450_000.0, 250_000.0);
    let by_code = Crs::Epsg(27700).transformer().unwrap().to_lonlat(xy).unwrap();
    let bng = crate::raster::wkt::tests::bng_wkt1();
    let other = bng.replace(BNG_SHIFT, "TOWGS84[375,-111,431,0,0,0,0]");
    assert_ne!(other, bng);
    assert!(metres_apart(prj(&other, xy), by_code) > 1.0);
    for (org, wkt, lonlat) in [
        (Some("EPSG"), Some(bng.as_str()), by_code),
        (Some("EPSG"), Some(other.as_str()), prj(&other, xy)),
        (None, Some(&other), prj(&other, xy)),
        (Some("EPSG"), None, by_code),
    ] {
        for (geometry, notes) in read(org, 27700, wkt, xy) {
            assert_placed(&format!("{wkt:?}"), geometry.as_ref(), lonlat);
            assert!(notes.is_empty(), "{notes:?}");
        }
    }
    // Text that isn't WKT beside the code: the code, said.
    let e = read_wkt("PROJCS[").unwrap_err();
    for (geometry, notes) in read(Some("EPSG"), 27700, Some("PROJCS["), xy) {
        assert_placed("not WKT", geometry.as_ref(), by_code);
        assert_eq!(notes, [format!("its coordinate system: its definition can't be read ({e}), so EPSG:27700 is used")]);
    }
    // ED50 / UTM zone 31N bound by Spain's NTv2 grid: read by the code, whose own Helmert shift
    // stands in for the grid, said.
    let xy = Coord::new(430_000.0, 4_580_000.0);
    let by_code = Crs::Epsg(23031).transformer().unwrap().to_lonlat(xy).unwrap();
    for (geometry, notes) in read(Some("EPSG"), 23031, Some(&ed50_utm31_bound()), xy) {
        assert_placed("a grid", geometry.as_ref(), by_code);
        assert_eq!(
            notes,
            [
                "its coordinate system: the definition's NTv2 transformation to WGS 84 (SPED2ETV2.gsb) isn't applied; EPSG:23031's own shift to WGS 84 is used in its place, so positions may be off by the difference between the two"
            ]
        );
    }
    // Without an EPSG code: WGS 84 / UTM zone 33N, whose name says WGS 84, was read as
    // longitude/latitude with nothing said; it is read by its WKT. So is another organization's
    // system. One that can't be read is longitude/latitude, said.
    let xy = Coord::new(500_000.0, 5_800_000.0);
    let utm = to_wkt(Crs::Epsg(32633)).unwrap();
    assert!(utm.contains("WGS 84"), "{utm}");
    let utm = utm.replace(r#",AUTHORITY["EPSG","32633"]]"#, "]");
    let lonlat = Crs::Epsg(32633).transformer().unwrap().to_lonlat(xy).unwrap();
    for (org, code) in [(None, 0), (Some("EPSG"), 0), (Some("EPSG"), -5), (Some("ESRI"), 102_033)] {
        for (geometry, notes) in read(org, code, Some(&utm), xy) {
            assert_placed(&format!("{org:?} {code}"), geometry.as_ref(), lonlat);
            assert!(notes.is_empty(), "{notes:?}");
        }
    }
    for (geometry, notes) in read(None, 0, Some("PROJCS["), Coord::new(5.0, 50.0)) {
        assert_placed("lon/lat", geometry.as_ref(), Coord::new(5.0, 50.0));
        assert_eq!(notes, [format!("its coordinate system can't be read ({e}); read as longitude/latitude")]);
    }
    // Another organization's code without a WKT: longitude/latitude, said, as before.
    for (_, notes) in read(Some("ESRI"), 102_033, None, Coord::new(5.0, 50.0)) {
        assert_eq!(notes, ["its coordinate system is defined by ESRI, not EPSG; read as longitude/latitude"]);
    }
    // A negative code isn't an EPSG one: longitude/latitude, said. EPSG's 0 is no code, so nothing
    // is (a header without an organization is read in `flatgeobuf`).
    let lonlat = Coord::new(5.0, 50.0);
    for org in [None, Some("EPSG")] {
        for (geometry, notes) in read(org, -5, None, lonlat) {
            assert_placed("a negative code", geometry.as_ref(), lonlat);
            assert_eq!(notes, ["its coordinate system's code -5 isn't an EPSG code; read as longitude/latitude"]);
        }
    }
    for (geometry, notes) in read(Some("EPSG"), 0, None, lonlat) {
        assert_placed("no code", geometry.as_ref(), lonlat);
        assert!(notes.is_empty(), "{notes:?}");
    }
}

/// A GeoPackage row's coordinate epoch (the `epoch` column GeoPackage 1.4's `gpkg_crs_wkt_1_1`
/// extension adds) isn't kept, which the desktop and browser readers both say, coded
/// `dropped.epoch`, with the value as it is written: a real, a whole number, or text that isn't a
/// number. A row without the column, or with a null epoch, says nothing.
#[test]
fn a_gpkg_coordinate_epoch_is_said_to_be_dropped() {
    let p = dir().join("epoch.gpkg");
    let notes = |p: &Path| -> Vec<Vec<(Option<crate::loss::LossCode>, String)>> {
        let desktop = open_path(p, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(p).unwrap())), None).unwrap();
        [desktop.as_ref(), &browser as &dyn FeatureSource]
            .into_iter()
            .map(|src| src.info().notes.iter().map(|n| (n.loss, n.text.clone())).collect())
            .collect()
    };
    write_custom_srs_gpkg(&p, "CUSTOM", 0, ORIGEN_NACIONAL);
    assert_eq!(notes(&p), [vec![], vec![]]);
    let c = rusqlite::Connection::open(&p).unwrap();
    // Declared without a type, so each value stays as it is written, as another writer may leave it.
    c.execute("ALTER TABLE gpkg_spatial_ref_sys ADD COLUMN epoch", []).unwrap();
    assert_eq!(notes(&p), [vec![], vec![]]);
    for (value, shown) in [(rusqlite::types::Value::Real(2021.5), "(2021.5)"), (2021i64.into(), "(2021)"), ("x".to_string().into(), "(x)")]
    {
        c.execute("UPDATE gpkg_spatial_ref_sys SET epoch = ?1", [value]).unwrap();
        for said in notes(&p) {
            let [(code, text)] = said.as_slice() else { panic!("{shown}: {said:?}") };
            assert_eq!(*code, Some(crate::loss::LossCode::DroppedEpoch));
            assert!(text.contains("srs_id 300001") && text.contains(shown), "{text}");
        }
    }
}

/// A GeoPackage system defined in WKT2, in `definition_12_063`, is read from it: when
/// `definition` is `undefined`, empty or missing, and over a WKT1 `definition` too (OGC 12-128r19
/// F.10). An EPSG code still comes first.
#[test]
fn a_gpkg_system_defined_in_wkt2_is_read_from_it() {
    let p = dir().join("wkt2_definition.gpkg");
    // Origen-Nacional (EPSG:9377) in WKT2, as PROJ writes it, without its ID.
    let wkt2 = r#"PROJCRS["MAGNA-SIRGAS / Origen-Nacional",BASEGEOGCRS["MAGNA-SIRGAS",DATUM["Marco Geocentrico Nacional de Referencia",ELLIPSOID["GRS 1980",6378137,298.257222101,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]]],CONVERSION["Colombia Transverse Mercator",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["Latitude of natural origin",4,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",-73,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",0.9992,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",5000000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",2000000,LENGTHUNIT["metre",1],ID["EPSG",8807]]],CS[Cartesian,2],AXIS["northing (N)",north,ORDER[1],LENGTHUNIT["metre",1]],AXIS["easting (E)",east,ORDER[2],LENGTHUNIT["metre",1]]]"#;
    let xy = Coord::new(4_874_000.0, 2_580_000.0);
    let expected = crate::raster::Crs::from_epsg(9377).unwrap().transformer().unwrap().to_lonlat(xy).unwrap();
    let placed = |p: &Path| {
        for (geometry, notes) in custom_srs_reads(p) {
            assert_placed("Origen-Nacional", geometry.as_ref(), expected);
            assert!(notes.is_empty(), "{notes:?}");
        }
    };
    for definition in ["undefined", "", "  "] {
        write_wkt2_srs_gpkg(&p, definition, Some(wkt2), xy);
        placed(&p);
    }
    // A null definition, and none at all.
    write_wkt2_srs_gpkg(&p, "undefined", Some(wkt2), xy);
    rusqlite::Connection::open(&p).unwrap().execute("UPDATE gpkg_spatial_ref_sys SET definition = NULL", []).unwrap();
    placed(&p);
    rusqlite::Connection::open(&p).unwrap().execute("ALTER TABLE gpkg_spatial_ref_sys DROP COLUMN definition", []).unwrap();
    placed(&p);
    // Neither defines it: longitude/latitude, said.
    write_wkt2_srs_gpkg(&p, "undefined", Some("undefined"), xy);
    for (_, notes) in custom_srs_reads(&p) {
        assert!(notes.iter().any(|n| n.contains("srs_id 300001") && n.contains("has no EPSG code")), "{notes:?}");
    }
    // The WKT2 takes priority over a WKT1 definition: Web Mercator's, here, which would put the
    // point near 44°E.
    let mercator = crate::raster::wkt::to_wkt(crate::raster::Crs::WebMercator).unwrap();
    write_wkt2_srs_gpkg(&p, &mercator, Some(wkt2), xy);
    placed(&p);
    // A WKT2 that can't be read gives way to the WKT1, said.
    write_wkt2_srs_gpkg(&p, &mercator, Some(r#"PROJCRS["x",CONVERSION["unknown"]]"#), xy);
    for (geometry, notes) in custom_srs_reads(&p) {
        assert!(matches!(geometry, Some(Geometry::Point(c)) if (43.0..45.0).contains(&c.x)), "{geometry:?}");
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("srs_id 300001") && notes[0].contains("WKT1 definition is used"), "{notes:?}");
    }
    // An EPSG code comes before both.
    write_wkt2_srs_gpkg(&p, "undefined", Some(&mercator), xy);
    rusqlite::Connection::open(&p)
        .unwrap()
        .execute("UPDATE gpkg_spatial_ref_sys SET organization = 'EPSG', organization_coordsys_id = 9377", [])
        .unwrap();
    placed(&p);
}

/// #1677: a GeoPackage row naming EPSG:27700 whose definition gives another shift to WGS 84 places
/// its point where the same WKT in a Shapefile's `.prj` does, on the desktop and in the browser,
/// not where the code alone would. So does one whose WKT2 is a `BOUNDCRS` with another shift. A
/// GeoPackage RustGIS writes is read back by its code, with nothing to say.
#[test]
fn a_geopackage_definitions_shift_places_points_as_a_prj_does() {
    use crate::raster::wkt::tests::{WGS84_WKT2, bound_crs};
    use crate::raster::wkt::to_wkt;
    let d = dir().join("code_and_shift");
    std::fs::create_dir_all(&d).unwrap();
    // Where a Shapefile with `prj` puts `xy`.
    let from_prj = |name: &str, prj: &str, xy: Coord| {
        let p = d.join(format!("{name}.shp"));
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(xy)), vec![Value::Text(name.into())]);
        write_shapefile(&ds, &p);
        std::fs::write(p.with_extension("prj"), prj).unwrap();
        let src = open_path(&p, None).unwrap();
        assert!(src.info().notes.is_empty(), "{name}: {:?}", src.info().notes);
        match lonlat_of(src.as_ref(), src.read(&Request::all()).unwrap().features.first().and_then(|f| f.geometry.clone())) {
            Some(Geometry::Point(c)) => c,
            g => panic!("{name}: {g:?}"),
        }
    };
    // A GeoPackage whose row names EPSG `code`, with its point at `xy`.
    let geopackage = |name: &str, code: i64, definition: &str, wkt2: Option<&str>, xy: Coord| {
        let p = d.join(format!("{name}.gpkg"));
        write_wkt2_srs_gpkg(&p, definition, wkt2, xy);
        rusqlite::Connection::open(&p)
            .unwrap()
            .execute("UPDATE gpkg_spatial_ref_sys SET organization = 'EPSG', organization_coordsys_id = ?1", [code])
            .unwrap();
        p
    };
    let bng = crate::raster::wkt::tests::bng_wkt1();
    let other = bng.replace(BNG_SHIFT, "TOWGS84[375,-111,431,0,0,0,0]");
    assert_ne!(other, bng);
    let xy = Coord::new(450_000.0, 250_000.0);
    let by_code = Crs::Epsg(27700).transformer().unwrap().to_lonlat(xy).unwrap();
    // Some 4 m from where the code puts it.
    let shifted = from_prj("bng_other", &other, xy);
    assert!(metres_apart(shifted, by_code) > 1.0, "{shifted:?} {by_code:?}");
    for (geometry, notes) in custom_srs_reads(&geopackage("bng_other", 27700, &other, None, xy)) {
        assert_placed("another TOWGS84", geometry.as_ref(), shifted);
        assert!(notes.is_empty(), "{notes:?}");
    }
    assert!(metres_apart(from_prj("bng", &bng, xy), by_code) < 0.001);
    for (geometry, notes) in custom_srs_reads(&geopackage("bng", 27700, &bng, None, xy)) {
        assert_placed("the code's own TOWGS84", geometry.as_ref(), by_code);
        assert!(notes.is_empty(), "{notes:?}");
    }
    // ED50 / UTM zone 31N, near Barcelona.
    let xy = Coord::new(430_000.0, 4_580_000.0);
    let bound = bound_crs(ED50_UTM31, WGS84_WKT2, &[-100.0, -100.0, -100.0]);
    let shifted = from_prj("ed50_bound", &bound, xy);
    let by_code = Crs::Epsg(23031).transformer().unwrap().to_lonlat(xy).unwrap();
    assert!(metres_apart(shifted, by_code) > 1.0, "{shifted:?} {by_code:?}");
    let ed50 = to_wkt(Crs::Epsg(23031)).unwrap();
    for (geometry, notes) in custom_srs_reads(&geopackage("ed50_bound", 23031, &ed50, Some(&bound), xy)) {
        assert_placed("a BOUNDCRS's shift", geometry.as_ref(), shifted);
        assert!(notes.is_empty(), "{notes:?}");
    }
    // A `BOUNDCRS` to a system whose shift to WGS 84 isn't known can't be read: the point is
    // where the code puts it, and each reader says that the definition's shift isn't used.
    let unknown = bound_crs(ED50_UTM31, NAD27_WKT2, &[-100.0, -100.0, -100.0]);
    for (name, definition, said) in [
        ("ed50_unknown", "undefined", "the file's own shift to WGS 84 is set aside for EPSG:23031's, because the shift from NAD27"),
        ("ed50_unknown_wkt1", ed50.as_str(), "its WKT2 definition can't be read (the shift from NAD27"),
    ] {
        for (geometry, notes) in custom_srs_reads(&geopackage(name, 23031, definition, Some(&unknown), xy)) {
            assert_placed(name, geometry.as_ref(), by_code);
            assert_eq!(notes.len(), 1, "{name}: {notes:?}");
            assert!(notes[0].contains(said), "{name}: {notes:?}");
        }
    }
    // As RustGIS writes them: `definition` is the system's WKT, with the code's own shift.
    for code in [27700, 23031, 31467, 2056, 32631, 3857] {
        let crs = Crs::from_epsg(code).unwrap();
        let p = d.join(format!("written_{code}.gpkg"));
        let _ = std::fs::remove_file(&p);
        let xy = crs.transformer().unwrap().from_lonlat(Coord::new(5.0, 47.0)).unwrap();
        let mut ds = Dataset::new("written", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(xy)), vec![Value::Text("p".into())]);
        gpkg::write_in(&ds, &p, crs).unwrap();
        let desktop = open_path(&p, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&p).unwrap())), None).unwrap();
        for src in [desktop.as_ref(), &browser as &dyn FeatureSource] {
            assert_eq!(src.info().coordinate_system(), Some(crs), "EPSG:{code}");
            assert!(src.info().notes.is_empty(), "EPSG:{code}: {:?}", src.info().notes);
        }
    }
}

#[test]
fn flatgeobuf_round_trips_a_dataset() {
    let mut ds = Dataset::new("mixed", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer), Field::new("s", FieldType::Text)]);
    ds.fields.push(Field::new("ok", FieldType::Boolean));
    ds.fields.push(Field::new("x", FieldType::Double));
    let sq = |x: f64| vec![vec![Coord::new(x, 0.0), Coord::new(x + 1.0, 0.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 0.0)]];
    ds.push(Some(Geometry::Polygon(vec![sq(0.0)])), vec![Value::Int(7), Value::Text("a".into()), Value::Bool(true), Value::Float(1.5)]);
    ds.push(Some(Geometry::Polygon(vec![sq(5.0), sq(9.0)])), vec![Value::Null, Value::Text("b".into()), Value::Null, Value::Null]);
    let p = dir().join("rt.fgb");
    crate::io::write_path(&ds, &p).unwrap();
    let (back, _) = crate::io::read_path(&p).unwrap();
    assert_eq!(back.features.len(), 2);
    assert_eq!(back.fields.iter().map(|f| f.ty).collect::<Vec<_>>(), ds.fields.iter().map(|f| f.ty).collect::<Vec<_>>());
    let a = back.features.iter().find(|f| f.attrs[1] == Value::Text("a".into())).unwrap();
    assert_eq!(a.attrs, ds.features[0].attrs);
    let b = back.features.iter().find(|f| f.attrs[1] == Value::Text("b".into())).unwrap();
    assert_eq!(b.attrs[0], Value::Null);
    assert!(matches!(&b.geometry, Some(Geometry::Polygon(p)) if p.len() == 2));
}

#[test]
fn hostile_files_are_errors_not_panics() {
    let mut junk = vec![b"PAR1".to_vec(), b"fgb\x03fgb\x00".to_vec(), b"SQLite format 3\0".to_vec(), vec![0xff; 4096], Vec::new()];
    // Every truncation of a real file.
    let d = dir();
    let p = d.join("t.parquet");
    write_parquet(&p, true);
    let pq = std::fs::read(&p).unwrap();
    let f = d.join("t.fgb");
    write_fgb(&f);
    let fgb = std::fs::read(&f).unwrap();
    for n in (0..pq.len()).step_by(97) {
        junk.push(pq[..n].to_vec());
    }
    for n in (0..fgb.len()).step_by(89) {
        junk.push(fgb[..n].to_vec());
    }
    for bytes in junk {
        for name in ["x.parquet", "x.fgb", "x.gpkg"] {
            if let Ok(s) = open_bytes(name, bytes.clone(), None) {
                let _ = s.read(&Request::all());
                let _ = s.read(&Request { extent: Some(Extent::new(-10.0, -10.0, 10.0, 10.0)), limit: 3, own: None });
            }
        }
    }
    assert!(open_path(Path::new("nope.shp"), None).is_err());
}

/// Reads every vector file in `RUSTGIS_SAMPLE_VECTORS` (the opengeos sample data, e.g.
/// <https://source.coop/giswqs/opengeos>): `cargo test -p rustgis-data -- --ignored vector_samples --nocapture`.
#[test]
#[ignore = "needs external vector samples in RUSTGIS_SAMPLE_VECTORS"]
fn vector_samples() {
    let Ok(dir) = std::env::var("RUSTGIS_SAMPLE_VECTORS") else { return };
    let mut paths: Vec<_> =
        std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_source_name(&p.to_string_lossy())).collect();
    paths.sort();
    assert!(!paths.is_empty());
    for p in paths {
        let names = match layers(&p) {
            Ok(n) => n,
            Err(e) => {
                println!("{}: {e}", p.display());
                continue;
            }
        };
        for layer in names {
            let t = std::time::Instant::now();
            let src = match open_path(&p, Some(&layer)) {
                Ok(s) => s,
                Err(e) => {
                    println!("{} [{layer}]: {e}", p.display());
                    continue;
                }
            };
            let i = src.info();
            let open = t.elapsed();
            let e = i.extent;
            let view = Extent::new(
                e.center().x - e.width() / 8.0,
                e.center().y - e.height() / 8.0,
                e.center().x + e.width() / 8.0,
                e.center().y + e.height() / 8.0,
            );
            let t2 = std::time::Instant::now();
            let b = match src.read(&Request { extent: Some(view), limit: 200_000, own: None }) {
                Ok(b) => b,
                Err(e) => {
                    println!("{} [{layer}]: {e}", p.display());
                    continue;
                }
            };
            println!(
                "{} [{}] {} {:?} {} fields, {:?} features, {} indexed={} extent={:?} open {:?}; view: {} of {} (complete={}, skipped {}) in {:?}",
                p.file_name().unwrap().to_string_lossy(),
                i.name,
                i.format,
                i.geometry_type,
                i.fields.len(),
                i.count,
                i.crs,
                i.indexed,
                i.extent,
                open,
                b.features.len(),
                b.matched,
                b.complete,
                b.skipped,
                t2.elapsed()
            );
        }
    }
}

/// A polygon layer with every field type, a hole, a multipolygon, a feature without geometry,
/// long and clashing field names and non-ASCII text.
fn export_sample() -> Dataset {
    let mut ds = Dataset::new(
        "Parcels",
        GeometryType::Polygon,
        vec![
            Field::new("population_total", FieldType::Integer),
            Field::new("population_density", FieldType::Double),
            Field::new("name", FieldType::Text),
            Field::new("ok", FieldType::Boolean),
            Field::new("geometry", FieldType::Text),
        ],
    );
    let sq = |x: f64, y: f64, s: f64| {
        vec![Coord::new(x, y), Coord::new(x + s, y), Coord::new(x + s, y + s), Coord::new(x, y + s), Coord::new(x, y)]
    };
    ds.push(
        Some(Geometry::Polygon(vec![vec![sq(0.0, 0.0, 10.0), sq(2.0, 2.0, 2.0)]])),
        vec![Value::Int(1_234_567), Value::Float(12.5), Value::Text("Zürich — 東京".into()), Value::Bool(true), Value::Text("g".into())],
    );
    ds.push(
        Some(Geometry::Polygon(vec![vec![sq(20.0, 20.0, 1.0)], vec![sq(-30.0, -40.0, 5.0)]])),
        vec![Value::Int(-3), Value::Float(-0.25), Value::Null, Value::Bool(false), Value::Null],
    );
    ds.push(None, vec![Value::Null, Value::Null, Value::Text("no shape".into()), Value::Null, Value::Null]);
    ds
}

#[test]
fn writes_geopackage_geoparquet_and_shapefile() {
    let ds = export_sample();
    let workspace = tempfile::tempdir().unwrap();
    let d = workspace.path();
    for ext in ["gpkg", "parquet", "shp", "fgb"] {
        let p = d.join(format!("parcels.{ext}"));
        let left_out = crate::io::write_path(&ds, &p).unwrap();
        let holds_all = matches!(ext, "gpkg" | "parquet");
        assert_eq!(left_out, if holds_all { 0 } else { 1 }, "{ext}");
        let (back, _) = crate::io::read_path(&p).unwrap();
        // GeoParquet and GeoPackage keep a row without a shape; the other formats can't hold it.
        assert_eq!(back.features.len(), if holds_all { 3 } else { 2 }, "{ext}");
        assert_eq!(back.geometry_type, GeometryType::Polygon, "{ext}");
        let e = back.extent();
        assert_eq!((e.min_x, e.min_y, e.max_x, e.max_y), (-30.0, -40.0, 21.0, 21.0), "{ext}");
        let field = |name: &str| back.field_index(name).unwrap_or_else(|| panic!("{ext}: no field {name} in {:?}", back.fields));
        let pop = if ext == "shp" { field("population") } else { field("population_total") };
        let dens = if ext == "shp" { field("populati_1") } else { field("population_density") };
        let name = field("name");
        let first = back.features.iter().find(|f| f.attrs[name] == Value::Text("Zürich — 東京".into())).unwrap();
        assert_eq!(first.attrs[pop].as_f64(), Some(1_234_567.0), "{ext}");
        assert_eq!(first.attrs[dens].as_f64(), Some(12.5), "{ext}");
        assert!(matches!(&first.geometry, Some(Geometry::Polygon(p)) if p.len() == 1 && p[0].len() == 2), "{ext}: the hole is kept");
        let second = back.features.iter().find(|f| f.attrs[pop].as_f64() == Some(-3.0)).unwrap();
        assert!(matches!(&second.geometry, Some(Geometry::Polygon(p)) if p.len() == 2), "{ext}: both parts are kept");
        assert_eq!(second.attrs[name], Value::Null, "{ext}");
        if holds_all {
            // The clashing field keeps its name; the geometry column took another.
            assert_eq!(back.value(0, field("geometry")), &Value::Text("g".into()), "{ext}");
        }
    }
    // The Shapefile's companion files.
    for e in ["shx", "dbf", "prj", "cpg"] {
        assert!(d.join(format!("parcels.{e}")).exists(), "{e}");
    }
    // GeoPackage and GeoParquet keep feature ids and answer extent queries by their index.
    for ext in ["gpkg", "parquet"] {
        let s = open_path(&d.join(format!("parcels.{ext}")), None).unwrap();
        assert_eq!(s.info().count, Some(3), "{ext}");
        let b = s.read(&Request { extent: Some(Extent::new(15.0, 15.0, 25.0, 25.0)), limit: 100, own: None }).unwrap();
        assert_eq!(b.features.len(), 1, "{ext}");
        if ext == "gpkg" {
            assert_eq!(b.features[0].id, 2);
        }
    }
    // Single-file formats can replace their old exports, but GeoPackages may hold other tables.
    let mut fewer = ds.clone();
    fewer.features.truncate_rows(1);
    for ext in ["parquet", "shp"] {
        let p = d.join(format!("parcels.{ext}"));
        crate::io::write_path(&fewer, &p).unwrap();
        assert_eq!(crate::io::read_path(&p).unwrap().0.features.len(), 1, "{ext}");
    }
}

/// Whole reads retain null geometry and its attributes; spatial queries require a location.
#[test]
fn geoparquet_exports_keep_exact_values_and_remote_extent_reads() {
    let mut ds =
        Dataset::new("points", GeometryType::Point, vec![Field::new("bbox", FieldType::Text), Field::new("value", FieldType::Double)]);
    ds.push(None, vec![Value::Text("no shape".into()), Value::Float(-0.25)]);
    ds.push(
        Some(Geometry::Point(Coord::new(-89.12345678901234, 36.181582500000005))),
        vec![Value::Text("東京".into()), Value::Float(0.12345678901234568)],
    );
    ds.push(Some(Geometry::Point(Coord::new(1.2345678901234567, -12.345678901234567))), vec![Value::Null, Value::Null]);
    let bytes = parquet::write(&ds).unwrap();
    let local = open_bytes("exact.parquet", bytes.clone(), None).unwrap();
    assert_eq!(local.info().count, Some(3));
    assert_eq!(local.info().fields, ds.fields);
    assert!(local.info().notes.is_empty());
    let back = local.read(&Request::all()).unwrap();
    assert_eq!(back.features.len(), 3);
    assert!(back.complete && back.skipped == 0);
    for (got, original) in back.features.iter().zip(ds.features.iter()) {
        // Comparing WKB bytes also checks the coordinate bits, rather than numeric equality.
        assert_eq!(got.geometry.as_ref().map(wkb::encode), original.geometry.as_ref().map(wkb::encode));
        assert_eq!(got.attrs, original.attrs);
    }
    assert_eq!(back.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 3]);
    let (rows, summary, _) = visit_all(local.as_ref(), None, 256);
    assert_eq!(rows, back.features);
    assert_eq!((summary.matched, summary.skipped), (3, 0));
    let (whole, report) = materialize(local.as_ref()).unwrap();
    assert_eq!(whole.features.to_vec(), back.features);
    assert!(report.skipped == 0 && report.messages.is_empty());
    let url = "https://test.example/exact-export.parquet";
    remote::testing::serve(url, bytes);
    let source = open_driven(url);
    assert!(source.info().indexed);
    assert_eq!(source.read(&Request::all()).unwrap().features, back.features);
    // Null rows must not consume a sample slot, whether the group is partly or wholly inside.
    for (extent, matched) in [(Extent::new(-90.0, 36.0, -89.0, 37.0), 1), (Extent::new(-180.0, -90.0, 180.0, 90.0), 2)] {
        for limit in [1, 10] {
            let req = Request { extent: Some(extent), limit, own: None };
            let remote = source.read(&req).unwrap();
            let local_batch = local.read(&req).unwrap();
            assert_eq!(remote.features.len(), matched.min(limit));
            assert_eq!((remote.matched, local_batch.matched), (matched as u64, matched as u64));
            assert_eq!(remote.features, local_batch.features);
            assert_eq!(remote.complete, matched <= limit);
            if remote.complete {
                let (rows, summary, _) = visit_all(local.as_ref(), req.extent, 256);
                assert_eq!(rows, remote.features);
                assert_eq!(summary.matched, remote.matched);
            }
        }
    }
}

/// Inferred pre-1.1 boxes may be absent independently of geometry; sample actual spatial matches.
#[test]
fn geoparquet_inferred_covering_nulls_fall_back_to_geometry() {
    use arrow_array::{BinaryArray, Float64Array, RecordBatch, StructArray};
    use arrow_schema::{DataType, Field as AField, Schema};
    let point = Coord::new(-89.5, 36.5);
    let wkb = wkb::encode(&Geometry::Point(point));
    let bbox_fields = ["xmin", "ymin", "xmax", "ymax"].map(|name| Arc::new(AField::new(name, DataType::Float64, true)));
    let coords: Vec<arrow_array::ArrayRef> = [0.0, 0.0, 0.0, 0.0]
        .into_iter()
        .map(|value| Arc::new(Float64Array::from(vec![Some(value), None])) as arrow_array::ArrayRef)
        .collect();
    let bbox = StructArray::new(bbox_fields.iter().cloned().collect(), coords, None);
    let schema = Arc::new(Schema::new(vec![
        AField::new("geometry", DataType::Binary, true),
        AField::new("bbox", DataType::Struct(bbox_fields.iter().cloned().collect()), false),
    ]));
    // This is an ordinary struct column in 1.0, with no declared covering/null-presence contract.
    let geo = r#"{"version":"1.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#;
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let cols: Vec<arrow_array::ArrayRef> = vec![Arc::new(BinaryArray::from(vec![None, Some(wkb.as_slice())])), Arc::new(bbox)];
    let batch = RecordBatch::try_new(schema.clone(), cols).unwrap();
    let mut writer = ::parquet::arrow::ArrowWriter::try_new(Vec::new(), schema, Some(props)).unwrap();
    writer.write(&batch).unwrap();
    let bytes = writer.into_inner().unwrap();
    let local = open_bytes("inferred.parquet", bytes.clone(), None).unwrap();
    assert!(local.info().indexed);
    assert_eq!(local.read(&Request::all()).unwrap().features.len(), 2);
    let url = "https://test.example/inferred-covering.parquet";
    remote::testing::serve(url, bytes);
    let remote = open_driven(url);
    for extent in [Extent::new(-90.0, 36.0, -89.0, 37.0), Extent::new(-180.0, -90.0, 180.0, 90.0)] {
        for limit in [1, 10] {
            let req = Request { extent: Some(extent), limit, own: None };
            let expected = local.read(&req).unwrap();
            assert_eq!(expected.features.len(), 1);
            assert_eq!((expected.matched, expected.complete, expected.skipped), (1, true, 0));
            assert_eq!(expected.features[0].id, 2);
            let by_address = remote.read(&req).unwrap();
            assert_eq!(by_address.features, expected.features);
            assert_eq!((by_address.matched, by_address.complete, by_address.skipped), (1, true, 0));
            assert_eq!(visit_all(local.as_ref(), req.extent, 256).0, expected.features);
        }
    }
}

#[test]
fn geopackage_export_preserves_existing_database_and_wal() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("county.gpkg");
    let mut parcels = Dataset::new("parcels", GeometryType::Point, vec![]);
    parcels.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
    crate::io::write_path(&parcels, &path).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE zoning (name TEXT);
         INSERT INTO zoning VALUES ('residential');
         INSERT INTO gpkg_contents (table_name, data_type, identifier) VALUES ('zoning', 'attributes', 'zoning');",
    )
    .unwrap();
    let wal = workspace.path().join("county.gpkg-wal");
    let before = std::fs::read(&path).unwrap();
    let wal_before = std::fs::read(&wal).unwrap();
    assert!(!wal_before.is_empty());
    let mut permits = parcels.clone();
    permits.name = "permits".into();
    let result = crate::io::write_path(&permits, &path);
    assert!(result.is_err(), "export must refuse to replace an existing GeoPackage");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(std::fs::read(&wal).unwrap(), wal_before);
    let names: Vec<String> = conn
        .prepare("SELECT table_name FROM gpkg_contents ORDER BY table_name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(names, ["parcels", "zoning"]);
    assert_eq!(conn.query_row("SELECT name FROM zoning", [], |r| r.get::<_, String>(0)).unwrap(), "residential");
    // A fresh filename still exports normally, including a round trip through the reader.
    let fresh = workspace.path().join("permits.gpkg");
    crate::io::write_path(&permits, &fresh).unwrap();
    assert_eq!(crate::io::read_path(&fresh).unwrap().0.features.len(), 1);
}

#[test]
fn geopackage_export_refuses_existing_entries_and_orphaned_journals() {
    let workspace = tempfile::tempdir().unwrap();
    let ds = Dataset::new("permits", GeometryType::Point, vec![]);
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let path = workspace.path().join("county.gpkg");
        let entry = workspace.path().join(format!("county.gpkg{suffix}"));
        std::fs::write(&entry, b"existing data").unwrap();
        assert!(crate::io::write_path(&ds, &path).is_err());
        assert_eq!(std::fs::read(&entry).unwrap(), b"existing data");
        std::fs::remove_file(entry).unwrap();
        assert!(!path.exists());
        assert_eq!(std::fs::read_dir(workspace.path()).unwrap().count(), 0);
    }
    let path = workspace.path().join("directory.gpkg");
    std::fs::create_dir(&path).unwrap();
    assert!(crate::io::write_path(&ds, &path).is_err());
    assert!(path.is_dir());
}

#[cfg(unix)]
#[test]
fn geopackage_export_uses_regular_file_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let workspace = tempfile::tempdir().unwrap();
    let regular = workspace.path().join("regular");
    std::fs::write(&regular, b"control").unwrap();
    let path = workspace.path().join("permits.gpkg");
    crate::io::write_path(&Dataset::new("permits", GeometryType::Point, vec![]), &path).unwrap();
    // Compare with an ordinary file under the current umask, without changing process-wide state.
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&path), mode(&regular));
}

#[cfg(unix)]
#[test]
fn geopackage_export_preserves_destination_symlinks() {
    let workspace = tempfile::tempdir().unwrap();
    let ds = Dataset::new("permits", GeometryType::Point, vec![]);
    let target = workspace.path().join("target.gpkg");
    let path = workspace.path().join("county.gpkg");
    std::os::unix::fs::symlink(&target, &path).unwrap();
    for exists in [false, true] {
        if exists {
            std::fs::write(&target, b"existing data").unwrap();
        }
        assert!(crate::io::write_path(&ds, &path).is_err());
        assert_eq!(std::fs::read_link(&path).unwrap(), target);
        if exists {
            assert_eq!(std::fs::read(&target).unwrap(), b"existing data");
        } else {
            assert!(!target.exists());
        }
    }
}

#[test]
fn writes_points_lines_kmz_and_zipped_shapefiles() {
    let mut pts = Dataset::new("Cities", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    pts.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris".into())]);
    pts.push(Some(Geometry::MultiPoint(vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)])), vec![Value::Text("Pair".into())]);
    let mut lines = Dataset::new("Roads", GeometryType::Polyline, vec![Field::new("len", FieldType::Double)]);
    lines.push(
        Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)], vec![Coord::new(5.0, 5.0), Coord::new(6.0, 5.0)]])),
        vec![Value::Float(1e30)],
    );
    lines.push(Some(Geometry::Line(vec![vec![Coord::new(3.0, 3.0)]])), vec![Value::Float(2.0)]);
    let d = dir().join("export2");
    std::fs::create_dir_all(&d).unwrap();
    for ds in [&pts, &lines] {
        for ext in ["gpkg", "parquet", "shp"] {
            let p = d.join(format!("{}.{ext}", ds.name));
            let left_out = crate::io::write_path(ds, &p).unwrap();
            let (back, _) = crate::io::read_path(&p).unwrap();
            assert_eq!(back.geometry_type, ds.geometry_type, "{ext}");
            // A one-point line can't be a Shapefile polyline (and isn't read back from the others).
            let lost = usize::from(ds.name == "Roads");
            assert_eq!((left_out, back.features.len()), (if ext == "shp" { lost } else { 0 }, 2 - lost), "{} {ext}", ds.name);
            assert_eq!(
                back.extent(),
                ds.features.iter().take(2 - lost).filter_map(|f| f.geometry.as_ref()).fold(Extent::EMPTY, |e, g| e.union(&g.extent()))
            );
        }
    }
    // A number too large for a dBase field is null rather than cut short.
    let (roads, _) = crate::io::read_path(&d.join("Roads.shp")).unwrap();
    assert_eq!(roads.value(0, 0), &Value::Null);
    // A whole number past 2^53 would only be stored rounded, so it's null too.
    let mut ids = Dataset::new("ids", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    ids.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int((1 << 53) + 1)]);
    ids.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::Int(1 << 52)]);
    crate::io::write_path(&ids, &d.join("ids.shp")).unwrap();
    let (back, _) = crate::io::read_path(&d.join("ids.shp")).unwrap();
    assert_eq!((back.value(0, 0), back.value(1, 0)), (crate::ValueRef::Null, crate::ValueRef::Int(1 << 52)));
    // An upper-case .SHP keeps its name, so the path given is the file written.
    crate::io::write_path(&ids, &d.join("Upper.SHP")).unwrap();
    assert!(crate::io::read_path(&d.join("Upper.SHP")).is_ok());
    // No temporary files are left beside the outputs.
    assert!(std::fs::read_dir(&d).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    // KMZ: the KML zipped as doc.kml.
    let (kmz, left_out) = crate::io::write_bytes(&pts, "kmz").unwrap();
    assert_eq!(left_out, 0);
    let entries = crate::zip::read(&kmz).unwrap();
    assert_eq!(entries[0].0, "doc.kml");
    assert!(String::from_utf8_lossy(&entries[0].1).contains("<name>Paris</name>"));
    // A zipped Shapefile opens as one.
    let (zipped, _) = crate::io::write_bytes(&pts, "shp").unwrap();
    let entries = crate::zip::read(&zipped).unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(names, ["Cities.shp", "Cities.shx", "Cities.dbf", "Cities.prj", "Cities.cpg"]);
    let unzipped = d.join("unzipped");
    std::fs::create_dir_all(&unzipped).unwrap();
    for (n, b) in &entries {
        std::fs::write(unzipped.join(n), b).unwrap();
    }
    let (back, _) = crate::io::read_path(&unzipped.join("Cities.shp")).unwrap();
    assert_eq!(back.features.len(), 2);
    // Tables have no Shapefile or FlatGeobuf form, but GeoPackage and GeoParquet hold them.
    let mut table = Dataset::new("t", GeometryType::None, vec![Field::new("a", FieldType::Integer)]);
    table.push(None, vec![Value::Int(1)]);
    assert!(crate::io::write_bytes(&table, "shp").is_err());
    assert!(crate::io::write_bytes(&table, "parquet").is_ok());
    crate::io::write_path(&table, &d.join("t.gpkg")).unwrap();
    // Field names differing only in case are distinct in a dataset but not in SQLite.
    let mut cased = Dataset::new("c", GeometryType::Point, vec![Field::new("A", FieldType::Integer), Field::new("a", FieldType::Text)]);
    cased.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1), Value::Text("x".into())]);
    crate::io::write_path(&cased, &d.join("c.gpkg")).unwrap();
    let (back, _) = crate::io::read_path(&d.join("c.gpkg")).unwrap();
    assert_eq!(back.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["A", "a_1"]);
    assert_eq!(back.features[0].attrs, [Value::Int(1), Value::Text("x".into())]);
    // And the export says so, as the file has it; names kept (an id or geometry column moves
    // aside for a field) say nothing.
    assert_eq!(
        crate::io::geopackage_names_note(&cased.fields, "c.gpkg").as_ref().map(crate::loss::Note::as_str),
        Some("c.gpkg: 1 field name was changed to fit a GeoPackage (unique ignoring case): 'a' → 'a_1'")
    );
    let kept: Vec<Field> = ["fid", "geom", "a"].iter().map(|n| Field::new(*n, FieldType::Integer)).collect();
    assert_eq!(crate::io::geopackage_names_note(&kept, "k.gpkg"), None);
    // A long name shows its start and the ending that makes it unique.
    let long: Vec<Field> =
        ["Ab", "ab", "Bb", "bb"].iter().map(|n| Field::new(format!("{n}{}", "x".repeat(50)), FieldType::Integer)).collect();
    let note = crate::io::geopackage_names_note(&long, "l.gpkg").unwrap().text;
    let x = |n| "x".repeat(n);
    assert!(
        note.ends_with(&format!(
            "'ab{}…{}' → 'ab{}…{}_1', 'bb{}…{}' → 'bb{}…{}_1'",
            x(18),
            x(20),
            x(18),
            x(18),
            x(18),
            x(20),
            x(18),
            x(18)
        )),
        "{note}"
    );
    // So does one that fits until it is made unique.
    let edge: Vec<Field> = ["A".repeat(40), "a".repeat(40)].iter().map(|n| Field::new(n, FieldType::Integer)).collect();
    let note = crate::io::geopackage_names_note(&edge, "e.gpkg").unwrap().text;
    assert!(note.ends_with(&format!("'{}' → '{}…{}_1'", "a".repeat(40), "a".repeat(20), "a".repeat(18))), "{note}");
    // An empty layer writes too.
    let empty = Dataset::new("e", GeometryType::Point, vec![]);
    assert!(crate::io::write_bytes(&empty, "parquet").is_ok());
    crate::io::write_path(&empty, &d.join("e.gpkg")).unwrap();
    assert!(crate::io::write_bytes(&empty, "shp").is_err());
}

/// Compares the browser's GeoPackage reader with SQLite on every table of every `.gpkg` in
/// `RUSTGIS_SAMPLE_VECTORS`: `cargo test -p rustgis-data --release -- --ignored gpkg_mem_matches --nocapture`.
#[test]
#[ignore = "needs external GeoPackage samples in RUSTGIS_SAMPLE_VECTORS"]
fn gpkg_mem_matches_sqlite() {
    let Ok(dir) = std::env::var("RUSTGIS_SAMPLE_VECTORS") else { return };
    let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| ext(p) == "gpkg").collect();
    paths.sort();
    let (mut tables, mut differ) = (0, 0);
    for p in paths {
        let bytes = Shared(Arc::new(std::fs::read(&p).unwrap()));
        let names = match layers(&p) {
            Ok(n) => n,
            Err(e) => {
                println!("{}: {e}", p.display());
                continue;
            }
        };
        for name in names {
            tables += 1;
            let t = std::time::Instant::now();
            let mem = gpkg_mem::GpkgMemSource::open_shared(bytes.clone(), Some(&name))
                .and_then(|s| s.read(&Request::all()).map(|b| (s.info().clone(), b)));
            let ms = t.elapsed().as_millis();
            let sql = open_path(&p, Some(&name)).and_then(|s| s.read(&Request::all()).map(|b| (s.info().clone(), b)));
            match (mem, sql) {
                (Ok((mi, mut m)), Ok((si, mut s))) => {
                    m.features.sort_by_key(|f| f.id);
                    s.features.sort_by_key(|f| f.id);
                    let same =
                        m.features == s.features && mi.fields == si.fields && mi.count == si.count && mi.geometry_type == si.geometry_type;
                    differ += usize::from(!same);
                    println!("{} {name}: {} features, {ms} ms{}", p.display(), m.features.len(), if same { "" } else { "  DIFFERENT" });
                }
                (m, s) => {
                    differ += usize::from(m.is_ok() != s.is_ok());
                    println!("{} {name}: mem {:?} / sqlite {:?}", p.display(), m.err(), s.err());
                }
            }
        }
    }
    println!("{tables} tables, {differ} different");
    assert_eq!(differ, 0);
}

fn open_driven(url: &str) -> Fetching {
    Fetching(std::sync::Arc::from(open_url_blocking(url).unwrap()))
}

/// `n` × `n` points over the world, a FlatGeobuf or a GeoParquet (row groups of 2 000), larger
/// than one fetch.
fn big(n: usize, parquet: bool) -> Vec<u8> {
    let mut ds =
        Dataset::new("big", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer)]);
    // Built directly: `push` per feature is slow for this many.
    for i in 0..n {
        for j in 0..n {
            let c = Coord::new(-179.0 + 358.0 * i as f64 / n as f64, -80.0 + 160.0 * j as f64 / n as f64);
            let id = (i * n + j) as u64;
            ds.features.push_row(crate::Feature::new(
                id + 1,
                Some(Geometry::Point(c)),
                vec![Value::Text(format!("p{i}_{j}")), Value::Int(id as i64)],
            ));
        }
    }
    if !parquet {
        return fgb::write(&ds).unwrap();
    }
    // GeoParquet in row groups of 2 000 rows (with a bbox covering), as large files are written.
    use arrow_array::{BinaryArray, Float64Array, Int64Array, RecordBatch, StringArray, StructArray};
    use arrow_schema::{DataType, Field as AField, Schema};
    let pts: Vec<Coord> = ds
        .features
        .iter()
        .filter_map(|f| match f.geometry {
            Some(Geometry::Point(c)) => Some(c),
            _ => None,
        })
        .collect();
    let bbox_fields = ["xmin", "ymin", "xmax", "ymax"].map(|n| Arc::new(AField::new(n, DataType::Float64, false)));
    let coord = |f: fn(&Coord) -> f64| Arc::new(Float64Array::from(pts.iter().map(f).collect::<Vec<_>>()));
    let bbox =
        StructArray::new(bbox_fields.iter().cloned().collect(), vec![coord(|c| c.x), coord(|c| c.y), coord(|c| c.x), coord(|c| c.y)], None);
    let schema = Arc::new(Schema::new(vec![
        AField::new("name", DataType::Utf8, false),
        AField::new("value", DataType::Int64, false),
        AField::new("geometry", DataType::Binary, false),
        AField::new("bbox", DataType::Struct(bbox_fields.iter().cloned().collect()), false),
    ]));
    let wkbs: Vec<Vec<u8>> = pts.iter().map(|c| wkb::encode(&Geometry::Point(*c))).collect();
    let cols: Vec<arrow_array::ArrayRef> = vec![
        Arc::new(StringArray::from(ds.features.iter().map(|f| f.attrs[0].to_string()).collect::<Vec<_>>())),
        Arc::new(Int64Array::from(ds.features.iter().map(|f| f.attrs[1].as_f64().unwrap_or(0.0) as i64).collect::<Vec<_>>())),
        Arc::new(BinaryArray::from(wkbs.iter().map(|w| w.as_slice()).collect::<Vec<_>>())),
        Arc::new(bbox),
    ];
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"],
        "covering":{"bbox":{"xmin":["bbox","xmin"],"ymin":["bbox","ymin"],"xmax":["bbox","xmax"],"ymax":["bbox","ymax"]}}}}}"#;
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_max_row_group_row_count(Some(2_000))
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut out = Vec::new();
    let mut w = ::parquet::arrow::ArrowWriter::try_new(&mut out, schema.clone(), Some(props)).unwrap();
    w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
    w.close().unwrap();
    out
}

#[test]
fn flatgeobuf_area_temporal_filter_agrees_with_and_without_ranges() {
    let mut ds =
        Dataset::new("ordered", GeometryType::Point, vec![Field::new("issued", FieldType::DateTime), Field::new("raw", FieldType::Text)]);
    let text = Value::Text("2026-03-05T01:00:00+01:00".into());
    ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![text.clone(), text]);
    let bytes = fgb::write(&ds).unwrap();
    let url = "https://test.example/area-timestamps.fgb";
    remote::testing::serve(url, bytes.clone());
    let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
    let filter = "issued = '2026-03-05T00:00:00Z' AND raw <> '2026-03-05T00:00:00Z'";
    let (send, receive) = std::sync::mpsc::channel();
    read_url_extent(url, extent, Some(filter.into()), Vec::new(), None, Box::new(move |result| send.send(result).unwrap()));
    // test-wait: a range reader that fails to deliver its result should fail the test.
    let (ranged, _) = receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap().unwrap();
    let (fallback, _) = read_downloaded_extent(url, bytes, extent, Some(filter), &[], None).unwrap();
    for result in [ranged, fallback] {
        assert_eq!(result.features.len(), 1);
        assert_eq!(result.fields[0].ty, FieldType::DateTime);
        assert_eq!(result.fields[1].ty, FieldType::Text);
        assert_eq!(result.features.value(0, 1), &Value::Text("2026-03-05T01:00:00+01:00".into()));
    }
}

#[test]
fn vector_area_query_refuses_an_ambiguous_area_as_a_definition_query_does() {
    let c = Coord::new;
    let polar = vec![c(-180.0, 90.0), c(180.0, 90.0), c(-90.0, -90.0), c(90.0, -80.0)];
    let square = vec![c(1.0, 1.0), c(2.0, 1.0), c(2.0, 2.0), c(1.0, 2.0), c(1.0, 1.0)];
    let mut ds = Dataset::new("polar", GeometryType::Polygon, vec![Field::new("kind", FieldType::Integer)]);
    ds.crs = Some(Crs::LonLat);
    ds.push(Some(Geometry::Polygon(vec![vec![polar]])), vec![Value::Int(1)]);
    ds.push(Some(Geometry::Polygon(vec![vec![square]])), vec![Value::Int(2)]);
    let extent = Extent::new(-180.0, -90.0, 180.0, 90.0);
    for (ext, bytes) in [("fgb", fgb::write(&ds).unwrap()), ("parquet", parquet::write(&ds).unwrap())] {
        let url = format!("https://test.example/polar-area.{ext}");
        remote::testing::serve(&url, bytes.clone());
        let ranged = |filter: &str| {
            let (send, receive) = std::sync::mpsc::channel();
            read_url_extent(&url, extent, Some(filter.into()), Vec::new(), None, Box::new(move |result| send.send(result).unwrap()));
            // test-wait: a range reader that fails to deliver its result should fail the test.
            receive.recv_timeout(std::time::Duration::from_secs(5)).unwrap()
        };
        let fallback = |filter: &str| read_downloaded_extent(&url, bytes.clone(), extent, Some(filter), &[], None);
        let (loaded, _) = fallback("kind > 0").unwrap();
        assert_eq!(loaded.features.len(), 2, "{ext}");
        // A measure the expression never reaches for a row still counts it, as on the layer.
        for filter in ["$area > 0", "kind = 2 AND area('km2') > 0"] {
            let refused = crate::query::parse(filter, &loaded).unwrap_err();
            assert!(refused.contains("area is ambiguous"), "{ext}: {refused}");
            for result in [ranged(filter), fallback(filter)] {
                assert_eq!(result.unwrap_err().to_string(), refused, "{ext}: {filter}");
            }
        }
        // Without an area measure, the same rows are read.
        for result in [ranged("kind = 2"), fallback("kind = 2")] {
            assert_eq!(result.unwrap().0.features.len(), 1, "{ext}");
        }
    }
}

#[test]
fn vector_area_query_refuses_row_numbers_and_unknown_files() {
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("kind", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![Value::Int(1)]);
    let bytes = fgb::write(&ds).unwrap();
    let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
    let url = "https://test.example/numbered.fgb";
    // The file's order isn't the layer's, and there is no layer yet to number.
    let error = read_downloaded_extent(url, bytes.clone(), extent, Some("@row_number = 1"), &[], None).unwrap_err().to_string();
    assert!(error.contains("@row_number"), "{error}");
    assert!(read_downloaded_extent(url, bytes.clone(), extent, Some("kind = 1"), &[], None).is_ok());
    // A FlatGeobuf has no nested columns to read: refused, not left unread.
    let columns = ["names.primary".to_string()];
    let error = read_downloaded_extent(url, bytes.clone(), extent, None, &columns, None).unwrap_err().to_string();
    assert!(error.contains(ONLY_GEOPARQUET_COLUMNS), "{error}");
    let error = read_downloaded_extent("https://test.example/points.csv", bytes, extent, None, &[], None).unwrap_err().to_string();
    assert!(error.contains("only FlatGeobuf and GeoParquet"), "{error}");
}

#[test]
fn vector_area_query_counts_only_matching_rows() {
    let mut ds = Dataset::new("points", GeometryType::Point, vec![Field::new("kind", FieldType::Integer)]);
    for (x, kind) in [(1.0, 1), (2.0, 2), (3.0, 1)] {
        ds.push(Some(Geometry::Point(Coord::new(x, x))), vec![Value::Int(kind)]);
    }
    for (ext, bytes) in [("fgb", fgb::write(&ds).unwrap()), ("parquet", parquet::write(&ds).unwrap())] {
        let address = format!("https://test.example/where-area.{ext}");
        remote::testing::serve(&address, bytes.clone());
        let extent = Extent::new(0.0, 0.0, 4.0, 4.0);
        let req = Request { extent: Some(extent), limit: 1, own: None };
        let check = |read: &dyn Fn(Option<&str>) -> Result<Batch>| {
            let error = read(None).unwrap_err().to_string();
            assert!(error.contains("1 feature read limit"), "{ext}: {error}");
            let batch = read(Some("kind = 2")).unwrap();
            assert!(batch.complete);
            assert_eq!(batch.features.len(), 1, "{ext}");
            assert_eq!(batch.features[0].geometry, Some(Geometry::Point(Coord::new(2.0, 2.0))));
            assert_eq!(batch.features[0].attrs, [Value::Int(2)]);
        };
        let src: Arc<dyn FeatureSource> = open_url_blocking(&address).unwrap().into();
        let remote = src.remote().unwrap();
        check(&|filter| {
            let filter = filter.map(|text| AreaQuery::compile(src.as_ref(), text)).transpose()?;
            let source = src.clone();
            remote::drive_blocking(remote.clone(), Arc::new(move || source.read_url_area(&req, filter.as_ref())))
        });

        let local = open_bytes(&format!("points.{ext}"), bytes, None).unwrap();
        check(&|filter| {
            let filter = filter.map(|text| AreaQuery::compile(local.as_ref(), text)).transpose()?;
            local.read_url_area(&req, filter.as_ref())
        });
    }
}

/// A GeoParquet whose row groups' own statistics bound them, with no covering, is read by range:
/// only the row groups a view meets are fetched, with the features the file on disk gives and
/// nothing said. One whose statistics leave a group unbounded is downloaded whole instead.
#[test]
fn geoparquet_by_address_by_its_statistics() {
    // 20 strips of 2 000 points, one a row group.
    let mut groups = Vec::new();
    let mut boxes = Vec::new();
    for s in 0..20 {
        let x = f64::from(s) * 5.0;
        groups.push((0..2000).map(|i| Some(Geometry::Point(Coord::new(x + f64::from(i % 50) * 0.1, f64::from(i / 50) * 0.1)))).collect());
        boxes.push(Some([x, x + 4.9, 0.0, 3.9]));
    }
    let bytes = parquet::native_test_file(&groups, false, &boxes);
    let url = "https://test.example/native-stats.parquet";
    let sent = remote::testing::serve(url, bytes.clone());
    let src = open_driven(url);
    assert!(src.info().notes.is_empty(), "{:?}", src.info().notes);
    assert_eq!(src.info().extent, Extent::new(0.0, 0.0, 95.0 + 4.9, 3.9));
    let opened = sent.load(std::sync::atomic::Ordering::Relaxed);
    let req = Request { extent: Some(Extent::new(50.0, 0.0, 51.0, 1.0)), limit: 10_000, own: None };
    let got = src.read(&req).unwrap();
    let local = open_bytes("native-stats.parquet", bytes.clone(), None).unwrap().read(&req).unwrap();
    let ids = |b: &Batch| b.features.iter().map(|f| f.id).collect::<std::collections::BTreeSet<_>>();
    assert_eq!(got.features.len(), 121);
    assert_eq!(ids(&got), ids(&local));
    // The footer, then one row group's geometry.
    let fetched = sent.load(std::sync::atomic::Ordering::Relaxed) - opened;
    assert!(fetched < bytes.len() / 8, "fetched {fetched} of {} bytes", bytes.len());
    // Opening and reading together, footer included, take well under the whole file.
    let total = sent.load(std::sync::atomic::Ordering::Relaxed);
    assert!(total < bytes.len() / 2, "sent {total} of {} bytes", bytes.len());

    boxes[7] = None;
    let url = "https://test.example/native-stats-unbounded.parquet";
    remote::testing::serve(url, parquet::native_test_file(&groups, false, &boxes));
    let e = open_url_blocking(url).err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains(remote::READ_WHOLE), "{e}");
}

#[test]
fn flatgeobuf_and_geoparquet_by_address() {
    let d = dir();
    // The same checks as for a file on disk, read by range.
    let f = d.join("r.fgb");
    write_fgb(&f);
    remote::testing::serve("https://test.example/grid.fgb", std::fs::read(&f).unwrap());
    let src = open_driven("https://test.example/grid.fgb");
    check(&src, true);
    assert_eq!(src.info().name, "grid");
    let p = d.join("r.parquet");
    write_parquet(&p, true);
    remote::testing::serve("https://test.example/grid.parquet", std::fs::read(&p).unwrap());
    check(&open_driven("https://test.example/grid.parquet"), true);

    // Opening keeps reading the file it fetches for, even when other files push it out of those
    // kept while its bytes are on their way.
    let busy = "https://test.example/busy.fgb#busy";
    remote::testing::serve(busy, std::fs::read(&f).unwrap());
    assert_eq!(open_driven(busy).info().count, src.info().count);

    // A view of a large file fetches a small part of it, and the same features as the file on disk.
    for (name, parquet) in [("big.fgb", false), ("big.parquet", true)] {
        let bytes = big(400, parquet);
        let total = bytes.len();
        let url = format!("https://test.example/{name}");
        let sent = remote::testing::serve(&url, bytes.clone());
        let src = open_driven(&url);
        assert_eq!(src.info().count, Some(160_000), "{name}");
        let e = Extent::new(10.0, 10.0, 12.0, 12.0);
        let req = Request { extent: Some(e), limit: 10_000, own: None };
        let got = src.read(&req).unwrap();
        let local = open_bytes(name, bytes, None).unwrap().read(&req).unwrap();
        let ids = |b: &Batch| b.features.iter().map(|f| f.id).collect::<std::collections::BTreeSet<_>>();
        assert!(!got.features.is_empty() && ids(&got) == ids(&local), "{name}: {} vs {}", got.features.len(), local.features.len());
        assert_eq!(
            got.features.first().map(|f| &f.attrs),
            local.features.iter().find(|f| Some(f.id) == got.features.first().map(|g| g.id)).map(|f| &f.attrs)
        );
        let fetched = sent.load(std::sync::atomic::Ordering::Relaxed);
        assert!(fetched < total / 4, "{name}: fetched {fetched} of {total} bytes");
        // A sample of the whole file, spread over it. FlatGeobuf's runs hold one feature more than this limit.
        let s = src.read(&Request { extent: None, limit: 513, own: None }).unwrap();
        assert!(!s.complete && (500..=513).contains(&s.features.len()), "{name}: {}", s.features.len());
    }

    // Files without an index or a covering are read whole instead. Not plain.parquet: the
    // tests run at once and share this folder, and geoparquet_with_and_without_a_covering
    // writes and reads that one.
    let p = d.join("r-plain.parquet");
    write_parquet(&p, false);
    remote::testing::serve("https://test.example/plain.parquet", std::fs::read(&p).unwrap());
    let e = open_url_blocking("https://test.example/plain.parquet").err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains(remote::READ_WHOLE), "{e}");
    let mut ds = Dataset::new("x", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
    let unindexed = {
        use flatgeobuf::{FgbWriter, FgbWriterOptions, GeometryType as G};
        let mut w = FgbWriter::create_with_options("x", G::Point, FgbWriterOptions { write_index: false, ..Default::default() }).unwrap();
        w.add_feature_geom(flatgeobuf::geozero::wkb::Wkb(wkb::encode(&Geometry::Point(Coord::new(1.0, 2.0)))), |_| {}).unwrap();
        let mut out = Vec::new();
        w.write(&mut out).unwrap();
        out
    };
    remote::testing::serve("https://test.example/noindex.fgb", unindexed);
    let e = open_url_blocking("https://test.example/noindex.fgb").err().map(|e| e.to_string()).unwrap_or_default();
    assert!(e.contains(remote::READ_WHOLE), "{e}");

    // Cut short and junk: errors, never a panic or an endless read.
    let fgb = big(40, false);
    let pq = big(40, true);
    for (k, n) in (0..fgb.len()).step_by(997).enumerate() {
        let url = format!("https://test.example/cut{k}.fgb");
        remote::testing::serve(&url, fgb[..n].to_vec());
        if let Ok(s) = open_url_blocking(&url) {
            let s: std::sync::Arc<dyn FeatureSource> = std::sync::Arc::from(s);
            let _ = read_blocking(&s, &Request::all());
        }
    }
    for (k, n) in (0..pq.len()).step_by(991).enumerate() {
        let url = format!("https://test.example/cut{k}.parquet");
        remote::testing::serve(&url, pq[pq.len() - n..].to_vec());
        if let Ok(s) = open_url_blocking(&url) {
            let s: std::sync::Arc<dyn FeatureSource> = std::sync::Arc::from(s);
            let _ = read_blocking(&s, &Request::all());
        }
    }
    assert!(open_url_blocking("https://test.example/missing.fgb").is_err());
    assert!(is_remote_name("https://x.org/a/b.fgb?sig=1") && is_remote_name("http://x.org/b.geoparquet") && !is_remote_name("/tmp/a.fgb"));
    assert!(is_remote_name("s3://bucket/a/b.parquet") && !is_remote_name("s3://bucket/a/b.tif") && !is_remote_name("ftp://x.org/a.fgb"));
}

#[test]
fn login_bound_remote_files_keep_their_request_address() {
    crate::login_address::set_validator(remote::testing::validate_login);
    for (name, parquet) in [("bound-grid.fgb", false), ("bound-grid.geoparquet", true)] {
        let inner = format!("https://test.example/{name}?signature=a%2Fb#view");
        let address = crate::login_address::bind("0123456789abcdef", "https://test.example", &inner).unwrap();
        assert!(is_remote_name(&address));
        assert_eq!(url_name(&address), "bound-grid");
        remote::testing::serve(&address, big(4, parquet));
        let file = remote::file(&address);
        assert_eq!(file.url(), address);
        let source = open_driven(&address);
        assert_eq!(source.info().count, Some(16));
    }
    let image = crate::login_address::bind("0123456789abcdef", "https://test.example", "https://test.example/a.tif").unwrap();
    assert!(!is_remote_name(&image));
}

#[test]
fn flatgeobuf_stand_in_is_a_feature() {
    // The stand-in a sample passes over must pass the flatbuffers verifier, as real features do.
    let body = &fgb::STAND_IN_FOR_TESTS[4..];
    assert!(flatgeobuf::size_prefixed_root_as_feature(fgb::STAND_IN_FOR_TESTS.as_slice()).is_ok(), "{body:?}");
}

/// Writes a dataset as a Shapefile at `path` (its `.shp`), with the other files beside it.
fn write_shapefile(ds: &Dataset, path: &Path) {
    let (parts, _) = crate::io::shapefile_parts(ds).unwrap();
    for (ext, bytes) in parts {
        std::fs::write(path.with_extension(ext), bytes).unwrap();
    }
}

/// The points as a Shapefile.
fn points_shapefile(path: &Path) {
    let mut ds =
        Dataset::new("grid", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer)]);
    for (c, name, v) in points() {
        ds.push(Some(Geometry::Point(c)), vec![Value::Text(name), Value::Int(v)]);
    }
    write_shapefile(&ds, path);
}

#[test]
fn shapefile_whole_read_budgets_deleted_and_nonfinite_shapes() {
    let p = dir().join("large.shp");
    let coords = (0..8192).map(|i| Coord::new(f64::from(i) / 100.0, 1.0)).collect();
    let mut ds = Dataset::new("large", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push(Some(Geometry::MultiPoint(coords)), vec![Value::Text("row".into())]);
    write_shapefile(&ds, &p);
    let dbf = p.with_extension("dbf");
    let mut rows = std::fs::read(&dbf).unwrap();
    let start = usize::from(u16::from_le_bytes(rows[8..10].try_into().unwrap()));
    rows[start] = b'*';
    std::fs::write(&dbf, &rows).unwrap();

    for deleted in [true, false] {
        if !deleted {
            rows[start] = b' ';
            std::fs::write(&dbf, &rows).unwrap();
            let mut shp = std::fs::read(&p).unwrap();
            // File header, record header, then the multipoint prefix before its first XY pair.
            let x = 100 + 8 + 40;
            shp[x..x + 8].copy_from_slice(&f64::NAN.to_le_bytes());
            std::fs::write(&p, shp).unwrap();
        }
        let source = shp::ShpSource::open_path(&p, "large").unwrap();
        let raw = std::cell::Cell::new(0);
        let calls = std::cell::Cell::new(0);
        source
            .visit_whole_rows(
                &|bytes| {
                    calls.set(calls.get() + 1);
                    if calls.get() == 2 {
                        raw.set(bytes);
                    }
                    Ok(())
                },
                &mut |_, _| Ok(()),
            )
            .unwrap()
            .unwrap();
        // Leave room for the raw record and one quarter of the decoded coordinates.
        assert!(raw.get() > 0);
        let budget = raw.get() + (32 << 10);
        let check = |bytes| {
            if bytes > budget { Err(DataError::Format("decoded shape budget".into())) } else { Ok(()) }
        };
        let error = source.visit_whole_rows(&check, &mut |_, _| panic!("oversized row was decoded")).unwrap().unwrap_err();
        assert!(error.to_string().contains("decoded shape budget"));
    }
}

#[test]
fn shapefile_read_in_place() {
    let p = dir().join("grid.shp");
    points_shapefile(&p);
    let src = open_path(&p, None).unwrap();
    assert_eq!(src.info().format, "Shapefile");
    check(src.as_ref(), true);
    assert_eq!(shp::record_count(&p), Some(600));
}

#[test]
fn shapefile_in_place_matches_one_read_whole() {
    let d = dir().join("shp-whole");
    std::fs::create_dir_all(&d).unwrap();
    let mut lines =
        Dataset::new("roads", GeometryType::Polyline, vec![Field::new("len", FieldType::Double), Field::new("ok", FieldType::Boolean)]);
    lines.push(
        Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.5, 2.25)], vec![Coord::new(3.0, 3.0), Coord::new(4.0, 5.0)]])),
        vec![Value::Float(2.5), Value::Bool(true)],
    );
    lines.push(Some(Geometry::Line(vec![vec![Coord::new(-7.0, 8.0), Coord::new(9.0, -10.0)]])), vec![Value::Null, Value::Bool(false)]);
    let mut multi = Dataset::new("pairs", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    multi.push(Some(Geometry::MultiPoint(vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)])), vec![Value::Text("pair".into())]);
    multi.push(Some(Geometry::MultiPoint(vec![Coord::new(-3.0, 4.0)])), vec![Value::Text("one".into())]);
    for ds in [export_sample(), lines, multi] {
        let p = d.join(format!("{}.shp", ds.name));
        write_shapefile(&ds, &p);
        let (whole, _) = crate::io::read_path(&p).unwrap();
        let (inplace, report) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
        assert!(report.messages.is_empty(), "{:?}", report.messages);
        assert_eq!(inplace.geometry_type, whole.geometry_type, "{}", ds.name);
        assert_eq!(inplace.fields, whole.fields, "{}", ds.name);
        assert_eq!(inplace.features, whole.features, "{}", ds.name);
    }
}

/// A `.dbf`'s text read in place and whole alike: spaces before the text kept, the padding after it
/// dropped, and `<Null>` read as null and counted (#2059).
#[test]
fn shapefile_text_keeps_its_leading_spaces_and_counts_null_markers() {
    let d = dir().join("shp-text");
    std::fs::create_dir_all(&d).unwrap();
    let mut ds = Dataset::new("codes", GeometryType::Point, vec![Field::new("code", FieldType::Text)]);
    for (i, t) in [" 2535", "<Null>", "plain  ", "<null>"].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Text(t.into())]);
    }
    let p = d.join("codes.shp");
    write_shapefile(&ds, &p);
    let (whole, whole_report) = crate::io::read_path(&p).unwrap();
    let (inplace, report) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
    let values: Vec<Value> = whole.features.iter().map(|f| f.attrs[0].clone()).collect();
    assert_eq!(values, [Value::Text(" 2535".into()), Value::Null, Value::Text("plain".into()), Value::Null]);
    assert_eq!(inplace.features, whole.features);
    let said = "codes: 2 values written as Null were read as empty, in 'code'";
    assert!(
        whole_report.messages.iter().any(|m| m.as_str() == said && m.loss == Some(crate::loss::LossCode::AssumedNullMarker)),
        "{:?}",
        whole_report.messages
    );
    assert!(
        report.messages.iter().any(|m| m.as_str() == said && m.loss == Some(crate::loss::LossCode::AssumedNullMarker)),
        "{:?}",
        report.messages
    );

    // Text without the marker says nothing.
    let mut clean = Dataset::new("clean", GeometryType::Point, vec![Field::new("code", FieldType::Text)]);
    clean.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text(" 2535".into())]);
    let p = d.join("clean.shp");
    write_shapefile(&clean, &p);
    let (_, whole_report) = crate::io::read_path(&p).unwrap();
    let (_, report) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
    assert!(whole_report.messages.iter().chain(&report.messages).all(|m| !m.contains("written as Null")), "{:?}", report.messages);
}

#[test]
fn shapefile_in_place_counts_invalid_encoding_without_counting_literal_replacement() {
    let mut ds = Dataset::new("codes", GeometryType::Point, vec![Field::new("code", FieldType::Text)]);
    let bom = "\u{feff}city";
    let replacement = "\u{fffd}";
    for (i, text) in [bom, replacement, "broken"].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Text(text.into())]);
    }
    let p = dir().join("shp-character-encoding.shp");
    write_shapefile(&ds, &p);
    let (_, clean) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
    let changed = crate::loss::LossCode::ChangedEncoding;
    assert!(clean.messages.iter().all(|m| m.loss != Some(changed)), "{:?}", clean.messages);

    let dbf = p.with_extension("dbf");
    let mut bytes = std::fs::read(&dbf).unwrap();
    let at = bytes.windows(6).position(|field| field == b"broken").unwrap();
    // The second invalid byte follows the NUL terminator and isn't part of the value.
    bytes[at..at + 6].copy_from_slice(b"\xff\0\xff   ");
    std::fs::write(dbf, bytes).unwrap();

    let source = open_path(&p, None).unwrap();
    let batch = source.read(&Request::all()).unwrap();
    assert_eq!(batch.not_utf8, [1]);
    assert_eq!(batch.features[0].attrs, [Value::Text(bom.into())]);
    assert_eq!(batch.features[1].attrs, [Value::Text(replacement.into())]);
    assert_eq!(batch.features[2].attrs, [Value::Text(replacement.into())]);

    let (chunked, report) = materialize(source.as_ref()).unwrap();
    assert_eq!(chunked.features, batch.features.into());
    let notes: Vec<_> = report.messages.iter().filter(|m| m.loss == Some(changed)).collect();
    assert_eq!(notes.len(), 1, "{:?}", report.messages);
    assert!(notes[0].contains("1 text"), "{notes:?}");
}

/// A `.dbf` number that isn't finite (nan or inf) is read as empty in place as it is whole, and
/// said as `dropped.value` both ways; a blank one isn't counted.
#[test]
fn shapefile_in_place_says_numbers_that_arent_finite() {
    let d = dir().join("shp-nonfinite");
    std::fs::create_dir_all(&d).unwrap();
    let mut ds = Dataset::new("depths", GeometryType::Point, vec![Field::new("depth", FieldType::Double)]);
    for (i, v) in [Value::Float(1_234_567.0), Value::Float(2.5), Value::Null].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![v]);
    }
    let p = d.join("depths.shp");
    write_shapefile(&ds, &p);
    let dbf = p.with_extension("dbf");
    let mut bytes = std::fs::read(&dbf).unwrap();
    // The whole number as written (`1234567.000…`), replaced by `nan` in the same width.
    let at = bytes.windows(7).position(|w| w == b"1234567").unwrap();
    let end = at + bytes[at..].iter().position(|c| *c == b' ' || *c == 0x1A).unwrap_or(bytes.len() - at);
    bytes[at..end].fill(b' ');
    bytes[end - 3..end].copy_from_slice(b"nan");
    std::fs::write(&dbf, bytes).unwrap();
    let (whole, whole_report) = crate::io::read_path(&p).unwrap();
    let (inplace, report) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
    let values: Vec<&Value> = whole.features.iter().map(|f| &f.attrs[0]).collect();
    assert_eq!(values.iter().filter(|v| ***v == Value::Null).count(), 2, "{values:?}");
    assert!(values.contains(&&Value::Float(2.5)), "{values:?}");
    assert_eq!(inplace.features, whole.features);
    let said = "1 number isn't finite (nan or inf) and was read as empty, in 'depth'";
    for messages in [&whole_report.messages, &report.messages] {
        let notes: Vec<_> = messages.iter().filter(|m| m.contains("finite")).collect();
        assert_eq!(notes.len(), 1, "{messages:?}");
        assert!(notes[0].as_str().ends_with(said), "{messages:?}");
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedValue));
    }
    // A read of a sample (here the first and third records) counts only what it read, and says so.
    let some = open_path(&p, None).unwrap().read(&Request { limit: 2, ..Request::all() }).unwrap();
    assert!(!some.complete);
    let sampled: Vec<_> = some.notes.iter().filter(|m| m.contains("finite")).collect();
    assert_eq!(sampled.len(), 1, "{:?}", some.notes);
    assert_eq!(sampled[0].as_str(), format!("in the records read (a sample of the layer, which may hold more), {said}"));
    assert_eq!(sampled[0].loss, Some(crate::loss::LossCode::DroppedValue));
    // Finite numbers and a blank one say nothing, in place or whole.
    let p = d.join("clean.shp");
    write_shapefile(&ds, &p);
    let (_, whole_report) = crate::io::read_path(&p).unwrap();
    let (_, report) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
    let lost = |m: &crate::loss::Note| m.contains("finite") || m.loss == Some(crate::loss::LossCode::DroppedValue);
    assert!(!whole_report.messages.iter().chain(&report.messages).any(lost), "{:?}", report.messages);
}

/// Text in a `.dbf` number column that isn't a number is read as empty, in place and whole, counted
/// and said as `dropped.value`, and its feature kept. A blank value and one filled with asterisks, as a number that doesn't fit
/// its column is often written, are empty and say nothing; `<Null>` is counted and said as a
/// missing value's marker.
#[test]
fn shapefile_says_numbers_it_cannot_read() {
    let texts: [&[u8]; 5] = [b"12,50", b"12a", b"1\xff", b"*****", b"<Null>"];
    let mut ds = Dataset::new("areas", GeometryType::Point, vec![Field::new("ha", FieldType::Double)]);
    let numbers = (0..texts.len()).map(|i| Value::Float(1_234_560.0 + i as f64));
    for (i, v) in numbers.chain([Value::Null, Value::Float(2.5)]).enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![v]);
    }
    let p = dir().join("shp-unread-numbers.shp");
    write_shapefile(&ds, &p);
    let (dropped, marker) = (crate::loss::LossCode::DroppedValue, crate::loss::LossCode::AssumedNullMarker);
    // Numbers that can be read and a blank one say nothing.
    let source = open_path(&p, None).unwrap();
    assert!(source.read(&Request::all()).unwrap().unread_dates.is_empty());
    let (_, clean) = materialize(source.as_ref()).unwrap();
    assert!(clean.messages.iter().all(|m| m.loss != Some(dropped) && m.loss != Some(marker)), "{:?}", clean.messages);

    let dbf = p.with_extension("dbf");
    let mut bytes = std::fs::read(&dbf).unwrap();
    for (i, text) in texts.into_iter().enumerate() {
        // The whole number as written (`1234560.000…`), replaced by the text in the same width.
        let number = format!("{}", 1_234_560 + i);
        let at = bytes.windows(number.len()).position(|w| w == number.as_bytes()).unwrap();
        let end = at + bytes[at..].iter().position(|c| *c == b' ' || *c == 0x1A).unwrap_or(bytes.len() - at);
        bytes[at..end].fill(b' ');
        bytes[end - text.len()..end].copy_from_slice(text);
    }
    std::fs::write(&dbf, bytes).unwrap();
    let source = open_path(&p, None).unwrap();
    let batch = source.read(&Request::all()).unwrap();
    let values: Vec<Value> = batch.features.iter().map(|f| f.attrs[0].clone()).collect();
    let mut expected = vec![Value::Null; texts.len() + 1];
    expected.push(Value::Float(2.5));
    assert_eq!(values, expected);
    assert_eq!(batch.unread_dates, [3], "12,50, 12a and the bytes that aren't text");
    assert_eq!(batch.null_text, [1]);
    let (inplace, report) = materialize(source.as_ref()).unwrap();
    let (whole, whole_report) = crate::io::read_path(&p).unwrap();
    assert_eq!(whole.features, inplace.features);
    for report in [report, whole_report] {
        let notes: Vec<_> = report.messages.iter().filter(|m| m.loss == Some(dropped)).collect();
        assert_eq!(notes.len(), 1, "{:?}", report.messages);
        assert!(notes[0].as_str().ends_with("3 values aren't numbers and were read as empty, in 'ha'"), "{notes:?}");
        let notes: Vec<_> = report.messages.iter().filter(|m| m.loss == Some(marker)).collect();
        assert_eq!(notes.len(), 1, "{:?}", report.messages);
        assert!(notes[0].as_str().ends_with("1 value written as Null was read as empty, in 'ha'"), "{notes:?}");
        assert!(report.messages.iter().all(|m| m.loss != Some(crate::loss::LossCode::DroppedFeature)), "{:?}", report.messages);
    }
}

#[test]
fn shapefile_in_place_reprojects_from_its_prj() {
    let d = dir().join("shp-utm");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("paris.shp");
    let mut ds = Dataset::new("paris", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    // Paris in UTM zone 31N.
    ds.push(Some(Geometry::Point(Coord::new(451_219.33, 5_411_550.20))), vec![Value::Text("paris".into())]);
    write_shapefile(&ds, &p);
    let utm = r#"PROJCS["WGS_1984_UTM_Zone_31N",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",3.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
    std::fs::write(p.with_extension("prj"), utm).unwrap();
    let src = open_path(&p, None).unwrap();
    let e = src.info().extent;
    assert!((e.min_x - 2.335).abs() < 1e-6 && (e.min_y - 48.855).abs() < 1e-6, "{e:?}");
    assert!(src.info().notes.is_empty(), "{:?}", src.info().notes);
    // A longitude/latitude extent finds it; one beside it doesn't.
    let near =
        in_lonlat(src.as_ref(), src.read(&Request { extent: Some(Extent::new(2.0, 48.5, 2.5, 49.0)), limit: 10, own: None }).unwrap());
    let c = near.features.first().and_then(|f| f.geometry.as_ref()).and_then(Geometry::label_point).unwrap();
    assert!((c.x - 2.335).abs() < 1e-6 && (c.y - 48.855).abs() < 1e-6, "{c:?}");
    assert!(src.read(&Request { extent: Some(Extent::new(3.0, 48.5, 3.5, 49.0)), limit: 10, own: None }).unwrap().features.is_empty());
    // Without the .prj the coordinates are taken as they are, and that's said.
    std::fs::remove_file(p.with_extension("prj")).unwrap();
    let src = open_path(&p, None).unwrap();
    let said: Vec<_> = src.info().notes.iter().filter(|n| n.contains("not longitude/latitude")).collect();
    assert_eq!(said.len(), 1, "{:?}", src.info().notes);
    assert_eq!(said[0].loss, Some(crate::loss::LossCode::AssumedCrs), "assumed without a .prj");
    let (_, whole) = crate::io::read_path(&p).unwrap();
    let said: Vec<_> = whole.messages.iter().filter(|n| n.contains("not longitude/latitude")).collect();
    assert_eq!((said.len(), said.first().and_then(|n| n.loss)), (1, Some(crate::loss::LossCode::AssumedCrs)), "{:?}", whole.messages);
    // A .prj that says WGS 84 gives the system, so nothing is assumed: the same note, uncoded,
    // as a whole read says it.
    let wgs84 = r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    std::fs::write(p.with_extension("prj"), wgs84).unwrap();
    let src = open_path(&p, None).unwrap();
    let said: Vec<_> = src.info().notes.iter().filter(|n| n.contains("not longitude/latitude")).collect();
    assert_eq!(said.len(), 1, "{:?}", src.info().notes);
    assert_eq!(said[0].loss, None, "declared in the .prj");
    let (_, whole) = crate::io::read_path(&p).unwrap();
    let said: Vec<_> = whole.messages.iter().filter(|n| n.contains("not longitude/latitude")).collect();
    assert_eq!((said.len(), said.first().and_then(|n| n.loss)), (1, None), "{:?}", whole.messages);
}

#[test]
fn damaged_shapefiles_are_errors_or_skips_not_panics() {
    let d = dir().join("shp-junk");
    std::fs::create_dir_all(&d).unwrap();
    let good = d.join("good.shp");
    write_shapefile(&export_sample(), &good);
    let (shp, dbf) = (std::fs::read(&good).unwrap(), std::fs::read(good.with_extension("dbf")).unwrap());
    let p = d.join("cut.shp");
    let read_all = |p: &Path| {
        let read = || {
            if let Ok(s) = open_path(p, None) {
                let _ = s.read(&Request::all());
                let _ = s.read(&Request { extent: Some(Extent::new(-10.0, -10.0, 10.0, 10.0)), limit: 1, own: None });
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        shp::with_test_cache(d.join("indexes"), read);
        #[cfg(target_arch = "wasm32")]
        read();
    };
    std::fs::write(p.with_extension("dbf"), &dbf).unwrap();
    for n in 0..shp.len() {
        std::fs::write(&p, &shp[..n]).unwrap();
        read_all(&p);
    }
    // Every byte of the shapes flipped in turn.
    for i in 100..shp.len() {
        let mut bad = shp.clone();
        bad[i] ^= 0xA5;
        std::fs::write(&p, &bad).unwrap();
        read_all(&p);
    }
    std::fs::write(&p, &shp).unwrap();
    for n in 0..dbf.len() {
        std::fs::write(p.with_extension("dbf"), &dbf[..n]).unwrap();
        read_all(&p);
    }
    std::fs::remove_file(p.with_extension("dbf")).unwrap();
    assert!(open_path(&p, None).is_err());
}

/// Reads every Shapefile under `RUSTGIS_SAMPLE_SHAPEFILES` both ways, in place and whole, and
/// compares them: `cargo test --release -p rustgis-data -- --ignored shapefile_samples --nocapture`.
#[test]
#[ignore = "needs external Shapefile samples in RUSTGIS_SAMPLE_SHAPEFILES"]
fn shapefile_samples() {
    let Ok(dir) = std::env::var("RUSTGIS_SAMPLE_SHAPEFILES") else { return };
    fn walk(d: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("shp")) {
                out.push(p);
            }
        }
    }
    let mut paths = Vec::new();
    walk(Path::new(&dir), &mut paths);
    paths.sort();
    let mut differ = Vec::new();
    for p in paths {
        let t = std::time::Instant::now();
        let whole = crate::io::read_path(&p);
        let whole_t = t.elapsed();
        let t = std::time::Instant::now();
        let inplace = open_path(&p, None).and_then(|s| materialize(s.as_ref()));
        let inplace_t = t.elapsed();
        let (Ok((whole, _)), Ok((inplace, _))) = (&whole, &inplace) else {
            println!("{}: whole {:?} / in place {:?}", p.display(), whole.as_ref().err(), inplace.as_ref().err());
            continue;
        };
        let same_geometry = whole.features.iter().zip(inplace.features.iter()).all(|(a, b)| a.geometry == b.geometry);
        let same = whole.features == inplace.features && whole.fields == inplace.fields;
        println!(
            "{}: {} features, whole {whole_t:?}, in place {inplace_t:?}; same={same} (geometry {same_geometry}, fields {})",
            p.display(),
            whole.features.len(),
            whole.fields == inplace.fields
        );
        if !same_geometry || whole.features.len() != inplace.features.len() {
            differ.push(p.display().to_string());
        }
    }
    assert!(differ.is_empty(), "{differ:?}");
}

#[test]
fn shapefile_in_place_keeps_large_whole_numbers_exact() {
    let d = dir().join("shp-ids");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("ids.shp");
    let mut ds = Dataset::new("ids", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
    for i in 0..5 {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Int(i)]);
    }
    write_shapefile(&ds, &p);
    // The id column (18 digits, no decimals) as another program writes it: values past f64's
    // exact integers, whole ones written with a point or exponent, and one that isn't whole.
    let mut dbf = std::fs::read(p.with_extension("dbf")).unwrap();
    let (header, row) = (u16::from_le_bytes([dbf[8], dbf[9]]) as usize, u16::from_le_bytes([dbf[10], dbf[11]]) as usize);
    for (i, text) in ["123456789012345678", "-98765432109876543", "12.0", "1e3", "12.5"].iter().enumerate() {
        let at = header + i * row + 1;
        dbf[at..at + 18].copy_from_slice(format!("{text:>18}").as_bytes());
    }
    std::fs::write(p.with_extension("dbf"), &dbf).unwrap();
    let src = open_path(&p, None).unwrap();
    assert_eq!(src.info().fields[0].ty, FieldType::Integer);
    let got: Vec<Value> = src.read(&Request::all()).unwrap().features.into_iter().map(|f| f.attrs[0].clone()).collect();
    assert_eq!(
        got,
        vec![
            Value::Int(123_456_789_012_345_678),
            Value::Int(-98_765_432_109_876_543),
            Value::Int(12),
            Value::Int(1000),
            Value::Float(12.5)
        ]
    );
    let (whole, _) = crate::io::read_path(&p).unwrap();
    assert_eq!(whole.fields[0].ty, FieldType::Double, "12.5 must survive a later save");
    let ids: Vec<_> = whole.features.iter().map(|f| f.attrs[0].clone()).collect();
    assert_eq!(ids, got);
}

#[test]
fn geojson_read_in_place() {
    let mut ds =
        Dataset::new("grid", GeometryType::Point, vec![Field::new("name", FieldType::Text), Field::new("value", FieldType::Integer)]);
    for (c, name, v) in points() {
        ds.push(Some(Geometry::Point(c)), vec![Value::Text(name), Value::Int(v)]);
    }
    let p = dir().join("grid.geojson");
    crate::io::write_path(&ds, &p).unwrap();
    let src = open_path(&p, None).unwrap();
    assert_eq!(src.info().format, "GeoJSON");
    check(src.as_ref(), false);
}

#[test]
fn geojson_in_place_rejects_partial_collections_with_a_notice() {
    let text = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{},"geometry":{"type":"GeometryCollection","geometries":[
            {"type":"Point","coordinates":[1,2]},
            {"type":"Polygon","coordinates":[[[0,0],[4,0],[4,4],[0,0]]]}
        ]}},
        {"type":"Feature","properties":{},"geometry":{"type":"GeometryCollection","geometries":[
            {"type":"Point","coordinates":[8,9]}
        ]}}
    ]}"#;
    let p = dir().join("collections.geojson");
    std::fs::write(&p, text).unwrap();
    let (whole, report) = crate::io::read_geojson(text, "x").unwrap();
    assert_eq!(whole.features.len(), 1);
    assert_eq!(report.skipped, 1);
    for in_memory in [crate::io::BYTES_FLOOR, 0] {
        let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
        assert_eq!(src.info().count, Some(1));
        assert_eq!(src.skipped_at_open(), 1);
        assert_eq!(src.info().notes.texts().collect::<Vec<_>>(), ["1 feature had unreadable geometry"]);
        let (ds, streamed_report) = materialize(&src).unwrap();
        assert_eq!(ds.features, whole.features);
        assert_eq!(streamed_report.skipped, report.skipped);
        assert_eq!(streamed_report.messages, report.messages.clone().prefixed("x"));
    }
    std::fs::remove_file(p).unwrap();
}

#[test]
fn geojson_in_place_matches_one_read_whole() {
    let d = dir().join("geojson-whole");
    std::fs::create_dir_all(&d).unwrap();
    // Types widened over features, a feature with geometry that can't be read (its properties
    // still count), one without geometry, mixed kinds, nested values and repeated keys.
    let mixed = r#"{"features":[
        {"type":"Feature","properties":{"a":1,"b":null,"n":{"x":[1,2]}},"geometry":{"type":"Point","coordinates":[1,2]}},
        {"type":"Feature","properties":{"a":2.5,"c":"x"},"geometry":{"type":"Nope"}},
        {"type":"Feature","properties":{"c":true,"d":null},"geometry":null},
        {"type":"Feature","properties":{"a":3},"geometry":{"type":"Polygon","coordinates":[[[0,0],[4,0],[4,4],[0,0]],[[1,1],[2,1],[2,2],[1,1]]]}},
        {"type":"Feature","properties":{"b":"t"},"geometry":{"type":"MultiLineString","coordinates":[[[0,0],[1,1]],[[5,5],[6,7]]]}},
        null,
        {"type":"Feature","properties":{},"geometry":{"type":"MultiPoint","coordinates":[[9,9],[8,8]]}}
    ],"type":"FeatureCollection","name":"m"}"#;
    let docs = [("mixed.geojson", mixed.to_string()), ("parcels.json", crate::io::to_geojson(&export_sample()).to_string())];
    for ((file, text), in_memory) in docs.iter().flat_map(|d| [(d, crate::io::BYTES_FLOOR), (d, 0)]) {
        let p = d.join(file);
        std::fs::write(&p, text).unwrap();
        let (whole, whole_report) = crate::io::read_geojson(text, "x").unwrap();
        // Scanned in memory, and through a buffer, as a file too large to hold is.
        let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
        let (inplace, report) = materialize(&src).unwrap();
        assert_eq!(inplace.fields, whole.fields, "{file}");
        assert_eq!(inplace.geometry_type, whole.geometry_type, "{file}");
        assert_eq!(inplace.features, whole.features, "{file}");
        assert_eq!(report.messages.len(), whole_report.messages.len(), "{file}: {:?}", report.messages);
        // Extent reads skip features without geometry, and find each by its box.
        let b = src.read(&Request { extent: Some(Extent::new(0.5, 0.5, 1.5, 2.5)), limit: 100, own: None }).unwrap();
        assert!(b.features.iter().all(|f| f.geometry.is_some()), "{file}");
    }
    // Not a FeatureCollection, or not GeoJSON: not read in place.
    for (file, text) in [
        ("one.geojson", r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}"#),
        ("bare.geojson", r#"{"type":"Point","coordinates":[1,2]}"#),
        ("topo.json", r#"{"type":"Topology","objects":{},"arcs":[]}"#),
        ("list.json", "[1, 2]"),
        ("trailing.geojson", r#"{"type":"FeatureCollection","features":[]} {"#),
    ] {
        let p = d.join(file);
        std::fs::write(&p, text).unwrap();
        assert!(open_path(&p, None).is_err() && geojson::GeoJsonSource::open_with(&p, "x", 0).is_err(), "{file}");
    }
}

/// A GeoJSON FeatureCollection of Arnhem's municipal outline's box and a point in RD New
/// (EPSG:28992), `crs` being what the file declares (left out for `None`).
fn rd_geojson(crs: Option<&str>) -> String {
    let crs = crs.map(|c| format!(r#""crs":{c},"#)).unwrap_or_default();
    format!(
        r#"{{"type":"FeatureCollection","name":"arnhem",{crs}"features":[
        {{"type":"Feature","properties":{{"n":"area"}},"geometry":{{"type":"Polygon","coordinates":[[[183548,438459],[196442,438459],[196442,454549],[183548,454549],[183548,438459]]]}}}},
        {{"type":"Feature","properties":{{"n":"point"}},"geometry":{{"type":"Point","coordinates":[188000,445000]}}}}]}}"#
    )
}

fn named(name: &str) -> String {
    format!(r#"{{"type":"name","properties":{{"name":"{name}"}}}}"#)
}

/// What a GeoJSON text reads as through every path: whole, and in place scanned in memory and
/// through a buffer; the paths must agree. Returns the dataset, its messages and the source's
/// `info.crs`.
fn geojson_paths(file: &str, text: &str) -> (Dataset, Vec<String>, String) {
    let d = dir().join("geojson-crs");
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(file);
    std::fs::write(&p, text).unwrap();
    let (whole, report) = crate::io::read_geojson(text, "x").unwrap();
    for in_memory in [crate::io::BYTES_FLOOR, 0] {
        let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
        let (inplace, in_report) = materialize(&src).unwrap();
        assert_eq!(inplace.features, whole.features, "{file}");
        assert_eq!(inplace.crs, whole.crs, "{file}");
        assert_eq!(inplace.crs_incomplete, whole.crs_incomplete, "{file}");
        assert_eq!(inplace.geometry_type, whole.geometry_type, "{file}");
        assert_eq!(report.skipped, in_report.skipped, "{file}");
        let strip = |m: &crate::loss::Notes| m.iter().map(|m| m.text.trim_start_matches("x: ").to_string()).collect::<Vec<_>>();
        assert_eq!(strip(&report.messages), strip(&in_report.messages), "{file}");
        // The extent a source says is that of the features it reads (those that convert).
        assert_eq!(src.info().extent, whole.lonlat_extent(), "{file}");
        assert_eq!(inplace.held_in, whole.held_in, "{file}");
        assert_eq!(src.info().count, Some(whole.features.len() as u64), "{file}");
        assert_eq!(src.info().coordinate_system(), whole.crs, "{file}");
    }
    let src = geojson::GeoJsonSource::open_with(&p, "x", crate::io::BYTES_FLOOR).unwrap();
    // In longitude/latitude, for the tests to say where its features are: it holds them in its
    // declared system, as the file does. One with no place there is without geometry in this copy.
    (whole.in_lonlat_leaving_out().unwrap().0.into_owned(), report.messages.texts().map(str::to_string).collect(), src.info().crs.clone())
}

fn in_arnhem(e: &Extent) -> bool {
    (5.8..6.0).contains(&e.min_x) && (5.8..6.0).contains(&e.max_x) && (51.9..52.1).contains(&e.min_y) && (51.9..52.1).contains(&e.max_y)
}

#[test]
fn geojson_legacy_crs_is_honoured_by_both_paths() {
    // The issue #930 declaration, and the other ways EPSG:28992 is named.
    for name in [
        "urn:ogc:def:crs:EPSG::28992",
        "urn:ogc:def:crs:EPSG:6.6:28992",
        "EPSG:28992",
        "epsg:28992",
        "http://www.opengis.net/def/crs/EPSG/0/28992",
    ] {
        let (ds, messages, info_crs) = geojson_paths("rd.geojson", &rd_geojson(Some(&named(name))));
        assert!(in_arnhem(&ds.extent()), "{name}: {:?}", ds.extent());
        assert_eq!(ds.crs, Some(crate::raster::Crs::Epsg(28992)), "{name}");
        assert_eq!(info_crs, "EPSG:28992", "{name}");
        assert!(messages.is_empty(), "{name}: {messages:?}");
        assert!(!ds.crs_incomplete);
        assert_eq!(ds.geometry_type, GeometryType::Polygon);
    }
    // Reads in place go by the layer's own coordinates: a window of longitude/latitude finds the
    // features, one elsewhere finds none.
    let p = dir().join("geojson-crs").join("rd.geojson");
    for in_memory in [crate::io::BYTES_FLOOR, 0] {
        let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
        let at = |e: Extent| src.read(&Request { extent: Some(e), limit: 100, own: None }).unwrap().features.len();
        assert_eq!(at(Extent::new(5.85, 51.95, 5.86, 51.96)), 1, "the polygon only");
        assert_eq!(at(Extent::new(5.95, 52.02, 5.96, 52.03)), 1, "the polygon only");
        assert_eq!(at(Extent::new(5.8, 51.9, 6.0, 52.1)), 2);
        assert_eq!(at(Extent::new(0.0, 0.0, 1.0, 1.0)), 0);
        assert_eq!(at(Extent::new(500000.0, 438459.0, 600000.0, 454549.0)), 0, "the file's coordinates aren't lon/lat");
    }
}

#[test]
fn geojson_without_a_crs_or_in_lonlat_is_unchanged() {
    let fc = |crs: &str| {
        format!(
            r#"{{"type":"FeatureCollection",{crs}"features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Polygon","coordinates":[[[5.8,51.9],[6.0,51.9],[6.0,52.1],[5.8,52.1],[5.8,51.9]]]}}}},
            {{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[-122.5,37.75]}}}}]}}"#
        )
    };
    let wgs84 = [
        String::new(),
        r#""crs":null,"#.to_string(),
        format!(r#""crs":{},"#, named("urn:ogc:def:crs:OGC:1.3:CRS84")),
        format!(r#""crs":{},"#, named("urn:ogc:def:crs:OGC::CRS84")),
        format!(r#""crs":{},"#, named("OGC::CRS84")),
        format!(r#""crs":{},"#, named("OGC:1.3:CRS84")),
        format!(r#""crs":{},"#, named("OGC:CRS84")),
        format!(r#""crs":{},"#, named("CRS84")),
        format!(r#""crs":{},"#, named("http://www.opengis.net/def/crs/OGC/1.3/CRS84")),
        format!(r#""crs":{},"#, named("EPSG:4326")),
        format!(r#""crs":{},"#, named("urn:ogc:def:crs:EPSG::4326")),
    ];
    let (base, _, _) = geojson_paths("plain.geojson", &fc(""));
    assert_eq!(base.extent(), Extent::new(-122.5, 37.75, 6.0, 52.1));
    for crs in &wgs84 {
        let (ds, messages, info_crs) = geojson_paths("wgs84.geojson", &fc(crs));
        assert_eq!(ds.features, base.features, "{crs}: not a coordinate moved");
        assert_eq!(ds.crs, None, "{crs}");
        assert_eq!(info_crs, "EPSG:4326", "{crs}");
        assert!(messages.is_empty(), "{crs}: {messages:?}");
        assert!(!ds.crs_incomplete);
    }
}

#[test]
fn geojson_geographic_crs_keeps_x_y_order() {
    // ETRS89 (EPSG:4258) is latitude/longitude in EPSG, but a legacy GeoJSON crs still gives
    // longitude, latitude: the point stays in the Netherlands, not at 52 E 5.9 N.
    let text = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::4258"}},
        "features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[5.9,52.0]}}]}"#;
    let (ds, messages, info_crs) = geojson_paths("etrs89.geojson", text);
    assert!(messages.is_empty(), "{messages:?}");
    assert_eq!(ds.crs, Some(crate::raster::Crs::Epsg(4258)));
    assert_eq!(info_crs, "EPSG:4258");
    let Some(Geometry::Point(c)) = ds.features.first().and_then(|f| f.geometry.clone()) else { panic!("a point") };
    assert!((c.x - 5.9).abs() < 1e-3 && (c.y - 52.0).abs() < 1e-3, "{c:?}");
}

#[test]
fn geojson_crs_not_understood_is_said_and_coordinates_kept() {
    let long = "x".repeat(100_000);
    let declared = [
        (r#"{"type":"link","properties":{"href":"http://example.com/crs","type":"proj4"}}"#.to_string(), "of type \"link\""),
        (named("urn:ogc:def:crs:OGC:1.3:CRS83"), "CRS83"),
        (named("EPSG:1"), "EPSG:1"),
        (named("EPSG:99999999999"), "EPSG:99999999999"),
        (named("EPSG:abc"), "EPSG:abc"),
        (named("Amersfoort / RD New"), "Amersfoort"),
        (named("VN-2000 / UTM zone 48N EPSG:28992"), "VN-2000"),
        (named("OGC:CRS84:EPSG"), "OGC:CRS84:EPSG"),
        (named("x:EPSG:28992"), "x:EPSG:28992"),
        (named("urn:ogc:def:crs:EPSG::28992:extra"), "extra"),
        (named("urn:x:EPSG:6.6:28992"), "urn:x"),
        (named("http://example.com/def/crs/EPSG/0/28992"), "example.com"),
        (named("EPSG:28992:28992"), "EPSG:28992:28992"),
        (named("+proj=utm +zone=31 +datum=WGS84 EPSG"), "+proj=utm"),
        (named("PROJCS[\\\"RD\\\",EPSG]"), "PROJCS"),
        (named(&format!("EPSG:28992{long}")), "…"),
        (r#"{"type":"name","properties":{"name":28992}}"#.to_string(), "of type \"name\""),
        (r#"{"type":"name","properties":{}}"#.to_string(), "of type \"name\""),
        (r#"{"type":"name"}"#.to_string(), "of type \"name\""),
        (r#"{"type":5}"#.to_string(), "of an unknown shape"),
        (r#"{}"#.to_string(), "of an unknown shape"),
        (r#""EPSG:28992""#.to_string(), "of an unknown shape"),
        (r#"28992"#.to_string(), "of an unknown shape"),
        (r#"true"#.to_string(), "of an unknown shape"),
        (r#"["EPSG:28992"]"#.to_string(), "of an unknown shape"),
        (r#"[[[[[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]]]]]"#.to_string(), "of an unknown shape"),
        (format!(r#"{{"type":"{long}"}}"#), "…"),
    ];
    for (crs, shown) in &declared {
        let (ds, messages, info_crs) = geojson_paths("odd.geojson", &rd_geojson(Some(crs)));
        // Not taken as WGS 84 without saying so: one message naming the declaration.
        assert_eq!(messages.len(), 1, "{crs:.60}: {messages:?}");
        assert!(messages[0].starts_with("GeoJSON crs ") && messages[0].contains(shown), "{crs:.60}: {}", messages[0]);
        assert!(messages[0].contains("longitude/latitude"), "{}", messages[0]);
        assert!(messages[0].len() < 400, "a declaration is clipped in a message: {}", messages[0].len());
        // Read as they are, nothing converted or lost.
        assert_eq!(ds.features.len(), 2, "{crs:.60}");
        assert_eq!(ds.extent(), Extent::new(183548.0, 438459.0, 196442.0, 454549.0), "{crs:.60}");
        assert_eq!(ds.crs, None);
        assert_eq!(info_crs, "EPSG:4326");
    }
}

#[test]
fn geojson_crs_is_read_only_from_the_feature_collection() {
    // Not part of the legacy text: on a feature, a geometry or a lone Feature. Ignored, quietly.
    let crs = named("EPSG:28992");
    let docs = [
        format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","crs":{crs},"properties":{{}},"geometry":{{"type":"Point","coordinates":[188000,445000]}}}}]}}"#
        ),
        format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[188000,445000],"crs":{crs}}}}}]}}"#
        ),
        format!(r#"{{"type":"Feature","crs":{crs},"properties":{{}},"geometry":{{"type":"Point","coordinates":[188000,445000]}}}}"#),
        format!(r#"{{"type":"Point","coordinates":[188000,445000],"crs":{crs}}}"#),
    ];
    for text in &docs {
        let (ds, report) = crate::io::read_geojson(text, "x").unwrap();
        assert!(report.messages.is_empty(), "{text}");
        assert_eq!(ds.crs, None, "{text}");
        assert_eq!(ds.extent(), Extent::new(188000.0, 445000.0, 188000.0, 445000.0), "{text}");
    }
    // A FeatureCollection whose features aren't an array is read whole, its crs still honoured.
    let (ds, report) = crate::io::read_geojson(&format!(r#"{{"type":"FeatureCollection","crs":{crs},"features":7}}"#), "x").unwrap();
    assert!(ds.features.is_empty() && report.messages.is_empty());
}

/// Heights are read in place as they are whole, in a system the file names too, by a read of a box
/// and of a few rows; numbers past the height are said dropped (#726).
#[test]
fn geojson_heights_are_read_in_place() {
    let text = |crs: &str, more: &str| {
        format!(
            r#"{{"type":"FeatureCollection","crs":{},"features":[
            {{"type":"Feature","properties":{{"n":1}},"geometry":{{"type":"LineString","coordinates":[[5,5,0{more}],[5,5,7.5],[6,6]]}}}},
            {{"type":"Feature","properties":{{"n":2}},"geometry":{{"type":"LineString","coordinates":[[8,8],[9,9]]}}}}]}}"#,
            named(crs)
        )
    };
    let whole = Extent::new(-180.0, -90.0, 180.0, 90.0);
    for crs in ["OGC:CRS84", "EPSG:32632"] {
        // `geojson_paths` compares both reads' rows, heights included, and their notices.
        assert!(geojson_paths("heights.geojson", &text(crs, "")).1.is_empty(), "{crs}");
        let src = geojson::GeoJsonSource::open_with(&dir().join("geojson-crs").join("heights.geojson"), "x", 0).unwrap();
        assert!(!src.info().zm_dropped, "{crs}");
        // The box in the file's own system: longitude and latitude's whole world has no place in UTM.
        let own = Some((src.coord_crs(), Extent::new(0.0, 0.0, 10.0, 10.0)));
        let rows = src.read(&Request { extent: Some(whole), limit: 10, own }).unwrap().features;
        let z = rows[0].zm().and_then(crate::Zm::z).unwrap();
        assert!(z[..2] == [0.0, 7.5] && z[2].is_nan() && rows[1].zm().is_none(), "{crs}: {rows:?}");
    }
    let (_, said, _) = geojson_paths("measured.geojson", &text("OGC:CRS84", ",42"));
    assert!(said.len() == 1 && said[0].starts_with("1 feature had a position with more numbers than x, y and a height"), "{said:?}");
    let src = geojson::GeoJsonSource::open_with(&dir().join("geojson-crs").join("measured.geojson"), "x", 0).unwrap();
    assert!(src.info().zm_dropped);
}

#[test]
fn geojson_features_that_cant_be_converted_are_kept_and_said() {
    // A coordinate the declared system can't convert (UTM 1e9 m east), or converts to beyond
    // longitude/latitude (Web Mercator 1e9 m east is longitude 8983°): the feature is kept as the
    // file holds it, said, and doesn't draw; the data is unchanged, so a projection can still be
    // defined, and it is reported as `dropped.geometry` (#2032 C2f-4b, #4200).
    for (crs, good, bad) in [("EPSG:32617", "[500000,4649776]", "[1e9,0,30]"), ("EPSG:3857", "[1000000,6000000]", "[1e9,0,30]")] {
        let text = format!(
            r#"{{"type":"FeatureCollection","crs":{},"features":[
            {{"type":"Feature","properties":{{"n":1}},"geometry":{{"type":"Point","coordinates":{good}}}}},
            {{"type":"Feature","properties":{{"n":2}},"geometry":{{"type":"Point","coordinates":{bad}}}}},
            {{"type":"Feature","properties":{{"n":3}},"geometry":{{"type":"Point","coordinates":{good}}}}}]}}"#,
            named(crs)
        );
        let (ds, messages, info_crs) = geojson_paths("far.geojson", &text);
        assert_eq!(ds.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 3], "{crs}: ids are the features' places in the file");
        // UTM can't convert it; Web Mercator converts it to beyond longitude/latitude, where it
        // draws out of place, and says that.
        let expected = if crs == "EPSG:32617" {
            format!("one of the features has a place in {crs} that can't be given in longitude/latitude: it is kept as the file holds it")
        } else {
            format!("coordinates that come out beyond longitude/latitude once converted from {crs}")
        };
        assert!(messages.iter().any(|m| m.contains(&expected)), "{crs}: {messages:?}");
        assert_eq!(info_crs, crs);
        assert!(!ds.crs_incomplete, "{crs}: the coordinate system is kept");
        let Some(Geometry::Point(c)) = ds.features.first().and_then(|f| f.geometry.clone()) else { panic!("a point") };
        assert!(c.x.abs() < 180.0 && c.y.abs() < 90.0, "{crs}: {c:?}");
        if crs == "EPSG:32617" {
            assert!((c.x + 81.0).abs() < 1e-6 && (c.y - 42.0).abs() < 1e-3, "{c:?}");
        }
    }
}

/// Features kept as the file holds them though a place of theirs can't be given in
/// longitude/latitude are a `dropped.geometry` loss, read whole and in place (#4200); features that
/// all place say nothing, and those that convert beyond longitude/latitude are only a plain note.
#[test]
fn geojson_unplaced_features_are_a_coded_loss() {
    use crate::loss::LossCode::DroppedGeometry;
    let feature = |at: &str| format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":{at}}}}}"#);
    let collection = |crs: &str, at: &[&str]| {
        let features: Vec<String> = at.iter().map(|a| feature(a)).collect();
        format!(r#"{{"type":"FeatureCollection","crs":{},"features":[{}]}}"#, named(crs), features.join(","))
    };
    let d = dir().join("geojson-unplaced-coded");
    std::fs::create_dir_all(&d).unwrap();
    let reads = |file: &str, text: &str| {
        let p = d.join(file);
        std::fs::write(&p, text).unwrap();
        let mut all = vec![crate::io::read_geojson(text, "x").unwrap().1];
        for in_memory in [crate::io::BYTES_FLOOR, 0] {
            let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
            all.push(materialize(&src).unwrap().1);
        }
        all
    };
    let coded = |report: &crate::ReadReport| report.messages.iter().filter(|m| m.loss == Some(DroppedGeometry)).count();
    // One feature of three can't be placed: one coded note, saying so.
    let some = collection("EPSG:32617", &["[500000,4649776]", "[1e9,0,30]", "[500000,4649776]"]);
    for report in reads("some.geojson", &some) {
        assert_eq!(coded(&report), 1, "{:?}", report.messages);
        let note = report.messages.iter().find(|m| m.loss == Some(DroppedGeometry)).unwrap();
        assert!(note.contains("can't be given in longitude/latitude"), "{note:?}");
    }
    // None can: the note that points to Define Projection is coded too.
    let none = collection("EPSG:32617", &["[1e9,0]", "[2e9,0]"]);
    for report in reads("none.geojson", &none) {
        assert_eq!(coded(&report), 1, "{:?}", report.messages);
        assert!(report.messages.iter().any(|m| m.contains("Define Projection can set the right one")), "{:?}", report.messages);
    }
    // All place: no such notice.
    let clean = collection("EPSG:32617", &["[500000,4649776]", "[500100,4649776]"]);
    for report in reads("clean.geojson", &clean) {
        assert_eq!(coded(&report), 0, "{:?}", report.messages);
    }
    // Web Mercator 1e9 m east converts to beyond longitude/latitude: a "may draw out of place" note, not a loss.
    let beyond = collection("EPSG:3857", &["[1000000,6000000]", "[1e9,0]"]);
    for report in reads("beyond.geojson", &beyond) {
        assert_eq!(coded(&report), 0, "{:?}", report.messages);
        assert!(report.messages.iter().any(|m| m.contains("beyond longitude/latitude")), "{:?}", report.messages);
    }
}

/// A point in Web Mercator that converts, one that doesn't (longitude 8983°), and a polygon.
const MERC_OK: &str = r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1000000,6000000]}}"#;
const MERC_BAD: &str = r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1e9,0]}}"#;
const MERC_POLY: &str = r#"{"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[1000000,6000000],[1100000,6000000],[1100000,6100000],[1000000,6000000]]]}}"#;

fn merc_collection(features: &[&str]) -> String {
    format!(r#"{{"type":"FeatureCollection","crs":{},"features":[{}]}}"#, named("EPSG:3857"), features.join(","))
}

#[test]
fn geojson_kept_unplaced_features_set_the_geometry_type() {
    // Features kept with no place in longitude/latitude are the file's: they count toward its
    // geometry type, the same both ways.
    let (ds, _, _) = geojson_paths("kinds.geojson", &merc_collection(&[MERC_BAD, MERC_POLY, MERC_BAD]));
    assert_eq!(ds.geometry_type, GeometryType::Point);
    assert_eq!(ds.features.len(), 3);
    // Nothing in its place: kept, said as coordinates its system puts beyond longitude/latitude,
    // and a projection can still be defined.
    let (ds, messages, _) = geojson_paths("none.geojson", &merc_collection(&[MERC_BAD, MERC_BAD]));
    assert_eq!(ds.geometry_type, GeometryType::Point);
    assert!(ds.features.len() == 2 && !ds.crs_incomplete);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("coordinates that come out beyond longitude/latitude once converted from EPSG:3857"), "{}", messages[0]);
}

#[test]
fn geojson_reads_in_longitude_latitude_leave_out_unplaced_features() {
    // Unplaceable features at every other place are in a whole read; a read of a box in
    // longitude/latitude leaves them out, as they meet none.
    let text = merc_collection(&[MERC_BAD, MERC_OK, MERC_BAD, MERC_OK, MERC_BAD, MERC_OK]);
    let p = dir().join("geojson-crs").join("alternating.geojson");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, &text).unwrap();
    for in_memory in [crate::io::BYTES_FLOOR, 0] {
        let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
        assert_eq!(src.info().count, Some(6));
        let all = src.read(&Request { extent: None, limit: 100, own: None }).unwrap();
        assert_eq!((all.features.len(), all.matched, all.skipped, all.complete), (6, 6, 0, true));
        // Around the placeable ones (about 9°E, 47°N): those alone, and a sample of two of them
        // says it matched three.
        let around = Some(Extent { min_x: 8.0, min_y: 46.0, max_x: 10.0, max_y: 48.0 });
        let near = src.read(&Request { extent: around, limit: 100, own: None }).unwrap();
        assert_eq!((near.features.len(), near.matched, near.skipped, near.complete), (3, 3, 0, true));
        let ids: Vec<u64> = near.features.iter().map(|f| f.id).collect();
        assert_eq!(ids, [2, 4, 6]);
        let some = src.read(&Request { extent: around, limit: 2, own: None }).unwrap();
        assert_eq!((some.features.len(), some.matched, some.skipped, some.complete), (2, 3, 0, false));
    }
}

#[test]
fn geojson_a_kept_unplaced_feature_does_not_use_up_a_sample() {
    // A line with no place in longitude/latitude whose own box meets the view, ahead of a point
    // in it: a read of one feature there gets the point, and counts one match (#2032 C2f-4b).
    let text = format!(
        r#"{{"type":"FeatureCollection","crs":{},"features":[
        {{"type":"Feature","properties":{{}},"geometry":{{"type":"LineString","coordinates":[[451500,5411500],[1e9,5411500]]}}}},
        {{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[451500,5411500]}}}}]}}"#,
        named("EPSG:32631")
    );
    let p = dir().join("geojson-crs").join("ahead.geojson");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, &text).unwrap();
    let paris = Some(Extent { min_x: 2.0, min_y: 48.5, max_x: 2.7, max_y: 49.2 });
    for in_memory in [crate::io::BYTES_FLOOR, 0] {
        let src = geojson::GeoJsonSource::open_with(&p, "x", in_memory).unwrap();
        let one = src.read(&Request { extent: paris, limit: 1, own: None }).unwrap();
        assert_eq!((one.features.len(), one.matched), (1, 1));
        assert!(matches!(one.features[0].geometry, Some(Geometry::Point(_))));
        assert_eq!(src.read(&Request::all()).unwrap().features.len(), 2, "a whole read keeps both");
    }
}

#[test]
fn geojson_unreadable_feature_alone_does_not_make_the_layer_incomplete() {
    // A declared system, one feature with geometry that can't be read, and all the others
    // placed: the system's data is unchanged, so Define Projection stays available, both ways.
    let bad = r#"{"type":"Feature","properties":{},"geometry":{"type":"Nope"}}"#;
    let (ds, messages, _) = geojson_paths("unreadable.geojson", &merc_collection(&[MERC_OK, bad]));
    assert_eq!(ds.features.len(), 1);
    assert!(!ds.crs_incomplete);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("unreadable geometry"), "{}", messages[0]);
}

#[test]
fn damaged_geojson_is_an_error_not_a_panic() {
    let d = dir().join("geojson-junk");
    std::fs::create_dir_all(&d).unwrap();
    let text = crate::io::to_geojson(&export_sample()).to_string();
    let p = d.join("cut.geojson");
    for n in 0..text.len() {
        std::fs::write(&p, &text.as_bytes()[..n]).unwrap();
        for in_memory in [crate::io::BYTES_FLOOR, 0] {
            if let Ok(s) = geojson::GeoJsonSource::open_with(&p, "x", in_memory) {
                let _ = s.read(&Request::all());
            }
        }
    }
    // A file that changes after it's opened: features are skipped, not misread or a panic.
    std::fs::write(&p, &text).unwrap();
    let src = open_path(&p, None).unwrap();
    std::fs::write(&p, &text.as_bytes()[..text.len() / 2]).unwrap();
    let b = src.read(&Request::all()).unwrap();
    assert!(b.skipped > 0);
}

/// The issue #514 squares: ETRS89 / UTM zone 32N (EPSG:25832), or the same with the zone prefixed
/// to the easting (EPSG:4647).
fn utm_squares(code: u32) -> Dataset {
    let e0 = if code == 4647 { 32_500_000.0 } else { 500_000.0 };
    let text: String = std::iter::once("side;wkt\n".to_string())
        .chain([50.0, 100.0, 1000.0].iter().map(|s| {
            let (x0, y0, x1, y1) = (e0, 5_700_000.0, e0 + s, 5_700_000.0 + s);
            format!("{s} m;POLYGON (({x0} {y0}, {x1} {y0}, {x1} {y1}, {x0} {y1}, {x0} {y0}))\n")
        }))
        .collect();
    let opts = crate::io::CsvOptions {
        wkt: Some("wkt".into()),
        crs: Some(Crs::from_epsg(code).unwrap()),
        delimiter: Some(b';'),
        ..Default::default()
    };
    crate::io::read_csv_with(&text, "squares", &opts).unwrap().0
}

#[test]
fn exports_are_written_in_the_system_the_layer_was_read_in() {
    let d = dir().join("export-crs");
    std::fs::create_dir_all(&d).unwrap();
    for code in [25832u32, 4647] {
        let ds = utm_squares(code);
        let crs = Crs::from_epsg(code).unwrap();
        assert_eq!(ds.crs, Some(crs));
        let e0 = if code == 4647 { 32_500_000.0 } else { 500_000.0 };
        for ext in ["gpkg", "shp", "fgb"] {
            let p = d.join(format!("squares-{code}.{ext}"));
            crate::io::write_path_in(&ds, &p, crs).unwrap();
            // The file says the system, and reading it back gives the same places.
            let src = open_path(&p, None).unwrap();
            assert_eq!(src.info().crs, format!("EPSG:{code}"), "{ext}");
            let (back, _) = materialize(src.as_ref()).unwrap();
            assert_eq!(back.crs, Some(crs), "{ext}");
            // (FlatGeobuf orders features along its index.)
            for b in back.features.iter() {
                let a = ds.features.iter().find(|a| a.attrs == b.attrs).unwrap();
                let (a, b) = (a.geometry.as_ref().unwrap().extent(), b.geometry.as_ref().unwrap().extent());
                assert!((a.min_x - b.min_x).abs() < 1e-9 && (a.max_y - b.max_y).abs() < 1e-9, "{ext}: {a:?} {b:?}");
            }
        }
        // The Shapefile holds the system's own coordinates, and a .prj GDAL reads by its code.
        let shp = d.join(format!("squares-{code}.shp"));
        let shapes = shapefile::read_shapes_as::<_, shapefile::Polygon>(&shp).unwrap();
        let b = shapes.last().unwrap().bbox();
        assert!((b.min.x - e0).abs() < 1e-6 && (b.max.x - e0 - 1000.0).abs() < 1e-6, "{b:?}");
        assert!((b.min.y - 5_700_000.0).abs() < 1e-6 && (b.max.y - 5_701_000.0).abs() < 1e-6, "{b:?}");
        let prj = std::fs::read_to_string(shp.with_extension("prj")).unwrap();
        assert!(prj.starts_with("PROJCS[") && prj.ends_with(&format!("AUTHORITY[\"EPSG\",\"{code}\"]]")), "{prj}");
    }
    // By default an export keeps the layer's system where the format can say it. A system without
    // an EPSG code goes in by its WKT definition, read back as the same system; one WKT can't
    // describe only into a Shapefile (which says so), else the layer is written in WGS 84, said.
    let mut ds = utm_squares(25832);
    let utm = Crs::from_epsg(25832).unwrap();
    assert_eq!(crate::io::default_export_crs(&ds, "GPKG"), utm);
    assert_eq!(crate::io::default_export_crs(&ds, "geojson"), Crs::LonLat);
    assert_eq!(crate::io::default_export_note(&ds, "a.gpkg"), None);
    let wkt =
        crate::raster::wkt::to_wkt(utm).unwrap().replace(",AUTHORITY[\"EPSG\",\"25832\"]", "").replace("ETRS89 / UTM zone 32N", "My grid");
    let custom = crate::raster::wkt::crs_from_wkt(&wkt).unwrap();
    assert_eq!(custom.epsg(), 0);
    ds.crs = Some(custom);
    for ext in ["shp", "gpkg", "fgb"] {
        assert_eq!(crate::io::default_export_crs(&ds, ext), custom, "{ext}");
        let p = d.join(format!("custom.{ext}"));
        crate::io::write_path_in(&ds, &p, custom).unwrap();
        if ext != "shp" {
            let (back, _) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
            // The same system: its WKT is written as terrio-crs writes it, so it is read back
            // as a system of its own that places points alike.
            let back = back.crs.unwrap();
            assert_eq!(back.custom_def().map(|d| d.proj4.clone()), custom.custom_def().map(|d| d.proj4.clone()), "{ext}");
            let at = Coord::new(9.5, 51.5);
            let (a, b) = (back.transformer().unwrap().from_lonlat(at).unwrap(), custom.transformer().unwrap().from_lonlat(at).unwrap());
            assert!((a.x - b.x).hypot(a.y - b.y) < 1e-9, "{ext}: {a:?} {b:?}");
        }
        assert_eq!(crate::io::default_export_note(&ds, &p.display().to_string()), None, "{ext}");
    }
    let gnomonic = Crs::parse("+proj=gnom +lat_0=51 +lon_0=9 +datum=WGS84 +units=m +no_defs").unwrap();
    assert!(crate::raster::wkt::to_wkt(gnomonic).is_none());
    ds.crs = Some(gnomonic);
    assert_eq!(crate::io::default_export_crs(&ds, "shp"), gnomonic);
    for ext in ["gpkg", "fgb"] {
        assert_eq!(crate::io::default_export_crs(&ds, ext), Crs::LonLat, "{ext}");
        let note = crate::io::default_export_note(&ds, &format!("a.{ext}")).unwrap();
        assert!(note.contains("WGS 84") && note.contains(&gnomonic.label()), "{note}");
        // Asked for, it is refused: the file would read back as longitude/latitude.
        assert!(crate::io::write_path_in(&ds, &d.join(format!("gnom.{ext}")), gnomonic).is_err(), "{ext}");
    }
    assert_eq!(crate::io::default_export_note(&ds, "a.shp"), None);
    // GeoJSON is longitude/latitude only.
    let ds = utm_squares(25832);
    assert!(crate::io::write_path_in(&ds, &d.join("squares.geojson"), Crs::from_epsg(25832).unwrap()).is_err());
}

#[test]
fn a_geoparquet_export_keeps_a_system_with_an_epsg_code() {
    let d = dir().join("export-parquet-crs");
    std::fs::create_dir_all(&d).unwrap();
    let ds = utm_squares(25832);
    let utm = Crs::from_epsg(25832).unwrap();
    for ext in ["parquet", "geoparquet"] {
        assert_eq!(crate::io::default_export_crs(&ds, ext), utm, "{ext}");
        assert_eq!(crate::io::default_export_note(&ds, &format!("a.{ext}")), None, "{ext}");
        let p = d.join(format!("utm.{ext}"));
        crate::io::write_path_in(&ds, &p, utm).unwrap();
        // Read back in the same system, at the same coordinates, by its EPSG code.
        let (back, _) = materialize(open_path(&p, None).unwrap().as_ref()).unwrap();
        assert_eq!(back.crs, Some(utm), "{ext}");
        assert_eq!(back.coord_crs(), utm, "{ext}");
        let coords = |ds: &Dataset| {
            let mut v = Vec::new();
            for f in ds.features.iter() {
                f.geometry.as_ref().unwrap().for_each_coord(|c| v.push((c.x, c.y)));
            }
            v
        };
        assert_eq!(coords(&back), coords(&ds), "{ext}");
        // The written bytes are the whole-file and the in-memory writer alike.
        let (bytes, _) = crate::io::write_bytes_in(&ds, ext, utm).unwrap();
        let (mem, _) = crate::io::read_bytes(&format!("m.{ext}"), &bytes).unwrap();
        assert_eq!(mem.crs, Some(utm), "{ext}");
    }
    // Longitude/latitude writes the file as before: no `crs` on the geometry column.
    let lonlat = crate::io::project(&ds, Crs::LonLat).unwrap();
    let mut plain = lonlat.clone();
    plain.crs = None;
    let (a, _) = crate::io::write_bytes_in(&plain, "parquet", Crs::LonLat).unwrap();
    assert_eq!(a, crate::source::parquet::write(&plain).unwrap());
    let geo = |bytes: &[u8]| {
        use ::parquet::file::reader::FileReader;
        let r = ::parquet::file::reader::SerializedFileReader::new(bytes::Bytes::copy_from_slice(bytes)).unwrap();
        let kv = r.metadata().file_metadata().key_value_metadata().unwrap().clone();
        let geo = kv.into_iter().find(|k| k.key == "geo").unwrap().value.unwrap();
        serde_json::from_str::<serde_json::Value>(&geo).unwrap()
    };
    assert!(geo(&a)["columns"]["geometry"].get("crs").is_none());
    let (b, _) = crate::io::write_bytes_in(&ds, "parquet", utm).unwrap();
    assert_eq!(geo(&b)["columns"]["geometry"]["crs"]["id"]["code"], 25832);
    // A system without an EPSG code: written in WGS 84 by default (said), refused when asked for.
    let wkt =
        crate::raster::wkt::to_wkt(utm).unwrap().replace(",AUTHORITY[\"EPSG\",\"25832\"]", "").replace("ETRS89 / UTM zone 32N", "My grid");
    let custom = crate::raster::wkt::crs_from_wkt(&wkt).unwrap();
    let mut own = ds.clone();
    own.crs = Some(custom);
    assert_eq!(crate::io::default_export_crs(&own, "parquet"), Crs::LonLat);
    let note = crate::io::default_export_note(&own, "a.parquet").unwrap();
    assert!(note.contains("has no EPSG code,") && note.contains("WGS 84"), "{note}");
    let e = crate::io::write_path_in(&own, &d.join("custom.parquet"), custom).unwrap_err().to_string();
    assert!(e.contains("no EPSG code"), "{e}");
}

#[test]
fn a_csv_export_takes_x_and_y_in_a_system_asked_for() {
    use crate::{Field, FieldType, Value};
    let d = dir().join("export-csv-crs");
    std::fs::create_dir_all(&d).unwrap();
    let lv95 = Crs::from_epsg(2056).unwrap();
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(2_600_000.5, 1_200_000.25))), vec![Value::Text("Bern".into())]);
    ds.crs = Some(lv95);
    ds.held_in = lv95;
    // By default it stays longitude/latitude, as before.
    assert_eq!(crate::io::default_export_crs(&ds, "csv"), Crs::LonLat);
    assert!(crate::io::holds_a_system("CSV") && !crate::io::holds_a_system("geojson"));
    let lonlat = String::from_utf8(crate::io::write_bytes(&ds, "csv").unwrap().0).unwrap();
    assert!(lonlat.starts_with("longitude,latitude,name\n7.43"), "{lonlat}");
    assert_eq!(crate::io::csv_system_note("a.csv", ds.geometry_type, Crs::LonLat), None);
    // Asked for, its own coordinates go in x and y, exactly.
    let p = d.join("pts.csv");
    crate::io::write_path_in(&ds, &p, lv95).unwrap();
    let text = std::fs::read_to_string(&p).unwrap();
    assert_eq!(text, "x,y,name\n2600000.5,1200000.25,Bern\n");
    let (bytes, _) = crate::io::write_bytes_in(&ds, "csv", lv95).unwrap();
    assert_eq!(String::from_utf8(bytes).unwrap(), text);
    // Read back with the system given, at the same place.
    let opts = crate::io::CsvOptions { crs: Some(lv95), ..Default::default() };
    let (back, _) = crate::io::read_csv_with(&text, "pts", &opts).unwrap();
    let mut at = Vec::new();
    back.features[0].geometry.as_ref().unwrap().for_each_coord(|c| at.push((c.x, c.y)));
    let mut want = Vec::new();
    ds.features[0].geometry.as_ref().unwrap().for_each_coord(|c| want.push((c.x, c.y)));
    let back_lonlat = crate::io::project(&back, Crs::LonLat).unwrap();
    let ds_lonlat = crate::io::project(&ds, Crs::LonLat).unwrap();
    let pt = |ds: &Dataset| match ds.features[0].geometry {
        Some(Geometry::Point(c)) => c,
        _ => panic!(),
    };
    assert!((pt(&back_lonlat).x - pt(&ds_lonlat).x).abs() < 1e-9 && (pt(&back_lonlat).y - pt(&ds_lonlat).y).abs() < 1e-9);
    // The file can't say its system, so that is said.
    let note = crate::io::csv_system_note("pts.csv", ds.geometry_type, lv95).unwrap().text;
    assert!(note.contains("EPSG:2056") && note.contains("can't say"), "{note}");
    assert_eq!(crate::io::csv_system_note("pts.gpkg", ds.geometry_type, lv95), None);
    // Fields named x and y push the columns to easting and northing; every name taken is said.
    let mut xy = Dataset::new("xy", GeometryType::Point, vec![Field::new("X", FieldType::Integer), Field::new("y", FieldType::Integer)]);
    xy.push(Some(Geometry::Point(Coord::new(2_600_000.0, 1_200_000.0))), vec![Value::Int(1), Value::Int(2)]);
    xy.crs = Some(lv95);
    xy.held_in = lv95;
    let text = crate::io::to_csv_in(&xy, lv95).unwrap();
    assert!(text.starts_with("easting,northing,X,y\n"), "{text}");
    assert!(crate::io::export_losses_notes_in(&xy, "csv", None, "xy.csv", lv95).unwrap().is_empty());
    let mut every = xy.clone();
    every.fields.push(Field::new("easting", FieldType::Integer));
    every.fields.push(Field::new("northing", FieldType::Integer));
    every.features.edit_rows(|rows| {
        for f in rows.iter_mut() {
            f.attrs.extend([Value::Int(3), Value::Int(4)]);
        }
    });
    assert!(crate::io::to_csv_in(&every, lv95).unwrap().starts_with("x_1,y_1,"));
    let notes = crate::io::export_losses_notes_in(&every, "csv", None, "xy.csv", lv95).unwrap();
    assert!(notes.iter().any(|n| n.contains("'x', 'easting', 'y' and 'northing'") && n.contains("'x_1' and 'y_1'")), "{notes:?}");
    // Each axis on its own: 'x' and 'easting' taken move only the x column, and only those two
    // names are said.
    let mut one =
        Dataset::new("one", GeometryType::Point, vec![Field::new("x", FieldType::Integer), Field::new("easting", FieldType::Integer)]);
    one.push(Some(Geometry::Point(Coord::new(2_600_000.0, 1_200_000.0))), vec![Value::Int(1), Value::Int(2)]);
    one.crs = Some(lv95);
    one.held_in = lv95;
    assert!(crate::io::to_csv_in(&one, lv95).unwrap().starts_with("x_1,y,x,easting\n"));
    let notes = crate::io::export_losses_notes_in(&one, "csv", None, "one.csv", lv95).unwrap();
    assert!(
        notes.iter().any(|n| n.contains("the names 'x' and 'easting', so") && n.contains("'x_1' and 'y'") && !n.contains("northing")),
        "{notes:?}"
    );
    // Into a geographic system other than WGS 84: longitude and latitude columns, and no note
    // of unusable positions, which are counted on the coordinates written.
    // Fields named x and y are a pair reading could take instead, which a note names when rows
    // lack a usable longitude/latitude: counted on LV95's metres, every row would.
    let etrs89 = Crs::from_epsg(4258).unwrap();
    let (bytes, _) = crate::io::write_bytes_in(&ds, "csv", etrs89).unwrap();
    assert!(String::from_utf8(bytes).unwrap().starts_with("longitude,latitude,name\n7.43"));
    assert!(crate::io::export_losses_notes_in(&ds, "csv", None, "pts.csv", etrs89).unwrap().is_empty());
    assert_eq!(xy.coord_crs(), lv95);
    let notes = crate::io::export_losses_notes_in(&xy, "csv", None, "xy.csv", etrs89).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
}

/// A catalog index as AlphaEarth's is (a `bbox` struct, a nested `assets.data.href`), and patch
/// embeddings as Earth Index's are (a fixed-size list of floats a point), in row groups of 50, with
/// `geo` metadata.
fn write_index_and_vectors(geo: &str, native: Option<::parquet::basic::LogicalType>) -> Vec<u8> {
    write_index_and_vectors_with(geo, native, |_| {})
}

/// As [`write_index_and_vectors`], with the first point's WKB changed.
fn write_index_and_vectors_with(geo: &str, native: Option<::parquet::basic::LogicalType>, first: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    use arrow_array::builder::{FixedSizeListBuilder, Float32Builder};
    use arrow_array::{BinaryArray, Float64Array, RecordBatch, StringArray, StructArray};
    use arrow_schema::{DataType, Field as AField, Fields, Schema};
    let pts = points();
    let mut wkbs: Vec<Vec<u8>> = pts.iter().map(|(c, ..)| wkb::encode(&Geometry::Point(*c))).collect();
    first(&mut wkbs[0]);
    let bbox_fields: Fields =
        ["xmin", "ymin", "xmax", "ymax"].map(|n| Arc::new(AField::new(n, DataType::Float64, false))).into_iter().collect();
    let coord = |f: fn(&Coord) -> f64| {
        Arc::new(Float64Array::from(pts.iter().map(|(c, ..)| f(c) * if geo.contains("metres") { 1e5 } else { 1.0 }).collect::<Vec<_>>()))
            as arrow_array::ArrayRef
    };
    let bbox = StructArray::new(bbox_fields.clone(), vec![coord(|c| c.x), coord(|c| c.y), coord(|c| c.x), coord(|c| c.y)], None);
    let href =
        Arc::new(StringArray::from(pts.iter().map(|p| format!("s3://bucket/{}.tiff", p.1)).collect::<Vec<_>>())) as arrow_array::ArrayRef;
    let data_fields: Fields = vec![Arc::new(AField::new("href", DataType::Utf8, true))].into_iter().collect();
    let data = Arc::new(StructArray::new(data_fields.clone(), vec![href], None)) as arrow_array::ArrayRef;
    let asset_fields: Fields = vec![Arc::new(AField::new("data", DataType::Struct(data_fields), true))].into_iter().collect();
    let assets = StructArray::new(asset_fields.clone(), vec![data], None);
    let mut emb = FixedSizeListBuilder::new(Float32Builder::new(), 4);
    for (_, _, v) in &pts {
        for k in 0..4 {
            emb.values().append_value((*v * 10 + k) as f32);
        }
        emb.append(true);
    }
    let emb = emb.finish();
    let schema = Arc::new(Schema::new(vec![
        AField::new("geometry", DataType::Binary, false),
        AField::new("bbox", DataType::Struct(bbox_fields), false),
        AField::new("assets", DataType::Struct(asset_fields), true),
        AField::new("embedding", arrow_array::Array::data_type(&emb).clone(), true),
    ]));
    let cols: Vec<arrow_array::ArrayRef> = vec![
        Arc::new(BinaryArray::from(wkbs.iter().map(|w| w.as_slice()).collect::<Vec<_>>())),
        Arc::new(bbox),
        Arc::new(assets),
        Arc::new(emb),
    ];
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_max_row_group_row_count(Some(50))
        .set_statistics_enabled(if geo.contains("no-statistics") {
            ::parquet::file::properties::EnabledStatistics::None
        } else {
            ::parquet::file::properties::EnabledStatistics::Chunk
        })
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut out = Vec::new();
    // The arrow writer gives a geometry column no native type, so it is put in the schema.
    let parquet_schema = ::parquet::arrow::ArrowSchemaConverter::new().convert(&schema).unwrap();
    let fields = parquet_schema.root_schema().get_fields().iter().map(|f| match native.clone().filter(|_| f.name() == "geometry") {
        Some(ty) => Arc::new(
            ::parquet::schema::types::Type::primitive_type_builder("geometry", ::parquet::basic::Type::BYTE_ARRAY)
                .with_repetition(::parquet::basic::Repetition::REQUIRED)
                .with_logical_type(Some(ty))
                .build()
                .unwrap(),
        ),
        None => f.clone(),
    });
    let root = ::parquet::schema::types::Type::group_type_builder("schema").with_fields(fields.collect()).build().unwrap();
    let described = ::parquet::schema::types::SchemaDescriptor::new(Arc::new(root));
    let options = ::parquet::arrow::arrow_writer::ArrowWriterOptions::new().with_properties(props).with_parquet_schema(described);
    let mut w = ::parquet::arrow::ArrowWriter::try_new_with_options(&mut out, schema.clone(), options).unwrap();
    w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
    w.close().unwrap();
    out
}

#[test]
fn nested_columns_and_vectors_by_address() {
    let bytes = write_index_and_vectors(
        r#"{"version":"1.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#,
        None,
    );
    let url = "https://test.example/index.parquet";
    remote::testing::serve(url, bytes.clone());
    let e = Extent::new(10.0, 10.0, 40.0, 30.0);
    // The rows in the extent, with the nested column as a field.
    let (fields, batch) =
        query_url_blocking(url, vec!["assets.data.href".into(), "no.such".into()], Request { extent: Some(e), limit: 1000, own: None })
            .unwrap();
    let k = fields.iter().position(|f| f.name == "assets.data.href").unwrap();
    assert!(!fields.iter().any(|f| f.name == "no.such"));
    assert_eq!(batch.features.len(), in_box(&e));
    let names: Vec<String> = points().iter().filter(|(c, ..)| e.contains(*c)).map(|p| format!("s3://bucket/{}.tiff", p.1)).collect();
    for f in &batch.features {
        assert!(names.contains(&f.attrs[k].to_string()), "{:?}", f.attrs[k]);
    }
    // The points in the extent with their vectors: four values each, as written.
    let v = vectors_url_blocking(url, e, "embedding".into(), (100, 10_000)).unwrap();
    assert_eq!((v.points.len(), v.dims, v.values.len()), (in_box(&e), 4, in_box(&e) * 4));
    for (i, p) in v.points.iter().enumerate() {
        let (_, _, id) = points().into_iter().find(|(c, ..)| (c.x, c.y) == *p).unwrap();
        assert_eq!(&v.values[i * 4..i * 4 + 4], &[(id * 10) as f32, (id * 10 + 1) as f32, (id * 10 + 2) as f32, (id * 10 + 3) as f32]);
    }
    // Past the limits: said, not read.
    let err = vectors_url_blocking(url, Extent::new(-180.0, -90.0, 180.0, 90.0), "embedding".into(), (2, 10_000)).unwrap_err();
    assert!(err.to_string().contains("zoom in"), "{err}");
    assert!(vectors_url_blocking(url, e, "nothing".into(), (100, 10_000)).is_err());
    // A cut file: errors, never a panic.
    for n in [0, 10, 100, bytes.len() / 2] {
        let cut = format!("https://test.example/cut-{n}.parquet");
        remote::testing::serve(&cut, bytes[bytes.len() - n..].to_vec());
        let _ = vectors_url_blocking(&cut, e, "embedding".into(), (100, 10_000));
    }
}

/// Points and rows found by place are in the file's own system, and refused when the file doesn't
/// say it.
#[test]
fn vectors_and_index_rows_by_address_keep_to_the_files_system() {
    let geo = |crs: &str| {
        format!(
            r#"{{"version":"2.0.0","primary_column":"geometry","columns":{{"geometry":{{"encoding":"WKB","geometry_types":["Point"],"crs":{crs}}}}}}}"#
        )
    };
    // Degrees' numbers as metres: all of them within a few metres of 0, 0.
    let mercator = "https://test.example/mercator.parquet";
    remote::testing::serve(mercator, write_index_and_vectors(&geo(r#"{"id":{"authority":"EPSG","code":3857}}"#), None));
    let near = Extent::new(-0.01, -0.01, 0.01, 0.01);
    let v = vectors_url_blocking(mercator, near, "embedding".into(), (100, 10_000)).unwrap();
    assert_eq!(v.points.len(), points().len());
    assert!(v.points.iter().all(|(x, y)| near.contains(Coord::new(*x, *y))));
    let far = Extent::new(10.0, 10.0, 40.0, 30.0);
    assert!(vectors_url_blocking(mercator, far, "embedding".into(), (100, 10_000)).unwrap().points.is_empty());
    let refused = query_url_blocking(mercator, vec![], Request { extent: Some(near), limit: 10, own: None }).unwrap_err().to_string();
    assert!(refused.contains("not WGS 84 longitude/latitude"), "{refused}");
    let nad27 = "https://test.example/nad27.parquet";
    remote::testing::serve(nad27, write_index_and_vectors(&geo(r#"{"id":{"authority":"OGC","code":"CRS27"}}"#), None));
    let refused = query_url_blocking(nad27, vec![], Request { extent: Some(far), limit: 10, own: None }).unwrap_err().to_string();
    assert!(refused.contains("not WGS 84"), "{refused}");
    let dated = "https://test.example/dated.parquet";
    remote::testing::serve(dated, write_index_and_vectors(&geo(r#"{"id":{"authority":"EPSG","code":4326}},"epoch":2021.5"#), None));
    let refused = query_url_blocking(dated, vec![], Request { extent: Some(far), limit: 10, own: None }).unwrap_err().to_string();
    assert!(refused.contains("epoch"), "{refused}");
    let unknown = "https://test.example/unknown.parquet";
    remote::testing::serve(unknown, write_index_and_vectors(&geo("null"), None));
    // Geography points have no edges to approximate, and a native type gives the system.
    let native = |crs: &str| Some(::parquet::basic::LogicalType::geography(Some(crs.into()), None));
    let geography = "https://test.example/geography.parquet";
    remote::testing::serve(geography, write_index_and_vectors("{}", native("OGC:CRS84")));
    assert_eq!(vectors_url_blocking(geography, far, "embedding".into(), (100, 10_000)).unwrap().points.len(), in_box(&far));
    let native_mercator = "https://test.example/native-mercator.parquet";
    remote::testing::serve(
        native_mercator,
        write_index_and_vectors("{}", Some(::parquet::basic::LogicalType::geometry(Some("EPSG:3857".into())))),
    );
    assert_eq!(vectors_url_blocking(native_mercator, near, "embedding".into(), (100, 10_000)).unwrap().points.len(), points().len());
    // A point with a height is read with it, but not among the vectors, which have no place for it
    // and refuse it; one with no place is refused.
    let wgs84 = geo(r#"{"id":{"authority":"EPSG","code":4326}}"#);
    let height = "https://test.example/height.parquet";
    let with_z = |b: &mut Vec<u8>| {
        // The ISO code of a Point Z, and its Z after x and y.
        b[1..5].copy_from_slice(&1001u32.to_le_bytes());
        b.extend(5f64.to_le_bytes());
    };
    remote::testing::serve(height, write_index_and_vectors_with(&wgs84, None, with_z));
    let refused = vectors_url_blocking(height, far, "embedding".into(), (100, 10_000)).err().unwrap().to_string();
    assert!(refused.contains("1 of its points have Z or M values"), "{refused}");
    let (_, rows) = query_url_blocking(height, vec![], Request { extent: None, limit: 1000, own: None }).unwrap();
    assert_eq!(rows.features[0].zm().and_then(|zm| zm.z()), Some(&[5.0][..]));
    // Points of a geography have no edges to say anything of; a line has.
    assert_eq!(
        query_url_blocking(geography, vec![], Request { extent: Some(far), limit: 1000, own: None }).unwrap().1.features.len(),
        in_box(&far)
    );
    let curved = "https://test.example/curved.parquet";
    let line = |b: &mut Vec<u8>| *b = wkb::encode(&Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]));
    remote::testing::serve(curved, write_index_and_vectors_with("{}", native("OGC:CRS84"), line));
    let refused = query_url_blocking(curved, vec![], Request { extent: None, limit: 1000, own: None }).unwrap_err().to_string();
    assert!(refused.contains("straight lines"), "{refused}");
    let refused = vectors_url_blocking(curved, far, "embedding".into(), (100, 10_000)).err().unwrap().to_string();
    assert!(refused.contains("1 of its geometries aren't single points"), "{refused}");
    let lost = "https://test.example/lost.parquet";
    let nowhere = |b: &mut Vec<u8>| b[5..13].copy_from_slice(&f64::INFINITY.to_le_bytes());
    // Boxes in metres with no statistics to say so as the file opens, and the same in degrees.
    for (writer, refused) in [("no-statistics metres", true), ("no-statistics", false)] {
        let url = format!("https://test.example/{}.parquet", writer.replace(' ', "-"));
        let more = format!(r#"{{"id":{{"authority":"EPSG","code":4326}}}},"writer":"{writer}""#);
        remote::testing::serve(&url, write_index_and_vectors(&geo(&more), None));
        let read = query_url_blocking(&url, vec![], Request { extent: Some(far), limit: 1000, own: None });
        match refused {
            true => assert!(read.unwrap_err().to_string().contains("not longitude/latitude")),
            false => assert_eq!(read.unwrap().1.features.len(), in_box(&far)),
        }
    }
    let east = "https://test.example/one-point-in-metres.parquet";
    let beyond = |b: &mut Vec<u8>| b[5..13].copy_from_slice(&500_000f64.to_le_bytes());
    remote::testing::serve(east, write_index_and_vectors_with(&geo(r#"{"id":{"authority":"EPSG","code":4326}}"#), None, beyond));
    let refused = query_url_blocking(east, vec![], Request { extent: None, limit: 1000, own: None }).unwrap_err().to_string();
    assert!(refused.contains("not longitude/latitude"), "{refused}");
    // A box beyond degrees in a file that says it is in degrees.
    let metres = "https://test.example/metres.parquet";
    let bounded = geo(r#"{"id":{"authority":"EPSG","code":4326}},"bbox":[222146,3893937,222147,3893938]"#);
    remote::testing::serve(metres, write_index_and_vectors(&bounded, None));
    let refused = query_url_blocking(metres, vec![], Request { extent: Some(far), limit: 10, own: None }).unwrap_err().to_string();
    assert!(refused.contains("not longitude/latitude"), "{refused}");
    let polar = "https://test.example/beyond-the-pole.parquet";
    let beyond = |b: &mut Vec<u8>| b[13..21].copy_from_slice(&95f64.to_le_bytes());
    remote::testing::serve(polar, write_index_and_vectors_with(&wgs84, None, beyond));
    let east = "https://test.example/beyond-the-edge.parquet";
    let beyond = |b: &mut Vec<u8>| b[5..13].copy_from_slice(&500_000f64.to_le_bytes());
    remote::testing::serve(east, write_index_and_vectors_with(&wgs84, None, beyond));
    let refused = vectors_url_blocking(east, far, "embedding".into(), (100, 10_000)).err().unwrap().to_string();
    assert!(refused.contains("1 of its rows have no place"), "{refused}");
    let refused = vectors_url_blocking(polar, far, "embedding".into(), (100, 10_000)).err().unwrap().to_string();
    assert!(refused.contains("1 of its rows have no place"), "{refused}");
    let utm = geo(r#"{"id":{"authority":"EPSG","code":32616}}"#);
    remote::testing::serve(lost, write_index_and_vectors_with(&utm, None, nowhere));
    let refused = vectors_url_blocking(lost, far, "embedding".into(), (100, 10_000)).err().unwrap().to_string();
    assert!(refused.contains("1 of its rows have no place"), "{refused}");
    let refused = vectors_url_blocking(unknown, far, "embedding".into(), (100, 10_000)).err().unwrap().to_string();
    assert!(refused.contains("coordinate system is unknown"), "{refused}");
    let refused = query_url_blocking(unknown, vec![], Request { extent: Some(far), limit: 10, own: None }).unwrap_err().to_string();
    assert!(refused.contains("coordinate system is unknown"), "{refused}");
}

#[test]
fn shapefile_draw_chunks_preserve_positions_and_exact_reads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("draw.shp");
    let mut ds = Dataset::new(
        "draw",
        GeometryType::Point,
        vec![Field::new("unused", FieldType::Text), Field::new("label", FieldType::Text), Field::new("tail", FieldType::Text)],
    );
    let values = vec![Value::Text("first".into()), Value::Text("label".into()), Value::Text("last".into())];
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), values.clone());
    write_shapefile(&ds, &path);
    let source = shp::ShpSource::open_path(&path, "draw").unwrap();
    let request = Request::all();
    let read = |which, fields: &[usize]| {
        let mut rows = Vec::new();
        let summary = source
            .visit_draw_chunks(which, Some(fields), 1024, &mut |chunk| {
                rows.extend(chunk);
                Ok(())
            })
            .unwrap();
        assert!(summary.complete);
        assert_eq!(summary.matched, 1);
        rows.pop().unwrap().into_parts()
    };
    let (id, geometry, attrs) = read(DrawRows::Request(&request), &[1]);
    assert_eq!(id, 1);
    assert_eq!(geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
    assert_eq!(attrs, [Value::Null, Value::Text("label".into())]);
    assert!(read(DrawRows::Ids(&[id]), &[]).2.is_empty());
    assert_eq!(source.read(&request).unwrap().features.remove(0).into_parts().2, values);
}

#[test]
fn shapefile_complete_chunks_keep_all_rows_order_attributes_and_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chunks.shp");
    let mut ds = Dataset::new("chunks", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..523 {
        ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.01, 1.0))), vec![Value::Text(format!("point {i}"))]);
    }
    write_shapefile(&ds, &path);
    let source = shp::ShpSource::open_path(&path, "chunks").unwrap();
    let expected = source.read(&Request::all()).unwrap();
    assert!(source.streams_chunks());
    // The shape and attribute read buffers alone take 2 MiB, before any rows are kept.
    assert!(
        matches!(materialize_up_to(&source, 2 << 20, "test budget"), Err(DataError::Format(e)) if e.starts_with("test budget Read whole, it needs at least "))
    );
    let (whole, report) = materialize_up_to(&source, 4 << 20, "test budget").unwrap();
    assert_eq!(whole.features.to_rows(), expected.features);
    assert!(report.messages.is_empty());
    for budget in [256, 1024, 8192] {
        let mut rows = Vec::new();
        let mut calls = 0;
        let summary = source
            .visit_chunks(None, budget, &mut |chunk| {
                calls += 1;
                assert!(chunk_memory::features_bytes(&chunk) <= budget);
                rows.extend(chunk);
                Ok(())
            })
            .unwrap();
        assert!(calls > 1);
        assert!(summary.complete);
        assert!(summary.features.is_empty());
        assert_eq!(summary.matched, 523);
        assert_eq!(rows, expected.features);
    }
    let mut oversized = Vec::new();
    source
        .visit_chunks(None, 1, &mut |chunk| {
            assert_eq!(chunk.len(), 1);
            oversized.extend(chunk);
            Ok(())
        })
        .unwrap();
    assert_eq!(oversized, expected.features, "indivisible rows must remain complete");
    let mut calls = 0;
    assert!(
        source
            .visit_chunks(None, 256, &mut |_| {
                calls += 1;
                Err(DataError::Format("cancelled".into()))
            })
            .is_err()
    );
    assert_eq!(calls, 1);
    assert!(source.visit_chunks(None, 0, &mut |_| { panic!("zero-budget traversal must not emit a row") }).is_err());
    assert!(source.visit_chunks(Some(Extent::EMPTY), 0, &mut |_| panic!("zero budget must not emit")).is_err());
    let empty_path = dir.path().join("empty.shp");
    // The production exporter deliberately refuses an empty layer. Build a valid zero-record
    // fixture from its headers rather than changing that existing export contract.
    for ext in ["shp", "shx"] {
        let mut header = std::fs::read(path.with_extension(ext)).unwrap();
        header.truncate(100);
        header[24..28].copy_from_slice(&50i32.to_be_bytes());
        std::fs::write(empty_path.with_extension(ext), header).unwrap();
    }
    let mut header = std::fs::read(path.with_extension("dbf")).unwrap();
    let len = u16::from_le_bytes([header[8], header[9]]) as usize;
    header.truncate(len);
    header[4..8].copy_from_slice(&0u32.to_le_bytes());
    header.push(0x1a);
    std::fs::write(empty_path.with_extension("dbf"), header).unwrap();
    let empty = shp::ShpSource::open_path(&empty_path, "empty").unwrap();
    assert!(empty.visit_chunks(None, 0, &mut |_| panic!("zero budget must not emit")).is_err());
    let extent = Some(Extent::new(0.02, 0.0, 0.1, 2.0));
    let expected = source.read(&Request { extent, limit: 1000, own: None }).unwrap();
    let mut rows = Vec::new();
    source
        .visit_chunks(extent, 256, &mut |chunk| {
            rows.extend(chunk);
            Ok(())
        })
        .unwrap();
    assert_eq!(rows, expected.features);
}

/// GeoPackage rows without geometry (NULL, or an empty geometry) keep their row and attributes in
/// whole reads and visits, with and without the R-tree and in the browser's reader, and are left
/// out of a read of an extent; one flagged empty with an unreadable header is skipped and counted.
#[test]
fn geopackage_keeps_rows_without_geometry() {
    let d = dir().join("geometryless");
    std::fs::create_dir_all(&d).unwrap();
    let (indexed, scan) = (d.join("indexed.gpkg"), d.join("scan.gpkg"));
    for (p, rtree) in [(&indexed, true), (&scan, false)] {
        write_gpkg(p, rtree);
        let c = rusqlite::Connection::open(p).unwrap();
        let empty = b"GP\x00\x11\x11\x0f\x00\x00".to_vec();
        c.execute("INSERT INTO \"grid \"\"q\"\"\" VALUES (601, NULL, 'no place', 7, 1)", []).unwrap();
        c.execute("INSERT INTO \"grid \"\"q\"\"\" VALUES (602, ?1, 'empty', 8, 0)", [empty]).unwrap();
        // Flagged empty but unreadable, each skipped and counted: cut off before its header ends,
        // with an envelope code the standard doesn't define, an envelope declared but missing, and a
        // header version the standard doesn't define.
        for (fid, blob) in [(603, "47500011"), (604, "4750001b0f000000"), (605, "475000130f000000"), (606, "475001110f000000")] {
            c.execute(&format!("INSERT INTO \"grid \"\"q\"\"\" VALUES ({fid}, X'{blob}', 'cut', 9, 1)"), []).unwrap();
        }
    }
    let sources: Vec<Box<dyn FeatureSource>> = vec![
        open_path(&indexed, None).unwrap(),
        open_path(&scan, None).unwrap(),
        Box::new(gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&scan).unwrap())), None).unwrap()),
    ];
    for src in &sources {
        let format = src.info().format;
        assert_eq!(src.info().count, Some(606), "{format}");
        let whole = src.read(&Request::all()).unwrap();
        assert_eq!((whole.features.len(), whole.skipped), (602, 4), "{format}");
        let bare: Vec<_> = whole.features.iter().filter(|f| f.geometry.is_none()).map(|f| (f.id, f.attrs[0].clone())).collect();
        assert_eq!(bare, vec![(601, Value::Text("no place".into())), (602, Value::Text("empty".into()))], "{format}");
        let (rows, summary, _) = visit_all(src.as_ref(), None, 1024);
        assert_eq!((rows, summary.matched, summary.skipped), (whole.features, 602, 4), "{format}");
        let world = Extent::new(-180.0, -85.0, 180.0, 85.0);
        let part = src.read(&Request { extent: Some(world), limit: 10_000, own: None }).unwrap();
        assert_eq!(part.features.len(), 600, "{format}");
        assert_eq!(visit_all(src.as_ref(), Some(world), 1024).0.len(), 600, "{format}");
    }
}

/// Every feature of a complete traversal, in order, checking each chunk against the budget.
fn visit_all(src: &dyn FeatureSource, extent: Option<Extent>, budget: usize) -> (Vec<Feature>, Batch, usize) {
    let (mut rows, mut calls) = (Vec::new(), 0);
    let summary = src
        .visit_chunks(extent, budget, &mut |chunk| {
            calls += 1;
            // Only a row that alone exceeds the budget comes over it, by itself.
            let alone_too_big = |c: &Vec<Feature>| {
                c.len() == 1 && c.iter().all(|f| chunk_memory::feature_bytes(f) + std::mem::size_of::<Feature>() > budget)
            };
            assert!(chunk_memory::features_bytes(&chunk) <= budget || alone_too_big(&chunk), "{}", src.info().format);
            rows.extend(chunk);
            Ok(())
        })
        .unwrap();
    (rows, summary, calls)
}

/// GeoPackage, FlatGeobuf and GeoParquet visit, a chunk at a time, exactly the features a whole
/// read gives (ids, attributes, order and skipped rows), for exports. They still draw from a
/// view window: a complete traversal on every render would be far slower.
#[test]
fn geopackage_flatgeobuf_and_geoparquet_visit_what_a_whole_read_gives() {
    let d = dir().join("visit");
    std::fs::create_dir_all(&d).unwrap();
    let (gpkg, gpkg_scan, fgb, pq, pq_plain) =
        (d.join("grid.gpkg"), d.join("scan.gpkg"), d.join("grid.fgb"), d.join("grid.parquet"), d.join("plain.parquet"));
    write_gpkg(&gpkg, true);
    write_gpkg(&gpkg_scan, false);
    write_fgb(&fgb);
    write_parquet(&pq, true);
    write_parquet(&pq_plain, false);
    let mut sources: Vec<Box<dyn FeatureSource>> = Vec::new();
    for p in [&gpkg, &gpkg_scan, &fgb, &pq, &pq_plain] {
        sources.push(open_path(p, None).unwrap());
    }
    for p in [&gpkg, &fgb, &pq] {
        sources.push(open_bytes(&p.file_name().unwrap().to_string_lossy(), std::fs::read(p).unwrap(), None).unwrap());
    }
    // The browser's GeoPackage reader.
    sources.push(Box::new(gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&gpkg_scan).unwrap())), None).unwrap()));
    let extent = Extent::new(-100.0, -30.0, 20.0, 45.0);
    let by_id = |mut v: Vec<Feature>| {
        v.sort_by_key(|f| f.id);
        v
    };
    for src in &sources {
        let format = src.info().format;
        assert!(src.visits_chunks() && !src.streams_chunks(), "{format}");
        let whole = src.read(&Request::all()).unwrap();
        assert!(whole.complete && whole.features.len() == 600, "{format}");
        let (dataset, report) = materialize(src.as_ref()).unwrap();
        assert_eq!(dataset.features.to_rows(), whole.features, "{format}");
        assert_eq!(report.skipped, whole.skipped + src.skipped_at_open(), "{format}");
        for budget in [256, 4096, 1 << 20] {
            let (rows, summary, calls) = visit_all(src.as_ref(), None, budget);
            assert_eq!(rows, whole.features, "{format} at {budget} bytes");
            assert!(summary.complete && summary.features.is_empty(), "{format}");
            assert_eq!((summary.matched, summary.skipped), (600, whole.skipped), "{format}");
            assert!(budget > 4096 || calls > 1, "{format} at {budget} bytes came in one chunk");
        }
        // Each row alone when none fits the budget.
        assert_eq!(visit_all(src.as_ref(), None, 1).0, whole.features, "{format}");
        // An extent: the features a complete read of it gives (the R-tree's order may differ).
        let part = src.read(&Request { extent: Some(extent), limit: 10_000, own: None }).unwrap();
        assert!(part.complete && part.features.len() == in_box(&extent), "{format}");
        let (rows, summary, _) = visit_all(src.as_ref(), Some(extent), 1024);
        assert!(summary.complete && summary.features.is_empty() && summary.matched == rows.len() as u64, "{format}");
        if src.info().indexed {
            assert_eq!(by_id(rows), by_id(part.features), "{format}");
        } else {
            assert_eq!(rows, part.features, "{format}");
        }
        assert!(visit_all(src.as_ref(), Some(Extent::new(1.0, 1.0, 2.0, 2.0)), 1024).0.is_empty(), "{format}");
        // A visitor's error stops the traversal; a zero budget is refused before any row.
        let mut calls = 0;
        let stopped = src.visit_chunks(None, 256, &mut |_| {
            calls += 1;
            Err(DataError::Format("cancelled".into()))
        });
        assert!(stopped.is_err() && calls == 1, "{format}");
        assert!(src.visit_chunks(None, 0, &mut |_| panic!("a zero budget must not emit")).is_err(), "{format}");
        // The map's reads of the layer go on while a traversal waits on its visitor.
        src.visit_chunks(None, 256, &mut |_| {
            assert_eq!(src.read(&Request { extent: None, limit: 1, own: None }).unwrap().features.len(), 1, "{format}");
            Ok(())
        })
        .unwrap();
    }
    // A row group longer than a read takes from one: a traversal refuses it rather than leave
    // its last rows out.
    let capped = parquet::ParquetSource::open_path(&pq_plain, "plain").unwrap().with_group_rows(40);
    let error = capped.visit_chunks(None, 4096, &mut |_| Ok(())).unwrap_err().to_string();
    assert!(error.contains("row group 0 has 50 rows, more than the 40"), "{error}");
    // A capped row group outside the extent is passed over, not refused.
    // A catalog's read refuses the group, whichever of its rows would match.
    let exact = parquet::ParquetSource::open_path(&pq, "grid").unwrap().with_group_rows(40).exact();
    let world = Request { extent: Some(Extent::new(-180.0, -90.0, 180.0, 90.0)), limit: 1000, own: None };
    assert!(exact.read(&world).unwrap_err().to_string().contains("more than the 40 read from one"));
    let capped = parquet::ParquetSource::open_path(&pq, "grid").unwrap().with_group_rows(40);
    assert!(visit_all(&capped, Some(Extent::new(178.0, 0.0, 179.0, 1.0)), 4096).0.is_empty());
    // A GeoPackage put in place of the one added is refused, not read as the layer.
    #[cfg(unix)]
    {
        let src = open_path(&gpkg, None).unwrap();
        let other = d.join("other.gpkg");
        write_gpkg(&other, false);
        std::fs::rename(&other, &gpkg).unwrap();
        let error = src.visit_chunks(None, 4096, &mut |_| Ok(())).unwrap_err().to_string();
        assert!(error.contains("replaced"), "{error}");
        assert_eq!(src.read(&Request::all()).unwrap().features.len(), 600);
        // A file removed is missing, not replaced.
        std::fs::remove_file(&gpkg).unwrap();
        let error = src.visit_chunks(None, 4096, &mut |_| Ok(())).unwrap_err();
        assert!(matches!(&error, crate::DataError::Io(e) if e.kind() == std::io::ErrorKind::NotFound), "{error}");
    }
    // An unreadable geometry is skipped and counted, and a row without one kept, as a read does.
    drop(sources);
    let c = rusqlite::Connection::open(&gpkg_scan).unwrap();
    c.execute_batch("INSERT INTO \"grid \"\"q\"\"\" (geom, name) VALUES (X'4750000300000000DEAD', 'bad'), (NULL, 'none');").unwrap();
    drop(c);
    let src = open_path(&gpkg_scan, None).unwrap();
    let whole = src.read(&Request::all()).unwrap();
    assert_eq!((whole.features.len(), whole.skipped), (601, 1));
    let (rows, summary, _) = visit_all(src.as_ref(), None, 4096);
    assert_eq!((rows, summary.skipped), (whole.features, 1));
    // The browser's reader of the same file skips and keeps the same rows.
    let mem = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&gpkg_scan).unwrap())), None).unwrap();
    let whole = mem.read(&Request::all()).unwrap();
    assert_eq!((whole.features.len(), whole.skipped), (601, 1));
    let (rows, summary, _) = visit_all(&mem, None, 4096);
    assert_eq!((rows, summary.skipped), (whole.features, 1));
}

/// GeoPackage (desktop and web readers) and GeoParquet tables that declare Z or M say nothing of
/// them, as they are kept.
#[test]
fn declared_z_and_m_arent_said_to_be_lost() {
    let d = tempfile::tempdir().unwrap();
    let quiet = |info: &SourceInfo| !info.zm_dropped && !info.notes.iter().any(|n| n.contains("Z or M"));

    let gpkg = d.path().join("grid.gpkg");
    write_gpkg(&gpkg, false);
    assert!(quiet(open_path(&gpkg, None).unwrap().info()));
    let mem = |path: &Path| gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(path).unwrap())), None).unwrap();
    assert!(quiet(mem(&gpkg).info()));
    rusqlite::Connection::open(&gpkg).unwrap().execute("UPDATE gpkg_geometry_columns SET z = 1", []).unwrap();
    assert!(quiet(open_path(&gpkg, None).unwrap().info()));
    assert!(quiet(mem(&gpkg).info()));

    let parquet = d.path().join("grid.parquet");
    for types in [r#"["Point"]"#, r#"["Point Z"]"#, r#"["Point", "Point Z"]"#] {
        write_parquet_typed(&parquet, false, types);
        assert!(quiet(open_path(&parquet, None).unwrap().info()), "{types}");
    }
}

/// A GeoParquet whose types declare no Z over rows that have it (GeoLibre's runner writes "Point"
/// for a Point Z, #4504) keeps the heights those rows have.
#[test]
fn undeclared_z_in_a_geoparquet_is_kept() {
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#;
    let with_z = |b: &mut Vec<u8>| {
        b[1..5].copy_from_slice(&1001u32.to_le_bytes());
        b.extend(5f64.to_le_bytes());
    };
    let high = write_index_and_vectors_with(geo, None, with_z);
    let flat = write_index_and_vectors_with(geo, None, |_| {});
    for (file, heights) in [(high, Some(&[5.0][..])), (flat, None)] {
        let src = open_bytes("z.parquet", file, None).unwrap();
        assert!(!src.info().zm_dropped && !src.info().notes.iter().any(|n| n.contains("Z or M")), "{:?}", src.info().notes);
        let batch = src.read(&Request::all()).unwrap();
        assert_eq!(batch.features[0].zm().and_then(|zm| zm.z()), heights);
        assert!(batch.features[1].zm().is_none());
    }
}

/// A collection of a point and a polygon in one feature keeps its point alone, which a read of a
/// GeoParquet, whole, of a view or of an area, says with the count (#4504); so is a member that can't
/// be read, a line of one vertex. One of two points keeps both, and nothing is said.
#[test]
fn a_geoparquet_collection_of_several_kinds_says_what_it_loses() {
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":[]}}}"#;
    let ring = vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(1.0, 1.0), Coord::new(0.0, 0.0)];
    let (point, polygon) = (Geometry::Point(Coord::new(2.0, 2.0)), Geometry::Polygon(vec![vec![ring]]));
    let split = std::cell::RefCell::new(Vec::new());
    let said_raw = |root: u8, members: &[Vec<u8>]| {
        let collection = |b: &mut Vec<u8>| {
            *b = vec![1, root, 0, 0, 0];
            b.extend(u32::try_from(members.len()).unwrap().to_le_bytes());
            b.extend(members.concat());
        };
        let file = write_index_and_vectors_with(geo, None, collection);
        let source = open_bytes("c.parquet", file, None).unwrap();
        let (ds, report) = materialize(source.as_ref()).unwrap();
        assert!(ds.features[0].geometry.is_some());
        let of = |notes: &crate::loss::Notes| {
            let lost = notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedGeometry));
            lost.map(|n| n.as_str().trim_start_matches("c: ").to_string()).collect::<Vec<_>>()
        };
        let whole = of(&report.messages);
        // Split by type, only what can't be read is lost.
        let (points, report) = crate::source::split::materialize(source.as_ref()).unwrap();
        let shapes = report.split.iter().map(|l| l.features.len()).sum::<usize>();
        split.borrow_mut().push((points.features.len(), shapes, of(&report.messages).len()));
        let area = Request { extent: Some(Extent::new(-180.0, -90.0, 180.0, 90.0)), limit: 1000, own: None };
        assert_eq!(of(&source.read(&Request { extent: None, ..area }).unwrap().notes), whole);
        assert_eq!(of(&source.read(&area).unwrap().notes), whole);
        assert_eq!(of(&source.read_complete_extent(&area).unwrap().notes), whole);
        whole
    };
    let said = |members: &[&Geometry]| said_raw(7, &members.iter().map(|g| wkb::encode(g)).collect::<Vec<_>>());
    let notes = said(&[&point, &polygon]);
    assert!(matches!(notes.as_slice(), [n] if n.contains("1 feature lost parts of its geometry")), "{notes:?}");
    assert!(said(&[&point, &point]).is_empty());
    let line = |n: usize| Geometry::Line(vec![vec![Coord::new(0.0, 0.0); n]]);
    for with in [&[&point, &line(1)][..], &[&line(2), &line(1)], &[&point, &line(2)]] {
        assert_eq!(said(with), notes, "{with:?}");
    }
    // Also of a multipart line.
    let line = |n: usize| {
        let mut bytes = vec![1, 2, 0, 0, 0, n as u8, 0, 0, 0];
        bytes.extend((0..2 * n).flat_map(|v| (v as f64).to_le_bytes()));
        bytes
    };
    assert_eq!(said_raw(5, &[line(2), line(1)]), notes);
    assert!(said_raw(5, &[line(2), line(2)]).is_empty());
    let n = points().len();
    // Each read's rows kept, rows in the other types' layers, and loss notices, split by type.
    let want = [(n, 1, 0), (n, 0, 0), (n, 0, 1), (n, 0, 1), (n, 1, 0), (n, 0, 1), (n, 0, 0)];
    assert_eq!(split.into_inner(), want);
    // A conversion's output stays one layer and says the loss.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let file = write_index_and_vectors_with(geo, None, |b| {
            *b = vec![1, 7, 0, 0, 0, 2, 0, 0, 0];
            b.extend(wkb::encode(&point));
            b.extend(wkb::encode(&polygon));
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.parquet");
        std::fs::write(&path, file).unwrap();
        let source = parquet::ParquetSource::open_converted_path(&path, "c", None, None).unwrap();
        let (_, report) = crate::source::split::materialize(&source).unwrap();
        assert!(report.split.is_empty());
        assert_eq!(report.messages.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedGeometry)).count(), 1);
    }
}

/// A view that samples a GeoParquet says what the features it gives lost, not one it left out.
#[test]
fn a_sampled_geoparquet_says_only_what_its_features_lose() {
    let point = wkb::encode(&Geometry::Point(Coord::new(2.0, 2.0)));
    let line = wkb::encode(&Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]));
    let collection = [vec![1, 7, 0, 0, 0, 2, 0, 0, 0], point.clone(), line].concat();
    let field = arrow_schema::Field::new("geometry", arrow_schema::DataType::Binary, false);
    let schema = Arc::new(arrow_schema::Schema::new(vec![field]));
    let column = Arc::new(arrow_array::BinaryArray::from(vec![point.as_slice(), collection.as_slice()]));
    let rows = arrow_array::RecordBatch::try_new(schema.clone(), vec![column]).unwrap();
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":[]}}}"#;
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut file = Vec::new();
    let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut file, schema, Some(props)).unwrap();
    writer.write(&rows).unwrap();
    writer.close().unwrap();
    let source = open_bytes("c.parquet", file, None).unwrap();
    for (limit, said) in [(1, 0), (2, 1)] {
        let read = source.read(&Request { extent: Some(Extent::new(-5.0, -5.0, 5.0, 5.0)), limit, own: None }).unwrap();
        assert_eq!(read.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2][..limit]);
        let lost = read.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedGeometry)).count();
        assert_eq!(lost, said, "{limit}: {:?}", read.notes);
    }
}

/// What a view's features lost counts against the budget of what a read keeps, as the features do.
#[test]
fn what_a_geoparquet_views_features_lost_is_held_to_the_budget() {
    use arrow_schema::{DataType, Field as AField, Schema, TimeUnit};
    let point = wkb::encode(&Geometry::Point(Coord::new(2.0, 2.0)));
    let schema = Arc::new(Schema::new(vec![
        AField::new("seen", DataType::Timestamp(TimeUnit::Nanosecond, None), true),
        AField::new("geometry", DataType::Binary, false),
    ]));
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":[]}}}"#;
    // 200 rows, two to a group, whose date-times have digits past the microsecond or not.
    let open = |nanos: i64| {
        let props = ::parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
            .build();
        let mut file = Vec::new();
        let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut file, schema.clone(), Some(props)).unwrap();
        for _ in 0..100 {
            let places = arrow_array::BinaryArray::from(vec![point.as_slice(); 2]);
            let seen = arrow_array::TimestampNanosecondArray::from(vec![nanos; 2]);
            writer.write(&arrow_array::RecordBatch::try_new(schema.clone(), vec![Arc::new(seen), Arc::new(places)]).unwrap()).unwrap();
            writer.flush().unwrap();
        }
        writer.close().unwrap();
        parquet::ParquetSource::open_bytes(file, "d").unwrap()
    };
    let view = Request { extent: Some(Extent::new(-5.0, -5.0, 5.0, 5.0)), limit: 1000, own: None };
    let held = 200 * std::mem::size_of::<Value>() as u64;
    // Room for the values and half as much again.
    let budget = held * 3 / 4;
    assert_eq!(open(1_000).with_decoded_bytes(budget).read(&view).unwrap().features.len(), 200);
    let error = open(1_001).with_decoded_bytes(budget).read(&view).unwrap_err().to_string();
    assert!(error.contains("choose a smaller view or a lower limit"), "{error}");
    // Room for both.
    let read = open(1_001).with_decoded_bytes(held * 2).read(&view).unwrap();
    assert_eq!((read.features.len(), read.rounded_dates), (200, vec![200]));
}

/// A sample of a GeoParquet counts the date-times it rounded in the features it gives, not in one of
/// an earlier row group that it left out again.
#[test]
fn a_sampled_geoparquet_counts_only_the_dates_of_its_features() {
    use arrow_schema::{DataType, Field as AField, Schema, TimeUnit};
    let point = wkb::encode(&Geometry::Point(Coord::new(2.0, 2.0)));
    let schema = Arc::new(Schema::new(vec![
        AField::new("seen", DataType::Timestamp(TimeUnit::Nanosecond, None), true),
        AField::new("geometry", DataType::Binary, false),
    ]));
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":[]}}}"#;
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut file = Vec::new();
    let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut file, schema.clone(), Some(props)).unwrap();
    // Row 2 has digits past the microsecond.
    for group in [vec![1_000, 1_001], vec![2_000]] {
        let places = arrow_array::BinaryArray::from(vec![point.as_slice(); group.len()]);
        let seen = arrow_array::TimestampNanosecondArray::from(group);
        writer.write(&arrow_array::RecordBatch::try_new(schema.clone(), vec![Arc::new(seen), Arc::new(places)]).unwrap()).unwrap();
        writer.flush().unwrap();
    }
    writer.close().unwrap();
    let source = open_bytes("d.parquet", file, None).unwrap();
    for (limit, ids, rounded) in [(2, vec![1, 3], 0), (3, vec![1, 2, 3], 1)] {
        let read = source.read(&Request { extent: Some(Extent::new(-5.0, -5.0, 5.0, 5.0)), limit, own: None }).unwrap();
        assert_eq!(read.features.iter().map(|f| f.id).collect::<Vec<_>>(), ids);
        assert_eq!(read.rounded_dates.iter().sum::<usize>(), rounded, "{limit}");
    }
}

/// A view that each feature is tested against, as its box can't be given in the layer's system, is
/// sampled as it is read. What it says of dates that can't be read and of infinite heights is of
/// the features it gives, not of one it kept and left out again (#5938).
#[test]
fn a_view_sampled_as_it_is_read_counts_only_its_features_losses() {
    let d = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    let place = Geometry::Point(Coord::new(-81.0, 1.0));
    for (day, height) in [("2026-03-05", 5.0), ("2026-03-07", 1234.5), ("2026-03-07", 1234.5)] {
        ds.push(Some(place.clone()), vec![Value::Date(crate::Date::parse(day).unwrap())]);
        let shape = crate::Shape::with_zm(place.clone(), crate::Zm::new(Some(vec![height]), None).unwrap()).unwrap();
        ds.features.set_shape(ds.features.len() - 1, Some(shape), &mut crate::ZmDrops::default());
    }
    let replace = |path: &Path, pairs: [(&[u8], &[u8]); 2]| {
        let mut bytes = std::fs::read(path).unwrap();
        for (from, to) in pairs {
            let places: Vec<usize> = (0..=bytes.len() - from.len()).filter(|&i| bytes[i..].starts_with(from)).collect();
            for at in places {
                bytes[at..at + to.len()].copy_from_slice(to);
            }
        }
        std::fs::write(path, bytes).unwrap();
    };
    let heights: [(&[u8], &[u8]); 2] =
        [(&1234.5f64.to_le_bytes(), &f64::INFINITY.to_le_bytes()), (&1234.5f64.to_be_bytes(), &f64::INFINITY.to_be_bytes())];
    let view = Extent::new(-120.0, -30.0, 10.0, 30.0);
    for ext in ["shp", "fgb", "gpkg"] {
        let path = d.path().join(format!("pts.{ext}"));
        write_unbounded_view_fixture(&ds, &path);
        replace(&path, heights);
        let dates = if ext == "shp" { path.with_extension("dbf") } else { path.clone() };
        replace(&dates, [(b"20260307", b"2026xx07"), (b"2026-03-07", b"2026-xx-07")]);
        let mut sources = vec![open_path(&path, None).unwrap()];
        let bytes = std::fs::read(&path).unwrap();
        if ext == "gpkg" {
            sources.push(Box::new(gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(bytes)), None).unwrap()));
        } else if ext == "fgb" {
            let url = "https://test.example/sampled-losses.fgb";
            remote::testing::serve(url, bytes);
            sources.push(Box::new(open_driven(url)));
        }
        for (i, source) in sources.iter().enumerate() {
            for (limit, lost) in [(1, 0), (3, 2)] {
                let read = source.read(&Request { extent: Some(view), limit, own: None }).unwrap();
                assert_eq!((read.features.len(), read.matched), (limit, 3), "{ext} {i}");
                // A remote FlatGeobuf's dates stay text, so none is lost.
                let dates = if ext == "fgb" && i == 1 { 0 } else { lost };
                assert_eq!(read.unread_dates.iter().sum::<usize>(), dates, "{ext} {i}: dates of {limit}");
                let heights: Vec<_> = read.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
                assert_eq!(heights.len(), usize::from(lost > 0), "{ext} {i}: {heights:?}");
                assert!(heights.iter().all(|n| n.starts_with("2 features had infinite Z or M values")), "{ext} {i}: {heights:?}");
            }
        }
    }
}

/// Rows of a GeoPackage that share the key its index names can be more than a view's limit: what
/// those past it lost isn't said (#5938).
#[test]
fn a_geopackage_view_says_nothing_of_the_rows_past_its_limit() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("pts.gpkg");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    let place = Geometry::Point(Coord::new(1.0, 1.0));
    for _ in 0..3 {
        ds.push(Some(place.clone()), vec![Value::Date(crate::Date::parse("2026-03-05").unwrap())]);
        let shape = crate::Shape::with_zm(place.clone(), crate::Zm::new(Some(vec![1234.5]), None).unwrap()).unwrap();
        ds.features.set_shape(ds.features.len() - 1, Some(shape), &mut crate::ZmDrops::default());
    }
    crate::io::write_path(&ds, &path).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE rows AS SELECT * FROM pts;
         DROP TABLE pts;
         CREATE TABLE pts (fid INTEGER, n INTEGER, geom POINT, day DATE, PRIMARY KEY (fid, n));
         INSERT INTO pts SELECT 1, fid, geom, day FROM rows ORDER BY fid;
         DELETE FROM rtree_pts_geom WHERE id > 1;
         UPDATE pts SET day = '2026-xx-05' WHERE n > 1;",
    )
    .unwrap();
    let mut blob: Vec<u8> = db.query_row("SELECT geom FROM pts WHERE n = 2", [], |r| r.get(0)).unwrap();
    let at = blob.windows(8).rposition(|w| w == 1234.5f64.to_le_bytes()).unwrap();
    blob[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    db.execute("UPDATE pts SET geom = ?1 WHERE n > 1", [blob]).unwrap();
    drop(db);
    let source = open_path(&path, None).unwrap();
    for (limit, lost) in [(1, 0), (3, 2)] {
        let read = source.read(&Request { extent: Some(Extent::new(0.0, 0.0, 2.0, 2.0)), limit, own: None }).unwrap();
        assert_eq!((read.features.len(), read.complete), (limit, false));
        assert_eq!(read.unread_dates.iter().sum::<usize>(), lost, "{limit}");
        let heights: Vec<_> = read.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedZm)).collect();
        assert_eq!(heights.len(), usize::from(lost > 0), "{limit}: {heights:?}");
        assert!(heights.iter().all(|n| n.starts_with("2 features had infinite Z or M values")), "{heights:?}");
    }
}

/// A GeoParquet whose columns RustGIS has no field type for (binary, a list, a struct, a leaf
/// beside the bbox covering's box) are said and left out, while dates and timestamps become native
/// values and a decimal stored as bytes a number; the box's
/// zmin and zmax aren't, and a file of ordinary columns says nothing.
#[test]
fn geoparquet_columns_not_kept_or_read_as_numbers_are_said() {
    use arrow_array::builder::{Int32Builder, ListBuilder};
    use arrow_array::{
        BinaryArray, Date32Array, Decimal128Array, Float64Array, RecordBatch, StringArray, StructArray, TimestampMicrosecondArray,
        TimestampMillisecondArray,
    };
    use arrow_schema::{DataType, Field as AField, Fields, Schema, TimeUnit};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("columns.parquet");
    let wkb = wkb::encode(&Geometry::Point(Coord::new(1.0, 2.0)));
    let mut tags = ListBuilder::new(Int32Builder::new());
    tags.values().append_value(7);
    tags.append(true);
    let tags = tags.finish();
    let inner: Fields = vec![Arc::new(AField::new("a", DataType::Int64, true))].into_iter().collect();
    let extra = StructArray::new(inner.clone(), vec![Arc::new(arrow_array::Int64Array::from(vec![1]))], None);
    // The covering's box, with z bounds (part of the box) and a label (not).
    let mut box_fields: Vec<Arc<AField>> =
        ["xmin", "ymin", "xmax", "ymax", "zmin", "zmax"].map(|n| Arc::new(AField::new(n, DataType::Float64, false))).into();
    box_fields.push(Arc::new(AField::new("label", DataType::Utf8, true)));
    let mut box_cols: Vec<arrow_array::ArrayRef> =
        [1.0, 2.0, 1.0, 2.0, 0.0, 0.0].map(|v| Arc::new(Float64Array::from(vec![v])) as _).into();
    box_cols.push(Arc::new(StringArray::from(vec!["a"])));
    let box_fields: Fields = box_fields.into_iter().collect();
    let bbox = StructArray::new(box_fields.clone(), box_cols, None);
    let schema = Arc::new(Schema::new(vec![
        AField::new("name", DataType::Utf8, true),
        AField::new("price", DataType::Decimal128(30, 2), true),
        AField::new("photo", DataType::Binary, true),
        AField::new("tags", arrow_array::Array::data_type(&tags).clone(), true),
        AField::new("extra", DataType::Struct(inner), true),
        AField::new("seen", DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())), true),
        AField::new("logged", DataType::Timestamp(TimeUnit::Microsecond, None), true),
        AField::new("day", DataType::Date32, true),
        AField::new("geometry", DataType::Binary, false),
        AField::new("geometry_bbox", DataType::Struct(box_fields), false),
    ]));
    let cols: Vec<arrow_array::ArrayRef> = vec![
        Arc::new(StringArray::from(vec!["a"])),
        Arc::new(Decimal128Array::from(vec![12345]).with_precision_and_scale(30, 2).unwrap()),
        Arc::new(BinaryArray::from(vec![&b"\x89PNG"[..]])),
        Arc::new(tags),
        Arc::new(extra),
        Arc::new(TimestampMillisecondArray::from(vec![1_790_856_000_000]).with_timezone("UTC")),
        Arc::new(TimestampMicrosecondArray::from(vec![1_790_856_000_000_000])),
        Arc::new(Date32Array::from(vec![20_727])),
        Arc::new(BinaryArray::from(vec![wkb.as_slice()])),
        Arc::new(bbox),
    ];
    let geo = r#"{"version":"1.1.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"],
        "covering":{"bbox":{"xmin":["geometry_bbox","xmin"],"ymin":["geometry_bbox","ymin"],"xmax":["geometry_bbox","xmax"],"ymax":["geometry_bbox","ymax"]}}}}}"#;
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let mut w = ::parquet::arrow::ArrowWriter::try_new(std::fs::File::create(&path).unwrap(), schema.clone(), Some(props)).unwrap();
    w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
    w.close().unwrap();

    let left_out = "4 columns of types RustGIS has no field for were left out: \
                    photo (binary), tags (list), extra (struct), geometry_bbox (struct)";
    // Read in place: the source's notes, which adding the layer gives as notices.
    let src = open_path(&path, None).unwrap();
    let info = src.info();
    assert_eq!(info.notes[0].loss, Some(crate::loss::LossCode::DroppedColumn));
    assert_eq!(info.notes.texts().collect::<Vec<_>>(), vec![left_out.to_string()]);
    let names: Vec<&str> = info.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["name", "price", "seen", "logged", "day"]);
    // Read whole: the same, in the read's report, and the values as said.
    let (ds, report) = materialize(src.as_ref()).unwrap();
    assert_eq!(report.messages.texts().collect::<Vec<_>>(), vec![format!("columns: {left_out}")]);
    assert_eq!(
        ds.features[0].attrs,
        vec![
            Value::Text("a".into()),
            Value::Float(123.45),
            Value::DateTime(crate::DateTime::with_offset(1_790_856_000_000_000, 0).unwrap()),
            Value::DateTime(crate::DateTime::local(1_790_856_000_000_000).unwrap()),
            Value::Date(crate::Date::from_days(20_727).unwrap())
        ]
    );

    // Ordinary columns, with a bbox covering: nothing to say.
    let clean = d.path().join("clean.parquet");
    write_parquet(&clean, true);
    let src = open_path(&clean, None).unwrap();
    assert!(src.info().notes.is_empty(), "{:?}", src.info().notes);
    assert!(materialize(src.as_ref()).unwrap().1.messages.is_empty());
}

/// A FlatGeobuf's binary column, which RustGIS has no field type for, is said and left out, the
/// columns after it keeping their values; a file without one says nothing.
#[test]
fn flatgeobuf_binary_columns_are_said_and_left_out() {
    use flatgeobuf::geozero::{ColumnValue, PropertyProcessor};
    use flatgeobuf::{ColumnType, FgbWriter, GeometryType as G};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("blobs.fgb");
    let mut w = FgbWriter::create("blobs", G::Point).unwrap();
    w.add_column("name", ColumnType::String, |_, _| {});
    w.add_column("blob", ColumnType::Binary, |_, _| {});
    w.add_column("value", ColumnType::Long, |_, _| {});
    let g = flatgeobuf::geozero::wkb::Wkb(wkb::encode(&Geometry::Point(Coord::new(1.0, 2.0))));
    w.add_feature_geom(g, |f| {
        f.property(0, "name", &ColumnValue::String("a")).unwrap();
        f.property(1, "blob", &ColumnValue::Binary(b"\x89PNG")).unwrap();
        f.property(2, "value", &ColumnValue::Long(42)).unwrap();
    })
    .unwrap();
    w.write(std::fs::File::create(&path).unwrap()).unwrap();

    let note = "1 column of a type RustGIS has no field for was left out: blob (binary)";
    let src = open_path(&path, None).unwrap();
    assert_eq!(src.info().notes.texts().collect::<Vec<_>>(), vec![note.to_string()]);
    assert_eq!(src.info().notes[0].loss, Some(crate::loss::LossCode::DroppedColumn));
    let names: Vec<&str> = src.info().fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["name", "value"]);
    let (ds, report) = materialize(src.as_ref()).unwrap();
    assert_eq!(report.messages.texts().collect::<Vec<_>>(), vec![format!("blobs: {note}")]);
    assert_eq!(ds.features[0].attrs, vec![Value::Text("a".into()), Value::Int(42)]);

    let clean = d.path().join("clean.fgb");
    write_fgb(&clean);
    let src = open_path(&clean, None).unwrap();
    assert!(src.info().notes.is_empty(), "{:?}", src.info().notes);
}

/// A GeoPackage's BLOB columns, which RustGIS has no field type for, are said and left out by the
/// desktop reader and the browser's alike, the columns after them keeping their values; a table
/// without one says nothing (#2916).
#[test]
fn geopackage_blob_columns_are_said_and_left_out() {
    let d = tempfile::tempdir().unwrap();
    let blobs = |n: usize| {
        let path = d.path().join(format!("blobs{n}.gpkg"));
        write_gpkg(&path, false);
        let c = rusqlite::Connection::open(&path).unwrap();
        for i in 1..=n {
            c.execute_batch(&format!(
                "ALTER TABLE \"grid \"\"q\"\"\" ADD COLUMN b{i:02} BLOB; ALTER TABLE \"grid \"\"q\"\"\" ADD COLUMN after{i:02} TEXT;"
            ))
            .unwrap();
        }
        path
    };
    let notes = |path: &Path| {
        let bytes = Shared(Arc::new(std::fs::read(path).unwrap()));
        let mem = gpkg_mem::GpkgMemSource::open_shared(bytes, None).unwrap();
        let sql = open_path(path, None).unwrap();
        let said = |s: &dyn FeatureSource| {
            assert!(s.info().notes.iter().all(|n| n.loss == Some(crate::loss::LossCode::DroppedColumn)));
            s.info().notes.texts().map(str::to_string).collect::<Vec<_>>()
        };
        assert_eq!(said(&mem), said(sql.as_ref()), "the browser's reader says what the desktop's does");
        let fields: Vec<String> = sql.info().fields.iter().map(|f| f.name.clone()).collect();
        assert_eq!(mem.info().fields, sql.info().fields);
        // Read whole, the layer's name goes before it.
        let (_, report) = materialize(sql.as_ref()).unwrap();
        (said(sql.as_ref()), fields, report.messages.texts().map(str::to_string).collect::<Vec<_>>())
    };
    let one = notes(&blobs(1));
    assert_eq!(one.0, ["1 column of a type RustGIS has no field for was left out: b01 (binary)"]);
    assert_eq!(one.1, ["name", "value", "ok", "after01"]);
    assert_eq!(one.2, [format!("grid \"q\": {}", one.0[0])]);
    let two = notes(&blobs(2));
    assert_eq!(two.0, ["2 columns of types RustGIS has no field for were left out: b01 (binary), b02 (binary)"]);
    let many = notes(&blobs(13));
    let named: Vec<String> = (1..=12).map(|i| format!("b{i:02} (binary)")).collect();
    assert_eq!(many.0, [format!("13 columns of types RustGIS has no field for were left out: {} and 1 more", named.join(", "))]);
    // The table as the fixture writes it: nothing is left out, nothing said.
    let clean = d.path().join("clean.gpkg");
    write_gpkg(&clean, false);
    let none = notes(&clean);
    assert!(none.0.is_empty() && none.2.is_empty(), "{none:?}");
}

/// The tables of a GeoPackage, by name.
fn gpkg_tables(path: &Path) -> Vec<String> {
    let c = rusqlite::Connection::open(path).unwrap();
    let mut st = c.prepare("SELECT table_name FROM gpkg_contents ORDER BY table_name").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().collect::<std::result::Result<_, _>>().unwrap()
}

/// A table's count is the one GDAL keeps in `gpkg_ogr_contents`, when it keeps one with the
/// triggers that keep it up to date, so a large table isn't scanned to count it (#2849); else its
/// rows are counted, as before. A table with Z or M on every geometry is no exception.
#[test]
fn geopackage_count_is_the_one_gdal_keeps_when_it_keeps_one() {
    let workspace = tempfile::tempdir().unwrap();
    let mut parcels = Dataset::new("parcels", GeometryType::Point, vec![Field::new("apn", FieldType::Text)]);
    for i in 0..3 {
        parcels.push(Some(Geometry::Point(Coord::new(f64::from(i), 2.0))), vec![Value::Text(format!("00{i}"))]);
    }
    // The table of counts and the triggers GDAL keeps it with, as GDAL writes them.
    let kept = "DROP TABLE IF EXISTS gpkg_ogr_contents;
                CREATE TABLE gpkg_ogr_contents (table_name TEXT NOT NULL PRIMARY KEY, feature_count INTEGER DEFAULT NULL);
                CREATE TRIGGER \"trigger_insert_feature_count_parcels\" AFTER INSERT ON \"parcels\" BEGIN UPDATE gpkg_ogr_contents
                  SET feature_count = feature_count + 1 WHERE lower(table_name) = lower('parcels'); END;
                CREATE TRIGGER \"trigger_delete_feature_count_parcels\" AFTER DELETE ON \"parcels\" BEGIN UPDATE gpkg_ogr_contents
                  SET feature_count = feature_count - 1 WHERE lower(table_name) = lower('parcels'); END;";
    // The file's three rows, against what the table of counts says, and whether the count is kept.
    let cases = [
        ("kept", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 250000);"), 250_000, true),
        ("kept zero", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 0);"), 0, true),
        ("upper-case name", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('PARCELS', 7);"), 7, true),
        // Names differing in case are two rows (the key is case-sensitive): the table's own is taken.
        ("a row for each case", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('PARCELS', 7), ('parcels', 250000);"), 250_000, true),
        // The table's own row says no count: it is counted, whatever another row says.
        ("own row null", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('PARCELS', 250000), ('parcels', NULL);"), 3, false),
        // The column's INTEGER affinity stores text digits as a number.
        ("digits as text", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', '250000');"), 250_000, true),
        // Without either trigger nothing kept it up to date (GDAL drops them while it writes).
        (
            "no insert trigger",
            format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 250000); DROP TRIGGER trigger_insert_feature_count_parcels;"),
            3,
            false,
        ),
        (
            "no delete trigger",
            format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 250000); DROP TRIGGER trigger_delete_feature_count_parcels;"),
            3,
            false,
        ),
        (
            "triggers on another table",
            format!(
                "{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 250000);
                 DROP TRIGGER trigger_insert_feature_count_parcels; DROP TRIGGER trigger_delete_feature_count_parcels;
                 CREATE TABLE other (v); CREATE TRIGGER trigger_insert_feature_count_parcels AFTER INSERT ON other BEGIN SELECT 1; END;
                 CREATE TRIGGER trigger_delete_feature_count_parcels AFTER DELETE ON other BEGIN SELECT 1; END;"
            ),
            3,
            false,
        ),
        ("null", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', NULL);"), 3, false),
        ("no table", "DROP TABLE IF EXISTS gpkg_ogr_contents;".to_string(), 3, false),
        ("no row", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('roads', 9);"), 3, false),
        ("negative", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', -5);"), 3, false),
        ("text", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 'many');"), 3, false),
        ("fraction", format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 2.5);"), 3, false),
        (
            "z on every geometry",
            format!("{kept} INSERT INTO gpkg_ogr_contents VALUES ('parcels', 250000); UPDATE gpkg_geometry_columns SET z = 1;"),
            250_000,
            true,
        ),
    ];
    for (case, sql, count, is_kept) in cases {
        let path = workspace.path().join(format!("{}.gpkg", case.replace(' ', "-")));
        crate::io::write_path(&parcels, &path).unwrap();
        rusqlite::Connection::open(&path).unwrap().execute_batch(&sql).unwrap();
        let src = open_path(&path, Some("parcels")).unwrap();
        assert_eq!(src.info().count, Some(count), "{case}");
        // A preview gets the rows there are, whatever the count says: a count past them (an
        // `INSERT OR REPLACE` leaves it high, a file may say any number) doesn't thin it.
        // Its progress, and a whole read's (Load All), has the rows counted as its total, or none
        // (unknown) for a kept count.
        let total = if is_kept { 0 } else { 3 };
        let watched = |read: &dyn Fn() -> usize| {
            let probe = std::sync::Arc::new(crate::progress::tests::Counted::default());
            let _watched = crate::progress::install(Some(probe.clone()));
            (read(), probe.total.load(std::sync::atomic::Ordering::Relaxed))
        };
        let preview = || {
            let batch = src.read(&Request { extent: None, limit: 100, own: None }).unwrap();
            if batch.complete { batch.features.len() } else { 0 }
        };
        assert_eq!(watched(&preview), (3, total), "{case}: preview");
        let whole = || materialize(src.as_ref()).unwrap().0.features.len();
        assert_eq!(watched(&whole), (3, total), "{case}: whole read");
    }
}

/// Text in a date-time field with digits past the microsecond is written as a read takes it: as
/// that date-time, to the millisecond and counted, not kept as text a read would call no date.
#[test]
fn geopackage_writes_fine_date_time_text_as_a_date_time() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("fine.gpkg");
    let mut ds = Dataset::new("fine", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("2026-03-05T14:30:00.1234567Z".into())]);
    assert_eq!(crate::io::fine_dates(ds.features.rows(), &ds.fields), [1]);
    assert_eq!(crate::io::text_in_dates(ds.features.rows(), &ds.fields), [0], "a read takes it as a date-time");
    crate::io::write_path(&ds, &path).unwrap();
    let stored: String = rusqlite::Connection::open(&path).unwrap().query_row("SELECT seen FROM fine", [], |r| r.get(0)).unwrap();
    assert_eq!(stored, "2026-03-05T14:30:00.123Z");
}

/// Text or a blob another program left in a GeoPackage number column, and a whole number past 2^53
/// in a decimal column, read as empty or rounded and said, on the desktop and in the browser; a
/// clean file says nothing.
#[test]
fn geopackage_values_that_dont_fit_a_number_field_are_said() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("t.gpkg");
    let mut t = Dataset::new("t", GeometryType::Point, vec![Field::new("pop", FieldType::Integer), Field::new("area", FieldType::Double)]);
    for (p, a) in [(1, 1.5), (2, 2.5), (3, 3.5), (4, 4.5)] {
        t.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(p), Value::Float(a)]);
    }
    crate::io::write_path(&t, &path).unwrap();
    let read = || {
        let desktop = open_path(&path, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&path).unwrap())), None).unwrap();
        [desktop.as_ref(), &browser as &dyn FeatureSource].map(|src| {
            let (ds, report) = materialize(src).unwrap();
            let values: Vec<Vec<Value>> = ds.features.iter().map(|f| f.attrs.clone()).collect();
            let said: Vec<_> = report.messages.iter().map(|n| (n.text.clone(), n.loss)).collect();
            (values, said)
        })
    };
    for (_, said) in read() {
        assert_eq!(said, []);
    }
    let c = rusqlite::Connection::open(&path).unwrap();
    // The spatial index's triggers call functions only SpatiaLite has; the geometry stays.
    let triggers: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(|n| n.unwrap())
        .collect();
    for t in triggers {
        c.execute(&format!("DROP TRIGGER \"{t}\""), []).unwrap();
    }
    // NUMERIC reads as a decimal field and keeps a whole number as one.
    c.execute("ALTER TABLE t ADD COLUMN big NUMERIC", []).unwrap();
    c.execute("UPDATE t SET big = 9007199254740993 WHERE fid = 1", []).unwrap();
    c.execute("UPDATE t SET big = 5 WHERE fid = 2", []).unwrap();
    // A blob in a text column is its text: nothing lost, nothing said.
    c.execute("ALTER TABLE t ADD COLUMN name TEXT", []).unwrap();
    c.execute("UPDATE t SET name = x'6869' WHERE fid = 3", []).unwrap();
    // Bytes that aren't UTF-8 in a text column, stored as text and as a blob: read with U+FFFD in
    // their place, and said.
    c.execute("UPDATE t SET name = CAST(x'ff68' AS TEXT) WHERE fid = 4", []).unwrap();
    c.execute("UPDATE t SET name = x'ff69' WHERE fid = 1", []).unwrap();
    c.execute("UPDATE t SET pop = 'n/a', area = 'n/a' WHERE fid = 2", []).unwrap();
    c.execute("UPDATE t SET pop = x'00ff', area = x'00' WHERE fid = 3", []).unwrap();
    c.execute("UPDATE t SET pop = '', area = '<Null>' WHERE fid = 4", []).unwrap();
    drop(c);
    for (values, said) in read() {
        assert_eq!(values[0], [Value::Int(1), Value::Float(1.5), Value::Float(9_007_199_254_740_992.0), Value::Text("\u{FFFD}i".into())]);
        assert_eq!(values[1], [Value::Null, Value::Null, Value::Float(5.0), Value::Null]);
        assert_eq!(values[2], [Value::Null, Value::Null, Value::Null, Value::Text("hi".into())]);
        assert_eq!(values[3], [Value::Null, Value::Null, Value::Null, Value::Text("\u{FFFD}h".into())]);
        let dropped = Some(crate::loss::LossCode::DroppedValue);
        let rounded = Some(crate::loss::LossCode::ChangedRounded);
        assert_eq!(
            said,
            [
                ("t: 4 values aren't numbers and were read as empty, in 'pop', 'area'".to_string(), dropped),
                ("t: 1 number was rounded to the nearest decimal number, changing digits before the point, as a decimal field doesn't keep more than 15 or 16 digits, in 'big'".to_string(), rounded),
                ("t: 2 text values aren't valid UTF-8 and were read with U+FFFD in place of the bytes that can't be read, in 'name'; a GeoPackage holds its text in UTF-8".to_string(), Some(crate::loss::LossCode::ChangedEncoding)),
            ]
        );
    }
}

/// Number text a decimal can't hold as written is counted as rounded, and text or a blob that isn't
/// UTF-8 as not valid in it; numbers that fit and UTF-8 text are counted as nothing.
#[test]
fn number_text_that_rounds_and_text_that_isnt_utf8_are_counted() {
    let (mut unread, mut rounded) = (Vec::new(), Vec::new());
    for (text, ty) in [
        ("9007199254740993", FieldType::Double),
        ("9223372036854775809", FieldType::Integer),
        ("9007199254740993.0", FieldType::Double),
        // A fraction that rounds up into the whole number changes it.
        ("2.99999999999999999", FieldType::Double),
    ] {
        assert!(matches!(super::number_text(text, ty, &mut unread, Some(&mut rounded), 0), Value::Float(_)), "{text}");
    }
    assert_eq!((unread.as_slice(), rounded.as_slice()), (&[][..], &[4][..]));
    rounded.clear();
    for (text, ty) in [
        ("2.5", FieldType::Double),
        ("0.1", FieldType::Double),
        ("12", FieldType::Integer),
        ("1e3", FieldType::Double),
        // A long fraction reads as the nearest decimal: no whole-number digit is lost.
        ("0.12345678901234567891", FieldType::Double),
        ("1.00000000000000001", FieldType::Double),
    ] {
        super::number_text(text, ty, &mut unread, Some(&mut rounded), 0);
    }
    assert!(unread.is_empty() && rounded.is_empty(), "{unread:?} {rounded:?}");
    // NaN and infinity written as words are kept, uncounted; a number in digits past a decimal's
    // range is empty, and counted.
    for text in ["nan", "inf", "-Infinity"] {
        assert!(
            matches!(super::number_text(text, FieldType::Double, &mut unread, Some(&mut rounded), 0), Value::Float(f) if !f.is_finite()),
            "{text}"
        );
    }
    assert!(unread.is_empty() && rounded.is_empty(), "{unread:?} {rounded:?}");
    for text in ["1e400", "-1e400"] {
        assert_eq!(super::number_text(text, FieldType::Double, &mut unread, Some(&mut rounded), 0), Value::Null, "{text}");
    }
    assert_eq!((unread.as_slice(), rounded.as_slice()), (&[2][..], &[][..]));
    let mut not_utf8 = Vec::new();
    assert_eq!(super::utf8_text(b"hi", &mut not_utf8, 0), Value::Text("hi".into()));
    assert!(not_utf8.is_empty());
    assert_eq!(super::utf8_text(b"\xffh", &mut not_utf8, 1), Value::Text("\u{FFFD}h".into()));
    assert_eq!(not_utf8, [0, 1]);
}

/// Text another program left in a GeoPackage yes/no column reads as yes or no when it is a yes/no
/// word; other text reads as empty, and is said, on the desktop and in the browser.
#[test]
fn geopackage_yes_no_text_that_isnt_yes_or_no_is_said() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("gates.gpkg");
    let mut gates = Dataset::new("gates", GeometryType::Point, vec![Field::new("open", FieldType::Boolean)]);
    for v in [Value::Bool(true), Value::Null, Value::Null, Value::Null] {
        gates.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![v]);
    }
    crate::io::write_path(&gates, &path).unwrap();
    let read = |odd: &str| {
        let c = rusqlite::Connection::open(&path).unwrap();
        // The spatial index's triggers call functions only SpatiaLite has; the geometry stays.
        let triggers: Vec<String> = c
            .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|n| n.unwrap())
            .collect();
        for t in triggers {
            c.execute(&format!("DROP TRIGGER \"{t}\""), []).unwrap();
        }
        c.execute("UPDATE gates SET open = 'No' WHERE fid = 2", []).unwrap();
        c.execute("UPDATE gates SET open = ?1 WHERE fid = 3", [odd]).unwrap();
        c.execute("UPDATE gates SET open = '' WHERE fid = 4", []).unwrap();
        drop(c);
        let desktop = open_path(&path, None).unwrap();
        let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&path).unwrap())), None).unwrap();
        [desktop.as_ref(), &browser as &dyn FeatureSource].map(|src| {
            let (ds, report) = materialize(src).unwrap();
            let values: Vec<Value> = ds.features.iter().map(|f| f.attrs[0].clone()).collect();
            let said: Vec<_> = report.messages.iter().filter(|n| n.text.contains("yes or no")).map(|n| (n.text.clone(), n.loss)).collect();
            (values, said)
        })
    };
    for (values, said) in read("maybe") {
        assert_eq!(values, [Value::Bool(true), Value::Bool(false), Value::Null, Value::Null]);
        let code = Some(crate::loss::LossCode::DroppedValue);
        assert_eq!(said, [("gates: 1 value isn't yes or no and was read as empty, in 'open'".to_string(), code)]);
    }
    // An export writes a yes/no field's values as a yes/no field reads them, and counts the rest.
    let mut odd = Dataset::new("odd", GeometryType::Point, vec![Field::new("open", FieldType::Boolean)]);
    for v in [Value::Float(2.0), Value::Float(0.5), Value::Text("no".into()), Value::Text("maybe".into()), Value::Null] {
        odd.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![v]);
    }
    let counts = crate::io::unheld_yes_no(&odd);
    assert_eq!(
        crate::io::unheld_yes_no_note(&odd.fields, &counts, "odd.gpkg").map(|n| (n.text, n.loss)),
        Some((
            "odd.gpkg: 2 values aren't yes or no and were written empty, in 'open'".to_string(),
            Some(crate::loss::LossCode::DroppedValue)
        ))
    );
    let clean = crate::io::unheld_yes_no(&gates);
    assert_eq!(crate::io::unheld_yes_no_note(&gates.fields, &clean, "gates.gpkg"), None);
    let odd_path = workspace.path().join("odd.gpkg");
    crate::io::write_path(&odd, &odd_path).unwrap();
    let (ds, _) = materialize(open_path(&odd_path, None).unwrap().as_ref()).unwrap();
    let values: Vec<Value> = ds.features.iter().map(|f| f.attrs[0].clone()).collect();
    assert_eq!(values, [Value::Bool(true), Value::Null, Value::Bool(false), Value::Null, Value::Null]);
    for (values, said) in read("t") {
        assert_eq!(values, [Value::Bool(true), Value::Bool(false), Value::Bool(true), Value::Null]);
        assert!(said.is_empty(), "{said:?}");
    }
}

/// A GeoPackage export writes DATE and DATETIME columns, as GeoPackage gives them: a date-time with
/// a zone in UTC with `Z` (its other offset said), one without a zone without, milliseconds always.
/// The desktop and browser readers read them back as dates; a value that isn't one, as null, said
/// with its field.
#[test]
fn geopackage_dates_are_written_and_read_as_dates() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("permits.gpkg");
    let fields = vec![Field::new("issued", FieldType::Date), Field::new("seen", FieldType::DateTime)];
    let mut permits = Dataset::new("permits", GeometryType::Point, fields);
    let (day, at) = (|d| Value::parse(d, FieldType::Date), |t| Value::parse(t, FieldType::DateTime));
    let rows = [
        [day("2026-03-05"), at("2026-03-05T14:30:00+02:00")],
        [day("1999-12-31"), at("2026-03-05T14:30:00.250")],
        [Value::Null, Value::Null],
        // What another program may leave: text that isn't a date, a number, and empty text (no loss).
        [Value::Text("2026-02-30".into()), Value::Int(1_772_700_000)],
        [Value::Text(String::new()), Value::Null],
        // A midnight without a zone says a day: a date.
        [Value::Text("2026-01-01T00:00:00".into()), Value::Null],
    ];
    for row in &rows {
        permits.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), row.to_vec());
    }
    crate::io::write_path(&permits, &path).unwrap();
    assert_eq!(
        crate::io::utc_dates_note(&permits.fields, &crate::io::offset_dates(permits.features.rows(), &permits.fields), "permits.gpkg")
            .as_ref()
            .map(crate::loss::Note::as_str),
        Some("permits.gpkg: 1 date-time was written in UTC, as GeoPackage stores them, without their own offsets, in 'seen'")
    );
    // Milliseconds are all a DATETIME holds: finer digits are rounded, and said; none lost, none said.
    assert_eq!(crate::io::fine_dates(permits.features.rows(), &permits.fields), [0, 0]);
    let mut fine = Dataset::new("fine", GeometryType::Point, permits.fields.clone());
    for t in ["2026-03-05T14:30:00.000750+02:00", "2026-03-05T14:30:00.000400", "9999-12-31T23:59:59.999999Z", "2026-03-05T14:30:00.5"] {
        fine.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Null, at(t)]);
    }
    assert_eq!(
        crate::io::fine_dates_note(&fine.fields, &crate::io::fine_dates(fine.features.rows(), &fine.fields), "fine.gpkg")
            .as_ref()
            .map(crate::loss::Note::as_str),
        Some("fine.gpkg: 3 date-times were rounded to the millisecond, as GeoPackage stores them, in 'seen'")
    );
    let rounded = workspace.path().join("fine.gpkg");
    crate::io::write_path(&fine, &rounded).unwrap();
    let stored: Vec<String> = rusqlite::Connection::open(&rounded)
        .unwrap()
        .prepare("SELECT seen FROM fine ORDER BY fid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(stored, ["2026-03-05T12:30:00.001Z", "2026-03-05T14:30:00.000", "9999-12-31T23:59:59.999Z", "2026-03-05T14:30:00.500"]);
    let c = rusqlite::Connection::open(&path).unwrap();
    let declared: Vec<String> = c
        .prepare("SELECT type FROM pragma_table_info('permits') WHERE name IN ('issued', 'seen') ORDER BY cid")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    assert_eq!(declared, ["DATE", "DATETIME"]);
    let stored: Vec<(Option<String>, Option<String>)> = c
        .prepare("SELECT issued, seen FROM permits ORDER BY fid LIMIT 3")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    let text = |s: &str| Some(s.to_string());
    assert_eq!(
        stored,
        [(text("2026-03-05"), text("2026-03-05T12:30:00.000Z")), (text("1999-12-31"), text("2026-03-05T14:30:00.250")), (None, None)]
    );
    drop(c);
    let desktop = open_path(&path, None).unwrap();
    let browser = gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&path).unwrap())), None).unwrap();
    for src in [desktop.as_ref(), &browser as &dyn FeatureSource] {
        assert_eq!(src.info().fields.iter().map(|f| f.ty).collect::<Vec<_>>(), [FieldType::Date, FieldType::DateTime]);
        let (ds, report) = materialize(src).unwrap();
        let read: Vec<_> = ds.features.iter().map(|f| f.attrs.clone()).collect();
        let null = vec![Value::Null; 2];
        // The moment is kept, at UTC.
        let utc = vec![day("2026-03-05"), at("2026-03-05T12:30:00Z")];
        assert_eq!(read, [utc, rows[1].to_vec(), null.clone(), null.clone(), null.clone(), vec![day("2026-01-01"), Value::Null]]);
        assert!(report.messages.says("permits: 2 values aren't dates and were read as empty, in 'issued', 'seen'"), "{report:?}");
    }
    // The export says the text it wrote in a date field that isn't a date, and a date-time with a
    // time in one, which reads back empty too.
    let mut moment = Dataset::new("m", GeometryType::None, permits.fields.clone());
    moment.push(None, vec![at("2026-03-05T14:30:00"), Value::Int(1_772_700_000)]);
    assert_eq!(crate::io::text_in_dates(moment.features.rows(), &moment.fields), [1, 1]);
    let text = crate::io::text_in_dates(permits.features.rows(), &permits.fields);
    assert_eq!(
        crate::io::text_in_dates_note(&permits.fields, &text, "permits.gpkg").as_ref().map(crate::loss::Note::as_str),
        Some("permits.gpkg: 2 values aren't dates and were written as they are, and read back empty, in 'issued', 'seen'")
    );
    // Dates by a declared type's own name, not a part of another.
    let ty = |d: &str| super::gpkg_blob::field_type(d);
    assert_eq!(
        ["DATE", "datetime", "TIMESTAMP(3)", "UPDATED_INT", "DATEish TEXT", "TEXT"].map(ty),
        [
            Some(FieldType::Date),
            Some(FieldType::DateTime),
            Some(FieldType::DateTime),
            Some(FieldType::Integer),
            Some(FieldType::Text),
            Some(FieldType::Text)
        ]
    );
    // A clean table says nothing.
    let clean = workspace.path().join("clean.gpkg");
    permits.features = permits.features.iter().take(3).cloned().collect::<Vec<_>>().into();
    crate::io::write_path(&permits, &clean).unwrap();
    let (_, report) = materialize(open_path(&clean, None).unwrap().as_ref()).unwrap();
    assert!(!report.messages.iter().any(|m| m.contains("aren't dates") || m.contains("isn't a date")), "{report:?}");
}

/// An export into an existing GeoPackage adds a table beside the others, refuses one whose name
/// is taken, and replaces a feature or attribute table (its spatial index too) when asked; the
/// other tables, an attribute table among them, are as they were.
#[test]
fn geopackage_export_adds_and_replaces_tables_and_keeps_the_others() {
    use crate::io::{GpkgMode, GpkgTable, GpkgWritten, write_path_to};
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("county.gpkg");
    let mut parcels = Dataset::new("parcels", GeometryType::Point, vec![Field::new("apn", FieldType::Text)]);
    parcels.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("001".into())]);
    crate::io::write_path(&parcels, &path).unwrap();
    // An attribute table, and the feature counts GDAL keeps.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE owners (name TEXT); INSERT INTO owners VALUES ('Shelby');
             INSERT INTO gpkg_contents (table_name, data_type, identifier) VALUES ('owners', 'attributes', 'owners');
             CREATE TABLE gpkg_ogr_contents (table_name TEXT NOT NULL PRIMARY KEY, feature_count INTEGER DEFAULT NULL);
             INSERT INTO gpkg_ogr_contents VALUES ('parcels', 1);
             CREATE TRIGGER wipe AFTER INSERT ON gpkg_contents BEGIN DELETE FROM owners; END;",
        )
        .unwrap();
    let mut permits = Dataset::new("permits", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..3 {
        permits.push(Some(Geometry::Point(Coord::new(10.0 + i as f64, 20.0))), vec![Value::Int(i)]);
    }
    let to = |mode, name: Option<&str>| GpkgTable { mode, name: name.map(String::from) };
    let written = write_path_to(&permits, &path, Crs::LonLat, &to(GpkgMode::AddTable, None)).unwrap();
    assert_eq!(
        written,
        (
            0,
            Some(GpkgWritten {
                table: "permits".into(),
                replaced: false,
                dependents: vec![],
                declaration_changes: Default::default(),
                dropped: Default::default()
            }),
            Vec::new()
        )
    );
    rusqlite::Connection::open(&path).unwrap().execute_batch("INSERT INTO gpkg_ogr_contents VALUES ('permits', 3)").unwrap();
    assert_eq!(gpkg_tables(&path), ["owners", "parcels", "permits"]);
    // The file's own trigger on its contents didn't run.
    let owners =
        |p: &Path| rusqlite::Connection::open(p).unwrap().query_row("SELECT count(*) FROM owners", [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(owners(&path), 1);
    let read = |t: &str, extent| open_path(&path, Some(t)).unwrap().read(&Request { extent, limit: 100, own: None }).unwrap().features;
    assert_eq!(read("permits", None).len(), 3);
    // Its spatial index answers an extent query.
    assert_eq!(read("permits", Some(Extent::new(10.5, 19.0, 11.5, 21.0))).len(), 1);
    assert_eq!(read("parcels", None)[0].attrs, [Value::Text("001".into())]);

    // A name taken (whatever its case) is refused unless replacing, and the file is unchanged.
    let before = std::fs::read(&path).unwrap();
    let mut before_index = before.clone();
    for name in [None, Some("PERMITS"), Some("owners_idx")] {
        if name == Some("owners_idx") {
            assert_eq!(std::fs::read(&path).unwrap(), before, "the refusals changed nothing");
            rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE INDEX owners_idx ON owners (name)").unwrap();
            before_index = std::fs::read(&path).unwrap();
        }
        let e = write_path_to(&permits, &path, Crs::LonLat, &to(GpkgMode::AddTable, name)).unwrap_err().to_string();
        assert!(e.contains("already has"), "{name:?}: {e}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), before_index, "the index refusal changed nothing");
    assert_ne!(before, before_index, "the index was added");

    // Replacing: fewer features, in another system, and its old spatial index gone. A view on the
    // table is named, as it reads the new one.
    rusqlite::Connection::open(&path).unwrap().execute_batch("CREATE VIEW recent_permits AS SELECT * FROM permits").unwrap();
    let mut fewer = permits.clone();
    fewer.features.truncate_rows(1);
    // The replaced table's `last_change` (here later than now, as a pinned time can be) is moved
    // past, so saving edits loaded before can't take the new table for the old one.
    let stamp = |p: &Path| {
        rusqlite::Connection::open(p)
            .unwrap()
            .query_row("SELECT last_change FROM gpkg_contents WHERE table_name = 'permits'", [], |r| r.get::<_, String>(0))
            .unwrap()
    };
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE gpkg_contents SET last_change = '2999-01-01T00:00:00.000Z' WHERE table_name = 'permits'", [])
        .unwrap();
    let replaced = write_path_to(&fewer, &path, Crs::WebMercator, &to(GpkgMode::ReplaceTable, None)).unwrap();
    assert_eq!(
        replaced.1,
        Some(GpkgWritten {
            table: "permits".into(),
            replaced: true,
            dependents: vec!["recent_permits".into()],
            declaration_changes: Default::default(),
            dropped: Default::default()
        })
    );
    assert_eq!(stamp(&path), "2999-01-01T00:00:00.001Z");
    assert_eq!(gpkg_tables(&path), ["owners", "parcels", "permits"]);
    let s = open_path(&path, Some("permits")).unwrap();
    assert_eq!(s.info().count, Some(1));
    assert_eq!(s.info().coordinate_system(), Some(Crs::WebMercator));
    let c = rusqlite::Connection::open(&path).unwrap();
    let count = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT count(*) FROM rtree_permits_geom"), 1);
    assert_eq!(count("SELECT count(*) FROM gpkg_geometry_columns WHERE table_name = 'permits'"), 1);
    assert_eq!(count("SELECT count(*) FROM gpkg_extensions WHERE table_name = 'permits'"), 1);
    assert_eq!(count("SELECT count(*) FROM gpkg_spatial_ref_sys WHERE srs_id = 3857"), 1);
    // The old table's cached count is gone with it; the others' are kept.
    assert_eq!(count("SELECT count(*) FROM gpkg_ogr_contents WHERE table_name = 'permits'"), 0);
    assert_eq!(count("SELECT count(*) FROM gpkg_ogr_contents WHERE table_name = 'parcels'"), 1);
    assert_eq!(c.query_row("SELECT name FROM owners", [], |r| r.get::<_, String>(0)).unwrap(), "Shelby");
    drop(c);
    // A second table in that system reuses its entry.
    let more = write_path_to(&fewer, &path, Crs::WebMercator, &to(GpkgMode::AddTable, Some("permits_2027"))).unwrap();
    assert_eq!(
        more.1,
        Some(GpkgWritten {
            table: "permits_2027".into(),
            replaced: false,
            dependents: vec![],
            declaration_changes: Default::default(),
            dropped: Default::default()
        })
    );
    // Its spatial index triggers mention `permits` within their own table's name, but don't use
    // it, so replacing `permits` again names only the view.
    let again = write_path_to(&fewer, &path, Crs::WebMercator, &to(GpkgMode::ReplaceTable, Some("permits"))).unwrap();
    assert_eq!(
        again.1,
        Some(GpkgWritten {
            table: "permits".into(),
            replaced: true,
            dependents: vec!["recent_permits".into()],
            declaration_changes: Default::default(),
            dropped: Default::default()
        })
    );
    // Replacing a table not there (a misspelt name) is refused rather than adding one.
    let e = write_path_to(&fewer, &path, Crs::LonLat, &to(GpkgMode::ReplaceTable, Some("permit"))).unwrap_err().to_string();
    assert!(e.contains("no table permit to replace"), "{e}");
    let c = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(c.query_row("SELECT count(*) FROM gpkg_spatial_ref_sys WHERE srs_id = 3857", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
    // A table without geometry replaces an attribute table, adding no spatial reference system.
    let systems = || {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.query_row("SELECT count(*) FROM gpkg_spatial_ref_sys", [], |r| r.get::<_, i64>(0)).unwrap()
    };
    let before_systems = systems();
    let mut owners = Dataset::new("owners", GeometryType::None, vec![Field::new("name", FieldType::Text)]);
    owners.push(None, vec![Value::Text("Memphis".into())]);
    owners.push(None, vec![Value::Text("Germantown".into())]);
    drop(c);
    write_path_to(&owners, &path, Crs::from_epsg(32616).unwrap(), &to(GpkgMode::ReplaceTable, None)).unwrap();
    assert_eq!(systems(), before_systems);
    let c = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(c.query_row("SELECT count(*) FROM owners", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    drop(c);
    assert_eq!(read("parcels", None).len(), 1, "untouched throughout");
}

/// Replacing a table counts what the new one is made without, each kind by itself, and nothing for
/// a table with only what every export makes (its spatial index) or a program keeps for speed (the
/// feature count GDAL's triggers keep).
#[test]
fn geopackage_replacing_a_table_counts_what_goes_with_it() {
    use crate::io::{GpkgDropped, GpkgMode, GpkgTable, write_path_to};
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("county.gpkg");
    let mut permits = Dataset::new("Permits", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    permits.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
    crate::io::write_path(&permits, &path).unwrap();
    let replace = || {
        let to = GpkgTable { mode: GpkgMode::ReplaceTable, name: None };
        write_path_to(&permits, &path, Crs::LonLat, &to).unwrap().1.unwrap().dropped
    };
    let run = |sql: &str| rusqlite::Connection::open(&path).unwrap().execute_batch(sql).unwrap();
    // As GDAL leaves a table: its spatial index, and a feature count kept by triggers.
    run("CREATE TABLE gpkg_ogr_contents (table_name TEXT NOT NULL PRIMARY KEY, feature_count INTEGER DEFAULT NULL);
         INSERT INTO gpkg_ogr_contents VALUES ('Permits', 1);
         CREATE TRIGGER \"trigger_insert_feature_count_Permits\" AFTER INSERT ON \"Permits\"
            BEGIN UPDATE gpkg_ogr_contents SET feature_count = feature_count + 1 WHERE lower(table_name) = lower('Permits'); END;
         CREATE TRIGGER \"trigger_delete_feature_count_Permits\" AFTER DELETE ON \"Permits\"
            BEGIN UPDATE gpkg_ogr_contents SET feature_count = feature_count - 1 WHERE lower(table_name) = lower('Permits'); END;
         INSERT INTO gpkg_extensions VALUES ('Permits', 'geom', 'gpkg_geom_CURVEPOLYGON', 'http://example.test', 'read-write');
         UPDATE gpkg_contents SET identifier = 'Permits_2' WHERE table_name = 'Permits';");
    assert_eq!(replace(), GpkgDropped::default());
    // Records of another table aren't this one's.
    run("CREATE TABLE gpkg_data_columns (table_name TEXT NOT NULL, column_name TEXT NOT NULL, description TEXT);
         INSERT INTO gpkg_data_columns VALUES ('permits', 'n', 'Number'), ('Permits', 'geom', 'Place'), ('other', 'n', 'Number');
         CREATE TABLE gpkg_metadata_reference (reference_scope TEXT NOT NULL, table_name TEXT);
         INSERT INTO gpkg_metadata_reference VALUES ('table', 'Permits'), ('geopackage', NULL);
         INSERT INTO gpkg_extensions VALUES ('Permits', 'n', 'acme_units', 'http://example.test', 'read-write');
         UPDATE gpkg_contents SET description = 'Issued permits', identifier = 'Permits_2026 issued' WHERE table_name = 'Permits';
         CREATE INDEX by_n ON Permits (n); CREATE UNIQUE INDEX by_place ON Permits (geom);
         CREATE TRIGGER noted AFTER INSERT ON Permits BEGIN SELECT 1; END;
         CREATE TRIGGER rtree_Permits_audit AFTER INSERT ON Permits BEGIN SELECT 1; END;");
    assert_eq!(replace(), GpkgDropped { indexes: 2, triggers: 2, descriptions: 4, metadata_links: 1, extensions: 1 });
    assert_eq!(replace(), GpkgDropped::default(), "nothing is left to drop");
    // A sibling table named `pragma_table_info` does not shadow column inspection, and titles
    // `register` never generates (empty, zero, 1, or leading-zero suffixes) still count.
    run("CREATE TABLE pragma_table_info (id INTEGER);");
    for custom in ["Permits_", "Permits_0", "Permits_1", "Permits_01"] {
        run(&format!("UPDATE gpkg_contents SET identifier = '{custom}' WHERE table_name = 'Permits';"));
        assert_eq!(replace(), GpkgDropped { descriptions: 1, ..GpkgDropped::default() }, "{custom}");
    }
}

/// An export into an existing GeoPackage never replaces what isn't a feature or attribute table
/// (a tile table, a view, an unregistered table) or a file that isn't there, and refuses a file
/// that isn't a GeoPackage; adding a table where there is no file makes a new one.
#[test]
fn geopackage_export_into_a_file_refuses_what_it_cannot_replace() {
    use crate::io::{GpkgMode, GpkgTable, write_path_to};
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("county.gpkg");
    let replace = |name: &str| GpkgTable { mode: GpkgMode::ReplaceTable, name: Some(name.into()) };
    let mut ds = Dataset::new("permits", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![]);
    // No file: nothing to replace in, but a table can be added to a new GeoPackage.
    assert!(write_path_to(&ds, &path, Crs::LonLat, &replace("permits")).unwrap_err().to_string().contains("no GeoPackage there"));
    assert!(!path.exists());
    let add = GpkgTable { mode: GpkgMode::AddTable, name: None };
    assert!(write_path_to(&ds, &path, Crs::LonLat, &add).unwrap().1.is_some_and(|t| !t.replaced));
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE ortho (id INTEGER PRIMARY KEY, tile_data BLOB);
             INSERT INTO gpkg_contents (table_name, data_type, identifier) VALUES ('ortho', 'tiles', 'ortho');
             CREATE VIEW recent AS SELECT * FROM permits; CREATE TABLE scratch (x);",
        )
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    for name in ["ortho", "recent", "scratch"] {
        let e = write_path_to(&ds, &path, Crs::LonLat, &replace(name)).unwrap_err().to_string();
        assert!(e.contains("doesn't replace"), "{name}: {e}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{name}");
    }
    // A related-tables relation's table isn't replaced; another application's database isn't
    // written to.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TABLE gpkgext_relations (id INTEGER PRIMARY KEY, base_table_name TEXT, base_primary_column TEXT,
                related_table_name TEXT, related_primary_column TEXT, relation_name TEXT, mapping_table_name TEXT);
             INSERT INTO gpkgext_relations VALUES (1, 'permits', 'fid', 'owners', 'id', 'attributes', 'permits_owners');",
        )
        .unwrap();
    let e = write_path_to(&ds, &path, Crs::LonLat, &replace("permits")).unwrap_err().to_string();
    assert!(e.contains("related-tables relation"), "{e}");
    // Nor is a table others refer to by foreign key: their rows would be deleted with it.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DELETE FROM gpkgext_relations;
             CREATE TABLE inspections (id INTEGER PRIMARY KEY, permit INTEGER REFERENCES permits (fid) ON DELETE CASCADE);
             INSERT INTO inspections VALUES (1, 1);",
        )
        .unwrap();
    let e = write_path_to(&ds, &path, Crs::LonLat, &replace("permits")).unwrap_err().to_string();
    assert!(e.contains("inspections refer to permits"), "{e}");
    let kept: i64 = rusqlite::Connection::open(&path).unwrap().query_row("SELECT count(*) FROM inspections", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, 1);
    // A table referring to the GeoPackage's own records keeps its rows when a replace deletes them.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TABLE inspections;
             CREATE TABLE notes (layer TEXT REFERENCES gpkg_contents (table_name) ON DELETE CASCADE);
             INSERT INTO notes VALUES ('permits');",
        )
        .unwrap();
    write_path_to(&ds, &path, Crs::LonLat, &replace("permits")).unwrap();
    let notes: i64 = rusqlite::Connection::open(&path).unwrap().query_row("SELECT count(*) FROM notes", [], |r| r.get(0)).unwrap();
    assert_eq!(notes, 1);
    // An ordinary table named as the spatial index is kept, and the replace refused.
    let squatted = workspace.path().join("squatted.gpkg");
    write_path_to(&ds, &squatted, Crs::LonLat, &GpkgTable { mode: GpkgMode::AddTable, name: Some("sites".into()) }).unwrap();
    rusqlite::Connection::open(&squatted)
        .unwrap()
        .execute_batch(
            "DROP TABLE rtree_sites_geom; CREATE TABLE rtree_sites_geom (note TEXT); INSERT INTO rtree_sites_geom VALUES ('keep');",
        )
        .unwrap();
    let before = std::fs::read(&squatted).unwrap();
    let e = write_path_to(&ds, &squatted, Crs::LonLat, &replace("sites")).unwrap_err().to_string();
    assert!(e.contains("rtree_sites_geom"), "{e}");
    assert_eq!(std::fs::read(&squatted).unwrap(), before, "the failed replace changed nothing");
    let kept: String =
        rusqlite::Connection::open(&squatted).unwrap().query_row("SELECT note FROM rtree_sites_geom", [], |r| r.get(0)).unwrap();
    assert_eq!(kept, "keep");
    // A spatial index declared over lines, with the module quoted, is still the index; an
    // `rtree_i32` table of that name isn't.
    for (module, replaced) in [("\n  \"rtree\" (", true), ("[rtree](", true), ("rtree_i32(", false)] {
        let file = workspace.path().join(format!("index-{}.gpkg", module.len()));
        write_path_to(&ds, &file, Crs::LonLat, &GpkgTable { mode: GpkgMode::AddTable, name: Some("sites".into()) }).unwrap();
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute_batch(&format!(
                "DROP TABLE rtree_sites_geom; CREATE VIRTUAL TABLE rtree_sites_geom USING {module}id, minx, maxx, miny, maxy);"
            ))
            .unwrap();
        assert_eq!(write_path_to(&ds, &file, Crs::LonLat, &replace("sites")).is_ok(), replaced, "{module:?}");
    }
    let other = workspace.path().join("other.gpkg");
    std::fs::copy(&path, &other).unwrap();
    rusqlite::Connection::open(&other).unwrap().execute_batch("PRAGMA application_id = 1297105496").unwrap();
    let add = GpkgTable { mode: GpkgMode::AddTable, name: Some("more".into()) };
    assert!(write_path_to(&ds, &other, Crs::LonLat, &add).unwrap_err().to_string().contains("application id"));
    let plain = workspace.path().join("plain.gpkg");
    rusqlite::Connection::open(&plain).unwrap().execute_batch("CREATE TABLE t (x)").unwrap();
    let e = write_path_to(&ds, &plain, Crs::LonLat, &replace("permits")).unwrap_err().to_string();
    assert!(e.contains("not a GeoPackage"), "{e}");
    let text = workspace.path().join("text.gpkg");
    std::fs::write(&text, b"not a database").unwrap();
    assert!(write_path_to(&ds, &text, Crs::LonLat, &replace("permits")).is_err());
    assert_eq!(std::fs::read(&text).unwrap(), b"not a database");
}

#[test]
fn geojson_latitude_past_the_poles_is_said_once_with_a_count_by_every_path() {
    let point = |x: f64, y: f64| format!(r#"{{"type":"Feature","properties":{{}},"geometry":{{"type":"Point","coordinates":[{x},{y}]}}}}"#);
    let line = r#"{"type":"Feature","properties":{},"geometry":{"type":"LineString","coordinates":[[1,2],[3,-95]]}}"#;
    let fc = |features: &[String]| format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(","));
    // One feature with a swapped position, then two (a line counts once, not by position).
    let (ds, messages, _) = geojson_paths("lat95.geojson", &fc(&[point(10.0, 60.0), point(60.0, 95.0)]));
    assert_eq!(ds.features.len(), 2, "the data stays as read");
    assert_eq!(messages, ["1 feature has a latitude past ±90°: longitude and latitude may be swapped"]);
    let (_, messages, _) = geojson_paths("lat95b.geojson", &fc(&[point(60.0, 95.0), point(1.0, -91.0), point(2.0, 3.0), line.to_string()]));
    assert_eq!(messages, ["3 features have a latitude past ±90°: longitude and latitude may be swapped"]);
    // A swapped position is said even when another position of the feature is far east.
    let multi = r#"{"type":"Feature","properties":{},"geometry":{"type":"MultiPoint","coordinates":[[60,95],[200,10]]}}"#;
    let (_, messages, _) = geojson_paths("lat95c.geojson", &fc(&[multi.to_string()]));
    assert_eq!(messages, ["1 feature has a latitude past ±90°: longitude and latitude may be swapped"]);
    // Clean files, even at the poles and the antimeridian, give nothing; a lone Feature as well.
    let (_, messages, _) = geojson_paths("clean.geojson", &fc(&[point(10.0, 60.0), point(180.0, -90.0), point(-180.0, 90.0)]));
    assert!(messages.is_empty(), "{messages:?}");
    // Within the readers' ±90.5° tolerance is still not past the poles.
    let (_, messages, _) =
        geojson_paths("tolerance.geojson", &fc(&[point(1.0, 90.2), point(1.0, -90.2), point(180.5, 90.5), point(-180.5, -90.5)]));
    assert!(messages.is_empty(), "{messages:?}");
    let (_, report) = crate::io::read_geojson(&point(60.0, 95.0), "x").unwrap();
    assert_eq!(report.messages.len(), 1, "{:?}", report.messages);
    let (_, report) = crate::io::read_geojson(&point(10.0, 60.0), "x").unwrap();
    assert!(report.messages.is_empty());
    // Eastings and northings (x past 180 as well) are not longitude/latitude swapped.
    let (_, messages, _) = geojson_paths("rd-not-swapped.geojson", &fc(&[point(188000.0, 445000.0)]));
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn geojson_in_a_declared_projected_system_is_not_taken_for_swapped() {
    // Northings far past 90 are what RD New coordinates are: they convert, so nothing is said.
    let (ds, messages, _) = geojson_paths("rd-quiet.geojson", &rd_geojson(Some(&named("EPSG:28992"))));
    assert!(in_arnhem(&ds.extent()));
    assert!(messages.is_empty(), "{messages:?}");
    // Web Mercator metres that would look like a latitude past the poles if read as degrees.
    let point = r#"{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[10,100]}}"#;
    let (ds, messages, _) = geojson_paths("merc-quiet.geojson", &merc_collection(&[point]));
    assert_eq!(ds.features.len(), 1);
    assert!(messages.is_empty(), "{messages:?}");
}

/// Native writer schemas and independent Arrow decoding distinguish UTC instants from local
/// clocks. Mixed columns fall back to text; invalid native values are counted as null.
#[test]
fn native_file_dates_preserve_zone_policy_and_fractional_seconds() {
    use ::parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    use arrow_schema::{DataType, TimeUnit};
    let fields = vec![
        Field::new("day", FieldType::Date),
        Field::new("local", FieldType::DateTime),
        Field::new("instant", FieldType::DateTime),
        Field::new("mixed", FieldType::DateTime),
    ];
    let mut ds = Dataset::new("dates", GeometryType::Point, fields);
    for (i, zone) in ["", "Z"].iter().enumerate() {
        ds.push(
            Some(Geometry::Point(Coord::new(i as f64, 0.0))),
            vec![
                Value::parse("2024-02-29", FieldType::Date),
                Value::parse("1969-12-31T23:59:59.123456", FieldType::DateTime),
                Value::parse("2026-03-05T14:30:00.123456+02:00", FieldType::DateTime),
                Value::parse(&format!("2026-01-01T00:00:00{zone}"), FieldType::DateTime),
            ],
        );
    }
    let bytes = {
        use std::sync::atomic::Ordering;
        let progress = Arc::new(crate::progress::tests::Counted::default());
        let _guard = crate::progress::install(Some(progress.clone()));
        crate::progress::begin(ds.features.len());
        let bytes = parquet::write(&ds).unwrap();
        assert_eq!(progress.done.load(Ordering::Relaxed), ds.features.len() as u64, "the layout pass must not count written rows");
        bytes
    };
    let arrow = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(bytes.clone())).unwrap();
    assert_eq!(arrow.schema().field_with_name("day").unwrap().data_type(), &DataType::Date32);
    assert_eq!(arrow.schema().field_with_name("local").unwrap().data_type(), &DataType::Timestamp(TimeUnit::Microsecond, None));
    assert_eq!(
        arrow.schema().field_with_name("instant").unwrap().data_type(),
        &DataType::Timestamp(TimeUnit::Microsecond, Some("UTC".into()))
    );
    assert_eq!(arrow.schema().field_with_name("mixed").unwrap().data_type(), &DataType::Utf8);
    let (back, report) = crate::io::read_bytes("dates.parquet", &bytes).unwrap();
    assert!(report.messages.is_empty(), "{report:?}");
    assert_eq!(back.features[0].attrs[0], ds.features[0].attrs[0]);
    assert_eq!(back.features[0].attrs[1], ds.features[0].attrs[1]);
    assert_eq!(back.features[0].attrs[2].to_string(), "2026-03-05T12:30:00.123456Z");
    assert_eq!(back.features[1].attrs[3], Value::Text("2026-01-01T00:00:00Z".into()));
    let note = parquet::values_note(&ds, "out.parquet").unwrap();
    // No value is unfit, but the offsets left out are lost.
    assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedValue));
    let note = note.text;
    assert!(note.contains("2 date-times were written in UTC") && note.contains("2 date-times were written as ISO text"), "{note}");
    // A replayable source feed chooses the same schema as an in-memory export.
    let input = fgb::write(&ds).unwrap();
    let source = open_bytes("dates.fgb", input, None).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("stream.parquet");
    let summary = crate::export::write_source_in(source.as_ref(), &ds, &path, Crs::LonLat).unwrap();
    assert_eq!(summary.written, 2);
    // Without a label of their own: the export adds its path once.
    assert_eq!(
        summary.date_messages.iter().map(|n| (n.text.as_str(), n.loss)).collect::<Vec<_>>(),
        [
            ("2 date-times were written in UTC without their original offsets, in 'instant'", Some(crate::loss::LossCode::DroppedValue)),
            ("2 date-times were written as ISO text because their column mixes zoned and unzoned values, in 'mixed'", None)
        ]
    );
    let (streamed, _) = crate::io::read_path(&path).unwrap();
    assert_eq!(streamed.fields, back.fields);
    ds.features.set_value(0, 0, Value::Text("2026-02-30".into()));
    assert!(fgb::write(&ds).unwrap_err().to_string().contains("invalid date"));
    let note = parquet::values_note(&ds, "bad.parquet").unwrap().text;
    assert!(note.contains("1 value couldn't be written"));
    let (bad, _) = crate::io::read_bytes("bad.parquet", &parquet::write(&ds).unwrap()).unwrap();
    assert!(bad.features[0].attrs[0].is_null());
    // Date fields accept the same unzoned midnight text as stored-value conversion;
    // non-midnight times and zoned midnight still cannot be narrowed to a calendar date.
    for (text, valid) in [("2026-03-05T00:00:00", true), ("2026-03-05T00:00:01", false), ("2026-03-05T00:00:00Z", false)] {
        ds.features.set_value(0, 0, Value::Text(text.into()));
        let (read, _) = crate::io::read_bytes("midnight.parquet", &parquet::write(&ds).unwrap()).unwrap();
        assert_eq!(read.features[0].attrs[0].is_null(), !valid, "{text}");
        if valid {
            assert_eq!(read.features[0].attrs[0], Value::parse("2026-03-05", FieldType::Date));
        }
    }
}

/// FlatGeobuf has a shared DateTime wire type. Local classification sees the whole column;
/// a remote source preserves text with a notice rather than scanning the file at open.
#[test]
fn flatgeobuf_classifies_local_dates_and_preserves_remote_text() {
    use flatgeobuf::geozero::{ColumnValue, PropertyProcessor, wkb::Wkb};
    use flatgeobuf::{ColumnType, FgbWriter, FgbWriterOptions, GeometryType as G};
    let mut writer = FgbWriter::create_with_options("dates", G::Point, FgbWriterOptions::default()).unwrap();
    for name in ["day", "moment", "clock"] {
        writer.add_column(name, ColumnType::DateTime, |_, c| c.nullable = true);
    }
    for (i, values) in
        [["2024-02-29", "2026-03-05T14:30:00.123456+02:00", "12:30:00.123456789"], ["2026-02-30", "99:99:99", "13:00:00-05:00"]]
            .iter()
            .enumerate()
    {
        writer
            .add_feature_geom(Wkb(wkb::encode(&Geometry::Point(Coord::new(i as f64, 0.0)))), |out| {
                for (k, s) in values.iter().enumerate() {
                    out.property(k, ["day", "moment", "clock"][k], &ColumnValue::DateTime(s)).unwrap();
                }
            })
            .unwrap();
    }
    let mut bytes = Vec::new();
    writer.write(&mut bytes).unwrap();
    let local = open_bytes("dates.fgb", bytes.clone(), None).unwrap();
    assert_eq!(local.info().fields.iter().map(|f| f.ty).collect::<Vec<_>>(), [FieldType::Date, FieldType::DateTime, FieldType::Text]);
    let batch = local.read(&Request::all()).unwrap();
    // A malformed clock must not force the moment column to Text; real clock fractions stay intact.
    assert_eq!(batch.unread_dates, [1, 1]);
    assert!(batch.features.iter().any(|f| f.attrs[2].to_string() == "12:30:00.123456789"));
    let (_, report) = materialize(local.as_ref()).unwrap();
    let note = report.unread_dates.unwrap();
    assert!(note.contains("2 values"));
    assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedValue));
    let mut rows = Vec::new();
    let streamed = local
        .visit_chunks(None, 256, &mut |chunk| {
            rows.extend(chunk);
            Ok(())
        })
        .unwrap();
    assert_eq!(streamed.unread_dates, batch.unread_dates);
    assert_eq!(rows, batch.features);
    let url = "https://test.example/native-date-fields.fgb";
    remote::testing::serve(url, bytes);
    let remote = open_driven(url);
    assert!(remote.info().fields.iter().all(|f| f.ty == FieldType::Text));
    assert!(remote.info().notes.iter().any(|n| n.contains("3 date/time columns are kept as ISO text")));
    let remote_batch = remote.read(&Request::all()).unwrap();
    assert!(remote_batch.features.iter().any(|f| f.attrs[0] == Value::Text("2026-02-30".into())));
}

/// A FlatGeobuf column with a date and a date-time with digits past the microsecond is a
/// date-time column: classification reads the date-time as the read does, rounded and counted.
#[test]
fn flatgeobuf_classifies_fine_date_times_as_date_times() {
    use flatgeobuf::geozero::{ColumnValue, PropertyProcessor, wkb::Wkb};
    use flatgeobuf::{ColumnType, FgbWriter, FgbWriterOptions, GeometryType as G};
    let mut writer = FgbWriter::create_with_options("fine", G::Point, FgbWriterOptions::default()).unwrap();
    writer.add_column("at", ColumnType::DateTime, |_, c| c.nullable = true);
    for (i, s) in ["2026-03-05", "2026-03-05T14:30:00.123456789Z"].iter().enumerate() {
        writer
            .add_feature_geom(Wkb(wkb::encode(&Geometry::Point(Coord::new(i as f64, 0.0)))), |out| {
                out.property(0, "at", &ColumnValue::DateTime(s)).unwrap();
            })
            .unwrap();
    }
    let mut bytes = Vec::new();
    writer.write(&mut bytes).unwrap();
    let src = open_bytes("fine.fgb", bytes, None).unwrap();
    assert_eq!(src.info().fields[0].ty, FieldType::DateTime);
    let batch = src.read(&Request::all()).unwrap();
    // FlatGeobuf keeps features in its spatial index's order.
    let mut shown: Vec<String> = batch.features.iter().map(|f| f.attrs[0].to_string()).collect();
    shown.sort();
    assert_eq!(shown, ["2026-03-05T00:00:00", "2026-03-05T14:30:00.123457Z"]);
    assert!(batch.unread_dates.is_empty());
    assert_eq!(batch.rounded_dates, [1]);
}

/// Date-time text a read takes (digits past the microsecond) is exported to FlatGeobuf as it is,
/// not refused as an invalid date; reading it back rounds it and says so.
#[test]
fn flatgeobuf_exports_fine_date_time_text_as_it_is() {
    let mut ds = Dataset::new("fine", GeometryType::Point, vec![Field::new("at", FieldType::DateTime)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("2026-03-05T14:30:00.1234567Z".into())]);
    let bytes = fgb::write(&ds).unwrap();
    let batch = open_bytes("fine.fgb", bytes, None).unwrap().read(&Request::all()).unwrap();
    assert_eq!(batch.features[0].attrs[0].to_string(), "2026-03-05T14:30:00.123457Z");
    assert_eq!(batch.rounded_dates, [1]);
}

/// A date field's text that is a midnight is exported to FlatGeobuf as its day, so the column
/// still reads back as dates.
#[test]
fn flatgeobuf_exports_a_midnight_in_a_date_field_as_its_day() {
    let mut ds = Dataset::new("days", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("2026-03-05T00:00:00".into())]);
    ds.push(Some(Geometry::Point(Coord::new(2.0, 2.0))), vec![Value::parse("2026-03-06", FieldType::Date)]);
    // A date-time value that is a midnight too.
    ds.push(Some(Geometry::Point(Coord::new(3.0, 2.0))), vec![Value::parse("2026-03-07T00:00:00", FieldType::DateTime)]);
    let src = open_bytes("days.fgb", fgb::write(&ds).unwrap(), None).unwrap();
    assert_eq!(src.info().fields[0].ty, FieldType::Date);
    let mut days: Vec<String> = src.read(&Request::all()).unwrap().features.iter().map(|f| f.attrs[0].to_string()).collect();
    days.sort();
    assert_eq!(days, ["2026-03-05", "2026-03-06", "2026-03-07"]);
}

/// A moment in a GeoPackage date field isn't rounded into a midnight: it reads back as null, as
/// the export counted it.
#[test]
fn geopackage_keeps_a_moment_in_a_date_field_from_becoming_a_day() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("days.gpkg");
    let mut ds = Dataset::new("days", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::parse("2026-03-05T00:00:00.000400", FieldType::DateTime)]);
    assert_eq!(crate::io::text_in_dates(ds.features.rows(), &ds.fields), [1]);
    // Said once, as a value that reads as null: it isn't rounded to the millisecond.
    assert_eq!(crate::io::fine_dates(ds.features.rows(), &ds.fields), [0]);
    // In a text field, the same date-time is written to the millisecond, and counted.
    let mut text = Dataset::new("days", GeometryType::Point, vec![Field::new("day", FieldType::Text)]);
    text.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), ds.features[0].attrs.clone());
    assert_eq!(crate::io::fine_dates(text.features.rows(), &text.fields), [1]);
    crate::io::write_path(&ds, &path).unwrap();
    let (back, _) = crate::io::read_path(&path).unwrap();
    assert!(back.value(0, 0).is_null(), "{:?}", back.value(0, 0));
}

/// A property length that runs past the feature's properties (a hostile or damaged file) skips
/// that feature as unreadable, whole and streamed, instead of panicking in the reader; the
/// features around it are read. Found by fuzzing `read_layers`.
#[test]
fn flatgeobuf_property_lengths_past_the_end_skip_the_feature() {
    let mut ds = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for (i, name) in ["first", "BROKEN", "third"].into_iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Text(name.into())]);
    }
    let mut bytes = fgb::write(&ds).unwrap();
    // The u32 length before "BROKEN" (6) made far longer than the properties.
    let at = bytes.windows(10).position(|w| w == [6, 0, 0, 0, b'B', b'R', b'O', b'K', b'E', b'N']).unwrap();
    bytes[at..at + 4].copy_from_slice(&0x7fff_0000u32.to_le_bytes());
    let src = open_bytes("places.fgb", bytes, None).unwrap();
    let batch = src.read(&Request::all()).unwrap();
    assert_eq!(batch.skipped, 1);
    let mut names: Vec<String> = batch.features.iter().map(|f| f.attrs[0].to_string()).collect();
    names.sort();
    assert_eq!(names, ["first", "third"]);
    let mut rows = 0;
    let streamed = src
        .visit_chunks(None, 256, &mut |chunk| {
            rows += chunk.len();
            Ok(())
        })
        .unwrap();
    assert_eq!((rows, streamed.skipped), (2, 1));
}

/// A polygon's ring ends that run past its coordinates, or go back, skip that feature as
/// unreadable, whole and streamed, instead of panicking in the reader; the features around it are
/// read. Found by fuzzing `read_layers` (#3006).
#[test]
fn flatgeobuf_ring_ends_past_the_coordinates_skip_the_feature() {
    let square = |x: f64, size: f64| {
        vec![Coord::new(x, 0.0), Coord::new(x + size, 0.0), Coord::new(x + size, size), Coord::new(x, size), Coord::new(x, 0.0)]
    };
    let mut ds = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Polygon(vec![vec![square(0.0, 1.0)]])), vec![Value::Int(1)]);
    // Two rings: its ends are written as [5, 10].
    ds.push(Some(Geometry::Polygon(vec![vec![square(10.0, 4.0), square(11.0, 1.0)]])), vec![Value::Int(2)]);
    ds.push(Some(Geometry::Polygon(vec![vec![square(20.0, 1.0)]])), vec![Value::Int(3)]);
    let written = fgb::write(&ds).unwrap();
    // The file as written reads whole: the check refuses no ring that fits.
    let clean = open_bytes("parcels.fgb", written.clone(), None).unwrap().read(&Request::all()).unwrap();
    assert_eq!((clean.features.len(), clean.skipped), (3, 0));
    let at = written.windows(12).position(|w| w == [2, 0, 0, 0, 5, 0, 0, 0, 10, 0, 0, 0]).unwrap();
    for (first, second) in [(5u32, 11u32), (5, 0x7fff_ffff), (7, 6)] {
        let mut bytes = written.clone();
        bytes[at + 4..at + 8].copy_from_slice(&first.to_le_bytes());
        bytes[at + 8..at + 12].copy_from_slice(&second.to_le_bytes());
        let src = open_bytes("parcels.fgb", bytes, None).unwrap();
        let batch = src.read(&Request::all()).unwrap();
        assert_eq!(batch.skipped, 1, "ends {first}, {second}");
        let mut kept: Vec<String> = batch.features.iter().map(|f| f.attrs[0].to_string()).collect();
        kept.sort();
        assert_eq!(kept, ["1", "3"], "ends {first}, {second}");
        let mut rows = 0;
        let streamed = src
            .visit_chunks(None, 256, &mut |chunk| {
                rows += chunk.len();
                Ok(())
            })
            .unwrap();
        assert_eq!((rows, streamed.skipped), (2, 1), "ends {first}, {second}");
    }
}

/// A point whose coordinates are empty is skipped as unreadable, whole and streamed, instead of
/// panicking in the reader, which reads a point's first coordinate whatever its length (#3006).
#[test]
fn flatgeobuf_a_point_without_its_coordinate_skips_the_feature() {
    let mut ds = Dataset::new("places", GeometryType::Point, vec![]);
    for x in [1.0, 1234.5, 3.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
    }
    let written = fgb::write(&ds).unwrap();
    let clean = open_bytes("places.fgb", written.clone(), None).unwrap().read(&Request::all()).unwrap();
    assert_eq!((clean.features.len(), clean.skipped), (3, 0));
    // The middle point's xy vector (its length, 2, then x) made empty.
    let mut needle = 2u32.to_le_bytes().to_vec();
    needle.extend_from_slice(&1234.5f64.to_le_bytes());
    let mut bytes = written;
    let at = bytes.windows(needle.len()).position(|w| w == needle.as_slice()).unwrap();
    bytes[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
    let src = open_bytes("places.fgb", bytes, None).unwrap();
    let batch = src.read(&Request::all()).unwrap();
    assert_eq!((batch.features.len(), batch.skipped), (2, 1));
    let mut rows = 0;
    let streamed = src
        .visit_chunks(None, 256, &mut |chunk| {
            rows += chunk.len();
            Ok(())
        })
        .unwrap();
    assert_eq!((rows, streamed.skipped), (2, 1));
}

/// A feature skipped for its geometry doesn't decide a column's date type either: its time of day
/// would otherwise make an all-date column text (#3006).
#[test]
fn flatgeobuf_dates_skip_features_with_unreadable_geometry() {
    let mut ds = Dataset::new("dates", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 0.0))), vec![Value::parse("2001-01-01", FieldType::Date)]);
    ds.push(Some(Geometry::Point(Coord::new(1234.5, 0.0))), vec![Value::parse("2002-02-02", FieldType::Date)]);
    let mut bytes = fgb::write(&ds).unwrap();
    // Its day made a time of day, the same length, which would make the column text.
    let day = bytes.windows(10).position(|w| w == b"2002-02-02").unwrap();
    bytes[day..day + 10].copy_from_slice(b"10:30:00.5");
    // The second point's xy vector (its length, 2, then x) made empty.
    let mut needle = 2u32.to_le_bytes().to_vec();
    needle.extend_from_slice(&1234.5f64.to_le_bytes());
    let at = bytes.windows(needle.len()).position(|w| w == needle.as_slice()).unwrap();
    bytes[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
    let source = open_bytes("dates.fgb", bytes, None).unwrap();
    assert_eq!(source.info().fields[0].ty, FieldType::Date);
    let read = source.read(&Request::all()).unwrap();
    assert_eq!((read.features.len(), read.skipped), (1, 1));
    assert_eq!(read.features[0].attrs[0].to_string(), "2001-01-01");
}

/// A readable size prefix can contain invalid UTF-8 properties. Classification ignores
/// that row just as whole and streamed reads do, and the read reports the skipped feature.
#[test]
fn flatgeobuf_dates_skip_malformed_properties() {
    let mut ds = Dataset::new("dates", GeometryType::Point, vec![Field::new("day", FieldType::Date)]);
    for day in ["2001-01-01", "2024-02-29"] {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::parse(day, FieldType::Date)]);
    }
    let mut bytes = fgb::write(&ds).unwrap();
    let at = bytes.windows(10).position(|s| s == b"2001-01-01").unwrap();
    bytes[at] = 0xff;
    let source = open_bytes("dates.fgb", bytes, None).unwrap();
    assert_eq!(source.info().fields[0].ty, FieldType::Date);
    let read = source.read(&Request::all()).unwrap();
    assert_eq!(read.skipped, 1);
    assert_eq!(read.features.len(), 1);
    assert_eq!(read.features[0].attrs[0].to_string(), "2024-02-29");
    let streamed = source.visit_chunks(None, 256, &mut |_| Ok(())).unwrap();
    assert_eq!(streamed.skipped, 1);
}

/// Independently authored Arrow columns exercise units, UTC flags, pre-epoch values, nulls,
/// out-of-range dates and nanosecond values in both whole and streamed reads.
#[test]
fn parquet_date_units_invalid_values_and_nulls() {
    use arrow_array::{
        ArrayRef, BinaryArray, Date32Array, RecordBatch, TimestampMicrosecondArray, TimestampMillisecondArray, TimestampNanosecondArray,
    };
    use arrow_schema::{DataType, Field as AField, Schema, TimeUnit};
    let geoms: Vec<Vec<u8>> = (0..3).map(|x| wkb::encode(&Geometry::Point(Coord::new(f64::from(x), 0.0)))).collect();
    let schema = Arc::new(Schema::new(vec![
        AField::new("geometry", DataType::Binary, false),
        AField::new("day", DataType::Date32, true),
        AField::new("ms", DataType::Timestamp(TimeUnit::Millisecond, Some("UTC".into())), true),
        AField::new("us", DataType::Timestamp(TimeUnit::Microsecond, None), true),
        AField::new("ns", DataType::Timestamp(TimeUnit::Nanosecond, None), true),
    ]));
    let cols: Vec<ArrayRef> = vec![
        Arc::new(BinaryArray::from(geoms.iter().map(Vec::as_slice).collect::<Vec<_>>())),
        Arc::new(Date32Array::from(vec![Some(-1), Some(i32::MAX), None])),
        Arc::new(TimestampMillisecondArray::from(vec![Some(-1), Some(i64::MAX), None]).with_timezone("UTC")),
        Arc::new(TimestampMicrosecondArray::from(vec![Some(-1), Some(i64::MAX), None])),
        Arc::new(TimestampNanosecondArray::from(vec![Some(-1000), Some(1001), None])),
    ];
    let mut bytes = Vec::new();
    let mut w = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, schema.clone(), None).unwrap();
    w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
    w.close().unwrap();
    let source = open_bytes("units.parquet", bytes, None).unwrap();
    let batch = source.read(&Request::all()).unwrap();
    // Three out-of-range values are read as empty; 1001 ns is rounded to a microsecond, and counted.
    assert_eq!(batch.unread_dates, [1, 1, 1]);
    assert_eq!(batch.rounded_dates, [0, 0, 0, 1]);
    assert_eq!(
        batch.features[0].attrs.iter().map(ToString::to_string).collect::<Vec<_>>(),
        ["1969-12-31", "1969-12-31T23:59:59.999Z", "1969-12-31T23:59:59.999999", "1969-12-31T23:59:59.999999"]
    );
    assert!(batch.features[1].attrs[..3].iter().all(Value::is_null));
    assert_eq!(batch.features[1].attrs[3].to_string(), "1970-01-01T00:00:00.000001");
    assert!(batch.features[2].attrs.iter().all(Value::is_null));
    let extent = Extent::new(-0.1, -0.1, 0.1, 0.1);
    let filtered = source.read(&Request { extent: Some(extent), limit: usize::MAX, own: None }).unwrap();
    assert_eq!(filtered.features.len(), 1);
    assert!(filtered.unread_dates.is_empty(), "invalid dates in filtered-out rows aren't read losses");
    let filtered = source.visit_chunks(Some(extent), 256, &mut |_| Ok(())).unwrap();
    assert!(filtered.unread_dates.is_empty());
    let mut rows = Vec::new();
    let streamed = source
        .visit_chunks(None, 256, &mut |chunk| {
            rows.extend(chunk);
            Ok(())
        })
        .unwrap();
    assert_eq!(rows, batch.features);
    assert_eq!(streamed.unread_dates, batch.unread_dates);
}

/// INT96 stores Julian days and nanoseconds of day with no UTC flag. Negative epochs must use
/// the day plus its positive time, and finer-than-microsecond input is rounded and counted.
#[test]
fn parquet_int96_is_unzoned_and_checks_submicroseconds() {
    use ::parquet::basic::{LogicalType, Repetition, TimeUnit, Type as Physical};
    use ::parquet::data_type::{ByteArray, ByteArrayType, Int64Type, Int96, Int96Type};
    use ::parquet::file::{properties::WriterProperties, writer::SerializedFileWriter};
    use ::parquet::schema::types::Type;
    let base = ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; OPTIONAL INT96 legacy; }").unwrap();
    let mut fields = base.get_fields().to_vec();
    for (name, utc) in [("clock_local", false), ("clock_utc", true)] {
        fields.push(Arc::new(
            Type::primitive_type_builder(name, Physical::INT64)
                .with_repetition(Repetition::OPTIONAL)
                .with_logical_type(Some(LogicalType::time(utc, TimeUnit::MICROS)))
                .build()
                .unwrap(),
        ));
    }
    let schema = Arc::new(Type::group_type_builder("m").with_fields(fields).build().unwrap());
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, schema, Arc::new(WriterProperties::builder().build())).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))));
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&[geom.clone(), geom], None, None).unwrap();
    col.close().unwrap();
    let make = |ns: u64, day| {
        let mut t = Int96::new();
        t.set_data(ns as u32, (ns >> 32) as u32, day);
        t
    };
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<Int96Type>().write_batch(&[make(86_399_999_999_000, 2_440_587), make(1, 2_440_588)], Some(&[1, 1]), None).unwrap();
    col.close().unwrap();
    for _ in 0..2 {
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&[0, 1], Some(&[1, 1]), None).unwrap();
        col.close().unwrap();
    }
    rg.close().unwrap();
    w.close().unwrap();
    let src = open_bytes("legacy.parquet", bytes, None).unwrap();
    let batch = src.read(&Request::all()).unwrap();
    assert_eq!(batch.features[0].attrs[0].to_string(), "1969-12-31T23:59:59.999999");
    // One nanosecond is rounded to the microsecond, and counted.
    assert_eq!(batch.features[1].attrs[0].to_string(), "1970-01-01T00:00:00");
    assert!(batch.unread_dates.is_empty());
    assert_eq!(batch.rounded_dates, [1]);
    assert_eq!(batch.features[0].attrs[1].to_string(), "00:00:00");
    assert_eq!(batch.features[1].attrs[1].to_string(), "00:00:00.000001");
    assert_eq!(batch.features[0].attrs[2].to_string(), "00:00:00.000000Z");
    assert_eq!(batch.features[1].attrs[2].to_string(), "00:00:00.000001Z");
    assert!(batch.features[0].attrs[2] < batch.features[1].attrs[2]);
}

/// A feature just below an extent, within the rounding of the Shapefile and GeoJSON indexes'
/// single-precision boxes, is left out of a read of that extent, as it is in a whole read's
/// filter and the other formats.
#[test]
fn a_feature_just_outside_an_extent_is_left_out_of_its_read() {
    let d = dir().join("just-outside");
    std::fs::create_dir_all(&d).unwrap();
    let mut ds = Dataset::new("edge", GeometryType::Point, vec![]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.999_999_999))), vec![]);
    let extent = Some(Extent::new(-1.0, 1.0, 1.0, 2.0));
    let req = Request { extent, limit: 1000, own: None };
    let (shp_path, geojson_path) = (d.join("edge.shp"), d.join("edge.geojson"));
    crate::io::write_path(&ds, &shp_path).unwrap();
    crate::io::write_path(&ds, &geojson_path).unwrap();
    let shp = shp::ShpSource::open_path(&shp_path, "edge").unwrap();
    assert!(shp.read(&req).unwrap().features.is_empty());
    let mut rows = Vec::new();
    shp.visit_chunks(extent, 1 << 20, &mut |chunk| {
        rows.extend(chunk);
        Ok(())
    })
    .unwrap();
    assert!(rows.is_empty());
    let geojson = geojson::GeoJsonSource::open_path(&geojson_path, "edge").unwrap();
    assert!(geojson.read(&req).unwrap().features.is_empty());
    std::fs::remove_dir_all(&d).unwrap();
}

/// A view the layer's projection refuses part of the edge of (#1925): the box queried in the
/// layer's coordinates must still hold every place in the view the projection takes, or a read
/// leaves out features without a word. Here, a UTM zone 17 layer and views reaching past 90°
/// from its meridian, where transverse Mercator refuses places: such a view isn't bounded.
#[test]
fn a_query_box_leaves_out_nothing_in_view_when_its_edge_is_refused() {
    let r = Reproject::from_crs(Crs::from_epsg(32617).unwrap(), &mut crate::loss::Notes::new());
    let t = r.transformer().unwrap();
    for view in [
        Extent::new(-120.0, -30.0, 10.0, 30.0),
        Extent::new(-180.0, -60.0, 180.0, 60.0),
        Extent::new(-81.5, -5.0, 15.0, 5.0),
        Extent::new(-175.0, -1.0, -60.0, 1.0),
    ] {
        // Unbounded (`None`) reads everything in view.
        let Some(native) = r.extent_from_lonlat(&view) else { continue };
        for i in 0..=40 {
            for j in 0..=40 {
                let p = Coord::new(view.min_x + view.width() * f64::from(i) / 40.0, view.min_y + view.height() * f64::from(j) / 40.0);
                if let Some(q) = t.from_lonlat(p) {
                    assert!(native.contains(q), "{view:?}: {p:?} goes to {q:?}, outside the box queried, {native:?}");
                }
            }
        }
    }
    // A view in the zone is still a box.
    assert!(r.extent_from_lonlat(&Extent::new(-84.0, 30.0, -78.0, 40.0)).is_some_and(|e| !e.is_empty()));
}

/// The ISO text database servers give for dates (PostgreSQL with `DateStyle` ISO and `TimeZone`
/// UTC, MySQL's casts with `Z` added for a `TIMESTAMP`, SQL Server's style 126 cut to
/// microseconds) reads as dates without a count. What RustGIS can't hold (`infinity`, a year BC
/// or past 9999, MySQL's zero and partial dates) is null and counted, and none is null uncounted.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn database_date_text_reads_as_dates_and_counts_the_rest() {
    let mut unread = Vec::new();
    let clean = [
        (Some("2026-03-05"), FieldType::Date, "2026-03-05"),
        (Some("2026-03-05 14:30:00.25"), FieldType::DateTime, "2026-03-05T14:30:00.250"),
        (Some("2026-03-05 14:30:00+00"), FieldType::DateTime, "2026-03-05T14:30:00Z"),
        (Some("2026-03-05 14:30:00.123456Z"), FieldType::DateTime, "2026-03-05T14:30:00.123456Z"),
        (Some("2026-03-05T14:30:00.123456+02:00"), FieldType::DateTime, "2026-03-05T14:30:00.123456+02:00"),
        (None, FieldType::Date, "<Null>"),
    ];
    for (text, ty, shown) in clean {
        assert_eq!(server_date(text, ty, &mut unread, 1).to_string(), shown, "{text:?}");
    }
    assert!(unread.is_empty(), "clean text counts nothing: {unread:?}");
    for text in ["infinity", "-infinity", "0044-03-15 BC", "12026-01-01", "0000-00-00", "2026-03-00", "0000-00-00 00:00:00Z"] {
        assert_eq!(server_date(Some(text), FieldType::DateTime, &mut unread, 1).to_string(), "<Null>", "{text}");
    }
    assert_eq!(unread, [0, 7]);
    // A server gives at most microseconds: more digits aren't rounded, so it isn't a date.
    assert_eq!(server_date(Some("2026-03-05 14:30:00.1234567"), FieldType::DateTime, &mut unread, 1).to_string(), "<Null>");
    assert_eq!(unread, [0, 8]);
}

/// A read of a view whose box the layer's system can't bound (#1925) still matches the view: a
/// UTM zone 17 layer with 200 points in view, 2000 in the zone outside it and a row without
/// geometry, read with a limit of 10, gives a sample of the points in view and not the row. Sampling
/// the whole layer before testing the view would keep about one.
#[test]
fn a_view_its_system_cant_bound_reads_what_is_in_view() {
    let d = dir().join("unbounded-view");
    std::fs::create_dir_all(&d).unwrap();
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..2200 {
        let (lat, k) = if i < 200 { (0.0, 25.0 * f64::from(i) / 200.0) } else { (40.0, 40.0 * f64::from(i - 200) / 2000.0) };
        let lon = -84.0 + 6.0 * f64::from(i % 37) / 37.0;
        ds.push(Some(Geometry::Point(Coord::new(lon, lat + k))), vec![Value::Int(i64::from(i))]);
    }
    ds.push(None, vec![Value::Int(-1)]);
    let view = Extent::new(-120.0, -30.0, 10.0, 30.0);
    let r = Reproject::from_crs(Crs::from_epsg(32617).unwrap(), &mut crate::loss::Notes::new());
    assert!(r.extent_from_lonlat(&view).is_none(), "the view's edge is refused");
    for ext in ["shp", "fgb", "gpkg", "parquet", "geojson"] {
        let p = d.join(format!("pts.{ext}"));
        write_unbounded_view_fixture(&ds, &p);
        let source = open_path(&p, None).unwrap();
        let mut sources: Vec<&dyn FeatureSource> = vec![source.as_ref()];
        let memory = if ext == "gpkg" {
            let bytes = Shared(std::sync::Arc::new(std::fs::read(&p).unwrap()));
            Some(gpkg_mem::GpkgMemSource::open_shared(bytes, None).unwrap())
        } else {
            None
        };
        if let Some(memory) = &memory {
            sources.push(memory);
        }
        let fetched = if matches!(ext, "fgb" | "parquet") {
            let url = format!("https://test.example/unbounded-view.{ext}");
            remote::testing::serve(&url, std::fs::read(&p).unwrap());
            Some(open_driven(&url))
        } else {
            None
        };
        if let Some(fetched) = &fetched {
            sources.push(fetched);
        }
        for source in sources {
            {
                // A zero limit cannot give a count for a view requiring a complete geometry scan.
                let probe = crate::progress::tests::Counted::cancelling_after(0);
                let _guard = crate::progress::install(Some(probe.clone()));
                let error = source.read(&Request { extent: Some(view), limit: 0, own: None }).unwrap_err().to_string();
                assert!(error.contains("zero-limit") && error.contains("count"), "{ext}: {error}");
                assert_eq!(probe.done.load(std::sync::atomic::Ordering::Relaxed), 0, "{ext}");
            }
            for limit in [10, 2201] {
                let read = in_lonlat(source, source.read(&Request { extent: Some(view), limit, own: None }).unwrap());
                assert_eq!(read.matched, 200, "{ext}: count only view matches before sampling");
                if limit == 10 {
                    // Adaptive sampling keeps between half the limit and the limit.
                    assert!((5..=10).contains(&read.features.len()), "{ext}: {} features", read.features.len());
                } else {
                    // A full view read excludes the null-geometry row and all out-of-view points.
                    assert_eq!(read.features.len(), 200, "{ext}");
                    assert!(read.complete, "{ext}");
                }
                for f in &read.features {
                    let g = f.geometry.as_ref().unwrap_or_else(|| panic!("{ext}: feature {} has no geometry", f.id));
                    assert!(g.extent().intersects(&view), "{ext}: feature {} is outside the view", f.id);
                }
            }
            {
                // Cancel while scanning, not before the read starts; the view needs a complete scan.
                let probe = crate::progress::tests::Counted::cancelling_after(3);
                let _guard = crate::progress::install(Some(probe.clone()));
                assert!(matches!(source.read(&Request { extent: Some(view), limit: 10, own: None }), Err(DataError::Cancelled)), "{ext}");
                assert_eq!(probe.done.load(std::sync::atomic::Ordering::Relaxed), 3, "{ext}");
            }
            if source.visits_chunks() {
                let probe = crate::progress::tests::Counted::cancelling_after(3);
                let _guard = crate::progress::install(Some(probe.clone()));
                assert!(matches!(source.visit_chunks(Some(view), 1 << 20, &mut |_| Ok(())), Err(DataError::Cancelled)));
                assert_eq!(probe.done.load(std::sync::atomic::Ordering::Relaxed), 3);
            }
        }
    }
}

/// A view match after the row cap must not disappear from an unbounded GeoParquet read.
#[test]
fn unbounded_parquet_view_refuses_a_capped_group() {
    let p = dir().join("capped-view.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(-81.0, 40.0))), vec![Value::Int(0)]);
    ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Int(1)]);
    write_unbounded_view_fixture(&ds, &p);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_group_rows(1);
    let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit: 10, own: None };
    let error = source.read(&req).unwrap_err().to_string();
    assert!(error.contains("more than the 1 read from one"), "{error}");
}

/// Repeated text can expand from a small dictionary into one owned string per scanned row.
#[test]
fn unbounded_parquet_view_refuses_decoded_columns_over_budget() {
    let p = dir().join("decoded-view.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for _ in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("x".repeat(1024))]);
    }
    write_unbounded_view_fixture(&ds, &p);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_scan_bytes(16 << 10);
    let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit: 1, own: None };
    let error = source.read(&req).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
    let error = source.visit_chunks(req.extent, 4096, &mut |_| Ok(())).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
    let clean = Request { extent: Some(Extent::new(-84.0, -1.0, -78.0, 1.0)), limit: 1, own: None };
    assert_eq!(source.read(&clean).unwrap().features.len(), 1);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    let batch = source.read(&req).unwrap();
    assert_eq!(batch.matched, 20);
    assert_eq!(batch.features[0].attrs[0], Value::Text("x".repeat(1024)));
}

/// A whole read, an export and a view with bounds decode a dictionary's one long value once for
/// each row they take, so they stop at the decoded-column budget as an unbounded view does (#2913).
#[test]
fn parquet_reads_refuse_decoded_columns_over_budget_without_a_view() {
    let p = dir().join("decoded-reads.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for _ in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("x".repeat(1024))]);
    }
    write_unbounded_view_fixture(&ds, &p);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10);
    let whole = Request { extent: None, limit: 100, own: None };
    let error = source.read(&whole).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget") && error.contains("column 'label'"), "{error}");
    let bounded = Request { extent: Some(Extent::new(-84.0, -1.0, -78.0, 1.0)), limit: 100, own: None };
    let error = source.read(&bounded).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
    let error = source.visit_chunks(None, 4096, &mut |_| Ok(())).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
    let error = source.visit_chunks(bounded.extent, 4096, &mut |_| Ok(())).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
    // Only the rows a read takes count: one row of 1 KiB is under 8 KiB.
    let one = Request { extent: Some(Extent::new(-84.0, -1.0, -78.0, 1.0)), limit: 1, own: None };
    assert_eq!(source.read(&one).unwrap().features.len(), 1);
    // Clean input, no refusal: the default budget reads every row.
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    let batch = source.read(&whole).unwrap();
    assert_eq!(batch.features.len(), 20);
    assert_eq!(batch.features[0].attrs[0], Value::Text("x".repeat(1024)));
    let mut rows = 0;
    source
        .visit_chunks(None, 1 << 20, &mut |chunk| {
            rows += chunk.len();
            Ok(())
        })
        .unwrap();
    assert_eq!(rows, 20);
}

/// The geometry column's decoded bytes count with the fields', in the same row group.
#[test]
fn parquet_geometry_column_is_charged_with_the_fields() {
    let p = dir().join("decoded-geometry.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for _ in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![]);
    }
    write_unbounded_view_fixture(&ds, &p);
    let whole = Request { extent: None, limit: 100, own: None };
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(100);
    let error = source.read(&whole).unwrap_err().to_string();
    assert!(error.contains("column 'geometry'"), "{error}");
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(1 << 10);
    assert_eq!(source.read(&whole).unwrap().features.len(), 20);
}

/// The rows a read keeps count against the budget across row groups too: groups that each fit
/// it, together over it, are refused with a way out; a budget they fit in reads them all.
#[test]
fn parquet_read_holds_the_rows_it_keeps_to_the_budget() {
    let p = dir().join("decoded-total.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text(format!("{}{i:02}", "x".repeat(1024)))]);
    }
    // Ten row groups of two rows, about 2 KiB of text each.
    write_encoded_parquet_fixture(&ds, &p, 2, false, FixturePages::default());
    let whole = Request { extent: None, limit: 100, own: None };
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10);
    // A whole read, and one of an extent whose rows are tested before their attributes are read.
    let bounded = Request { extent: Some(Extent::new(-84.0, -1.0, -78.0, 1.0)), limit: 100, own: None };
    for req in [&whole, &bounded] {
        let error = source.read(req).unwrap_err().to_string();
        assert!(error.contains("features kept up to row group") && error.contains("choose a smaller view or a lower limit"), "{error}");
    }
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(64 << 10);
    for req in [&whole, &bounded] {
        assert_eq!(source.read(req).unwrap().features.len(), 20);
    }
}

/// A read takes only some rows of a column chunk far bigger than the budget: it is the rows taken
/// and the size of a page that count, not the chunk's, so a view or a sample still reads (#2913).
#[test]
fn parquet_sampled_read_of_a_chunk_over_the_budget_succeeds() {
    let p = dir().join("decoded-sampled.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text(format!("{}{i:02}", "x".repeat(1024)))]);
    }
    // Plain text of 20 KiB in pages of about 2 KiB, read with a budget of 8 KiB.
    write_encoded_parquet_fixture(&ds, &p, 100, false, FixturePages { page_bytes: Some(2 << 10), ..FixturePages::default() });
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10);
    let bounded = Extent::new(-84.0, -1.0, -78.0, 1.0);
    let one = Request { extent: Some(bounded), limit: 1, own: None };
    assert_eq!(source.read(&one).unwrap().features.len(), 1);
    let none = Request { extent: None, limit: 1, own: None };
    assert_eq!(source.read(&none).unwrap().features.len(), 1);
    // Taking every row still stops at the budget.
    let all = Request { extent: Some(bounded), limit: 100, own: None };
    let error = source.read(&all).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
}

/// A DELTA_BYTE_ARRAY column builds each value in the decoder, so its reads take fewer values at a
/// time as the budget gets smaller, and still read every row, or stop at the budget (#2913).
#[test]
fn parquet_delta_byte_array_reads_within_the_decoded_budget() {
    let p = dir().join("decoded-delta.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text(format!("{}{i:02}", "x".repeat(1024)))]);
    }
    write_encoded_parquet_fixture(&ds, &p, 100, false, FixturePages { delta: true, ..FixturePages::default() });
    let encodings = text_encodings(&p, "label");
    assert!(encodings.contains(&::parquet::basic::Encoding::DELTA_BYTE_ARRAY), "{encodings:?}");
    let whole = Request { extent: None, limit: 100, own: None };
    // 20 values of 1,026 bytes: a budget of 32 KiB reads them all, a smaller one stops.
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(32 << 10);
    let batch = source.read(&whole).unwrap();
    assert_eq!(batch.features.len(), 20);
    assert_eq!(batch.features[19].attrs[0], Value::Text(format!("{}19", "x".repeat(1024))));
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(16 << 10);
    let error = source.read(&whole).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
}

/// The encodings the footer lists for the column chunks of the field `name`.
fn text_encodings(path: &Path, name: &str) -> Vec<::parquet::basic::Encoding> {
    let footer = ::parquet::file::reader::SerializedFileReader::new(std::fs::File::open(path).unwrap()).unwrap();
    ::parquet::file::reader::FileReader::metadata(&footer)
        .row_group(0)
        .columns()
        .iter()
        .filter(|c| c.column_path().string() == name)
        .flat_map(|c| c.encodings())
        .collect()
}

/// A column that isn't delta encoded skips a run of rows it doesn't take in one call, so the
/// `parquet` crate can pass over whole pages without decoding them (#2913).
#[test]
fn parquet_sampled_read_skips_a_long_run_in_one_call() {
    let p = dir().join("sampled-skip.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..30_000 {
        ds.push(Some(Geometry::Point(Coord::new(-82.0 + f64::from(i) / 30_000.0, 0.0))), vec![]);
    }
    write_projected_parquet_fixture(&ds, &p, 30_000, false);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    parquet::reset_largest_skip();
    // The last row alone, which the covering finds.
    let one = Request { extent: Some(Extent::new(-81.00005, -0.1, -80.9999, 0.1)), limit: 1, own: None };
    assert_eq!(source.read(&one).unwrap().features.len(), 1);
    // Most of the 30,000 rows aren't taken: one run before it of well over a batch of 8,192.
    assert!(parquet::largest_skip() > 8192, "{}", parquet::largest_skip());
}

/// A read stops at its last wanted row: the run of rows after it is not skipped, so no page past
/// the last one taken is fetched (#2913).
#[test]
fn parquet_selection_read_stops_after_the_last_wanted_row() {
    let p = dir().join("selection-trailing.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..30_000 {
        ds.push(Some(Geometry::Point(Coord::new(-82.0 + f64::from(i) / 30_000.0, 0.0))), vec![]);
    }
    write_projected_parquet_fixture(&ds, &p, 30_000, false);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    // The first row alone: nothing before it, and everything after it is left unread.
    parquet::reset_largest_skip();
    let first = Request { extent: Some(Extent::new(-82.0001, -0.1, -81.99999, 0.1)), limit: 10, own: None };
    assert_eq!(source.read(&first).unwrap().features.len(), 1);
    assert_eq!(parquet::largest_skip(), 0, "a run after the last wanted row was skipped");
}

/// An extent traversal stops when asked in its second pass too, whose rows are handed to the
/// visitor, as it does in the first (#2913).
#[test]
fn parquet_extent_traversal_checks_cancel_in_its_second_pass() {
    let p = dir().join("traversal-cancel.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..4 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0 + f64::from(i) * 0.01, 0.0))), vec![]);
    }
    write_projected_parquet_fixture(&ds, &p, 100, false);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    let view = Some(Extent::new(-84.0, -1.0, -78.0, 1.0));
    // Asked once the first pass has counted its 4 rows, with one group, so no later check sees it.
    let probe = crate::progress::tests::Counted::cancelling_after(4);
    let _guard = crate::progress::install(Some(probe.clone()));
    let mut seen = 0;
    let result = source.visit_chunks(view, 1 << 20, &mut |chunk| {
        seen += chunk.len();
        Ok(())
    });
    assert!(matches!(result, Err(DataError::Cancelled)), "{result:?}");
    assert_eq!(seen, 0);
}

/// A projected file's search rectangle holds points outside the extent; their labels are not
/// charged, only those of the points the extent holds (#2913).
#[test]
fn parquet_projected_extent_read_charges_only_the_points_in_the_extent() {
    let p = dir().join("rectangle-labels.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    // In the extent, and a point in its native rectangle (the box of its converted corners) but
    // east of the extent's edge at this latitude.
    ds.push(Some(Geometry::Point(Coord::new(-79.0, 1.0))), vec![Value::Text("a".repeat(600))]);
    ds.push(Some(Geometry::Point(Coord::new(-76.0, 59.0))), vec![Value::Text("b".repeat(600))]);
    // A page to each value, so the budget is about what is taken, not what a page holds.
    write_encoded_parquet_fixture(&ds, &p, 100, false, FixturePages { page_bytes: Some(100), ..FixturePages::default() });
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(1 << 10);
    let req = Request { extent: Some(Extent::new(-84.0, 0.0, -78.0, 60.0)), limit: 100, own: None };
    let batch = source.read(&req).unwrap();
    assert_eq!(batch.features.len(), 1);
    assert_eq!(batch.features[0].attrs[0], Value::Text("a".repeat(600)));
}

/// A time of day read as text is charged what its text takes, as other text is; a null or an
/// invalid one is not (#2913).
#[test]
fn parquet_time_text_is_charged_against_the_budget() {
    use ::parquet::data_type::{ByteArray, ByteArrayType, Int64Type};
    use ::parquet::file::writer::SerializedFileWriter;
    let schema =
        ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; OPTIONAL INT64 t (TIME(NANOS,true)); }")
            .unwrap();
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::default()).unwrap();
    let point = wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0)));
    assert_eq!(point.len(), 21);
    let mut rg = w.next_row_group().unwrap();
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>()
        .write_batch(&[ByteArray::from(point.clone()), ByteArray::from(point.clone()), ByteArray::from(point)], None, None)
        .unwrap();
    col.close().unwrap();
    // Zero, a null and minus one (no such time of day): only the zero is text.
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<Int64Type>().write_batch(&[0, -1], Some(&[1, 0, 1]), None).unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    let whole = Request { extent: None, limit: 100, own: None };
    // Three points of 21 bytes and the allocation for "00:00:00.000000000Z".
    let budget = 3 * 21 + crate::memory::allocation_block(19) as u64;
    let fits = parquet::ParquetSource::open_bytes(bytes.clone(), "m").unwrap().with_decoded_bytes(budget);
    let batch = fits.read(&whole).unwrap();
    assert_eq!(batch.features[0].attrs[0], Value::Text("00:00:00.000000000Z".into()));
    let short = parquet::ParquetSource::open_bytes(bytes, "m").unwrap().with_decoded_bytes(budget - 1);
    let error = short.read(&whole).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget") && error.contains("column 't'"), "{error}");
}

/// A column of times (INT32 milliseconds or INT64 nanoseconds) over the budget is refused as its
/// values are read, naming the column, not after every one has been read (#2913).
#[test]
fn parquet_time_column_over_the_budget_is_refused_while_it_is_read() {
    use ::parquet::data_type::{ByteArray, ByteArrayType, Int32Type, Int64Type};
    use ::parquet::file::writer::SerializedFileWriter;
    let rows = 5000usize;
    for (ty, text_len) in
        [("INT32 t (TIME(MILLIS,true))", "00:00:00.000Z".len()), ("INT64 t (TIME(NANOS,true))", "00:00:00.000000000Z".len())]
    {
        let schema =
            ::parquet::schema::parser::parse_message_type(&format!("message m {{ REQUIRED BINARY geometry; REQUIRED {ty}; }}")).unwrap();
        let mut bytes = Vec::new();
        let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::default()).unwrap();
        let point = wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0)));
        let mut rg = w.next_row_group().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&vec![ByteArray::from(point.clone()); rows], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        if ty.starts_with("INT32") {
            col.typed::<Int32Type>().write_batch(&vec![0; rows], None, None).unwrap();
        } else {
            col.typed::<Int64Type>().write_batch(&vec![0; rows], None, None).unwrap();
        }
        col.close().unwrap();
        rg.close().unwrap();
        w.close().unwrap();
        let whole = Request { extent: None, limit: rows, own: None };
        // The points fit; the times, at `text_len` each, are over by a value.
        let budget = (rows * 21 + (rows - 1) * text_len) as u64;
        let source = parquet::ParquetSource::open_bytes(bytes.clone(), "m").unwrap().with_decoded_bytes(budget);
        let error = source.read(&whole).unwrap_err().to_string();
        assert!(error.contains("decoded-column budget") && error.contains("column 't'"), "{ty}: {error}");
        let block = crate::memory::allocation_block(text_len);
        let fits = parquet::ParquetSource::open_bytes(bytes, "m").unwrap().with_decoded_bytes((rows * (21 + block)) as u64);
        assert_eq!(fits.read(&whole).unwrap().features.len(), rows, "{ty}");
    }
}

/// A map in the file's own system gives its exact box ([`Request::own`]): the covering then says
/// which rows match, so a one-point sample decodes one point, not every candidate (#2913).
#[test]
fn parquet_sample_in_the_files_own_box_decodes_only_the_rows_it_takes() {
    let p = dir().join("decoded-own-box.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..4 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0 + f64::from(i) * 0.01, 0.0))), vec![]);
    }
    // One value to a page, so the pages (25 bytes) are under the budget and the candidates are not.
    write_encoded_parquet_fixture(&ds, &p, 100, false, FixturePages { page_bytes: Some(1), ..FixturePages::default() });
    let crs = Crs::from_epsg(32617).unwrap();
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(64);
    let lonlat = Extent::new(-82.0, -1.0, -80.0, 1.0);
    let own = Extent::new(400_000.0, -100_000.0, 600_000.0, 100_000.0);
    let req = Request { extent: Some(lonlat), limit: 1, own: Some((crs, own)) };
    let batch = source.read(&req).unwrap();
    assert_eq!((batch.matched, batch.features.len()), (4, 1));
    // Four points of 21 bytes are over 64 (three are 63): a box converted from longitude/latitude is still tested
    // on every candidate's geometry first.
    let converted = Request { extent: Some(lonlat), limit: 1, own: None };
    let error = source.read(&converted).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
}

/// A traversal that is cancelled as its last geometry is counted stops as cancelled, not with the
/// budget refusal its attribute pass would make (#2913).
#[test]
fn parquet_traversal_cancelled_after_its_geometry_pass_is_cancelled_not_refused() {
    let p = dir().join("decoded-cancel-before-attributes.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for _ in 0..4 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("x".repeat(1024))]);
    }
    write_unbounded_view_fixture(&ds, &p);
    // The view's edge can't be bounded in the file's system, so every row's geometry is tested.
    let view = Extent::new(-120.0, -30.0, 10.0, 30.0);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(2 << 10);
    let error = source.visit_chunks(Some(view), 1 << 20, &mut |_| Ok(())).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
    let probe = crate::progress::tests::Counted::cancelling_after(4);
    let _guard = crate::progress::install(Some(probe.clone()));
    let result = source.visit_chunks(Some(view), 1 << 20, &mut |_| Ok(()));
    assert!(matches!(result, Err(DataError::Cancelled)), "{result:?}");
}

/// A text value that is over the whole budget once its invalid bytes are replaced is refused with
/// a way out that can work: smaller row groups don't shrink it. A refusal of what several values
/// add up to says smaller row groups help only when each row's values fit together, else to reduce or split that row's values (#2913).
#[test]
fn parquet_value_over_the_whole_budget_is_not_met_by_smaller_row_groups() {
    use ::parquet::data_type::{ByteArray, ByteArrayType};
    use ::parquet::file::writer::SerializedFileWriter;
    let schema =
        ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; REQUIRED BINARY label (STRING); }").unwrap();
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::default()).unwrap();
    let point = wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0)));
    let mut rg = w.next_row_group().unwrap();
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&[ByteArray::from(point)], None, None).unwrap();
    col.close().unwrap();
    // 400 invalid bytes, each text of 3 once replaced: 1,200, in a page of about 400.
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&[ByteArray::from(vec![0xffu8; 400])], None, None).unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    let whole = Request { extent: None, limit: 100, own: None };
    let one = parquet::ParquetSource::open_bytes(bytes.clone(), "m").unwrap().with_decoded_bytes(1000);
    let error = one.read(&whole).unwrap_err().to_string();
    let text_bytes = crate::memory::allocation_block(1200) as u64;
    assert!(
        error.contains("column 'label'") && error.contains(&format!("needs {text_bytes} bytes")) && error.contains("simplify or split"),
        "{error}"
    );
    assert!(!error.contains("smaller row groups"), "{error}");
    // Fits by itself, not with the geometry before it: the sum is over. Smaller groups help only if
    // each row's values fit together, and here one row's do not, so the advice is qualified.
    let sum = parquet::ParquetSource::open_bytes(bytes, "m").unwrap().with_decoded_bytes(text_bytes + 10);
    let error = sum.read(&whole).unwrap_err().to_string();
    assert!(
        error.contains("column 'label'")
            && error.contains("smaller row groups help only if each row's values fit the budget together")
            && error.contains("reduce or split the values of that row"),
        "{error}"
    );
}

/// A sample that takes only a row from a page after the dictionary fell back to PLAIN doesn't load
/// the dictionary, so one larger than the budget doesn't stop it; a row that needs it does (#2913).
#[test]
fn parquet_sample_of_plain_rows_does_not_load_a_dictionary_it_does_not_use() {
    let p = dir().join("decoded-deferred-dictionary.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(
            Some(Geometry::Point(Coord::new(-81.0 + f64::from(i) * 0.01, 0.0))),
            vec![Value::Text(format!("{i:02}{}", "x".repeat(1024)))],
        );
    }
    // A dictionary page of about 12 KiB (the first dozen values), then PLAIN page of about 8 KiB.
    let pages = FixturePages { page_bytes: Some(1 << 10), dictionary_bytes: Some(12 << 10), ..FixturePages::default() };
    write_encoded_parquet_fixture(&ds, &p, 100, true, pages);
    let encodings = text_encodings(&p, "label");
    assert!(encodings.contains(&::parquet::basic::Encoding::RLE_DICTIONARY), "{encodings:?}");
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(10 << 10);
    let last = Request { extent: Some(Extent::new(-80.815, -1.0, -80.805, 1.0)), limit: 100, own: None };
    let batch = source.read(&last).unwrap();
    assert_eq!(batch.features.len(), 1);
    assert_eq!(batch.features[0].attrs[0], Value::Text(format!("19{}", "x".repeat(1024))));
    let first = Request { extent: Some(Extent::new(-81.005, -1.0, -80.995, 1.0)), limit: 100, own: None };
    let error = source.read(&first).unwrap_err().to_string();
    assert!(error.contains("more than the 10240 byte decoded-column budget"), "{error}");
}

/// A sampled read of a DELTA_BYTE_ARRAY column passes over the pages it takes no row of without
/// fetching them, as it does a column of another encoding, so the crate sets no decoder up for a
/// page it only skips (its decoder sizes arrays from a count in the page) (#2913).
#[test]
fn parquet_sampled_delta_read_does_not_fetch_the_pages_it_skips() {
    let p = dir().join("decoded-delta-skip.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(
            Some(Geometry::Point(Coord::new(-81.0 + f64::from(i) * 0.01, 0.0))),
            vec![Value::Text(format!("{i:02}{}", "x".repeat(1024)))],
        );
    }
    for v2 in [false, true] {
        let pages = FixturePages { delta: true, v2, page_bytes: Some(2 << 10), ..FixturePages::default() };
        write_encoded_parquet_fixture(&ds, &p, 100, false, pages);
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
        // Values that start differently share no prefix, so pages of 2 KiB hold about two each.
        let everything = Request { extent: None, limit: 100, own: None };
        parquet::reset_delta_pages();
        assert_eq!(source.read(&everything).unwrap().features.len(), 20, "v2 {v2}");
        assert!(parquet::delta_pages() >= 5, "v2 {v2}: {} pages", parquet::delta_pages());
        // Only the last point is in the extent: the rows before it, in pages of two or so, are skipped.
        let last = Request { extent: Some(Extent::new(-80.815, -1.0, -80.805, 1.0)), limit: 100, own: None };
        parquet::reset_delta_pages();
        let batch = source.read(&last).unwrap();
        assert_eq!(batch.features.len(), 1, "v2 {v2}");
        assert_eq!(batch.features[0].attrs[0], Value::Text(format!("19{}", "x".repeat(1024))), "v2 {v2}");
        // Only the label page holding the row (the geometry is PLAIN): no page before it.
        assert_eq!(parquet::delta_pages(), 1, "v2 {v2}: only the page holding the row is fetched");
    }
}

/// Delta pages of many blocks, with nulls and lengths that need bits, pass the check of the stream
/// layout that [`CheckedPages`] makes and read back as written (#2913).
#[test]
fn parquet_delta_pages_of_many_blocks_read_back() {
    let p = dir().join("decoded-delta-blocks.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    let text = |i: usize| (!i.is_multiple_of(11)).then(|| format!("{}{i}", "y".repeat(i % 53)));
    for i in 0..3000usize {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![text(i).map(Value::Text).unwrap_or(Value::Null)]);
    }
    let whole = Request { extent: None, limit: 5000, own: None };
    for v2 in [false, true] {
        for page_bytes in [None, Some(4 << 10)] {
            write_encoded_parquet_fixture(&ds, &p, 3000, false, FixturePages { delta: true, v2, page_bytes, ..FixturePages::default() });
            let encodings = text_encodings(&p, "label");
            assert!(encodings.contains(&::parquet::basic::Encoding::DELTA_BYTE_ARRAY), "{encodings:?}");
            parquet::reset_delta_pages();
            let batch = parquet::ParquetSource::open_path(&p, "pts").unwrap().read(&whole).unwrap();
            // The label column's pages (the geometry is PLAIN, so counts are the label's alone;
            // version 1 has a definition level stream in front of the values) went through the
            // check: one page, or several of about 4 KiB.
            assert!(parquet::delta_pages() >= if page_bytes.is_some() { 2 } else { 1 }, "v2 {v2} {page_bytes:?}");
            assert_eq!(batch.features.len(), 3000, "v2 {v2} {page_bytes:?}");
            for (i, f) in batch.features.iter().enumerate() {
                assert_eq!(f.attrs[0], text(i).map(Value::Text).unwrap_or(Value::Null), "v2 {v2} {page_bytes:?} row {i}");
            }
        }
    }
}

/// The decoder of a delta page makes arrays of the page's count (8 bytes a value), more than the
/// values it builds from short text: the read holds them against the budget left, so a page of 3,000
/// one-letter values is refused with 80,000 bytes (the geometry took 63,000 of them) and read with
/// 200,000 (#2913).
#[test]
fn parquet_delta_page_arrays_count_against_the_budget() {
    let p = dir().join("decoded-delta-arrays.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for _ in 0..3000 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("a".into())]);
    }
    let whole = Request { extent: None, limit: 5000, own: None };
    for v2 in [false, true] {
        write_encoded_parquet_fixture(&ds, &p, 3000, false, FixturePages { delta: true, v2, page_bytes: None, ..FixturePages::default() });
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(80_000);
        let error = source.read(&whole).unwrap_err().to_string();
        assert!(error.contains("bytes the decoded-column budget has left") && error.contains("column 'label'"), "v2 {v2}: {error}");
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(200_000);
        assert_eq!(source.read(&whole).unwrap().features.len(), 3000, "v2 {v2}");
    }
}

/// Data pages of version 2 read as version 1 do, with and without a budget that stops them.
#[test]
fn parquet_version_two_pages_read_within_the_decoded_budget() {
    let p = dir().join("decoded-v2.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text(format!("{}{i:02}", "x".repeat(1024)))]);
    }
    let whole = Request { extent: None, limit: 100, own: None };
    for delta in [false, true] {
        let pages = FixturePages { delta, v2: true, page_bytes: Some(2 << 10), ..FixturePages::default() };
        write_encoded_parquet_fixture(&ds, &p, 100, false, pages);
        // The writer's own choice for version 2 text is DELTA_BYTE_ARRAY, so each case says its own.
        let encodings = text_encodings(&p, "label");
        assert_eq!(encodings.contains(&::parquet::basic::Encoding::DELTA_BYTE_ARRAY), delta, "{encodings:?}");
        assert_eq!(encodings.contains(&::parquet::basic::Encoding::PLAIN), !delta, "{encodings:?}");
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
        let batch = source.read(&whole).unwrap();
        assert_eq!(batch.features.len(), 20, "delta {delta}");
        assert_eq!(batch.features[19].attrs[0], Value::Text(format!("{}19", "x".repeat(1024))), "delta {delta}");
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10);
        let error = source.read(&whole).unwrap_err().to_string();
        assert!(error.contains("decoded-column budget"), "delta {delta}: {error}");
    }
}

/// Text that is invalid UTF-8 grows when it is made a `String` (each bad sequence becomes the
/// three bytes of U+FFFD), so the budget counts the converted length, not the stored one (#2913).
#[test]
fn parquet_invalid_text_is_charged_at_its_converted_length() {
    use ::parquet::data_type::{ByteArray, ByteArrayType};
    use ::parquet::file::writer::SerializedFileWriter;
    let schema =
        ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; OPTIONAL BINARY label (STRING); }").unwrap();
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::default()).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))));
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&vec![geom; 20], None, None).unwrap();
    col.close().unwrap();
    // 20 values of 256 bytes that are not UTF-8: 5,120 stored, 15,360 once each byte is U+FFFD.
    let bad = ByteArray::from(vec![0xffu8; 256]);
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&vec![bad; 20], Some(&[1; 20]), None).unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    let whole = Request { extent: None, limit: 100, own: None };
    let source = parquet::ParquetSource::open_bytes(bytes.clone(), "m").unwrap().with_decoded_bytes(8 << 10);
    let error = source.read(&whole).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget") && error.contains("label"), "{error}");
    let source = parquet::ParquetSource::open_bytes(bytes, "m").unwrap().with_decoded_bytes(32 << 10);
    let batch = source.read(&whole).unwrap();
    assert_eq!(batch.features.len(), 20);
    assert_eq!(batch.features[0].attrs[0], Value::Text("\u{fffd}".repeat(256)));
}

/// A page of more than the budget is refused, whatever the rows taken: each label fits the budget
/// alone, and the page they share does not, so the page's own refusal is the one asserted.
#[test]
fn parquet_page_over_the_budget_is_refused() {
    let p = dir().join("decoded-page.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text(format!("{}{i:02}", "x".repeat(98)))]);
    }
    write_encoded_parquet_fixture(&ds, &p, 100, false, FixturePages { page_bytes: Some(1 << 10), ..FixturePages::default() });
    // 100 bytes a label, so more than ten of them (over 1 KiB) share a page.
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(1 << 10);
    let one = Request { extent: None, limit: 1, own: None };
    let error = source.read(&one).unwrap_err().to_string();
    assert!(error.contains("a page holds") && error.contains("more than the 1024 byte decoded-column budget"), "{error}");
    assert!(!error.contains("exceeds"), "{error}");
    // A page's refusal names the row group and the column, as the budget's does.
    assert!(error.contains("row group 0") && error.contains("column 'label'"), "{error}");
    // The same label read on its own is under the budget.
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(4 << 10);
    assert_eq!(source.read(&one).unwrap().features.len(), 1);
}

/// Late-filtered rows are charged for their attributes only once the geometry test and the sampler
/// have chosen them: a view no bounds can be made of reads a match whose label fits, among rows whose
/// labels together would not (#2913).
#[test]
fn parquet_late_view_charges_only_the_rows_it_keeps() {
    let p = dir().join("decoded-late.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..20 {
        // Row 7 is the one point in the view (latitude 0); the others are at latitude 40.
        let (lat, label) = if i == 7 { (0.0, "hit7".to_string()) } else { (40.0, "x".repeat(1024)) };
        ds.push(Some(Geometry::Point(Coord::new(-81.0, lat))), vec![Value::Text(label)]);
    }
    write_unbounded_view_fixture(&ds, &p);
    let view = Some(Extent::new(-120.0, -30.0, 10.0, 30.0));
    let req = Request { extent: view, limit: 100, own: None };
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10);
    let batch = source.read(&req).unwrap();
    assert_eq!((batch.matched, batch.features.len()), (1, 1));
    assert_eq!((batch.features[0].id, &batch.features[0].attrs[0]), (8, &Value::Text("hit7".into())));
    let mut seen = Vec::new();
    let batch = source
        .visit_chunks(view, 1 << 20, &mut |chunk| {
            seen.extend(chunk.into_iter().map(|f| (f.id, f.attrs[0].clone())));
            Ok(())
        })
        .unwrap();
    assert_eq!((batch.matched, seen), (1, vec![(8, Value::Text("hit7".into()))]));
    // Every row is in the view, and the sample keeps one: only its label is charged, and the read
    // is the one the default budget makes.
    let mut all = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for _ in 0..20 {
        all.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("x".repeat(1024))]);
    }
    write_unbounded_view_fixture(&all, &p);
    let one = Request { extent: view, limit: 1, own: None };
    let sampled = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10).read(&one).unwrap();
    let plain = parquet::ParquetSource::open_path(&p, "pts").unwrap().read(&one).unwrap();
    assert_eq!((sampled.matched, sampled.features.len()), (20, 1));
    assert_eq!(sampled.matched, plain.matched);
    let rows = |b: &Batch| b.features.iter().map(|f| (f.id, f.attrs[0].clone())).collect::<Vec<_>>();
    assert_eq!(rows(&sampled), rows(&plain));
    // Taking every row still stops at the budget.
    let error = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(8 << 10).read(&req).unwrap_err().to_string();
    assert!(error.contains("decoded-column budget"), "{error}");
}

/// A late-filtered read and traversal pair each kept row with its own label and place, across row
/// groups, when the sample halves as it goes and when only some rows of a group are hits (#2913).
#[test]
fn parquet_late_view_pairs_rows_with_their_attributes_across_row_groups() {
    let p = dir().join("decoded-late-pairs.parquet");
    let label = |i: usize| format!("L{i:03}");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    for i in 0..40usize {
        // Every third row is in the view (latitude 0), the others are at latitude 40.
        let lat = if i % 3 == 0 { 0.0 } else { 40.0 };
        ds.push(Some(Geometry::Point(Coord::new(-81.0 + i as f64 * 0.01, lat))), vec![Value::Text(label(i))]);
    }
    // Row groups of 10 rows, plain text.
    write_encoded_parquet_fixture(&ds, &p, 10, false, FixturePages::default());
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(1 << 20);
    let view = Some(Extent::new(-120.0, -30.0, 10.0, 30.0));
    // Row i is at longitude -81 + 0.01 i; the file is projected, so compare in longitude/latitude.
    let at_row = |g: Option<Geometry>, id: u64| match lonlat_of(&source, g) {
        Some(Geometry::Point(c)) => assert!((c.x - (-81.0 + 0.01 * (id as f64 - 1.0))).abs() < 1e-4, "id {id}: x {}", c.x),
        other => panic!("id {id}: {other:?}"),
    };
    let hits: Vec<usize> = (0..40).filter(|i| i % 3 == 0).collect();
    // Every hit is kept: its id is its row's, and its label and place are its row's too.
    let all = source.read(&Request { extent: view, limit: 100, own: None }).unwrap();
    assert_eq!(all.matched, hits.len() as u64);
    let ids: Vec<u64> = all.features.iter().map(|f| f.id).collect();
    assert_eq!(ids, hits.iter().map(|&i| i as u64 + 1).collect::<Vec<_>>());
    for f in &all.features {
        assert_eq!(f.attrs[0], Value::Text(label(f.id as usize - 1)), "id {}", f.id);
        at_row(f.geometry.clone(), f.id);
    }
    // A limit under the hits halves the sample while it crosses groups: what is kept is paired still.
    for limit in [3, 4, 5] {
        let sampled = source.read(&Request { extent: view, limit, own: None }).unwrap();
        assert_eq!(sampled.matched, hits.len() as u64, "limit {limit}");
        assert!(!sampled.features.is_empty() && sampled.features.len() <= limit, "limit {limit}");
        for f in &sampled.features {
            assert_eq!(f.attrs[0], Value::Text(label(f.id as usize - 1)), "limit {limit} id {}", f.id);
            assert!(hits.contains(&(f.id as usize - 1)), "limit {limit} id {}", f.id);
            at_row(f.geometry.clone(), f.id);
        }
    }
    let mut seen = Vec::new();
    let batch = source
        .visit_chunks(view, 1 << 20, &mut |chunk| {
            seen.extend(chunk.into_iter().map(|f| (f.id, f.attrs[0].clone(), f.geometry)));
            Ok(())
        })
        .unwrap();
    assert_eq!(batch.matched, hits.len() as u64);
    for (id, _, geometry) in &seen {
        at_row(geometry.clone(), *id);
    }
    let seen: Vec<_> = seen.into_iter().map(|(id, label, _)| (id, label)).collect();
    assert_eq!(seen, hits.iter().map(|&i| (i as u64 + 1, Value::Text(label(i)))).collect::<Vec<_>>());
}

/// The geometry and every text field share one budget: each fits it alone, their sum does not, so
/// the last field is the one refused (#2913).
#[test]
fn parquet_geometry_and_text_fields_share_one_budget() {
    let p = dir().join("decoded-two-fields.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("a", FieldType::Text), Field::new("b", FieldType::Text)]);
    for i in 0..4 {
        let (a, b) = (format!("{}{i}", "a".repeat(999)), format!("{}{i}", "b".repeat(999)));
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text(a), Value::Text(b)]);
    }
    write_encoded_parquet_fixture(&ds, &p, 100, false, FixturePages::default());
    let geometry = 4 * wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))).len() as u64;
    let combined = geometry + 2 * 4 * crate::memory::allocation_block(1000) as u64;
    let whole = Request { extent: None, limit: 100, own: None };
    // Each column fits in 6,000 bytes on its own. The combined allocations exceed it.
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(6000);
    let error = source.read(&whole).unwrap_err().to_string();
    assert!(error.contains("exceeds the 6000 byte decoded-column budget in column 'b'"), "{error}");
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(combined);
    let batch = source.read(&whole).unwrap();
    assert_eq!(batch.features.len(), 4);
    assert_eq!(batch.features[3].attrs[1], Value::Text(format!("{}3", "b".repeat(999))));
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(combined - 1);
    assert!(source.read(&whole).unwrap_err().to_string().contains("column 'b'"));
}

/// DELTA_LENGTH_BYTE_ARRAY pages make an array of their count when the crate fetches them, so a
/// read goes page by page and the array is checked against what the page before left (#2913).
#[test]
fn parquet_delta_length_pages_are_checked_against_what_the_pages_before_left() {
    let p = dir().join("decoded-delta-length.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("label", FieldType::Text)]);
    // One value that fills a page by itself, then many one-letter ones in pages of about 1 KiB.
    ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("x".repeat(3000))]);
    for _ in 0..1500 {
        ds.push(Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![Value::Text("a".into())]);
    }
    let whole = Request { extent: None, limit: 5000, own: None };
    let geometry = ds.features.len() as u64 * wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))).len() as u64;
    for v2 in [false, true] {
        let pages = FixturePages { lengths: true, v2, page_bytes: Some(1 << 10), ..FixturePages::default() };
        write_encoded_parquet_fixture(&ds, &p, 5000, false, pages);
        let encodings = text_encodings(&p, "label");
        assert!(encodings.contains(&::parquet::basic::Encoding::DELTA_LENGTH_BYTE_ARRAY), "{encodings:?}");
        // After charging the first value's allocation, the remainder cannot hold
        // the next page's length array (four bytes per value).
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(geometry + 6000);
        let error = source.read(&whole).unwrap_err().to_string();
        assert!(error.contains("bytes the decoded-column budget has left") && error.contains("column 'label'"), "v2 {v2}: {error}");
        let text_bytes = (crate::memory::allocation_block(3000) + 1500 * crate::memory::allocation_block(1)) as u64;
        let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_decoded_bytes(geometry + text_bytes + 4500);
        let batch = source.read(&whole).unwrap();
        assert_eq!(batch.features.len(), 1501, "v2 {v2}");
    }
}

/// The same small file must remain readable with plain or dictionary-encoded binary columns.
#[test]
fn unbounded_parquet_scan_accepts_two_thousand_distinct_points() {
    let p = dir().join("ordinary-view.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..2000 {
        ds.push(Some(Geometry::Point(Coord::new(-82.0 + f64::from(i) / 2000.0, 0.0))), vec![]);
    }
    write_projected_parquet_fixture(&ds, &p, 2000, true);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit: 10, own: None };
    let batch = source.read(&req).unwrap();
    assert_eq!(batch.matched, 2000);
    assert!((5..=10).contains(&batch.features.len()));
    drop(source);
    write_projected_parquet_fixture(&ds, &p, 2000, false);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    assert_eq!(source.read(&req).unwrap().matched, 2000);
}

/// Streamed sources own the scan count; nested export writers must still observe Cancel.
#[test]
fn streamed_export_progress_counts_each_source_row_once() {
    use std::sync::atomic::Ordering;
    let d = dir();
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..10 {
        ds.push(Some(Geometry::Point(Coord::new(f64::from(i), 0.0))), vec![]);
    }
    for input in ["shp", "fgb", "gpkg", "parquet"] {
        let path = d.join(format!("input.{input}"));
        crate::io::write_path(&ds, &path).unwrap();
        let source = open_path(&path, None).unwrap();
        let memory = if input == "gpkg" {
            Some(gpkg_mem::GpkgMemSource::open_shared(Shared(Arc::new(std::fs::read(&path).unwrap())), None).unwrap())
        } else {
            None
        };
        let mut sources: Vec<&dyn FeatureSource> = vec![source.as_ref()];
        if let Some(memory) = &memory {
            sources.push(memory);
        }
        for (i, source) in sources.into_iter().enumerate() {
            for output in ["geojson", "csv", "gpkg"] {
                let progress = Arc::new(crate::progress::tests::Counted::default());
                let _guard = crate::progress::install(Some(progress.clone()));
                let out = d.join(format!("output-{input}-{i}.{output}"));
                assert_eq!(crate::export::write_source_in(source, &ds, &out, Crs::LonLat).unwrap().written, 10);
                assert_eq!(progress.total.load(Ordering::Relaxed), 10, "{input} to {output}");
                assert_eq!(progress.done.load(Ordering::Relaxed), 10, "{input} to {output}");
            }
        }
    }
}

/// Per-group limits do not bound the sum of the masks retained across many small groups.
#[test]
fn unbounded_parquet_view_bounds_aggregate_row_masks() {
    let p = dir().join("many-groups.parquet");
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    ds.features = (0..40_000).map(|id| crate::Feature::new(id, Some(Geometry::Point(Coord::new(-81.0, 0.0))), vec![])).collect();
    write_projected_parquet_fixture(&ds, &p, 100, true);
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap().with_scan_bytes(32 << 10);
    let req = Request { extent: Some(Extent::new(-120.0, -30.0, 10.0, 30.0)), limit: 10, own: None };
    let error = source.read(&req).unwrap_err().to_string();
    assert!(error.contains("row-mask budget"), "{error}");
    let source = parquet::ParquetSource::open_path(&p, "pts").unwrap();
    assert_eq!(source.read(&req).unwrap().matched, 40_000);
}

/// Writes the projected reader fixture, including formats whose public writer accepts only WGS 84.
fn write_unbounded_view_fixture(ds: &Dataset, path: &Path) {
    let crs = Crs::from_epsg(32617).unwrap();
    match path.extension().and_then(|s| s.to_str()).unwrap() {
        "geojson" => {
            let projected = crate::io::project(ds, crs).unwrap();
            let mut json = crate::io::to_geojson(&projected);
            json["crs"] = serde_json::json!({"type": "name", "properties": {"name": "EPSG:32617"}});
            std::fs::write(path, serde_json::to_vec(&json).unwrap()).unwrap();
        }
        "parquet" => write_projected_parquet_fixture(ds, path, 100, true),
        _ => {
            crate::io::write_path_in(ds, path, crs).unwrap();
        }
    }
}

/// A UTM fixture with selectable row-group size and binary encoding, using the same covering.
fn write_projected_parquet_fixture(ds: &Dataset, path: &Path, rows: usize, dictionary: bool) {
    write_encoded_parquet_fixture(ds, path, rows, dictionary, FixturePages::default());
}

/// How [`write_encoded_parquet_fixture`] writes the text fields' pages.
#[derive(Clone, Copy, Default)]
struct FixturePages {
    /// The DELTA_BYTE_ARRAY encoding.
    delta: bool,
    /// The DELTA_LENGTH_BYTE_ARRAY encoding (when `delta` is not set).
    lengths: bool,
    /// Data pages of version 2.
    v2: bool,
    /// About this many bytes to a data page.
    page_bytes: Option<usize>,
    /// About this many bytes to a dictionary page, after which values are written PLAIN.
    dictionary_bytes: Option<usize>,
}

/// [`write_projected_parquet_fixture`] with the text fields' pages as `pages` says.
fn write_encoded_parquet_fixture(ds: &Dataset, path: &Path, rows: usize, dictionary: bool, pages: FixturePages) {
    let crs = Crs::from_epsg(32617).unwrap();
    use arrow_array::{BinaryArray, Float64Array, RecordBatch, StringArray, StructArray};
    use arrow_schema::{DataType, Field as AField, Schema};
    let projected = crate::io::project(ds, crs).unwrap();
    let wkbs: Vec<_> = projected.features.iter().map(|f| f.geometry.as_ref().map(wkb::encode)).collect();
    let geometry = BinaryArray::from(wkbs.iter().map(|w| w.as_deref()).collect::<Vec<_>>());
    let bbox_fields = ["xmin", "ymin", "xmax", "ymax"].map(|n| Arc::new(AField::new(n, DataType::Float64, true)));
    let coord = |at: fn(Extent) -> f64| -> arrow_array::ArrayRef {
        Arc::new(Float64Array::from(projected.features.iter().map(|f| f.geometry.as_ref().map(|g| at(g.extent()))).collect::<Vec<_>>()))
    };
    let bbox = StructArray::new(
        bbox_fields.iter().cloned().collect(),
        vec![coord(|e| e.min_x), coord(|e| e.min_y), coord(|e| e.max_x), coord(|e| e.max_y)],
        None,
    );
    let mut fields = vec![
        AField::new("geometry", DataType::Binary, true),
        AField::new("bbox", DataType::Struct(bbox_fields.iter().cloned().collect()), false),
    ];
    let mut columns: Vec<arrow_array::ArrayRef> = vec![Arc::new(geometry), Arc::new(bbox)];
    for (i, field) in ds.fields.iter().enumerate().filter(|(_, f)| f.ty == FieldType::Text) {
        fields.push(AField::new(&field.name, DataType::Utf8, true));
        columns.push(Arc::new(StringArray::from(
            ds.features
                .iter()
                .map(|f| match f.attrs.get(i) {
                    Some(Value::Text(s)) => Some(s.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )));
    }
    let schema = Arc::new(Schema::new(fields));
    let batch = RecordBatch::try_new(schema.clone(), columns).unwrap();
    let geo = serde_json::json!({"version": "1.1.0", "primary_column": "geometry", "columns": {"geometry": {
        "encoding": "WKB", "geometry_types": ["Point"], "crs": {"type": "ProjectedCRS", "id": {"authority": "EPSG", "code": 32617}},
        "covering": {"bbox": {"xmin": ["bbox", "xmin"], "ymin": ["bbox", "ymin"], "xmax": ["bbox", "xmax"], "ymax": ["bbox", "ymax"]}}
    }}});
    let mut props = ::parquet::file::properties::WriterProperties::builder()
        .set_max_row_group_row_count(Some(rows))
        .set_dictionary_enabled(dictionary)
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".into(), geo.to_string())]));
    // Left alone, version 2 writes text as DELTA_BYTE_ARRAY, so the plain case says so.
    let encoding = match (pages.delta, pages.lengths) {
        (true, _) => ::parquet::basic::Encoding::DELTA_BYTE_ARRAY,
        (false, true) => ::parquet::basic::Encoding::DELTA_LENGTH_BYTE_ARRAY,
        (false, false) => ::parquet::basic::Encoding::PLAIN,
    };
    // A fixed encoding leaves no dictionary: one with a dictionary page size keeps the writer's own,
    // dictionary first and PLAIN after it.
    for field in ds.fields.iter().filter(|f| f.ty == FieldType::Text && pages.dictionary_bytes.is_none()) {
        props = props.set_column_encoding(field.name.as_str().into(), encoding);
    }
    // Version 2 would write the geometry as DELTA_BYTE_ARRAY too, and a test counting delta pages
    // means the text column's: the geometry stays PLAIN.
    if pages.delta && !dictionary {
        props = props.set_column_encoding("geometry".into(), ::parquet::basic::Encoding::PLAIN);
    }
    if pages.v2 {
        props = props.set_writer_version(::parquet::file::properties::WriterVersion::PARQUET_2_0);
    }
    if let Some(bytes) = pages.page_bytes {
        // Pages close after each value, so one holds about `bytes`.
        props = props.set_write_batch_size(1).set_data_page_size_limit(bytes);
    }
    if let Some(bytes) = pages.dictionary_bytes {
        props = props.set_dictionary_page_size_limit(bytes);
    }
    let props = props.build();
    let mut writer = ::parquet::arrow::ArrowWriter::try_new(std::fs::File::create(path).unwrap(), schema, Some(props)).unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
}

/// A GeoParquet field's range comes from its column statistics; text, missing and all-null
/// fields have none (#2497).
#[test]
fn geoparquet_field_range_comes_from_column_statistics() {
    let fields = vec![
        Field::new("height", FieldType::Double),
        Field::new("floors", FieldType::Integer),
        Field::new("name", FieldType::Text),
        Field::new("empty", FieldType::Double),
    ];
    let mut ds = Dataset::new("b", crate::GeometryType::Point, fields);
    for (i, h) in [3.5, -2.0, 41.25].into_iter().enumerate() {
        let floors = if i == 1 { Value::Null } else { Value::Int(i as i64 * 7 - 3) };
        ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![Value::Float(h), floors, Value::Text("x".into()), Value::Null]);
    }
    let source = parquet::ParquetSource::open_bytes(parquet::write(&ds).unwrap(), "b").unwrap();
    assert_eq!(source.field_range("height"), Some((-2.0, 41.25)));
    assert_eq!(source.field_range("floors"), Some((-3.0, 11.0)));
    for none in ["name", "empty", "nope"] {
        assert_eq!(source.field_range(none), None, "{none}");
    }
    // A wrapper says the same.
    #[cfg(not(target_arch = "wasm32"))]
    assert_eq!(Fetching(Arc::new(source)).field_range("height"), Some((-2.0, 41.25)));
}

/// The column statistics that can't give a field's range, and the ones scaled or rounded to
/// hold every value: unsigned integers, a column without statistics, decimals, and Int64 past
/// 2^53 (#2497).
#[test]
fn geoparquet_field_range_refuses_unsigned_and_missing_statistics() {
    use ::parquet::data_type::{ByteArray, ByteArrayType, DoubleType, Int32Type, Int64Type};
    use ::parquet::file::properties::{EnabledStatistics, WriterProperties};
    use ::parquet::file::writer::SerializedFileWriter;
    use ::parquet::schema::types::ColumnPath;
    let schema = ::parquet::schema::parser::parse_message_type(
        "message m { REQUIRED BINARY geometry; OPTIONAL INT32 count (UINT_32); OPTIONAL INT64 price (DECIMAL(10,2));          OPTIONAL INT64 big; OPTIONAL DOUBLE bare; }",
    )
    .unwrap();
    let props = WriterProperties::builder().set_column_statistics_enabled(ColumnPath::from("bare"), EnabledStatistics::None).build();
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::new(props)).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))));
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<ByteArrayType>().write_batch(&[geom.clone(), geom], None, None).unwrap();
    col.close().unwrap();
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<Int32Type>().write_batch(&[1, -1], Some(&[1, 1]), None).unwrap();
    col.close().unwrap();
    let big = (1i64 << 53) + 1;
    for values in [[12_345, -50], [-big, big]] {
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&values, Some(&[1, 1]), None).unwrap();
        col.close().unwrap();
    }
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<DoubleType>().write_batch(&[1.0, 2.0], Some(&[1, 1]), None).unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    let source = parquet::ParquetSource::open_bytes(bytes, "m").unwrap();
    let kinds: Vec<_> = source.info().fields.iter().map(|f| (f.name.as_str(), f.ty)).collect();
    assert!(kinds.contains(&("count", FieldType::Integer)) && kinds.contains(&("bare", FieldType::Double)), "{kinds:?}");
    assert_eq!(source.field_range("count"), None);
    assert_eq!(source.field_range("bare"), None);
    assert_eq!(source.field_range("price"), Some((-0.5, 123.45)));
    let (lo, hi) = source.field_range("big").unwrap();
    assert!(i128::from(big) <= hi as i128 && lo as i128 <= -i128::from(big), "{lo} {hi}");
}

/// A GeoParquet's decimal attribute whose values pass 2^53 before the scale is said to be read
/// rounded; one within says nothing (#3539).
#[test]
fn geoparquet_decimals_past_2_53_are_said_to_be_read_rounded() {
    use ::parquet::data_type::{ByteArray, ByteArrayType, Int64Type};
    use ::parquet::file::writer::SerializedFileWriter;
    let rounded = |values: [i64; 2]| -> Vec<String> {
        let schema =
            ::parquet::schema::parser::parse_message_type("message m { REQUIRED BINARY geometry; REQUIRED INT64 price (DECIMAL(18,2)); }")
                .unwrap();
        let mut bytes = Vec::new();
        let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::default()).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))));
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&[geom.clone(), geom], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&values, None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        w.close().unwrap();
        let source = parquet::ParquetSource::open_bytes(bytes, "m").unwrap();
        source.info().notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ChangedRounded)).map(|n| n.text.clone()).collect()
    };
    assert_eq!(
        rounded([-(1 << 53) - 1, 5]),
        [
            "1 decimal column may be read rounded ('price'): a number field holds whole numbers exactly only up to 2^53 (9007199254740992), before the decimal point is placed"
        ]
    );
    assert_eq!(rounded([12_345, -50]), Vec::<String>::new());
}

/// Row groups whose statistics hold their smallest and largest value in order are joined; one that
/// gives them reversed leaves the range unknown, whatever the others give.
#[test]
fn geoparquet_field_range_checks_each_row_group() {
    use ::parquet::data_type::{ByteArray, ByteArrayType, DoubleType, Int64Type};
    use ::parquet::file::statistics::Statistics;
    use ::parquet::file::writer::SerializedFileWriter;
    let schema = ::parquet::schema::parser::parse_message_type(
        "message m { REQUIRED BINARY geometry; REQUIRED INT64 whole; REQUIRED DOUBLE real; }",
    )
    .unwrap();
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::default()).unwrap();
    let geom = ByteArray::from(wkb::encode(&Geometry::Point(Coord::new(0.0, 0.0))));
    for (lo, hi) in [(10, 20), (40, 50)] {
        let mut rg = w.next_row_group().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&[geom.clone(), geom.clone()], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&[lo, hi], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<DoubleType>().write_batch(&[lo as f64, hi as f64], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
    }
    w.close().unwrap();
    let open = |bytes| parquet::ParquetSource::open_bytes(bytes, "m").unwrap();
    let source = open(bytes.clone());
    assert_eq!((source.field_range("whole"), source.field_range("real")), (Some((10.0, 50.0)), Some((10.0, 50.0))));
    // The second group's bounds, swapped where the footer holds them.
    let len = u32::from_le_bytes(bytes[bytes.len() - 8..bytes.len() - 4].try_into().unwrap()) as usize;
    let footer = bytes.len() - 8 - len;
    for (a, b) in [(40i64.to_le_bytes(), 50i64.to_le_bytes()), (40f64.to_le_bytes(), 50f64.to_le_bytes())] {
        for at in footer..bytes.len() - 8 {
            if bytes[at..at + 8] == a {
                bytes[at..at + 8].copy_from_slice(&b);
            } else if bytes[at..at + 8] == b {
                bytes[at..at + 8].copy_from_slice(&a);
            }
        }
    }
    let md = ::parquet::file::metadata::ParquetMetaDataReader::new().parse_and_finish(&bytes::Bytes::from(bytes.clone())).unwrap();
    let Some(Statistics::Int64(st)) = md.row_group(1).column(1).statistics() else { panic!() };
    assert_eq!((st.min_opt(), st.max_opt()), (Some(&50), Some(&40)));
    let source = open(bytes);
    assert_eq!((source.field_range("whole"), source.field_range("real")), (None, None));
}

/// The spatial index, loaded after the rows in Hilbert order, holds one entry with the box of
/// each feature that has a place (none for one without), and the same layer gives the same index
/// nodes each time.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_index_holds_each_placed_feature_and_repeats() {
    let folder = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("scatter", GeometryType::Point, vec![]);
    let mut seed = 12345u64;
    let mut next = move || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as f64 / f64::from(1u32 << 31)
    };
    let mut places = Vec::new();
    for _ in 0..3000 {
        let c = Coord::new(next() * 360.0 - 180.0, next() * 170.0 - 85.0);
        places.push(c);
        ds.push(Some(Geometry::Point(c)), vec![]);
    }
    ds.push(None, vec![]);
    let mut nodes = Vec::new();
    for name in ["a.gpkg", "b.gpkg"] {
        let path = folder.path().join(name);
        gpkg::write(&ds, &path).unwrap();
        let c = rusqlite::Connection::open(&path).unwrap();
        let mut st = c.prepare("SELECT id, minx, maxx, miny, maxy FROM rtree_scatter_geom ORDER BY id").unwrap();
        let rows: Vec<(i64, [f64; 4])> =
            st.query_map([], |r| Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?]))).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(rows.len(), places.len(), "one entry for each feature with a place");
        for ((id, [x0, x1, y0, y1]), p) in rows.iter().zip(&places) {
            let sane = (*x0 as f32 as f64 - p.x).abs() < 1e-4 && (*x1 as f32 as f64 - p.x).abs() < 1e-4;
            assert!(sane && (*y0 as f32 as f64 - p.y).abs() < 1e-4 && (*y1 as f32 as f64 - p.y).abs() < 1e-4, "box of {id}");
        }
        let nodes_of: Vec<(i64, Vec<u8>)> = c
            .prepare("SELECT nodeno, data FROM rtree_scatter_geom_node ORDER BY nodeno")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        nodes.push(nodes_of);
        let triggers: i64 = c
            .query_row("SELECT count(*) FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'rtree_scatter_geom_%'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(triggers, 7, "the index's triggers exist when the write ends");
    }
    assert_eq!(nodes[0], nodes[1], "the same layer builds the same index");
}

/// The spatial index of a GeoPackage lists exactly the features with a place, for a layer with
/// none, one of only null and empty geometries, a table added to a file that has another, and one
/// replaced there (and a point layer that holds multipoints).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_index_lists_only_features_with_a_place() {
    use crate::io::{GpkgMode, GpkgTable};
    let folder = tempfile::tempdir().unwrap();
    let indexed = |path: &Path, table: &str| -> Vec<i64> {
        let c = rusqlite::Connection::open(path).unwrap();
        let mut st = c.prepare(&format!("SELECT id FROM rtree_{table}_geom ORDER BY id")).unwrap();
        st.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    let layer = |name: &str, geoms: Vec<Option<Geometry>>| {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
        for g in geoms {
            ds.push(g, vec![]);
        }
        ds
    };
    let at = |x: f64| Some(Geometry::Point(Coord::new(x, -x)));
    for (name, geoms, want) in [
        ("empty", vec![], vec![]),
        ("none", vec![None, None], vec![]),
        ("empty_multi", vec![None, Some(Geometry::MultiPoint(vec![]))], vec![]),
        ("some", vec![at(3.0), None, at(1.0), Some(Geometry::MultiPoint(vec![])), at(2.0)], vec![1, 3, 5]),
        (
            "multi",
            vec![at(3.0), None, Some(Geometry::MultiPoint(vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)])), at(2.0)],
            vec![1, 3, 4],
        ),
    ] {
        let path = folder.path().join(format!("{name}.gpkg"));
        gpkg::write(&layer(name, geoms), &path).unwrap();
        assert_eq!(indexed(&path, name), want, "{name}");
    }
    // A table added to a file that has another, then replaced by one with fewer features.
    let path = folder.path().join("two.gpkg");
    let to = |mode, name: &str| GpkgTable { mode, name: Some(name.into()) };
    gpkg::write(&layer("first", vec![at(5.0), at(4.0)]), &path).unwrap();
    gpkg::write_table_in(&layer("x", vec![at(9.0), None, at(8.0), at(7.0)]), &path, Crs::LonLat, &to(GpkgMode::AddTable, "second"))
        .unwrap();
    assert_eq!((indexed(&path, "first"), indexed(&path, "second")), (vec![1, 2], vec![1, 3, 4]));
    gpkg::write_table_in(&layer("x", vec![None, at(6.0)]), &path, Crs::LonLat, &to(GpkgMode::ReplaceTable, "second")).unwrap();
    assert_eq!((indexed(&path, "first"), indexed(&path, "second")), (vec![1, 2], vec![2]));
}

/// A new GeoPackage whose rows 16 KiB pages hold in much less space (rows of about 2 KiB) is
/// made with them, and any other with SQLite's own 4 KiB, whether the layer is written whole or
/// streamed. A table added to a file leaves its pages as they were.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_pages_follow_the_row_size() {
    use crate::io::{GpkgMode, GpkgTable};
    let folder = tempfile::tempdir().unwrap();
    // 400 rings of about 16 bytes a place, each with as many places as `places` says.
    let rings = |places: &dyn Fn(u32) -> u32| {
        let mut ds = Dataset::new("rings", GeometryType::Polygon, vec![]);
        for i in 0..400u32 {
            let vertices = places(i);
            let ring = (0..=vertices).map(|k| Coord::new(f64::from(i), f64::from(k % vertices) / 1000.0)).collect();
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        }
        ds
    };
    let mut notes = Dataset::new("notes", GeometryType::None, vec![Field::new("note", FieldType::Text)]);
    for _ in 0..400 {
        notes.push(None, vec![Value::Text("n".repeat(2100))]);
    }
    let page_size =
        |path: &Path| -> i64 { rusqlite::Connection::open(path).unwrap().query_row("PRAGMA page_size", [], |r| r.get(0)).unwrap() };
    for (name, ds, size) in [
        ("small", rings(&|_| 8), 4096),
        ("middling", rings(&|_| 128), 16384),
        ("large", rings(&|_| 400), 4096),
        // Three rows in ten just over half a wide page, which would hold one apiece.
        ("mixed", rings(&|i| if i % 10 < 3 { 520 } else { 8 }), 4096),
        ("text", notes, 16384),
        ("empty", Dataset::new("none", GeometryType::Polygon, vec![]), 4096),
    ] {
        let (whole, streamed) = (folder.path().join(format!("{name}.gpkg")), folder.path().join(format!("{name}-streamed.gpkg")));
        gpkg::write(&ds, &whole).unwrap();
        let mut feed = |put: &mut dyn FnMut(&[crate::Feature]) -> crate::Result<()>| ds.features.chunks(300).try_for_each(&mut *put);
        gpkg::write_features_in(&ds.name, ds.geometry_type, &ds.fields, &streamed, &Crs::LonLat.into(), &GpkgTable::default(), &mut feed)
            .unwrap();
        for path in [&whole, &streamed] {
            assert_eq!(page_size(path), size, "{name}");
            // An attribute table isn't a layer this reader opens.
            if ds.geometry_type != GeometryType::None {
                let source = gpkg::GpkgSource::open(path, None).unwrap();
                assert_eq!(crate::source::materialize(&source).unwrap().0.features, ds.features, "{name}");
            }
        }
    }
    let path = folder.path().join("small.gpkg");
    let target = GpkgTable { mode: GpkgMode::AddTable, name: Some("added".into()) };
    gpkg::write_table_in(&rings(&|_| 128), &path, Crs::LonLat, &target).unwrap();
    assert_eq!(page_size(&path), 4096, "an existing file keeps its pages");
}

/// A streamed export loads the spatial index in several runs once it holds enough boxes: every
/// feature with a place is still indexed with its box, and the same layer builds the same index.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_streamed_geopackage_loads_its_index_in_runs() {
    let folder = tempfile::tempdir().unwrap();
    let mut ds = Dataset::new("runs", GeometryType::Point, vec![]);
    for i in 0..2500 {
        let (x, y) = (f64::from((i * 7919) % 360) - 180.0, f64::from((i * 104_729) % 170) - 85.0);
        ds.push((i % 10 != 0).then(|| Geometry::Point(Coord::new(x, y))), vec![]);
    }
    let mut files = Vec::new();
    for name in ["a.gpkg", "b.gpkg"] {
        let path = folder.path().join(name);
        let mut feed = |put: &mut dyn FnMut(&[crate::Feature]) -> crate::Result<()>| ds.features.chunks(400).try_for_each(&mut *put);
        gpkg::write_features_in("runs", GeometryType::Point, &[], &path, &Crs::LonLat.into(), &crate::io::GpkgTable::default(), &mut feed)
            .unwrap();
        files.push(path);
    }
    let read = |path: &Path| -> (Vec<(i64, [f64; 4])>, Vec<(i64, Vec<u8>)>) {
        let c = rusqlite::Connection::open(path).unwrap();
        let rows = c
            .prepare("SELECT id, minx, maxx, miny, maxy FROM rtree_runs_geom ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?])))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        let nodes = c
            .prepare("SELECT nodeno, data FROM rtree_runs_geom_node ORDER BY nodeno")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        (rows, nodes)
    };
    let (rows, nodes) = read(&files[0]);
    let placed: Vec<i64> = (1..=2500).filter(|i| (i - 1) % 10 != 0).collect();
    assert_eq!(rows.iter().map(|r| r.0).collect::<Vec<_>>(), placed, "one entry for each feature with a place");
    assert_eq!(nodes, read(&files[1]).1, "the same layer builds the same index");
}

/// The plain table of #3539: a code, a rate, a name, a flag, a day and a moment, with no geometry.
fn plain_parquet_table(rows: i64) -> Dataset {
    let fields = vec![
        Field::new("code", FieldType::Integer),
        Field::new("rate", FieldType::Double),
        Field::new("name", FieldType::Text),
        Field::new("open", FieldType::Boolean),
        Field::new("day", FieldType::Date),
        Field::new("at", FieldType::DateTime),
    ];
    let mut ds = Dataset::new("srag", crate::GeometryType::None, fields);
    for i in 0..rows {
        let attrs = vec![
            Value::Int(3_106_200 + i),
            Value::Float(0.5 * i as f64),
            Value::Text(format!("m{i}")),
            Value::Bool(i % 2 == 0),
            Value::Date(crate::Date::from_days(20_727 + i).unwrap()),
            Value::DateTime(crate::DateTime::local(1_790_856_000_000_000 + i * 1_000_000).unwrap()),
        ];
        ds.features.push_row(crate::Feature::new(i as u64 + 1, None, attrs));
    }
    ds
}

/// A Parquet file with no geometry column opens as a standalone table: no geometry, every
/// column with its type and every row (#3539).
#[test]
fn parquet_without_a_geometry_column_opens_as_a_table() {
    let ds = plain_parquet_table(5);
    let bytes = parquet::write(&ds).unwrap();
    let src = open_bytes("srag.parquet", bytes, None).unwrap();
    assert_eq!(src.info().geometry_type, crate::GeometryType::None);
    assert_eq!(src.info().fields, ds.fields);
    assert_eq!(src.info().count, Some(5));
    let (table, _) = materialize(src.as_ref()).unwrap();
    assert_eq!(table.geometry_type, crate::GeometryType::None);
    assert_eq!(table.fields, ds.fields);
    let rows: Vec<&Vec<Value>> = table.features.iter().map(|f| &f.attrs).collect();
    assert_eq!(rows, ds.features.iter().map(|f| &f.attrs).collect::<Vec<_>>());
    assert!(table.features.iter().all(|f| f.geometry.is_none()));
}

/// A file whose GeoParquet metadata names a geometry column it hasn't still fails as it did, and a
/// GeoParquet still opens as a layer (#3539).
#[test]
fn parquet_naming_a_missing_geometry_column_still_fails() {
    use ::parquet::data_type::Int64Type;
    use ::parquet::file::metadata::KeyValue;
    use ::parquet::file::{properties::WriterProperties, writer::SerializedFileWriter};
    let schema = ::parquet::schema::parser::parse_message_type("message m { REQUIRED INT64 code; }").unwrap();
    let geo = r#"{"version":"1.1.0","primary_column":"geom","columns":{"geom":{"encoding":"WKB"}}}"#;
    let props = WriterProperties::builder().set_key_value_metadata(Some(vec![KeyValue::new("geo".into(), geo.to_string())])).build();
    let mut bytes = Vec::new();
    let mut w = SerializedFileWriter::new(&mut bytes, Arc::new(schema), Arc::new(props)).unwrap();
    let mut rg = w.next_row_group().unwrap();
    let mut col = rg.next_column().unwrap().unwrap();
    col.typed::<Int64Type>().write_batch(&[1, 2], None, None).unwrap();
    col.close().unwrap();
    rg.close().unwrap();
    w.close().unwrap();
    let error = open_bytes("named.parquet", bytes, None).err().expect("a missing named geometry column is an error").to_string();
    assert!(error.contains("no column 'geom'"), "{error}");

    let mut points = Dataset::new("pts", crate::GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    points.features.push_row(crate::Feature::new(1, Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(7)]));
    let src = open_bytes("pts.parquet", parquet::write(&points).unwrap(), None).unwrap();
    assert_eq!((src.info().format, src.info().geometry_type), ("GeoParquet", crate::GeometryType::Point));
    let batch = src.read(&Request::all()).unwrap();
    assert_eq!(batch.features[0].attrs, [Value::Int(7)]);
    assert!(batch.features[0].geometry.is_some());
}

/// A read of some fields leaves the others unread and gives no geometry, and gives their values
/// for the rows a whole read gives, in its order, leaving out and counting the same unreadable
/// rows. Places out of order or past the fields are read whole instead.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geopackage_reads_some_fields_alone() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("grid.gpkg");
    write_gpkg(&path, true);
    // Two rows a whole read can't read: a geometry that isn't a GeoPackage one, and a point
    // that isn't a number.
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute("UPDATE \"grid \"\"q\"\"\" SET geom = X'00' WHERE fid = 3", []).unwrap();
    let mut nan = b"GP\x00\x01".to_vec();
    nan.extend_from_slice(&3857i32.to_le_bytes());
    nan.extend(wkb::encode(&Geometry::Point(Coord::new(f64::NAN, 0.0))));
    c.execute("UPDATE \"grid \"\"q\"\"\" SET geom = ?1 WHERE fid = 7", [nan]).unwrap();
    drop(c);
    let src = open_path(&path, None).unwrap();
    let (whole, whole_report) = materialize(src.as_ref()).unwrap();
    assert_eq!(whole_report.skipped, 2);
    let names: Vec<&str> = src.info().fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["name", "value", "ok"]);
    let (some, report) = materialize_fields(src.as_ref(), &[0, 2]).unwrap().unwrap();
    let kept: Vec<&str> = some.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(kept, ["name", "ok"]);
    assert_eq!(report.skipped, 2);
    assert_eq!(some.features.len(), points().len() - 2);
    assert_eq!(some.features.len(), whole.features.len());
    for r in 0..some.features.len() {
        assert!(some.features.geometry(r).is_none());
        assert_eq!((some.value(r, 0), some.value(r, 1)), (whole.value(r, 0), whole.value(r, 2)));
    }
    assert!(materialize_fields(src.as_ref(), &[2, 0]).is_none());
    assert!(materialize_fields(src.as_ref(), &[3]).is_none());
}

/// A GeoParquet read of some fields reads only their columns besides the geometry, as the
/// GeoPackage's does: their values for the rows a whole read gives, in its order, leaving out and
/// counting the same unreadable rows, with no geometry. Places out of order or past the fields are
/// read whole instead.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geoparquet_reads_some_fields_alone() {
    use arrow_array::{BinaryArray, Int64Array, RecordBatch, StringArray};
    use arrow_schema::{DataType, Field as AField, Schema};
    let pts = points();
    // Two rows a whole read can't read: a geometry that isn't WKB, and a point that isn't a number.
    let wkbs: Vec<Vec<u8>> = pts
        .iter()
        .enumerate()
        .map(|(i, (c, ..))| match i {
            2 => vec![0],
            6 => wkb::encode(&Geometry::Point(Coord::new(f64::NAN, 0.0))),
            _ => wkb::encode(&Geometry::Point(*c)),
        })
        .collect();
    let schema = Arc::new(Schema::new(vec![
        AField::new("name", DataType::Utf8, false),
        AField::new("geometry", DataType::Binary, false),
        AField::new("value", DataType::Int64, false),
        AField::new("note", DataType::Utf8, true),
    ]));
    let cols: Vec<arrow_array::ArrayRef> = vec![
        Arc::new(StringArray::from(pts.iter().map(|p| p.1.clone()).collect::<Vec<_>>())),
        Arc::new(BinaryArray::from(wkbs.iter().map(|w| w.as_slice()).collect::<Vec<_>>())),
        Arc::new(Int64Array::from(pts.iter().map(|p| p.2).collect::<Vec<_>>())),
        Arc::new(StringArray::from(pts.iter().map(|p| (p.2 % 3 != 0).then(|| format!("n{}", p.2))).collect::<Vec<_>>())),
    ];
    let geo = r#"{"version":"1.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Point"]}}}"#;
    let props = ::parquet::file::properties::WriterProperties::builder()
        .set_max_row_group_row_count(Some(50))
        .set_key_value_metadata(Some(vec![::parquet::file::metadata::KeyValue::new("geo".to_string(), geo.to_string())]))
        .build();
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("grid.parquet");
    let mut w = ::parquet::arrow::ArrowWriter::try_new(std::fs::File::create(&path).unwrap(), schema.clone(), Some(props)).unwrap();
    w.write(&RecordBatch::try_new(schema, cols).unwrap()).unwrap();
    w.close().unwrap();

    let src = open_path(&path, None).unwrap();
    let (whole, whole_report) = materialize(src.as_ref()).unwrap();
    assert_eq!(whole_report.skipped, 2);
    let names: Vec<&str> = src.info().fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["name", "value", "note"]);
    let (some, report) = materialize_fields(src.as_ref(), &[0, 2]).unwrap().unwrap();
    let kept: Vec<&str> = some.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(kept, ["name", "note"]);
    assert_eq!(report.skipped, 2);
    assert_eq!(report.messages, whole_report.messages);
    assert_eq!(some.features.len(), pts.len() - 2);
    assert_eq!(some.features.len(), whole.features.len());
    for r in 0..some.features.len() {
        assert!(some.features.geometry(r).is_none());
        assert_eq!(some.features.row(r).map(|f| f.id()), whole.features.row(r).map(|f| f.id()));
        assert_eq!((some.value(r, 0), some.value(r, 1)), (whole.value(r, 0), whole.value(r, 2)));
    }
    assert!(materialize_fields(src.as_ref(), &[2, 0]).is_none());
    assert!(materialize_fields(src.as_ref(), &[3]).is_none());
}

/// Which error a failed Clip area read gives when the whole read tried after it fails too.
#[test]
fn a_failed_area_read_keeps_the_error_that_says_why() {
    let info = SourceInfo {
        name: "big".into(),
        format: "Test",
        geometry_type: GeometryType::None,
        fields: vec![],
        extent: Extent::EMPTY,
        count: None,
        crs: "EPSG:4326".into(),
        indexed: false,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let refused = || DataError::Format(whole_read_refusal(&info, 1 << 20, None));
    let over = || DataError::Format(format!("big: {AREA_OVER_BUDGET}; use a smaller clip area"));
    let text = |e: DataError| e.to_string();
    // Both refused for the budget: the area's error, and where the budget is changed.
    let both = text(area_or_whole(over(), refused()));
    assert!(both.starts_with("big: the requested area") && both.contains(", or change the read budget in"), "{both}");
    // The area refused for something else (a row group's limit): its error, naming no setting.
    let other = text(area_or_whole(DataError::Format("big: row group 0 is too large".into()), refused()));
    assert_eq!(other, "big: row group 0 is too large");
    // The whole read failing otherwise: its own error, and Cancel stays Cancel.
    let damaged = text(area_or_whole(over(), DataError::Format("big: damaged file".into())));
    assert_eq!(damaged, "big: damaged file");
    assert!(matches!(area_or_whole(over(), DataError::Cancelled), DataError::Cancelled));
}

/// An area read a piece at a time ([`visit_extent`]) gives the same features in the same order,
/// and says the same, as the area read whole ([`materialize_extent`]): from GeoParquet written in
/// several row groups and from an indexed GeoPackage, each in several pieces.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_area_read_in_pieces_matches_the_area_read_whole() {
    let fields = vec![Field::new("n", FieldType::Integer), Field::new("day", FieldType::Date)];
    let mut ds = Dataset::new("lines", GeometryType::Polyline, fields);
    for i in 0..1_200i64 {
        let (x, y) = ((i % 40) as f64, (i / 40) as f64);
        // Some without a place, which an area read keeps.
        let line = (i % 97 != 0).then(|| Geometry::Line(vec![vec![Coord::new(x, y), Coord::new(x + 0.5, y + 0.5)]]));
        ds.push_next(line, vec![Value::Int(i), Value::Null]);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lines.gpkg");
    gpkg::write(&ds, &path).unwrap();
    // Dates that aren't dates, said once for the whole read. The index is built; its triggers call
    // a function plain SQLite lacks, so they go before the update.
    let c = rusqlite::Connection::open(&path).unwrap();
    let triggers: Vec<String> = c
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'lines'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<std::result::Result<_, _>>()
        .unwrap();
    for t in triggers {
        c.execute(&format!("DROP TRIGGER \"{t}\""), []).unwrap();
    }
    assert_eq!(c.execute("UPDATE lines SET day = 'not a date' WHERE fid IN (215, 700)", []).unwrap(), 2);
    drop(c);
    let rows: Vec<Feature> = ds.features.rows().map(|r| r.to_feature()).collect();
    let (bytes, _, _) = parquet::write_features(ds.geometry_type, &ds.fields, Crs::LonLat.into(), Vec::new(), &mut |add| {
        rows.chunks(150).try_for_each(&mut *add)
    })
    .unwrap();
    let sources: [Arc<dyn FeatureSource>; 2] =
        [Arc::from(open_path(&path, None).unwrap()), Arc::from(open_bytes("lines.parquet", bytes, None).unwrap())];
    // Over 1,000 of the rows, so the GeoPackage fetches them in several goes.
    let req = Request { extent: Some(Extent::new(2.0, 2.0, 38.0, 29.0)), ..Request::all() };
    for src in sources {
        let name = src.info().name.clone();
        let (whole, report) = materialize_extent(&src, &req).unwrap();
        let mut pieces = Vec::new();
        let said = visit_extent(&src, &req, 1, &mut |piece| {
            pieces.push(piece);
            Ok(())
        })
        .unwrap();
        assert!(pieces.len() > 2, "{name}: {} pieces", pieces.len());
        let read: Vec<Feature> = pieces.iter().flat_map(|p| p.features.rows().map(|r| r.to_feature())).collect();
        assert_eq!(read, whole.features.rows().map(|r| r.to_feature()).collect::<Vec<_>>(), "{name}");
        assert!(read.len() > 300 && read.iter().any(|f| f.geometry.is_none()), "{name}: {}", read.len());
        assert_eq!(said, report, "{name}");
        for p in &pieces {
            assert_eq!(
                (&p.name, p.geometry_type, &p.fields, p.crs, p.coord_crs()),
                (&whole.name, whole.geometry_type, &whole.fields, whole.crs, whole.coord_crs())
            );
        }
    }
}

/// An area read in pieces that thinned what it matched (past the feature limit) is refused, as
/// the area read whole refuses it, rather than giving its visitor part of the area.
#[test]
fn an_area_read_in_pieces_refuses_a_thinned_read() {
    struct Thinned(SourceInfo);
    impl FeatureSource for Thinned {
        fn info(&self) -> &SourceInfo {
            &self.0
        }

        fn read(&self, _: &Request) -> Result<Batch> {
            Err(DataError::Format("whole read reached".into()))
        }

        fn visit_complete_extent(&self, _: &Request, _: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Option<Result<Batch>> {
            let piece = vec![Feature::new(1, Some(Geometry::Point(Coord::new(1.0, 1.0))), vec![])];
            Some(visit(piece).map(|()| Batch { complete: false, ..Batch::default() }))
        }
    }
    let info = SourceInfo {
        name: "thinned".into(),
        format: "Test",
        geometry_type: GeometryType::Point,
        fields: vec![],
        extent: Extent::new(0.0, 0.0, 2.0, 2.0),
        count: None,
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let src: Arc<dyn FeatureSource> = Arc::new(Thinned(info));
    let req = Request { extent: Some(Extent::new(0.0, 0.0, 2.0, 2.0)), ..Request::all() };
    let error = visit_extent(&src, &req, 1, &mut |_| Ok(())).unwrap_err().to_string();
    assert!(error.contains("feature read limit"), "{error}");
}

/// A Point layer with no attribute fields has zero heap bytes per feature; the piece threshold
/// still counts its row slots in both GeoPackage and GeoParquet, and progress stays below 100%
/// while every piece (including the last) is being visited.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_area_read_in_pieces_emits_fieldless_points_and_holds_progress_through_last_piece() {
    use std::sync::atomic::Ordering;

    let mut ds = Dataset::new("pts", GeometryType::Point, vec![]);
    for i in 0..1_500i64 {
        let (x, y) = ((i % 50) as f64, (i / 50) as f64);
        ds.push_next(Some(Geometry::Point(Coord::new(x, y))), vec![]);
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pts.gpkg");
    gpkg::write(&ds, &path).unwrap();
    let rows: Vec<Feature> = ds.features.rows().map(|r| r.to_feature()).collect();
    let (bytes, _, _) = parquet::write_features(ds.geometry_type, &ds.fields, Crs::LonLat.into(), Vec::new(), &mut |add| {
        rows.chunks(300).try_for_each(&mut *add)
    })
    .unwrap();
    let sources: [Arc<dyn FeatureSource>; 2] =
        [Arc::from(open_path(&path, None).unwrap()), Arc::from(open_bytes("pts.parquet", bytes, None).unwrap())];
    let req = Request { extent: Some(Extent::new(-1.0, -1.0, 51.0, 31.0)), ..Request::all() };
    for src in sources {
        let name = src.info().name.clone();
        let probe = Arc::new(crate::progress::tests::Counted::default());
        let _guard = crate::progress::install(Some(probe.clone()));
        let mut pieces = 0usize;
        let mut kept = 0usize;
        let mut seen_during_visit = Vec::new();
        visit_extent(&src, &req, 1, &mut |piece| {
            pieces += 1;
            kept += piece.features.len();
            let done = probe.done.load(Ordering::Relaxed);
            let total = probe.total.load(Ordering::Relaxed);
            seen_during_visit.push((done, total));
            assert!(total > 0 && done < total, "{name} piece {pieces}: progress reached {done}/{total} before visit finished");
            Ok(())
        })
        .unwrap();
        assert!(pieces >= 3, "{name}: expected >= 3 pieces for fieldless points, got {pieces}");
        assert_eq!(kept, 1_500, "{name}");
        assert_eq!(
            probe.done.load(Ordering::Relaxed),
            probe.total.load(Ordering::Relaxed),
            "{name}: progress must reach 100% after final visit"
        );
        assert!(seen_during_visit.last().is_some_and(|&(d, t)| d < t), "{name}: {seen_during_visit:?}");
    }
}

/// A source that says, or doesn't, that its polygons lie on the left of their rings (#1354).
struct Sided(Box<dyn FeatureSource>, bool);
impl FeatureSource for Sided {
    fn info(&self) -> &SourceInfo {
        self.0.info()
    }
    fn read(&self, req: &Request) -> Result<Batch> {
        self.0.read(req)
    }
    fn polygon_on_left(&self) -> bool {
        self.1
    }
}

/// An area filter measures a loop around a pole by the side its source says is inside: a westward
/// loop along 80° N is everything south of it where the source says its polygons lie on the left
/// of their rings, and the Arctic cap otherwise (#1354).
#[test]
fn an_area_filter_reads_a_loop_by_the_side_its_source_says() {
    let mut ds = Dataset::new("caps", GeometryType::Polygon, vec![]);
    let ring: Vec<Coord> = (0..12).map(|i| Coord::new(-30.0 * f64::from(i), 80.0)).chain([Coord::new(0.0, 80.0)]).collect();
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    let bytes = fgb::write(&ds).unwrap();
    for (left, kept) in [(true, true), (false, false)] {
        let src = Sided(open_bytes("caps.fgb", bytes.clone(), None).unwrap(), left);
        let feature = src.read(&Request::all()).unwrap().features.remove(0);
        let filter = AreaQuery::compile(&src, "$area > 1e14").unwrap();
        assert_eq!(filter.matches(&feature), kept, "polygon_on_left: {left}");
        assert_eq!(filter.refusal(), None);
    }
}

/// An area read admitted on its estimate holds no more than that once its rows are columns: a
/// budget of just the estimate takes it, the geometry copied into buffers reserved at its size.
#[test]
fn an_area_read_within_its_estimate_holds_no_more() {
    struct Source(SourceInfo);
    impl FeatureSource for Source {
        fn info(&self) -> &SourceInfo {
            &self.0
        }

        fn read(&self, _: &Request) -> Result<Batch> {
            Err(DataError::Format("not read".into()))
        }
    }
    let src = Source(SourceInfo {
        name: "lines".into(),
        format: "Test",
        geometry_type: GeometryType::Polyline,
        fields: vec![Field::new("n", FieldType::Integer)],
        extent: Extent::EMPTY,
        count: None,
        crs: "EPSG:4326".into(),
        indexed: false,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    });
    let line = |i: usize, n: usize| Geometry::Line(vec![(0..n).map(|j| Coord::new(j as f64, i as f64)).collect()]);
    let features: Vec<Feature> = (0..6_000usize)
        .map(|i| {
            let shape = match i % 4 {
                0 => None,
                // Heights on some rows only, so the rest of their part is padded.
                1 if i > 3_000 => {
                    let z = (0..5).map(|j| j as f64).collect();
                    Some(crate::Shape::with_zm(line(i, 5), crate::Zm::new(Some(z), None).unwrap()).unwrap())
                }
                // One row kept whole.
                2 if i == 10 => Some(crate::Shape::flat(line(i, 1 << 16))),
                _ => Some(crate::Shape::flat(line(i, 2 + i % 7))),
            };
            Feature::with_shape(i as u64 + 1, shape, vec![Value::Int(i as i64)])
        })
        .collect();
    let budget = chunk_memory::features_bytes(&features).max(crate::Features::held_bytes_for_rows(&features)) as u64;
    let batch = Batch { matched: features.len() as u64, complete: true, features, ..Batch::default() };
    let (ds, _) = finish_extent(&src, batch, budget, "box").unwrap();
    assert_eq!(ds.features.len(), 6_000);
    assert!(ds.features.held_bytes() as u64 <= budget, "{} over {budget}", ds.features.held_bytes());
}
