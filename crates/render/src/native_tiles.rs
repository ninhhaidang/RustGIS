//! A WMS or WMTS layer on a map drawn in one of the systems its service offers it in (#769):
//! asked for in that system and drawn as the service gives it, not warped from Web Mercator. A
//! WMS layer is asked for in tiles of its own, 256 pixels a side, at the power of two of the map's
//! units per pixel at or below its detail (so they are kept and found again as the map moves); a WMTS
//! layer's tiles are its matrix's nearest the map's detail.

use std::sync::Arc;

use rustgis_data::ogc::warp::{Grid, Matrix, System, Warp};
use rustgis_data::raster::Transformer;
use rustgis_geom::Coord;
use rustgis_map::TileLayer;
use rustgis_map::projection::Flat;
use rustgis_tiles::cache::{self, Payload, State, Want};
use tiny_skia::{FillRule, FilterQuality, Paint, PathBuilder, Pattern, Pixmap, SpreadMode, Transform};

use crate::View;

/// Pixels a side of a WMS layer's own tiles.
const SIDE: u32 = 256;
/// Most pictures one view asks for: past that, coarser ones.
const MAX_PICTURES: usize = 400;
/// Coarser levels looked at for a picture still on its way.
const STAND_IN_LEVELS: u32 = 3;

/// How a layer is drawn in the map's system.
pub(crate) struct Native {
    /// The service's address with the placeholders for the system.
    base: String,
    how: How,
    transformer: Arc<Transformer>,
    /// The layer's area in the system, when its capabilities give it: nothing is asked past it.
    area: Option<[f64; 4]>,
}

enum How {
    Map(System),
    Tiles(Vec<Matrix>),
}

/// How a tile layer is drawn on a map in `epsg`: `None` when its service doesn't offer it in
/// that system (it is then warped from Web Mercator with the others).
pub(crate) fn of(t: &TileLayer, epsg: u16) -> Option<Arc<Native>> {
    if t.blend != rustgis_map::effects::Blend::Normal || !t.url.contains(rustgis_data::ogc::warp::MARK) {
        return None;
    }
    // Read once a layer's address and the map's system: the map draws them every frame.
    type Known = std::collections::HashMap<(String, u16), Option<Arc<Native>>>;
    static KNOWN: std::sync::OnceLock<std::sync::Mutex<Known>> = std::sync::OnceLock::new();
    let mut known = KNOWN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    let key = (t.url.clone(), epsg);
    if let Some(n) = known.get(&key) {
        return n.clone();
    }
    if known.len() >= 256 {
        known.clear();
    }
    let n = read(&t.url, epsg).map(Arc::new);
    known.insert(key, n.clone());
    n
}

/// How a layer's address `url` is drawn in `epsg`, read from its fragment.
fn read(url: &str, epsg: u16) -> Option<Native> {
    // The address names the map tile it is for once filled in; any will do to read it.
    let filled = url.replacen("{z}/{x}/{y}", "0/0/0", 1);
    let (base, _, w) = Warp::parse(&filled)?;
    let how = match &w.grid {
        Grid::Map { .. } => How::Map(w.system(epsg)?.clone()),
        Grid::Tiles(ms) if w.epsg == epsg => How::Tiles(ms.clone()),
        Grid::Tiles(_) => return None,
    };
    let base = match how {
        How::Map(_) => Warp::map_template(base),
        How::Tiles(_) => base.to_string(),
    };
    let transformer = rustgis_tiles::warp::transformer(epsg)?;
    // (Not for a layer over half the world or more: its box there needn't hold all of it.)
    let area =
        w.area.filter(|a| a[2] - a[0] < 180.0 && a[3] - a[1] < 90.0).and_then(|a| rustgis_data::ogc::warp::native_box(&transformer, a));
    Some(Native { base, how, transformer, area })
}

/// One picture to draw: its address, the area it shows (west, south, east, north in the
/// system), and where it is, from which the coarser ones that stand in for it while it is on
/// its way are worked out (only then).
struct Picture {
    url: String,
    area: [f64; 4],
    at: At,
}

/// Where a picture is: a WMS layer's own tile (its level, column and row), or a WMTS matrix's
/// (the matrix and the tile's middle).
enum At {
    Map { level: i32, col: i64, row: i64 },
    Tiles { matrix: usize, mid: (f64, f64) },
}

