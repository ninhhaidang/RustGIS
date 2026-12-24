//! Reading a box of a Google Earth Engine image as a raster (#3368), with the sign-in of
//! [`ee_auth`](crate::ee_auth).
//!
//! Earth Engine's REST API answers `projects.assets.getPixels` with a grid of an asset's pixels as
//! a GeoTIFF, and `projects.image.computePixels` with those of a computation (#5550), within the same
//! limits: the request names the bands, the grid (its columns and rows, affine transform and
//! coordinate system) and the format. Here the grid is in longitude/latitude (EPSG:4326), from the
//! box's west and north edges in whole cells. Earth Engine answers at most 32,768 pixels a side and
//! 48 MiB of uncompressed values a request, so a larger box is read as tiles of the one grid, asked
//! for one after another and put together in one raster. A request's size is worked out at 8 bytes
//! a value, the widest of Earth Engine's types, since the asset's own type isn't asked for: a
//! request of narrower values is smaller than that. The requests and answers are built and read
//! here; the requests themselves are desktop only.

use serde_json::json;

use crate::ee_maps::Image;

/// The most pixels a side of one request to Earth Engine.
pub const MAX_SIDE: u64 = 32_768;

/// The most bytes of uncompressed values one request to Earth Engine answers (48 MiB).
pub const MAX_BYTES: u64 = 48 << 20;

/// The bytes a value is counted at: the widest of Earth Engine's types (64-bit numbers).
const VALUE_BYTES: u64 = 8;

/// One request of a box's grid: its first column and row in the box, and its columns and rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tile {
    pub column: u32,
    pub row: u32,
    pub columns: u32,
    pub rows: u32,
}

/// A box of an asset to read: its grid (west and north edges and cell size, in degrees; columns
/// and rows), the bands read and the requests that read it.
#[derive(Clone, Debug, PartialEq)]
pub struct BoxGrid {
    pub west: f64,
    pub north: f64,
    pub cell: f64,
    pub columns: u32,
    pub rows: u32,
    pub bands: Vec<String>,
    pub tiles: Vec<Tile>,
}

/// The grid of `bbox` (`[west, south, east, north]` in degrees) in cells of `cell` degrees, from
/// its west and north edges (its east and south edges reach at most a cell further), split into
/// requests Earth Engine answers. Refused past [`crate::cog::MAX_VALUES_READ`] values, all bands
/// together: the most a cloud-optimised GeoTIFF's window reads.
pub fn plan(bbox: [f64; 4], cell: f64, bands: Vec<String>) -> Result<BoxGrid, String> {
    plan_within(bbox, cell, bands, crate::cog::MAX_VALUES_READ, MAX_BYTES)
}

/// [`plan`] with at most `max_values` values in all and `max_bytes` bytes a request.
pub(crate) fn plan_within(bbox: [f64; 4], cell: f64, bands: Vec<String>, max_values: u64, max_bytes: u64) -> Result<BoxGrid, String> {
    let [west, south, east, north] = bbox;
    let (width, height) = (east - west, north - south);
    if !(cell.is_finite() && cell > 0.0) {
        return Err("cellSize is a size in degrees above 0".into());
    }
    // A few units in the last place of the box's coordinates: what subtracting them in binary
    // leaves (10.3 − 10 is 0.3000000000000007), in degrees.
    let slack = |low: f64, high: f64| 8.0 * f64::EPSILON * low.abs().max(high.abs()).max(1.0);
    if cell > width + slack(west, east) || cell > height + slack(south, north) {
        // The box's sides as given, without the digits subtracting leaves (10.3 − 10 is 0.3000000000000007).
        let side = |d: f64| (d * 1e9).round() / 1e9;
        return Err(format!("cellSize ({cell}°) is larger than the box ({}° × {}°): give a smaller one", side(width), side(height)));
    }
    // Whole cells covering the box: a count within that slack of a whole number is that number,
    // and any remainder past it takes one cell more.
    let count = |low: f64, high: f64| {
        let n = (high - low) / cell;
        let whole = n.round();
        (if (n - whole).abs() <= slack(low, high) / cell { whole } else { n.ceil() }).max(1.0)
    };
    let (columns, rows) = (count(west, east), count(south, north));
    let values = columns * rows * bands.len() as f64;
    // Past this, the counts would be written in dozens of digits, or not at all (infinite).
    if !values.is_finite() || values >= 1e18 {
        return Err("cellSize is too small to count the box's cells: take a larger cellSize".into());
    }
    if values > max_values as f64 {
        return Err(format!(
            "the box is {columns} × {rows} cells of {} band(s), {values} values: more than the {max_values} one read takes; take a smaller box or a larger cellSize",
            bands.len()
        ));
    }
    let pixel = bands.len() as u64 * VALUE_BYTES;
    if pixel == 0 || pixel > max_bytes {
        return Err(format!("{} band(s) are more than one request to Earth Engine answers: give fewer bands", bands.len()));
    }
    // Within the value cap, both fit in u32.
    let (columns, rows) = (columns as u32, rows as u32);
    let most = max_bytes / pixel;
    let wide = u64::from(columns).min(MAX_SIDE).min(most).max(1);
    let tall = (most / wide).min(MAX_SIDE).min(u64::from(rows)).max(1);
    let (wide, tall) = (wide as u32, tall as u32);
    let mut tiles = Vec::new();
    for row in (0..rows).step_by(tall as usize) {
        for column in (0..columns).step_by(wide as usize) {
            tiles.push(Tile { column, row, columns: wide.min(columns - column), rows: tall.min(rows - row) });
        }
    }
    Ok(BoxGrid { west, north, cell, columns, rows, bands, tiles })
}

