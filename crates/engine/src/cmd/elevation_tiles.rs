//! `raster.elevationFromTiles`: a DEM of heights in metres for a box, made from elevation tiles.
//!
//! Terrain tools (Viewshed, Slope, Hillshade, Zonal Statistics) need an elevation raster, and
//! `map.terrain` already reads elevation tiles (Terrarium or Mapbox encoding) for 3D views. This
//! reads the tiles that cover a box through the same tile cache, decodes their heights, joins
//! them into one grid in Web Mercator, and projects that onto a grid in a projected system
//! (the box's UTM zone by default) so the terrain tools measure its cells at their true size: a
//! Web Mercator cell is larger than the ground it covers, more so away from the Equator.
//!
//! It makes its raster on another thread from the app, with progress and Cancel
//! ([`super::workflows`]). The browser has no thread to wait for tiles on.

use serde_json::Value;

use super::workflows::Work;
use crate::{CmdResult, CommandSpec as C, Session};

pub fn commands() -> Vec<C> {
    vec![
        C::new("raster.elevationFromTiles", "Elevation From Tiles", "Home › Add › Web Data", elevation_from_tiles)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Network))
            .raster("Elevation From Tiles", elevation_work)
            .params(
                r#"{"bbox"?: [west, south, east, north] in degrees | "view" (default), "zoom"?: a whole number from 0 to 18 (default: the finest zoom the source has, 15 for the default one, that keeps the box to at most 240 tiles, fewer on a low-memory machine), "tiles"?: an elevation tile address with {z}, {x} and {y} (default: the Terrarium tiles of the source catalogue's Elevation group), "encoding"?: "terrarium"|"mapbox" (tiles; default terrarium), "maxZoom"?: the finest zoom the tiles have, a whole number from 0, read as 18 past that (without zoom; default: 15), "attribution"?: text (the tiles' credits, kept as the raster's copyright; default: the default source's own for its address), "crs"?: EPSG code or "EPSG:n" of the output (default: the WGS 84 UTM zone of the box's centre; Web Mercator cells are larger than the ground they cover, so slope and viewshed read too low there), "cellSize"?: a number in the output's units (default: about a tile cell's size on the ground at the box's centre), "name"?: text, "ran"?: (internal: a raster the app has worked out)} → a raster layer of one band: heights in metres, with no value where a tile couldn't be read"#,
            ),
    ]
}

fn elevation_from_tiles(s: &mut Session, p: &Value) -> CmdResult {
    super::workflows::made_or_ran(s, p, "raster.elevationFromTiles")
}

/// The browser has one thread and can't wait for tiles on it.
#[cfg(target_arch = "wasm32")]
const IN_THE_BROWSER: &str = "elevation from tiles is made on the desktop and the command line for now";

/// What `raster.elevationFromTiles` reads of the session (the box, the source), and the work that
/// reads the tiles and makes the raster.
pub(crate) fn elevation_work(s: &Session, p: &Value) -> Result<Work, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, p);
        Err(IN_THE_BROWSER.into())
    }
    #[cfg(not(target_arch = "wasm32"))]
    desktop::work(s, p)
}

#[cfg(not(target_arch = "wasm32"))]
mod desktop {
    use std::f64::consts::PI;

    use rustgis_analysis::warp;
    use rustgis_data::loss::{LossCode, Note};
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_map::view::TerrainEncoding;
    use serde_json::{Value, json};

    use super::super::workflows::{Work, made_noted};
    use crate::Session;
    use crate::render::rustgis_tiles::cache::{self, Payload, State, Want};
    use crate::render::rustgis_tiles::template::{self, TileId};

    /// The most tiles one run reads: 240 tiles of up to 516 cells a side (the largest Terrarium variant)
    /// stay within [`MAX_CELLS`], as 256 of 512 would not.
    const MAX_TILES: usize = 240;

