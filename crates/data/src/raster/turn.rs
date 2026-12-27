//! Turning a scan over the map (#5932): a scan laid over a longitude/latitude box is turned about the box's centre, as seen on
//! the Web Mercator map, and made again as a north-up grid over the bounding box of the turned box.

use super::{Band, BandStats, DataError, GeoTransform, Orientation, Raster, Result, ScanExif, filled, from_stored, to_stored};
use crate::loss::{LossCode, Note};
use rustgis_geom::{Coord, MAX_LAT, lonlat_to_merc, merc_to_lonlat};

/// The output size, in pixels, from which the rows of a turn are made on several threads.
const PARALLEL_FROM: usize = 1 << 18;

impl Raster {
    /// For a scan made by [`Raster::turn_scan`]: the size, in pixels, of the scan it was turned from (JPEG orientation applied).
    pub fn turned_from(&self) -> Option<(u32, u32)> {
        self.turned_from
    }

    /// This scan (a raster with no coordinates, laid over `bbox` = west, south, east, north in degrees) turned `turn` degrees
    /// clockwise on the Web Mercator map about the centre of its box: the pixels made again on a north-up grid over the
    /// bounding box of the turned box, bilinear where its four neighbours hold values and nearest where one doesn't, empty
    /// (NaN) outside the turned box. Its pixels are placed by the box and not by its own transform, so a scan laid over
    /// another box turns the same. At most `max` samples (all bands), coarser if the grid would hold more.
    ///
    /// The scan is the picture the map draws unturned (columns even in longitude and rows even in latitude, as
    /// [`Raster::place`] lays them), turned on the screen. Looks at Cancel between rows.
    pub fn turn_scan(&self, bbox: [f64; 4], turn: f64, max: usize) -> Result<Raster> {
        self.turn_scan_on(bbox, turn, max, None)
    }

