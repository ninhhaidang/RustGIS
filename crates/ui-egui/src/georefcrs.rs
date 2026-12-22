//! The coordinate system of the Georeference control points (#5159): which system a map draws in, how rows typed in
//! one system are brought to another, and how a click on the map is written in it.

use rustgis_engine::data::raster::Crs;
use rustgis_engine::geom::Coord;
use rustgis_engine::map::Projection;

/// The Georeference table: whether each point is used, and its column, row, x and y as typed.
pub(crate) type Rows = Vec<(bool, [String; 4])>;

/// The system the points are given in until the user picks one: the map's own when an EPSG code names it, else
/// WGS 84 (`pointsCrs` takes EPSG codes only). `earth` is whether the map is of the Earth.
pub(crate) fn map_default(projection: &Projection, earth: bool) -> Crs {
    if !earth {
        return Crs::LonLat;
    }
    match projection {
        Projection::WebMercator => Crs::WebMercator,
        Projection::Custom(code) => {
            let code = code.trim();
            let digits = code.get(..5).filter(|p| p.eq_ignore_ascii_case("epsg:")).and_then(|_| code.get(5..));
            digits.and_then(|d| d.parse::<u32>().ok()).and_then(Crs::from_epsg).unwrap_or(Crs::LonLat)
        }
        // The globe and a local drawing have no flat system a click or a typed point could be in.
        Projection::Globe | Projection::Engineering => Crs::LonLat,
    }
}

/// Whether `crs` gives its coordinates in degrees (longitude, latitude).
pub(crate) fn is_degrees(crs: Crs) -> bool {
    crs.is_geographic()
}

/// `EPSG:n` for the system, as `pointsCrs` takes it.
pub(crate) fn code(crs: Crs) -> String {
    crs.code()
}

/// The system as text a command reads back as this very system: a code for an ordinary one, and for one built from a
/// definition that definition (its PROJ string has lost what its WKT says, and refuses a grid it names).
pub(crate) fn definition(crs: Crs) -> String {
    crs.definition_or_code()
}

/// The system an «Other EPSG» box holds: a code such as `32613` or `EPSG:32613` of a system the engine knows.
pub(crate) fn parse_other(text: &str) -> Result<Crs, String> {
    let t = text.trim();
    let digits = t.get(..5).filter(|p| p.eq_ignore_ascii_case("epsg:")).and_then(|_| t.get(5..)).unwrap_or(t);
    let known = (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse::<u32>().ok())
        .flatten()
        .and_then(Crs::from_epsg);
    known.ok_or_else(|| crate::i18n::fmt("'{t}' isn't an EPSG code this program knows", &[("t", t)]))
}

/// What a refused conversion names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// A cell (0 to 3) that isn't a number, or is blank beside the number it pairs with.
    Number(usize),
    /// A place the new system can't hold.
    Place,
    /// A system no transformer can be built for.
    System,
}

/// Web Mercator's own latitude limit: the transformer clamps beyond it, which would put a place somewhere else.
const MERCATOR_LAT: f64 = 85.051_128_779_806_6;

/// The place `at` (longitude, latitude) in `crs`, or `None` where it can't hold it, rather than put it elsewhere.
fn place_in(crs: Crs, target: &rustgis_engine::data::raster::Transformer, at: Coord) -> Option<Coord> {
    if crs == Crs::WebMercator && at.y.abs() > MERCATOR_LAT {
        return None;
    }
    target.from_lonlat(at).filter(|c| c.x.is_finite() && c.y.is_finite())
}

fn written(crs: Crs, v: f64) -> String {
    if is_degrees(crs) { format!("{v:.7}") } else { format!("{v:.3}") }
}