/// The REST name of an asset ID, as Earth Engine's own libraries make it: a `projects/…/assets/…`
/// name as it is, another ID under a project or user in the legacy assets, and any other in the
/// public catalogue (`USGS/SRTMGL1_003`).
pub fn asset_name(id: &str) -> String {
    let parts: Vec<&str> = id.split('/').collect();
    match parts.as_slice() {
        ["projects", _, "assets", _, ..] => id.to_string(),
        ["projects" | "users", ..] => format!("projects/earthengine-legacy/assets/{id}"),
        _ => format!("projects/earthengine-public/assets/{id}"),
    }
}

/// Where the pixels of `image` are asked for: an asset's at the asset, a computation's in `project`.
pub fn pixels_url(image: &Image, project: &str) -> String {
    let api = crate::ee_maps::api();
    match image {
        Image::Asset(id) => format!("{api}/v1/{}:getPixels", asset_name(id)),
        Image::Expression(_) => format!("{api}/v1/projects/{project}/image:computePixels"),
    }
}

/// Where `tile` of `grid` starts: its west and north edges, in degrees.
fn corner(grid: &BoxGrid, tile: &Tile) -> (f64, f64) {
    (grid.west + f64::from(tile.column) * grid.cell, grid.north - f64::from(tile.row) * grid.cell)
}

