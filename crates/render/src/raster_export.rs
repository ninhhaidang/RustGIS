//! Export a styled raster as Web Mercator PNG or lossless WebP tiles in a PMTiles archive.

use rustgis_data::capped::Limit;
use rustgis_geom::{Coord, MERCATOR_R, extent_to_merc};
use rustgis_map::{camera::Camera, projection::Flat, raster::RasterLayer};
use serde_json::json;
use tiny_skia::Pixmap;

use crate::rustgis_tiles::pmtiles::{self, NewArchive, TileType};
use crate::{View, raster};

const MAX_TILES: u64 = 512;
const MAX_BYTES: usize = 64 * 1024 * 1024;
const TILE_SIZE: u32 = 256;
const MAX_LAT: f64 = 85.051_128_779_806_6;
/// Said of an archive with no tile to hold.
const NO_VISIBLE_PIXELS: &str = "the raster has no visible pixels in the requested tiles";
/// Waits in a row that bring nothing new before an export stops waiting for them.
const IDLE_WAITS: usize = 6;

/// Half-open tile interval, retaining a tile for a zero-width extent.
fn tile_range(start: f64, end: f64, n: u32) -> (u32, u32) {
    let first = ((start * f64::from(n)).floor() as i64).clamp(0, i64::from(n) - 1) as u32;
    // One representable step absorbs projection rounding at an exact tile boundary.
    let last = ((end * f64::from(n)).next_down().ceil() as i64 - 1).clamp(i64::from(first), i64::from(n) - 1) as u32;
    (first, last)
}

/// Raster pixels are rendered with the same style and resampling as the map.
pub fn export(layer: &RasterLayer, min_zoom: u8, max_zoom: u8, opacity: f32) -> Result<Vec<u8>, String> {
    export_within(layer, layer.anonymous, None, min_zoom..=max_zoom, opacity, false, &Limit::none())
}

/// Refuses for web tiles a layer whose `tone` is masked (#5200): a mask's edge fades over millimetres
/// of the page, which a tile hasn't, and toned whole the tiles would show what the map doesn't.
pub fn whole_tone(tone: Option<&rustgis_map::effects::Tone>) -> Result<(), String> {
    let Some(mask) = tone.and_then(rustgis_map::effects::Tone::mask_layer) else { return Ok(()) };
    Err(format!(
        "the layer's tone is masked by the polygons of '{mask}', which web tiles can't take: take the mask off (layer.tone with \"mask\": null), or the tone (\"reset\": true), before exporting tiles"
    ))
}