    /// The fewest and most cells a side a tile may have to be read as heights. A picture outside
    /// them is not an elevation tile (the shared decoder accepts up to 4,096 a side), and one
    /// is never kept: each tile's heights go into the mosaic as it arrives.
    const SIDE_MIN: u32 = 16;
    const SIDE_MAX: u32 = 1024;

    /// How long the tiles are waited for before the raster is made with what has come.
    const TILE_WAIT: web_time::Duration = web_time::Duration::from_secs(120);

    /// The finest zoom a source is read at unless `zoom` says so (the default source's own limit).
    const DEFAULT_MAX_ZOOM: u8 = 15;

    /// The finest zoom `zoom` may ask for.
    const LIMIT_ZOOM: u8 = 18;

    /// The most output cells: what a grid of this size holds in `f32`, with the raster it is made from.
    const MAX_CELLS: u64 = 64_000_000;

    /// Web Mercator's half circumference, metres.
    const HALF: f64 = PI * 6_378_137.0;

    /// The latitude Web Mercator reaches, degrees.
    const MAX_LAT: f64 = 85.051_128_779_806_59;

    /// What the box and the source are read as, taken from the session now: the tiles are read
    /// later, off it.
    struct Plan {
        tiles: String,
        encoding: TerrainEncoding,
        zoom: u8,
        /// The tiles' columns and rows, both ends included.
        columns: (u32, u32),
        rows: (u32, u32),
        bbox: [f64; 4],
        crs: Crs,
        bounds: [f64; 4],
        /// Built upfront when `cellSize` was given; otherwise finalised once the first tile's side is known.
        grid: Option<warp::Grid>,
        /// Planned cell cap for this run (bounded by available memory, up to [`MAX_CELLS`]).
        max_cells: u64,
        name: String,
        /// Provider credits from the source catalogue, preserved in the output raster's copyright.
        attribution: Option<String>,
        /// What to say of a typed `crs` that is read with a caveat.
        warning: Option<Note>,
        /// The box asked for reached past the tiles' latitudes or longitudes and was cut.
        cut: bool,
    }

    pub(super) fn work(s: &Session, p: &Value) -> Result<Work, String> {
        let plan = plan(s, p)?;
        Ok(Box::new(move || {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let (mosaic, side, mut notes) = read_tiles(&plan)?;
            notes.extend(plan.warning.clone());
            if plan.cut {
                notes.push(Note::loss(
                    LossCode::ChangedElevationBox,
                    format!(
                    "{}: the box reached past what elevation tiles cover (longitudes ±180°, latitudes within ±{}°), so it was cut there",
                    plan.name,
                    round_to(MAX_LAT, 2)
                ),
                ));
            }
            let cell_m = ground_cell(plan.zoom, side, centre_lat(plan.bbox));
            let grid = match plan.grid {
                Some(g) => g,
                None => {
                    let cell = default_cell_in(plan.crs, cell_m);
                    build_grid(plan.bounds, plan.crs, cell, plan.max_cells)?
                }
            };
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let raster = warp::project(&mosaic, &grid, warp::Method::Sample(warp::Resampling::Bilinear), plan.name.clone())?;
            // Release the Web Mercator mosaic before GeoTIFF encoding, so peak holds two Float32 grids at once rather than three.
            drop(mosaic);
            if raster.bands.first().is_none_or(|b| !b.data.iter().any(|v| v.is_finite())) {
                return Err(format!(
                    "{}: no cell of the output grid holds a height (the requested box fell on missing or non-opaque elevation tiles)",
                    plan.name
                ));
            }
            notes.push(Note::plain(format!(
                "{}: elevation tiles at zoom {} have cells about {} m across on the ground here; the data behind them is often coarser, \
                 especially at high zooms",
                plan.name,
                plan.zoom,
                round_to(cell_m, 3)
            )));
            // Keep user-info, fragments, secret query parameters and capability wrappers out of the answer.
            let shown = crate::sources::redact_output(&plan.tiles);
            let info = json!({
                "bbox": plan.bbox, "zoom": plan.zoom, "tiles": shown, "encoding": plan.encoding.code(),
                "crs": grid.crs.label(), "cellSize": [grid.cell_x, grid.cell_y],
            });
            made_noted(raster, notes, info, |_| {})
        }))
    }