/// A WMS layer's own tile's area: `2^level` units a pixel, [`SIDE`] pixels a side.
fn map_area(level: i32, col: f64, row: f64) -> [f64; 4] {
    let s = 2f64.powi(level) * f64::from(SIDE);
    [col * s, row * s, (col + 1.0) * s, (row + 1.0) * s]
}

/// A matrix tile's area.
fn tile_area(m: &Matrix, c: u32, r: u32) -> [f64; 4] {
    let (tw, th) = (m.cell * f64::from(m.tile_w), m.cell * f64::from(m.tile_h));
    let x0 = m.left + f64::from(c) * tw;
    let y1 = m.top - f64::from(r) * th;
    [x0, y1 - th, x0 + tw, y1]
}

/// The tile of `m` at a point, if it has one there.
fn tile_at(m: &Matrix, x: f64, y: f64) -> Option<(u32, u32)> {
    let c = ((x - m.left) / (m.cell * f64::from(m.tile_w))).floor();
    let r = ((m.top - y) / (m.cell * f64::from(m.tile_h))).floor();
    (c >= 0.0 && r >= 0.0 && c < f64::from(m.cols) && r < f64::from(m.rows)).then_some((c as u32, r as u32))
}

fn tile_address(base: &str, m: &Matrix, c: u32, r: u32) -> String {
    let id = rustgis_data::ogc::warp::matrix_in_address(&m.id);
    base.replace("{nm}", &id).replace("{ncol}", &c.to_string()).replace("{nrow}", &r.to_string())
}