    /// [`Raster::turn_scan`] on `threads` threads (`None`: as many as the size and the setting call for): the same picture on any count.
    fn turn_scan_on(&self, bbox: [f64; 4], turn: f64, max: usize, threads: Option<usize>) -> Result<Raster> {
        let [west, south, east, north] = bbox;
        if self.georeferenced {
            return Err(DataError::Format("only a raster with no coordinates can be turned".into()));
        }
        if self.overview.is_some() {
            return Err(DataError::Format(
                "a picture too large to read whole (read at reduced size) can't be turned: crop the file first".into(),
            ));
        }
        if !turn.is_finite() {
            return Err(DataError::Format("the turn is a number of degrees".into()));
        }
        let in_map = |v: f64, limit: f64| v.is_finite() && v.abs() <= limit;
        if !(in_map(west, 720.0) && in_map(east, 720.0) && in_map(south, MAX_LAT) && in_map(north, MAX_LAT) && west < east && south < north)
        {
            return Err(DataError::Format("the box is [west, south, east, north], within the map's latitudes".into()));
        }
        let bands = self.bands.len();
        let (w, h) = (self.width as usize, self.height as usize);
        if bands == 0 || w == 0 || h == 0 || self.bands.iter().any(|b| b.data.len() != w * h) {
            return Err(DataError::Format("the scan has no pixels to turn".into()));
        }
        // Web Mercator metres, the plane the turn is made in.
        let (sw, ne) = (lonlat_to_merc(Coord::new(west, south)), lonlat_to_merc(Coord::new(east, north)));
        let (width_m, height_m) = (ne.x - sw.x, ne.y - sw.y);
        let (cx, cy) = ((sw.x + ne.x) / 2.0, (sw.y + ne.y) / 2.0);
        // A turn of a whole round (and of 360° more) is the same turn.
        let (sin, cos) = (turn.rem_euclid(360.0)).to_radians().sin_cos();
        // The turned box's corners as offsets from the centre, clockwise: (dx, dy) goes to (dx cos + dy sin, -dx sin + dy cos).
        let (hw, hh) = (width_m / 2.0, height_m / 2.0);
        let (half_x, half_y) = ((hw * cos).abs() + (hh * sin).abs(), (hw * sin).abs() + (hh * cos).abs());
        // The output's pixels as large on the map as the scan's, coarser to fit `max`.
        // The finer of the scan's two spacings (they differ for a box whose shape isn't the picture's), so no detail is lost.
        // The output grid is longitude/latitude (a scan's stand-in transform): its box is the turned box's bounds.
        let (min, max_corner) = (Coord::new(cx - half_x, cy - half_y), Coord::new(cx + half_x, cy + half_y));
        let (lo, hi) = (merc_to_lonlat(min), merc_to_lonlat(max_corner));
        // Past the map's latitudes the grid's rows would all be one clamped row: say so rather than draw them.
        if !(hi.y <= MAX_LAT && lo.y >= -MAX_LAT) {
            return Err(DataError::Format(
                "turned, the scan would pass the map's latitudes: move it toward the equator or turn it less".into(),
            ));
        }
        let cell0 = (width_m / w as f64).min(height_m / h as f64);
        let mut cell = cell0;
        // The grid's rows are even in latitude, and a degree of latitude is longer on the map toward the poles (by 1/cos): the rows
        // are counted for the tallest one, at the highest latitude, so it is no taller than a cell. A turn of 0 or 180° only moves
        // the scan's own rows, which are even in latitude too, so they are counted as they were.
        let per_lat = if sin.abs() < 1e-9 {
            (2.0 * half_y) / (hi.y - lo.y)
        } else {
            width_m / (east - west) / lo.y.abs().max(hi.y.abs()).to_radians().cos()
        };
        let size = |cell: f64| ((2.0 * half_x / cell).ceil().max(1.0), ((hi.y - lo.y) * per_lat / cell).ceil().max(1.0));
        let (mut ow, mut oh) = size(cell);
        for _ in 0..64 {
            if ow * oh * bands as f64 <= max as f64 && ow <= f64::from(u32::MAX) && oh <= f64::from(u32::MAX) {
                break;
            }
            // At least 1% coarser each step, so a size rounded up past the limit still shrinks.
            cell *= ((ow * oh * bands as f64) / (max.max(1) as f64)).sqrt().max(1.01);
            (ow, oh) = size(cell);
        }
        if !(cell.is_finite() && ow * oh * bands as f64 <= max as f64) {
            return Err(DataError::Format(format!("{w} × {h} pixels turned is too large to make here")));
        }
        let (ow, oh) = (ow as usize, oh as usize);
        let (dlon, dlat) = ((hi.x - lo.x) / ow as f64, (hi.y - lo.y) / oh as f64);
        if !(dlon.is_finite() && dlat.is_finite() && dlon > 0.0 && dlat > 0.0) {
            return Err(DataError::Format("the scan's location couldn't be worked out".into()));
        }
        let mut out: Vec<Vec<f32>> = (0..bands).map(|_| filled(ow, oh, f32::NAN)).collect::<Result<_>>()?;
        // One step for each row made, on any thread: the status bar counts them.
        crate::progress::begin(oh);
        let (fw, fh) = (w as f64, h as f64);
        // Values of a colour table, or of a band that names its classes, are codes, not amounts: the nearest pixel's own, as the project's warp takes for one.
        let blend = !matches!(self.color, super::ColorHint::Palette(_));
        // A cell with no value: NaN, or the raster's no-data number.
        // (Compared as the f32 it is stored as, as `Raster::is_valid` does.)
        let empty = |v: f32| !self.is_valid(v);
        // Web Mercator x depends on the column alone: each column's is worked out once, not for every pixel.
        let xs: Vec<f64> = (0..ow).map(|col| lonlat_to_merc(Coord::new(lo.x + (col as f64 + 0.5) * dlon, hi.y)).x - cx).collect();
        // Rows are independent and each cell is worked out on its own, so any split of the rows gives the same picture.
        let fill = |row0: usize, slices: &mut [&mut [f32]]| -> Result<()> {
            for local in 0..slices.first().map_or(0, |s| s.len() / ow) {
                crate::progress::step(1)?;
                let row = row0 + local;
                // The row's northing: the grid is even in latitude, not in metres.
                let lat = hi.y - (row as f64 + 0.5) * dlat;
                let y = lonlat_to_merc(Coord::new(lo.x, lat)).y - cy;
                for (col, &x) in xs.iter().enumerate() {
                    // Back through the turn (counter-clockwise), then to the scan's columns (even in metres, as longitude is) and
                    // rows (even in latitude: how the unturned scan is laid and drawn).
                    let (u, v) = (x * cos - y * sin, x * sin + y * cos);
                    let lat_there = merc_to_lonlat(Coord::new(cx, cy + v)).y;
                    let (c, r) = ((u + hw) / width_m * fw, (north - lat_there) / (north - south) * fh);
                    if !(0.0..fw).contains(&c) || !(0.0..fh).contains(&r) {
                        continue;
                    }
                    for (slice, band) in slices.iter_mut().zip(self.bands.iter()) {
                        if let Some(slot) = slice.get_mut(local * ow + col) {
                            *slot = sample(&band.data, w, h, c, r, blend && band.classes.is_empty(), empty);
                        }
                    }
                }
            }
            Ok(())
        };
        // One thread below a size where starting more costs more than it saves, and in the browser (`threads::max` is 1 there).
        let threads = threads.unwrap_or_else(|| if ow * oh < PARALLEL_FROM { 1 } else { crate::threads::for_items(oh) }).clamp(1, oh);
        let rows_per = oh.div_ceil(threads);
        let mut blocks: Vec<(usize, Vec<&mut [f32]>)> = Vec::new();
        let mut pieces: Vec<_> = out.iter_mut().map(|band| band.chunks_mut(rows_per * ow)).collect();
        loop {
            let slices: Vec<&mut [f32]> = pieces.iter_mut().filter_map(Iterator::next).collect();
            if slices.is_empty() {
                break;
            }
            blocks.push((blocks.len() * rows_per, slices));
        }
        let queue = std::sync::Mutex::new(blocks);
        let failed: std::sync::Mutex<Option<DataError>> = std::sync::Mutex::new(None);
        let work = || {
            loop {
                let Some((row0, mut slices)) = queue.lock().ok().and_then(|mut q| q.pop()) else { return };
                if let Err(e) = fill(row0, &mut slices) {
                    if let Ok(mut first) = failed.lock() {
                        first.get_or_insert(e);
                    }
                    return;
                }
            }
        };
        let probe = crate::progress::current();
        std::thread::scope(|scope| {
            // A thread the system refuses costs speed, not the turn: this thread works the same queue.
            for _ in 1..threads {
                let probe = probe.clone();
                let work = &work;
                let _ = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let _installed = crate::progress::install(probe);
                    work();
                });
            }
            work();
        });
        if let Some(e) = failed.into_inner().ok().flatten() {
            return Err(e);
        }
        let mut turned = self.clone();
        // The samples are the new ones: the source band's own are not copied to be thrown away.
        let (alpha, opaque) = (self.color.alpha(out.len()), super::alpha_max(&self.data_type));
        let stats: Vec<BandStats> = out
            .iter()
            .enumerate()
            .map(|(i, data)| {
                let alpha = alpha.as_ref().filter(|(_, colour)| colour.contains(&i)).and_then(|(a, _)| out.get(*a));
                BandStats::of_band(data, |v| self.is_valid(v), alpha.map(Vec::as_slice), opaque, None)
            })
            .collect();
        turned.bands = out
            .into_iter()
            .zip(self.bands.iter().zip(stats))
            .map(|(data, (band, stats))| Band {
                data,
                name: band.name.clone(),
                rgb_channel: band.rgb_channel,
                stats,
                classes: band.classes.clone(),
                wavelength: band.wavelength,
            })
            .collect();
        if cell > cell0 * (1.0 + 1e-9) {
            turned.lost.push(Note::loss(
                LossCode::ApproximatedScanTurn,
                format!(
                    "turned, the {w} × {h} scan was made as {ow} × {oh} pixels, each {:.0}% wider than the scan's, to stay within this computer's limit for one raster",
                    (cell / cell0 - 1.0) * 100.0
                ),
            ));
        }
        turned.width = ow as u32;
        turned.height = oh as u32;
        turned.transform = GeoTransform { origin_x: lo.x, origin_y: hi.y, pixel_width: dlon, pixel_height: -dlat };
        // Its pixels are on the map's grid, not in a file's order: where a click is in the file is worked out from the scan's size.
        turned.scan_orientation = None;
        turned.turned_from = Some((self.width, self.height));
        let extent = turned.compute_extent();
        if !turned.transform.is_valid() || extent.is_empty() {
            return Err(DataError::Format("the scan's location couldn't be worked out".into()));
        }
        turned.extent = extent;
        Ok(turned)
    }
}