    /// The box, source, zoom and output grid the parameters give, or why they can't.
    fn plan(s: &Session, p: &Value) -> Result<Plan, String> {
        if !p.is_object() {
            return Err("the parameters are an object, such as {\"bbox\": [west, south, east, north]}".into());
        }
        let mut asked = p.clone();
        if asked.get("bbox").is_none_or(Value::is_null) {
            asked["bbox"] = json!("view");
        }
        let [west, south, east, north] = super::super::layer::window_box_of(s, &asked)?;
        if !(west.is_finite() && south.is_finite() && east.is_finite() && north.is_finite()) || west >= east || south >= north {
            return Err("bbox is [west, south, east, north] in degrees, with west below east and south below north".into());
        }
        // Web Mercator has no tiles past its latitude; a box to the pole is cut there, and said in the notices.
        let bbox = [west.max(-180.0), south.max(-MAX_LAT), east.min(180.0), north.min(MAX_LAT)];
        let cut = bbox != [west, south, east, north];
        if bbox[1] >= bbox[3] || bbox[0] >= bbox[2] {
            return Err("bbox lies outside the area elevation tiles cover (longitudes ±180°, latitudes within ±85.05°)".into());
        }
        let (default_tiles, default_zoom, default_attribution) = default_source();
        let (tiles, attribution) = match p.get("tiles").filter(|v| !v.is_null()) {
            None => (default_tiles, default_attribution),
            Some(v) => {
                let url = v.as_str().map(str::trim).ok_or("tiles is a web address with {z}, {x} and {y}")?;
                let lower = url.to_ascii_lowercase();
                if !(lower.starts_with("https://") || lower.starts_with("http://")) {
                    return Err("tiles is a web address (http or https)".into());
                }
                if lower.starts_with("http://")
                    && !matches!(rustgis_data::address::public_web_address(url), rustgis_data::address::Public::Unchanged)
                {
                    return Err("tiles with credentials in the address must use https".into());
                }
                if !(url.contains("{z}") && url.contains("{x}") && (url.contains("{y}") || url.contains("{-y}"))) {
                    return Err("tiles is an XYZ address with {z}, {x} and {y}".into());
                }
                let url = super::super::within("tiles", "an address", url, 2000)?;
                let attribution = if url == default_tiles { default_attribution } else { None };
                (url, attribution)
            }
        };
        let encoding = match p.get("encoding").filter(|v| !v.is_null()) {
            None => TerrainEncoding::Terrarium,
            Some(v) => {
                let code = v.as_str().ok_or("encoding is terrarium or mapbox")?;
                TerrainEncoding::from_code(code).ok_or_else(|| format!("unknown encoding '{code}' (terrarium or mapbox)"))?
            }
        };
        let given_zoom = match p.get("zoom").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => Some(
                v.as_u64()
                    .filter(|z| *z <= u64::from(LIMIT_ZOOM))
                    .ok_or_else(|| format!("zoom is a whole number from 0 to {LIMIT_ZOOM}"))? as u8,
            ),
        };
        // The source's own limit; a source finer than a run may ask for stops at that.
        let finest = match p.get("maxZoom").filter(|v| !v.is_null()) {
            None => default_zoom.min(LIMIT_ZOOM),
            Some(v) => v.as_u64().ok_or("maxZoom is a whole number from 0")?.min(u64::from(LIMIT_ZOOM)) as u8,
        };
        let attribution = match p.get("attribution").filter(|v| !v.is_null()) {
            None => attribution,
            Some(v) => {
                let credits = v.as_str().ok_or("attribution is text")?.trim();
                let credits = super::super::within("attribution", "the credits", credits, 2000)?;
                (!credits.is_empty()).then_some(credits)
            }
        };
        let planned = rustgis_data::memory::planned(16, MAX_TILES, 600_000);
        let (zoom, columns, rows) = match given_zoom {
            Some(z) => {
                let (c, r) = tile_range(bbox, z);
                let count = tile_count(c, r);
                if count > planned {
                    return Err(format!(
                        "{count} tiles cover the box at zoom {z}, and a run reads at most {planned}: give a lower zoom or a smaller bbox"
                    ));
                }
                (z, c, r)
            }
            // The finest zoom the source has whose tiles fit.
            None => {
                let mut z = finest;
                loop {
                    let (c, r) = tile_range(bbox, z);
                    if tile_count(c, r) <= planned || z == 0 {
                        break (z, c, r);
                    }
                    z -= 1;
                }
            }
        };
        if tile_count(columns, rows) > planned {
            return Err(format!("the box needs more than {planned} tiles even at zoom 0: give a smaller bbox"));
        }
        // The output grid: the system asked for, or the box's UTM zone, over the box, cells as asked
        // or about a tile cell on the ground. Corners are whole multiples of the cell, as
        // `raster.project`'s are, so grids of one size line up.
        let (given, warning) = super::super::imagery::crs_param_read(p, "crs")?;
        let (lon, lat) = ((bbox[0] + bbox[2]) / 2.0, centre_lat(bbox));
        let crs = match given {
            Some(c) => c,
            None => utm(lon, lat)?,
        };
        // Peak holds two Float32 grids at once (mosaic + output during projection, or output + encoded TIFF).
        let max_cells = rustgis_data::memory::planned(4_000_000, MAX_CELLS as usize, 8) as u64;
        let bounds = warp::bounds_in(bbox, crs)?;
        let grid = match p.get("cellSize").filter(|v| !v.is_null()) {
            None => None,
            Some(v) => {
                let cell = v.as_f64().filter(|c| c.is_finite() && *c > 0.0).ok_or("cellSize is a size above 0, in the output's units")?;
                Some(build_grid(bounds, crs, cell, max_cells)?)
            }
        };
        let name = match p.get("name").filter(|v| !v.is_null()) {
            None => "Elevation".to_string(),
            Some(v) => super::super::within("name", "the output's name", v.as_str().ok_or("name is text")?.trim(), 200)?,
        };
        Ok(Plan { tiles, encoding, zoom, columns, rows, bbox, crs, bounds, grid, max_cells, name, attribution, warning, cut })
    }

    /// Converts a ground spacing in metres into `crs`'s own horizontal units.
    fn default_cell_in(crs: Crs, metres: f64) -> f64 {
        if crs.is_geographic() {
            let deg_per_unit = crs.degrees_per_unit();
            let factor = if deg_per_unit.is_finite() && deg_per_unit > 0.0 { deg_per_unit } else { 1.0 };
            metres / (111_320.0 * factor)
        } else {
            metres / crs.metres_per_unit()
        }
    }

    /// Builds and validates the output grid over `bounds` at `cell` spacing, bounded by `max_cells`.
    fn build_grid([x0, y0, x1, y1]: [f64; 4], crs: Crs, cell: f64, max_cells: u64) -> Result<warp::Grid, String> {
        if !cell.is_finite() || cell <= 0.0 {
            return Err("cellSize is a size above 0, in the output's units".into());
        }
        let min_x = (x0 / cell).floor() * cell;
        let max_y = (y1 / cell).ceil() * cell;
        let (width, height) = (((x1 - min_x) / cell).ceil(), ((max_y - y0) / cell).ceil());
        if !(width.is_finite() && height.is_finite() && width >= 1.0 && height >= 1.0) || width * height > max_cells as f64 {
            return Err(format!(
                "the output would be {} × {} cells, and a run makes at most {max_cells}: give a larger cellSize or a smaller bbox",
                width, height
            ));
        }
        Ok(warp::Grid { crs, min_x, max_y, cell_x: cell, cell_y: cell, width: width as usize, height: height as usize })
    }

    /// The default source's address, finest zoom and provider credits: the source catalogue's Elevation group.
    fn default_source() -> (String, u8, Option<String>) {
        crate::sources::library()
            .iter()
            .find(|(group, _)| *group == "Elevation")
            .map(|(_, source)| {
                let zoom = source.extra.get("maxZoom").and_then(|z| z.as_str()).and_then(|z| z.parse().ok()).unwrap_or(DEFAULT_MAX_ZOOM);
                let attribution = source.extra.get("attribution").and_then(|a| a.as_str()).map(str::to_string);
                (source.address.clone(), zoom, attribution)
            })
            .unwrap_or_else(|| {
                ("https://s3.amazonaws.com/elevation-tiles-prod/terrarium/{z}/{x}/{y}.png".to_string(), DEFAULT_MAX_ZOOM, None)
            })
    }

    /// The WGS 84 UTM zone of a point, as a coordinate system; none within 4° of the poles.
    fn utm(lon: f64, lat: f64) -> Result<Crs, String> {
        let zone = rustgis_geom::utm::utm_zone(rustgis_geom::Coord::new(lon, lat))
            .ok_or("the box's centre is outside the UTM zones (80° S to 84° N): give a crs for the output")?;
        let base = if lat < 0.0 { 32_700 } else { 32_600 };
        let code = base + u32::from(zone);
        Crs::from_epsg(code).ok_or_else(|| format!("unknown coordinate system EPSG:{code}"))
    }

    fn centre_lat(bbox: [f64; 4]) -> f64 {
        (bbox[1] + bbox[3]) / 2.0
    }

    /// The tiles' columns and rows at `zoom` that cover a longitude/latitude box.
    fn tile_range(bbox: [f64; 4], zoom: u8) -> ((u32, u32), (u32, u32)) {
        let n = f64::from(1u32 << zoom.min(30));
        let x = |lon: f64| (((lon + 180.0) / 360.0) * n).floor().clamp(0.0, n - 1.0) as u32;
        let y = |lat: f64| {
            let r = lat.to_radians();
            ((1.0 - (r.tan() + 1.0 / r.cos()).ln() / PI) / 2.0 * n).floor().clamp(0.0, n - 1.0) as u32
        };
        // North has the smaller row. A box edge exactly on a tile edge belongs to the tile outside it
        // too, so it is nudged in.
        let eps = 1e-9;
        // A box narrower than the nudge, on a tile edge, would reverse the ends: keep at least one tile.
        let (west, east) = (x(bbox[0] + eps), x(bbox[2] - eps));
        let (north, south) = (y(bbox[3] - eps), y(bbox[1] + eps));
        ((west, east.max(west)), (north, south.max(north)))
    }

    fn tile_count(columns: (u32, u32), rows: (u32, u32)) -> usize {
        let (c, r) = (columns.1.saturating_sub(columns.0) as usize + 1, rows.1.saturating_sub(rows.0) as usize + 1);
        c.saturating_mul(r)
    }

    /// A tile cell's size on the ground, metres, at a latitude.
    fn ground_cell(zoom: u8, tile: u32, lat: f64) -> f64 {
        2.0 * HALF / f64::from(1u32 << zoom.min(30)) / f64::from(tile.max(1)) * lat.to_radians().cos()
    }

    /// `x` to `digits` significant digits.
    fn round_to(x: f64, digits: i32) -> f64 {
        if x == 0.0 || !x.is_finite() {
            return x;
        }
        let k = 10f64.powi(digits - 1 - x.abs().log10().floor() as i32);
        (x * k).round() / k
    }

    /// What became of one tile of the run.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Tile {
        /// Not read yet: asked for, on its way.
        Waiting,
        /// Its heights are in the mosaic.
        Read,
        /// The fetch failed (a server that errors or has none there).
        Failed,
        /// It came, but isn't a picture of heights: not square, or not 16 to 1,024 cells a side, or
        /// another size than the first tile read.
        NotHeights,
    }

    /// Accumulates decoded heights into one Web Mercator band sized from the first valid tile,
    /// dropping each tile picture as soon as it is decoded.
    struct MosaicBuilder {
        columns: usize,
        rows: usize,
        encoding: TerrainEncoding,
        max_cells: u64,
        mosaic: Option<(usize, Vec<f32>)>,
        transparent: usize,
        opaque: usize,
    }

    impl MosaicBuilder {
        fn new((columns, rows): (usize, usize), encoding: TerrainEncoding, max_cells: u64) -> Self {
            Self { columns, rows, encoding, max_cells, mosaic: None, transparent: 0, opaque: 0 }
        }

        /// Puts the heights of tile `i` (of `columns` across) into the mosaic, made from the first
        /// tile's size, and keeps nothing of the picture: a source answering with huge pictures can't
        /// make a run hold them all.
        fn place(&mut self, payload: &Payload, i: usize) -> Result<Tile, String> {
            let Payload::Image(pm) = payload else { return Ok(Tile::NotHeights) };
            let (w, h) = (pm.width(), pm.height());
            if w != h || !(SIDE_MIN..=SIDE_MAX).contains(&w) {
                return Ok(Tile::NotHeights);
            }
            let side = w as usize;
            if self.mosaic.is_none() {
                let (width, height) = (self.columns.saturating_mul(side), self.rows.saturating_mul(side));
                if (width as u64).saturating_mul(height as u64) > self.max_cells {
                    return Err(format!("{width} × {height} cells are more than a run joins: give a lower zoom or a smaller bbox"));
                }
                self.mosaic = Some((side, vec![f32::NAN; width * height]));
            }
            let Some((mosaic_side, band)) = self.mosaic.as_mut() else { return Ok(Tile::NotHeights) };
            if *mosaic_side != side {
                return Ok(Tile::NotHeights);
            }
            let width = self.columns * side;
            let (col, row) = (i % self.columns, i / self.columns);
            for (k, px) in pm.pixels().iter().enumerate() {
                let (tx, ty) = (k % side, k / side);
                let c = px.demultiply();
                // A pixel that isn't opaque has no height.
                if c.alpha() < 255 {
                    self.transparent += 1;
                    continue;
                }
                if let Some(cell) = band.get_mut((row * side + ty) * width + col * side + tx) {
                    *cell = self.encoding.height(c.red(), c.green(), c.blue()) as f32;
                    self.opaque += 1;
                }
            }
            Ok(Tile::Read)
        }
    }

    /// Reads the tiles, waiting for those on their way, and joins their heights into one raster in
    /// Web Mercator: NaN where a tile wasn't read. Returns the mosaic, the decoded tile side in
    /// cells, and notices for tiles or pixels that couldn't be read as heights.
    fn read_tiles(plan: &Plan) -> Result<(Raster, u32, Vec<Note>), String> {
        let ids: Vec<TileId> = (plan.rows.0..=plan.rows.1)
            .flat_map(|y| (plan.columns.0..=plan.columns.1).map(move |x| TileId { z: plan.zoom, x, y }))
            .collect();
        let urls: Vec<String> = ids.iter().map(|id| template::expand(&plan.tiles, *id, 256, false, &[])).collect();
        let shape = ((plan.columns.1 - plan.columns.0 + 1) as usize, (plan.rows.1 - plan.rows.0 + 1) as usize);
        let start = web_time::Instant::now();
        rustgis_data::progress::begin(ids.len());
        let mut state = vec![Tile::Waiting; ids.len()];
        let mut builder = MosaicBuilder::new(shape, plan.encoding, plan.max_cells);
        let mut idle_scans = 0u32;
        loop {
            let seen = cache::generation();
            let mut pending = 0usize;
            let mut progressed = false;
            for (i, url) in urls.iter().enumerate() {
                if state[i] != Tile::Waiting {
                    continue;
                }
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                match cache::get_tile(url, Want::Image) {
                    State::Ready(payload) => {
                        state[i] = builder.place(&payload, i)?;
                        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
                        progressed = true;
                    }
                    State::Failed(_) => {
                        state[i] = Tile::Failed;
                        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
                        progressed = true;
                    }
                    State::Pending => pending += 1,
                }
            }
            if pending == 0 || start.elapsed() >= TILE_WAIT {
                break;
            }
            if progressed {
                idle_scans = 0;
            } else {
                idle_scans = idle_scans.saturating_add(1);
                // Other tile traffic can keep moving the shared cache generation while none of our
                // tiles arrive: bound the rescan rate so this thread doesn't spin.
                if idle_scans > 1 && start.elapsed() < TILE_WAIT {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                }
            }
            // Asked again once a tile has come (news of none: the wait ran out, or Cancel).
            while cache::generation() == seen && start.elapsed() < TILE_WAIT {
                let left = TILE_WAIT.saturating_sub(start.elapsed());
                cache::wait_for_news_unless(seen, left.min(web_time::Duration::from_secs(30)), || rustgis_data::progress::check().is_err());
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                // The wait returns at once when nothing is in flight: don't spin until the cache moves.
                if cache::generation() == seen {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            }
        }
        let count = |what: Tile| state.iter().filter(|t| **t == what).count();
        // Failed, or still on its way when the wait ran out.
        let missing = count(Tile::Failed) + count(Tile::Waiting);
        let not_heights = count(Tile::NotHeights);
        let Some((side, band)) = builder.mosaic else {
            let odd = if not_heights > 0 {
                format!("; {not_heights} came but were not square pictures of {SIDE_MIN} to {SIDE_MAX} cells a side")
            } else {
                String::new()
            };
            return Err(format!(
                "no elevation tile could be read ({} asked for at zoom {}{odd}): check the tiles address and the connection, and that the \
                 source has tiles here",
                ids.len(),
                plan.zoom
            ));
        };
        if builder.opaque == 0 {
            return Err(format!(
                "no elevation tile held any opaque heights ({} asked for at zoom {}): check the tiles address and that the source serves \
                 elevation tiles here",
                ids.len(),
                plan.zoom
            ));
        }
        let mut notes = Vec::new();
        let lost = missing + not_heights;
        let transparent = builder.transparent;
        // One DroppedElevationTiles notice per run carrying both tile and pixel counts when both occur.
        if lost > 0 || transparent > 0 {
            let tile_part = if lost > 0 {
                let why = match (missing, not_heights) {
                    (m, 0) => format!("{m} could not be read or didn't arrive in time"),
                    (0, n) => format!(
                        "{n} were not heights (not square pictures of {SIDE_MIN} to {SIDE_MAX} cells a side, or another size than the first)"
                    ),
                    (m, n) => format!("{m} could not be read or didn't arrive in time, {n} were not heights"),
                };
                Some(format!("{lost} of {} elevation tiles at zoom {} left their cells without a height ({why})", ids.len(), plan.zoom))
            } else {
                None
            };
            let pixel_part = if transparent > 0 {
                Some(format!("{transparent} cells of the tiles read were not opaque, so they are not heights and have no value"))
            } else {
                None
            };
            let body = match (tile_part, pixel_part) {
                (Some(t), Some(p)) => format!("{}: {t}; {p}", plan.name),
                (Some(t), None) => format!("{}: {t}", plan.name),
                (None, Some(p)) => format!("{}: {p}", plan.name),
                (None, None) => String::new(),
            };
            notes.push(Note::loss(LossCode::DroppedElevationTiles, body));
        }
        let tile_m = 2.0 * HALF / f64::from(1u32 << plan.zoom.min(30));
        let transform = GeoTransform {
            origin_x: -HALF + f64::from(plan.columns.0) * tile_m,
            origin_y: HALF - f64::from(plan.rows.0) * tile_m,
            pixel_width: tile_m / side as f64,
            pixel_height: -(tile_m / side as f64),
        };
        let (width, height) = (shape.0 * side, shape.1 * side);
        let mut mosaic = Raster::new(
            plan.name.clone(),
            u32::try_from(width).map_err(|_| "the tiles are too wide")?,
            u32::try_from(height).map_err(|_| "the tiles are too tall")?,
            vec![band],
            transform,
            Crs::WebMercator,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .map_err(|e| e.to_string())?;
        mosaic.copyright = plan.attribution.clone();
        Ok((mosaic, u32::try_from(side).map_err(|_| "the tile size is too large")?, notes))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_source_that_stops_early_is_read_at_its_own_zoom_with_its_credits() {
            let s = Session::new(crate::Project::default());
            let at = |more: Value| {
                let mut p = json!({"bbox": [8.0, 47.0, 8.001, 47.001], "tiles": "https://dem.example/{z}/{x}/{y}.png"});
                p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                plan(&s, &p).map(|plan| (plan.zoom, plan.attribution))
            };
            assert_eq!(at(json!({})), Ok((DEFAULT_MAX_ZOOM, None)));
            assert_eq!(at(json!({"maxZoom": 9, "attribution": " A survey "})), Ok((9, Some("A survey".into()))));
            assert_eq!(at(json!({"maxZoom": 9, "zoom": 8})), Ok((8, None)));
            assert_eq!(at(json!({"maxZoom": 40, "attribution": ""})), Ok((LIMIT_ZOOM, None)));
            for wrong in [json!({"maxZoom": -1}), json!({"maxZoom": 9.5}), json!({"maxZoom": "9"}), json!({"attribution": 1})] {
                assert!(at(wrong.clone()).is_err(), "{wrong}");
            }
        }

        #[test]
        fn tiles_cover_a_box_from_north_west_to_south_east() {
            // The whole world at zoom 1 is 2 × 2 tiles; a box in the north-east corner is one.
            assert_eq!(tile_range([-180.0, -85.0, 180.0, 85.0], 1), ((0, 1), (0, 1)));
            assert_eq!(tile_range([10.0, 10.0, 20.0, 20.0], 1), ((1, 1), (0, 0)));
            assert_eq!(tile_range([-170.0, -20.0, -10.0, -10.0], 1), ((0, 0), (1, 1)));
            // A box edge exactly on a tile edge doesn't pull in the tile beyond it.
            assert_eq!(tile_range([0.0, 0.0, 180.0, 85.0], 1), ((1, 1), (0, 0)));
            assert_eq!(tile_count((1, 3), (2, 3)), 6);
            assert_eq!(tile_count((5, 5), (7, 7)), 1);
        }

        #[test]
        fn a_box_narrower_than_the_nudge_on_a_tile_edge_is_one_tile() {
            let ((w, e), (n, so)) = tile_range([-5e-11, 45.0, 5e-11, 45.04], 1);
            assert!(w <= e && n <= so, "{w} {e} {n} {so}");
            assert!(tile_count((w, e), (n, so)) >= 1);
        }

        #[test]
        fn a_tile_cell_on_the_ground_shrinks_with_zoom_and_latitude() {
            // Zoom 15 tiles of 256 cells: 4.77 m at the Equator (the Terrarium set's best), less away from it.
            assert!((ground_cell(15, 256, 0.0) - 4.777).abs() < 0.001);
            assert!((ground_cell(15, 256, 60.0) - 4.777 / 2.0).abs() < 0.001);
            assert!((ground_cell(14, 256, 0.0) - 2.0 * ground_cell(15, 256, 0.0)).abs() < 1e-9);
            assert_eq!(round_to(4.77682, 3), 4.78);
            assert!((round_to(123_456.0, 3) - 123_000.0).abs() < 1e-6);
        }

        #[test]
        fn the_utm_zone_follows_the_centre_and_stops_at_the_poles() {
            assert_eq!(utm(10.0, 45.0).unwrap(), Crs::Epsg(32632));
            assert_eq!(utm(-70.0, -33.0).unwrap(), Crs::Epsg(32719));
            // Southern Norway is zone 32 though its longitude says 31.
            assert_eq!(utm(5.0, 60.0).unwrap(), Crs::Epsg(32632));
            assert!(utm(0.0, 85.0).is_err());
        }
    }
}