pub(crate) fn number(cell: &str) -> Option<f64> {
    cell.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

/// `rows` with their coordinates brought from `from` to `to`: a pair of blank cells stays blank; a cell that isn't
/// a number, or a place `to` can't hold, refuses the whole conversion, naming the point (from 1) and what is wrong.
pub(crate) fn convert_rows(rows: &Rows, from: Crs, to: Crs) -> Result<Rows, (usize, Refused)> {
    if from == to {
        return Ok(rows.clone());
    }
    let place = |n: usize| (n, Refused::Place);
    let (source, target) = (from.transformer().map_err(|_| (0, Refused::System))?, to.transformer().map_err(|_| (0, Refused::System))?);
    let mut out = Rows::with_capacity(rows.len());
    for (i, (on, cells)) in rows.iter().enumerate() {
        let n = i + 1;
        let mut cells = cells.clone();
        if !(cells[2].trim().is_empty() && cells[3].trim().is_empty()) {
            let x = number(&cells[2]).ok_or((n, Refused::Number(2)))?;
            let y = number(&cells[3]).ok_or((n, Refused::Number(3)))?;
            let lonlat = source.to_lonlat(Coord::new(x, y)).ok_or_else(|| place(n))?;
            let at = place_in(to, &target, lonlat).ok_or_else(|| place(n))?;
            (cells[2], cells[3]) = (written(to, at.x), written(to, at.y));
        }
        out.push((*on, cells));
    }
    Ok(out)
}

/// A click on the map, at `at` in longitude and latitude, as the x and y cells of a row in `crs`, or `None` where
/// that system can't hold the place.
pub(crate) fn click_cells(crs: Crs, at: Coord) -> Option<[String; 2]> {
    if !(at.x.is_finite() && at.y.is_finite()) {
        return None;
    }
    let out = if crs == Crs::LonLat { at } else { place_in(crs, &crs.transformer().ok()?, at)? };
    Some([written(crs, out.x), written(crs, out.y)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: [&str; 4]) -> (bool, [String; 4]) {
        (true, cells.map(String::from))
    }

    /// #5159 decision 1: every projection the map can have has a default.
    #[test]
    fn the_default_follows_the_maps_projection() {
        use Projection::*;
        let same = |p: Projection, earth: bool, want: Crs| assert_eq!(map_default(&p, earth), want, "{p:?}");
        same(WebMercator, true, Crs::WebMercator);
        same(Custom("EPSG:32613".into()), true, Crs::Epsg(32613));
        same(Custom("EPSG:4326".into()), true, Crs::LonLat);
        // No EPSG code to give: a preset, an ESRI code, a local view, an unknown or malformed one.
        same(Custom("robinson".into()), true, Crs::LonLat);
        same(Custom("ESRI:102033".into()), true, Crs::LonLat);
        same(Custom("local:10,20".into()), true, Crs::LonLat);
        same(Custom("EPSG:99999999".into()), true, Crs::LonLat);
        same(Custom("nonsense".into()), true, Crs::LonLat);
        same(Globe, true, Crs::LonLat);
        same(Engineering, true, Crs::LonLat);
        // A map of another body has no Earth system.
        same(WebMercator, false, Crs::LonLat);
        same(Custom("EPSG:32613".into()), false, Crs::LonLat);
    }

    /// #5159 decision 2: the headings and the code follow the system.
    #[test]
    fn degrees_are_lon_lat_and_the_rest_x_y() {
        assert!(is_degrees(Crs::LonLat) && !is_degrees(Crs::WebMercator) && !is_degrees(Crs::Epsg(32613)));
        // Another geographic system (NAD83) is degrees too: seven decimals, and its own datum's numbers.
        assert!(is_degrees(Crs::Epsg(4269)));
        let [x, _] = click_cells(Crs::Epsg(4269), Coord::new(-100.0, 40.0)).unwrap();
        assert_eq!(x.split('.').nth(1).map(str::len), Some(7), "{x}");
        assert_eq!(code(Crs::LonLat), "EPSG:4326");
        assert_eq!(code(Crs::WebMercator), "EPSG:3857");
        assert_eq!(code(Crs::Epsg(32613)), "EPSG:32613");
    }

    /// #5159 decision 1: what the «Other EPSG» box takes.
    #[test]
    fn the_other_box_takes_epsg_codes_the_engine_knows() {
        assert_eq!(parse_other("32613"), Ok(Crs::Epsg(32613)));
        assert_eq!(parse_other(" EPSG:32613 "), Ok(Crs::Epsg(32613)));
        assert_eq!(parse_other("epsg:4326"), Ok(Crs::LonLat));
        assert_eq!(parse_other("3857"), Ok(Crs::WebMercator));
        for bad in ["", " ", "EPSG:", "abc", "EPSG:99999999", "0", "-3", "+proj=utm +zone=13", "ENGINEERING", "32613.5", "99999"] {
            assert!(parse_other(bad).is_err(), "{bad:?}");
        }
    }

    /// #5159 decision 3: converting the rows between systems.
    #[test]
    fn rows_are_brought_to_the_new_system_or_left_alone() {
        // Madrid's Puerta del Sol, in degrees and in Web Mercator (x = R·λ, y = R·ln tan(π/4 + φ/2), R = 6378137).
        let degrees =
            vec![row(["1", "2", "-3.7038", "40.4168"]), row(["3", "4", "", ""]), (false, ["5", "6", "-3.7", "40.4"].map(String::from))];
        let metres = convert_rows(&degrees, Crs::LonLat, Crs::WebMercator).unwrap();
        let x: f64 = metres[0].1[2].parse().unwrap();
        let y: f64 = metres[0].1[3].parse().unwrap();
        assert!((x - -412_305.13).abs() < 0.01 && (y - 4_926_696.67).abs() < 0.01, "{x} {y}");
        // The pixel cells, the switch and a blank pair are as they were; a point left out is converted too.
        assert_eq!(metres[0].1[..2], ["1", "2"].map(String::from));
        assert_eq!(metres[1].1, ["3", "4", "", ""].map(String::from));
        assert!(!metres[2].0 && metres[2].1[2] != "-3.7");
        // And back, to the thousandth of a metre's worth of degrees.
        let back = convert_rows(&metres, Crs::WebMercator, Crs::LonLat).unwrap();
        let lon: f64 = back[0].1[2].parse().unwrap();
        assert!((lon - -3.7038).abs() < 1e-6, "{lon}");
        // Same system: nothing moves.
        assert_eq!(convert_rows(&degrees, Crs::LonLat, Crs::LonLat).unwrap(), degrees);
        // A cell that isn't a number, or one blank beside a number, refuses all and names the point and cell.
        for (cells, at) in [
            (["1", "2", "x", "40"], (1, Refused::Number(2))),
            (["1", "2", "-3", ""], (1, Refused::Number(3))),
            (["1", "2", "nan", "4"], (1, Refused::Number(2))),
            (["1", "2", "-3", "inf"], (1, Refused::Number(3))),
        ] {
            let rows = vec![row(cells)];
            assert_eq!(convert_rows(&rows, Crs::LonLat, Crs::WebMercator), Err(at), "{cells:?}");
        }
        let two = vec![row(["1", "2", "-3.7", "40.4"]), row(["1", "2", "-3.7", "q"])];
        assert_eq!(convert_rows(&two, Crs::LonLat, Crs::WebMercator), Err((2, Refused::Number(3))));
        // A place the new system can't hold (beyond Web Mercator's latitude) refuses all, naming the point.
        let pole = vec![row(["1", "2", "0", "89.9"])];
        assert_eq!(convert_rows(&pole, Crs::LonLat, Crs::WebMercator), Err((1, Refused::Place)));
        // No rows.
        assert_eq!(convert_rows(&Vec::new(), Crs::LonLat, Crs::WebMercator), Ok(Vec::new()));
    }

    /// #5159 decision 2: a click is written in the system, as degrees with seven decimals and as metres with three.
    #[test]
    fn a_click_is_written_in_the_points_system() {
        let sol = Coord::new(-3.7038, 40.4168);
        assert_eq!(click_cells(Crs::LonLat, sol), Some(["-3.7038000".into(), "40.4168000".into()]));
        let [x, y] = click_cells(Crs::WebMercator, sol).unwrap();
        assert!(x.split('.').nth(1).is_some_and(|d| d.len() == 3) && y.split('.').nth(1).is_some_and(|d| d.len() == 3), "{x} {y}");
        assert!((x.parse::<f64>().unwrap() - -412_305.13).abs() < 0.01);
        // A place the system can't hold, and a click that isn't a place.
        assert_eq!(click_cells(Crs::WebMercator, Coord::new(0.0, 89.9)), None);
        assert_eq!(click_cells(Crs::LonLat, Coord::new(f64::NAN, 1.0)), None);
    }
}