/// Where `at` goes when the box `bbox` is turned `turn` degrees clockwise about its centre on the Web Mercator map (#5932).
pub fn turned_point(bbox: [f64; 4], turn: f64, at: Coord) -> Option<Coord> {
    about_centre(bbox, turn, at, 1.0)
}

/// The place `at` was before the box `bbox` was turned `turn` degrees: the way back of [`turned_point`].
pub fn unturned_point(bbox: [f64; 4], turn: f64, at: Coord) -> Option<Coord> {
    about_centre(bbox, turn, at, -1.0)
}

fn about_centre(bbox: [f64; 4], turn: f64, at: Coord, way: f64) -> Option<Coord> {
    let [west, south, east, north] = bbox;
    if !(bbox.iter().all(|v| v.is_finite()) && turn.is_finite() && at.x.is_finite() && at.y.is_finite())
        || south.abs() > MAX_LAT
        || north.abs() > MAX_LAT
    {
        return None;
    }
    let (sw, ne) = (lonlat_to_merc(Coord::new(west, south)), lonlat_to_merc(Coord::new(east, north)));
    let (cx, cy) = ((sw.x + ne.x) / 2.0, (sw.y + ne.y) / 2.0);
    let m = lonlat_to_merc(at);
    let (sin, cos) = (way * turn.rem_euclid(360.0).to_radians()).sin_cos();
    let (dx, dy) = (m.x - cx, m.y - cy);
    // Clockwise on a map with north up: (dx, dy) goes to (dx cos + dy sin, -dx sin + dy cos).
    let out = merc_to_lonlat(Coord::new(cx + dx * cos + dy * sin, cy - dx * sin + dy * cos));
    (out.x.is_finite() && out.y.is_finite()).then_some(out)
}

impl Raster {
    /// For a scan made by [`Raster::turn_scan`] from the box `bbox` and the angle `turn`, with the JPEG orientation `exif` its
    /// layer keeps: the column and row, in the file's pixels as control points are given, of a place on the map, or `None`
    /// where the turned picture holds no pixel of the scan (outside the turned box, or the scan wasn't turned).
    pub fn turned_file_position(&self, bbox: [f64; 4], turn: f64, exif: Option<ScanExif>, at: Coord) -> Option<(f64, f64)> {
        let (w, h) = self.turned_from?;
        let [west, south, east, north] = bbox;
        let before = unturned_point(bbox, turn, at)?;
        let (fx, fy) = ((before.x - west) / (east - west), (north - before.y) / (north - south));
        if !((0.0..1.0).contains(&fx) && (0.0..1.0).contains(&fy)) {
            return None;
        }
        let orientation = exif.and_then(|e| Orientation::from_exif(e.orientation)).unwrap_or(Orientation::NoTransforms);
        Some(to_stored(orientation, f64::from(w), f64::from(h), fx * f64::from(w), fy * f64::from(h)))
    }

    /// The way back of [`Raster::turned_file_position`]: where, on the map, the scan's pixel position (`col`, `row`, in the
    /// file's pixels) is drawn on the turned picture.
    pub fn turned_place_of(&self, bbox: [f64; 4], turn: f64, exif: Option<ScanExif>, col: f64, row: f64) -> Option<Coord> {
        let (w, h) = self.turned_from?;
        let [west, south, east, north] = bbox;
        let orientation = exif.and_then(|e| Orientation::from_exif(e.orientation)).unwrap_or(Orientation::NoTransforms);
        let (c, r) = from_stored(orientation, f64::from(w), f64::from(h), col, row);
        let before = Coord::new(west + c / f64::from(w) * (east - west), north - r / f64::from(h) * (north - south));
        turned_point(bbox, turn, before)
    }
}