/// The request's body for `tile` of `grid`: `image`'s bands as a GeoTIFF, on the grid's cells in
/// longitude/latitude. A computation goes with each request (an asset is in the address).
pub fn pixels_request(image: &Image, grid: &BoxGrid, tile: &Tile) -> String {
    let (x, y) = corner(grid, tile);
    let body = json!({
        "fileFormat": "GEO_TIFF",
        "bandIds": grid.bands,
        "grid": {
            "dimensions": {"width": tile.columns, "height": tile.rows},
            "affineTransform": {"scaleX": grid.cell, "shearX": 0.0, "translateX": x, "shearY": 0.0, "scaleY": -grid.cell, "translateY": y},
            "crsCode": "EPSG:4326",
        },
    });
    match image {
        Image::Asset(_) => body.to_string(),
        Image::Expression(graph) => crate::ee_maps::with_expression(graph, &body),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};

    use super::{BoxGrid, Image, Tile};
    use crate::ee_auth::SignIn;

    /// The most bytes an answer may have: a request's most values, and room for the GeoTIFF's tags.
    const ANSWER_BYTES: usize = (super::MAX_BYTES + (1 << 20)) as usize;

    /// How long one request for a stored asset may take: its answer may hold 48 MiB.
    const ASSET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

    /// How long one request for a computation may take: past the 5 minutes Earth Engine computes
    /// for, so its own message says a computation timed out.
    const EXPRESSION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(360);

    /// Reads `grid` of `image` in the project of `sign_in`, one request after another, and puts it
    /// together in one raster whose bands take the names asked. Each answer is checked against
    /// its request (size, bands, placement, coordinate system) and dropped once placed; what
    /// reading the answers rounded or left out is kept on the whole. Refused with HTTP 401, the
    /// token is renewed once for the whole box. With the raster, the requests sent (a renewed one
    /// twice).
    pub fn read_box(sign_in: &SignIn, image: &Image, grid: &BoxGrid) -> Result<(Raster, usize), String> {
        let wait = match image {
            Image::Asset(_) => ASSET_TIMEOUT,
            Image::Expression(_) => EXPRESSION_TIMEOUT,
        };
        read_box_using(sign_in, image, grid, &mut |url, project, auth, body| post_file(wait, url, project, auth, body), &mut |url, body| {
            crate::arcgis_auth::post_form_to("Google", url, body)
        })
    }

    /// The status and body of a JSON POST to `url` for `project` with `authorization`, its answer
    /// a file, waited for at most `wait`. A public asset's address names no project, so
    /// `X-Goog-User-Project` names the one whose quota the request counts against.
    fn post_file(wait: std::time::Duration, url: &str, project: &str, authorization: &str, body: &str) -> Result<(u16, Vec<u8>), String> {
        let resp = agent()
            .post(url)
            .config()
            .timeout_global(Some(wait))
            .build()
            .header("Authorization", authorization)
            .header("X-Goog-User-Project", project)
            .header("Content-Type", "application/json")
            .send(body)
            .map_err(|e| format!("couldn't reach Earth Engine: {e}"))?;
        let status = resp.status().as_u16();
        Ok((status, crate::cache::read_bounded(resp.into_body(), ANSWER_BYTES)?))
    }

    /// The agent of pixel requests: as `arcgis_auth`'s; each request sets its own wait.
    fn agent() -> &'static ureq::Agent {
        static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
        AGENT.get_or_init(|| {
            let config = ureq::Agent::config_builder()
                .tls_config(rustgis_data::http::tls_config())
                .http_status_as_error(false)
                .timeout_global(Some(ASSET_TIMEOUT))
                .user_agent(concat!("RustGIS/", env!("CARGO_PKG_VERSION"), " (+https://rustgis.app)"))
                .proxy(None)
                .max_redirects(0)
                .max_idle_connections(0)
                .build();
            crate::cache::checked_local_agent(config)
        })
    }

    /// [`read_box`], its requests sent by `post` (Earth Engine's: address, project, authorization
    /// and body) and `renew` (the token endpoint's). Counts the requests as progress and looks at
    /// Cancel before each and after each answer is placed; each blocking request itself has no check
    /// inside it.
    pub(crate) fn read_box_using(
        sign_in: &SignIn,
        image: &Image,
        grid: &BoxGrid,
        post: &mut dyn FnMut(&str, &str, &str, &str) -> Result<(u16, Vec<u8>), String>,
        renew: &mut dyn FnMut(&str, &str) -> Result<Vec<u8>, String>,
    ) -> Result<(Raster, usize), String> {
        let stop = |e: rustgis_data::DataError| e.to_string();
        rustgis_data::progress::check().map_err(stop)?;
        let url = super::pixels_url(image, sign_in.project());
        let name = match image {
            Image::Asset(id) => id.rsplit('/').next().unwrap_or(id),
            Image::Expression(_) => "computed",
        };
        rustgis_data::progress::begin(grid.tiles.len());
        let (mut renewed, mut sent) = (false, 0);
        // What reading the answers rounded (by band) and left out.
        let (mut rounded, mut rounded_some, mut lost) = (Vec::<u64>::new(), Vec::<bool>::new(), rustgis_data::loss::Notes::new());
        // The first answer's coordinate system, no-data, colours and type, and the bands put together.
        let mut whole: Option<((Crs, Option<f64>, ColorHint, String), Vec<Vec<f32>>)> = None;
        for tile in &grid.tiles {
            let body = super::pixels_request(image, grid, tile);
            let send = &mut |url: &str, auth: &str, body: &str| {
                sent += 1;
                post(url, sign_in.project(), auth, body)
            };
            let answer = crate::ee_maps::post_renewing(sign_in, &url, &body, &mut renewed, send, renew)?;
            let mut part = answered(&answer, name, grid, tile)?;
            drop(answer);
            if grid.tiles.len() == 1 {
                rustgis_data::progress::step(1).map_err(stop)?;
                for (band, asked) in part.bands.iter_mut().zip(&grid.bands) {
                    band.name.clone_from(asked);
                }
                return Ok((part, sent));
            }
            for (i, n) in part.rounded.iter().enumerate() {
                rounded.resize(rounded.len().max(i + 1), 0);
                rounded[i] += n;
            }
            for (i, some) in part.rounded_some.iter().enumerate() {
                rounded_some.resize(rounded_some.len().max(i + 1), false);
                rounded_some[i] |= some;
            }
            for note in std::mem::take(&mut part.lost) {
                if !lost.contains(&note) {
                    lost.push(note);
                }
            }
            let ((_, nodata, _, _), bands) = whole.get_or_insert_with(|| {
                let cells = grid.columns as usize * grid.rows as usize;
                ((part.crs, part.nodata, part.color.clone(), part.data_type.clone()), vec![vec![f32::NAN; cells]; grid.bands.len()])
            });
            if nodata.map(f64::to_bits) != part.nodata.map(f64::to_bits) {
                return Err(format!(
                    "Earth Engine answered one part of the box with no-data {nodata:?} and another with {:?}: the box isn't added",
                    part.nodata
                ));
            }
            place(bands, &mut part, grid, tile)?;
            rustgis_data::progress::step(1).map_err(stop)?;
        }
        let ((crs, nodata, color, data_type), bands) = whole.ok_or("the box has no cells")?;
        let transform = GeoTransform { origin_x: grid.west, origin_y: grid.north, pixel_width: grid.cell, pixel_height: -grid.cell };
        let mut r =
            Raster::new(name, grid.columns, grid.rows, bands, transform, crs, nodata, color, data_type).map_err(|e| e.to_string())?;
        for (band, asked) in r.bands.iter_mut().zip(&grid.bands) {
            band.name.clone_from(asked);
        }
        (r.rounded, r.rounded_some, r.lost) = (rounded, rounded_some, lost);
        Ok((r, sent))
    }

    /// The raster of `answer`, checked to be `tile` of `grid` as asked.
    fn answered(answer: &[u8], name: &str, grid: &BoxGrid, tile: &Tile) -> Result<Raster, String> {
        let r = geotiff::read(std::io::Cursor::new(answer), name)
            .map_err(|e| format!("Earth Engine's answer isn't a GeoTIFF that can be read ({e}): the box isn't added"))?;
        let (x, y) = super::corner(grid, tile);
        let t = &r.transform;
        let near = |a: f64, b: f64| (a - b).abs() <= grid.cell * 1e-6;
        let placed = near(t.origin_x, x) && near(t.origin_y, y) && near(t.pixel_width, grid.cell) && near(t.pixel_height, -grid.cell);
        if r.width != tile.columns || r.height != tile.rows || r.bands.len() != grid.bands.len() || !placed || r.crs.epsg() != 4326 {
            return Err(format!(
                "Earth Engine answered {} × {} cells of {} band(s) from ({}, {}) in EPSG:{}, for {} × {} cells of {} band(s) from ({x}, {y}) in EPSG:4326: the box isn't added",
                r.width,
                r.height,
                r.bands.len(),
                t.origin_x,
                t.origin_y,
                r.crs.epsg(),
                tile.columns,
                tile.rows,
                grid.bands.len()
            ));
        }
        Ok(r)
    }

    /// Copies `part`, `tile` of `grid`, into the whole's `bands`, emptying `part`'s as it goes.
    fn place(bands: &mut [Vec<f32>], part: &mut Raster, grid: &BoxGrid, tile: &Tile) -> Result<(), String> {
        let (wide, columns) = (tile.columns as usize, grid.columns as usize);
        for (into, from) in bands.iter_mut().zip(part.bands.iter_mut()) {
            let from = std::mem::take(&mut from.data);
            for (y, row) in from.chunks_exact(wide).enumerate() {
                let start = (tile.row as usize + y) * columns + tile.column as usize;
                into.get_mut(start..start + wide).ok_or("a part of the box falls outside it")?.copy_from_slice(row);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