/// [`export`] with a choice of lossless WebP instead of PNG and the archive held to `limit`:
/// no tile is drawn after the one that passes it
/// ([`Limit::passed`] then says so). `anonymous` also honors the parent
/// [`rustgis_map::Layer::anonymous`] flag so in-place COG reads match the map render path even
/// when only the layer flag is set, and `tone` is the layer's own ([`rustgis_map::Layer::tone`]).
pub fn export_within(
    layer: &RasterLayer,
    anonymous: bool,
    tone: Option<&rustgis_map::effects::Tone>,
    zooms: std::ops::RangeInclusive<u8>,
    opacity: f32,
    webp: bool,
    limit: &Limit,
) -> Result<Vec<u8>, String> {
    if zooms.is_empty() || *zooms.end() > 16 {
        return Err("zoom range must satisfy 0 <= minZoom <= maxZoom <= 16".into());
    }
    #[cfg(not(target_arch = "wasm32"))]
    let mut reading;
    #[cfg(not(target_arch = "wasm32"))]
    let layer = if layer.overview_reading() {
        reading = layer.clone();
        reading.wait_for_overview()?;
        &reading
    } else {
        layer
    };
    let r = layer
        .preview_ok("export resolves the held grid and reports overview loss")
        .map(std::sync::Arc::as_ref)
        .ok_or("the raster's pixels are not loaded")?;
    r.require_coordinates_coded()?;
    // Web map tiles are places on the globe, where a local engineering drawing has none (#1971).
    if r.crs == rustgis_data::raster::Crs::Engineering {
        return Err(
            "the raster is a local engineering drawing, with no place on the globe for web map tiles; Export Map (share.exportMap) writes what the map shows of it as an image"
                .into(),
        );
    }
    if layer.style.dra || layer.style.rotation.rem_euclid(360.0) != 0.0 {
        return Err("turn off dynamic range adjustment and raster rotation before exporting tiles".into());
    }
    whole_tone(tone)?;
    if matches!(layer.style.renderer, rustgis_map::raster::RasterRenderer::ShadedRelief { rock_hachures: Some(_), .. }) {
        return Err(
            "the layer has rock hachures, which web tiles can't take: take them off (raster.symbology with \"type\": \"shadedRelief\", \"rockHachures\": false, and the relief's ramp, azimuth, altitude and zFactor) before exporting tiles"
                .into(),
        );
    }
    let e = r.extent();
    if e.is_empty()
        || ![e.min_x, e.min_y, e.max_x, e.max_y].iter().all(|x| x.is_finite())
        || e.min_x < -180.0
        || e.max_x > 180.0
        || e.max_y < -MAX_LAT
        || e.min_y > MAX_LAT
    {
        return Err("the raster must have bounds within one Web Mercator world".into());
    }
    let e = rustgis_geom::Extent::new(e.min_x, e.min_y.max(-MAX_LAT), e.max_x, e.max_y.min(MAX_LAT));
    let m = extent_to_merc(&e);
    let half = std::f64::consts::PI * MERCATOR_R;
    let mut ranges = Vec::new();
    let mut count = 0u64;
    for z in zooms {
        let n = 1u32 << z;
        let (x0, x1) = tile_range((m.min_x + half) / (2.0 * half), (m.max_x + half) / (2.0 * half), n);
        let (y0, y1) = tile_range((half - m.max_y) / (2.0 * half), (half - m.min_y) / (2.0 * half), n);
        count = count.saturating_add(u64::from(x1 - x0 + 1) * u64::from(y1 - y0 + 1));
        if count > MAX_TILES {
            return Err(format!("raster export exceeds {MAX_TILES} tiles; reduce the zoom range or raster extent"));
        }
        ranges.push((z, x0, x1, y0, y1));
    }
    // Wholly transparent, no tile has a pixel to show: none is drawn, nor its light worked out.
    if opacity <= 0.0 {
        return Err(NO_VISIBLE_PIXELS.into());
    }
    let tone = crate::post::Adjust::of(tone);
    let stats = layer.masked_stats();
    // Its cast shadows, sky and texture, waited for; ones that can't be drawn leave the archive unwritten,
    // as a part drawn from less than it needs does.
    let lit = |got: rustgis_map::raster::CastShadows, what: &str| match got {
        rustgis_map::raster::CastShadows::Ready(grid) => Ok(Some(grid)),
        rustgis_map::raster::CastShadows::Unavailable(why) => Err(format!("{}: {why}, so the archive isn't written", r.name)),
        // Only when the run is cancelled: nothing is written.
        rustgis_map::raster::CastShadows::Pending => {
            Err(format!("{}: its {what} worked out (the export was cancelled), so the archive isn't written", r.name))
        }
        rustgis_map::raster::CastShadows::None => Ok(None),
    };
    let shadow = lit(layer.cast_shadows(true, (u64::MAX, u64::MAX), || {}), "cast shadows weren't")?;
    let sky = lit(layer.sky_view(true, (u64::MAX, u64::MAX), || {}), "sky visibility wasn't")?;
    let turns = lit(layer.light_turns(true, (u64::MAX, u64::MAX), || {}), "light's turns toward the landforms weren't")?;
    let texture = lit(layer.texture_light(true, (u64::MAX, u64::MAX), || {}), "texture wasn't")?;
    let light = raster::Lights {
        shadow: shadow.as_deref().map(Vec::as_slice),
        sky: sky.as_deref().map(Vec::as_slice),
        texture: texture.as_deref().map(Vec::as_slice),
        water: None,
        turns: turns.as_deref().map(Vec::as_slice),
        z_pixel_m: None,
    };
    // A raster read in place waits for its tiles natively, two minutes at most in all.
    let deadline = web_time::Instant::now() + rustgis_data::raster::IN_PLACE_WAIT;
    // In the order the archive holds them, so each goes straight into it.
    let mut places: Vec<(u64, u8, u32, u32)> = ranges
        .into_iter()
        .flat_map(|(z, x0, x1, y0, y1)| (y0..=y1).flat_map(move |y| (x0..=x1).map(move |x| (pmtiles::tile_id(z, x, y), z, x, y))))
        .collect();
    places.sort_unstable();
    let mut archive = pmtiles::Builder::new(limit);
    let mut bytes = 0usize;
    for (_, z, x, y) in places {
        let size = 2.0 * half / f64::from(1u32 << z);
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        if crate::cancel::requested() {
            return Err(rustgis_data::DataError::Cancelled.to_string());
        }
        let center = Coord::new(-half + (f64::from(x) + 0.5) * size, half - (f64::from(y) + 0.5) * size);
        let view = View { width: 256.0, height: 256.0, pixels_per_point: 1.0, camera: Camera::new(center, size / 256.0), sky: false };
        let place = raster::Place::Flat(&Flat::Mercator, "EPSG:3857");
        let stats = stats.as_deref().map(Vec::as_slice);
        let mut image = Pixmap::new(TILE_SIZE, TILE_SIZE).ok_or("couldn't allocate a raster tile")?;
        let address = layer.path.as_deref().filter(|_| layer.reads_in_place()).map(|a| {
            if anonymous || layer.anonymous {
                std::borrow::Cow::Owned(crate::rustgis_tiles::s3::anonymous_once(a))
            } else {
                std::borrow::Cow::Borrowed(a)
            }
        });
        match address.as_deref() {
            // Read in place: at the tile's level, once its parts have arrived (natively;
            // the browser draws what has).
            Some(address) => {
                let mut idle = 0;
                loop {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    if crate::cancel::requested() {
                        return Err(rustgis_data::DataError::Cancelled.to_string());
                    }
                    let drawn_at = crate::rustgis_tiles::cache::generation();
                    match raster::draw_in_place(&mut image, address, r, &layer.style, stats, &view, opacity, true, place, light) {
                        Ok(false) => break,
                        Ok(true) => {}
                        // Drawn from less than the tile needs: not written in its place.
                        Err(e) => return Err(format!("{}: {e}, so the archive isn't written", r.name)),
                    }
                    // An archive of the overview where the image is wanted isn't written.
                    let left = deadline.saturating_duration_since(web_time::Instant::now());
                    if cfg!(target_arch = "wasm32") {
                        return Err(format!(
                            "{}: its tiles are still being read (this export asked for the rest): export again once they are in",
                            r.name
                        ));
                    }
                    if left.is_zero() || idle >= IDLE_WAITS {
                        return Err(format!("{}: its tiles didn't all arrive, so the archive isn't written", r.name));
                    }
                    crate::rustgis_tiles::cache::wait_for_news_unless(drawn_at, left.min(web_time::Duration::from_secs(30)), || {
                        crate::cancel::requested() || rustgis_data::progress::check().is_err()
                    });
                    if crate::rustgis_tiles::cache::generation() == drawn_at {
                        idle += 1;
                    } else {
                        idle = 0;
                    }
                    image.fill(tiny_skia::Color::TRANSPARENT);
                }
            }
            None => raster::draw(&mut image, r, &layer.style, stats, &view, opacity, true, place, light),
        }
        if let Some(t) = tone {
            t.pixels(&mut image, |_| 255);
        }
        if image.data().as_chunks::<4>().0.iter().all(|pixel| pixel[3] == 0) {
            continue;
        }
        let tile = if webp {
            // Like PNG, WebP takes straight alpha. Consume this one 256 × 256
            // pixmap in place; the next tile checks Cancel before it draws.
            let mut out = Vec::new();
            image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                .encode(&image.take_demultiplied(), TILE_SIZE, TILE_SIZE, image::ExtendedColorType::Rgba8)
                .map_err(|e| format!("couldn't encode a WebP tile: {e}"))?;
            out
        } else {
            image.encode_png().map_err(|e| format!("couldn't encode a raster tile: {e}"))?
        };
        bytes = bytes.checked_add(tile.len()).ok_or("raster tile data is too large")?;
        if bytes > MAX_BYTES {
            return Err("raster export exceeds 64 MiB of tile data; reduce the zoom range or raster extent".into());
        }
        archive.push(z, x, y, &tile)?;
    }
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    if crate::cancel::requested() {
        return Err(rustgis_data::DataError::Cancelled.to_string());
    }
    if archive.is_empty() {
        return Err(NO_VISIBLE_PIXELS.into());
    }
    archive.finish(&NewArchive {
        tile_type: if webp { TileType::Webp } else { TileType::Png },
        gzipped_tiles: false,
        bounds: [e.min_x, e.min_y, e.max_x, e.max_y],
        metadata: json!({"name": r.name}),
    })
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::rustgis_tiles::cache::{self, Payload, State, Want};
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

    #[test]
    fn cancelling_a_pending_raster_read_returns_no_archive() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        struct Probe(Arc<AtomicBool>);
        impl rustgis_data::progress::Probe for Probe {
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::Relaxed)
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let address = "https://tiles.test/waits/cancelled-raster.tif";
        let fetch = crate::tiles::tests::hold_fetch(&format!("{address}{}0-65535", cache::RANGE));
        let mut overview = Raster::new(
            "pending",
            4,
            4,
            vec![(0..16).map(|v| v as f32).collect()],
            GeoTransform { origin_x: -180.0, origin_y: 80.0, pixel_width: 90.0, pixel_height: -40.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        overview.overview = Some((4096, 4096));
        let layer = RasterLayer::in_place(overview, address);
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = flag.clone();
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _probe = rustgis_data::progress::install(Some(Arc::new(Probe(flag))));
            tx.send(export(&layer, 0, 0, 1.0)).unwrap();
        });
        let done = fetch.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        cancel.store(true, Ordering::Relaxed);
        // test-wait: export cancellation must complete while the raster header remains held.
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        done(Err("test fetch released".into()));
        assert_eq!(result.unwrap(), Err(rustgis_data::DataError::Cancelled.to_string()));
        worker.join().unwrap();
    }

    #[test]
    fn tile_ranges_respect_exact_and_near_boundaries() {
        let n = 65_536;
        let start = 1000.0 / f64::from(n);
        let end = 1022.0 / f64::from(n);
        assert_eq!(tile_range(start, end, n), (1000, 1021));
        assert_eq!(tile_range(start, 1022.0_f64.next_up() / f64::from(n), n), (1000, 1021));
        assert_eq!(tile_range(start, end + 1e-12, n), (1000, 1022));
        assert_eq!(tile_range(start, end - 1e-12, n), (1000, 1021));
        assert_eq!(tile_range(start, start, n), (1000, 1000));
        let (first, last) = tile_range(start, end, n);
        assert_eq!((last - first + 1).pow(2), 484);
    }

    /// A raster read in place whose image can't be read isn't exported from its overview.
    #[test]
    fn an_in_place_raster_unread_is_not_exported_from_its_overview() {
        let mut overview = Raster::new(
            "gone",
            4,
            4,
            vec![(0..16).map(|v| v as f32).collect()],
            GeoTransform { origin_x: -180.0, origin_y: 80.0, pixel_width: 90.0, pixel_height: -40.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap_or_else(|e| panic!("{e}"));
        overview.overview = Some((4096, 4096));
        let layer = RasterLayer::in_place(overview, "http://127.0.0.1:9/gone.tif");
        let e = export(&layer, 2, 2, 1.0).err().unwrap_or_else(|| panic!("an archive of the overview"));
        assert!(e.contains("the archive isn't written"), "{e}");
        // With cast shadows, which only the whole image could have: refused for them, and said.
        let mut layer = layer;
        layer.style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 315.0,
            altitude: 30.0,
            z_factor: 1.0,
            shadow: 1.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        let e = export(&layer, 2, 2, 1.0).err().unwrap_or_else(|| panic!("an archive without its shadows"));
        assert!(e.contains("cast shadows") && e.contains("read in place"), "{e}");
    }

    #[test]
    fn rock_hachures_are_refused_by_tile_export() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -0.5 };
        let raster = Raster::new("dem", 2, 2, vec![vec![0.0, 1.0, 2.0, 3.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let mut layer = RasterLayer::from_path(raster, "dem.tif");
        layer.style.renderer = rustgis_map::raster::RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 315.0,
            altitude: 45.0,
            z_factor: 1.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: Some(rustgis_map::raster::RockHachures::DEFAULT),
            stops: None,
        };
        let e = export(&layer, 0, 0, 1.0).err().unwrap_or_else(|| panic!("hachured layer exported"));
        assert!(e.contains("rock hachures"), "{e}");
    }

    /// An export cancelled while it waits for a layer's cast shadows writes nothing, and says why.
    #[test]
    fn a_cancelled_wait_for_cast_shadows_writes_no_archive() {
        struct Cancelled;
        impl rustgis_data::progress::Probe for Cancelled {
            fn cancelled(&self) -> bool {
                true
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let n = 1500u32;
        let data: Vec<f32> = (0..n * n).map(|i| (i % n) as f32 * 0.01).collect();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0 / f64::from(n), pixel_height: -1.0 / f64::from(n) };
        let raster =
            Raster::new("plain", n, n, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap_or_else(|e| panic!("{e}"));
        let mut layer = RasterLayer::from_path(raster, "plain.tif");
        layer.style.renderer = rustgis_map::RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth: 90.0,
            altitude: 2.0,
            z_factor: 1.0,
            shadow: 1.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        let _cancelled = rustgis_data::progress::install(Some(std::sync::Arc::new(Cancelled)));
        let e = export(&layer, 0, 0, 1.0).err().unwrap_or_else(|| panic!("an archive without its shadows"));
        assert!(e.contains("cancelled") && e.contains("isn't written"), "{e}");
    }

    #[test]
    fn exports_png_tiles_and_rejects_unbounded_or_unsupported_requests() {
        let raster = Raster::new(
            "test",
            4,
            4,
            vec![(0..16).map(|v| v as f32).collect()],
            GeoTransform { origin_x: -180.0, origin_y: 80.0, pixel_width: 90.0, pixel_height: -40.0 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let mut layer = RasterLayer::from_path(raster, "test.tif");
        let data = export(&layer, 0, 1, 1.0).unwrap_or_else(|e| panic!("{e}"));
        let path = std::env::temp_dir().join(format!("rustgis-raster-tiles-{}.pmtiles", std::process::id()));
        std::fs::write(&path, data).unwrap_or_else(|e| panic!("{e}"));
        let archive = path.to_string_lossy();
        let info = pmtiles::info_blocking(&archive, std::time::Duration::from_secs(10)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(info.tile_type, TileType::Png);
        assert_eq!((info.min_zoom, info.max_zoom), (0, 1));
        let url = format!("pmtiles:0/0/0@{archive}");
        let _ = cache::get(&url, Want::Image);
        cache::wait(web_time::Duration::from_secs(10));
        let State::Ready(payload) = cache::get(&url, Want::Image) else { panic!("tile did not load") };
        let Payload::Image(image) = payload.as_ref() else { panic!("tile was not an image") };
        assert_eq!((image.width(), image.height()), (256, 256));
        assert!(image.data().as_chunks::<4>().0.iter().any(|p| p[3] != 0));
        let faded_path = std::env::temp_dir().join(format!("rustgis-raster-tiles-faded-{}.pmtiles", std::process::id()));
        std::fs::write(&faded_path, export(&layer, 0, 0, 0.25).unwrap_or_else(|e| panic!("{e}"))).unwrap_or_else(|e| panic!("{e}"));
        let faded_url = format!("pmtiles:0/0/0@{}", faded_path.display());
        let _ = cache::get(&faded_url, Want::Image);
        cache::wait(web_time::Duration::from_secs(10));
        let State::Ready(faded) = cache::get(&faded_url, Want::Image) else { panic!("faded tile did not load") };
        let Payload::Image(faded) = faded.as_ref() else { panic!("faded tile was not an image") };
        let original_alpha = image.data().as_chunks::<4>().0.iter().map(|p| p[3]).max().unwrap_or_default();
        let faded_alpha = faded.data().as_chunks::<4>().0.iter().map(|p| p[3]).max().unwrap_or_default();
        assert_eq!(original_alpha, 255);
        assert!((63..=64).contains(&faded_alpha), "faded alpha: {faded_alpha}");
        // The archive reader and the tile decoder must agree with the format.
        // Compare every pixel including transparent margins and partial alpha.
        let webp_path = std::env::temp_dir().join(format!("rustgis-raster-tiles-webp-{}.pmtiles", std::process::id()));
        let bytes = export_within(&layer, false, None, 0..=1, 0.25, true, &Limit::none()).unwrap();
        std::fs::write(&webp_path, bytes).unwrap();
        let webp = webp_path.to_string_lossy();
        let info = pmtiles::info_blocking(&webp, std::time::Duration::from_secs(10)).unwrap();
        assert_eq!((info.tile_type, info.min_zoom, info.max_zoom), (TileType::Webp, 0, 1));
        let url = format!("pmtiles:0/0/0@{webp}");
        let _ = cache::get(&url, Want::Image);
        cache::wait(web_time::Duration::from_secs(10));
        let State::Ready(tile) = cache::get(&url, Want::Image) else { panic!("WebP tile did not load") };
        let Payload::Image(webp) = tile.as_ref() else { panic!("WebP tile was not an image") };
        assert!(webp.data() == faded.data(), "lossless WebP and PNG must display the same pixels");
        let _ = std::fs::remove_file(webp_path);
        assert!(export(&layer, 3, 2, 1.0).is_err());
        assert!(export(&layer, 0, 16, 1.0).is_err());
        layer.style.mask.min = Some(100.0);
        layer.style.mask.max = Some(200.0);
        assert!(export(&layer, 0, 0, 1.0).is_err());
        layer.style.mask = Default::default();
        layer.style.dra = true;
        assert!(export(&layer, 0, 0, 1.0).is_err());
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(faded_path);
    }
}