/// The value at the image position (`c`, `r`), in columns and rows from the top-left corner: bilinear between the four pixel
/// centres around it, the nearest pixel's own where one of them is empty (NaN), empty where the nearest is.
fn sample(data: &[f32], w: usize, h: usize, c: f64, r: f64, blend: bool, empty: impl Fn(f32) -> bool) -> f32 {
    let at = |col: usize, row: usize| data.get(row * w + col).copied().unwrap_or(f32::NAN);
    let (nearest_col, nearest_row) = ((c as usize).min(w - 1), (r as usize).min(h - 1));
    let own = at(nearest_col, nearest_row);
    if empty(own) {
        return f32::NAN;
    }
    if !blend {
        return own;
    }
    // The pixel centres are at +0.5: the four around (c, r) start at the centre before it.
    let (fc, fr) = (c - 0.5, r - 0.5);
    let (c0, r0) = (fc.floor().max(0.0), fr.floor().max(0.0));
    let (c0, r0) = (c0 as usize, r0 as usize);
    let (c1, r1) = ((c0 + 1).min(w - 1), (r0 + 1).min(h - 1));
    let (tc, tr) = ((fc - c0 as f64).clamp(0.0, 1.0) as f32, (fr - r0 as f64).clamp(0.0, 1.0) as f32);
    let (a, b, d, e) = (at(c0, r0), at(c1, r0), at(c0, r1), at(c1, r1));
    if [a, b, d, e].iter().any(|v| empty(*v)) {
        return own;
    }
    (a * (1.0 - tc) + b * tc) * (1.0 - tr) + (d * (1.0 - tc) + e * tc) * tr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::{ColorHint, Crs, GeoTransform};
    use rustgis_geom::{Coord, lonlat_to_merc, merc_to_lonlat};

    const BOX: [f64; 4] = [10.0, 50.0, 14.0, 52.0];
    const MAX: usize = 4_000_000;

    /// A 40 × 20 scan with no coordinates, laid over [`BOX`]: band 0 holds each pixel's column and band 1 its row.
    fn scan() -> Raster {
        let (w, h) = (40_usize, 20_usize);
        let cols: Vec<f32> = (0..w * h).map(|i| (i % w) as f32).collect();
        let rows: Vec<f32> = (0..w * h).map(|i| (i / w) as f32).collect();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
        let mut r = Raster::new("page", 40, 20, vec![cols, rows], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        r.georeferenced = false;
        r.place(BOX).unwrap();
        r
    }

    fn at(r: &Raster, band: usize, col: u32, row: u32) -> f32 {
        r.bands[band].data[row as usize * r.width as usize + col as usize]
    }

    /// The bounding box, in degrees, of `bbox` turned `turn` degrees clockwise about its centre on the Web Mercator map, worked
    /// out here from the corners.
    fn turned_bounds(bbox: [f64; 4], turn: f64) -> [f64; 4] {
        let (sw, ne) = (lonlat_to_merc(Coord::new(bbox[0], bbox[1])), lonlat_to_merc(Coord::new(bbox[2], bbox[3])));
        let (cx, cy) = ((sw.x + ne.x) / 2.0, (sw.y + ne.y) / 2.0);
        let (sin, cos) = turn.to_radians().sin_cos();
        let corners = [(sw.x, sw.y), (ne.x, sw.y), (ne.x, ne.y), (sw.x, ne.y)].map(|(x, y)| {
            let (dx, dy) = (x - cx, y - cy);
            (cx + dx * cos + dy * sin, cy - dx * sin + dy * cos)
        });
        let xs = corners.map(|c| c.0);
        let ys = corners.map(|c| c.1);
        let (min_x, max_x) = (xs.iter().copied().fold(f64::MAX, f64::min), xs.iter().copied().fold(f64::MIN, f64::max));
        let (min_y, max_y) = (ys.iter().copied().fold(f64::MAX, f64::min), ys.iter().copied().fold(f64::MIN, f64::max));
        let (a, b) = (merc_to_lonlat(Coord::new(min_x, min_y)), merc_to_lonlat(Coord::new(max_x, max_y)));
        [a.x, a.y, b.x, b.y]
    }

    /// #5932: the turned scan lies over the bounding box of the turned box, as seen on the map.
    #[test]
    fn a_turned_scan_covers_the_bounding_box_of_the_turned_box() {
        for turn in [30.0, 90.0, -20.0, 200.0] {
            let out = scan().turn_scan(BOX, turn, MAX).unwrap();
            let e = out.extent();
            let want = turned_bounds(BOX, turn);
            let got = [e.min_x, e.min_y, e.max_x, e.max_y];
            assert!(got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9), "{turn}°: {got:?} against {want:?}");
            assert!(!out.georeferenced, "{turn}°: still a scan");
            assert_eq!(out.bands.len(), 2);
        }
    }

    /// #5932: a quarter turn clockwise takes each corner of the scan to the next one: the top left to the top right, and so on.
    #[test]
    fn a_quarter_turn_takes_each_corner_to_the_next() {
        let out = scan().turn_scan(BOX, 90.0, MAX).unwrap();
        let (last_col, last_row) = (out.width - 1, out.height - 1);
        let corner = |col: u32, row: u32| (at(&out, 0, col, row), at(&out, 1, col, row));
        let near = |got: (f32, f32), want: (f32, f32)| (got.0 - want.0).abs() < 2.5 && (got.1 - want.1).abs() < 2.5;
        assert!(near(corner(0, 0), (0.0, 19.0)), "top left takes the scan's bottom left: {:?}", corner(0, 0));
        assert!(near(corner(last_col, 0), (0.0, 0.0)), "top right takes the scan's top left: {:?}", corner(last_col, 0));
        assert!(near(corner(last_col, last_row), (39.0, 0.0)), "bottom right takes the scan's top right: {:?}", corner(last_col, last_row));
        assert!(near(corner(0, last_row), (39.0, 19.0)), "bottom left takes the scan's bottom right: {:?}", corner(0, last_row));
    }

    /// #5932: the scan's rows are spread evenly in latitude over its box, as `Raster::place` lays them and the map draws them
    /// unturned, so a turn of nothing is the picture drawn now: on a tall box the middle row is at the middle latitude, not the
    /// middle of the map's northings.
    #[test]
    fn the_rows_stay_even_in_latitude_as_the_unturned_scan_draws_them() {
        let tall = [10.0, 0.0, 14.0, 60.0];
        let mut s = scan();
        s.place(tall).unwrap();
        let out = s.turn_scan(tall, 0.0, MAX).unwrap();
        let e = out.extent();
        for row in [out.height / 4, out.height / 2, out.height * 3 / 4] {
            let lat = e.max_y - (f64::from(row) + 0.5) * (e.max_y - e.min_y) / f64::from(out.height);
            let want = ((tall[3] - lat) / (tall[3] - tall[1]) * 20.0 - 0.5) as f32;
            let got = at(&out, 1, out.width / 2, row);
            assert!((got - want).abs() < 0.8, "row {row} at {lat}°: {got} against {want}");
        }
    }

    /// #5932: a half turn keeps the rows even in latitude too (the scan's top row is at the bottom, the middle one in the middle).
    #[test]
    fn a_half_turn_keeps_the_rows_even_in_latitude() {
        let tall = [10.0, 0.0, 14.0, 60.0];
        let mut s = scan();
        s.place(tall).unwrap();
        let out = s.turn_scan(tall, 180.0, MAX).unwrap();
        let e = out.extent();
        for row in [out.height / 4, out.height / 2, out.height * 3 / 4] {
            let lat = e.max_y - (f64::from(row) + 0.5) * (e.max_y - e.min_y) / f64::from(out.height);
            // The point the half turn takes to `lat` is the mirror of it in Mercator, whose file row is read in latitude.
            let c = (lonlat_to_merc(Coord::new(12.0, tall[1])).y + lonlat_to_merc(Coord::new(12.0, tall[3])).y) / 2.0;
            let m = lonlat_to_merc(Coord::new(12.0, lat)).y;
            let before = merc_to_lonlat(Coord::new(0.0, 2.0 * c - m)).y;
            let want = ((tall[3] - before) / (tall[3] - tall[1]) * 20.0 - 0.5) as f32;
            let got = at(&out, 1, out.width / 2, row);
            assert!((got - want).abs() < 0.8, "row {row} at {lat}°: {got} against {want}");
        }
    }

    /// #5932: a turned picture made coarser to fit the limit says so with its loss code, and one made at the scan's own size
    /// says nothing.
    #[test]
    fn a_coarser_turn_says_so_and_a_full_size_one_does_not() {
        let said = |r: &Raster| r.lost.iter().filter(|n| n.loss == Some(LossCode::ApproximatedScanTurn)).count();
        assert_eq!(said(&scan().turn_scan(BOX, 30.0, MAX).unwrap()), 0, "at the scan's own size");
        let coarse = scan().turn_scan(BOX, 30.0, 600).unwrap();
        assert_eq!(said(&coarse), 1, "{:?}", coarse.lost.iter().map(|n| &n.text).collect::<Vec<_>>());
        assert!(coarse.width * coarse.height * 2 <= 600, "{}x{}", coarse.width, coarse.height);
    }

    /// #5932: the turn is the same picture on one thread and on several (every cell's bits), with the empty corners and all.
    #[test]
    fn the_turn_is_the_same_picture_on_any_number_of_threads() {
        let mut big = Raster::new(
            "page",
            700,
            400,
            vec![(0..700 * 400).map(|i| (i % 251) as f32).collect(), (0..700 * 400).map(|i| (i / 700) as f32).collect()],
            GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        big.georeferenced = false;
        big.place(BOX).unwrap();
        let bits = |r: &Raster| r.bands.iter().map(|b| b.data.iter().map(|v| v.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>();
        let one = big.turn_scan_on(BOX, 30.0, MAX * 4, Some(1)).unwrap();
        assert!(one.width as usize * one.height as usize >= PARALLEL_FROM, "big enough to be split on its own");
        for threads in [2, 3, 8, 1000] {
            let many = big.turn_scan_on(BOX, 30.0, MAX * 4, Some(threads)).unwrap();
            assert_eq!((many.width, many.height), (one.width, one.height), "{threads} threads");
            assert!(bits(&many) == bits(&one), "{threads} threads: not the same cells");
        }
        // As asked for by its own size and the setting, it is the same picture too.
        assert!(bits(&big.turn_scan(BOX, 30.0, MAX * 4).unwrap()) == bits(&one));
    }

    /// #5932: Cancel reaches a helper thread of the turn: the calling thread's own checks say "go on" (and wait for a helper to
    /// have asked), and only a helper says "stop", so the turn stops only if the helper holds the caller's probe.
    #[test]
    fn a_cancelled_turn_stops_on_a_helper_thread() {
        use std::sync::atomic::{AtomicBool, Ordering};
        struct OnlyHelpersStop {
            caller: std::thread::ThreadId,
            helper_asked: AtomicBool,
        }
        impl crate::progress::Probe for OnlyHelpersStop {
            fn cancelled(&self) -> bool {
                if std::thread::current().id() == self.caller {
                    // Not before a helper has asked (at most two seconds, so a helper that never does fails the test, not hangs it).
                    let end = std::time::Instant::now() + std::time::Duration::from_secs(2);
                    while !self.helper_asked.load(Ordering::SeqCst) && std::time::Instant::now() < end {
                        std::thread::yield_now();
                    }
                    false
                } else {
                    self.helper_asked.store(true, Ordering::SeqCst);
                    true
                }
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let probe = OnlyHelpersStop { caller: std::thread::current().id(), helper_asked: AtomicBool::new(false) };
        let _installed = crate::progress::install(Some(std::sync::Arc::new(probe)));
        assert!(matches!(scan().turn_scan_on(BOX, 30.0, MAX, Some(4)), Err(DataError::Cancelled)));
    }

    /// #5932: a scan stretched over a box much taller than wide keeps the finer of its two pixel spacings, so no detail is lost
    /// while the sample limit has room.
    #[test]
    fn a_stretched_scan_keeps_its_finer_spacing() {
        let tall = [10.0, 0.0, 14.0, 60.0];
        let mut s = scan();
        s.place(tall).unwrap();
        // 40 columns over 4°: the output has at least that many across, as the scan has.
        let out = s.turn_scan(tall, 1.0, MAX * 40).unwrap();
        assert!(out.width >= 40, "{} columns across for the scan's 40", out.width);
        assert!(out.lost.iter().all(|n| n.loss != Some(LossCode::ApproximatedScanTurn)), "nothing was made coarser");
    }

    /// #5932: rows are even in latitude, so near the pole a row is taller in metres than one at the equator; the output has rows
    /// enough that the tallest is no taller than the scan's own cell, or says it was made coarser.
    #[test]
    fn rows_are_no_taller_than_the_scans_cell_toward_the_pole() {
        let big = [0.0, 50.0, 30.0, 80.0];
        let mut s = scan();
        s.place(big).unwrap();
        let out = s.turn_scan(big, 90.0, MAX * 40).unwrap();
        assert!(out.lost.iter().all(|n| n.loss != Some(LossCode::ApproximatedScanTurn)), "nothing was made coarser");
        let (sw, ne) = (lonlat_to_merc(Coord::new(big[0], big[1])), lonlat_to_merc(Coord::new(big[2], big[3])));
        let cell0 = ((ne.x - sw.x) / 40.0).min((ne.y - sw.y) / 20.0);
        let t = &out.transform;
        let top = t.origin_y;
        let row_m = lonlat_to_merc(Coord::new(0.0, top)).y - lonlat_to_merc(Coord::new(0.0, top + t.pixel_height)).y;
        assert!(row_m <= cell0 * (1.0 + 1e-6), "the tallest row is {row_m:.0} m, the scan's cell {cell0:.0} m");
    }

    /// #5932: a turn counts its rows for the progress (a status bar shows how far it is), on any number of threads.
    #[test]
    fn a_turn_counts_its_rows() {
        use std::sync::atomic::Ordering;
        for threads in [1, 3] {
            let probe = std::sync::Arc::new(crate::progress::tests::Counted::default());
            let out = {
                let _installed = crate::progress::install(Some(probe.clone()));
                scan().turn_scan_on(BOX, 30.0, MAX, Some(threads)).unwrap()
            };
            let (done, total) = (probe.done.load(Ordering::Relaxed), probe.total.load(Ordering::Relaxed));
            assert_eq!((done, total), (u64::from(out.height), u64::from(out.height)), "{threads} threads");
        }
    }

    /// #5932: the smallest scans and boxes over the map's edges turn without a panic or an empty picture: one pixel, one row, a box
    /// across the antimeridian or out to the longitude limit.
    #[test]
    fn a_tiny_scan_and_a_box_at_the_edges_turn() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.1, pixel_height: -0.1 };
        for (w, h, bbox) in [
            (1_u32, 1_u32, BOX),
            (7, 1, BOX),
            (1, 7, BOX),
            (4, 4, [170.0, 10.0, 190.0, 20.0]),
            (4, 4, [700.0, 10.0, 720.0, 20.0]),
            (4, 4, [-720.0, -20.0, -700.0, -10.0]),
        ] {
            let n = (w * h) as usize;
            let mut r = Raster::new("page", w, h, vec![vec![1.0; n]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            r.georeferenced = false;
            r.place(bbox).unwrap();
            for turn in [0.0, 33.0, 90.0] {
                let out = r.turn_scan(bbox, turn, MAX).unwrap_or_else(|e| panic!("{w}x{h} {bbox:?} {turn}: {e}"));
                assert!(out.width >= 1 && out.height >= 1, "{w}x{h} {bbox:?} {turn}");
                assert!(out.bands[0].data.contains(&1.0), "{w}x{h} {bbox:?} {turn}: some pixel has its value");
            }
        }
    }

    /// #5932: a no-data number that doesn't fit an f32 (-9999.1) is compared as the f32 it is stored as.
    #[test]
    fn a_no_data_number_is_compared_at_the_stored_precision() {
        let mut s = scan();
        s.nodata = Some(-9999.1);
        let stored = -9999.1_f32;
        s.bands[0].data = (0..40 * 20).map(|i| if (i % 40) < 20 { stored } else { 100.0 }).collect();
        let out = s.turn_scan(BOX, 0.0, MAX).unwrap();
        let odd: Vec<f32> = out.bands[0].data.iter().copied().filter(|v| !(v.is_nan() || (*v - 100.0).abs() < 1e-3)).take(5).collect();
        assert!(odd.is_empty(), "no value between no-data and 100: {odd:?}");
    }

    /// #5932: the turned bands' statistics describe the turned cells (their count leaves out the empty ones).
    #[test]
    fn the_statistics_are_those_of_the_turned_cells() {
        let out = scan().turn_scan(BOX, 30.0, MAX).unwrap();
        for (i, band) in out.bands.iter().enumerate() {
            let valid = band.data.iter().filter(|v| v.is_finite()).count();
            assert_eq!(band.stats.count, valid, "band {i}");
        }
    }

    /// #5932: a box that turned would pass the map's latitudes is refused, not drawn as one repeated row.
    #[test]
    fn a_turn_past_the_maps_latitudes_is_refused() {
        let near_pole = [10.0, 80.0, 40.0, 85.0];
        let mut s = scan();
        s.place(near_pole).unwrap();
        assert!(s.turn_scan(near_pole, 0.0, MAX).is_ok());
        assert!(s.turn_scan(near_pole, 45.0, MAX).is_err());
    }

    /// #5932: the turned picture holds the size of the scan it was made from, and no JPEG orientation of its own.
    #[test]
    fn a_turned_scan_remembers_the_size_it_was_made_from() {
        let out = scan().turn_scan(BOX, 30.0, MAX).unwrap();
        assert_eq!(out.turned_from(), Some((40, 20)));
        assert_eq!(scan().turned_from(), None);
        assert!(!out.scan_exif(), "its pixels are not in a file's order");
    }

    /// #5932: a click on the turned picture is taken back to the file's pixel that is drawn there, and a pixel of the file is
    /// drawn where its place on the picture is: the position maps agree with the pixels `turn_scan` made.
    #[test]
    fn a_place_on_the_turned_picture_is_the_pixel_of_the_file_drawn_there() {
        for turn in [0.0, 30.0, 90.0, 200.0, -75.0] {
            let out = scan().turn_scan(BOX, turn, MAX).unwrap();
            let e = out.extent();
            let mut checked = 0;
            for (col, row) in [
                (out.width / 2, out.height / 2),
                (out.width / 3, out.height / 2),
                (out.width / 2, out.height / 3),
                (2 * out.width / 3, 2 * out.height / 3),
            ] {
                let (v_col, v_row) = (at(&out, 0, col, row), at(&out, 1, col, row));
                if v_col.is_nan() {
                    continue;
                }
                let place = Coord::new(
                    e.min_x + (f64::from(col) + 0.5) * (e.max_x - e.min_x) / f64::from(out.width),
                    e.max_y - (f64::from(row) + 0.5) * (e.max_y - e.min_y) / f64::from(out.height),
                );
                let (c, r) = out.turned_file_position(BOX, turn, None, place).unwrap();
                // Band 0 holds the column index and band 1 the row index: a pixel's centre is at index + 0.5.
                assert!(
                    (c - 0.5 - f64::from(v_col)).abs() < 1.2 && (r - 0.5 - f64::from(v_row)).abs() < 1.2,
                    "{turn}°: ({c}, {r}) against ({v_col}, {v_row})"
                );
                let back = out.turned_place_of(BOX, turn, None, c, r).unwrap();
                assert!((back.x - place.x).abs() < 1e-9 && (back.y - place.y).abs() < 1e-9, "{turn}°: {back:?} against {place:?}");
                checked += 1;
            }
            assert!(checked > 0, "{turn}°: a pixel of the scan was looked at");
        }
        // Outside the turned box, or a scan that wasn't turned, there is none.
        let out = scan().turn_scan(BOX, 45.0, MAX).unwrap();
        let e = out.extent();
        assert_eq!(out.turned_file_position(BOX, 45.0, None, Coord::new(e.min_x + 1e-6, e.max_y - 1e-6)), None, "the empty corner");
        assert_eq!(scan().turned_file_position(BOX, 45.0, None, Coord::new(12.0, 51.0)), None);
    }

    /// #5932: a JPEG's orientation is taken into account: the pixel position comes back in the file's order.
    #[test]
    fn the_file_position_follows_the_jpeg_orientation() {
        let exif: ScanExif = serde_json::from_str(r#"{"orientation": 6}"#).unwrap();
        let out = scan().turn_scan(BOX, 30.0, MAX).unwrap();
        let place = Coord::new(12.0, 51.0);
        let plain = out.turned_file_position(BOX, 30.0, None, place).unwrap();
        let turned = out.turned_file_position(BOX, 30.0, Some(exif), place).unwrap();
        // Orientation 6 (turned a quarter) stores the picture sideways: its file's column is the displayed row.
        assert!((turned.0 - plain.1).abs() < 1e-9 && (turned.1 - (40.0 - plain.0)).abs() < 1e-9, "{plain:?} {turned:?}");
        let back = out.turned_place_of(BOX, 30.0, Some(exif), turned.0, turned.1).unwrap();
        assert!((back.x - place.x).abs() < 1e-9 && (back.y - place.y).abs() < 1e-9, "{back:?}");
    }

    /// #5932: the values of a colour table are codes: a turn gives the nearest pixel's own, never a blend of two codes, and the
    /// raster's no-data number is empty as NaN is.
    #[test]
    fn a_colour_table_is_not_blended_and_no_data_is_empty() {
        let mut s = scan();
        s.color = ColorHint::Palette(vec![[0, 0, 0, 255]; 256]);
        // Alternate codes 2 and 200 by column: a blend would make values between them.
        s.bands[0].data = (0..40 * 20).map(|i| if (i % 40) % 2 == 0 { 2.0 } else { 200.0 }).collect();
        let out = s.turn_scan(BOX, 30.0, MAX).unwrap();
        assert!(out.bands[0].data.iter().all(|v| v.is_nan() || *v == 2.0 || *v == 200.0), "only the codes it had");
        // A band whose values name classes holds codes too: kept nearest, not blended, with no colour table.
        let mut s = scan();
        s.bands[0].classes = vec!["water".into(); 256];
        s.bands[0].data = (0..40 * 20).map(|i| if (i % 40) % 2 == 0 { 2.0 } else { 200.0 }).collect();
        let out = s.turn_scan(BOX, 30.0, MAX).unwrap();
        assert!(out.bands[0].data.iter().all(|v| v.is_nan() || *v == 2.0 || *v == 200.0), "only the classes it had");
        // A no-data number is not smeared into its neighbours: bilinear would make 50 next to the 100s.
        let mut s = scan();
        s.nodata = Some(0.0);
        s.bands[0].data = (0..40 * 20).map(|i| if (i % 40) < 20 { 0.0 } else { 100.0 }).collect();
        let out = s.turn_scan(BOX, 0.0, MAX).unwrap();
        let odd: Vec<f32> = out.bands[0].data.iter().copied().filter(|v| !(v.is_nan() || (*v - 100.0).abs() < 1e-3)).take(5).collect();
        assert!(odd.is_empty(), "no value between no-data and 100: {odd:?}");
    }

    /// #5932: the corners of the output the turned box leaves empty are empty, and its middle is the scan's.
    #[test]
    fn what_the_turned_box_leaves_out_is_empty_and_the_middle_is_the_scans() {
        let out = scan().turn_scan(BOX, 45.0, MAX).unwrap();
        for (col, row) in [(0, 0), (out.width - 1, 0), (0, out.height - 1), (out.width - 1, out.height - 1)] {
            assert!(at(&out, 0, col, row).is_nan() && at(&out, 1, col, row).is_nan(), "({col}, {row}) is outside the turned box");
        }
        let (mid_col, mid_row) = (at(&out, 0, out.width / 2, out.height / 2), at(&out, 1, out.width / 2, out.height / 2));
        assert!((mid_col - 20.0).abs() < 1.5 && (mid_row - 10.0).abs() < 1.5, "the centre of the scan: {mid_col}, {mid_row}");
    }

    /// #5932: turning is made from the scan and the box alone, so it gives the same each time and a turn of a whole round is none.
    #[test]
    fn a_turn_is_made_from_the_scan_and_the_box_alone() {
        let (a, b) = (scan().turn_scan(BOX, 30.0, MAX).unwrap(), scan().turn_scan(BOX, 30.0, MAX).unwrap());
        assert_eq!((a.width, a.height), (b.width, b.height));
        assert!(a.bands[0].data.iter().zip(&b.bands[0].data).all(|(x, y)| x.to_bits() == y.to_bits()), "the same pixels");
        let round = scan().turn_scan(BOX, 390.0, MAX).unwrap();
        let same = |x: &Raster, y: &Raster| {
            (x.width, x.height) == (y.width, y.height)
                && x.extent() == y.extent()
                && x.bands.iter().zip(&y.bands).all(|(p, q)| p.data.iter().zip(&q.data).all(|(u, v)| u.to_bits() == v.to_bits()))
        };
        assert!(same(&a, &round), "390° is 30°: the same extent and pixels");
        // Laid over another box, the scan turns the same way: its pixels are placed by the box given.
        let mut other = scan();
        other.place([0.0, 0.0, 1.0, 1.0]).unwrap();
        let c = other.turn_scan(BOX, 30.0, MAX).unwrap();
        assert!(same(&a, &c), "the same extent and pixels");
    }

    /// #5932: a grid that would hold more than `max` samples is made coarser, not refused.
    #[test]
    fn a_big_turn_is_made_coarser_not_refused() {
        let out = scan().turn_scan(BOX, 30.0, 400).unwrap();
        assert!(out.width as usize * out.height as usize * out.bands.len() <= 400, "{} x {}", out.width, out.height);
        assert!(out.width >= 1 && out.height >= 1);
    }

    /// #5932: what is no scan, no box or no angle is refused, with the scan as it was.
    #[test]
    fn a_turn_of_what_is_no_turn_is_refused() {
        let s = scan();
        assert!(s.turn_scan(BOX, 30.0, MAX).is_ok(), "the same call with a good angle is made");
        for turn in [f64::NAN, f64::INFINITY] {
            assert!(s.turn_scan(BOX, turn, MAX).is_err(), "{turn}");
        }
        for bad in [[14.0, 50.0, 10.0, 52.0], [10.0, 52.0, 14.0, 50.0], [10.0, 50.0, f64::NAN, 52.0], [10.0, -86.0, 14.0, 52.0]] {
            assert!(s.turn_scan(bad, 30.0, MAX).is_err(), "{bad:?}");
        }
        let mut grounded = scan();
        grounded.georeferenced = true;
        assert!(grounded.turn_scan(BOX, 30.0, MAX).is_err(), "a raster with coordinates of its own");
        let mut reduced = scan();
        reduced.overview = Some((400, 200));
        assert!(reduced.turn_scan(BOX, 30.0, MAX).is_err(), "a picture read reduced");
        assert!(s.turn_scan(BOX, 30.0, 0).is_err(), "no room at all");
    }
}