/// The coarser pictures that stand in for one on its way, nearest first, with their areas.
fn stand_ins(base: &str, how: &How, at: &At) -> Vec<(String, [f64; 4])> {
    match (how, at) {
        (How::Map(system), At::Map { level, col, row }) => (1..=STAND_IN_LEVELS as i32)
            .map(|up| {
                let d = 2f64.powi(up);
                let a = map_area(level + up, (*col as f64 / d).floor(), (*row as f64 / d).floor());
                (Warp::map_address(base, system, a, SIDE, SIDE), a)
            })
            .collect(),
        (How::Tiles(ms), At::Tiles { matrix, mid }) => (1..=STAND_IN_LEVELS as usize)
            .filter_map(|up| {
                let p = ms.get(matrix.checked_sub(up)?)?;
                let (pc, pr) = tile_at(p, mid.0, mid.1)?;
                Some((tile_address(base, p, pc, pr), tile_area(p, pc, pr)))
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// What drawing a layer in the map's system found.
#[derive(Default)]
pub(crate) struct Found {
    /// Some of its pictures are still on their way.
    pub pending: bool,
    /// The error of one that failed.
    pub error: Option<String>,
    /// That its server has none of its tiles in view (see [`rustgis_tiles::Drawn::absent`]).
    pub absent: Option<String>,
}

/// Draws the layer over `pm` (the view's pixels), its pictures asked for.
pub(crate) fn draw(pm: &mut Pixmap, n: &Native, t: &TileLayer, view: &View, flat: &Flat) -> Found {
    let cam = view.camera;
    let (w, h, k) = (view.width, view.height, view.pixels_per_point.max(0.01));
    let tr = &n.transformer;
    let to_native = |m: Coord| flat.inverse(m).and_then(|ll| tr.from_lonlat(ll));
    // The view's area in the system, from its edges.
    let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
    for i in 0..=4 {
        for j in 0..=4 {
            let (sx, sy) = (w * f64::from(i) / 4.0, h * f64::from(j) / 4.0);
            if let Some(p) = to_native(cam.to_map(sx, sy, w, h)) {
                lo = (lo.0.min(p.x), lo.1.min(p.y));
                hi = (hi.0.max(p.x), hi.1.max(p.y));
            }
        }
    }
    let (Some(a), Some(b)) = (to_native(cam.to_map(w / 2.0, h / 2.0, w, h)), to_native(cam.to_map(w / 2.0 + 1.0, h / 2.0, w, h))) else {
        // Nothing of the layer falls here: an error left from another view goes, unless another
        // part of the frame has its own.
        rustgis_tiles::status::record_outcome(&crate::tiles::spec(t), &Default::default());
        return Found::default();
    };
    // The system's units per pixel its tiles are fetched for: the map's pixmap's on a HiDPI
    // display when sharp tiles are on, up to twice a logical pixel's detail; else a logical
    // pixel's (#2390).
    let per_px = (b.x - a.x).hypot(b.y - a.y) / f64::from(rustgis_tiles::template::detail(k as f32));
    if !(lo.0 < hi.0 && lo.1 < hi.1 && per_px.is_finite() && per_px > 0.0) {
        rustgis_tiles::status::record_outcome(&crate::tiles::spec(t), &Default::default());
        return Found::default();
    }
    let mut area = [lo.0, lo.1, hi.0, hi.1];
    if let Some(l) = n.area {
        area = [area[0].max(l[0]), area[1].max(l[1]), area[2].min(l[2]), area[3].min(l[3])];
        if !(area[0] < area[2] && area[1] < area[3]) {
            rustgis_tiles::status::record_outcome(&crate::tiles::spec(t), &Default::default());
            return Found::default();
        }
    }
    let pictures = match &n.how {
        How::Map(system) => map_pictures(&n.base, system, area, per_px),
        How::Tiles(ms) => matrix_pictures(&n.base, ms, area, per_px),
    };
    let place = |c: Coord| -> Option<(f32, f32)> {
        let m = tr.to_lonlat(c).and_then(|ll| flat.forward(ll))?;
        let (x, y) = cam.to_screen(m, w, h);
        Some(((x * k) as f32, (y * k) as f32))
    };
    let (screen_w, screen_h) = (pm.width() as f32, pm.height() as f32);
    let on_screen = |tile: [f64; 4]| -> bool {
        if cam.bearing == 0.0 {
            return true;
        }
        let (Some(tl), Some(tr_pt), Some(br), Some(bl)) = (
            place(Coord::new(tile[0], tile[3])),
            place(Coord::new(tile[2], tile[3])),
            place(Coord::new(tile[2], tile[1])),
            place(Coord::new(tile[0], tile[1])),
        ) else {
            return false;
        };
        quad_intersects_screen([tl, tr_pt, br, bl], screen_w, screen_h)
    };
    let opacity = t.opacity.clamp(0.0, 1.0);
    let quality = sampling(t);
    let (mut pending, mut error) = (false, None);
    let (asked, mut not_there, mut first_status) = (pictures.len(), 0, None);
    let mut outcome = rustgis_tiles::FetchOutcome::default();
    for p in pictures {
        let counts = on_screen(p.area);
        // A WMTS tile past the service's coverage is routine; a WMS picture (any area asked) isn't.
        let state = if matches!(n.how, How::Tiles(_)) { cache::get_tile(&p.url, Want::Image) } else { cache::get(&p.url, Want::Image) };
        if counts {
            outcome.record_picture(&p.url, &state, matches!(n.how, How::Tiles(_)));
        }
        match state {
            State::Ready(payload) => {
                if let Payload::Image(img) = &*payload {
                    paint(pm, img, p.area, p.area, opacity, quality, &place);
                }
            }
            State::Pending => {
                pending = true;
                // The nearest coarser picture here already, over this one's area (the cache's,
                // not a copy).
                let stand_in = stand_ins(&n.base, &n.how, &p.at)
                    .into_iter()
                    .find_map(|(u, a)| cache::peek(&u).filter(|c| matches!(**c, Payload::Image(_))).map(|c| (c, a)));
                if let Some((payload, at)) = stand_in
                    && let Payload::Image(img) = &*payload
                {
                    paint(pm, img, at, p.area, opacity, quality, &place);
                }
            }
            // A WMTS tile the service doesn't have (past its coverage) is left clear, as the warped
            // tiles leave it; any other failure, and a WMS's 4xx (it draws any area), is the
            // layer's error.
            State::Failed(e) if matches!(n.how, How::Tiles(_)) && rustgis_tiles::warp::missing(&e) => {
                not_there += 1;
                first_status = first_status.or_else(|| cache::http_status(&e));
            }
            State::Failed(e) => error = Some(e),
        }
    }
    rustgis_tiles::status::record_outcome(&crate::tiles::spec(t), &outcome);
    let absent = first_status.filter(|_| not_there == asked).map(rustgis_tiles::none_on_the_server);
    Found { pending, error, absent }
}

/// Clips a polygon to the half-plane `side(p) >= 0.0` (Sutherland-Hodgman).
fn clip_half_plane(poly: &[(f64, f64)], side: impl Fn((f64, f64)) -> f64) -> Vec<(f64, f64)> {
    let Some(&first) = poly.first() else { return Vec::new() };
    let mut out = Vec::with_capacity(poly.len() + 1);
    let mut prev = *poly.last().unwrap_or(&first);
    let mut prev_d = side(prev);
    for &curr in poly {
        let curr_d = side(curr);
        let prev_in = prev_d >= 0.0;
        let curr_in = curr_d >= 0.0;
        if prev_in != curr_in {
            let denom = prev_d - curr_d;
            if denom != 0.0 {
                let t = prev_d / denom;
                out.push((prev.0 + t * (curr.0 - prev.0), prev.1 + t * (curr.1 - prev.1)));
            }
        }
        if curr_in {
            out.push(curr);
        }
        prev = curr;
        prev_d = curr_d;
    }
    out
}

/// Whether a projected tile quad overlaps the screen rectangle `[0, width] × [0, height]` with
/// positive area (used to exclude off-screen corner tiles on rotated views from fetch status).
fn quad_intersects_screen(quad: [(f32, f32); 4], width: f32, height: f32) -> bool {
    if !(width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0) {
        return false;
    }
    if !quad.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
        return false;
    }
    let (w, h) = (f64::from(width), f64::from(height));
    let poly: Vec<(f64, f64)> = quad.into_iter().map(|(x, y)| (f64::from(x), f64::from(y))).collect();
    let poly = clip_half_plane(&poly, |(x, _)| x);
    let poly = clip_half_plane(&poly, |(x, _)| w - x);
    let poly = clip_half_plane(&poly, |(_, y)| y);
    let poly = clip_half_plane(&poly, |(_, y)| h - y);
    if poly.len() < 3 {
        return false;
    }
    let Some(&first) = poly.first() else { return false };
    let mut prev = *poly.last().unwrap_or(&first);
    let mut twice_area = 0.0;
    for &curr in &poly {
        twice_area += prev.0 * curr.1 - curr.0 * prev.1;
        prev = curr;
    }
    twice_area.abs() > 1e-6
}

/// A WMS layer's own tiles over `area`: at the power of two of the system's units per pixel at
/// or below `per_px`, coarser when there would be too many.
fn map_pictures(base: &str, system: &System, area: [f64; 4], per_px: f64) -> Vec<Picture> {
    let mut level = per_px.log2().floor() as i32;
    loop {
        let span = |l: i32| 2f64.powi(l) * f64::from(SIDE);
        let s = span(level);
        let (c0, c1) = ((area[0] / s).floor(), (area[2] / s).floor());
        let (r0, r1) = ((area[1] / s).floor(), (area[3] / s).floor());
        if !(c0.is_finite() && c1.is_finite() && r0.is_finite() && r1.is_finite()) {
            return Vec::new();
        }
        if (c1 - c0 + 1.0) * (r1 - r0 + 1.0) > MAX_PICTURES as f64 {
            level += 1;
            continue;
        }
        let mut out = Vec::new();
        for r in (r0 as i64)..=(r1 as i64) {
            for c in (c0 as i64)..=(c1 as i64) {
                let a = map_area(level, c as f64, r as f64);
                out.push(Picture { url: Warp::map_address(base, system, a, SIDE, SIDE), area: a, at: At::Map { level, col: c, row: r } });
            }
        }
        return out;
    }
}

/// A WMTS layer's tiles over `area`: of its coarsest matrix with as much detail as `per_px`
/// (else its finest), coarser when there would be too many.
fn matrix_pictures(base: &str, ms: &[Matrix], area: [f64; 4], per_px: f64) -> Vec<Picture> {
    let Some(mut i) = ms.iter().position(|m| m.cell <= per_px * 1.25).or(ms.len().checked_sub(1)) else { return Vec::new() };
    loop {
        let Some(m) = ms.get(i) else { return Vec::new() };
        let (tw, th) = (m.cell * f64::from(m.tile_w), m.cell * f64::from(m.tile_h));
        let (mut c0, mut c1) = (((area[0] - m.left) / tw).floor().max(0.0), ((area[2] - m.left) / tw).floor().min(f64::from(m.cols) - 1.0));
        let (mut r0, mut r1) = (((m.top - area[3]) / th).floor().max(0.0), ((m.top - area[1]) / th).floor().min(f64::from(m.rows) - 1.0));
        if !(c0 <= c1 && r0 <= r1) {
            return Vec::new();
        }
        if (c1 - c0 + 1.0) * (r1 - r0 + 1.0) > MAX_PICTURES as f64 {
            if i > 0 {
                i -= 1;
                continue;
            }
            // Even its coarsest matrix has too many there: those nearest the view's centre.
            let half = ((MAX_PICTURES as f64).sqrt() / 2.0).floor();
            let (mc, mr) = (((c0 + c1) / 2.0).floor(), ((r0 + r1) / 2.0).floor());
            (c0, c1) = ((mc - half).max(c0), (mc + half - 1.0).min(c1));
            (r0, r1) = ((mr - half).max(r0), (mr + half - 1.0).min(r1));
        }
        let mut out = Vec::new();
        for r in (r0 as u32)..=(r1 as u32) {
            for c in (c0 as u32)..=(c1 as u32) {
                let a = tile_area(m, c, r);
                let mid = ((a[0] + a[2]) / 2.0, (a[1] + a[3]) / 2.0);
                out.push(Picture { url: tile_address(base, m, c, r), area: a, at: At::Tiles { matrix: i, mid } });
            }
        }
        return out;
    }
}

/// Draws a picture showing `area` of the system over the part of the pixmap `clip` (an area of
/// the system within it) covers, `place` putting a point of the system on the pixmap.
pub(crate) fn paint(
    pm: &mut Pixmap,
    img: &Pixmap,
    area: [f64; 4],
    clip: [f64; 4],
    opacity: f32,
    quality: FilterQuality,
    place: &dyn Fn(Coord) -> Option<(f32, f32)>,
) {
    paint_blended(&mut pm.as_mut(), img, area, clip, opacity, tiny_skia::BlendMode::SourceOver, quality, place);
}

/// How a tile layer's pictures are sampled where they're drawn at another size: blended, or
/// each pixel a block (#2804).
pub(crate) fn sampling(t: &rustgis_map::TileLayer) -> FilterQuality {
    match t.resampling {
        rustgis_map::raster::Resampling::Nearest => FilterQuality::Nearest,
        rustgis_map::raster::Resampling::Bilinear => FilterQuality::Bilinear,
    }
}

/// [`paint`], combined with what is beneath by `blend`.
pub(crate) fn paint_blended(
    pm: &mut tiny_skia::PixmapMut,
    img: &Pixmap,
    area: [f64; 4],
    clip: [f64; 4],
    opacity: f32,
    blend: tiny_skia::BlendMode,
    quality: FilterQuality,
    place: &dyn Fn(Coord) -> Option<(f32, f32)>,
) {
    let corner = |x: f64, y: f64| place(Coord::new(x, y));
    let (Some(tl), Some(tr), Some(bl)) = (corner(area[0], area[3]), corner(area[2], area[3]), corner(area[0], area[1])) else { return };
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    if iw <= 0.0 || ih <= 0.0 {
        return;
    }
    let transform = Transform::from_row((tr.0 - tl.0) / iw, (tr.1 - tl.1) / iw, (bl.0 - tl.0) / ih, (bl.1 - tl.1) / ih, tl.0, tl.1);
    let mut path = PathBuilder::new();
    let quad = [(clip[0], clip[3]), (clip[2], clip[3]), (clip[2], clip[1]), (clip[0], clip[1])];
    for (i, (x, y)) in quad.iter().enumerate() {
        let Some((px, py)) = corner(*x, *y) else { return };
        if i == 0 { path.move_to(px, py) } else { path.line_to(px, py) }
    }
    path.close();
    let Some(path) = path.finish() else { return };
    let shader = Pattern::new(img.as_ref(), SpreadMode::Pad, quality, opacity, transform);
    // Without anti-aliasing, neighbouring pictures meet without a seam.
    let paint = Paint { shader, anti_alias: false, blend_mode: blend, ..Paint::default() };
    pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wms_layers_own_tiles() {
        let system = System { epsg: 2056, name: "EPSG:2056".into(), lat_first: false };
        // 1.5 m a pixel: tiles of 1 m pixels, 256 m a side.
        let p = map_pictures(
            "https://m.example.org/wms?CRS={ncrs}&BBOX={nbbox}&WIDTH={nw}&HEIGHT={nh}",
            &system,
            [2_600_000.0, 1_200_000.0, 2_600_600.0, 1_200_300.0],
            1.5,
        );
        assert_eq!(p.len(), 3 * 2);
        assert_eq!(p[0].area, [2_599_936.0, 1_199_872.0, 2_600_192.0, 1_200_128.0]);
        assert_eq!(p[0].url, "https://m.example.org/wms?CRS=EPSG:2056&BBOX=2599936,1199872,2600192,1200128&WIDTH=256&HEIGHT=256");
        // Its stand-ins: the tiles twice, four and eight times as coarse containing it.
        let first = stand_ins("x{nbbox}", &How::Map(system.clone()), &p[0].at);
        assert_eq!(first.len(), STAND_IN_LEVELS as usize);
        let a = first[0].1;
        assert!(a[0] <= p[0].area[0] && a[2] >= p[0].area[2] && a[2] - a[0] == 512.0);
        // A view wider than its tiles allow: coarser ones.
        let wide = map_pictures("x{nbbox}", &system, [0.0, 0.0, 1e6, 1e6], 1.0);
        assert!(!wide.is_empty() && wide.len() <= MAX_PICTURES);
    }

    #[test]
    fn a_wmts_layers_tiles() {
        let m = |id: &str, cell: f64| Matrix {
            id: id.into(),
            left: 2_420_000.0,
            top: 1_350_000.0,
            cell,
            tile_w: 256,
            tile_h: 256,
            cols: 4000,
            rows: 4000,
        };
        let ms = [m("a", 4.0), m("b", 2.0), m("c", 1.0)];
        let p =
            matrix_pictures("https://t.example.org/{nm}/{nrow}/{ncol}.png", &ms, [2_600_000.0, 1_200_000.0, 2_600_600.0, 1_200_300.0], 2.1);
        assert!(p.iter().all(|p| p.url.starts_with("https://t.example.org/b/")), "{}", p[0].url);
        let first = stand_ins("https://t.example.org/{nm}/{nrow}/{ncol}.png", &How::Tiles(ms.to_vec()), &p[0].at);
        assert!(first.first().is_some_and(|(u, _)| u.starts_with("https://t.example.org/a/")));
        // Finer than its finest: the finest.
        let p =
            matrix_pictures("https://t.example.org/{nm}/{nrow}/{ncol}.png", &ms, [2_600_000.0, 1_200_000.0, 2_600_100.0, 1_200_100.0], 0.1);
        assert!(p.iter().all(|p| p.url.starts_with("https://t.example.org/c/")));
        // Outside the matrix: nothing.
        assert!(matrix_pictures("x", &ms, [0.0, 0.0, 10.0, 10.0], 1.0).is_empty());
        // More than a view takes even of its coarsest matrix: those nearest the centre.
        let fine = [m("f", 0.1)];
        let p = matrix_pictures("x/{nm}/{ncol}/{nrow}", &fine, [2_500_000.0, 1_100_000.0, 2_700_000.0, 1_300_000.0], 0.1);
        assert!(!p.is_empty() && p.len() <= MAX_PICTURES, "{}", p.len());
    }

    #[test]
    fn quad_intersects_screen_checks_positive_area_overlap() {
        // Wholly inside screen (both windings).
        assert!(quad_intersects_screen([(10.0, 10.0), (50.0, 10.0), (50.0, 40.0), (10.0, 40.0)], 100.0, 100.0));
        assert!(quad_intersects_screen([(10.0, 40.0), (50.0, 40.0), (50.0, 10.0), (10.0, 10.0)], 100.0, 100.0));
        // Screen wholly inside tile quad.
        assert!(quad_intersects_screen([(-50.0, -50.0), (150.0, -50.0), (150.0, 150.0), (-50.0, 150.0)], 100.0, 100.0));
        // Rotated diamond whose AABB overlaps [0, 100]×[0, 100], but the diamond sits off-screen.
        assert!(!quad_intersects_screen([(-20.0, -45.0), (5.0, -20.0), (-20.0, 5.0), (-45.0, -20.0)], 100.0, 100.0));
        // Rotated diamond touching only the (0, 0) corner (zero area).
        assert!(!quad_intersects_screen([(-10.0, -30.0), (10.0, -10.0), (-10.0, 10.0), (-30.0, -10.0)], 100.0, 100.0));
        // Rotated diamond overlapping the (0, 0) corner with positive area.
        assert!(quad_intersects_screen([(-10.0, -32.0), (12.0, -10.0), (-10.0, 12.0), (-32.0, -10.0)], 100.0, 100.0));
        // Edge-touching only (zero area).
        assert!(!quad_intersects_screen([(-10.0, 10.0), (0.0, 10.0), (0.0, 20.0), (-10.0, 20.0)], 100.0, 100.0));
        // Degenerate / non-finite / empty screen.
        assert!(!quad_intersects_screen([(10.0, 10.0), (50.0, 50.0), (30.0, 30.0), (20.0, 20.0)], 100.0, 100.0));
        assert!(!quad_intersects_screen([(f32::NAN, 10.0), (50.0, 10.0), (50.0, 40.0), (10.0, 40.0)], 100.0, 100.0));
        assert!(!quad_intersects_screen([(10.0, 10.0), (50.0, 10.0), (50.0, 40.0), (10.0, 40.0)], 0.0, 100.0));
    }

    #[test]
    fn rotated_native_wmts_ignores_off_screen_corner_tiles_in_fetch_status() {
        use rustgis_map::projection::Projector;
        use rustgis_map::{Camera, TileKind};

        let m =
            Matrix { id: "m0".into(), left: 2_420_000.0, top: 1_350_000.0, cell: 1.0, tile_w: 256, tile_h: 256, cols: 5000, rows: 5000 };
        let url = Warp { epsg: 2056, grid: Grid::Tiles(vec![m.clone()]), area: Some([5.9, 45.8, 10.5, 47.8]), systems: Vec::new() }
            .address("https://rotated-native.test/{nm}/{ncol}/{nrow}.png");
        let layer = TileLayer::new("RotatedWMTS", TileKind::Raster, url);
        let native = of(&layer, 2056).expect("native LV95 WMTS");
        let flat = Flat::Custom(Arc::new(Projector::new("EPSG:2056").expect("EPSG:2056 projector")));
        let center = flat.forward(Coord::new(7.4474, 46.948)).expect("Bern in LV95");
        let view = View {
            width: 800.0,
            height: 120.0,
            pixels_per_point: 1.0,
            camera: Camera { center, res: 1.0, bearing: 45.0, pitch: 0.0 },
            sky: false,
        };

        // Determine the tiles `draw` selects over the rotated view's AABB and hold every fetch so
        // off-screen corner tiles can answer Ready/Pending while all on-screen tiles fail with 500.
        let cam = view.camera;
        let to_native = |pt: Coord| flat.inverse(pt).and_then(|ll| native.transformer.from_lonlat(ll));
        let (mut lo, mut hi) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for i in 0..=4 {
            for j in 0..=4 {
                let p = to_native(cam.to_map(view.width * f64::from(i) / 4.0, view.height * f64::from(j) / 4.0, view.width, view.height))
                    .expect("grid point");
                lo = (lo.0.min(p.x), lo.1.min(p.y));
                hi = (hi.0.max(p.x), hi.1.max(p.y));
            }
        }
        let a = to_native(cam.to_map(view.width / 2.0, view.height / 2.0, view.width, view.height)).unwrap();
        let b = to_native(cam.to_map(view.width / 2.0 + 1.0, view.height / 2.0, view.width, view.height)).unwrap();
        let per_px = (b.x - a.x).hypot(b.y - a.y);
        let selected = matrix_pictures(&native.base, &[m], [lo.0, lo.1, hi.0, hi.1], per_px);

        let place = |c: Coord| -> Option<(f32, f32)> {
            let pt = native.transformer.to_lonlat(c).and_then(|ll| flat.forward(ll))?;
            let (x, y) = cam.to_screen(pt, view.width, view.height);
            Some((x as f32, y as f32))
        };
        let mut holds = Vec::with_capacity(selected.len());
        let (mut on_screen_n, mut off_screen_n) = (0usize, 0usize);
        for p in &selected {
            let quad = [
                place(Coord::new(p.area[0], p.area[3])).unwrap(),
                place(Coord::new(p.area[2], p.area[3])).unwrap(),
                place(Coord::new(p.area[2], p.area[1])).unwrap(),
                place(Coord::new(p.area[0], p.area[1])).unwrap(),
            ];
            let visible = quad_intersects_screen(quad, 800.0, 120.0);
            if visible {
                on_screen_n += 1;
            } else {
                off_screen_n += 1;
            }
            holds.push((visible, crate::tiles::tests::hold_fetch(&p.url)));
        }
        assert!(on_screen_n > 0 && off_screen_n >= 2, "expected both on-screen ({on_screen_n}) and off-screen ({off_screen_n}) tiles");

        let mut pm = Pixmap::new(800, 120).unwrap();
        let _ = draw(&mut pm, &native, &layer, &view, &flat);

        let mut tile_img = Pixmap::new(256, 256).unwrap();
        tile_img.fill(tiny_skia::Color::from_rgba8(20, 200, 20, 255));
        let png = tile_img.encode_png().unwrap();

        // Keep one off-screen corner tile Pending, answer the other off-screen corner tiles Ready,
        // and fail every on-screen tile with HTTP 500 (a native WMTS 4xx is a routine absence).
        let mut held_off_screen = None;
        for (visible, rx) in holds {
            let done = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("tile requested");
            if visible {
                done(Err("http status: 500".into()));
            } else if held_off_screen.is_none() {
                held_off_screen = Some(done);
            } else {
                done(Ok(png.clone()));
            }
        }
        // Let the completed fetches settle in the cache while the held off-screen tile stays Pending.
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            let _ = draw(&mut pm, &native, &layer, &view, &flat);
            if crate::tiles::fetch_error(&layer).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: wait for completed tile callbacks to land in cache
        }
        let unit = if on_screen_n == 1 { "tile" } else { "tiles" };
        let expected = format!("every tile in view failed: http status: 500 ({on_screen_n} {unit})");
        assert_eq!(
            crate::tiles::fetch_error(&layer).as_deref(),
            Some(expected.as_str()),
            "off-screen Ready/Pending corner tiles must neither clear nor block on-screen fetchError"
        );

        // Complete the remaining off-screen corner tile as Ready too; on-screen failure stays recorded.
        if let Some(done) = held_off_screen {
            done(Ok(png));
        }
        rustgis_tiles::cache::wait(std::time::Duration::from_secs(5));
        let _ = draw(&mut pm, &native, &layer, &view, &flat);
        assert_eq!(
            crate::tiles::fetch_error(&layer).as_deref(),
            Some(expected.as_str()),
            "all off-screen corner tiles Ready must still keep on-screen fetchError"
        );
        rustgis_tiles::cache::forget(&layer.url);
    }

    #[test]
    fn draw_outside_coverage_clears_stale_fetch_error() {
        use rustgis_map::projection::Projector;
        use rustgis_map::{Camera, TileKind};

        let m =
            Matrix { id: "m0".into(), left: 2_420_000.0, top: 1_350_000.0, cell: 1.0, tile_w: 256, tile_h: 256, cols: 5000, rows: 5000 };
        let url = Warp { epsg: 2056, grid: Grid::Tiles(vec![m]), area: Some([5.9, 45.8, 10.5, 47.8]), systems: Vec::new() }
            .address("https://outside-coverage.test/{nm}/{ncol}/{nrow}.png");
        let layer = TileLayer::new("OutsideCoverageWMTS", TileKind::Raster, url);
        let native = of(&layer, 2056).expect("native LV95 WMTS");
        let flat = Flat::Custom(Arc::new(Projector::new("EPSG:2056").expect("EPSG:2056 projector")));

        rustgis_tiles::status::record_tiles_failed(&crate::tiles::spec(&layer), "http status: 500", 1, 0);
        assert!(crate::tiles::fetch_error(&layer).is_some());

        let outside = flat.forward(Coord::new(0.0, 46.948)).expect("outside LV95 coverage");
        let view = View {
            width: 400.0,
            height: 300.0,
            pixels_per_point: 1.0,
            camera: Camera { center: outside, res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let mut pm = Pixmap::new(400, 300).unwrap();
        let _ = draw(&mut pm, &native, &layer, &view, &flat);
        assert_eq!(crate::tiles::fetch_error(&layer), None);

        // A centre with no place in the layer's system clears it too.
        rustgis_tiles::status::record_tiles_failed(&crate::tiles::spec(&layer), "http status: 500", 1, 0);
        let nowhere = View { camera: Camera { center: Coord::new(f64::NAN, f64::NAN), ..view.camera }, ..view };
        let _ = draw(&mut pm, &native, &layer, &nowhere, &flat);
        assert_eq!(crate::tiles::fetch_error(&layer), None);

        // Nor does such a part of a frame clear what another part of it found.
        let frame = rustgis_tiles::status::frame();
        let mut failed = rustgis_tiles::FetchOutcome::default();
        failed.record_picture("https://outside-coverage.test/1", &rustgis_tiles::cache::State::Failed("http status: 500".into()), true);
        rustgis_tiles::status::record_outcome(&crate::tiles::spec(&layer), &failed);
        let _ = draw(&mut pm, &native, &layer, &view, &flat);
        drop(frame);
        assert!(crate::tiles::fetch_error(&layer).is_some());
        rustgis_tiles::cache::forget(&layer.url);
    }
}
