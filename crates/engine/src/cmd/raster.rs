//! The Style and Data tabs for raster layers: Rendering (symbology, stretch, DRA, resampling, band
//! combination), Enhancement (brightness, contrast, gamma), plus raster info and export.

use std::path::Path;
use std::sync::Arc;

use rustgis_data::capped::Limit;
use rustgis_data::raster::{self, Raster};
use rustgis_geom::Extent;
use rustgis_map::curve::{self, Channel, ToneCurve};
use rustgis_map::raster::{
    BroughtIn, Flats, GENERALIZE_MAX, Normalizer, Ranged, RasterLayer, RasterMask, RasterRenderer, RasterStops, RasterStyle, ReliefTones,
    Resampling, Rock, RockHachures, Stretch, ZAdjust, classify_manual, classify_masked, short_num, unique_values,
};
use rustgis_map::{ClassMethod, Ramp, RasterDefaults};
use serde_json::{Value, json};

use super::{b, f, kept, ps, uint};
use crate::notice_text::NoticeText;
use crate::{CmdResult, CommandSpec as C, OnACopy, Session};
use rustgis_data::raster::pam::Scaling;

#[cfg(not(target_arch = "wasm32"))]
mod export_full;

/// Largest file opened from its contents in the browser, in bytes.
pub const MAX_BROWSER_UPLOAD_BYTES: usize = 256 << 20;

/// Largest file opened from its contents (a browser upload): 512 MiB, or 256 MiB in the browser.
#[cfg(not(target_arch = "wasm32"))]
pub const MAX_UPLOAD_BYTES: usize = 512 << 20;
#[cfg(target_arch = "wasm32")]
pub const MAX_UPLOAD_BYTES: usize = MAX_BROWSER_UPLOAD_BYTES;

pub(crate) const JPEG2000_WEB_LIMITATION: &str = "JPEG 2000 opens in the desktop app, through GDAL; the web app reads GeoTIFFs";

pub(crate) const OVERVIEW_PENDING: &str = "the raster overview is still being read";

/// A raster layer's pixels, or why it has none, each said the same way wherever pixels are read:
/// its overview still being read (a preview's or a web address's), the read that failed (its
/// overview cancelled), or none loaded; no raster layer at all is what `missing` says.
pub(crate) fn pixels_of(
    layer: Option<&RasterLayer>,
    name: &str,
    reason: &'static str,
    missing: impl FnOnce() -> String,
) -> Result<Arc<Raster>, String> {
    let Some(rl) = layer else { return Err(missing()) };
    if let Some(data) = rl.preview_ok(reason) {
        return Ok(data.clone());
    }
    Err(if rl.overview_reading() {
        format!("{name}: {OVERVIEW_PENDING}")
    } else if let Some(error) = &rl.error {
        format!("{name}: {error}")
    } else {
        format!("{name}: the raster's pixels are not loaded. Use Reload Data")
    })
}

/// One classified loss per operation, with the original and used grids of the inputs it names.
/// The key identifies one source even when the operation uses it more than once.
pub(crate) fn overview_inputs<'a, K: Eq + std::hash::Hash>(
    inputs: impl IntoIterator<Item = (K, &'a str, &'a Raster)>,
) -> Option<NoticeText> {
    let mut seen = std::collections::HashSet::new();
    let overview_details = inputs
        .into_iter()
        .filter_map(|(key, name, raster)| {
            let (full_width, full_height) = raster.overview?;
            seen.insert(key).then(|| {
                NoticeText::format(
                    "{name} ({width} × {height} overview of {full_width} × {full_height})",
                    [
                        ("name", name.to_string().into()),
                        ("width", raster.width.to_string().into()),
                        ("height", raster.height.to_string().into()),
                        ("full_width", full_width.to_string().into()),
                        ("full_height", full_height.to_string().into()),
                    ],
                )
            })
        })
        .collect::<Vec<_>>();
    let count = overview_details.len();
    (count != 0).then(|| {
        NoticeText::format(
            if count == 1 {
                "{count} raster input used at reduced resolution: {layers}"
            } else {
                "{count} raster inputs used at reduced resolution: {layers}"
            },
            [("count", count.to_string().into()), ("layers", NoticeText::list_capped(overview_details))],
        )
    })
}

pub(crate) fn need_raster(s: &Session) -> Option<&'static str> {
    match s.active_layer.and_then(|id| s.map().layer(id)) {
        Some(l) if l.raster.as_ref().is_some_and(|r| r.data.is_some()) => None,
        Some(l) if l.raster.as_ref().is_some_and(|r| r.overview_reading()) => Some(OVERVIEW_PENDING),
        Some(l) if l.is_raster() => Some("the raster's data couldn't be read"),
        _ => Some(super::NO_ACTIVE_RASTER),
    }
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("raster.imageGrid", "Original Image Grid", "Analyze › Annotate", crate::image_grid::query)
            .on_a_copy(OnACopy::Yes)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Read Original Image Grid", true, |s, p, _| Ok(crate::image_grid::ahead(s, p).into()))
            .inputs(crate::cmd::Inputs::single_layer).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view()
            .params(r#"{"layer"?:name|id}"#),
        C::new("layer.addDataBytes", "Add Data (from file contents)", "Home › Add", |s, p| {
            super::layer::with_credit(s, p, |s, p| super::qgis::with_style_text(s, p, add_bytes::<MAX_UPLOAD_BYTES>))
        }).roles(&[]).effects(crate::policy::Effects::NONE).param_effects(|p| {
            if bytes_is_jpeg2000(p) {
                crate::policy::Effects::NONE.with(crate::policy::Effect::Files)
            } else {
                crate::policy::Effects::NONE
            }
        })
            .read_ahead("Add Data", true, |_, p, _| {
                // Refused before the bytes are decoded, as Add Data refuses it before its read.
                super::layer::credit_given(p)?;
                Ok(add_bytes_ahead(p).into())
            })
            .params(r#"{"fileName": "name.tif|.tiff|.asc|.grb|.grib|.grb2|.grib2 (GRIB)|.hdf (HDF4, such as MODIS)|.hgt|.dt0|.dt1|.dt2|.geojson|.csv|.dbf|.zip|.kml|.kmz|.gpx|.parquet|.fgb|.gpkg|.las|.laz|.mbtiles|.jp2|.j2k|.dxf|.pdf (JPEG 2000: desktop, through GDAL; PDF: desktop, command line and Python)", "data": base64, "zoom"?: bool, "layer"?: "one layer of a zip, KML or GPX by name, one of an HDF4 file's rasters by name, or a PDF's page number (the first when left out or blank); a GeoParquet's geometry column (as layer.addData)", "name"?: text, "x"?, "y"?, "wkt"?, "crs"?, "encoding"?, "delimiter"?, "paperSpace"?, "blocks"?, "stream"?, "as"?, "pdfLayers"?, "fields"? (as layer.addData), "columns"? (as layer.addData), "credit"? (as layer.addData), "qgisStyleText"?: "a QGIS style (.qml)'s text, applied to the layers the file adds, as Add Data applies a style beside a file (the browser gives a .qml picked with the file this way); only images embedded in it are read", "qgisStyleFile"?: "its file name, for the notice (the file's base name with .qml when left out)", "scaled"?: bool (as layer.addData)}"#),
        C::new("raster.symbology", "Symbology", "Style › Rendering", symbology).when(need_raster).roles(&[]).effects(crate::policy::Effects::NONE).params(
            r##"{"layer"?, "type": "stretch"|"rgb"|"classify"|"unique"|"colormap"|"shadedRelief", "band"?: a whole band number from 1, "ramp"?, "invert"?: bool, "stops"?: [[value, "#RRGGBB"], …] | null (stretch, shadedRelief: colours at fixed values of the band, in its units, 2 to 64 in ascending order, drawn instead of the ramp whatever the stretch, so one height has one colour on every raster: mixed linearly between two stops, the first's below them and the last's above; left out, kept on the same band until a "ramp" or "grey": true is given; the ramp, its "invert" and the stretch wait for null, which draws them again), "stepped"?: bool (with stops: each colour held up to the next stop, unmixed; left out, kept), "classes"?: 1..32, "method"?: "naturalBreaks"|"equalInterval"|"quantile"|"geometricInterval"|"standardDeviation"|"arithmeticProgression"|"headTailBreaks"|"manual", "breaks"?: [numbers] (classify, manual: the classes' upper bounds, closed by the band's largest value; at most 32 classes; "breaks" alone means manual; manual without breaks keeps the layer's Classify breaks on the same band), "azimuth"?, "altitude"?: 0..90, "zFactor"?: 0.001..1000 (shadedRelief: altitude, zFactor, shadow, sky, fill and ambient outside their range are brought into it, and said), "shadow"?: 0..1 (shadedRelief: how dark the shadows the terrain casts are; left out, kept; 0 casts none), "sky"?: 0..1 (shadedRelief: how much the share of the sky each cell sees dims its ambient light; left out, kept; 0 leaves it whole), "texture"?: 0..1|null (shadedRelief: texture shading, Leland Brown's fractional Laplacian of the heights (alpha 0.5, stretched between their 0.5% and 99.5%), multiplying the sun's light as the cast shadows do: valleys dark and ridges light at every scale; worked out once in the background; left out, kept; outside 0 to 1, refused; null or 0, the default: none), "fill"?: 0..1 (shadedRelief: a fill light from the side opposite the sun that lightens the slopes turned toward it; left out, kept; 0 has none), "ambient"?: 0..1|null (shadedRelief: the share of the colour a slope turned fully from the sun keeps; left out, kept; null, the default: 0.25, or 0.5 balanced), "balanced"?: bool (shadedRelief: flat ground keeps the ramp's colour (tinted when sunColor or shadowColor is set) and slopes facing the sun brighten, up to 1.3; left out, kept; false, the default, lights as before), "shadowSoftness"?: 0.5..15|null (shadedRelief: how soft the edges of its cast shadows are, as half the sun's apparent size in degrees; left out, kept; outside 0.5 to 15, refused; null, the default: 5), "aerial"?: 0..1|null (shadedRelief: aerial perspective, low ground on the layer's stretch lit with less contrast and hazed toward #ECECEC, the more the lower; left out, kept; outside 0 to 1, refused; null or 0, the default: none), "terrain"?: -1..1|null (shadedRelief: terrain type, each cell's gradient g reshaped for the sun's light only as tan 30° × (g / tan 30°)^(1 − 0.5 × terrain), steepened at most 8 times: above 0 gentle relief shows, below 0 steep ground stands out; cast shadows, sky, fill light and rock keep the ground's slope; left out, kept; outside -1 to 1, refused; null or 0, the default: lit as before), "flats"?: {"amount"?: 0..1, "size"?: 1..32} | false (shadedRelief: flat ground's detail, each cell's direct light moved by its height above the mean within size cells around it, 40 per unit of height (a metre on most DEMs) within 80, times amount, fading out by 4° of slope; best on a terrain model, as a surface model's trees and roads show too; left out, kept; an object's missing keys keep the current one's, or 1 and 6; amount 0, false or null: none, the default; outside, refused), "generalize"?: 0..10000|null (shadedRelief: generalisation, in metres: the lights read from the slopes (sun, fill light, rock) are worked out from the heights smoothed with a Gaussian of that size, so small landforms fade and large ones stay; the colour ramp keeps each cell's own height; left out, kept; outside 0 to 10000, refused; null or 0, the default: none), "rockHachures"?: {"from"?: 0..89|null, "spacing"?: 0.5..50, "length"?: 0.2..50, "width"?: 0.05..10, "color"?: #RRGGBB} | false (shadedRelief: rock hachures, short strokes run downhill on ground steeper than from degrees (without the Z factor; null, the default: the rock's to, else 40), seeded spacing mm apart on the page (default 1.2) at any scale, each length mm long (default 3) or until the slope falls below from, width points wide (default 0.25), color (default #4A4440); drawn over the relief and under the layers above, vector in PDF and SVG unless the layer is masked or toned; a generalised relief's hachures follow the smoothed heights; not drawn on a raster read in place, and web tiles refuse a layer with them; left out, kept; an object's missing keys keep the current ones or the defaults; false or null, none, the default), "rock"?: {"from"?: 0..90, "to"?: 0..90, "color"?: #RRGGBB} | false (shadedRelief: steep slopes tinted toward a rock colour before the light (after it on a toned relief, so a slope that is fully rock is the rock colour), from the ground's own slope in degrees, without the Z factor: the ramp below from, the colour above to, blended between; left out, kept; an object's missing keys keep the current rock's, or 25, 40 and #B2ACA4; false or null removes it), "adapt"?: 0..45|null (shadedRelief: adapt light to landforms, after Marston and Jenny 2015: the heights generalised with a Gaussian of 8 cells, the light on each cell turned toward its major slope's face or back, whichever is nearer the sun's azimuth, by at most this many degrees, in full from 10° of generalised slope and less on gentler ground, then the turn smoothed over 4 cells, so a ridge along the light is lit across; the fill light turns with the sun, the cast shadows keep the sun's own azimuth; left out, kept; outside 0 to 45, refused; below about a third of a degree, a step of the stored turn, no cell turns; null or 0, the default: one light), "sunColor"?: #RRGGBB|null (shadedRelief: the sun's colour, the direct light's hue, scaled to unit luminance with Rec. 709's weights so on a grey relief it changes the hue and not the brightness (a channel lit past white is brought back toward the colour's grey; a coloured ramp's brightness can change), as #FFFBF3 for a warm sun; left out, kept; black refused, it has no hue to scale; null, the default: white), "shadowColor"?: #RRGGBB|null (shadedRelief: the colour of the light from the sky, the ambient and fill light's hue, scaled likewise, as #95A7BB for a cool shadow; left out, kept; null, the default: white), "zScaling"?: "none"|"adjusted"|null (shadedRelief: "adjusted" lights with a Z factor that grows as the map zooms out, zFactor + p^zPower × zPixelFactor, p being the ground size of a drawn pixel in metres at the view's centre (never below the DEM's cell), so the relief doesn't flatten; applies to the sun's and the fill light, while cast shadows and the sky keep zFactor; left out, kept; null or "none", the default: zFactor at every scale), "zPower"?: 0..2|null (shadedRelief, adjusted: the power of p, default 0.664; refused without "adjusted"), "zPixelFactor"?: 0..1000|null (shadedRelief, adjusted: the term's factor, default 0.024; refused without "adjusted"), "tones"?: {"shadow"?: #RRGGBB, "flat"?: #RRGGBB, "highlight"?: #RRGGBB} | null (shadedRelief, grey: the relief drawn from flat ground to its shadow and its highlight, each mixed in linear light: flat ground draws the flat color (default white) at any sun altitude, a slope turned from the sun goes toward the shadow color (default the flat color at a quarter of its light) and the sun's brightest light toward the highlight color (default white); rock, haze and the layer's enhancements still apply; makes the relief grey, and is refused beside an explicit "ramp", "sunColor" or "shadowColor", which color it too; left out, kept; a new object replaces the whole, a color left out or null is its default; null or false, the default: none), "grey"?: bool (shadedRelief without its colour ramp)}"##,
        ),
        C::new("raster.stretch", "Stretch Type", "Style › Rendering", stretch).inputs(stretch_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_raster)
        .params(r#"{"layer"?, "type": "none"|"minMax"|"custom"|"percentClip"|"standardDeviation"|"histogramEqualize", "low"?, "high"?: percentClip's % at each end (0 to 49; default 0.5), "n"?: standardDeviation's deviations (0.1 to 10; default 2), "min"?, "max"?: custom bounds in the data's units, a number for every band or [red, green, blue] on an RGB layer, null for a band's own (a missing one is the range now drawn; the layer's own on one band), "like"?: raster layer (instead of type: that layer's stretch as fixed bounds, so tiles match at their joins)}"#),
        C::new("raster.dra", "DRA", "Style › Rendering", |s, p| {
            let on = b(p, "on");
            with(s, p, |rl, _| {
                rl.style.dra = on.unwrap_or(!rl.style.dra);
                Ok(())
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_raster)
        .params(r#"{"layer"?, "on"?: bool}"#),
        C::new("raster.mask", "Mask Values", "Style › Rendering", mask).roles(&[]).effects(crate::policy::Effects::NONE).when(need_raster).params(
            r#"{"layer"?, "values"?: [numbers] or "0, 254, 255" (drawn as no data; [] for none), "min"?, "max"?: hide values outside this range (null for no bound), "inside"?: bool (hide those inside it instead), "clear"?: bool}"#,
        ),
        C::new("raster.resampling", "Resampling Type", "Style › Rendering", |s, p| {
            let name = ps(p, "type").ok_or("type is required")?;
            let r = Resampling::from_name(name).ok_or_else(|| format!("unknown resampling '{name}'"))?;
            with(s, p, |rl, _| {
                rl.style.resampling = r;
                Ok(())
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_raster)
        .params(r#"{"layer"?, "type": "nearest"|"bilinear"}"#),
        C::new("raster.scaled", "Show Stored Values or Physical Units", "Style › Rendering", scaled_units)
            .when(need_raster)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files).with(crate::policy::Effect::Network))
            .scoped_read(crate::ScopedRead::RasterUnits)
            .read_ahead("Read Raster Values", true, prepare_units)
            .params(r#"{"layer"?, "scaled"?: bool (true: physical units, each band's scale and offset applied; false: the values as stored; left out: the other of the two)} — reads the raster again from its source"#),
        C::new("raster.bands", "Band Combination", "Style › Rendering", bands).roles(&[]).effects(crate::policy::Effects::NONE)
            .when(need_raster)
            .params(r#"{"layer"?, "red"?: a whole band number from 1, "green"?: a whole band number from 1, "blue"?: a whole band number from 1, "preset"?: "natural"|"colorInfrared"}"#),
        C::new("raster.enhance", "Enhancement", "Style › Enhancement", |s, p| {
            let (br, co, ga) = (
                f(p, "brightness").map(|v| Ranged::Brightness.nearest(v)),
                f(p, "contrast").map(|v| Ranged::Contrast.nearest(v)),
                f(p, "gamma").map(|v| Ranged::Gamma.nearest(v)),
            );
            // A value past its range, or not a number, is refused before any is set (#4221).
            kept(p, "brightness", br, "brightness takes -100 to 100")?;
            kept(p, "contrast", co, "contrast takes -100 to 100")?;
            kept(p, "gamma", ga, "gamma takes 0.1 to 10")?;
            with(s, p, |rl, _| {
                if let Some(v) = br {
                    rl.style.brightness = v;
                }
                if let Some(v) = co {
                    rl.style.contrast = v;
                }
                if let Some(v) = ga {
                    rl.style.gamma = v;
                }
                Ok(())
            })
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .when(need_raster)
        .params(r#"{"layer"?, "brightness"?: -100..100, "contrast"?: -100..100, "gamma"?: 0.1..10}"#),
        C::new("raster.curve", "Curve", "Style › Enhancement", curve).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .when(need_raster)
            .params(r#"{"layer"?, "points"?: [[input, output], …] | null (a tone curve over the layer's drawn colours, after its symbology and brightness, contrast and gamma: 2 to 19 points (the most a Photoshop curves file holds) from 0 to 255, each input once, joined by a monotone cubic that never overshoots, flat before the first point and past the last; null or a straight line removes the channel's curve, back to a straight line; fractional values are rounded to whole tones), "channel"?: "all"|"red"|"green"|"blue" (the curve points or reset set; default all, the composite, applied after each channel's own), "path"?: "*.acv" (a Photoshop curves file: its composite, red, green and blue curves replace the layer's; Photoshop joins points with its own spline, which can differ a little between them), "data"?: "the .acv file's contents, base64 (the browser gives a picked file this way)", "reset"?: bool (every channel back to a straight line, or only the channel given)}"#),
        C::new("raster.saveCurve", "Save Curve", "Style › Enhancement", |s, p| super::items::save_item(s, "raster.saveCurve", "toneCurve", p))
            .roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view()
            .when(need_raster)
            .params(r#"{"layer"?, "path": "*.acv (a Photoshop curves file of the layer's composite, red, green and blue curves; a channel without a curve is the straight line)"}"#),
        C::new("raster.setDefaultStyle", "Save as Default Raster Style", "Style › Rendering", set_default_style).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Reserved)).view().params(
            r#"{"fromLayer"?: bool (the active or named layer's colour ramp stretch; the ramp and inversion apply to grey stretches, and stretch and resampling also apply to new file RGB composites), "layer"?, "ramp"?, "invert"?: bool, "stretch"?: "none"|"minMax"|"percentClip"|"standardDeviation"|"histogramEqualize", "low"?, "high"?: percentClip's % at each end (0 to 49; default 0.5), "n"?: standardDeviation's deviations (0.1 to 10; default 2), "resampling"?: "nearest"|"bilinear", "reset"?: bool (back to the black-to-white grey stretch)}"#,
        ),
        C::new("raster.info", "Raster Information", "Data › Information", info).view().when(need_raster).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"layer"?}"#),
        C::new("share.exportRaster", "Export Raster", "Data › Information", |s, p| {
            // Run here on the window's thread (a script step, the Assistant, the phone's own
            // Export), waiting for a file still read whole off the window would hold the window
            // until it lands (#4383): refused, as a tool's input still being read is. The
            // desktop's Export runs off the window (`.export`) and waits there.
            if s.on_window_thread
                && super::tile_export::target(s, p)?.is_none()
                && let Some(l) = s.layer_id(p).ok().and_then(|id| s.map().layer(id))
                && l.raster.as_ref().is_some_and(|r| r.overview_reading() && !r.reads_in_place())
            {
                return Err(format!("{}: {OVERVIEW_PENDING}", l.name));
            }
            // A file read again at full size isn't read on the window's thread.
            #[cfg(not(target_arch = "wasm32"))]
            if s.on_window_thread
                && super::tile_export::target(s, p)?.is_none()
                && let Some(l) = s.layer_id(p).ok().and_then(|id| s.map().layer(id))
                && let Some(rl) = l.raster.as_ref()
                && export_full::file_of(rl).is_some()
                // An overview still being read isn't waited for here either: it would be
                // followed by the whole file.
                && (rl.overview_reading()
                    || rl.preview_ok("checking whether its export reads the file").is_some_and(|r| r.overview.is_some()))
            {
                return Err(format!(
                    "{}: its full raster is read from its file, which would hold the window here: run Export Raster from the ribbon",
                    l.name
                ));
            }
            super::exports::write_here(s, p, "share.exportRaster")
        })
        .export("Export Raster", export_work).view().when(need_exportable).inputs(export_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).params(
            r#"{"layer"?, "path": "*.tif", "band"?: a whole band number from 1 | "all" (rasters that aren't colour ones: one band, the first by default, or "all" for every band in one file, with their names and the layer's no-data value, not with "cog"; a colour raster writes its colour bands), "cog"?: bool (a cloud-optimised GeoTIFF: 512 px tiles, Deflate, overviews; default false, an untiled GeoTIFF), "dataType"?: "UInt8"|"Int16"|"UInt16"|"Int32"|"Float32"|"Float64" (pixel type of the exported GeoTIFF or COG; integer types round to the nearest whole number, clip to the type's range, report the counts and fit NoData to the type; left out, the writer keeps its default type), "noData"?: number (NoData value to write into the file; must fit the exported pixel type; left out, the layer's NoData is kept when it fits and no valid cell uses it, or an unused value is chosen), "tiles"?: "a tile layer's name, or its index (0 = top): its raster tiles (XYZ, WMTS, WMS, a raster archive) put together as an RGBA GeoTIFF in Web Mercator; by default the tile layer picked in the Layers pane, when no layer is given or active", "bbox"?: "[west, south, east, north] in degrees, for a tile layer (default: the view's)", "zoom"?: "0..30, the tiles' zoom (default: about the zoom the view shows at one pixel a point, as on a standard-density screen); at most 1024 tiles and 8192 pixels a side"} — a GeoTIFF on this computer held only as an overview is written at full size from its file, except on the window's thread (a script step, the Assistant, an attached agent, the phone's Export), where it is refused"#,
        ),
    ]
}

/// `raster.curve` (#3148): sets one channel's tone curve from points, reads a Photoshop curves file
/// into every channel, or resets. It runs on the UI thread: a curve is at most
/// [`ToneCurve::MAX_POINTS`] points and a curves file at most [`curve::ACV_MAX_BYTES`].
fn curve(s: &mut Session, p: &Value) -> CmdResult {
    // Anything but a channel's name is refused by name, never read as the composite.
    let channel = match p.get("channel").filter(|v| !v.is_null()) {
        None => None,
        Some(c) => Some(c.as_str().and_then(Channel::from_code).ok_or_else(|| format!("unknown channel {c}: all, red, green or blue"))?),
    };
    // One of points, a curves file and reset, checked before any file is read.
    let points = p.get("points");
    let reset = b(p, "reset") == Some(true);
    // A curves file's path or contents that aren't text are refused by name, never passed over.
    let text = |k: &str| match p.get(k).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => v.as_str().map(Some).ok_or_else(|| format!("{k} must be text: a curves file's path, or its contents as base64")),
    };
    let (data, path) = (text("data")?, text("path")?);
    if data.is_some() && path.is_some() {
        return Err("give the curves file as path or as data, not both".into());
    }
    match [data.is_some() || path.is_some(), points.is_some(), reset].into_iter().filter(|given| *given).count() {
        0 => return Err("points, a curves file (path or data) or reset is required".into()),
        1 => {}
        _ => return Err("give one of points, a curves file (path or data) or reset".into()),
    }
    if (data.is_some() || path.is_some()) && channel.is_some() {
        return Err("a curves file sets every channel: leave out channel".into());
    }
    let file = match (data, path) {
        (Some(d), _) => {
            use base64::Engine;
            if d.len() as u64 > curve::ACV_MAX_BYTES.saturating_mul(4) / 3 + 4 {
                return Err(format!("the curves file is too large (at most {} KiB)", curve::ACV_MAX_BYTES >> 10));
            }
            let bytes = base64::engine::general_purpose::STANDARD.decode(d.trim()).map_err(|_| "data must be base64".to_string())?;
            // The same limit as a file read from its path, on the bytes it decodes to.
            if bytes.len() as u64 > curve::ACV_MAX_BYTES {
                return Err(format!("the curves file is too large (at most {} KiB)", curve::ACV_MAX_BYTES >> 10));
            }
            Some(bytes)
        }
        (None, Some(path)) => Some(crate::project::read_file(Path::new(path), curve::ACV_MAX_BYTES)?),
        (None, None) => None,
    };
    let read = file.map(|bytes| curve::read_acv(&bytes)).transpose()?;
    // Values between whole tones are rounded to them: said, with how many.
    let mut rounded = 0usize;
    let points = match points {
        None => None,
        Some(Value::Null) => Some(Vec::new()),
        Some(v) => {
            let raw = curve_points(v)?;
            rounded = raw.iter().flatten().filter(|t| t.fract() != 0.0).count();
            Some(curve::checked_points(&raw)?)
        }
    };
    let (id, _) = get(s, p, "checking that the raster style has a loaded source")?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let name = l.name.clone();
    let rl = l.raster.as_mut().ok_or_else(|| format!("{name} isn't a raster layer"))?;
    let mut dropped = 0;
    match (read, points) {
        (Some(read), _) => {
            dropped = read.dropped;
            rl.style.curve = read.curve;
        }
        (None, Some(points)) => rl.style.curve.set(channel.unwrap_or(Channel::All), points),
        (None, None) => match channel {
            Some(c) => rl.style.curve.set(c, Vec::new()),
            None => rl.style.curve = ToneCurve::default(),
        },
    }
    let answer = json!({"curve": rl.style.curve});
    s.notify_counted(
        Some(rustgis_data::loss::LossCode::DroppedCurve),
        "{n} curve(s) of the curves file not read: past its composite, red, green and blue (the file doesn't record its colour mode, so often a CMYK or Lab file's), or replaced by its extension's curve for the same channel",
        u32::try_from(dropped).unwrap_or(u32::MAX),
    );
    s.notify_counted(
        Some(rustgis_data::loss::LossCode::ChangedRounded),
        "{n} curve value(s) between whole tones rounded to the nearest tone",
        u32::try_from(rounded).unwrap_or(u32::MAX),
    );
    Ok(answer)
}

/// A curve's `points` as `raster.curve` takes them: `[[input, output], …]`, numbers.
fn curve_points(v: &Value) -> Result<Vec<[f64; 2]>, String> {
    let bad = || "points must be [[input, output], …], numbers from 0 to 255".to_string();
    let list = v.as_array().ok_or_else(bad)?;
    if list.len() > ToneCurve::MAX_POINTS {
        return Err(format!("a curve takes 2 to {} points, [input, output]; {} given", ToneCurve::MAX_POINTS, list.len()));
    }
    list.iter()
        .map(|pt| match pt.as_array().map(Vec::as_slice) {
            Some([x, y]) => Ok([x.as_f64().ok_or_else(bad)?, y.as_f64().ok_or_else(bad)?]),
            _ => Err(bad()),
        })
        .collect()
}

/// The tone curve of the active (or named) raster layer as a Photoshop curves file (#3148), named
/// after the layer.
pub(crate) fn curve_file(s: &Session, p: &Value) -> Result<(String, Vec<u8>), String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let rl = l.raster.as_ref().ok_or_else(|| format!("{} isn't a raster layer", l.name))?;
    Ok((l.name.clone(), curve::write_acv(&rl.style.curve)))
}

/// Export Raster writes the active (or named) raster layer, or a tile layer: one a script names
/// (`tiles`) while another layer is active, or the one picked in the Layers pane. Which, and
/// why none, is said by the export itself once tile layers are there.
fn need_exportable(s: &Session) -> Option<&'static str> {
    if s.active_layer.and_then(|id| s.map().layer(id)).and_then(|l| l.raster.as_ref()).is_some_and(|r| r.overview_reading()) {
        return None;
    }
    need_raster(s).filter(|_| s.map().tiles.is_empty())
}

/// The export reads the tile layer it writes, with its route; else the raster layer.
fn export_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    match super::tile_export::target(input, p)? {
        Some(i) if super::tile_export::named(p) => Ok(super::tiles::tile_inputs(input.map(), [i])),
        // The tile layer picked in the Layers pane is a choice a plan can't see ahead of time.
        Some(_) => Ok(super::Inputs::unresolved()),
        None => super::Inputs::single_layer(input, p),
    }
}

/// The raster layer named by `p` (default: active layer) and its data.
fn get(s: &Session, p: &Value, reason: &'static str) -> Result<(u32, Arc<Raster>), String> {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let rl = l.raster.as_ref().ok_or_else(|| format!("{} isn't a raster layer", l.name))?;
    let data = rl.preview_ok(reason).cloned().ok_or_else(|| {
        if rl.overview_reading() {
            format!("{}: {OVERVIEW_PENDING}", l.name)
        } else {
            format!("{}: the raster's data couldn't be read", l.name)
        }
    })?;
    Ok((id, data))
}

/// A raster layer to be read again in its other units (`raster.scaled`), as it was found.
struct UnitsRead {
    id: u32,
    instance: u64,
    prior: Arc<Raster>,
    layer: Box<RasterLayer>,
    to: bool,
}

impl UnitsRead {
    fn read(self) -> Result<(Self, RasterLayer), String> {
        let new = self.layer.read_scaled(self.to)?;
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        Ok((self, new))
    }
}

/// The read made ahead for `raster.scaled`: `None` when there was nothing to read as it was asked.
type ReadAheadUnits = Option<Result<(UnitsRead, RasterLayer), String>>;

/// What `raster.scaled` has to do: read the layer again, or nothing, and why.
enum Units {
    Read(UnitsRead),
    Left { id: u32, scaled: bool, why: NoticeText },
}

fn units_plan(s: &Session, p: &Value, web: bool) -> Result<Units, String> {
    let (id, data) = get(s, p, "reading the current scale and offset before rereading the layer")?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let layer = l.raster.as_ref().ok_or("no such layer")?;
    let shown = data.in_physical_units;
    let to = match p.get("scaled").filter(|v| !v.is_null()) {
        None => !shown,
        Some(v) => super::bool_value(v).ok_or("scaled is true or false")?,
    };
    let refused = || data.lost.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedScale));
    let why = if shown && !to && layer.reads_geopackage() {
        "{name}: a GeoPackage coverage's scale and offset are always applied, so nothing changed"
    } else if !shown && !data.applicable_scales().iter().any(Option::is_some) {
        if refused() || data.pending_scales().iter().any(Option::is_some) {
            "{name}: no band has a scale or offset that can be switched, so nothing changed"
        } else {
            "{name}: no band has a scale or offset to switch, so nothing changed"
        }
    } else if to != shown {
        // In the web app such a read lands after the command: refused before it fetches anything.
        if web && layer.reads_later_in_browser() {
            return Err(format!(
                "{}: the web app reads this raster from its address as the map draws, so its new values couldn't be checked before they replaced the ones shown; the layer was not changed: add it again with \"scaled\" set",
                l.name
            ));
        }
        return Ok(Units::Read(UnitsRead { id, instance: l.instance_id(), prior: data, layer: Box::new(layer.clone()), to }));
    } else if to {
        "{name}: already shows physical units, so nothing changed"
    } else {
        "{name}: already shows stored values, so nothing changed"
    };
    Ok(Units::Left { id, scaled: shown, why: NoticeText::format(why, [("name", l.name.clone().into())]) })
}

/// Whether `raster.scaled` with `p` reads its layer's source. Only then does an Assistant or MCP
/// call wait for a read: a refusal or nothing to do is answered at once, saying what it left.
pub fn reads_units(s: &Session, p: &Value) -> bool {
    matches!(units_plan(s, p, cfg!(target_arch = "wasm32")), Ok(Units::Read(_)))
}

/// Reads ahead only what `raster.scaled` will install: a refusal or nothing to do is its to say,
/// kept as such so that a run queued meanwhile doesn't read as it lands, on the window's thread.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_units(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    use super::reads::{Preparation, Ready, ahead};
    let key = "raster.scaled".to_string();
    Ok(match units_plan(s, p, false) {
        Ok(Units::Read(plan)) => Some(ahead("Read Raster Values", key, move || Some(plan.read()))).into(),
        _ => Preparation { ready: Some(Ready { key, value: Box::new(ReadAheadUnits::None) }), ..Preparation::default() },
    })
}

#[cfg(target_arch = "wasm32")]
use super::reads::no_read as prepare_units;

/// Whether two lists of scales, by band, change the values alike.
fn same_scales(a: &[Option<Scaling>], b: &[Option<Scaling>]) -> bool {
    let at = |list: &[Option<Scaling>], band: usize| list.get(band).copied().flatten().filter(Scaling::changes);
    (0..a.len().max(b.len())).all(|band| at(a, band) == at(b, band))
}

/// No Undo step for a run that changed nothing. Not while a raster waits to give the project its
/// system: the step then holds that.
fn keep_no_step(s: &mut Session) {
    if s.project.first_layer.pending.is_empty() {
        s.request_only = true;
    }
}

/// The pixels of the layer read again. In the browser a read by address lands after the command,
/// too late to check, and the raster shown would be gone if it failed: not installed.
pub(crate) fn units_pixels(name: &str, new: &RasterLayer) -> Result<Arc<Raster>, String> {
    new.preview_ok("checking the replacement raster's geometry").cloned().ok_or_else(|| {
        format!(
            "{name}: the web app can't check this raster's address before replacing it, so the layer was not changed: add it again with \"scaled\" set"
        )
    })
}

/// Reads a raster layer again with its bands' scales and offsets applied, or as stored (#3954),
/// its style kept. The read is as large as adding the layer, made ahead on the desktop.
fn scaled_units(s: &mut Session, p: &Value) -> CmdResult {
    scaled_units_on(s, p, cfg!(target_arch = "wasm32"))
}

/// [`scaled_units`], in the web app when `web`.
pub(crate) fn scaled_units_on(s: &mut Session, p: &Value, web: bool) -> CmdResult {
    // Taken whatever the target now is: a stale read must not become a second read here.
    let prepared = super::reads::take::<ReadAheadUnits>(s, "raster.scaled");
    let plan = match units_plan(s, p, web)? {
        Units::Read(plan) => plan,
        Units::Left { id, scaled, why } => {
            s.notify_text(why, false);
            keep_no_step(s);
            return Ok(json!({"layer": id, "scaled": scaled, "changed": false}));
        }
    };
    let (id, instance, data, to) = (plan.id, plan.instance, plan.prior.clone(), plan.to);
    let (read, mut new) = match prepared {
        Some(Some(done)) => done?,
        // Nothing was to be read when this was asked (queued behind another switch): the read
        // is not made here, on the window's thread.
        Some(None) => {
            let name = &s.map().layer(id).ok_or("no such layer")?.name;
            return Err(format!("{name}: the layer changed since this was asked; run the command again"));
        }
        // Not read ahead: a script or the command line.
        None => plan.read()?,
    };
    let l = s.map().layer(id).ok_or("no such layer")?;
    let name = l.name.clone();
    if read.id != id || read.instance != instance || !Arc::ptr_eq(&read.prior, &data) || read.to != to {
        return Err(format!("{name}: the layer changed while it was read; run the command again"));
    }
    let style = l.raster.as_ref().ok_or("no such layer")?.style.clone();
    let pixels = units_pixels(&name, &new)?;
    // Switched to stored values, there must be a scale to come back by.
    let switched = if to { pixels.in_physical_units } else { pixels.applicable_scales().iter().any(Option::is_some) };
    if !switched {
        let refused: Vec<_> =
            pixels.lost.iter().filter(|n| to && n.loss == Some(rustgis_data::loss::LossCode::DroppedScale)).cloned().collect();
        if refused.is_empty() {
            return Err(format!("{name}: read again, its source gives no scale or offset, so the layer was not changed"));
        }
        for note in refused {
            s.say(note.prefixed(&name));
        }
        keep_no_step(s);
        return Ok(json!({"layer": id, "scaled": !to, "changed": false}));
    }
    // The project keeps a file without what stood beside it: read again, an upload or a zip
    // member misses the sidecar that overrode the file's own scale, and gives other values.
    let (before, after) = if to {
        (data.applicable_scales(), pixels.applied_scales.clone())
    } else {
        (data.applied_scales.clone(), pixels.applicable_scales())
    };
    if new.embedded.is_some() && !same_scales(&before, &after) {
        return Err(format!("{name}: read again, its source gives another scale or offset than before, so the layer was not changed"));
    }
    // The style kept is the one checked: the read repaired its own copy's to fit.
    s.map().layer(id).and_then(|l| l.raster.as_ref()).ok_or("no such layer")?.validate_replacement(&pixels, &name)?;
    let drawing = s.map().projection == rustgis_map::Projection::Engineering;
    if let Some(why) = super::navigate::raster_kind_refused(drawing, &name, &new) {
        return Err(why);
    }
    let names_values = style.names_values();
    new.style = style;
    read_notices(s, &name, &mut new, None);
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let old = l.raster.replace(new);
    l.touch_geometry();
    if let Some(old) = old {
        s.settle_replaced_raster(old, "read again in other units before it landed");
    }
    let showing = if to { "{name}: showing physical units" } else { "{name}: showing stored values" };
    s.notify_text(NoticeText::format(showing, [("name", name.clone().into())]), false);
    if names_values {
        let kept =
            "{name}: its style's ranges, classes, mask and Z factor were kept as set: set them again if they were for the other units";
        s.notify_text(NoticeText::format(kept, [("name", name.into())]), false);
    }
    Ok(json!({"layer": id, "scaled": to, "changed": true}))
}

/// A `min`/`max` parameter: one number for every band, or three (red, green, blue) on an RGB
/// layer, where `null` leaves a band's own.
#[derive(Clone, Copy)]
enum Bound {
    Unset,
    All(f64),
    Each([Option<f64>; 3]),
}

impl Bound {
    fn at(self, channel: usize) -> Option<f64> {
        match self {
            Bound::Unset => None,
            Bound::All(v) => Some(v),
            Bound::Each(v) => v.get(channel).copied().flatten(),
        }
    }
}

fn bound(p: &Value, k: &str) -> Result<Bound, String> {
    let Some(v) = p.get(k).filter(|v| !v.is_null()) else { return Ok(Bound::Unset) };
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|x: &f64| x.is_finite());
    let Some(a) = v.as_array() else { return num(v).map(Bound::All).ok_or_else(|| format!("{k} must be a finite number")) };
    if a.len() != 3 {
        return Err(format!("{k} for each band is [red, green, blue], not {} values", a.len()));
    }
    let mut each = [None; 3];
    for (slot, x) in each.iter_mut().zip(a) {
        if !x.is_null() {
            *slot = Some(num(x).ok_or_else(|| format!("{k} must be finite numbers or null"))?);
        }
    }
    Ok(Bound::Each(each))
}

/// The value range channel `i` (the only one on a single band) is drawn over now, without the
/// pixels the mask hides.
fn channel_range(rl: &RasterLayer, r: &Raster, i: usize) -> Option<(f64, f64)> {
    let band = *rl.style.renderer.bands().get(i)?;
    // A band the raster hasn't has no bounds, even where the mask's statistics would give some.
    r.bands.get(band)?;
    let masked = rl.masked_stats();
    let stats = masked.as_ref().and_then(|m| m.get(i)).or_else(|| r.bands.get(band).map(|b| &b.stats))?;
    let n = Normalizer::drawn(&rl.style, r, i, stats);
    Some((n.lo, n.hi))
}

/// The lowest and highest values of `band`, without the pixels the mask hides.
fn band_extent(rl: &RasterLayer, r: &Raster, band: usize) -> Option<(f64, f64)> {
    if rl.style.mask.is_empty() {
        let s = &r.bands.get(band)?.stats;
        return Some((s.min, s.max));
    }
    let s = rl.style.mask.stats(r, band);
    Some((s.min, s.max))
}

fn valid_range(lo: f64, hi: f64) -> bool {
    lo.is_finite() && hi.is_finite() && lo < hi
}

/// A raster layer's stretch as fixed bounds (one pair per channel on an RGB layer), for another
/// layer to share.
fn like_stretch(s: &Session, name: &str) -> Result<Stretch, String> {
    let rl = s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).ok_or_else(|| format!("no raster layer '{name}'"))?;
    let r = rl.preview_ok("reading band metadata").ok_or_else(|| format!("{name}: the raster's data couldn't be read"))?;
    let channels = rl.style.renderer.bands().len().min(3);
    let mut pairs = [[0.0; 2]; 3];
    for (i, pair) in pairs.iter_mut().enumerate().take(channels) {
        let (lo, hi) = channel_range(rl, r, i).ok_or_else(|| format!("{name} has no bands"))?;
        if !valid_range(lo, hi) {
            return Err(format!("{name} has no range of values to share"));
        }
        *pair = [lo, hi];
    }
    Ok(if channels == 3 { Stretch::custom_bands(pairs) } else { Stretch::custom(pairs[0][0], pairs[0][1]) })
}

pub(super) fn stretch(s: &mut Session, p: &Value) -> CmdResult {
    if let Some(like) = like_name(p)? {
        let st = like_stretch(s, like)?;
        let done = with(s, p, |rl, _| {
            rl.style.stretch = st;
            Ok(())
        })?;
        // `like` gives that layer's stretch as fixed bounds, which take none of them.
        notify_left_aside(s, p, Some("custom"), false);
        return Ok(done);
    }
    let code = ps(p, "type").ok_or("type is required")?;
    // A bound that was given but isn't a finite number is refused, not replaced by the layer's own.
    let (min_b, max_b) = (bound(p, "min")?, bound(p, "max")?);
    let custom = code.trim().eq_ignore_ascii_case("custom");
    let done = with(s, p, |rl, r| {
        let rgb = matches!(rl.style.renderer, RasterRenderer::Rgb { .. });
        let each = matches!(min_b, Bound::Each(_)) || matches!(max_b, Bound::Each(_));
        if custom && each && !rgb {
            return Err("a bound for each band needs an RGB symbology".into());
        }
        // On an RGB layer a bound that isn't a number for every band starts from the range each
        // band is drawn over now.
        if custom && rgb && !matches!((min_b, max_b), (Bound::All(_), Bound::All(_))) {
            let mut pairs = [[0.0; 2]; 3];
            for (i, pair) in pairs.iter_mut().enumerate() {
                let (own_lo, own_hi) = channel_range(rl, r, i).ok_or("the raster has no bands")?;
                let (given_lo, given_hi) = (min_b.at(i), max_b.at(i));
                let (mut lo, mut hi) = (given_lo.unwrap_or(own_lo), given_hi.unwrap_or(own_hi));
                if given_lo.is_none() && given_hi.is_none() && lo >= hi {
                    let pad = (lo.abs() * 1e-6).max(0.5);
                    (lo, hi) = (lo - pad, hi + pad);
                }
                if !valid_range(lo, hi) {
                    return Err(format!("{} min {lo} must be a finite number less than max {hi}", ["red", "green", "blue"][i]));
                }
                *pair = [lo, hi];
            }
            rl.style.stretch = Stretch::custom_bands(pairs);
            return Ok(());
        }
        let (min, max) = (min_b.at(0).filter(|_| !each), max_b.at(0).filter(|_| !each));
        // Only a custom stretch reads the statistics: those of the band being drawn.
        let band = rl.style.renderer.bands().first().copied().unwrap_or(0);
        let stats = r.bands.get(band).map(|b| &b.stats);
        if custom && stats.is_none() {
            return Err("the raster has no bands".into());
        }
        let mut st = given_stretch(p, code, min, max, stats)?;
        // A band with a single value has no range of its own: open one around it to edit from.
        if let Stretch::Custom { min: lo, max: hi, .. } = st
            && min.is_none()
            && max.is_none()
            && lo >= hi
        {
            // Padded by the value's magnitude too, or a large value would absorb ±0.5.
            let pad = (lo.abs() * 1e-6).max(0.5);
            st = Stretch::custom(lo - pad, hi + pad);
        }
        // Statistics can be NaN or infinite (a band of nodata), which `min >= max` alone misses.
        if let Stretch::Custom { min, max, .. } = st
            && !valid_range(min, max)
        {
            return Err(format!("min {min} must be a finite number less than max {max}"));
        }
        rl.style.stretch = st;
        Ok(())
    })?;
    notify_left_aside(s, p, Some(code), false);
    Ok(done)
}

/// Says which of `low`, `high` and `n` were given (not null) to a stretch that doesn't take them,
/// or with no `stretch` parameter (`code` None, even when `fromLayer` gave one): they are left aside,
/// and the caller is told (#4221).
fn notify_left_aside(s: &mut Session, p: &Value, code: Option<&str>, from_layer: bool) {
    let st = code.and_then(|c| Stretch::from_code(c, None, None, None, Some(0.0), Some(1.0), None));
    let takes: &[&str] = match st {
        Some(Stretch::PercentClip { .. }) => &["low", "high"],
        Some(Stretch::StandardDeviation { .. }) => &["n"],
        _ => &[],
    };
    let unused: Vec<_> =
        ["low", "high", "n"].into_iter().filter(|k| !takes.contains(k) && p.get(*k).is_some_and(|v| !v.is_null())).collect();
    if unused.is_empty() {
        return;
    }
    let mut owners = Vec::new();
    for k in &unused {
        let owner = if *k == "n" { "Standard Deviation" } else { "Percent Clip" };
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    let (keys, owners) = (unused.join(", "), owners.join(" and "));
    let is = if unused.len() == 1 { "it's" } else { "they're" };
    let not = match st {
        Some(st) => format!(", not {}", st.label()),
        None if from_layer => r#", and "stretch" wasn't given: the layer's stretch is taken as it is"#.into(),
        None => r#", and "stretch" wasn't given"#.into(),
    };
    s.notify(format!("{keys} left aside: {is} for {owners}{not}"), false);
}

/// Applies `f` to the raster layer named by `p`.
fn with(s: &mut Session, p: &Value, f: impl FnOnce(&mut RasterLayer, &Raster) -> Result<(), String>) -> CmdResult {
    let (id, data) = get(s, p, "changing how the held raster is drawn")?;
    let rl = s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).ok_or("no such layer")?;
    f(rl, &data)?;
    Ok(Value::Null)
}

/// A 1-based band parameter as a 0-based index inside the raster. Numeric text such as "2" is
/// read as its number; one that isn't a whole number (2.5, text that isn't a number, a bool) is
/// refused as one out of range is, not drawn as the band below (#4221).
pub(crate) fn band(p: &Value, k: &str, r: &Raster) -> Result<Option<usize>, String> {
    let n = r.band_count();
    match (p.get(k).filter(|v| !v.is_null()), f(p, k)) {
        (None, _) => Ok(None),
        (Some(_), Some(v)) if v >= 1.0 && v <= n as f64 && v.fract() == 0.0 => Ok(Some(v as usize - 1)),
        (Some(_), Some(v)) if v.fract() == 0.0 => Err(format!("{k} {v}: the raster has bands 1–{n}")),
        (Some(_), Some(v)) => Err(format!("{k} {v}: a band is a whole number; the raster has bands 1–{n}")),
        (Some(v), None) => Err(format!("{k} {v}: a band is a whole number; the raster has bands 1–{n}")),
    }
}

/// The band `share.exportRaster` writes of `r`, 0-based, and whether it writes every band: `band`
/// is a number, or `"all"` for every band of a raster that isn't a colour one (a colour raster
/// writes its colour bands as before). Anything else is refused, not left to the first band.
fn export_band(p: &Value, r: &Raster, cog: bool) -> Result<(usize, bool), String> {
    match p.get("band") {
        None | Some(Value::Null) => Ok((0, false)),
        Some(Value::String(t)) if t.trim().eq_ignore_ascii_case("all") => {
            // A colour raster (three bands or more) keeps writing its colour bands, whatever it holds beyond them.
            let colour = matches!(r.color, raster::ColorHint::Rgb { .. }) && r.bands.len() >= 3;
            let every = !colour && r.bands.len() > 1;
            if every && cog {
                return Err(
                    "band \"all\": a cloud-optimised GeoTIFF holds one band (or a colour raster's); leave out cog to write every band"
                        .into(),
                );
            }
            Ok((0, every))
        }
        // A number: [`band`] refuses one that isn't whole, or text, as every band parameter does.
        Some(_) => Ok((band(p, "band", r)?.unwrap_or(0), false)),
    }
}

/// Checks `share.exportRaster`'s `band` parameter shape without looking at a raster: absent or
/// null, `"all"`, or a whole number from 1. Band count and `"all"` with `cog` are decided on the
/// raster once it lands, by [`export_band`].
#[cfg(not(target_arch = "wasm32"))]
fn export_band_shape(p: &Value) -> Result<(), String> {
    match p.get("band") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(t)) if t.trim().eq_ignore_ascii_case("all") => Ok(()),
        Some(_) => band_number(p, "band", 1).map(|_| ()),
    }
}

/// A 1-based band number given as `k`, or `default` when it isn't given (or is null), for a
/// command that checks it against the raster itself (a band expression). One that isn't a whole
/// number from 1 (4.5, -1, a bool) is refused, not read as the default (#4221).
pub(crate) fn band_number(p: &Value, k: &str, default: u64) -> Result<u64, String> {
    match p.get(k).filter(|v| !v.is_null()) {
        None => Ok(default),
        Some(v) => uint(p, k).filter(|b| *b >= 1).ok_or_else(|| format!("{k} {v}: a band is a whole number from 1")),
    }
}

/// Only automatic Classify methods take a count. Manual bounds set their own count.
fn automatic_class_count(p: &Value) -> Result<usize, String> {
    match p.get("classes") {
        None | Some(Value::Null) => Ok(5),
        Some(v) => uint(p, "classes")
            .filter(|n| (1..=32).contains(n))
            .map(|n| n as usize)
            .ok_or_else(|| format!("classes {v}: Classify takes a whole number of classes from 1 to 32")),
    }
}

/// The stretch `code` names ([`Stretch::from_code`]), with the percentages or deviations given
/// as they are: one it would hold to its range (Percent Clip 0 to 49 % at each end, Standard
/// Deviation 0.1 to 10), or that isn't a number, is refused (#4221). Those another stretch doesn't
/// take are left aside, with a notice ([`notify_left_aside`]).
fn given_stretch(p: &Value, code: &str, min: Option<f64>, max: Option<f64>, stats: Option<&raster::BandStats>) -> Result<Stretch, String> {
    let st = Stretch::from_code(code, f(p, "low"), f(p, "high"), f(p, "n"), min, max, stats)
        .ok_or_else(|| format!("unknown stretch '{code}'"))?;
    match st {
        Stretch::PercentClip { low, high } => {
            kept(p, "low", Some(low), "Percent Clip takes 0 to 49 % at each end")?;
            kept(p, "high", Some(high), "Percent Clip takes 0 to 49 % at each end")?;
        }
        Stretch::StandardDeviation { n } => kept(p, "n", Some(n), "Standard Deviation takes 0.1 to 10 deviations")?,
        _ => {}
    }
    Ok(st)
}

/// Adds a picture laid over the map (a KML ground overlay), kept in the project as a GeoTIFF.
/// `zoom` is the adding command's `"zoom"`, as for the layers beside it.
pub(crate) fn add_overlay(s: &mut Session, name: &str, r: raster::Raster, zoom: Option<bool>) -> CmdResult {
    let tif = raster::geotiff::write(&r, 0).map_err(|e| e.to_string())?;
    add_raster_after(s, name, RasterLayer::from_written(r, format!("{name}.tif"), tif), zoom)
}

/// Sets the defaults for new raster stretches and file RGB composites (`Session::raster_defaults`).
/// Takes settings from a layer's colour ramp stretch, from parameters, or both (parameters win).
/// With none, it returns the settings as they are.
fn set_default_style(s: &mut Session, p: &Value) -> CmdResult {
    let mut d = if b(p, "reset") == Some(true) { RasterDefaults::default() } else { s.raster_defaults.clone() };
    if b(p, "fromLayer") == Some(true) {
        let (id, _) = get(s, p, "reading the current display style")?;
        let l = s.map().layer(id).ok_or("no such layer")?;
        let style = &l.raster.as_ref().ok_or_else(|| format!("{} isn't a raster layer", l.name))?.style;
        let RasterRenderer::Stretch { ramp, invert, stops, .. } = &style.renderer else {
            return Err(format!("{}: only a Stretch symbology can be the default (it has {})", l.name, style.renderer.label()));
        };
        if stops.is_some() {
            return Err(format!("{}: colors at fixed values are in this raster's own units; pick a color ramp first", l.name));
        }
        if matches!(style.stretch, Stretch::Custom { .. }) {
            return Err(format!("{}: a custom stretch is in this raster's own units; pick another stretch type first", l.name));
        }
        d = RasterDefaults { ramp: ramp.clone(), invert: *invert, stretch: style.stretch, resampling: style.resampling };
    }
    if let Some(name) = ps(p, "ramp") {
        d.ramp = s.ramp(name)?;
    }
    if let Some(v) = b(p, "invert") {
        d.invert = v;
    }
    if let Some(code) = ps(p, "stretch") {
        if code.trim().eq_ignore_ascii_case("custom") {
            return Err("a custom stretch is in one raster's own units, so it can't be the default".into());
        }
        d.stretch = given_stretch(p, code, None, None, None)?;
    }
    if let Some(name) = ps(p, "resampling") {
        d.resampling = Resampling::from_name(name).ok_or_else(|| format!("unknown resampling '{name}'"))?;
    }
    use_default_style(s, d);
    let flag = |k: &str| b(p, k) == Some(true);
    if flag("reset")
        || flag("fromLayer")
        || b(p, "invert").is_some()
        || ["ramp", "stretch", "resampling"].iter().any(|k| ps(p, k).is_some())
    {
        s.raster_defaults_chosen = s.raster_defaults_chosen.wrapping_add(1);
    }
    notify_left_aside(s, p, ps(p, "stretch"), b(p, "fromLayer") == Some(true));
    Ok(default_style_json(&s.raster_defaults))
}

/// Makes `d` the session's default raster style, saying what of it had to change: a number past
/// the range its command takes is brought into it, and a custom stretch, in one raster's own
/// units, is left out. The app reads its saved preference with it.
pub fn use_default_style(s: &mut Session, d: RasterDefaults) {
    let code = rustgis_data::loss::LossCode::ChangedRepaired;
    if matches!(d.stretch, Stretch::Custom { .. }) {
        let text = "The default raster style held a custom stretch, in one raster's own units, so it was changed to the built-in stretch";
        s.notify_loss(code, NoticeText::term(text));
    }
    let (d, changed) = d.sanitized();
    s.raster_defaults = d;
    for (setting, (lowest, highest), values) in by_setting(&changed) {
        let text = NoticeText::format(
            "The default raster style had its {setting} outside {lowest} to {highest}, so it was changed: {values}",
            [("setting", setting), ("lowest", lowest.to_string().into()), ("highest", highest.to_string().into()), ("values", values)],
        );
        s.notify_loss(code, text);
    }
}

/// The values [`RasterStyle::bring_into_range`] changed in one style, by setting (a Percent Clip's
/// two ends are one): its name, its range, and each value's "{was} is now {now}".
fn by_setting(changed: &[BroughtIn]) -> Vec<(NoticeText, (f64, f64), NoticeText)> {
    let named = |what: Ranged| match what {
        Ranged::ClipLow | Ranged::ClipHigh => "Percent Clip",
        Ranged::Deviations => "Standard Deviation",
        Ranged::Brightness => "brightness",
        Ranged::Contrast => "contrast",
        Ranged::Gamma => "gamma",
    };
    let value = |c: &BroughtIn| {
        let key = match c.what {
            Ranged::ClipLow => "low {was} is now {now}",
            Ranged::ClipHigh => "high {was} is now {now}",
            _ => "{was} is now {now}",
        };
        NoticeText::format(key, [("was", short_num(c.was).into()), ("now", short_num(c.now).into())])
    };
    changed
        .chunk_by(|a, b| named(a.what) == named(b.what))
        .filter_map(|of_one| {
            let what = of_one.first()?.what;
            Some((NoticeText::term(named(what)), what.range(), NoticeText::list(of_one.iter().map(value))))
        })
        .collect()
}

/// The default raster style as `raster.setDefaultStyle` takes it.
pub fn default_style_json(d: &RasterDefaults) -> Value {
    let mut v =
        json!({"ramp": d.ramp.name(), "invert": d.invert, "stretch": d.stretch.code(), "resampling": format!("{:?}", d.resampling)});
    match d.stretch {
        Stretch::PercentClip { low, high } => {
            v["low"] = json!(low);
            v["high"] = json!(high);
        }
        Stretch::StandardDeviation { n } => v["n"] = json!(n),
        _ => {}
    }
    v
}

/// Adds a raster as a new layer, selects it and returns its id. A raster drawn the built-in way
/// for a single band of continuous values takes the session's default raster style instead:
/// opened files and analysis results (a slope, an NDVI) alike, since every producer adds here.
pub fn add_raster(s: &mut Session, name: &str, layer: RasterLayer) -> CmdResult {
    add_raster_after(s, name, layer, None)
}

/// [`add_raster`], with the adding command's `"zoom"`: `Some(true)` frames what was added,
/// `Some(false)` keeps the view, and `None` frames only the first content on an empty map.
pub(crate) fn add_raster_after(s: &mut Session, name: &str, layer: RasterLayer, zoom: Option<bool>) -> CmdResult {
    add_raster_with_reason(s, name, layer, zoom, None)
}

/// Adds a raster read from a file, choosing its initial RGB display from the file's metadata.
pub(crate) fn add_file_raster(
    s: &mut Session,
    name: &str,
    mut layer: RasterLayer,
    zoom: Option<bool>,
    reason: Option<crate::notice_text::NoticeText>,
) -> CmdResult {
    layer.choose_default_rgb(&s.raster_defaults);
    let mut result = add_raster_with_reason(s, name, layer, zoom, reason)?;
    result["rgb"] = Value::Null;
    refresh_file_rgb(s, &mut result);
    Ok(result)
}

/// Reports one-based channel indices in red, green and blue order. A style applied beside
/// the file can replace the initial mapping before the command returns.
pub(crate) fn refresh_file_rgb(s: &Session, result: &mut Value) {
    if result.get("rgb").is_none() {
        return;
    }
    let renderer = result["layer"]
        .as_u64()
        .and_then(|id| u32::try_from(id).ok())
        .and_then(|id| s.map().layer(id))
        .and_then(|layer| layer.raster.as_ref())
        .filter(|layer| layer.data.is_some())
        .map(|layer| &layer.style.renderer);
    result["rgb"] = match renderer {
        Some(RasterRenderer::Rgb { red, green, blue }) => json!([red + 1, green + 1, blue + 1]),
        _ => Value::Null,
    };
}

fn add_raster_with_reason(
    s: &mut Session,
    name: &str,
    mut layer: RasterLayer,
    zoom: Option<bool>,
    reason: Option<crate::notice_text::NoticeText>,
) -> CmdResult {
    // A scan has no coordinates: it is laid over what the view shows, and says so.
    let mut laid = None;
    // A placement given (a PDF's layers) is said by the caller, once for them all.
    let given = layer.placement.is_some();
    if let Some(d) = layer.data.as_mut().filter(|d| !d.preview_ok("checking whether the scan needs placement").georeferenced) {
        // Where it is to lie when given (a PDF's layers all lie where the first does).
        let grid = d.preview_ok("placing the displayed scan in the view");
        let bbox = layer.placement.unwrap_or_else(|| scan_box(s, grid.width, grid.height));
        d.update("placing the displayed scan in the view", |scan| scan.place(bbox)).map_err(|e| format!("{name}: {e}"))?;
        let d = d.preview_ok("reading the placed scan's orientation");
        layer.placement = Some(bbox);
        // Reopening the original JPEG recomputes its sampling step. Only
        // a box chosen for turned or mirrored pixels needs the marker here.
        if d.scan_exif() {
            layer.scan_exif = d.scan_mapping();
        }
        laid = Some(bbox);
    }
    // A local engineering drawing and a layer with a place on the globe never share a map
    // (#1971): one readied for it is empty, so the raster is framed below as on any empty map.
    if let Some(system) = super::navigate::raster_system(&layer) {
        super::navigate::map_for_system(s, system, name);
    }
    // File RGB styles already have the default stretch and resampling. Other default styles
    // can take the default ramp when their renderer is a single-band stretch.
    if let Some(d) = layer.preview_ok("checking source metadata when adding the layer").cloned()
        && s.raster_defaults != RasterDefaults::default()
        && layer.style == RasterStyle::default_for(&d)
    {
        layer.style = RasterStyle::default_with(&d, &s.raster_defaults);
    }
    let mut unique = name.to_string();
    let mut i = 1;
    while s.map().layer_by_name(&unique).is_some() {
        i += 1;
        unique = format!("{name} ({i})");
    }
    let (w, h, n, overview) = layer
        .preview_ok("reporting the held grid and its overview size")
        .map(|d| (d.width, d.height, d.band_count(), d.overview))
        .unwrap_or_default();
    read_notices(s, &unique, &mut layer, reason.as_ref());
    let empty_before = super::map_is_empty(s);
    let id = s.map_mut().add_raster(unique.clone(), layer);
    s.active_layer = Some(id);
    if zoom.unwrap_or(empty_before)
        && let Some(e) = s.map().layer(id).map(|l| l.extent())
    {
        s.zoom_to(&e);
    }
    let mut v = json!({"layer": id, "width": w, "height": h, "bands": n});
    if let Some(bbox) = laid {
        let note = "it has no coordinates, so it is drawn over the current view until it is georeferenced";
        if !given {
            s.notify(format!("{unique}: {note}"), false);
        }
        v["georeferenced"] = json!(false);
        v["placedOver"] = json!(bbox);
        v["note"] = json!(note);
    }
    // Callers that only read the result (the MCP server, scripts) learn about the overview too.
    if let Some(o) = v.as_object_mut() {
        if let Some((fw, fh)) = overview {
            o.insert("overviewOf".into(), json!([fw, fh]));
        }
        if let Some(reason) = reason {
            o.insert("inPlaceReason".into(), json!(Session::redacted(&reason.english()).into_string()));
        }
    }
    Ok(v)
}

/// Discloses a newly read layer's losses once, whether added, reloaded or repaired.
pub(super) fn read_notices(s: &mut Session, name: &str, layer: &mut RasterLayer, reason: Option<&crate::notice_text::NoticeText>) {
    for notice in take_read_notices(name, layer, reason) {
        s.say_read(notice);
    }
}

pub(crate) fn take_read_notices(
    name: &str,
    layer: &mut RasterLayer,
    reason: Option<&crate::notice_text::NoticeText>,
) -> Vec<crate::project::ReadNotice> {
    use crate::notice_text::NoticeText;
    use crate::project::ReadNotice;
    use rustgis_data::loss::LossCode;
    let mut notices = Vec::new();
    let lost = layer.lost_unsaid();
    let pixels = layer.pixels_unsaid();
    let has_overview_loss = lost.iter().any(|note| note.loss == Some(LossCode::ApproximatedOverview));
    if !has_overview_loss
        && let Some(r) = pixels.as_deref()
        && let Some((fw, fh)) = r.overview.filter(|_| !layer.reads_in_place())
    {
        let overview = NoticeText::format(
            "{name}: showing a {width} × {height} overview of the {full_width} × {full_height} raster",
            [
                ("name", name.to_string().into()),
                ("width", r.width.to_string().into()),
                ("height", r.height.to_string().into()),
                ("full_width", fw.to_string().into()),
                ("full_height", fh.to_string().into()),
            ],
        );
        let overview = if let Some(reason) = reason {
            NoticeText::format("{overview}. Cannot read in place because {reason}", [("overview", overview), ("reason", reason.clone())])
        } else {
            overview
        };
        notices.push(ReadNotice::loss(LossCode::ApproximatedOverview, overview));
    }
    if pixels.as_deref().is_some_and(|r| r.overview.is_none())
        && let Some(reason) = reason
    {
        notices.push(
            NoticeText::format(
                "{name}: opened with the standard raster reader because {reason}",
                [("name", name.to_string().into()), ("reason", reason.clone())],
            )
            .into(),
        );
    }
    notices.extend(lost.into_iter().map(|note| {
        let note = note.prefixed(name);
        match note.loss {
            Some(code) => ReadNotice::loss(code, note.text.into()),
            None => ReadNotice::from(note.text),
        }
    }));
    if let Some(r) = pixels.as_deref() {
        if let Some(held) = layer.reads_in_place().then(|| crate::in_place_overview(r, layer.tiled)).flatten() {
            notices.push(format!("{name}: {held}").into());
        }
        if let Some(count) = rounded_count(r) {
            let held = "pixels are held as 32-bit floats, exact for whole numbers up to 16,777,216 and to about 7 significant digits";
            // Read in place, the count is of the overview held; the finer levels the map and an
            // export draw round their own values too, not counted.
            if layer.reads_in_place() {
                notices.push(
                    format!(
                        "{name}: {count} rounded in its {} × {} overview as it was read: {held}, so the map and an export, which read finer levels too, show rounded values there and in more places",
                        r.width, r.height
                    )
                    .into(),
                );
            } else {
                // Read whole, the count is of every value rounded.
                notices.push(ReadNotice::loss(
                    LossCode::ChangedRounded,
                    format!("{name}: {count} rounded as the file was read: {held}, so an export writes the rounded values").into(),
                ));
            }
        }
        // Bands rounded as they were read and again as they were scaled ([`Raster::to_physical`]):
        // how many cells that is isn't known, as the two can be the same, so no count is given.
        let some: Vec<String> = r
            .rounded_some
            .iter()
            .enumerate()
            .filter(|(i, m)| **m && r.rounded.get(*i).is_none_or(|n| *n == 0))
            .map(|(i, _)| (i + 1).to_string())
            .collect();
        if !some.is_empty() {
            let text = if layer.reads_in_place() {
                // Of its overview: the finer levels the map and an export read round in more places.
                format!(
                    "{name}: some values of band(s) {} rounded in its {} × {} overview as it was read and scaled, so the map and an export, which read finer levels too, show rounded values there and in more places",
                    some.join(", "),
                    r.width,
                    r.height
                )
            } else {
                format!(
                    "{name}: some values of band(s) {} rounded as the file was read and scaled: pixels are held as 32-bit floats, exact for whole numbers up to 16,777,216 and to about 7 significant digits, so an export writes the rounded values",
                    some.join(", ")
                )
            };
            notices.push(ReadNotice::loss(LossCode::ChangedRounded, text.into()));
        }
    }
    notices
}

/// How many of a raster's values changed when read as 32-bit floats, as notices say it: "3 values
/// were", and by band ("8 values (band 1: 3, band 2: 5) were") when it has more than one.
/// `None` when none did.
fn rounded_count(r: &Raster) -> Option<String> {
    let total: u64 = r.rounded.iter().sum();
    if total == 0 {
        return None;
    }
    let by_band: Vec<String> = r.rounded.iter().enumerate().filter(|(_, n)| **n > 0).map(|(i, n)| format!("band {}: {n}", i + 1)).collect();
    let (values, verb) = values_were(total);
    Some(if r.band_count() > 1 { format!("{values} ({}) {verb}", by_band.join(", ")) } else { format!("{values} {verb}") })
}

/// "1 value" and "was", or "`n` values" and "were".
fn values_were(n: u64) -> (String, &'static str) {
    if n == 1 { ("1 value".into(), "was") } else { (format!("{n} values"), "were") }
}

/// The longitude/latitude box (west, south, east, north) a scan of `w` × `h` pixels is laid over:
/// the largest one in the view, centred, at the picture's shape and 90% of the view's size.
fn scan_box(s: &Session, w: u32, h: u32) -> [f64; 4] {
    let mut view = super::workspace::view_extent(s);
    if view.is_empty() || view.width() <= 0.0 || view.height() <= 0.0 {
        view = Extent::new(-30.0, -20.0, 30.0, 20.0);
    }
    let c = view.center();
    // A degree of latitude is longer than one of longitude by 1 / cos(latitude) on the map.
    let squash = c.y.to_radians().cos().abs().max(0.05);
    let (aw, ah) = (f64::from(w.max(1)), f64::from(h.max(1)));
    let across = (view.width() * 0.9).min(view.height() * 0.9 * aw / (ah * squash));
    let up = across * ah * squash / aw;
    [c.x - across / 2.0, c.y - up / 2.0, c.x + across / 2.0, c.y + up / 2.0]
}

/// Whether `"as": "scan"` was given for a TIFF, PNG, JPEG or PDF named `name`.
pub(crate) fn wants_scan(p: &Value, name: &str) -> Result<bool, String> {
    if !as_scan(p)? {
        return Ok(false);
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if matches!(ext.as_str(), "tif" | "tiff" | "png" | "jpg" | "jpeg" | "pdf") {
        Ok(true)
    } else {
        Err(format!("{name}: \"as\": \"scan\" opens a TIFF, PNG, JPEG or PDF"))
    }
}

/// Whether `"as"` asks for a scan, before any file is known: absent or null is no, `"scan"` is
/// yes, and anything else (another word, a number) is refused rather than ignored.
pub(crate) fn as_scan(p: &Value) -> Result<bool, String> {
    match p.get("as") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(s)) if s == "scan" => Ok(true),
        Some(other) => Err(format!("unknown \"as\": {other} (\"scan\")")),
    }
}

/// Says what reading several rasters left out ([`loss_lines`]), a notice a line.
pub(crate) fn say_losses(s: &mut Session, losses: Vec<(String, rustgis_data::loss::Note)>) {
    for line in loss_lines(losses) {
        s.say(line);
    }
}

/// What reading several rasters left out, each `(raster, line)`, as it is said: one line a kind (the
/// same line), naming the rasters that share it (three, then a count), as AGENTS.md's Never silent
/// asks.
///
/// Lines that differ only in their numbers ("1 scale…", "2 scale…") are one kind. When the
/// numbers are the same for every raster the kind is said once; when they differ, each raster's
/// own line is said (three rasters or fewer), or the range they give, for each of them ("4
/// rasters (a, b, c, …), each: 1–2 scale…"): never summed, since a size limit isn't a count.
pub(crate) fn loss_lines(losses: Vec<(String, rustgis_data::loss::Note)>) -> Vec<rustgis_data::loss::Note> {
    // A line's kind: its text with each number taken out, and those numbers. A number is a run of
    // digits standing as a word of its own: one inside a name (`scene2024.tif`) stays text.
    fn kind_of(line: &str) -> (Vec<&str>, Vec<u64>) {
        let apart = |c: Option<char>| c.is_none_or(|c| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';' | ':'));
        let (mut parts, mut numbers, mut from) = (Vec::new(), Vec::new(), 0);
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let before = line[..start].chars().next_back();
                let after = line[i..].chars().next();
                if !(apart(before) && apart(after)) {
                    continue;
                }
                match line[start..i].parse::<u64>() {
                    Ok(n) => {
                        parts.push(&line[from..start]);
                        numbers.push(n);
                        from = i;
                    }
                    Err(_) => continue,
                }
            } else {
                i += 1;
            }
        }
        parts.push(&line[from..]);
        (parts, numbers)
    }
    // Each kind: its loss code, its text parts, each number's lowest and highest, and the
    // rasters with their own lines. Lines of different codes are different kinds.
    type Kind = (Option<rustgis_data::loss::LossCode>, Vec<String>, Vec<(u64, u64)>, Vec<(String, String)>);
    let mut kinds: Vec<Kind> = Vec::new();
    for (name, note) in losses {
        let (code, line) = (note.loss, note.text);
        let (parts, numbers) = kind_of(&line);
        let parts_owned: Vec<String> = parts.iter().map(|p| p.to_string()).collect();
        match kinds.iter_mut().find(|(c, p, n, _)| *c == code && *p == parts_owned && n.len() == numbers.len()) {
            Some((_, _, ranges, named)) => {
                for (r, n) in ranges.iter_mut().zip(&numbers) {
                    *r = (r.0.min(*n), r.1.max(*n));
                }
                named.push((name, line));
            }
            None => kinds.push((code, parts_owned, numbers.iter().map(|n| (*n, *n)).collect(), vec![(name, line)])),
        }
    }
    let mut lines = Vec::new();
    for (code, parts, ranges, named) in kinds {
        let line = |text: String| rustgis_data::loss::Note { loss: code, text, tally: None };
        let differ = ranges.iter().any(|(lo, hi)| lo != hi);
        // A few rasters whose numbers differ: each its own, so none is lost in a range.
        if differ && named.len() <= 3 {
            lines.extend(named.into_iter().map(|(name, l)| line(format!("{name}: {l}"))));
            continue;
        }
        let names: Vec<String> = named.into_iter().map(|(name, _)| name).collect();
        let mut line = String::new();
        for (i, part) in parts.iter().enumerate() {
            line.push_str(part);
            if let Some((lo, hi)) = ranges.get(i) {
                line.push_str(&if lo == hi { lo.to_string() } else { format!("{lo}–{hi}") });
            }
        }
        let who = match names.as_slice() {
            [one] => one.clone(),
            _ => {
                let more = if names.len() > 3 { ", …" } else { "" };
                format!("{} rasters ({}{more})", names.len(), names[..names.len().min(3)].join(", "))
            }
        };
        let each = if differ { ", each" } else { "" };
        lines.push(rustgis_data::loss::Note { loss: code, text: format!("{who}{each}: {line}"), tally: None });
    }
    lines
}

/// Opens a raster file by path; `ignored` is said with what reading it lost (options given that
/// don't apply to it).
/// Sessions that wait for in-place reads return the completed size. An interactive session can
/// return `pending: true` and null sizes while the layer's overview is still being read.
/// `crs` is the coordinate system an ASCII grid is read with ([`ascii_crs`]). A GrADS descriptor's
/// cells equal to its `UNDEF` are no data unless `undef` is false ([`grads_read`]): the layer
/// keeps that choice, so the project reads them so again. `page` is a PDF's page, or which of a
/// GrADS file's grids is read ([`raster::grads::Pick::kept`]).
pub fn add_path(
    s: &mut Session,
    path: &str,
    name: Option<&str>,
    page: Option<&str>,
    scan: bool,
    ignored: Option<String>,
    scaled: bool,
    crs: Option<&str>,
    undef: bool,
) -> CmdResult {
    let preview = !s.in_place_wait;
    let read = match super::reads::take::<RasterRead>(s, &read_key(path, page, scan, scaled, preview, crs)) {
        Some(r) => r,
        None => read_raster(path, page, scan, scaled, preview, crs),
    };
    add_path_read(s, path, name, (page, scan, crs), ignored, read, scaled, undef)
}

/// Adds the prepared pixels with the same page, scan and CRS choices they were read with, and a
/// GrADS descriptor's `UNDEF` cells kept as values when `undef` is false (the read is the same).
fn add_path_read(
    s: &mut Session,
    path: &str,
    name: Option<&str>,
    (page, scan, crs): (Option<&str>, bool, Option<&str>),
    ignored: Option<String>,
    read: RasterRead,
    scaled: bool,
    undef: bool,
) -> CmdResult {
    let ReadRaster { raster: mut r, admission } = read?;
    // Kept with the layer only when a no-data value was taken: a NaN UNDEF has none to take,
    // and an Arc/Info grid folder named `.ctl` is not a GrADS descriptor.
    let undef_kept =
        !undef && !raster::aig::is_grid_path(path) && raster::grads::is_descriptor_name(path) && raster::grads::keep_undef(&mut r);
    let keep_crs = keeps_crs(path, scan, &r);
    #[cfg(not(target_arch = "wasm32"))]
    let preview = matches!(&admission, RasterAdmission::Preview(_));
    // Read in place, a file naming its own system takes it from its header: a `"crs"` given that
    // differs is set aside, and said (#4500). A whole read says it as it reads.
    #[cfg(not(target_arch = "wasm32"))]
    let ignored = match (&admission, crs) {
        (RasterAdmission::Tiled(_) | RasterAdmission::Preview(_), Some(given)) if !scan => {
            match raster::given_crs_set_aside(given, r.crs).map_err(|e| format!("{path}: {e}"))? {
                Some(aside) => Some(match ignored {
                    Some(i) => format!("{i}; {aside}"),
                    None => aside,
                }),
                None => ignored,
            }
        }
        _ => ignored,
    };
    // On the drawing grid too: a preview whose overview never lands says the grid's losses.
    r.lost.extend(ignored.clone());
    if scan {
        r = r.into_scan().map_err(|e| format!("{path}: {e}"))?;
    }
    let name = name.map(str::to_string).unwrap_or_else(|| r.name.clone());
    // Absolute, so the project finds it again from anywhere (`absolute`, unlike `canonicalize`,
    // gives plain paths on Windows rather than `\\?\` ones).
    let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
    // A scan is laid over the view as it is added, and that placement makes it reopen as one.
    let (mut rl, reason) = match admission {
        RasterAdmission::Held(reason) => (RasterLayer::from_path(r, full).with_scaled(scaled), reason),
        #[cfg(not(target_arch = "wasm32"))]
        RasterAdmission::Tiled(header) | RasterAdmission::Preview(header) => {
            use crate::render::rustgis_tiles::cog;
            // The worker verified the header against the file revision. Landing only consults
            // the cache, in case a later read retired the header.
            if !cog::info_landed(&full).is_some_and(|current| Arc::ptr_eq(&current, &header)) {
                let message = crate::notice_text::NoticeText::format(
                    "{path}: the verified TIFF header is no longer current. Add the file again",
                    [("path", path.to_string().into())],
                );
                let error = message.english();
                s.notify_text(message, true);
                return Err(error);
            }
            if preview {
                let overview = r.overview;
                let bands = r.band_count();
                let file = full.clone();
                let grid = r.clone();
                let rl = RasterLayer::opening_tiled(full, r, scaled, move |done| {
                    cog::raster::local_overview_for_header(
                        file.clone(),
                        header,
                        move |result| {
                            let (mut raster, fallback) =
                                result.map(|raster| (raster, false)).or_else(|error| fallback_after_preview(&file, &grid, error))?;
                            raster.name.clone_from(&grid.name);
                            raster.lost.extend(ignored);
                            Ok((raster, fallback))
                        },
                        done,
                    );
                });
                let mut result = add_file_raster(s, &name, rl, None, None)?;
                result["width"] = Value::Null;
                result["height"] = Value::Null;
                result["bands"] = json!(bands);
                result["overviewOf"] = json!(overview);
                result["pending"] = json!(true);
                return Ok(result);
            }
            (RasterLayer::tiled_file(r, full).with_scaled(scaled), None)
        }
    };
    // A PDF's page or a GrADS file's grid, kept so the project opens the same one again.
    rl.subdataset = page.map(str::to_string);
    rl.crs = crs.filter(|_| keep_crs).map(str::to_string);
    rl.undef_kept = undef_kept;
    add_file_raster(s, &name, rl, None, reason)
}

/// The explicit CRS of an ASCII import. Other formats retain their existing option handling.
pub fn ascii_crs<'a>(p: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    if !raster::is_ascii_name(name) {
        return Ok(None);
    }
    crs_text(p)
}

/// The explicit CRS of a raster file added by path: an ASCII grid's ([`ascii_crs`]), or that of an HDF4
/// file or a TIFF not opened as a scan, which places one whose own system doesn't (#4500).
pub fn given_crs<'a>(p: &'a Value, name: &str, scan: bool) -> Result<Option<&'a str>, String> {
    if raster::is_tiff_name(name) && !scan || raster::hdf4::is_hdf_name(name) {
        return crs_text(p);
    }
    ascii_crs(p, name)
}

/// [`given_crs`] for a file or folder on this computer (`path`): an Arc/Info grid, named by its folder or its `hdr.adf`
/// (a folder may be called `x.asc` or `x.tif`), takes none, the same answer for both spellings, so the read made before the
/// command and the command look it up by one key. Bytes (an upload, a download) have only a name, whatever a folder of that name
/// holds here, and keep [`given_crs`]'s.
pub fn given_crs_of_path<'a>(p: &'a Value, path: &str, scan: bool) -> Result<Option<&'a str>, String> {
    if raster::aig::is_grid_path(path) {
        return Ok(None);
    }
    given_crs(p, path, scan)
}

/// Whether a layer keeps the `"crs"` it was added with to read its file again: not a scan's, which
/// has no coordinates, nor a TIFF's that the file's own system set aside (#4500), which would
/// otherwise place a file put in its place later.
fn keeps_crs(name: &str, scan: bool, read: &Raster) -> bool {
    !scan && (!raster::is_tiff_name(name) || read.crs_given)
}

/// What a picture says of a `"crs"` given (`name` its file's): a scan has no coordinates, and a PNG,
/// JPEG or PDF page takes none from it.
pub(crate) fn scan_ignores_crs(p: &Value, name: &str, scan: bool) -> Option<String> {
    if !ps(p, "crs").is_some_and(|c| !c.trim().is_empty()) {
        return None;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if scan {
        Some("the \"crs\" given is ignored: a picture opened as a scan has no coordinates".to_string())
    } else if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "pdf") {
        Some(
            "the \"crs\" given is ignored: a PNG, JPEG or PDF page is placed by a world file and .prj beside it, or by its own coordinates (a GeoPDF), not by \"crs\""
                .to_string(),
        )
    } else {
        None
    }
}

/// The `"crs"` parameter's text, trimmed; `None` when absent, null or blank. Its system counts
/// against those typed in commands ([`super::count_typed_crs`]).
fn crs_text(p: &Value) -> Result<Option<&str>, String> {
    match p.get("crs") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => {
            let text = text.trim();
            let text = (!text.is_empty()).then_some(text);
            text.map(super::count_typed_crs).transpose()?;
            Ok(text)
        }
        Some(_) => Err("crs must be coordinate-system text (such as EPSG:32630) or null".into()),
    }
}

/// Whether `layer.addData` opens the PDF at `path` as its PDF layers (#3442): a page placed by its
/// coordinates, unless `"pdfLayers": false`, or one of its layers is asked for ("1#Rios").
pub(crate) fn wants_pdf_layers(path: &str, p: &Value, page: Option<&str>, scan: bool) -> Result<bool, String> {
    if !raster::PDF_PAGES || !raster::is_pdf_name(path) {
        return Ok(false);
    }
    let wanted = match p.get("pdfLayers") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or("\"pdfLayers\" must be true or false")?,
    };
    Ok(wanted && !scan && !page.is_some_and(|p| p.contains(raster::PDF_LAYER_MARK)))
}

/// A PDF's page read for [`add_pdf`]: its PDF layers, and the page as one picture when it has
/// none or they can't be read.
pub(crate) type PdfRead = (Result<raster::PdfLayers, String>, Option<RasterRead>);

/// Reads the PDF at `path` for [`add_pdf`] (ahead, off the frame, in the app).
pub(crate) fn read_pdf(path: &str, page: Option<&str>) -> PdfRead {
    let layers = raster::read_pdf_layers(Path::new(path), page);
    // Cancel ends the read: the page isn't read again as one picture.
    let cancelled = matches!(layers, Err(rustgis_data::DataError::Cancelled));
    let mut layers = layers.map_err(|e| e.to_string());
    // A page without layers comes as one picture from the same read of the file.
    let picture =
        layers.as_mut().ok().and_then(|l| l.picture.take()).map(|raster| Ok(ReadRaster { raster, admission: RasterAdmission::Held(None) }));
    let drawn = cancelled || layers.as_ref().is_ok_and(|l| !l.layers.is_empty());
    let picture = picture.or_else(|| (!drawn).then(|| read_raster_as(path, page, false, false, None)));
    (layers, picture)
}

/// The key [`read_pdf`]'s read ahead is kept by.
pub(crate) fn pdf_key(path: &str, page: Option<&str>) -> String {
    format!("pdf-layers:{}", read_key(path, page, false, false, false, None))
}

/// Opens the PDF at `path` (its `page`) as a group of its PDF layers, or as one picture when it
/// has none, saying why when they couldn't be read.
pub(crate) fn add_pdf(s: &mut Session, path: &str, name: Option<&str>, page: Option<&str>, ignored: Option<String>) -> CmdResult {
    let (lost, picture) = match super::reads::take::<PdfRead>(s, &pdf_key(path, page)).unwrap_or_else(|| read_pdf(path, page)) {
        (Ok(all), None) => return add_pdf_layers(s, PdfFile::Path(path), name, all, ignored, None),
        (Ok(all), Some(picture)) => (all.lost, picture),
        (Err(e), Some(picture)) => (vec![format!("{e}: the page is read as one picture")].into(), picture),
        (Err(e), None) => return Err(format!("{path}: {e}")),
    };
    let picture = picture.map(|mut picture| {
        picture.raster.lost.extend(lost);
        picture
    });
    add_path_read(s, path, name, (page, false, None), ignored, picture, false, true)
}

/// Where a PDF's layers are read again from: its file, or its contents (an upload or a download)
/// and their file name.
pub(crate) enum PdfFile<'a> {
    Path(&'a str),
    Bytes(&'a str, &'a std::sync::Arc<Vec<u8>>),
}

/// Adds a PDF page's layers as a group named `name` or after the file: the PDF's first on top,
/// each shown or hidden as the PDF opens it, and what was read of them said, with `ignored` (the
/// options given that don't apply to it). `zoom` is the adding command's.
fn add_pdf_layers(
    s: &mut Session,
    file: PdfFile<'_>,
    name: Option<&str>,
    mut all: raster::PdfLayers,
    ignored: Option<String>,
    zoom: Option<bool>,
) -> CmdResult {
    if s.map().groups.len() >= rustgis_map::MAX_GROUPS {
        return Err(format!("a map holds at most {} groups", rustgis_map::MAX_GROUPS));
    }
    let (path, full) = match file {
        PdfFile::Path(path) => (path, std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string())),
        PdfFile::Bytes(file_name, _) => (file_name, file_name.to_string()),
    };
    let stem = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("PDF");
    // Cut to MAX_LAYER_NAME characters and said. layer.rename refuses a longer name instead (#1817).
    let mut title = name.unwrap_or(stem).to_string();
    let most = super::layer::MAX_LAYER_NAME;
    if title.chars().count() > most {
        title = format!("{}\u{2026}", title.chars().take(most - 1).collect::<String>());
        all.lost.push(format!("the group's name is cut to {most} characters"));
    }
    all.lost.extend(ignored);
    let names: Vec<String> = all.layers.iter().map(|l| l.name.clone()).collect();
    let mut ids = Vec::with_capacity(names.len());
    // A page without coordinates: its layers laid over one part of the view, though the first
    // frames an empty map.
    let laid = all.layers.first().filter(|l| !l.raster.georeferenced).map(|l| scan_box(s, l.raster.width, l.raster.height));
    // The bottom first, so that each lies over those under it, as in the PDF.
    for l in all.layers.into_iter().rev() {
        let mut rl = match file {
            PdfFile::Path(_) => RasterLayer::from_path(l.raster, full.clone()),
            PdfFile::Bytes(file_name, bytes) => RasterLayer::from_shared(l.raster, file_name, bytes.clone()),
        };
        rl.subdataset = Some(l.subdataset);
        rl.placement = laid;
        let id = add_file_raster(s, &l.name, rl, zoom, None)?["layer"]
            .as_u64()
            .and_then(|i| u32::try_from(i).ok())
            .ok_or("the layer wasn't added")?;
        if let Some(layer) = s.map_mut().layer_mut(id) {
            layer.visible = l.visible;
        }
        ids.push(id);
    }
    // Top first, as the map draws them.
    ids.reverse();
    let mut group = rustgis_map::LayerGroup::new(title.as_str());
    group.children = ids.clone();
    let group_id = s.map_mut().add_group(group);
    for note in all.lost {
        s.say(note.prefixed(&title));
    }
    let more = names.len().saturating_sub(20);
    let tail = if more > 0 { format!(", and {more} more") } else { String::new() };
    let shown = names.iter().take(20).cloned().collect::<Vec<_>>().join(", ");
    s.notify(format!("{title}: added {} PDF layers ({shown}{tail})", names.len()), false);
    if laid.is_some() {
        s.notify(
            format!("{title}: it has no coordinates, so its layers are drawn over the current view until they are georeferenced"),
            false,
        );
    }
    Ok(json!({"group": group_id, "layers": ids}))
}

/// The page `"layer"` asks for when `path` is a PDF's: its number, given as text or as a whole
/// number (a JSON number); `None` when not given, or for a raster that has no pages. Any other
/// value is refused rather than read as the first page.
pub(crate) fn pdf_page(path: &str, p: &Value) -> Result<Option<String>, String> {
    if !raster::is_pdf_name(path) {
        return Ok(None);
    }
    match p.get("layer") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) => Ok(Some(t.trim().to_string()).filter(|t| !t.is_empty())),
        Some(other) => match other.as_u64() {
            Some(n) => Ok(Some(n.to_string())),
            None => Err(format!("\"layer\": {other} isn't a page number")),
        },
    }
}

/// Whether a whole file downloaded from `url` is read off the frame before it is added
/// (`layer.addDownload` with `p`): a PDF page, GRIB or HDF4 raster, ASCII grid, Parquet, FlatGeobuf,
/// GeoPackage, point cloud or ArcGIS package ([`read_download_package`]).
/// Returns its file name, page (or HDF4 raster), whether it is placed by its coordinates, and whether to read
/// a PDF page as its layers (#3442).
/// `None` for anything else, or a page that can't be read here, which `layer.addDownload` reads
/// (or refuses) as it adds it.
#[cfg(not(target_arch = "wasm32"))]
pub fn download_page(url: &str, p: &Value, bytes: &[u8]) -> Option<(String, Option<String>, bool, bool)> {
    let plain = ["service", "coverage", "geolibreProject", "geolibreLayer"]
        .iter()
        .all(|k| p.get(k).is_none_or(|v| v.is_null() || v.as_bool() == Some(false)));
    if !plain {
        return None;
    }
    if let Some(name) = super::layer::package_name(url) {
        return Some((name, None, true, false));
    }
    // A GrADS data file with its descriptor given as text (#3888), read by [`read_download_given`].
    // A failing `"ctl"` or an HTML error page returns `None` instead of scheduling an unused read.
    if let Some((name, _)) = super::layer::grads_given(p, url).ok()? {
        if super::layer::is_html_page(bytes) {
            return None;
        }
        return Some((name, None, true, false));
    }
    let name = super::layer::url_file_name(url, bytes).ok().filter(|n| {
        (raster::PDF_PAGES && raster::is_pdf_name(n))
            || raster::grib::is_grib_name(n)
            || raster::hdf4::is_hdf_name(n)
            || raster::is_ascii_name(n)
            || reads_rows(n)
            || (raster::grads::is_descriptor_name(n) && raster::grads::is_pack(bytes))
    })?;
    let page = if raster::hdf4::is_hdf_name(&name) { layer_text(p).ok()?.map(str::to_string) } else { pdf_page(&name, p).ok()? };
    let scan = wants_scan(p, &name).ok()?;
    let layers = wants_pdf_layers(&name, p, page.as_deref(), scan).ok()?;
    Some((name, page, !scan, layers))
}

/// A downloaded file opened and, when copied, read off the frame.
pub enum DownloadRead {
    Page(Raster),
    /// A GrADS descriptor's grid with the GeoTIFF written of it, both made off the frame, so the
    /// frame only adds them ([`add_grads_pack`]).
    Written(Raster, Vec<u8>),
    Layers(raster::PdfLayers),
    #[cfg(not(target_arch = "wasm32"))]
    Rows(Box<super::layer::OpenedRead>),
    #[cfg(not(target_arch = "wasm32"))]
    Gpkg(Box<super::layer::GpkgBytesRead>),
    /// An ArcGIS package unpacked, with its datasets' reads.
    #[cfg(not(target_arch = "wasm32"))]
    Package(Box<super::packages::PackageRead>),
}

/// Options used by download admission and by the worker to decode a whole file. The resolved
/// file name identifies its format, while the layer title and zoom are applied when it lands.
#[cfg(not(target_arch = "wasm32"))]
const DOWNLOAD_READ_OPTIONS: &[&str] = &[
    "as",
    "layer",
    "pdfLayers",
    "fields",
    "columns",
    "stream",
    "crs",
    "undef",
    "variable",
    "index",
    "ctl",
    "service",
    "coverage",
    "geolibreProject",
    "geolibreLayer",
    // What an ArcGIS package's datasets are chosen and read with, and other files too: a prepared read
    // is kept, whatever the file, only for a request that gives each of these the same value.
    "layers",
    "x",
    "y",
    "wkt",
    "encoding",
    "delimiter",
    "paperSpace",
    "blocks",
    "scaled",
];

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct PreparedDownload {
    name: String,
    options: serde_json::Map<String, Value>,
    read: DownloadRead,
}

#[cfg(not(target_arch = "wasm32"))]
impl PreparedDownload {
    pub(crate) fn new(name: String, p: &Value, read: DownloadRead) -> Self {
        let kept = DOWNLOAD_READ_OPTIONS.iter().chain(&["name"]);
        let options = kept.filter_map(|&key| p.get(key).map(|value| (key.to_string(), value.clone()))).collect();
        Self { name, options, read }
    }

    /// Use the prepared data only for the file name and read options it was opened with.
    pub(super) fn for_request(self, name: &str, p: &Value) -> Option<DownloadRead> {
        let package = matches!(self.read, DownloadRead::Package(_));
        // A null is an option not given: the app leaves it out of what it reads with. So is a
        // package's blank name or layer.
        let blank = |key: &str, v: &Value| package && ["name", "layer"].contains(&key) && v.as_str().is_some_and(|s| s.trim().is_empty());
        let given = |key: &str, of: Option<&Value>| of.filter(|v| !v.is_null() && !blank(key, v)).cloned();
        let same = |key: &str| given(key, self.options.get(key)) == given(key, p.get(key));
        // A package's one dataset is read under the name asked for it.
        let named = !package || same("name");
        (self.name == name && named && DOWNLOAD_READ_OPTIONS.iter().all(|key| same(key))).then_some(self.read)
    }
}

/// Whether a downloaded source is opened by [`read_download_rows`], including its rows if copied.
pub fn reads_rows(name: &str) -> bool {
    super::layer::is_opened_ahead(name) || raster::is_gpkg_name(name) || rustgis_data::lidar::is_lidar_name(name)
}

/// Opens a downloaded vector source off the frame as `layer.addDownload` would, keeping the
/// source and any copied rows. GeoPackages also keep their requested raster reads.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_download_rows(name: &str, bytes: Arc<Vec<u8>>, p: &Value) -> Result<DownloadRead, String> {
    bytes_source_options(p, name)?;
    let fields = super::layer::chosen_fields(p)?;
    if raster::is_gpkg_name(name) {
        return super::layer::read_gpkg_bytes(name, &bytes, p).map(|read| DownloadRead::Gpkg(Box::new(read)));
    }
    let opened = if rustgis_data::lidar::is_lidar_name(name) {
        open_cloud(name, bytes, super::layer::parse_lidar_crs(p)?, b(p, "stream"))
    } else {
        let (params, _) = super::layer::without_parquet_layer(p, name);
        super::layer::open_read(name, bytes, fields.as_deref(), params.as_ref())
    };
    opened.map(|read| DownloadRead::Rows(Box::new(read))).map_err(|e| e.with_context(name))
}

/// Unpacks a downloaded ArcGIS package named `name` in the folder `packages`
/// ([`crate::Session::packages_folder_for`] its address) and reads its datasets, off the frame
/// ([`download_page`]). `None` for any other file.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_download_package(name: &str, bytes: &[u8], packages: Option<&Path>, p: &Value) -> Option<Result<DownloadRead, String>> {
    if !super::packages::has_package_name(name) {
        return None;
    }
    let read = super::layer::package_options(p, name)
        .and_then(|()| packages.ok_or_else(|| super::packages::no_folder(name)))
        .and_then(|packages| super::packages::fetched(name, bytes, packages, p, true));
    Some(read.map(|read| DownloadRead::Package(Box::new(read))))
}

/// Draws a downloaded PDF's page (as its PDF layers when `layers`), or reads a downloaded GRIB
/// file or ASCII grid, off the frame ([`download_page`]), for [`crate::Session::download_landed_page`]: from
/// bytes its retry or landing state already shares, without copying a PDF.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_download_shared_page(
    name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    page: Option<&str>,
    place: bool,
    layers: bool,
    crs: Option<&str>,
    grads: &GradsRead,
) -> Result<DownloadRead, String> {
    if layers {
        return read_shared_pdf(name, bytes, page);
    }
    // A GrADS descriptor and its data file, fetched by address and held as one, its `UNDEF` cells
    // no data unless `undef` is false ([`grads_read`]).
    if raster::grads::is_descriptor_name(name) {
        return read_grads_pack(name, &bytes, grads).and_then(|r| written_grads(name, r)).map(|(r, tiff)| DownloadRead::Written(r, tiff));
    }
    raster::read_shared_page_with_crs(name, bytes, page, place, crs).map(DownloadRead::Page).map_err(|e| e.with_context(name))
}

/// A GrADS descriptor named `name` and the data file fetched beside it ([`raster::grads::pack`]),
/// read as they are by path, as `grads` asks ([`grads_read`]).
pub(crate) fn read_grads_pack(name: &str, pack: &[u8], grads: &GradsRead) -> Result<Raster, String> {
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).filter(|s| !s.is_empty()).unwrap_or("grads");
    let mut r = raster::grads::read_pack(pack, stem, &grads.pick, raster::max_samples()).map_err(|e| format!("{name}: {e}"))?;
    if !grads.undef {
        // Its UNDEF cells, when it has any, kept as values: the GeoTIFF written of it then has no
        // no-data value.
        let _ = raster::grads::keep_undef(&mut r);
    }
    Ok(r)
}

/// Why `"scaled"` does nothing for a GrADS descriptor fetched by address.
pub(crate) const GRADS_SCALED_IGNORED: &str = "scaled was ignored: a GrADS grid's values are read as stored";

/// What `"undef"` takes, said when it is given anything else.
pub(crate) const GRADS_UNDEF_TAKES: &str = "\"undef\" must be true or false";

/// Why `"undef"` does nothing for a file or address that isn't a GrADS descriptor's.
pub(crate) const GRADS_UNDEF_IGNORED: &str = "the \"undef\" given is ignored: only a GrADS descriptor (.ctl) has an UNDEF value";

/// What `"variable"` and `"index"` take, said when they are given anything else (#3888).
pub(crate) const GRADS_VARIABLE_TAKES: &str = "\"variable\" must be the name of one of the GrADS descriptor's variables";
pub(crate) const GRADS_INDEX_TAKES: &str =
    "\"index\" must be an object with \"level\" or \"time\", each a whole number counted from 0, as {\"level\": 2, \"time\": 0}";

/// Why `"variable"` and `"index"` do nothing for a file or address that isn't a GrADS grid's.
pub(crate) const GRADS_PICK_IGNORED: &str =
    "the \"variable\" and \"index\" given are ignored: they choose a GrADS grid's variable, level and time";

/// How a GrADS grid is read, as a command asks for it ([`grads_read`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GradsRead {
    /// Whether its cells equal to `UNDEF` are no data.
    pub undef: bool,
    /// The variable, level and time read.
    pub pick: raster::grads::Pick,
}

impl Default for GradsRead {
    /// The first grid, its cells equal to `UNDEF` no data.
    fn default() -> Self {
        Self { undef: true, pick: raster::grads::Pick::default() }
    }
}

/// How `p` asks for a GrADS grid to be read (#3888). `"undef"`: whether its cells equal to `UNDEF`
/// are no data, true when it is left out or `null`, as before; `false` keeps them as values
/// ([`raster::grads::keep_undef`]). It is read as other true/false parameters are
/// ([`super::bool_value`]). `"variable"` and `"index"`: which of its grids, the first where they are
/// left out, `null` or blank. Anything else is refused.
pub fn grads_read(p: &Value) -> Result<GradsRead, String> {
    let given = |k: &str| p.get(k).filter(|v| !v.is_null());
    let undef = match given("undef") {
        None => true,
        Some(v) => super::bool_value(v).ok_or(GRADS_UNDEF_TAKES)?,
    };
    let mut pick = raster::grads::Pick::default();
    if let Some(v) = given("variable") {
        let name = v.as_str().ok_or(GRADS_VARIABLE_TAKES)?.trim();
        pick.variable = (!name.is_empty()).then(|| name.to_string());
    }
    if let Some(v) = given("index") {
        for (key, at) in v.as_object().ok_or(GRADS_INDEX_TAKES)? {
            let at = if at.is_null() { None } else { Some(at.as_u64().ok_or(GRADS_INDEX_TAKES)?) };
            match key.as_str() {
                "level" => pick.level = at,
                "time" => pick.time = at,
                _ => return Err(GRADS_INDEX_TAKES.into()),
            }
        }
    }
    Ok(GradsRead { undef, pick })
}

/// [`grads_read`] for the file `name`: what chooses a grid is looked at for a descriptor only, as
/// any other file ignores it ([`grads_read_for`] says so).
pub fn grads_read_named(name: &str, p: &Value) -> Result<GradsRead, String> {
    if raster::grads::is_descriptor_name(name) { grads_read(p) } else { grads_read(&json!({"undef": p.get("undef")})) }
}

/// [`grads_read`] for a command whose file or address is a GrADS grid's when `grads`: one that
/// isn't says what was given for it is ignored ([`GRADS_UNDEF_IGNORED`], [`GRADS_PICK_IGNORED`]).
pub(crate) fn grads_read_for(s: &mut Session, p: &Value, grads: bool) -> Result<GradsRead, String> {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    if grads {
        return grads_read(p);
    }
    let read = grads_read(&json!({"undef": p.get("undef")}))?;
    if given("undef") {
        s.notify(GRADS_UNDEF_IGNORED, false);
    }
    if given("variable") || given("index") {
        s.notify(GRADS_PICK_IGNORED, false);
    }
    Ok(read)
}

/// What `"ctl"` takes, said when it is given anything else (#3888).
pub(crate) const GRADS_CTL_TAKES: &str = "\"ctl\" must be the text of a GrADS descriptor (what a .ctl file holds)";

/// Why an empty `"ctl"` is refused.
pub(crate) const GRADS_CTL_EMPTY: &str = "\"ctl\" is empty: give the text of a GrADS descriptor (what a .ctl file holds)";

/// What every refusal of `"ctl"` for the file or address it is given with starts with.
const GRADS_CTL_READS: &str = "\"ctl\" reads a GrADS data file (.bin, .dat, .grd…) whole with the descriptor given";

/// The read options `"ctl"` leaves unread: a GrADS data file has no columns, layers, pages, box or
/// dates to choose, and isn't a GRIB file or a service's layer or coverage, so any given is said
/// ignored ([`grads_given_ignored`]). The app passes them on to the download it adds.
pub const GRADS_CTL_IGNORES: &[&str] = &[
    "x",
    "y",
    "wkt",
    "delimiter",
    "where",
    "cellSize",
    "paperSpace",
    "blocks",
    "pdfLayers",
    "start",
    "end",
    "unit",
    "interval",
    "format",
    "bounds",
    "coverageCrs",
];

/// Says, once, the read options given with `"ctl"` for the data file `name` that it doesn't read
/// ([`GRADS_CTL_IGNORES`]): any but `null`, `false` or blank text.
fn grads_given_ignored(s: &mut Session, p: &Value, name: &str) {
    let given: Vec<String> = GRADS_CTL_IGNORES
        .iter()
        .filter(|k| {
            p.get(**k).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false) && v.as_str().is_none_or(|t| !t.trim().is_empty()))
        })
        .map(|k| format!("\"{k}\""))
        .collect();
    if !given.is_empty() {
        let isnt = if given.len() == 1 { "isn't" } else { "aren't" };
        s.notify(
            format!(
                "{name}: {} given {isnt} applied: a GrADS data file is read whole with the descriptor given (\"ctl\")",
                given.join(", ")
            ),
            false,
        );
    }
}

/// The parameters that read a file or address another way than whole, which `"ctl"` doesn't take.
const GRADS_CTL_NOT_WITH: &[&str] = &["as", "bbox", "bytes", "cog", "cube", "dates", "service", "allPages", "coverage", "stream", "layers"];

/// A GrADS descriptor given as text (`"ctl"`, #3888) for the data file named `name`, published
/// without its `.ctl`: `None` when left out or `null`. Anything but text, empty text or text longer than a
/// descriptor is read to is refused, and so is `"ctl"` for a `.ctl` (which names its own data file),
/// for a file whose name says another format RustGIS reads, GDAL's rasters and an Arc/Info grid's
/// `.adf` files included on all targets (`.dat` and `.grd` stay GrADS's), and with a
/// parameter that reads the file another way than whole ([`GRADS_CTL_NOT_WITH`]).
pub(crate) fn grads_ctl<'a>(p: &'a Value, name: &str) -> Result<Option<&'a str>, String> {
    let Some(v) = p.get("ctl").filter(|v| !v.is_null()) else { return Ok(None) };
    let text = v.as_str().ok_or(GRADS_CTL_TAKES)?;
    if text.trim().is_empty() {
        return Err(GRADS_CTL_EMPTY.into());
    }
    let max = raster::grads::MAX_DESCRIPTOR_BYTES;
    if text.len() as u64 > max {
        return Err(format!("\"ctl\" is more than the {max} bytes a GrADS descriptor is read to"));
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
    if raster::grads::is_descriptor_name(name) {
        return Err(format!("{GRADS_CTL_READS}, and this names a .ctl file, which names its own data file: leave out \"ctl\""));
    }
    // A raster GDAL reads is another format too on both desktop and browser, but a `.grd` is GrADS's as often.
    let gdal = ext != "grd" && raster::is_gdal_raster_name(name);
    // An Arc/Info grid's files (`hdr.adf`, `w001001.adf`) are another format too, though in no format list.
    if gdal
        || ext == "adf"
        || rustgis_data::formats::esri_package(&ext).is_some()
        || (ext != "dat" && (super::layer::url_names_format(name, &ext) || rustgis_data::formats::by_extension(&ext).is_some()))
    {
        return Err(format!("{GRADS_CTL_READS}, and this names a .{ext} file: leave out \"ctl\""));
    }
    if let Some(k) = GRADS_CTL_NOT_WITH.iter().find(|k| p.get(**k).is_some_and(|v| !v.is_null() && v.as_bool() != Some(false))) {
        return Err(format!("{GRADS_CTL_READS}: leave out \"{k}\""));
    }
    Ok(Some(text))
}

/// The grid of a GrADS data file named `name` read with the descriptor given as text (`read`,
/// [`raster::grads::read_given`]), with the GeoTIFF the project keeps of it: its cells equal to
/// `UNDEF` no data unless `undef` is false ([`grads_read`]).
pub(crate) fn grads_given_written(name: &str, read: rustgis_data::Result<Raster>, undef: bool) -> GradsGiven {
    let mut r = read.map_err(|e| format!("{name}: {e}"))?;
    if !undef {
        let _ = raster::grads::keep_undef(&mut r);
    }
    written_grads(name, r)
}

/// A GrADS data file's grid read with the descriptor given, and the GeoTIFF written of it.
pub(crate) type GradsGiven = Result<(Raster, Vec<u8>), String>;

/// [`grads_given_written`] for the data file at `path`, read a row at a time
/// ([`raster::grads::read_given_file`]): off the frame in the desktop app ([`grads_given_key`]).
pub(crate) fn read_grads_given_path(path: &str, ctl: &str, grads: &GradsRead) -> GradsGiven {
    grads_given_written(path, raster::grads::read_given_file(ctl, Path::new(path), &grads.pick), grads.undef)
}

/// The key a read ahead of [`read_grads_given_path`] is kept by: the file, the descriptor given and what is read of it.
pub(crate) fn grads_given_key(path: &str, ctl: &str, grads: &GradsRead) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ctl.hash(&mut h);
    format!("grads-ctl:{}:{:?}:{:016x}:{path}", grads.undef, grads.pick.text(), h.finish())
}

/// Adds a GrADS data file at `path` read with the descriptor given as text (`"ctl"`, #3888), as a
/// `.ctl`'s grid by address is kept ([`add_grads_written`]): the read the app made off the frame,
/// else one made here.
pub(crate) fn add_grads_given_path(s: &mut Session, p: &Value, path: &str, ctl: &str, grads: &GradsRead) -> CmdResult {
    if p.get("scaled").is_some_and(|v| !v.is_null()) {
        s.notify(GRADS_SCALED_IGNORED, false);
    }
    let read =
        super::reads::take::<GradsGiven>(s, &grads_given_key(path, ctl, grads)).unwrap_or_else(|| read_grads_given_path(path, ctl, grads));
    let (r, tiff) = read?;
    grads_given_ignored(s, p, path);
    add_grads_written(s, p, r, tiff, None, GRADS_GIVEN_KEPT)
}

/// Adds the downloaded GrADS data file named `name` (`bytes`) read with the descriptor given as
/// text (`"ctl"`, #3888; `drawn` when the app read it off the frame), as [`add_grads_pack`] adds a
/// `.ctl`'s: the bytes are read where they lie and let go before the GeoTIFF is written.
fn add_grads_given(
    s: &mut Session,
    p: &Value,
    name: &str,
    ctl: &str,
    bytes: Arc<Vec<u8>>,
    zoom: Option<bool>,
    drawn: Option<DownloadRead>,
) -> CmdResult {
    if super::layer::is_html_page(&bytes) {
        return Err(format!("{name}: a web page answered, not a data file"));
    }
    if p.get("scaled").is_some_and(|v| !v.is_null()) {
        s.notify(GRADS_SCALED_IGNORED, false);
    }
    let (r, tiff) = match drawn {
        Some(DownloadRead::Written(r, tiff)) => {
            drop(bytes);
            (r, tiff)
        }
        _ => {
            let grads = grads_read(p)?;
            let read = raster::grads::read_given(ctl, &bytes, name, &grads.pick, raster::max_samples());
            drop(bytes);
            grads_given_written(name, read, grads.undef)?
        }
    };
    grads_given_ignored(s, p, name);
    add_grads_written(s, p, r, tiff, zoom, GRADS_GIVEN_KEPT)
}

/// The desktop's off-frame read of a downloaded GrADS data file whose descriptor `p` gives as text
/// (`"ctl"`), as [`read_download_shared_page`] reads a `.ctl`'s: `None` when none is given.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_download_given(name: &str, bytes: &[u8], p: &Value) -> Option<Result<DownloadRead, String>> {
    let ctl = match grads_ctl(p, name) {
        Ok(ctl) => ctl?,
        Err(e) => return Some(Err(e)),
    };
    if super::layer::is_html_page(bytes) {
        return Some(Err(format!("{name}: a web page answered, not a data file")));
    }
    let read =
        |g: GradsRead| grads_given_written(name, raster::grads::read_given(ctl, bytes, name, &g.pick, raster::max_samples()), g.undef);
    Some(grads_read(p).and_then(read).map(|(r, tiff)| DownloadRead::Written(r, tiff)))
}

/// What a GrADS data file read with the descriptor given says of what the project keeps of it.
pub(crate) const GRADS_GIVEN_KEPT: &str = "the grid read is kept in the project as a GeoTIFF; the data file and the descriptor given (\"ctl\") aren't kept, so they aren't read again";

/// A GrADS grid `r` of the descriptor `name` with the GeoTIFF the project keeps of it (the cells
/// are all it keeps). Off the frame where the app reads the download there, so the frame doesn't
/// write it.
fn written_grads(name: &str, r: Raster) -> Result<(Raster, Vec<u8>), String> {
    let tiff = rustgis_data::raster::geotiff::write_all(&r).map_err(|e| format!("{name}: {e}"))?;
    Ok((r, tiff))
}

/// Adds the grid of a GrADS descriptor and its data file fetched by address (`pack`; `drawn` when
/// the app read it and wrote its GeoTIFF off the frame), named `name`. It is kept in the project
/// as a GeoTIFF written of the cells: the descriptor and its data file aren't kept, and an older
/// release reads it as any GeoTIFF. Where the app didn't read it off the frame, the read and the
/// write run here: the pack is let go once the grid is read, before the file is written. A pack
/// already read on the worker is let go on landing. The write doesn't look at Cancel.
fn add_grads_pack(
    s: &mut Session,
    p: &Value,
    name: &str,
    pack: Arc<Vec<u8>>,
    zoom: Option<bool>,
    drawn: Option<DownloadRead>,
) -> CmdResult {
    let (r, tiff) = match drawn {
        Some(DownloadRead::Written(r, tiff)) => {
            drop(pack);
            (r, tiff)
        }
        // The pack is let go once the grid is read, before the GeoTIFF is written.
        _ => {
            let r = read_grads_pack(name, &pack, &grads_read(p)?)?;
            drop(pack);
            written_grads(name, r)?
        }
    };
    add_grads_written(
        s,
        p,
        r,
        tiff,
        zoom,
        "the grid read is kept in the project as a GeoTIFF; the .ctl and its data file aren't kept, so they aren't fetched again",
    )
}

/// Adds a GrADS grid `r` with the GeoTIFF the project keeps of it (`tiff`), saying `kept` of it.
fn add_grads_written(s: &mut Session, p: &Value, mut r: Raster, tiff: Vec<u8>, zoom: Option<bool>, kept: &str) -> CmdResult {
    // What a "layer" or "crs" given means for it, said as it is for the descriptor by path.
    r.lost.extend(raster::grads_ignores(ps(p, "layer"), ps(p, "crs")));
    r.lost.push(kept.to_string());
    let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| r.name.clone());
    let stem = r.name.clone();
    add_file_raster(s, &title, RasterLayer::from_written(r, format!("{stem}.tif"), tiff), zoom, None)
}

/// A PDF's contents named `name` read as [`read_pdf`] reads its file: its page's PDF layers, or
/// the page as one picture when it has none, or they can't be read (said); Cancel ends the read.
pub(crate) fn read_shared_pdf(name: &str, bytes: std::sync::Arc<Vec<u8>>, page: Option<&str>) -> Result<DownloadRead, String> {
    let picture = |lost: rustgis_data::loss::Notes, r: Option<Raster>| -> Result<DownloadRead, String> {
        let mut r = match r {
            Some(r) => r,
            None => raster::read_shared_page(name, bytes.clone(), page, true).map_err(|e| e.with_context(name))?,
        };
        r.lost.extend(lost);
        Ok(DownloadRead::Page(r))
    };
    match raster::read_shared_pdf_layers(name, bytes.clone(), page) {
        Ok(all) if !all.layers.is_empty() => Ok(DownloadRead::Layers(all)),
        Ok(mut all) => {
            let r = all.picture.take();
            picture(all.lost, r)
        }
        Err(e @ rustgis_data::DataError::Cancelled) => Err(format!("{name}: {e}")),
        Err(e) => picture(vec![format!("{e}: the page is read as one picture")].into(), None),
    }
}

/// The raster at `path` (a PDF's `page`), read whole, or for a large tiled GeoTIFF on this
/// computer its overview, read in place. A scan is read as the file holds it, without a
/// world file (#2075), and `crs` is the CRS an ASCII grid is read with. The fallback carries the
/// admission reason if it holds an overview. A changed source stops admission. When both reads
/// fail, the error includes what stopped the in-place overview read.
/// When `scaled`, the raster read (whole, or the overview of one read in place) has its bands'
/// scales and offsets applied as it is read ([`rustgis_map::raster::physical_units`]), here, off
/// the window where the read is.
pub(crate) fn read_raster_as(path: &str, page: Option<&str>, scan: bool, scaled: bool, crs: Option<&str>) -> RasterRead {
    read_raster(path, page, scan, scaled, false, crs)
}

pub(crate) fn read_raster(path: &str, page: Option<&str>, scan: bool, scaled: bool, preview: bool, crs: Option<&str>) -> RasterRead {
    #[cfg(target_arch = "wasm32")]
    let _ = preview;
    #[cfg(not(target_arch = "wasm32"))]
    let refusal = if !scan && page.is_none() {
        use crate::render::rustgis_tiles::cog;
        let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
        match tiled_admission(&full) {
            Ok(info) if preview => match cog::raster::display_grid(&full, &info, scaled) {
                Ok(mut grid) => {
                    grid.name = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("raster").to_string();
                    return Ok(ReadRaster { raster: grid, admission: RasterAdmission::Preview(info) });
                }
                Err(error) => {
                    rustgis_data::progress::check().map_err(|error| error.to_string())?;
                    if cog::local_revision_changed(&error) {
                        return Err(error);
                    }
                    Some(AdmissionRefusal::PreviewGrid(error))
                }
            },
            Ok(info) => {
                let name = Path::new(path).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
                match cog::raster::local_overview_blocking(&full, info.clone()) {
                    Ok(mut raster) => {
                        raster.name = name.to_string();
                        rustgis_map::raster::physical_units(&mut raster, scaled);
                        return Ok(ReadRaster { raster, admission: RasterAdmission::Tiled(info) });
                    }
                    Err(error) => {
                        rustgis_data::progress::check().map_err(|error| error.to_string())?;
                        if cog::local_revision_changed(&error) {
                            return Err(error);
                        }
                        Some(AdmissionRefusal::OverviewRead(error))
                    }
                }
            }
            Err(AdmissionRefusal::NotLocalTiff) => None,
            Err(AdmissionRefusal::Header(error)) if cog::local_revision_changed(&error) => return Err(error),
            // The in-place reader takes a file's system from its header only: one placed by the
            // `"crs"` given (#4500) is read whole, or its overview.
            Err(AdmissionRefusal::Header(error)) if crs.is_some() && error.contains(raster::geotiff::GIVE_CRS) => {
                Some(AdmissionRefusal::GivenCrs)
            }
            Err(refusal) => Some(refusal),
        }
    } else {
        None
    };

    let p = Path::new(path);
    let read = if scan { raster::read_path_unplaced(p, page, crs) } else { raster::read_path_with(p, page, crs) };
    match read {
        Ok(mut raster) => {
            rustgis_map::raster::physical_units(&mut raster, scaled);
            #[cfg(not(target_arch = "wasm32"))]
            let reason = refusal
                .filter(|refusal| raster.overview.is_some() || matches!(refusal, AdmissionRefusal::PreviewGrid(_)))
                .map(AdmissionRefusal::message);
            #[cfg(target_arch = "wasm32")]
            let reason = None;
            Ok(ReadRaster { raster, admission: RasterAdmission::Held(reason) })
        }
        Err(error) => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(refusal @ (AdmissionRefusal::OverviewRead(_) | AdmissionRefusal::PreviewGrid(_))) = refusal
                && !matches!(error, rustgis_data::DataError::Cancelled)
            {
                return Err(format!("{}\n{}", error.with_context(path), refusal.message().english()));
            }
            Err(error.with_context(path))
        }
    }
}

/// The same fallback that Add Data tries for an unusable overview, tied to the revision which
/// supplied the preview. Cancel and a file replacement end this opening without reading again.
#[cfg(not(target_arch = "wasm32"))]
fn fallback_after_preview(path: &str, grid: &Raster, error: String) -> Result<(Raster, bool), String> {
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    if crate::render::rustgis_tiles::cog::local_revision_changed(&error) {
        return Err(error);
    }
    let file = Path::new(path);
    if raster::world::beside(file).is_some() {
        return Err(format!("{path}: a world file appeared while reading the raster. Use Reload Data"));
    }
    let reason = AdmissionRefusal::OverviewRead(error).message().english();
    let mut raster = raster::read_displayed_tiff(file, grid).map_err(|error| format!("{path}: {error}\n{reason}"))?;
    raster.lost.push(reason);
    Ok((raster, true))
}

/// The most samples a raster file is held whole with: [`raster::max_samples`], or under test what
/// [`HELD_WHOLE`] sets on this thread, as no small fixture reaches the real limit.
#[cfg(not(target_arch = "wasm32"))]
fn held_whole() -> usize {
    #[cfg(test)]
    if let Some(max) = HELD_WHOLE.with(std::cell::Cell::get) {
        return max;
    }
    raster::max_samples()
}

#[cfg(test)]
thread_local! {
    /// [`held_whole`]'s limit on this thread, under test.
    pub(crate) static HELD_WHOLE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

pub(crate) type RasterRead = Result<ReadRaster, String>;

/// An Add Data read and its admission decision, carried together through read-ahead.
pub(crate) struct ReadRaster {
    raster: Raster,
    admission: RasterAdmission,
}

enum RasterAdmission {
    Held(Option<crate::notice_text::NoticeText>),
    /// The same header the worker used to decode and verify the local overview.
    #[cfg(not(target_arch = "wasm32"))]
    Tiled(Arc<crate::render::rustgis_tiles::cog::Info>),
    /// The admitted header, with no pixels held yet.
    #[cfg(not(target_arch = "wasm32"))]
    Preview(Arc<crate::render::rustgis_tiles::cog::Info>),
}

#[cfg(not(target_arch = "wasm32"))]
enum AdmissionRefusal {
    NotLocalTiff,
    BelowThreshold,
    PathFragment,
    WorldFile,
    Strips,
    Header(String),
    IncompleteScan(String),
    HeaderNotice(String),
    OverviewLimit(crate::render::rustgis_tiles::cog::raster::OverviewRefusal),
    OverviewRead(String),
    PreviewGrid(String),
    GivenCrs,
}

#[cfg(not(target_arch = "wasm32"))]
impl AdmissionRefusal {
    fn message(self) -> crate::notice_text::NoticeText {
        use crate::notice_text::NoticeText;
        use crate::render::rustgis_tiles::cog::raster::OverviewRefusal;
        match self {
            Self::NotLocalTiff => NoticeText::term("the source is not a local GeoTIFF eligible for in-place reading"),
            Self::BelowThreshold => NoticeText::term("its sample count is below the threshold for trying the in-place reader"),
            Self::PathFragment => NoticeText::term("the file name contains #. Rename a copy without #"),
            Self::WorldFile => {
                NoticeText::term("the in-place reader cannot use the world file. Use a copy with the coordinates embedded in the TIFF")
            }
            Self::Strips => NoticeText::term("this GeoTIFF stores its pixels in strips. Use a tiled copy"),
            Self::Header(error) => {
                NoticeText::format("the TIFF header could not be read for in-place use ({detail})", [("detail", error.into())])
            }
            Self::IncompleteScan(detail) => NoticeText::format(
                "the scan could not check every TIFF image directory for overviews and masks ({detail})",
                [("detail", detail.into())],
            ),
            Self::HeaderNotice(detail) => {
                NoticeText::format("the in-place reader reports a problem with the TIFF header ({detail})", [("detail", detail.into())])
            }
            Self::OverviewLimit(OverviewRefusal::NoImage) => NoticeText::term("the TIFF header contains no usable image"),
            Self::OverviewLimit(OverviewRefusal::IncompleteScan) => {
                NoticeText::term("the TIFF image directory scan ended before a usable overview was found")
            }
            Self::OverviewLimit(OverviewRefusal::NoOverviews) => NoticeText::term(
                "the GeoTIFF has no overviews and its full image exceeds the in-place overview limit. Add smaller internal overviews",
            ),
            Self::OverviewLimit(OverviewRefusal::CoarsestTooLarge { width, height, bands }) => NoticeText::format(
                "its coarsest usable overview ({width} × {height}, {bands} bands) exceeds the in-place overview limit. Use a smaller area or a coarser overview",
                [("width", width.to_string().into()), ("height", height.to_string().into()), ("bands", bands.to_string().into())],
            ),
            Self::OverviewRead(error) => {
                NoticeText::format("its in-place overview could not be read ({detail})", [("detail", error.into())])
            }
            Self::PreviewGrid(error) => {
                NoticeText::format("its in-place preview could not be prepared ({detail})", [("detail", error.into())])
            }
            Self::GivenCrs => NoticeText::term(
                "the in-place reader takes the coordinate system from the TIFF header, which names none that can be placed, so it is read with the \"crs\" given instead",
            ),
        }
    }
}

/// Whether a reopened local file still qualifies for in-place reading.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tiled_in_place(path: &str) -> bool {
    tiled_admission(path).is_ok()
}

/// A large tiled local GeoTIFF qualifies once the header scan reaches the end without
/// losses, its sidecar metadata is supported, and one image fits the overview budget. Band
/// metadata or a Copyright tag it can't read doesn't count: that is said, as when read whole.
/// The header wait runs off the UI thread and has the existing two-minute timeout.
#[cfg(not(target_arch = "wasm32"))]
fn tiled_admission(path: &str) -> Result<Arc<crate::render::rustgis_tiles::cog::Info>, AdmissionRefusal> {
    use crate::render::rustgis_tiles::cog;
    use crate::render::rustgis_tiles::{address::Reach, cache};

    if !cog::is_local_file(path) || cache::ceiling_for(path) != Reach::Local {
        return Err(AdmissionRefusal::NotLocalTiff);
    }
    // A `#` would be taken for a look's start by the in-place reader.
    if path.contains('#') {
        return Err(AdmissionRefusal::PathFragment);
    }
    let p = Path::new(path);
    if !p.is_file() {
        return Err(AdmissionRefusal::NotLocalTiff);
    }
    if raster::world::beside(p).is_some() {
        return Err(AdmissionRefusal::WorldFile);
    }
    cog::probe_local_open(path, local_layout_admission).map_err(AdmissionRefusal::Header)?
}

#[cfg(not(target_arch = "wasm32"))]
fn local_layout_admission(info: &crate::render::rustgis_tiles::cog::Info) -> Result<(), AdmissionRefusal> {
    use crate::render::rustgis_tiles::cog;
    let layout = &info.layout;
    let pixels = layout.levels.first().map_or(0, |f| u64::from(f.width) * u64::from(f.height));
    let samples = pixels.saturating_mul(layout.bands.max(1) as u64);
    if samples <= held_whole() as u64 {
        return Err(AdmissionRefusal::BelowThreshold);
    }
    if layout.strips {
        return Err(AdmissionRefusal::Strips);
    }
    if !layout.scan_complete {
        // The parser reports why it stopped before appending any notices about skipped
        // images. Use that detail without publishing a loss from a reader we did not use.
        let detail = layout.scan_stop_reason().unwrap_or_default();
        return Err(AdmissionRefusal::IncompleteScan(detail.to_string()));
    }
    let copyright = Some(rustgis_data::loss::LossCode::DroppedCopyright);
    if let Some(note) = layout.lost.iter().find(|note| note.loss != copyright) {
        return Err(AdmissionRefusal::HeaderNotice(note.text.clone()));
    }
    cog::raster::local_overview_choice(info).map_err(AdmissionRefusal::OverviewLimit)?;
    Ok(())
}

/// The key [`add_path`]'s read of `path` (a PDF's `page`) is taken by (see [`super::reads`]): a
/// scan's read, without the world file, isn't another's, nor is another page's.
pub(crate) fn read_key(path: &str, page: Option<&str>, scan: bool, scaled: bool, preview: bool, crs: Option<&str>) -> String {
    if let Some(crs) = crs {
        return format!("raster-crs:{}", json!([path, page, scan, scaled, preview, crs]));
    }
    let path = match page {
        Some(page) => format!("{path}#page={page}"),
        None => path.to_string(),
    };
    // A read with its values as stored isn't one in physical units.
    let path = if scaled { path } else { format!("{path}#stored") };
    let kind = if scan {
        "raster-scan"
    } else if preview {
        "raster-preview"
    } else {
        "raster"
    };
    format!("{kind}:{path}")
}

/// A raster GDAL converts (or an HDF4 one read natively) and its subdataset.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type GdalRead = Result<(Option<String>, Raster), String>;

/// The raster GDAL converts from `path` (`layer` its subdataset, `crs` a coordinate system the
/// file doesn't say), with the subdataset read. The system given is counted here: read back from
/// the converted file, it is that file's. An HDF4 file (MODIS) is read without GDAL (#396).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_gdal(path: &str, layer: Option<&str>, crs: Option<&str>, scaled: bool) -> GdalRead {
    use rustgis_data::raster::gdal;
    crs.map(super::count_typed_crs).transpose()?;
    let file = Path::new(path);
    let read = if raster::hdf4::is_hdf4_file(file) {
        raster::read_hdf4(file, layer, crs).map(|(r, subdataset)| (subdataset, r))
    } else {
        gdal::convert(file, layer, crs).and_then(|c| raster::read_converted(file, &c).map(|r| (c.subdataset, r)))
    };
    let (subdataset, mut r) = read.map_err(|e| e.with_context(path))?;
    rustgis_map::raster::physical_units(&mut r, scaled);
    Ok((subdataset, r))
}

/// The key [`add_gdal_path`]'s read of `path` is taken by (see [`super::reads`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn gdal_key(path: &str, scaled: bool) -> String {
    if scaled { format!("gdal:{path}") } else { format!("gdal:{path}#stored") }
}

/// Adds a raster already converted and read by GDAL ([`read_gdal`]), without running GDAL again.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_gdal_read(s: &mut Session, p: &Value, path: &str, scaled: bool, subdataset: Option<String>, r: Raster) -> CmdResult {
    // What converting found (a system GDAL assumed, variables not added) is in `r.lost`
    // ([`raster::read_converted`]), said once with the layer's other losses by `read_notices`.
    let name = text(p, "name").map(str::to_string).unwrap_or_else(|| r.name.clone());
    // A project names the file itself, with the subdataset and coordinate system chosen, and
    // converts it again (from the cache, while it is there) when it opens.
    let full = std::path::absolute(path).map(|p| p.display().to_string()).unwrap_or_else(|_| path.to_string());
    let mut rl = RasterLayer::from_path(r, full).with_scaled(scaled);
    rl.subdataset = subdataset;
    // One that isn't text is refused here too: a geodatabase's rasters land without `add_gdal_path`.
    rl.crs = crs_text(p)?.map(str::to_string);
    add_file_raster(s, &name, rl, None, None)
}

/// Adds a raster GDAL reads (converted once to a GeoTIFF in the cache): `"layer"` picks a
/// subdataset (a NetCDF variable) and `"crs"` gives a coordinate system the file doesn't say.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_gdal_path(s: &mut Session, p: &Value, path: &str) -> CmdResult {
    let (scaled, layer, crs) = (super::layer::scaled(p), layer_text(p)?, crs_text(p)?);
    let (subdataset, r) = match super::reads::take::<GdalRead>(s, &gdal_key(path, scaled)) {
        Some(read) => read,
        None => read_gdal(path, layer, crs, scaled),
    }?;
    add_gdal_read(s, p, path, scaled, subdataset, r)
}

/// Adds an uploaded or downloaded HDF4 file's raster (`"layer"` names it, `"crs"` a coordinate
/// system it doesn't say), as [`add_gdal_path`] does by path. The project keeps the file. `drawn`:
/// the raster, when it was read off the frame ([`download_page`], [`add_bytes_ahead`]).
fn add_hdf4_bytes(
    s: &mut Session,
    p: &Value,
    name: String,
    bytes: Arc<Vec<u8>>,
    zoom: Option<bool>,
    drawn: Option<DownloadRead>,
) -> CmdResult {
    let (layer, crs) = (layer_text(p)?, crs_text(p)?);
    let mut r = match drawn {
        Some(DownloadRead::Page(r)) => r,
        _ => raster::hdf4::read_bytes(&name, &bytes, layer, crs).map_err(|e| e.with_context(&name))?.raster,
    };
    // The one read, so that opening the project doesn't name the file's others again.
    let subdataset = raster::hdf4::subdataset_of(&name, &r);
    let scaled = super::layer::scaled(p);
    rustgis_map::raster::physical_units(&mut r, scaled);
    let title = text(p, "name").map_or_else(|| r.name.clone(), str::to_string);
    let mut rl = RasterLayer::from_shared(r, name, bytes).with_scaled(scaled);
    rl.subdataset = subdataset;
    rl.crs = crs.map(str::to_string);
    add_file_raster(s, &title, rl, zoom, None)
}

/// The `"layer"` parameter's text, which names a raster of the file, trimmed; `None` when absent,
/// null or blank. A number isn't one: it is refused rather than another raster read.
fn layer_text(p: &Value) -> Result<Option<&str>, String> {
    match p.get("layer") {
        None | Some(Value::Null | Value::String(_)) => Ok(text(p, "layer")),
        Some(_) => Err("layer must be the name of one of the file's rasters, as text, or null".into()),
    }
}

/// A text parameter given, trimmed.
fn text<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    ps(p, key).map(str::trim).filter(|v| !v.is_empty())
}

/// Adds an uploaded or downloaded JPEG 2000 raster, converted by GDAL to a GeoTIFF that the project
/// keeps (it opens again without GDAL or the source file, as an uploaded GeoTIFF does).
#[cfg(not(target_arch = "wasm32"))]
fn add_jpeg2000_bytes(s: &mut Session, p: &Value, name: &str, bytes: Vec<u8>, zoom: Option<bool>) -> CmdResult {
    let crs = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty());
    crs.map(super::count_typed_crs).transpose()?;
    let c = raster::gdal::convert_jpeg2000(bytes, crs, MAX_UPLOAD_BYTES as u64).map_err(|e| format!("{name}: {e}"))?;
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    let file_name = format!("{stem}.tif");
    let mut r = raster::read_bytes(&file_name, &c.tif).map_err(|e| e.with_context(name))?;
    let scaled = super::layer::scaled(p);
    rustgis_map::raster::physical_units(&mut r, scaled);
    // The GeoTIFF GDAL made names the WGS 84 it assumed, as if the file had.
    r.crs_assumed |= c.assumed_lonlat;
    if c.assumed_lonlat {
        // As reading the converted file by path says it: an assumption, with its code.
        s.say(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::AssumedCrs,
            format!("{name} doesn't say its coordinate system; its coordinates look like longitude/latitude, so it's read as WGS 84 (give \"crs\" if not)"),
        ));
    }
    let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| r.name.clone());
    add_file_raster(s, &title, RasterLayer::from_bytes(r, file_name, c.tif).with_scaled(scaled), zoom, None)
}

/// Strips directory components from an uploaded/text `fileName`, keeping only a plain file name.
pub(crate) fn bytes_file_name(raw: &str) -> Option<&str> {
    let leaf = raw.trim().rsplit(['/', '\\']).next()?.trim();
    let leaf = std::path::Path::new(leaf).file_name().and_then(|n| n.to_str()).unwrap_or(leaf).trim();
    (!leaf.is_empty() && leaf != "." && leaf != "..").then_some(leaf)
}

/// Whether `layer.addDataBytes` names a JPEG 2000 upload (which runs `gdal_translate` via temp files).
pub(crate) fn bytes_is_jpeg2000(p: &Value) -> bool {
    ps(p, "fileName").is_some_and(|raw| raster::is_jpeg2000_name(raw.trim()) || bytes_file_name(raw).is_some_and(raster::is_jpeg2000_name))
}

/// Imports base64 file contents, applying the platform's upload cap before decoding.
pub(crate) fn add_bytes<const LIMIT: usize>(s: &mut Session, p: &Value) -> CmdResult {
    use base64::Engine;
    let encoding = super::layer::dbf_encoding(p)?;
    let raw_name = match p.get("fileName") {
        None => return Err(rustgis_data::error::ErrorCode::MissingParameter.message("fileName is required")),
        Some(value) => {
            value.as_str().ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("fileName must be a string"))?
        }
    };
    let name = bytes_file_name(raw_name)
        .ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("fileName must have a usable file name"))?
        .to_string();
    // An Esri package is refused by name before its bytes are decoded (#4159).
    if let Some(refused) = rustgis_data::formats::package_refusal(std::path::Path::new(&name)) {
        return Err(rustgis_data::error::ErrorCode::UnsupportedPackage.message(format!("{name}: {refused}")));
    }
    ascii_crs(p, &name)?;
    let data = match p.get("data") {
        None => return Err(rustgis_data::error::ErrorCode::MissingParameter.message("data is required")),
        Some(value) => {
            value.as_str().ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("data must be a base64 string"))?
        }
    };
    // Base64 is 4 characters per 3 bytes; refuse files past the upload limit before decoding.
    if decoded_len(data) > LIMIT {
        return Err(rustgis_data::io::file_too_large(&name, decoded_len(data) as u64, LIMIT as u64));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(key) = grid_bytes_key(&name, p)
        && let Some(read) = super::reads::take::<GridBytes>(s, &key)
    {
        let (bytes, raster) = read?;
        return add_named_bytes_read(
            s,
            p,
            name,
            bytes,
            b(p, "zoom"),
            ByteRead { drawn: Some(DownloadRead::Page(raster)), encoding: encoding.as_deref(), ..Default::default() },
        );
    }
    // A GeoPackage upload the desktop app read ahead: its bytes and tables, added as a download's.
    #[cfg(not(target_arch = "wasm32"))]
    if raster::is_gpkg_name(&name)
        && let Some(read) = super::reads::take::<GpkgBytes>(s, &gpkg_bytes_key(&name, p))
    {
        let (bytes, tables) = read?;
        let drawn = Some(DownloadRead::Gpkg(Box::new(tables)));
        return add_named_bytes_read(
            s,
            p,
            name,
            bytes,
            b(p, "zoom"),
            ByteRead { drawn, encoding: encoding.as_deref(), ..Default::default() },
        );
    }
    // A Parquet, FlatGeobuf, or point cloud upload the desktop app read ahead: its bytes, opening
    // and rows.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(read) = super::reads::take::<SourceBytes>(s, &bytes_key(&name, p)) {
        let (bytes, opened) = read?;
        super::layer::dbf_encoding_ignored(s, encoding.as_deref());
        wants_scan(p, &name)?;
        super::layer::scaled_ignored(s, p, super::layer::scaled_ignored_because(&name));
        let (source, whole) = opened?;
        return super::layer::add_source_read(s, p, super::layer::Origin::Bytes(&name, bytes), Some(source), whole, b(p, "zoom"));
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| format!("data: {e}"))?;
    add_named_bytes_read(s, p, name, bytes, b(p, "zoom"), ByteRead { encoding: encoding.as_deref(), ..Default::default() })
}

/// The bytes base64 `data` decodes to, from its length (4 characters per 3 bytes, less padding).
fn decoded_len(data: &str) -> usize {
    let padding = if data.ends_with("==") { 2 } else { usize::from(data.ends_with('=')) };
    (data.len() / 4 * 3).saturating_sub(padding)
}

/// What `layer.addDataBytes` reads of a Parquet file or point cloud ahead ([`add_bytes_ahead`]): its bytes (or
/// the decoding's error), then its opening (or its error) and its rows when they are read whole.
#[cfg(not(target_arch = "wasm32"))]
type SourceBytes = Result<(Arc<Vec<u8>>, Result<super::layer::OpenedRead, String>), String>;

/// What is read of an ASCII grid or HDF4 file ahead: its bytes and its raster.
#[cfg(not(target_arch = "wasm32"))]
type GridBytes = Result<(Vec<u8>, Raster), String>;

/// What `layer.addDataBytes` reads of a GeoPackage ahead: its bytes, and the tables the command adds.
#[cfg(not(target_arch = "wasm32"))]
type GpkgBytes = Result<(Arc<Vec<u8>>, super::layer::GpkgBytesRead), String>;

/// The key of [`GpkgBytes`]: the table `"layer"` names, `"stream"` and `"crs"` (a drawing is always
/// copied) are part of the read.
#[cfg(not(target_arch = "wasm32"))]
fn gpkg_bytes_key(name: &str, p: &Value) -> String {
    format!("gpkg-bytes:{}", json!([name, p.get("layer"), p.get("stream"), p.get("crs")]))
}

#[cfg(not(target_arch = "wasm32"))]
fn ascii_bytes_key(name: &str, crs: Option<&str>) -> String {
    format!("ascii-bytes:{}", json!([name, crs.map(str::trim).filter(|c| !c.is_empty())]))
}

/// The key of `layer.addDataBytes`'s read of an ASCII grid or HDF4 file made ahead: what its raster
/// depends on. `None` for other files.
#[cfg(not(target_arch = "wasm32"))]
fn grid_bytes_key(name: &str, p: &Value) -> Option<String> {
    if raster::hdf4::is_hdf_name(name) {
        return Some(format!("hdf4-bytes:{}", json!([name, text(p, "layer"), text(p, "crs"), super::layer::scaled(p)])));
    }
    raster::is_ascii_name(name).then(|| ascii_bytes_key(name, ps(p, "crs")))
}

/// The key of `layer.addDataBytes`'s read of `name` made ahead (see [`super::reads`]).
#[cfg(not(target_arch = "wasm32"))]
fn bytes_key(name: &str, p: &Value) -> String {
    if rustgis_data::lidar::is_lidar_name(name) {
        return format!("bytes:{}", json!([name, super::layer::lidar_crs_text(p)]));
    }
    // A GeoParquet's system `"crs"` gives and the geometry column `"layer"` names are both part of
    // its read.
    if super::layer::is_parquet_name(name) {
        return format!("bytes:{}", json!([name, super::layer::lidar_crs_text(p), super::layer::parquet_layer(p, name)]));
    }
    format!("bytes:{name}")
}

/// `layer.addDataBytes`'s read of an ASCII grid, HDF4 file, GeoPackage, Parquet file or point cloud, made ahead on a thread of its own in the desktop
/// app (#3539): its contents decoded and opened, and read whole when they are a standalone table,
/// a GeoPackage's raster tables, or features the command loads rather than reads in place. Other files, files past the
/// upload limit and a "fields" that isn't a list are left to the command, which reads or refuses
/// them as it runs (the command line, Python and the browser read where the command runs too).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_bytes_ahead(p: &Value) -> Option<super::reads::ReadWork> {
    let name = bytes_file_name(ps(p, "fileName")?)?.to_string();
    let data = ps(p, "data")?;
    if raster::is_ascii_name(&name)
        && decoded_len(data) <= MAX_UPLOAD_BYTES
        && wants_scan(p, &name).is_ok()
        && super::layer::fields_given(p).is_none()
    {
        let (data, crs) = (data.to_string(), ascii_crs(p, &name).ok()?.map(str::to_string));
        let key = ascii_bytes_key(&name, crs.as_deref());
        return Some(super::reads::ahead("Add Data", key, move || -> GridBytes {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| format!("data: {e}"))?;
            drop(data);
            let raster = raster::read_ascii_bytes(&name, &bytes, crs.as_deref()).map_err(|e| e.with_context(&name))?;
            Ok((bytes, raster))
        }));
    }
    if raster::hdf4::is_hdf_name(&name)
        && decoded_len(data) <= MAX_UPLOAD_BYTES
        && wants_scan(p, &name).is_ok()
        && bytes_source_options(p, &name).is_ok()
    {
        // One that isn't text is refused where the command runs.
        layer_text(p).and(crs_text(p)).ok()?;
        let key = grid_bytes_key(&name, p)?;
        let given = |key| text(p, key).map(str::to_string);
        let (data, layer, crs, scaled) = (data.to_string(), given("layer"), given("crs"), super::layer::scaled(p));
        return Some(super::reads::ahead("Add Data", key, move || -> GridBytes {
            use base64::Engine;
            let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| format!("data: {e}"))?;
            drop(data);
            let read = raster::hdf4::read_bytes(&name, &bytes, layer.as_deref(), crs.as_deref()).map_err(|e| e.with_context(&name))?;
            let mut raster = read.raster;
            // Scaled here, as its cells are gone over: as it lands, there is nothing left to scale.
            rustgis_map::raster::physical_units(&mut raster, scaled);
            Ok((bytes, raster))
        }));
    }
    // An ASCII grid the branch above left (one given "fields") is read where the command runs.
    if !reads_bytes_ahead(p) || grid_bytes_key(&name, p).is_some() || decoded_len(data) > MAX_UPLOAD_BYTES {
        return None;
    }
    if (super::layer::fields_given(p).is_some() || super::layer::columns_asked(p)) && !super::layer::is_parquet_name(&name) {
        return None;
    }
    if raster::is_gpkg_name(&name) {
        let (data, key) = (data.to_string(), gpkg_bytes_key(&name, p));
        // What `read_gpkg_bytes` reads of the command's parameters, not its data.
        let asked = json!({"layer": p.get("layer"), "stream": p.get("stream"), "crs": p.get("crs")});
        return Some(super::reads::ahead("Add Data", key, move || -> GpkgBytes {
            use base64::Engine;
            let bytes = Arc::new(base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| format!("data: {e}"))?);
            drop(data);
            let tables = super::layer::read_gpkg_bytes(&name, &bytes, &asked)?;
            Ok((bytes, tables))
        }));
    }
    let fields = super::layer::chosen_fields(p).ok()?;
    let lidar = rustgis_data::lidar::is_lidar_name(&name);
    let crs = if lidar { super::layer::parse_lidar_crs(p).ok()? } else { None };
    // What `open_read` reads of the command's parameters, not its data.
    let asked = serde_json::json!({"stream": p.get("stream"), "columns": p.get("columns"), "crs": p.get("crs"), "layer": p.get("layer")});
    let (data, stream, key) = (data.to_string(), b(p, "stream"), bytes_key(&name, p));
    Some(super::reads::ahead("Add Data", key, move || -> SourceBytes {
        use base64::Engine;
        let bytes = Arc::new(base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).map_err(|e| format!("data: {e}"))?);
        drop(data);
        let opened = if lidar {
            open_cloud(&name, bytes.clone(), crs, stream)
        } else {
            super::layer::open_read(&name, bytes.clone(), fields.as_deref(), &asked)
        }
        .map_err(|e| format!("{name}: {e}"));
        // Here, so that saying its codes as it lands reads no column on the window thread.
        if let Ok((_, Some(Ok(read)))) = &opened {
            super::missing_codes::look_through([read]);
        }
        Ok((bytes, opened))
    }))
}

/// Opens a downloaded or uploaded point cloud off the frame and prepares a requested copy.
#[cfg(not(target_arch = "wasm32"))]
fn open_cloud(
    name: &str,
    bytes: Arc<Vec<u8>>,
    crs: Option<rustgis_data::raster::Crs>,
    stream: Option<bool>,
) -> rustgis_data::Result<super::layer::OpenedRead> {
    use rustgis_data::source;
    let src = source::open_shared_with_crs(name, bytes, None, crs)?;
    let whole = (stream == Some(false)).then(|| source::materialize(src.as_ref()));
    Ok((src, whole))
}

/// Whether the desktop app sends `layer.addDataBytes` with `p` to its read queue: a Parquet,
/// FlatGeobuf, GeoPackage, HDF4, ASCII grid or point cloud, unless the command refuses them at once (a scan). The
/// queue reads them ahead ([`add_bytes_ahead`]) unless they pass the upload limit, "fields" isn't
/// a list, or "fields" or "columns" are given for a file that isn't Parquet: those the command
/// then refuses as it runs, reading nothing (an ASCII grid it reads there).
pub fn reads_bytes_ahead(p: &Value) -> bool {
    ps(p, "fileName").and_then(bytes_file_name).is_some_and(|name| {
        (super::layer::is_opened_ahead(name)
            || raster::is_gpkg_name(name)
            || rustgis_data::lidar::is_lidar_name(name)
            || raster::is_ascii_name(name)
            || raster::hdf4::is_hdf_name(name))
            && wants_scan(p, name).is_ok()
    })
}

/// Without threads, `layer.addDataBytes` reads where it runs.
#[cfg(target_arch = "wasm32")]
pub(crate) fn add_bytes_ahead(_: &Value) -> Option<super::reads::ReadWork> {
    None
}

/// Refuses an ASCII grid's text of `len` bytes past the upload limit `layer.addDataBytes` applies
/// (256 MiB in the browser, 512 MiB on the desktop), before it is read: the text route is capped as
/// its bytes are.
pub(crate) fn ascii_text_fits(name: &str, len: usize) -> Result<(), String> {
    if len > MAX_UPLOAD_BYTES {
        return Err(rustgis_data::io::file_too_large(name, len as u64, MAX_UPLOAD_BYTES as u64));
    }
    Ok(())
}

/// The key of `layer.addDataText`'s read of an ASCII grid made ahead (see [`super::reads`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn ascii_text_key(name: &str, crs: Option<&str>) -> String {
    format!("ascii-text:{}", json!([name, crs.map(str::trim).filter(|c| !c.is_empty())]))
}

/// The ASCII grid `layer.addDataText` reads ahead with `p`, taken where the command runs.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn take_ascii_text(s: &mut Session, p: &Value, name: &str) -> Option<Result<(Vec<u8>, Raster), String>> {
    super::reads::take::<GridBytes>(s, &ascii_text_key(name, ps(p, "crs")))
}

/// Whether the desktop app sends `layer.addDataText` with `p` to its read queue: an ASCII grid's
/// text, whose read grows with it. Other text is read where the command runs.
pub fn reads_text_ahead(p: &Value) -> bool {
    ps(p, "fileName").and_then(bytes_file_name).is_some_and(raster::is_ascii_name) && ps(p, "text").is_some()
}

/// `layer.addDataText`'s read of an ASCII grid, made ahead on a thread of its own in the desktop
/// app with Cancel, as an uploaded grid's is ([`add_bytes_ahead`]). A crs that isn't text is left
/// to the command, which refuses it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_text_ahead(p: &Value) -> Option<super::reads::ReadWork> {
    // Past the upload limit, the command refuses it as it runs, with nothing read.
    if !reads_text_ahead(p) || ps(p, "text").is_some_and(|t| ascii_text_fits("", t.len()).is_err()) {
        return None;
    }
    let name = bytes_file_name(ps(p, "fileName")?)?.to_string();
    let crs = ascii_crs(p, &name).ok()?.map(str::to_string);
    let text = ps(p, "text")?.to_string();
    let key = ascii_text_key(&name, crs.as_deref());
    Some(super::reads::ahead("Add Data", key, move || -> GridBytes {
        let bytes = text.into_bytes();
        let raster = raster::read_ascii_bytes(&name, &bytes, crs.as_deref()).map_err(|e| e.with_context(&name))?;
        Ok((bytes, raster))
    }))
}

/// Without threads, `layer.addDataText` reads where it runs.
#[cfg(target_arch = "wasm32")]
pub(crate) fn add_text_ahead(_: &Value) -> Option<super::reads::ReadWork> {
    None
}

/// The system a WCS coverage was asked for in, for an answer that doesn't say its own: the one
/// its GetCoverage address `url` names ([`coverage_request_system`](rustgis_data::ogc::coverage_request_system)),
/// which is what the server was asked for; when the address names no system, `"coverageCrs"`
/// (`service.coverage`'s, `EPSG:<code>`). A `coverageCrs` the address overrules is said.
pub(crate) fn coverage_system(s: &mut Session, p: &Value, url: &str) -> Option<rustgis_data::raster::Crs> {
    // Only `EPSG:<code>`: `Crs::parse` takes WKT and PROJ text too, and keeps a system for them.
    let given = ps(p, "coverageCrs")
        .and_then(|c| c.strip_prefix("EPSG:")?.parse::<u32>().ok())
        .and_then(rustgis_data::raster::Crs::from_epsg)
        .filter(|c| !c.is_geographic());
    let Some(asked) = rustgis_data::ogc::coverage_request_system(url) else {
        // An address naming another system (longitude/latitude, one RustGIS doesn't read) asked
        // the server for that one: its answer isn't read in coverageCrs.
        if rustgis_data::ogc::coverage_request_names_system(url) {
            if let Some(given) = given {
                s.notify(
                    format!(
                        "the coverage's address asks for it in another system than coverageCrs {}, so its answer isn't read in that one",
                        given.label()
                    ),
                    false,
                );
            }
            return None;
        }
        return given;
    };
    if let Some(given) = given.filter(|g| *g != asked) {
        s.notify(
            format!(
                "the coverage's address asks for it in {}, so its answer is read in that system, not in coverageCrs {}",
                asked.label(),
                given.label()
            ),
            false,
        );
    }
    Some(asked)
}

/// Adds a file's contents (an upload, a download) as its name's extension says. A PDF's page is
/// drawn here, on the caller's thread, unless it was drawn already ([`add_named_bytes_read`]): the
/// desktop app's downloads land with theirs drawn off the frame ([`download_page`]) and its file
/// drops are read by path on the read queue, so a caller here is the command line, Python or a
/// script, with no window to hold.
pub(crate) fn add_named_bytes(s: &mut Session, p: &Value, name: String, bytes: Vec<u8>, zoom: Option<bool>) -> CmdResult {
    add_named_bytes_read(s, p, name, bytes, zoom, ByteRead::default())
}

/// [`add_named_bytes`] of a WCS coverage's answer asked for in `asked`, its own system: a GeoTIFF
/// that doesn't say its system is read in it (#2032).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_coverage_bytes(
    s: &mut Session,
    p: &Value,
    name: String,
    bytes: Vec<u8>,
    asked: Option<rustgis_data::raster::Crs>,
) -> CmdResult {
    add_named_bytes_read(s, p, name, bytes, None, ByteRead { asked, ..Default::default() })
}

/// Options supplied by the command that imports these bytes.
#[derive(Default)]
pub(crate) struct ByteRead<'a> {
    pub drawn: Option<DownloadRead>,
    pub asked: Option<rustgis_data::raster::Crs>,
    pub encoding: Option<&'a str>,
    /// The bytes are what a download of an address built from the files it named (a GrADS
    /// descriptor with its data file, [`raster::grads::pack`]), never an upload's or a text's: bytes
    /// that only end as such a pack are a file like any other.
    pub fetched: bool,
    /// A GrADS descriptor given as text (`"ctl"`, #3888) the bytes, its data file, are read with.
    pub given: Option<&'a str>,
}

/// Adds a GeoTIFF read out of the zip `zip_name` as a raster layer, named by `"name"` or the
/// member's file name. The project keeps the member as an embedded GeoTIFF, as for an upload.
pub(crate) fn add_zip_member(
    s: &mut Session,
    p: &Value,
    zip_name: &str,
    member: rustgis_data::io::ZipGeoTiff,
    zoom: Option<bool>,
) -> CmdResult {
    if as_scan(p)? {
        s.notify(format!("{zip_name}: \"as\": \"scan\" isn't applied to a GeoTIFF in a zip; unzip it and add it by itself"), false);
    }
    // What is given for a zip's tables and Shapefiles means nothing to a GeoTIFF, which says its own
    // coordinate system and is placed by it.
    let ignored: Vec<String> = ["crs", "x", "y", "wkt", "encoding", "delimiter"]
        .into_iter()
        // A tab is the one separator that is all white space: given.
        .filter(|k| {
            p.get(k).is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty() || (*k == "delimiter" && t == "\t")))
        })
        .map(|k| format!("\"{k}\""))
        .collect();
    if !ignored.is_empty() {
        let isnt = if ignored.len() == 1 { "isn't" } else { "aren't" };
        s.notify(
            format!(
                "{zip_name}: {} given with a GeoTIFF member {isnt} applied to it: a GeoTIFF is read with its own coordinates and values",
                ignored.join(", ")
            ),
            false,
        );
    }
    let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| member.raster.name.clone());
    // Scales and offsets apply as for a GeoTIFF by itself, unless `"scaled": false`.
    let scaled = super::layer::scaled(p);
    let mut raster = member.raster;
    rustgis_map::raster::physical_units(&mut raster, scaled);
    add_raster_after(s, &title, RasterLayer::from_shared(raster, member.file_name, member.bytes).with_scaled(scaled), zoom)
}

/// Validates the options that affect a byte-backed feature source before opening it.
fn bytes_source_options(p: &Value, name: &str) -> Result<(), String> {
    if super::layer::fields_given(p).is_some() && !super::layer::is_parquet_name(name) {
        return Err(format!("{name}: {}", super::layer::ONLY_PARQUET_TABLES));
    }
    super::layer::columns_heard(p, name).map_err(|e| format!("{name}: {e}"))
}

/// Like [`add_named_bytes`], also accepts a PDF page drawn off the frame, a WCS coverage's
/// requested CRS for an answer that doesn't say it, and an explicit dBASE encoding.
pub(crate) fn add_named_bytes_read(
    s: &mut Session,
    p: &Value,
    name: String,
    bytes: impl Into<Arc<Vec<u8>>>,
    zoom: Option<bool>,
    ByteRead { drawn, asked, encoding, fetched, given }: ByteRead<'_>,
) -> CmdResult {
    let bytes = bytes.into();
    bytes_source_options(p, &name)?;
    // A GrADS data file with its descriptor given as text (#3888): the grid read, kept as a GeoTIFF.
    if let Some(ctl) = given {
        super::layer::dbf_encoding_ignored(s, encoding);
        return add_grads_given(s, p, &name, ctl, bytes, zoom, drawn);
    }
    if !super::layer::takes_dbf_encoding(&name) {
        super::layer::dbf_encoding_ignored(s, encoding);
    }
    // A JPEG with no GPS position is a picture to place, as an untagged PNG is (#4857).
    let scan = wants_scan(p, &name)? || (rustgis_data::photo::is_photo_name(&name) && rustgis_data::photo::jpeg_lacks_position(&bytes));
    // A GrADS descriptor with its data file, fetched by address (#3888): the grid read, kept as a GeoTIFF.
    // Only a download builds the pack: an upload of a descriptor alone stays refused ([`raster::grads::NEEDS_ITS_DATA`]).
    if fetched && rustgis_data::raster::grads::is_descriptor_name(&name) && rustgis_data::raster::grads::is_pack(&bytes) {
        // Its values are read as stored, so `"scaled"` does nothing for it: said, as for other files.
        if p.get("scaled").is_some_and(|v| !v.is_null()) {
            s.notify(GRADS_SCALED_IGNORED, false);
        }
        return add_grads_pack(s, p, &name, bytes, zoom, drawn);
    }
    // `"scaled"` is for a raster's bands: said ignored for anything else. A GeoPackage's feature
    // and raster tables aren't known by name, so `add_source_read` decides after the read.
    // A geotagged photo (an upload, a drop): a point in the photo layer, so several uploads gather in one.
    let photo = !scan && rustgis_data::photo::is_photo_name(&name);
    let member = super::layer::zip_member_layer(p, &name).is_some();
    let gpkg = raster::is_gpkg_name(&name);
    if photo || !(raster::is_jpeg2000_name(&name) || raster::is_raster_name(&name) || raster::hdf4::is_hdf_name(&name) || member || gpkg) {
        super::layer::scaled_ignored(s, p, super::layer::scaled_ignored_because(&name));
    }
    if photo {
        let layer = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).unwrap_or(super::layer::PHOTOS).to_string();
        return super::layer::add_photos_to(s, &layer, zoom, |reader| reader.add(&name, &bytes));
    }
    // JPEG 2000 (an upload or a download): through GDAL, on the desktop.
    if raster::is_jpeg2000_name(&name) {
        #[cfg(not(target_arch = "wasm32"))]
        return add_jpeg2000_bytes(s, p, &name, Arc::unwrap_or_clone(bytes), zoom);
        #[cfg(target_arch = "wasm32")]
        return Err(JPEG2000_WEB_LIMITATION.into());
    }
    if raster::hdf4::is_hdf_name(&name) {
        return add_hdf4_bytes(s, p, name, bytes, zoom, drawn);
    }
    if raster::is_raster_name(&name) {
        let crs = given_crs(p, &name, scan)?;
        // A PDF's page, kept so the project reads the same page from its copy again.
        let page = pdf_page(&name, p)?;
        // A PDF with layers: a group of them (#3442), read again from this copy.
        let drawn = match drawn {
            None if wants_pdf_layers(&name, p, page.as_deref(), scan)? => Some(read_shared_pdf(&name, bytes.clone(), page.as_deref())?),
            drawn => drawn,
        };
        let ignored = raster::elevation_ignores(&name, ps(p, "layer"), ps(p, "crs")).or_else(|| scan_ignores_crs(p, &name, scan));
        let drawn = match drawn {
            Some(DownloadRead::Layers(all)) => {
                let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty());
                return add_pdf_layers(s, PdfFile::Bytes(&name, &bytes), title, all, ignored, zoom);
            }
            Some(DownloadRead::Page(r)) => Some(r),
            #[cfg(not(target_arch = "wasm32"))]
            Some(DownloadRead::Rows(_) | DownloadRead::Gpkg(_) | DownloadRead::Package(_)) => None,
            Some(DownloadRead::Written(..)) | None => None,
        };
        let mut r = match drawn {
            Some(r) => r,
            // A WCS coverage asked for in its own system (#2032): an answer that doesn't say its
            // system is read in that one; one that says it is read as any GeoTIFF.
            None => match asked.filter(|_| !scan && [".tif", ".tiff"].iter().any(|x| name.to_ascii_lowercase().ends_with(x))) {
                Some(asked) => {
                    let stem = std::path::Path::new(&name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
                    rustgis_data::raster::geotiff::read_asked_in(std::io::Cursor::new(bytes.as_slice()), stem, asked)
                        .map_err(|e| e.with_context(&name))?
                }
                None => raster::read_shared_page_with_crs(&name, bytes.clone(), page.as_deref(), !scan, crs)
                    .map_err(|e| e.with_context(&name))?,
            },
        };
        r.lost.extend(ignored);
        if scan {
            r = r.into_scan().map_err(|e| format!("{name}: {e}"))?;
        }
        // Its scales and offsets applied where it was read: here, as a file this size is read. Not
        // on the desktop's UI thread, as no caller there is ([`add_named_bytes`]); like the read,
        // it doesn't look at Cancel, and works in place on the bands, with no copy.
        let scaled = super::layer::scaled(p);
        rustgis_map::raster::physical_units(&mut r, scaled);
        let title = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string).unwrap_or_else(|| r.name.clone());
        let keep_crs = keeps_crs(&name, scan, &r);
        let asked_crs = asked.filter(|a| !scan && r.crs_assumed && r.crs == *a).map(raster::Crs::code);
        let mut rl = RasterLayer::from_shared(r, name, bytes).with_scaled(scaled);
        rl.subdataset = page;
        rl.crs = crs.filter(|_| keep_crs).map(str::to_string).or(asked_crs);
        return add_file_raster(s, &title, rl, zoom, None);
    }
    // An MBTiles archive: held in memory and drawn as a tile layer.
    if rustgis_data::mbtiles::is_mbtiles_name(&name) {
        let url = crate::render::rustgis_tiles::mbtiles::register(&name, &bytes)?;
        let mut q = json!({"url": url, "kind": "mbtiles", "top": true, "zoom": zoom});
        if let Some(n) = ps(p, "name") {
            q["name"] = json!(n);
        }
        return super::tiles::add(s, &q);
    }
    // A spreadsheet's sheet.
    if rustgis_data::sheets::is_sheet_name(&name) {
        return super::layer::add_sheet(s, p, &name, &bytes, zoom);
    }
    // Files of several layers: zipped Shapefiles, KML/KMZ, GPX, GeoRSS, LandXML, CityJSON, CityGML.
    if rustgis_data::io::is_multi_layer_name(&name) {
        return super::layer::add_layers(s, p, &name, &bytes, zoom, false, encoding);
    }
    #[cfg(not(target_arch = "wasm32"))]
    match drawn {
        Some(DownloadRead::Rows(opened)) => {
            let (source, whole) = *opened;
            return super::layer::add_source_read(s, p, super::layer::Origin::Bytes(&name, bytes), Some(source), whole, zoom);
        }
        Some(DownloadRead::Gpkg(read)) => return super::layer::add_gpkg_bytes_read(s, p, &name, bytes, *read, zoom),
        _ => {}
    }
    if rustgis_data::source::is_source_name(&name) {
        return super::layer::add_source(s, p, super::layer::Origin::Bytes(&name, bytes), zoom);
    }
    // A Shapefile's `.shp` or `.shx` given by itself: its reader says what to add it with.
    let lower = name.to_ascii_lowercase();
    if (lower.ends_with(".shp") || lower.ends_with(".shx"))
        && let Err(e) = rustgis_data::io::read_bytes(&name, &bytes)
    {
        return Err(format!("{name}: {e}"));
    }
    // A standalone dBASE table is binary too, and uses the usual non-spatial table path.
    if lower.ends_with(".dbf") {
        let read = rustgis_data::io::read_bytes_with_encoding(&name, &bytes, encoding).map_err(|e| e.to_string())?;
        return super::layer::add_read(s, p, read, zoom);
    }
    if lower.ends_with(".gz") && !rustgis_data::io::is_gzip_text_name(&name) {
        return Err(format!("{name}: decompress it first, then add the supported file inside"));
    }
    if rustgis_data::io::is_gzip_text_name(&name) || (lower.ends_with(".dat") && std::str::from_utf8(&bytes).is_err()) {
        let read = super::layer::read_delimited_bytes(p, &name, &bytes)?;
        return super::layer::add_read(s, p, read, zoom);
    }
    let text = String::from_utf8(Arc::unwrap_or_clone(bytes)).map_err(|_| format!("{name} is not a text file"))?;
    // The delimited-text and naming parameters carry over (not the data, already decoded).
    let mut q = json!({"fileName": name, "text": text});
    for k in ["name", "x", "y", "wkt", "crs", "delimiter", "layer", "paperSpace", "blocks"] {
        if let Some(v) = p.get(k) {
            q[k] = v.clone();
        }
    }
    super::layer::add_data_text_after(s, &q, zoom)
}

pub(crate) fn symbology(s: &mut Session, p: &Value) -> CmdResult {
    // A light colour is checked whatever the renderer, so one that isn't a colour is refused by
    // name on any of them, as on a Shaded Relief.
    for k in ["sunColor", "shadowColor"] {
        relief_light_color(p, k)?;
    }
    relief_tones(p, None)?;
    let done = symbology_applied(s, p)?;
    say_unused_light_colours(s, p);
    say_unused_z_scaling(s, p);
    say_unused_tones(s, p);
    say_unused_rock_hachures(s, p);
    say_clamped_relief_lights(s, p);
    Ok(done)
}

/// The lights a Shaded Relief brings into their range (`altitude`, `zFactor`, `shadow`, `sky`,
/// `fill` and `ambient`, as a preset's are checked): each one given outside it is said once, with
/// the value given and the one kept, as a repaired value, so `--strict` stops (#4564). Said once the
/// command has done what it was asked, so a refused one says only its error.
fn say_clamped_relief_lights(s: &mut Session, p: &Value) {
    if !symbology_is_relief(p) {
        return;
    }
    let layer = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).map(|l| l.name.clone()).unwrap_or_default();
    // A huge or tiny number in exponent form, not as all its digits.
    let shown = |v: f64| if v != 0.0 && (v.abs() >= 1e9 || v.abs() < 1e-4) { format!("{v:e}") } else { v.to_string() };
    for &(key, lowest, highest) in super::relief_presets::CLAMPED {
        let Some(given) = f(p, key) else { continue };
        let kept = given.clamp(lowest, highest);
        if kept != given {
            let text = NoticeText::format(
                "{layer}: the Shaded Relief's {key} {given} is outside {lowest} to {highest}, so it is set to {kept}",
                [
                    ("layer", layer.clone().into()),
                    ("key", key.to_string().into()),
                    ("given", shown(given).into()),
                    ("lowest", lowest.to_string().into()),
                    ("highest", highest.to_string().into()),
                    ("kept", kept.to_string().into()),
                ],
            );
            s.notify_loss(rustgis_data::loss::LossCode::ChangedRepaired, text);
        }
    }
}

/// The light colours (#3772) given to a renderer other than a Shaded Relief, which passes them
/// over: said once the command has done what it was asked, so a refused one says only its error.
/// `null` clears a colour, which asks nothing of another renderer: not said.
fn say_unused_light_colours(s: &mut Session, p: &Value) {
    let unused: Vec<&str> = ["sunColor", "shadowColor"].into_iter().filter(|k| p.get(*k).is_some_and(|v| !v.is_null())).collect();
    if !unused.is_empty() && !symbology_is_relief(p) {
        use crate::notice_text::NoticeText;
        let key = match unused.as_slice() {
            [one] => NoticeText::format("{key} ignored: it colours only a Shaded Relief's light", [("key", one.to_string().into())]),
            _ => NoticeText::term("sunColor and shadowColor ignored: they colour only a Shaded Relief's light"),
        };
        s.notify_text(key, false);
    }
}

/// The tones (#3997) given to a renderer other than a Shaded Relief, which passes them over: said
/// once the command has done what it was asked. `null` and `false` ask nothing of another renderer:
/// not said.
fn say_unused_tones(s: &mut Session, p: &Value) {
    if p.get("tones").is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false))) && !symbology_is_relief(p) {
        s.notify_text(NoticeText::term("tones ignored: they color only a grey Shaded Relief"), false);
    }
}

/// The rock hachures (#5195) given to a renderer other than a Shaded Relief, which passes them
/// over: said once the command has done what it was asked. `null` and `false` ask nothing of
/// another renderer: not said.
fn say_unused_rock_hachures(s: &mut Session, p: &Value) {
    if p.get("rockHachures").is_some_and(|v| !matches!(v, Value::Null | Value::Bool(false))) && !symbology_is_relief(p) {
        s.notify_text(NoticeText::term("rockHachures ignored: they draw only a Shaded Relief's hachures"), false);
    }
}

/// The Z scaling (#4000) given to a renderer other than a Shaded Relief, which passes it over: said
/// once the command has done what it was asked. `null` and `"none"` ask nothing of another
/// renderer: not said.
fn say_unused_z_scaling(s: &mut Session, p: &Value) {
    let asked = |k: &str| match p.get(k) {
        None | Some(Value::Null) => false,
        Some(Value::String(t)) if k == "zScaling" => !t.trim().eq_ignore_ascii_case("none"),
        Some(_) => true,
    };
    let unused: Vec<&str> = ["zScaling", "zPower", "zPixelFactor"].into_iter().filter(|k| asked(k)).collect();
    if !unused.is_empty() && !symbology_is_relief(p) {
        s.notify_text(
            NoticeText::format("{keys} ignored: they scale a Shaded Relief's Z factor only", [("keys", unused.join(", ").into())]),
            false,
        );
    }
}

fn symbology_applied(s: &mut Session, p: &Value) -> CmdResult {
    let (id, r) = get(s, p, "styling the held raster")?;
    let kind = symbology_kind(p);
    // A custom ramp deleted from the project is still found on the raster that uses it.
    let ramp = ps(p, "ramp")
        .map(|n| {
            s.ramp(n).or_else(|e| {
                s.map()
                    .layer(id)
                    .and_then(|l| l.raster.as_ref())
                    .and_then(|rl| rl.style.renderer.ramp())
                    .filter(|r| r.name().eq_ignore_ascii_case(n.trim()))
                    .ok_or(e)
            })
        })
        .transpose()?;
    let bnd = band(p, "band", &r)?;
    // Classify's method, and the bounds typed by hand for a manual one (#4074), read as
    // `layer.symbology` reads them.
    let (method, typed) = super::layer::class_method(p, kind == "classify")?;
    if typed.is_some() && kind != "classify" {
        return Err("breaks go with Classify (type classify)".into());
    }
    let was = relief_band(s, id);
    let was_texture = relief_texture(s, id);
    // Hand-set class labels and colours dropped as the classes, the ramp or the renderer change.
    let mut dropped = 0usize;
    let mut ramp_replaced = false;
    let mut light_replaced = false;
    let mut tones_removed = false;
    let mut stops_dropped = false;
    with(s, p, |rl, r| {
        let cur_band = rl.style.renderer.bands().first().copied().unwrap_or(0);
        let bi = bnd.unwrap_or(cur_band).min(r.band_count().saturating_sub(1));
        // A Classify's labels and colours set by hand go with it when another renderer type replaces it.
        if kind != "classify"
            && let RasterRenderer::Classify { class_labels, class_colors, .. } = &rl.style.renderer
        {
            dropped = class_labels.len() + class_colors.len();
        }
        let cur_ramp = rl.style.renderer.ramp();
        // Colours at fixed values (#4002) stay on their own band, whose units they are in, until
        // another way of colouring it is asked for.
        let cur_stops = rl.style.renderer.stops().cloned();
        let had_stops = cur_stops.is_some();
        let takes_stops = kind == "stretch" || symbology_is_relief(p);
        let replaced = ramp.is_some() || (symbology_is_relief(p) && (b(p, "grey") == Some(true) || relief_tones(p, None)?.is_some()));
        // A ramp given with stops only waits under them, so what is left out ("stepped") is kept.
        let keeps = takes_stops && bi == cur_band && (!replaced || p.get("stops").is_some());
        let stops = color_stops(p, cur_stops.filter(|_| keeps))?;
        if stops.is_some() && !takes_stops {
            return Err("\"stops\" color a Stretch or a Shaded Relief: give one of them as \"type\"".into());
        }
        let stops_off = p.get("stops").is_some_and(Value::is_null);
        stops_dropped = had_stops && !keeps && !stops_off;
        // The layer's stretch waits under stops as its ramp does, "none" too, and is there again after them.
        let stretch_waits = (stops.is_some() || (had_stops && stops_off))
            && matches!(rl.style.renderer, RasterRenderer::Stretch { .. } | RasterRenderer::ShadedRelief { .. });
        // Another Symbology type takes the relief's tones with it: said (#3997).
        if !symbology_is_relief(p) && matches!(rl.style.renderer, RasterRenderer::ShadedRelief { tones: Some(_), .. }) {
            tones_removed = true;
        }
        rl.style.renderer = match kind.as_str() {
            "stretch" => {
                // Under stops (#4002) the Stretch's own ramp waits as it is, a qualitative one too.
                let waits = (stops.is_some() || had_stops) && matches!(rl.style.renderer, RasterRenderer::Stretch { .. });
                let ramp = ramp.or(cur_ramp.filter(|r| waits || !r.is_qualitative())).unwrap_or_else(Ramp::gray);
                // Left out, a stretch keeps its own inversion (a band change); a new one isn't inverted.
                let cur_invert = matches!(rl.style.renderer, RasterRenderer::Stretch { invert: true, .. });
                let invert = b(p, "invert").unwrap_or(cur_invert);
                RasterRenderer::Stretch { band: bi, ramp, invert, stops }
            }
            "rgb" => {
                if r.band_count() < 3 {
                    return Err("RGB needs a raster with at least three bands".into());
                }
                // Keep a band combination already chosen.
                match rl.style.renderer {
                    RasterRenderer::Rgb { red, green, blue } => RasterRenderer::Rgb { red, green, blue },
                    _ => RasterRenderer::Rgb { red: 0, green: 1, blue: 2 },
                }
            }
            "classify" => {
                // Left out, a Classify keeps its own ramp, even a qualitative one, so applying it
                // again on the same breaks keeps the colours set by hand.
                let keep_ramp = matches!(rl.style.renderer, RasterRenderer::Classify { .. }).then(|| cur_ramp.clone()).flatten();
                let ramp = ramp.or(keep_ramp).or(cur_ramp.filter(|r| !r.is_qualitative())).unwrap_or(Ramp::Ember);
                let mut next = match (method, typed.as_deref()) {
                    (ClassMethod::Manual, Some(b)) => classify_manual(r, bi, b, ramp)?,
                    // Manual with no bounds keeps the layer's current ones on the same band, not closed
                    // again, so switching to it changes nothing (worked-out breaks end at a sample's
                    // largest value, which may be below the band's). Each is taken at the f32 nearest
                    // it, as typed ones are; a bound past f32's range (an imported style's) stays.
                    (ClassMethod::Manual, None) => match &rl.style.renderer {
                        RasterRenderer::Classify { band, breaks, .. } if *band == bi && !breaks.is_empty() => {
                            let breaks: Vec<f64> =
                                breaks.iter().map(|b| if b.abs() <= f64::from(f32::MAX) { f64::from(*b as f32) } else { *b }).collect();
                            RasterRenderer::Classify {
                                band: bi,
                                method: ClassMethod::Manual,
                                ramp,
                                classes: breaks.len(),
                                breaks,
                                class_labels: Default::default(),
                                class_colors: Default::default(),
                            }
                        }
                        _ => return Err("manual classes need their breaks: give \"breaks\", the classes' upper bounds".into()),
                    },
                    _ => classify_masked(r, bi, automatic_class_count(p)?, method, ramp, &rl.style.mask),
                };
                if let (
                    RasterRenderer::Classify {
                        band: ob, breaks: obr, ramp: or, class_labels: old_labels, class_colors: old_colors, ..
                    },
                    RasterRenderer::Classify { band: nb, breaks: nbr, ramp: nr, class_labels, class_colors, .. },
                ) = (&rl.style.renderer, &mut next)
                {
                    // The classes' labels and colours set by hand stay on the same breaks, and on
                    // manual bounds moved by hand while there are as many classes; colours stay
                    // with the ramp too. What is dropped is counted as a loss, colours a new ramp
                    // replaces included.
                    if ob == nb && (obr == nbr || (method == ClassMethod::Manual && obr.len() == nbr.len())) {
                        *class_labels = old_labels.iter().filter(|&(k, _)| *k < nbr.len()).map(|(&k, v)| (k, v.clone())).collect();
                        if or == nr {
                            *class_colors = old_colors.iter().filter(|&(k, _)| *k < nbr.len()).map(|(&k, &v)| (k, v)).collect();
                        } else {
                            dropped = old_colors.len();
                        }
                    } else {
                        dropped = old_labels.len() + old_colors.len();
                    }
                }
                next
            }
            "unique" | "uniquevalues" => {
                if r.bands.get(bi).and_then(|b| b.stats.categories.as_ref()).is_none() {
                    return Err("Unique Values needs whole-number pixels with at most 256 distinct values".into());
                }
                let keep_ramp = matches!(rl.style.renderer, RasterRenderer::UniqueValues { .. }).then_some(cur_ramp).flatten();
                let mut next = unique_values(r, bi, ramp.or(keep_ramp).unwrap_or(Ramp::Harbour));
                if let (
                    RasterRenderer::UniqueValues { band: ob, ramp: or, values: old_values, class_labels: old_labels },
                    RasterRenderer::UniqueValues { band: nb, ramp: nr, values, class_labels },
                ) = (&rl.style.renderer, &mut next)
                    && ob == nb
                {
                    let old_colors: std::collections::HashMap<String, rustgis_map::Rgba> = if or == nr {
                        old_values.iter().map(|(v, c)| (RasterRenderer::exact_value_key(*v), *c)).collect()
                    } else {
                        std::collections::HashMap::new()
                    };
                    for (v, c) in values.iter_mut() {
                        let key = RasterRenderer::exact_value_key(*v);
                        if let Some(&old_c) = old_colors.get(&key) {
                            *c = old_c;
                        }
                        if let Some(label) = old_labels.get(&key) {
                            class_labels.insert(key, label.clone());
                        }
                    }
                }
                next
            }
            "colormap" => {
                let raster::ColorHint::Palette(palette) = &r.color else {
                    return Err("the raster has no colour table".into());
                };
                match &rl.style.renderer {
                    RasterRenderer::Colormap { class_labels, class_colors } => RasterRenderer::Colormap {
                        class_labels: class_labels.iter().filter(|&(k, _)| *k < palette.len()).map(|(&k, v)| (k, v.clone())).collect(),
                        class_colors: class_colors.iter().filter(|&(k, _)| *k < palette.len()).map(|(&k, &v)| (k, v)).collect(),
                    },
                    _ => RasterRenderer::colormap(),
                }
            }
            "shadedrelief" | "hillshade" => {
                // Left out, a Shaded Relief keeps its own shadows (and their softness), sky, fill
                // light, rock, ambient and balanced light and aerial perspective; a new one has none
                // (and the defaults).
                let (cur_shadow, cur_sky, cur_fill, cur_rock, cur_ambient, cur_balanced, cur_softness, cur_aerial) = match rl.style.renderer
                {
                    RasterRenderer::ShadedRelief { shadow, sky, fill, rock, ambient, balanced, shadow_softness, aerial, .. } => {
                        (shadow, sky, fill, rock, ambient, balanced, shadow_softness, aerial)
                    }
                    _ => (0.0, 0.0, 0.0, None, None, false, None, 0.0),
                };
                // And its terrain type, flat ground's detail, generalisation, texture and adapted
                // light, likewise.
                let (cur_terrain, cur_flats, cur_generalize, cur_texture, cur_adapt) = match rl.style.renderer {
                    RasterRenderer::ShadedRelief { terrain_type, flats, generalize, texture, adapt, .. } => {
                        (terrain_type, flats, generalize, texture, adapt)
                    }
                    _ => (0.0, None, 0.0, 0.0, 0.0),
                };
                // And its rock hachures (#5195).
                let cur_hachures = match rl.style.renderer {
                    RasterRenderer::ShadedRelief { rock_hachures, .. } => rock_hachures,
                    _ => None,
                };
                // And its Z factor's adjustment to the scale (#4000).
                let cur_z_adjust = match rl.style.renderer {
                    RasterRenderer::ShadedRelief { z_adjust, .. } => z_adjust,
                    _ => None,
                };
                // And its tones (#3997).
                let cur_tones = match rl.style.renderer {
                    RasterRenderer::ShadedRelief { tones, .. } => tones,
                    _ => None,
                };
                // And its light's colours (#3772).
                let (cur_sun, cur_shade) = match rl.style.renderer {
                    RasterRenderer::ShadedRelief { sun_color, shadow_color, .. } => (sun_color, shadow_color),
                    _ => (None, None),
                };
                // The light's colours and the tones (#3997) both colour a grey relief, and a ramp
                // colours it too: the one rule each keeps is clearer than a mix, so a pair of them
                // is refused, naming what to clear. Giving tones makes the relief grey.
                let sun = match p.get("sunColor") {
                    None => cur_sun,
                    Some(_) => relief_light_color(p, "sunColor")?,
                };
                let shade = match p.get("shadowColor") {
                    None => cur_shade,
                    Some(_) => relief_light_color(p, "shadowColor")?,
                };
                let tones = relief_tones(p, cur_tones)?;
                // Tones replace the layer's own ramp, which `"tones": null` doesn't bring back:
                // said, as `layer.ramp` says its tones are removed.
                if tones.is_some() && cur_tones.is_none() && matches!(rl.style.renderer, RasterRenderer::ShadedRelief { ramp: Some(_), .. })
                {
                    ramp_replaced = true;
                }
                // Tones given with cleared light colors take the layer's colored light: said.
                if tones.is_some()
                    && cur_tones.is_none()
                    && ((cur_sun.is_some() && sun.is_none()) || (cur_shade.is_some() && shade.is_none()))
                {
                    light_replaced = true;
                }
                // A ramp or a light color given with `"tones": null` takes the layer's tones: said.
                // (`"grey": true` discards a ramp given beside it, so it takes nothing.)
                let ramp_applies = (ramp.is_some() && !b(p, "grey").unwrap_or(false)) || stops.is_some();
                if tones.is_none() && cur_tones.is_some() && (ramp_applies || sun.is_some() || shade.is_some()) {
                    tones_removed = true;
                }
                if stops.is_some() && (tones.is_some() || b(p, "grey") == Some(true)) {
                    return Err("\"stops\" color a Shaded Relief: give \"tones\": null and leave \"grey\" out".into());
                }
                // Left out, the ramp under stops is the layer's own, or none for a grey relief, so
                // taking them off draws what they were set over.
                let under = match (stops.is_some() || had_stops, &rl.style.renderer) {
                    (true, RasterRenderer::ShadedRelief { ramp, .. }) => ramp.clone(),
                    (true, _) => cur_ramp.filter(|r| !r.is_qualitative()).or(Some(Ramp::Terrain)),
                    (false, _) => Some(Ramp::Terrain),
                };
                if tones.is_some() {
                    if p.get("ramp").is_some_and(|v| !v.is_null()) {
                        return Err(
                            "\"tones\" color a grey Shaded Relief, which has no ramp: leave \"ramp\" out, or give \"tones\": null".into()
                        );
                    }
                    let both: Vec<&str> =
                        [("sunColor", sun), ("shadowColor", shade)].into_iter().filter(|(_, c)| c.is_some()).map(|(k, _)| k).collect();
                    if let Some(first) = both.first() {
                        return Err(format!(
                            "\"tones\" and \"{}\" both set a Shaded Relief's light color: give \"tones\": null or \"{first}\": null",
                            both.join("\" and \""),
                        ));
                    }
                }
                RasterRenderer::ShadedRelief {
                    band: bi,
                    ramp: if tones.is_some() { None } else { ramp.or(under).filter(|_| !b(p, "grey").unwrap_or(false)) },
                    azimuth: f(p, "azimuth").unwrap_or(315.0).rem_euclid(360.0),
                    altitude: f(p, "altitude").unwrap_or(45.0).clamp(0.0, 90.0),
                    z_factor: f(p, "zFactor").unwrap_or(1.0).clamp(0.001, 1000.0),
                    shadow: f(p, "shadow").unwrap_or(cur_shadow).clamp(0.0, 1.0),
                    sky: f(p, "sky").unwrap_or(cur_sky).clamp(0.0, 1.0),
                    texture: match p.get("texture") {
                        None => cur_texture,
                        Some(Value::Null) => 0.0,
                        Some(_) => relief_texture_value(f(p, "texture"))?,
                    },
                    fill: f(p, "fill").unwrap_or(cur_fill).clamp(0.0, 1.0),
                    rock: match p.get("rock") {
                        None => cur_rock,
                        Some(v) => relief_rock(v, cur_rock)?,
                    },
                    // null goes back to the default, which follows `balanced`.
                    ambient: match p.get("ambient") {
                        None => cur_ambient,
                        Some(Value::Null) => None,
                        Some(_) => Some(f(p, "ambient").ok_or("\"ambient\" must be a number from 0 to 1, or null")?.clamp(0.0, 1.0)),
                    },
                    balanced: b(p, "balanced").unwrap_or(cur_balanced),
                    shadow_softness: match p.get("shadowSoftness") {
                        None => cur_softness,
                        Some(Value::Null) => None,
                        Some(_) => relief_shadow_softness(f(p, "shadowSoftness"))?,
                    },
                    aerial: match p.get("aerial") {
                        None => cur_aerial,
                        Some(Value::Null) => 0.0,
                        Some(_) => relief_aerial(f(p, "aerial"))?,
                    },
                    terrain_type: match p.get("terrain") {
                        None => cur_terrain,
                        Some(Value::Null) => 0.0,
                        Some(_) => relief_terrain_type(f(p, "terrain"))?,
                    },
                    flats: match p.get("flats") {
                        None => cur_flats,
                        Some(v) => relief_flats(v, cur_flats)?,
                    },
                    generalize: match p.get("generalize") {
                        None => cur_generalize,
                        Some(Value::Null) => 0.0,
                        Some(_) => relief_generalize(f(p, "generalize"))?,
                    },
                    sun_color: sun,
                    shadow_color: shade,
                    adapt: match p.get("adapt") {
                        None => cur_adapt,
                        Some(Value::Null) => 0.0,
                        Some(_) => relief_adapt(f(p, "adapt"))?,
                    },
                    z_adjust: relief_z_adjust(p, cur_z_adjust)?,
                    tones,
                    rock_hachures: match p.get("rockHachures") {
                        None => cur_hachures,
                        Some(v) => relief_hachures(v, cur_hachures)?,
                    },
                    stops,
                }
            }
            other => return Err(format!("unknown raster symbology '{other}'")),
        };
        if matches!(
            rl.style.renderer,
            RasterRenderer::Colormap { .. } | RasterRenderer::UniqueValues { .. } | RasterRenderer::Classify { .. }
        ) {
            rl.style.stretch = Stretch::None;
        } else if rl.style.stretch == Stretch::None && r.data_type != "UInt8" && !stretch_waits {
            rl.style.stretch = Stretch::default();
        }
        Ok(())
    })?;
    let layer = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
    say_dropped_class_style(s, &layer, dropped);
    if stops_dropped {
        say_dropped_color_stops(s, &layer);
    }
    match (ramp_replaced, light_replaced) {
        (true, true) => s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReliefColor,
            format!("{layer}: its Shaded Relief's color ramp and colored light were replaced by tones").into(),
        ),
        (true, false) => s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReliefColor,
            format!("{layer}: its Shaded Relief's color ramp was replaced by tones").into(),
        ),
        (false, true) => s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReliefColor,
            format!("{layer}: its Shaded Relief's colored light was replaced by tones").into(),
        ),
        (false, false) => {}
    }
    if tones_removed {
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedReliefColor,
            format!("{layer}: its Shaded Relief's tones were removed, as another way of coloring the relief replaced them").into(),
        );
    }
    // Manual bounds set the classes: a number of classes asked for that they don't make is said.
    if method == ClassMethod::Manual
        && kind == "classify"
        && let Some(asked) = f(p, "classes")
        && let Some(made) = s.map().layer(id).and_then(|l| l.raster.as_ref()).and_then(|rl| match &rl.style.renderer {
            RasterRenderer::Classify { breaks, .. } => Some(breaks.len()),
            _ => None,
        })
        && asked != made as f64
    {
        let layer = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
        s.notify(format!("{layer}: classes ignored, the manual breaks make {made} classes"), false);
    }
    if relief_band(s, id) != was {
        relief_notice(s, id, &r);
    }
    // Its holes, said once its texture is turned on or moves to another band.
    if relief_texture(s, id) > 0.0 && (was_texture == 0.0 || relief_band(s, id) != was) {
        texture_holes_notice(s, id, &r);
    }
    Ok(Value::Null)
}

/// The band a layer's Shaded Relief is drawn from, if it is drawn as one.
fn relief_band(s: &Session, id: u32) -> Option<usize> {
    match s.map().layer(id)?.raster.as_ref()?.style.renderer {
        RasterRenderer::ShadedRelief { band, .. } => Some(band),
        _ => None,
    }
}

/// The strength of a layer's Shaded Relief texture: 0 when it has none or isn't drawn as one.
fn relief_texture(s: &Session, id: u32) -> f64 {
    match s.map().layer(id).and_then(|l| l.raster.as_ref()).map(|rl| &rl.style.renderer) {
        Some(RasterRenderer::ShadedRelief { texture, .. }) => *texture,
        _ => 0.0,
    }
}

/// Says how many cells of the band a Shaded Relief's texture is worked out from have no value
/// (#3146): the texture takes them at the model's mean height, as level ground, so the texture
/// beside them is of that level ground, and they get none themselves. Counted from the band's
/// statistics (its cells less those with a value), not by a pass over the cells. A raster read in
/// place, whose statistics may be its overview's, is left out: its texture isn't drawn, and the map
/// says so. The statistics count the holes as the texture finds them (`BandStats::no_value`): a
/// cell an alpha band makes see-through isn't one, as the texture takes it as it is.
fn texture_holes_notice(s: &mut Session, id: u32, r: &Raster) {
    let Some(l) = s.map().layer(id) else { return };
    let Some(rl) = l.raster.as_ref().filter(|rl| !rl.reads_in_place()) else { return };
    let RasterRenderer::ShadedRelief { band, .. } = rl.style.renderer else { return };
    let Some(stats) = r.bands.get(band).map(|b| &b.stats) else { return };
    let holes = stats.no_value;
    // None, or all (the texture of a band with no values isn't drawn, and the map says so).
    if holes == 0 || stats.count == 0 {
        return;
    }
    let text = holes_said(&l.name, holes);
    s.notify_text(text, false);
}

/// What a texture's holes notice says of `layer`'s `holes` cells with no value: the phrase
/// translates, the layer's name stays literal.
fn holes_said(layer: &str, holes: usize) -> crate::notice_text::NoticeText {
    crate::notice_text::NoticeText::format(
        "'{layer}' has {holes} cell(s) with no value: its texture takes them at the model's mean height, as level ground, so the texture beside them is of that ground, and they get none",
        [("layer", layer.to_string().into()), ("holes", holes.to_string().into())],
    )
}

/// The layers to name in a notice of several Shaded Reliefs (their textures' holes, their values
/// outside a land elevation); the rest are counted.
const HOLES_NAMED: usize = 5;

/// One notice for the holes of several layers' textures (`holes`, each layer's name and count):
/// how many layers, then the first [`HOLES_NAMED`] with their counts, and how many more. Layer names
/// stay literal; the phrases translate.
fn holes_said_of_many(holes: &[(String, usize)]) -> NoticeText {
    let named = NoticeText::list(
        holes
            .iter()
            .take(HOLES_NAMED)
            .map(|(layer, n)| NoticeText::format("'{layer}' ({n} cells)", [("layer", layer.clone().into()), ("n", n.to_string().into())])),
    );
    let named = match holes.len().saturating_sub(HOLES_NAMED) {
        0 => named,
        more => NoticeText::format("{names} and {n} more", [("names", named), ("n", more.to_string().into())]),
    };
    NoticeText::format(
        "{count} Shaded Reliefs' textures take their cells with no value at the model's mean height, as level ground: {layers}",
        [("count", holes.len().to_string().into()), ("layers", named)],
    )
}

/// Whether a layer is drawn as a Shaded Relief and its pixels are still being read, so its values
/// outside a land elevation can't be told yet, nor, when they are downloaded whole, its texture's
/// holes. A relief read in place is recorded too, for its values (as `raster.symbology` says them
/// from what it holds); its texture isn't drawn, so no holes are said of it ([`texture_holes`]).
fn relief_landing(l: &rustgis_map::Layer) -> bool {
    let Some(rl) = l.raster.as_ref().filter(|rl| rl.is_reading()) else { return false };
    matches!(rl.style.renderer, RasterRenderer::ShadedRelief { .. })
}

/// The cells with no value a layer's Shaded Relief texture takes as level ground, from its band's
/// statistics (`BandStats::no_value`, no pass over the cells): none when it has no texture, its
/// pixels aren't held, it is read in place, or its band has no values (its texture isn't drawn).
fn texture_holes(l: &rustgis_map::Layer) -> usize {
    let Some(rl) = l.raster.as_ref().filter(|rl| !rl.reads_in_place()) else { return 0 };
    let RasterRenderer::ShadedRelief { band, texture, .. } = rl.style.renderer else { return 0 };
    let Some(stats) = rl.preview_ok("display statistics for the water level").and_then(|r| r.bands.get(band)).map(|b| &b.stats) else {
        return 0;
    };
    if texture > 0.0 && stats.count > 0 { stats.no_value } else { 0 }
}

/// Says when a Shaded Relief is drawn from a band holding values outside
/// [`rustgis_analysis::PLAUSIBLE_ELEVATION`] (#3151). They may be real depths, as in a bathymetry
/// such as GEBCO, or a no-data the file doesn't declare, such as -32768, which the relief draws as
/// cliffs: the notice names both and leaves the choice to the user. A look at the band's
/// statistics, when the relief is applied or moves to another band, not at each change of its
/// light; Check DEM says where the values are. A relief that arrives with a project, an import, a
/// layer file or an offline area's map, or whose pixels land later, is said by
/// [`say_relief_out_of_range`] and [`say_landed_reliefs`] (#3837).
fn relief_notice(s: &mut Session, id: u32, r: &Raster) {
    let Some(l) = s.map().layer(id) else { return };
    let Some(RasterRenderer::ShadedRelief { band, .. }) = l.raster.as_ref().map(|rl| &rl.style.renderer) else { return };
    let Some(odd) = r.bands.get(*band).and_then(|b| outside_land_elevations(&b.stats)) else { return };
    let text = out_of_range_said(&l.name, odd);
    s.notify_text(text, false);
}

/// What of a band's statistics lies outside [`rustgis_analysis::PLAUSIBLE_ELEVATION`] ("as low
/// as -32768", "as high as 65535", or both), or none when all of it lies within or the band has no
/// values. The phrases translate; the values stay literal.
fn outside_land_elevations(stats: &raster::BandStats) -> Option<NoticeText> {
    let (lowest, highest) = rustgis_analysis::PLAUSIBLE_ELEVATION;
    if stats.count == 0 {
        return None;
    }
    let low = (stats.min < lowest).then(|| NoticeText::format("as low as {value}", [("value", stats.min.to_string().into())]));
    let high = (stats.max > highest).then(|| NoticeText::format("as high as {value}", [("value", stats.max.to_string().into())]));
    match (low, high) {
        (Some(low), Some(high)) => Some(NoticeText::format("{low} and {high}", [("low", low), ("high", high)])),
        (low, high) => low.or(high),
    }
}

/// The values outside a land elevation a layer's Shaded Relief is drawn from (see
/// [`outside_land_elevations`]), from its band's statistics, read with its pixels (no pass over the
/// cells): none when it isn't drawn as a Shaded Relief, its pixels aren't held, or they all lie
/// within. For a relief read in place they are its overview's unless the file stores its own, as
/// `raster.symbology` reads them, so a lone cell of such a value may not show (the guide says so).
fn relief_outside_land(l: &rustgis_map::Layer) -> Option<NoticeText> {
    let rl = l.raster.as_ref()?;
    let RasterRenderer::ShadedRelief { band, .. } = rl.style.renderer else { return None };
    outside_land_elevations(&rl.preview_ok("display statistics for the water level")?.bands.get(band)?.stats)
}

/// The land elevation's lowest and highest, as a notice's literal arguments.
fn land_elevation_args() -> [(&'static str, NoticeText); 2] {
    let (lowest, highest) = rustgis_analysis::PLAUSIBLE_ELEVATION;
    [("lowest", lowest.to_string().into()), ("highest", highest.to_string().into())]
}

/// The notice of one layer's Shaded Relief drawn from values outside a land elevation (`odd`, as
/// [`outside_land_elevations`] gives it). The layer's name stays literal.
fn out_of_range_said(layer: &str, odd: NoticeText) -> NoticeText {
    NoticeText::format(
        "'{layer}' holds values outside {lowest} to {highest} ({values}). Depths, as in a bathymetry, are real and drawn as they are; a no-data the file doesn't declare, such as -32768, is drawn as cliffs. Check DEM (checkDem) finds where the values are, and raster.mask hides those that aren't terrain",
        [("layer", layer.to_string().into()), ("values", odd)].into_iter().chain(land_elevation_args()),
    )
}

/// One notice for several layers' Shaded Reliefs drawn from values outside a land elevation
/// (`odd`, each layer's name and values): how many layers, the first [`HOLES_NAMED`] with their
/// values, and how many more. Layer names stay literal; the phrases translate.
fn out_of_range_said_of_many(odd: &[(String, NoticeText)]) -> NoticeText {
    let named =
        NoticeText::list(odd.iter().take(HOLES_NAMED).map(|(layer, values)| {
            NoticeText::format("'{layer}' ({values})", [("layer", layer.clone().into()), ("values", values.clone())])
        }));
    let named = match odd.len().saturating_sub(HOLES_NAMED) {
        0 => named,
        more => NoticeText::format("{names} and {n} more", [("names", named), ("n", more.to_string().into())]),
    };
    NoticeText::format(
        "{count} Shaded Reliefs hold values outside {lowest} to {highest}: {layers}. Depths, as in a bathymetry, are real and drawn as they are; a no-data the file doesn't declare, such as -32768, is drawn as cliffs. Check DEM (checkDem) finds where the values are, and raster.mask hides those that aren't terrain",
        [("count", odd.len().to_string().into()), ("layers", named)].into_iter().chain(land_elevation_args()),
    )
}

/// One notice for the Shaded Reliefs in `odd` drawn from values outside a land elevation (each
/// layer's name and values): one layer's in its own words, as `raster.symbology` says it, several
/// layers' with how many and the first few with their values.
fn say_out_of_range(s: &mut Session, odd: &[(String, NoticeText)]) {
    if let Some(text) = out_of_range_notice(odd) {
        s.notify_text(text, false);
    }
}

/// The notice [`say_out_of_range`] gives, if any.
fn out_of_range_notice(odd: &[(String, NoticeText)]) -> Option<NoticeText> {
    match odd {
        [] => None,
        [(layer, values)] => Some(out_of_range_said(layer, values.clone())),
        _ => Some(out_of_range_said_of_many(odd)),
    }
}

/// Says that `n` class labels or colours set by hand on a Classify layer were dropped, as its
/// classes, its ramp or its renderer changed: a loss, `dropped.class-style`. Nothing when there were none.
pub(crate) fn say_dropped_class_style(s: &mut Session, layer: &str, n: usize) {
    let template = match n {
        0 => return,
        1 => "{layer}: 1 class label or colour set by hand dropped, as the classes, the ramp or the renderer changed",
        _ => "{layer}: {n} class labels or colours set by hand dropped, as the classes, the ramp or the renderer changed",
    };
    s.notify_loss(
        rustgis_data::loss::LossCode::DroppedClassStyle,
        crate::notice_text::NoticeText::format(template, [("layer", layer.to_string().into()), ("n", n.to_string().into())]),
    );
}

/// Says that a raster's colours at fixed values (#4002) were taken off by another way of colouring
/// it: a loss, `dropped.color-stops`.
pub(crate) fn say_dropped_color_stops(s: &mut Session, layer: &str) {
    s.notify_loss(
        rustgis_data::loss::LossCode::DroppedColorStops,
        NoticeText::format(
            "{layer}: its colors at fixed values were removed, as another band, color ramp or symbology replaced them",
            [("layer", layer.to_string().into())],
        ),
    );
}

/// `raster.symbology`'s `"stops"` and `"stepped"` (#4002): `[value, "#RRGGBB"]` pairs, or `null`
/// for none. Left out, each keeps the layer's (`current`).
pub(crate) fn color_stops(p: &Value, current: Option<RasterStops>) -> Result<Option<RasterStops>, String> {
    let stepped = match p.get("stepped") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(v)) => Some(*v),
        Some(_) => return Err("\"stepped\" must be true or false".into()),
    };
    let kept = current.as_ref().is_some_and(RasterStops::stepped);
    let at = match p.get("stops") {
        None => current.map(|c| c.at().to_vec()),
        Some(Value::Null) => None,
        Some(Value::Array(given)) => {
            let pair = |v: &Value| match v.as_array().map(Vec::as_slice) {
                Some([value, Value::String(color)]) => Some((value.as_f64()?, rustgis_map::Rgba::from_opaque_hex(color)?)),
                _ => None,
            };
            // Counted before they are read, so a huge list is refused as cheaply as a short one.
            RasterStops::check_count(given.len())?;
            let read = given
                .iter()
                .map(|v| pair(v).ok_or_else(|| "each of \"stops\" must be [value, \"#RRGGBB\"]: a number and an opaque color".to_string()));
            Some(read.collect::<Result<Vec<_>, _>>()?)
        }
        Some(_) => return Err("\"stops\" must be a list of [value, \"#RRGGBB\"], or null for none".into()),
    };
    match at {
        Some(at) => RasterStops::new(at, stepped.unwrap_or(kept)).map(Some),
        None if stepped == Some(true) => Err("\"stepped\" goes with \"stops\", the colors it holds".into()),
        None => Ok(None),
    }
}

/// A raster's stops as `raster.symbology` takes them.
pub(crate) fn stops_json(stops: &RasterStops) -> Value {
    json!(stops.at().iter().map(|(v, c)| json!([v, c.hex()])).collect::<Vec<_>>())
}

/// `raster.symbology`'s `"type"` as the command matches it: lower case, without spaces, `_` or `-`;
/// left out, a stretch.
pub(crate) fn symbology_kind(p: &Value) -> String {
    ps(p, "type").unwrap_or("stretch").to_ascii_lowercase().replace([' ', '_', '-'], "")
}

/// Whether a `raster.symbology` draws a Shaded Relief, the only renderer that reads its relief keys.
pub(crate) fn symbology_is_relief(p: &Value) -> bool {
    matches!(symbology_kind(p).as_str(), "shadedrelief" | "hillshade")
}

/// A Shaded Relief's `"shadowSoftness"` (see `raster.symbology`), `v` being the number given, if
/// it is one: refused by name outside the range, never brought into it. The default's own value
/// is kept as none, so a project that sets nothing new saves as it did.
fn relief_shadow_softness(v: Option<f64>) -> Result<Option<f64>, String> {
    use rustgis_map::shadow::{SOFT_EDGE, SOFT_EDGE_MAX, SOFT_EDGE_MIN};
    match v {
        Some(v) if (SOFT_EDGE_MIN..=SOFT_EDGE_MAX).contains(&v) => Ok(Some(v).filter(|v| *v != SOFT_EDGE)),
        _ => Err(format!(
            "\"shadowSoftness\" must be a number of degrees from {SOFT_EDGE_MIN} to {SOFT_EDGE_MAX}, or null for the default ({SOFT_EDGE})"
        )),
    }
}

/// A Shaded Relief's `"texture"` (see `raster.symbology`), `v` being the number given, if it is
/// one: refused by name outside 0 to 1, never brought into it.
fn relief_texture_value(v: Option<f64>) -> Result<f64, String> {
    match v {
        Some(v) if (0.0..=1.0).contains(&v) => Ok(v),
        _ => Err("\"texture\" must be a number from 0 to 1, or null for none".into()),
    }
}

/// A Shaded Relief's `"aerial"` (see `raster.symbology`), `v` being the number given, if it is one:
/// refused by name outside 0 to 1, never brought into it.
fn relief_aerial(v: Option<f64>) -> Result<f64, String> {
    match v {
        Some(v) if (0.0..=1.0).contains(&v) => Ok(v),
        _ => Err("\"aerial\" must be a number from 0 to 1, or null for none".into()),
    }
}

/// A Shaded Relief's generalisation outside 0 to [`GENERALIZE_MAX`], or its texture outside 0 to 1
/// (#3146), in the layers `which` picks of the maps `range` (a file written by hand, #3434 review),
/// set to the nearest `raster.symbology` takes, as it is drawn: past the most, the most; below 0 or
/// not a number, none. Said, with the layers, their maps and how many, as a project opens, maps are
/// imported, layer files are added and an offline area's map opens. On those routes it also says
/// the holes of the textures the layers arrive with (see [`texture_holes`]), in one notice naming
/// the layers (the first few, with their counts) and how many, as `raster.symbology` says them when
/// a texture is turned on, and the reliefs drawn from values outside a land elevation, in one
/// notice too, as `raster.symbology` says them when a relief is applied (#3837). A relief whose
/// pixels are still being read is recorded, and both said as they land ([`say_landed_reliefs`]).
/// Its light adapted to the landforms (#3149) likewise, within 0 to 45°
/// ([`say_adapt_out_of_range`]), and its light colours (#3772)
/// the command would refuse are made usable too ([`repair_relief_light_colours`]). A raster's
/// stretch and enhancement, whatever its symbology, go with them ([`say_style_out_of_range`]), so every
/// raster layer passes here, not only a Shaded Relief.
pub(crate) fn say_relief_out_of_range(s: &mut Session, range: std::ops::Range<usize>, which: impl Fn(&rustgis_map::Layer) -> bool) {
    let (mut generalized, mut textured, mut holes, mut odd, mut landing) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for m in s.project.maps.get_mut(range.clone()).unwrap_or_default() {
        let map = m.name.clone();
        let instance = m.instance_id();
        for l in m.layers.iter_mut().filter(|l| which(l)) {
            let name = l.name.clone();
            if let Some(RasterRenderer::ShadedRelief { generalize, texture, .. }) = l.raster.as_mut().map(|r| &mut r.style.renderer) {
                if !(0.0..=GENERALIZE_MAX).contains(generalize) {
                    let to = if *generalize > GENERALIZE_MAX { GENERALIZE_MAX } else { 0.0 };
                    generalized.push(format!("{name} in {map} ({generalize} m, now {to} m)"));
                    *generalize = to;
                }
                if !(0.0..=1.0).contains(texture) {
                    let to = if *texture > 1.0 { 1.0 } else { 0.0 };
                    textured.push(format!("{name} in {map} ({texture}, now {to})"));
                    *texture = to;
                }
            }
            let (n, values) = (texture_holes(l), relief_outside_land(l));
            if n == 0 && values.is_none() && relief_landing(l) {
                landing.push((instance, l.id));
                continue;
            }
            if n > 0 {
                holes.push((name.clone(), n));
            }
            if let Some(values) = values {
                odd.push((name, values));
            }
        }
    }
    let say = |s: &mut Session, set: &[String], one: &str, many: &str| match set {
        [] => {}
        [layer] => s.notify(format!("{layer}: {one}"), false),
        _ => s.notify(format!("{} {many}: {}", set.len(), set.join(", ")), false),
    };
    say(
        s,
        &generalized,
        &format!("its Shaded Relief's generalisation was outside 0 to {GENERALIZE_MAX} m, so it is set to the nearest it can be"),
        &format!("Shaded Reliefs had a generalisation outside 0 to {GENERALIZE_MAX} m, so each is set to the nearest it can be"),
    );
    say(
        s,
        &textured,
        "its Shaded Relief's texture was outside 0 to 1, so it is set to the nearest it can be",
        "Shaded Reliefs had a texture outside 0 to 1, so each is set to the nearest it can be",
    );
    s.reliefs_landing.extend(landing);
    say_holes(s, &holes);
    say_out_of_range(s, &odd);
    repair_relief_light_colours(s, range.clone(), &which);
    say_adapt_out_of_range(s, range.clone(), &which);
    say_z_adjust_out_of_range(s, range.clone(), &which);
    repair_relief_tones(s, range.clone(), &which);
    say_style_out_of_range(s, range, &which);
}

/// Brings into range a Percent Clip, Standard Deviation, brightness, contrast or gamma that
/// `raster.stretch` or `raster.enhance` would refuse, in the layers `which` picks of the maps
/// `range` (#4577): a file can hold any number, and a Percent Clip whose two cuts meet draws the
/// layer flat grey. Said as a loss (`changed.repaired`), one notice for each setting, with the
/// layers (the first few, and how many more), the values the file held and those drawn.
fn say_style_out_of_range(s: &mut Session, range: std::ops::Range<usize>, which: &impl Fn(&rustgis_map::Layer) -> bool) {
    // Each setting with its range and the layers it changed on, in the order of the first.
    let mut said: Vec<(NoticeText, (f64, f64), Vec<NoticeText>)> = Vec::new();
    for m in s.project.maps.get_mut(range).unwrap_or_default() {
        let map = m.name.clone();
        for l in m.layers.iter_mut().filter(|l| which(l)) {
            let Some(rl) = l.raster.as_mut() else { continue };
            for (setting, limits, values) in by_setting(&rl.style.bring_into_range()) {
                let layer = NoticeText::format(
                    "{layer} in {map} ({values})",
                    [("layer", l.name.clone().into()), ("map", map.clone().into()), ("values", values)],
                );
                match said.iter_mut().find(|(of, ..)| *of == setting) {
                    Some((.., layers)) => layers.push(layer),
                    None => said.push((setting, limits, vec![layer])),
                }
            }
        }
    }
    for (setting, (lowest, highest), layers) in said {
        let key = if layers.len() == 1 {
            "{count} raster layer had its {setting} outside {lowest} to {highest}, so it was changed: {layers}"
        } else {
            "{count} raster layers had their {setting} outside {lowest} to {highest}, so each was changed: {layers}"
        };
        let args = [
            ("count", layers.len().to_string().into()),
            ("setting", setting),
            ("lowest", lowest.to_string().into()),
            ("highest", highest.to_string().into()),
            ("layers", NoticeText::list_capped(layers)),
        ];
        s.notify_loss(rustgis_data::loss::LossCode::ChangedRepaired, NoticeText::format(key, args));
    }
}

/// A Shaded Relief's light colours (#3772) the command would refuse, in the layers `which` picks
/// of the maps `range` (a file written by hand), made usable as they are drawn: black, which has no
/// luminance to scale, is none (white); a see-through colour is opaque, its alpha never drawn. Said
/// as a loss (`changed.repaired`), in translatable phrases with each layer's details as data.
fn repair_relief_light_colours(s: &mut Session, range: std::ops::Range<usize>, which: &impl Fn(&rustgis_map::Layer) -> bool) {
    use crate::notice_text::NoticeText;
    let mut fixed: Vec<NoticeText> = Vec::new();
    for m in s.project.maps.get_mut(range).unwrap_or_default() {
        let map = m.name.clone();
        for l in m.layers.iter_mut().filter(|l| which(l)) {
            let name = l.name.clone();
            if let Some(RasterRenderer::ShadedRelief { sun_color, shadow_color, .. }) = l.raster.as_mut().map(|r| &mut r.style.renderer) {
                for (key, colour) in [(NoticeText::term("sun"), sun_color), (NoticeText::term("shadow"), shadow_color)] {
                    let args = |change: NoticeText| {
                        [("layer", name.clone().into()), ("map", map.clone().into()), ("which", key.clone()), ("change", change)]
                    };
                    match *colour {
                        Some(c) if c.r() == 0 && c.g() == 0 && c.b() == 0 => {
                            fixed.push(NoticeText::format(
                                "{layer} in {map} ({which} colour {change})",
                                args(NoticeText::term("black, now white")),
                            ));
                            *colour = None;
                        }
                        Some(c) if c.0[3] != 255 => {
                            let change = NoticeText::format("{colour}, now opaque", [("colour", c.hex8().into())]);
                            fixed.push(NoticeText::format("{layer} in {map} ({which} colour {change})", args(change)));
                            *colour = Some(rustgis_map::Rgba([c.0[0], c.0[1], c.0[2], 255]));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if !fixed.is_empty() {
        let n = fixed.len();
        let key = if n == 1 {
            "{count} Shaded Relief light colour from a file can't light a relief and was changed: {colours}"
        } else {
            "{count} Shaded Relief light colours from a file can't light a relief and were changed: {colours}"
        };
        s.notify_loss(
            rustgis_data::loss::LossCode::ChangedRepaired,
            NoticeText::format(key, [("count", n.to_string().into()), ("colours", NoticeText::list_capped(fixed))]),
        );
    }
}

/// A Shaded Relief's light adapted to the landforms (#3149) outside 0 to 45° in the layers `which`
/// picks of the maps `range` set to the nearest `raster.symbology` takes, as it is drawn: past 45°,
/// 45°; below 0 or not a number, none. Said as a loss (`changed.repaired`), in translatable phrases
/// with each layer's details as data.
fn say_adapt_out_of_range(s: &mut Session, range: std::ops::Range<usize>, which: &impl Fn(&rustgis_map::Layer) -> bool) {
    let max = rustgis_map::adapt::ADAPT_MAX;
    let mut set: Vec<NoticeText> = Vec::new();
    for m in s.project.maps.get_mut(range).unwrap_or_default() {
        let map = m.name.clone();
        for l in m.layers.iter_mut().filter(|l| which(l)) {
            let name = l.name.clone();
            if let Some(RasterRenderer::ShadedRelief { adapt, .. }) = l.raster.as_mut().map(|r| &mut r.style.renderer)
                && !(0.0..=max).contains(adapt)
            {
                let to = if *adapt > max { max } else { 0.0 };
                let was = if adapt.is_finite() {
                    NoticeText::format("{degrees}°", [("degrees", adapt.to_string().into())])
                } else {
                    NoticeText::term("not a number")
                };
                set.push(NoticeText::format(
                    "{layer} in {map} ({was}, now {to}°)",
                    [("layer", name.into()), ("map", map.clone().into()), ("was", was), ("to", to.to_string().into())],
                ));
                *adapt = to;
            }
        }
    }
    // The file's value is replaced: a loss, with its code, so `--strict`, Python and MCP see it.
    let text = match set.len() {
        0 => return,
        1 => NoticeText::format(
            "{layer}: its Shaded Relief's light adapted to the landforms was outside 0 to {max}°, so it is set to the nearest it can be",
            [("layer", NoticeText::list_capped(set)), ("max", max.to_string().into())],
        ),
        n => NoticeText::format(
            "{count} Shaded Reliefs had their light adapted to the landforms outside 0 to {max}°, so each is set to the nearest it can be: {layers}",
            [("count", n.to_string().into()), ("max", max.to_string().into()), ("layers", NoticeText::list_capped(set))],
        ),
    };
    s.notify_loss(rustgis_data::loss::LossCode::ChangedRepaired, text);
}

/// A Shaded Relief's Z factor adjusted to the scale (#4000) with a power or factor outside what
/// `raster.symbology` takes (0 to [`ZAdjust::MAX_POWER`], 0 to [`ZAdjust::MAX_FACTOR`]), in the
/// layers `which` picks of the maps `range` (a file written by hand): each set to the nearest, as it
/// is drawn (past the range, the end; below 0, 0; not a number, ArcGIS Pro's default). Said as a loss
/// (`changed.repaired`), with each layer's details as data.
fn say_z_adjust_out_of_range(s: &mut Session, range: std::ops::Range<usize>, which: &impl Fn(&rustgis_map::Layer) -> bool) {
    let mut set: Vec<NoticeText> = Vec::new();
    for m in s.project.maps.get_mut(range).unwrap_or_default() {
        let map = m.name.clone();
        for l in m.layers.iter_mut().filter(|l| which(l)) {
            let name = l.name.clone();
            if let Some(RasterRenderer::ShadedRelief { z_adjust: Some(a), .. }) = l.raster.as_mut().map(|r| &mut r.style.renderer)
                && (!(0.0..=ZAdjust::MAX_POWER).contains(&a.power) || !(0.0..=ZAdjust::MAX_FACTOR).contains(&a.factor))
            {
                let power = if a.power.is_nan() { ZAdjust::DEFAULT.power } else { a.power.clamp(0.0, ZAdjust::MAX_POWER) };
                let factor = if a.factor.is_nan() { ZAdjust::DEFAULT.factor } else { a.factor.clamp(0.0, ZAdjust::MAX_FACTOR) };
                set.push(NoticeText::format(
                    "{layer} in {map} (power {power}, factor {factor}, now power {to_power}, factor {to_factor})",
                    [
                        ("layer", name.into()),
                        ("map", map.clone().into()),
                        ("power", a.power.to_string().into()),
                        ("factor", a.factor.to_string().into()),
                        ("to_power", power.to_string().into()),
                        ("to_factor", factor.to_string().into()),
                    ],
                ));
                *a = ZAdjust { power, factor };
            }
        }
    }
    let (max_power, max_factor) = (ZAdjust::MAX_POWER, ZAdjust::MAX_FACTOR);
    let text = match set.len() {
        0 => return,
        1 => NoticeText::format(
            "{layer}: its Shaded Relief's Z scaling was outside 0 to {max_power} for the power or 0 to {max_factor} for the factor, so it is set to the nearest it can be",
            [
                ("layer", NoticeText::list_capped(set)),
                ("max_power", max_power.to_string().into()),
                ("max_factor", max_factor.to_string().into()),
            ],
        ),
        n => NoticeText::format(
            "{count} Shaded Reliefs had a Z scaling outside 0 to {max_power} for the power or 0 to {max_factor} for the factor, so each is set to the nearest it can be: {layers}",
            [
                ("count", n.to_string().into()),
                ("max_power", max_power.to_string().into()),
                ("max_factor", max_factor.to_string().into()),
                ("layers", NoticeText::list_capped(set)),
            ],
        ),
    };
    s.notify_loss(rustgis_data::loss::LossCode::ChangedRepaired, text);
}

/// Takes the tones (#3997) off the Shaded Reliefs, in the layers `which` picks of the maps `range`
/// (a file written by hand), that also have a colour ramp or a light colour, as `raster.symbology`
/// refuses them together: a ramp or a light colour colours the relief, and so would the tones. Said
/// as a loss (`changed.repaired`).
fn repair_relief_tones(s: &mut Session, range: std::ops::Range<usize>, which: &impl Fn(&rustgis_map::Layer) -> bool) {
    let mut set: Vec<NoticeText> = Vec::new();
    for m in s.project.maps.get_mut(range).unwrap_or_default() {
        let map = m.name.clone();
        for l in m.layers.iter_mut().filter(|l| which(l)) {
            let name = l.name.clone();
            if let Some(RasterRenderer::ShadedRelief { ramp, stops, sun_color, shadow_color, tones, .. }) =
                l.raster.as_mut().map(|r| &mut r.style.renderer)
                && tones.is_some()
                && (ramp.is_some() || stops.is_some() || sun_color.is_some() || shadow_color.is_some())
            {
                *tones = None;
                set.push(NoticeText::format("{layer} in {map}", [("layer", name.into()), ("map", map.clone().into())]));
            }
        }
    }
    let text = match set.len() {
        0 => return,
        1 => NoticeText::format(
            "{layer}: its Shaded Relief's tones were set with a color ramp, color stops or a light color, which color it too, so the tones are removed",
            [("layer", NoticeText::list_capped(set))],
        ),
        n => NoticeText::format(
            "{count} Shaded Reliefs had tones set with a color ramp, color stops or a light color, which color them too, so the tones are removed: {layers}",
            [("count", n.to_string().into()), ("layers", NoticeText::list_capped(set))],
        ),
    };
    s.notify_loss(rustgis_data::loss::LossCode::ChangedRepaired, text);
}

/// Says, of the Shaded Reliefs recorded in `Session::reliefs_landing` whose pixels have landed
/// since, their textures' holes and their values outside a land elevation, as
/// [`say_relief_out_of_range`] says them as they open: one notice of each kind, from their band's
/// statistics (read with the pixels, no pass over the cells). A layer still being read stays
/// recorded, and so does one whose map isn't in the project: a script that replaced the project
/// and failed gives it back (#3837), and map instances are never reused, so it can't be said of
/// another project. One whose map is there but which was removed, or whose read failed, is let go.
/// Each notice carries the reliefs it says (`Notice::reliefs`): a command that fails and withdraws
/// it records them again, to be said at the next look, and one it keeps (a written export's) keeps
/// them said.
/// Looked at as reads land (`Session::notice_landed_rasters`).
pub(crate) fn say_landed_reliefs(s: &mut Session) {
    if s.reliefs_landing.is_empty() {
        return;
    }
    let mut pending = std::mem::take(&mut s.reliefs_landing);
    let (mut still, mut holes, mut odd) = (std::collections::HashSet::new(), Vec::new(), Vec::new());
    // The reliefs each notice says, given back if a command withdraws it (`Notice::reliefs`).
    let (mut holed, mut odd_ones) = (Vec::new(), Vec::new());
    // In the project's order, maps then layers top first, as they are said on opening.
    for map in &s.project.maps {
        let instance = map.instance_id();
        for l in map.layers.iter().filter(|l| pending.remove(&(instance, l.id))) {
            let id = l.id;
            if l.raster.as_ref().is_some_and(|rl| rl.is_reading()) {
                still.insert((instance, id));
                continue;
            }
            let n = texture_holes(l);
            if n > 0 {
                holes.push((l.name.clone(), n));
                holed.push((instance, id));
            }
            if let Some(values) = relief_outside_land(l) {
                odd.push((l.name.clone(), values));
                odd_ones.push((instance, id));
            }
        }
    }
    // Left: a layer gone from a map that is there, let go; a map not in the project, kept.
    still.extend(pending.into_iter().filter(|(instance, _)| !s.project.maps.iter().any(|m| m.instance_id() == *instance)));
    s.reliefs_landing = still;
    if let Some(text) = holes_notice(&holes) {
        s.notify_landed(text, holed);
    }
    if let Some(text) = out_of_range_notice(&odd) {
        s.notify_landed(text, odd_ones);
    }
}

/// One notice for the holes of the textures in `holes` (each layer's name and count): one layer's
/// in its own words, several layers' with how many and the first few with their counts.
fn say_holes(s: &mut Session, holes: &[(String, usize)]) {
    if let Some(text) = holes_notice(holes) {
        s.notify_text(text, false);
    }
}

/// The notice [`say_holes`] gives, if any.
fn holes_notice(holes: &[(String, usize)]) -> Option<NoticeText> {
    match holes {
        [] => None,
        [(layer, n)] => Some(holes_said(layer, *n)),
        _ => Some(holes_said_of_many(holes)),
    }
}

/// A Shaded Relief's light colour `k` (`"sunColor"` or `"shadowColor"`, #3772): `null` for white,
/// or `#RRGGBB`. Refused by name otherwise, and for a colour that isn't opaque or has no luminance
/// (black), which can't be scaled to unit luminance.
pub(crate) fn relief_light_color(p: &Value, k: &str) -> Result<Option<rustgis_map::Rgba>, String> {
    if p.get(k).is_none_or(Value::is_null) {
        return Ok(None);
    }
    let bad = || format!("\"{k}\" must be an opaque colour #RRGGBB with some brightness (not black), or null for white");
    let c = super::layout::color(p, k, rustgis_map::Rgba::rgb(255, 255, 255)).map_err(|_| bad())?;
    if c.a() != 255 || (c.r(), c.g(), c.b()) == (0, 0, 0) {
        return Err(bad());
    }
    Ok(Some(c))
}

/// A grey Shaded Relief's tones (#3997, see `raster.symbology`): an object of `shadow`, `flat` and
/// `highlight` colours (`#RRGGBB`, opaque; a colour left out or null takes its default), or `null`
/// or `false` for none. Left out, they stay the layer's (`current`); a new object replaces them
/// whole. Another key, another kind of value, or a colour that isn't an opaque `#RRGGBB` is
/// refused by name.
pub(crate) fn relief_tones(p: &Value, current: Option<ReliefTones>) -> Result<Option<ReliefTones>, String> {
    let given = match p.get("tones") {
        None => return Ok(current),
        Some(Value::Null | Value::Bool(false)) => return Ok(None),
        Some(v @ Value::Object(_)) => v,
        Some(_) => return Err("\"tones\" must be an object of \"shadow\", \"flat\" and \"highlight\" colors, or null for none".into()),
    };
    if let Some(key) = given.as_object().and_then(|o| o.keys().find(|k| !["shadow", "flat", "highlight"].contains(&k.as_str()))) {
        return Err(format!("\"tones\" has no \"{key}\": it takes \"shadow\", \"flat\" and \"highlight\""));
    }
    let tone = |k: &str| -> Result<Option<rustgis_map::Rgba>, String> {
        if given.get(k).is_none_or(Value::is_null) {
            return Ok(None);
        }
        let bad = || format!("\"tones\": \"{k}\" must be an opaque color #RRGGBB, or null for its default");
        let c = super::layout::color(given, k, rustgis_map::Rgba::rgb(255, 255, 255)).map_err(|_| bad())?;
        if c.a() != 255 { Err(bad()) } else { Ok(Some(c)) }
    };
    Ok(Some(ReliefTones { shadow: tone("shadow")?, flat: tone("flat")?, highlight: tone("highlight")? }))
}

/// A Shaded Relief's Z factor adjusted to the scale (#4000, see `raster.symbology`): `zScaling`
/// `"adjusted"` or `"none"` (or null), with `zPower` and `zPixelFactor` for the adjusted one. Left
/// out, each keeps the layer's (`current`), and a new adjustment takes ArcGIS Pro's defaults.
/// A value outside its range, another text, or `zPower` or `zPixelFactor` without `"adjusted"` is
/// refused by name, never brought into range or dropped.
pub(crate) fn relief_z_adjust(p: &Value, current: Option<ZAdjust>) -> Result<Option<ZAdjust>, String> {
    let adjusted = match p.get("zScaling") {
        None => current.is_some(),
        Some(Value::Null) => false,
        Some(Value::String(t)) if t.trim().eq_ignore_ascii_case("none") => false,
        Some(Value::String(t)) if t.trim().eq_ignore_ascii_case("adjusted") => true,
        Some(_) => return Err("\"zScaling\" must be \"none\" or \"adjusted\", or null for none".into()),
    };
    let number = |k: &str, hi: f64| -> Result<Option<f64>, String> {
        match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(_) => f(p, k)
                .filter(|v| (0.0..=hi).contains(v))
                .map(Some)
                .ok_or_else(|| format!("\"{k}\" must be a number from 0 to {hi}, or null for its default")),
        }
    };
    let (power, factor) = (number("zPower", ZAdjust::MAX_POWER)?, number("zPixelFactor", ZAdjust::MAX_FACTOR)?);
    if !adjusted {
        if power.is_some() || factor.is_some() {
            return Err("\"zPower\" and \"zPixelFactor\" need \"zScaling\": \"adjusted\"".into());
        }
        return Ok(None);
    }
    // Left out, a number keeps the layer's; null (or a new adjustment) is the default.
    let base = current.unwrap_or(ZAdjust::DEFAULT);
    let pick = |k: &str, given: Option<f64>, kept: f64, default: f64| match p.get(k) {
        None => kept,
        Some(Value::Null) => default,
        Some(_) => given.unwrap_or(default),
    };
    Ok(Some(ZAdjust {
        power: pick("zPower", power, base.power, ZAdjust::DEFAULT.power),
        factor: pick("zPixelFactor", factor, base.factor, ZAdjust::DEFAULT.factor),
    }))
}

/// A Shaded Relief's `"adapt"` (#3149, see `raster.symbology`), `v` being the number of degrees
/// given, if it is one: refused by name outside 0 to [`rustgis_map::adapt::ADAPT_MAX`], never
/// brought into it.
pub(crate) fn relief_adapt(v: Option<f64>) -> Result<f64, String> {
    match v {
        Some(v) if (0.0..=rustgis_map::adapt::ADAPT_MAX).contains(&v) => Ok(v),
        _ => Err(format!("\"adapt\" must be a number of degrees from 0 to {}, or null for none", rustgis_map::adapt::ADAPT_MAX)),
    }
}

/// A Shaded Relief's `"generalize"` (see `raster.symbology`), `v` being the number of metres given,
/// if it is one: refused by name outside 0 to [`GENERALIZE_MAX`], never brought into it.
pub(crate) fn relief_generalize(v: Option<f64>) -> Result<f64, String> {
    match v {
        Some(v) if (0.0..=GENERALIZE_MAX).contains(&v) => Ok(v),
        _ => Err(format!("\"generalize\" must be a number of metres from 0 to {GENERALIZE_MAX}, or null for none")),
    }
}

/// A Shaded Relief's `"terrain"` (see `raster.symbology`), `v` being the number given, if it is
/// one: refused by name outside −1 to 1, never brought into it.
fn relief_terrain_type(v: Option<f64>) -> Result<f64, String> {
    match v {
        Some(v) if (-1.0..=1.0).contains(&v) => Ok(v),
        _ => Err("\"terrain\" must be a number from -1 to 1, or null for 0".into()),
    }
}

/// The detail on flat ground of a Shaded Relief's `"flats"` (see `raster.symbology`): `false` or
/// null for none, or an object whose missing keys keep `cur`'s, or else [`Flats::DEFAULT`]'s,
/// read as other keys are (a numeric string is its number). An amount of 0 is none; an amount
/// outside 0 to 1, or a size that isn't a whole number of cells from 1 to [`Flats::MAX_SIZE`], is
/// refused by name.
pub(crate) fn relief_flats(v: &Value, cur: Option<Flats>) -> Result<Option<Flats>, String> {
    if v.is_null() || *v == Value::Bool(false) {
        return Ok(None);
    }
    let max = Flats::MAX_SIZE;
    let refused = || format!("\"flats\" must be {{\"amount\": 0 to 1, \"size\": 1 to {max} cells}}, or false for none");
    if !v.is_object() {
        return Err(refused());
    }
    let was = cur.unwrap_or(Flats::DEFAULT);
    let given = |k: &str| v.get(k).filter(|x| !x.is_null()).map(|_| f(v, k).ok_or_else(refused)).transpose();
    let amount = given("amount")?.unwrap_or(was.amount);
    let size = given("size")?.unwrap_or(f64::from(was.size));
    if !(0.0..=1.0).contains(&amount) || size.fract() != 0.0 || !(1.0..=f64::from(max)).contains(&size) {
        return Err(refused());
    }
    Ok((amount > 0.0).then_some(Flats { amount, size: size as u32 }))
}

/// The rock of a Shaded Relief's `"rock"` (see `raster.symbology`): `false` or null for none, or
/// an object whose missing keys keep `cur`'s, or else [`Rock::DEFAULT`]'s.
fn relief_rock(v: &Value, cur: Option<Rock>) -> Result<Option<Rock>, String> {
    if v.is_null() || *v == Value::Bool(false) {
        return Ok(None);
    }
    if !v.is_object() {
        return Err("rock must be an object with from, to and color, or false".into());
    }
    let was = cur.unwrap_or(Rock::DEFAULT);
    let angle = |k: &str, d: f64| match v.get(k).filter(|x| !x.is_null()) {
        None => Ok(d),
        // Out of 0 to 90 is refused, not clamped without a word.
        Some(x) => x
            .as_f64()
            .filter(|a| a.is_finite() && (0.0..=90.0).contains(a))
            .ok_or_else(|| format!("rock's {k} must be from 0 to 90 degrees")),
    };
    let (from, to) = (angle("from", was.from)?, angle("to", was.to)?);
    if from >= to {
        return Err(format!("rock's from ({from}°) must be below its to ({to}°)"));
    }
    let color = super::layout::color(v, "color", was.color)?;
    if color.a() != 255 {
        return Err("rock's color must be #RRGGBB: the rock is opaque".into());
    }
    Ok(Some(Rock { from, to, color }))
}

/// The rock hachures of a Shaded Relief's `"rockHachures"` (see `raster.symbology`): `false` or
/// null for none, or an object whose missing keys keep `cur`'s, or else
/// [`RockHachures::DEFAULT`]'s. A key this version doesn't read is refused, not passed over.
pub(crate) fn relief_hachures(v: &Value, cur: Option<RockHachures>) -> Result<Option<RockHachures>, String> {
    if v.is_null() || *v == Value::Bool(false) {
        return Ok(None);
    }
    let Some(o) = v.as_object() else {
        return Err("rockHachures must be an object with from, spacing, length, width and color, or false".into());
    };
    if o.contains_key("shade") {
        return Err("rockHachures' shade isn't available yet: the strokes are even on lit and shaded faces".into());
    }
    if let Some(k) = o.keys().find(|k| !["from", "spacing", "length", "width", "color"].contains(&k.as_str())) {
        return Err(format!("rockHachures has no \"{k}\": its keys are from, spacing, length, width and color"));
    }
    let was = cur.unwrap_or(RockHachures::DEFAULT);
    let number = |k: &str| match o.get(k).filter(|x| !x.is_null()) {
        None => Ok(None),
        Some(x) => x.as_f64().map(Some).ok_or_else(|| format!("rockHachures' {k} must be a number")),
    };
    let hachures = RockHachures {
        // null goes back to the rock's `to`.
        from: match o.get("from") {
            None => was.from,
            Some(_) => number("from")?,
        },
        spacing: number("spacing")?.unwrap_or(was.spacing),
        length: number("length")?.unwrap_or(was.length),
        width: number("width")?.unwrap_or(was.width),
        color: super::layout::color(v, "color", was.color)?,
    };
    hachures.check()?;
    Ok(Some(hachures))
}

/// Most values a mask lists.
const MAX_MASK_VALUES: usize = 256;

/// The values of `raster.mask`'s `values`: a list of numbers, or numbers in text.
fn mask_values(v: &Value) -> Result<Vec<f64>, String> {
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok())).filter(|x: &f64| x.is_finite());
    let mut out = match v {
        Value::Null => Vec::new(),
        Value::Array(a) => a.iter().map(|x| num(x).ok_or_else(|| format!("mask value {x} isn't a number"))).collect::<Result<_, _>>()?,
        Value::String(t) => t
            .split([',', ';', ' ', '\t', '\n'])
            .filter(|x| !x.trim().is_empty())
            .map(|x| {
                x.trim().parse::<f64>().ok().filter(|x| x.is_finite()).ok_or_else(|| format!("mask value '{}' isn't a number", x.trim()))
            })
            .collect::<Result<_, _>>()?,
        Value::Number(_) => vec![num(v).ok_or("mask values must be finite numbers")?],
        _ => return Err("values must be a list of numbers".into()),
    };
    if out.len() > MAX_MASK_VALUES {
        return Err(format!("a mask lists at most {MAX_MASK_VALUES} values"));
    }
    out.sort_by(f64::total_cmp);
    out.dedup();
    Ok(out)
}

/// Sets which pixel values a raster layer hides: values drawn as no data, and a range.
fn mask(s: &mut Session, p: &Value) -> CmdResult {
    let values = p.get("values").map(mask_values).transpose()?;
    // A bound given as null (or empty text) is removed; one given as anything but a number is refused.
    let bound = |k: &str| -> Result<Option<Option<f64>>, String> {
        match p.get(k) {
            None => Ok(None),
            Some(Value::Null) => Ok(Some(None)),
            Some(Value::String(t)) if t.trim().is_empty() => Ok(Some(None)),
            Some(_) => f(p, k).map(|x| Some(Some(x))).ok_or_else(|| format!("{k} must be a finite number")),
        }
    };
    let (min, max) = (bound("min")?, bound("max")?);
    let (inside, clear) = (b(p, "inside"), b(p, "clear").unwrap_or(false));
    // Hand-set class labels and colours dropped as the worked-out breaks change.
    let mut dropped = 0usize;
    let out = with(s, p, |rl, r| {
        let mut m = if clear { RasterMask::default() } else { rl.style.mask.clone() };
        if let Some(v) = values {
            m.values = v;
        }
        if let Some(v) = min {
            m.min = v;
        }
        if let Some(v) = max {
            m.max = v;
        }
        if let Some(v) = inside {
            m.inside = v;
        }
        if let (Some(lo), Some(hi)) = (m.min, m.max)
            && lo > hi
        {
            return Err(format!("min {lo} must not be more than max {hi}"));
        }
        // Class breaks worked out from the pixels shown are worked out again; breaks edited by
        // hand are kept.
        if let RasterRenderer::Classify { band, method, ramp, breaks, classes, class_labels, class_colors } = &rl.style.renderer
            && *method != ClassMethod::Manual
        {
            let n = if *classes > 0 { *classes } else { breaks.len().max(1) };
            let auto = classify_masked(r, *band, n, *method, ramp.clone(), &rl.style.mask);
            if matches!(&auto, RasterRenderer::Classify { breaks: b, .. } if b == breaks) {
                let mut next = classify_masked(r, *band, n, *method, ramp.clone(), &m);
                match &mut next {
                    RasterRenderer::Classify { breaks: nb, class_labels: nl, class_colors: nc, .. } if nb == breaks => {
                        *nl = class_labels.clone();
                        *nc = class_colors.clone();
                    }
                    _ => dropped = class_labels.len() + class_colors.len(),
                }
                rl.style.renderer = next;
            }
        }
        rl.style.mask = m;
        Ok(())
    })?;
    let layer = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).map(|l| l.name.clone()).unwrap_or_default();
    say_dropped_class_style(s, &layer, dropped);
    Ok(out)
}

fn bands(s: &mut Session, p: &Value) -> CmdResult {
    let (_, r) = get(s, p, "selecting display bands")?;
    if r.band_count() < 3 {
        return Err("band combinations need a raster with at least three bands".into());
    }
    let (red, green, blue) = match ps(p, "preset").map(|v| v.to_ascii_lowercase().replace([' ', '_', '-'], "")) {
        Some(v) if v == "natural" || v == "naturalcolor" => (0, 1, 2),
        Some(v) if v == "colorinfrared" || v == "cir" => {
            if r.band_count() < 4 {
                return Err("Color Infrared needs a near-infrared band 4".into());
            }
            (3, 0, 1)
        }
        Some(v) => return Err(format!("unknown band combination '{v}'")),
        None => {
            let cur = match get(s, p, "reading the RGB display style")
                .ok()
                .and_then(|(id, _)| s.map().layer(id).and_then(|l| l.raster.as_ref()).map(|rl| rl.style.renderer.clone()))
            {
                Some(RasterRenderer::Rgb { red, green, blue }) => (red, green, blue),
                _ => (0, 1, 2),
            };
            (band(p, "red", &r)?.unwrap_or(cur.0), band(p, "green", &r)?.unwrap_or(cur.1), band(p, "blue", &r)?.unwrap_or(cur.2))
        }
    };
    // A Classify's labels and colours set by hand, or colours at fixed values, which the band
    // combination replaces.
    let mut dropped = 0usize;
    let mut stops_dropped = false;
    let out = with(s, p, |rl, r| {
        if let RasterRenderer::Classify { class_labels, class_colors, .. } = &rl.style.renderer {
            dropped = class_labels.len() + class_colors.len();
        }
        stops_dropped = rl.style.renderer.stops().is_some();
        let before = match rl.style.renderer {
            RasterRenderer::Rgb { red, green, blue } => Some([red, green, blue]),
            _ => None,
        };
        // The range each channel is drawn over, read before the bands change.
        let drawn = before.filter(|_| matches!(rl.style.stretch, Stretch::Custom { .. })).and_then(|b| {
            let ranges: Vec<_> = (0..3).filter_map(|i| channel_range(rl, r, i)).collect();
            (ranges.len() == 3).then_some((b, ranges))
        });
        rl.style.renderer = RasterRenderer::Rgb { red, green, blue };
        // A channel moved to another band is redrawn over that band's range; the others keep theirs.
        if let Some((old, ranges)) = drawn {
            let new = [red, green, blue];
            if old != new {
                let mut pairs = [[0.0; 2]; 3];
                for (i, pair) in pairs.iter_mut().enumerate() {
                    let kept = ranges.get(i).copied().unwrap_or((0.0, 1.0));
                    let (lo, hi) = new
                        .get(i)
                        .filter(|b| old.get(i) != Some(*b))
                        .and_then(|b| band_extent(rl, r, *b))
                        .filter(|(lo, hi)| valid_range(*lo, *hi))
                        .unwrap_or(kept);
                    *pair = [lo, hi];
                }
                rl.style.stretch = Stretch::custom_bands(pairs);
            }
        }
        Ok(())
    })?;
    let layer = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).map(|l| l.name.clone()).unwrap_or_default();
    say_dropped_class_style(s, &layer, dropped);
    if stops_dropped {
        say_dropped_color_stops(s, &layer);
    }
    Ok(out)
}

/// A value to 12 significant digits with trailing zeros dropped: a stored `0.20000000000000107`
/// reads `0.2`.
fn twelve(v: f64) -> String {
    format!("{v:.11e}").parse::<f64>().map_or_else(|_| v.to_string(), |r| r.to_string())
}

/// The unit of a system's coordinates, by name and by symbol.
fn crs_unit(crs: rustgis_data::raster::Crs) -> (&'static str, &'static str) {
    if crs.is_geographic() {
        return ("degrees", "°");
    }
    let metres = crs.metres_per_unit();
    if (metres - 1.0).abs() < 1e-9 {
        ("metres", "m")
    } else if (metres - 0.3048).abs() < 1e-9 {
        ("feet", "ft")
    } else if (metres - 1200.0 / 3937.0).abs() < 1e-9 {
        ("US survey feet", "US ft")
    } else {
        ("units", "units")
    }
}

/// The stretch's parameters and whether DRA is on, for `raster.info`.
fn stretch_settings(style: &RasterStyle) -> Value {
    let mut out = json!({"type": style.stretch.code(), "dra": style.dra});
    match style.stretch {
        Stretch::PercentClip { low, high } => (out["low"], out["high"]) = (json!(low), json!(high)),
        Stretch::StandardDeviation { n } => out["n"] = json!(n),
        Stretch::Custom { min, max, bands } => {
            (out["min"], out["max"]) = (json!(min), json!(max));
            if let Some(bands) = bands {
                out["bands"] = json!(bands);
            }
        }
        Stretch::None | Stretch::MinMax | Stretch::HistogramEqualize => {}
    }
    out
}

/// The bounds each drawn channel is stretched between, as the map draws them (the mask's pixels
/// left out). With DRA on they come from the pixels in view, which only drawing reads: said, with
/// no numbers, unless the stretch's bounds are fixed. A layer drawn by classes, a colour table or
/// relief, or by colours at fixed values, has no stretch: no bands.
fn drawn_bounds(rl: &RasterLayer, r: &Raster) -> Value {
    let channels: &[&str] = match &rl.style.renderer {
        RasterRenderer::Stretch { stops: None, .. } => &["gray"],
        RasterRenderer::Rgb { .. } => &["red", "green", "blue"],
        _ => &[],
    };
    // Fixed bounds ignore the statistics, so the view's don't move them ([`Normalizer::for_channel`]).
    let fixed = matches!(rl.style.stretch, Stretch::Custom { .. }) || (rl.style.stretch == Stretch::None && r.data_type == "UInt8");
    if rl.style.dra && !fixed && !channels.is_empty() {
        return json!({"from": "view", "bands": null, "note": "DRA draws between the bounds of the pixels in view, known only as the map draws"});
    }
    let drawn = rl.style.renderer.bands();
    // A channel whose band the raster hasn't, or has no statistics for, keeps its place with no
    // bounds, rather than leaving the list one short without a word.
    let bands: Vec<Value> = channels
        .iter()
        .enumerate()
        .map(|(i, channel)| {
            let range = channel_range(rl, r, i);
            json!({
                "band": drawn.get(i).map(|b| b + 1),
                "channel": channel,
                "min": range.map(|(lo, _)| lo),
                "max": range.map(|(_, hi)| hi),
            })
        })
        .collect();
    json!({"from": "layer", "bands": bands})
}

/// The name of a raster file format by its extension (GDAL's long names where short).
fn format_name(ext: &str) -> String {
    match ext {
        "asc" => "ASCII Grid".into(),
        "png" => "PNG".into(),
        "jpg" | "jpeg" => "JPEG".into(),
        "img" => "Erdas Imagine".into(),
        "nc" => "NetCDF".into(),
        "jp2" => "JPEG 2000".into(),
        "tif" | "tiff" => "TIFF".into(),
        other => other.to_uppercase(),
    }
}

/// Said of an overview count that stopped early or met an image it couldn't read.
fn incomplete_count() -> String {
    format!("the count may be off: the file holds more than {} images, or one couldn't be read", raster::geotiff::MAX_IFDS)
}

/// An external `<path>.ovr` beside the source file, which isn't read (`read` says so), with its
/// levels when its header reads. Null where there is none, and in the browser.
fn external_overviews(path: &str) -> Value {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let ovr = format!("{path}.ovr");
        let ovr = Path::new(&ovr);
        let Some(name) = ovr.file_name().filter(|_| ovr.is_file()) else { return Value::Null };
        let mut out = json!({"path": name.to_string_lossy(), "read": false});
        if let Some(stored) = raster::geotiff::stored_at(ovr) {
            out["levels"] = json!(stored.images);
            if !stored.complete {
                out["note"] = json!(incomplete_count());
            }
        }
        out
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        Value::Null
    }
}

/// The layer's source when it is a file on this computer: never a web address or a source read in
/// place from one, whose header `raster.info` doesn't fetch.
fn local_path(rl: &RasterLayer) -> Option<&str> {
    rl.path.as_deref().filter(|p| !rl.in_place && !p.contains("://"))
}

/// The header of the TIFF at `path` on this computer ([`raster::geotiff::stored_at`]); none in the
/// browser, which has no files to read by path.
fn stored_on_disk(path: &str) -> Option<raster::geotiff::Stored> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        raster::geotiff::stored_at(Path::new(path))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = path;
        None
    }
}

/// How the layer's file is stored, for `raster.info`: its format, its compression and overviews
/// where the file is a TIFF whose header reads, the format's name alone for another file. Null for
/// a layer with no file (a computed one). A file on this computer is read only for the user's own
/// commands (`user`): outside them `source` isn't given either, and the read would reach files the
/// caller wasn't granted.
fn stored_file(rl: &RasterLayer, user: bool) -> Value {
    // A computed layer holds the GeoTIFF it was written as and has a file name to export under, but no file of its own.
    if rl.written_file().is_some() {
        return Value::Null;
    }
    // Only a path or embedded bytes make a file.
    let Some(name) = rl.path.as_deref().or(rl.file_name.as_deref().filter(|_| rl.embedded.is_some())) else { return Value::Null };
    let ext = file_extension(name);
    let format = (!ext.is_empty()).then(|| format_name(&ext));
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return json!({"format": format, "compression": null, "overviews": null});
    }
    let local = local_path(rl).filter(|_| user && !cfg!(target_arch = "wasm32"));
    let (stored, unread) = if let (None, Some(bytes)) = (&rl.path, &rl.embedded) {
        (raster::geotiff::stored_as(std::io::Cursor::new(bytes.as_slice())), "its header couldn't be read")
    } else if let Some(path) = local {
        (stored_on_disk(path), "its header couldn't be read")
    } else if local_path(rl).is_some() && !cfg!(target_arch = "wasm32") {
        (None, "a file on this computer is read only for the app's own commands, not for the Assistant, MCP or a plugin")
    } else {
        (None, "the header of a web address or of a file read in place isn't fetched for this")
    };
    // Looked for even when the file's own header doesn't read.
    let external = local.map_or(Value::Null, external_overviews);
    match stored {
        Some(stored) => {
            let mut overviews = json!({"internal": stored.overviews, "external": external});
            if !stored.complete {
                overviews["note"] = json!(incomplete_count());
            }
            let mut file = json!({
                "format": if stored.geo == Some(true) { "GeoTIFF" } else { "TIFF" },
                "compression": stored.compression,
                "overviews": overviews,
            });
            if stored.geo.is_none() {
                file["note"] = json!("its GeoTIFF keys couldn't be read: it may be a GeoTIFF");
            }
            file
        }
        None => json!({
            "format": format,
            "compression": null,
            "overviews": (!external.is_null()).then(|| json!({"internal": null, "external": external})),
            "note": unread,
        }),
    }
}

/// The lower-case extension of a layer's file name or address. A web address's query and fragment
/// are left out, so a signed address's token never reaches `raster.info`'s output, and an
/// extension that isn't a short run of letters and digits is none.
fn file_extension(name: &str) -> String {
    let remote = name.contains("://") || name.starts_with(rustgis_data::s3_address::PREFIX);
    // A web address's file name is in its path after the host: a bare host has none.
    let name = if remote {
        let address = name.split(['?', '#']).next().unwrap_or_default();
        address.split_once("://").and_then(|(_, rest)| rest.split_once('/')).map_or("", |(_, path)| path)
    } else {
        name
    };
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| e.len() <= 8 && e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or_default()
}

fn info(s: &mut Session, p: &Value) -> CmdResult {
    let (id, r) = get(s, p, "describing the held grid")?;
    let rl = s.map().layer(id).and_then(|l| l.raster.as_ref()).ok_or("no layer")?;
    let source = match rl.path.as_deref() {
        Some(path) if !s.policy_user() && rustgis_map::tiles::is_local_archive(path) => rl.file_name.clone(),
        Some(path) => Some(crate::sources::redact_output(path)),
        None => rl.file_name.clone(),
    };
    let (cx, cy) = r.cell_size();
    let (unit, symbol) = crs_unit(r.crs);
    // A scan's transform is a stand-in: no ground extent or cell size to give.
    let placed = r.georeferenced;
    let t = &r.transform;
    let x = (t.origin_x, t.origin_x + t.pixel_width * f64::from(r.width));
    let y = (t.origin_y, t.origin_y + t.pixel_height * f64::from(r.height));
    let mut out = json!({
        "name": r.name,
        "source": source,
        "width": r.width, "height": r.height,
        "overviewOf": r.overview.map(|(w, h)| json!([w, h])),
        "bands": r.bands.iter().map(|b| json!({
            "name": b.name, "min": b.stats.min, "max": b.stats.max, "mean": b.stats.mean, "stdDev": b.stats.std_dev,
            "validPixels": b.stats.count, "distinctValues": b.stats.categories.as_ref().map(Vec::len),
        })).collect::<Vec<_>>(),
        "dataType": r.data_type,
        "georeferenced": r.georeferenced,
        "noData": r.nodata,
        "crs": r.crs.label(),
        "cellSize": [cx, cy],
        "extent": {"west": r.extent().min_x, "south": r.extent().min_y, "east": r.extent().max_x, "north": r.extent().max_y},
        "renderer": rl.style.renderer.label(),
        "stretch": rl.style.stretch.label(),
        "mask": (!rl.style.mask.is_empty()).then(|| rl.style.mask.label()),
        "stops": rl.style.renderer.stops().map(stops_json),
        "stepped": rl.style.renderer.stops().map(RasterStops::stepped),
        "stretchSettings": stretch_settings(&rl.style),
        "drawnBounds": drawn_bounds(rl, &r),
        "extentInCrs": placed.then(|| json!({"xmin": x.0.min(x.1), "ymin": y.0.min(y.1), "xmax": x.0.max(x.1), "ymax": y.0.max(y.1), "unit": unit})),
        "cellSizeUnit": placed.then_some(unit),
        "cellSizeText": placed.then(|| format!("{} × {}{}{symbol}", twelve(cx), twelve(cy), if symbol == "°" { "" } else { " " })),
        "file": stored_file(rl, s.policy_user()),
    });
    // The Earth Engine image and box its cells were read from (#5550).
    if let Some(source) = &rl.earth_engine {
        out["earthEngine"] = super::ee::listed(source, s.policy_user());
    }
    Ok(out)
}

/// Parses `dataType` and `noData` for `share.exportRaster`. Both absent/null returns `None` so
/// the default export path stays byte-identical.
fn export_options(p: &Value) -> Result<Option<raster::ExportOptions>, String> {
    let data_type = match p.get("dataType") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) => Some(
            raster::PixelType::parse(t)
                .ok_or_else(|| format!("unknown dataType '{t}': choose UInt8, Int16, UInt16, Int32, Float32 or Float64"))?,
        ),
        Some(other) => return Err(format!("dataType {other}: choose UInt8, Int16, UInt16, Int32, Float32 or Float64")),
    };
    let nodata = match p.get("noData") {
        None | Some(Value::Null) => None,
        Some(v) => Some(f(p, "noData").ok_or_else(|| format!("noData {v}: must be a finite number"))?),
    };
    if let (Some(dt), Some(nd)) = (data_type, nodata)
        && !dt.holds_nodata(nd)
    {
        return Err(dt.nodata_refusal(nd));
    }
    Ok((data_type.is_some() || nodata.is_some()).then_some(raster::ExportOptions { data_type, nodata }))
}

/// GeoTIFF bytes of a raster layer (band is 1-based; RGB rasters keep their colour bands; `cog`
/// makes it a cloud-optimised one).
pub fn geotiff_bytes(s: &mut Session, p: &Value) -> Result<(String, Vec<u8>), String> {
    let (id, r) = get(s, p, "encoding the held grid for export")?;
    let file_name = format!("{}.tif", r.name);
    let cog = b(p, "cog") == Some(true);
    let options = export_options(p)?;
    let (bi, every) = export_band(p, &r, cog)?;
    let (bytes, summary) = match options {
        Some(opts) => {
            if every {
                let name = format!("{}.tif", r.name);
                let (bytes, summary) = super::exports::held_to(s.download_room()?.map(|room| (room, name.as_str())), |limit| {
                    raster::geotiff::write_all_as_within(&r, opts, limit).map_err(|e| super::exports::data_error(&e, &name))
                })?;
                (bytes, Some(summary))
            } else if cog {
                let (bytes, summary) = raster::cogwrite::write_as(&r, bi, opts).map_err(|e| super::exports::data_error(&e, &file_name))?;
                (bytes, Some(summary))
            } else {
                let (bytes, summary) = raster::geotiff::write_as(&r, bi, opts).map_err(|e| super::exports::data_error(&e, &file_name))?;
                (bytes, Some(summary))
            }
        }
        None => {
            let bytes = match written_export(s, id, &r, bi, cog).filter(|_| !every) {
                Some(bytes) => bytes.to_vec(),
                // Every band is held to the room a download has, as `export_pixels`' is (no limit where files are written).
                None if every => {
                    let name = format!("{}.tif", r.name);
                    super::exports::held_to(s.download_room()?.map(|room| (room, name.as_str())), |limit| {
                        raster::geotiff::write_all_within(&r, limit).map_err(|e| super::exports::data_error(&e, &name))
                    })?
                }
                None => if cog { raster::cogwrite::write(&r, bi) } else { raster::geotiff::write(&r, bi) }
                    .map_err(|e| super::exports::data_error(&e, &file_name))?,
            };
            (bytes, None)
        }
    };
    let note = geotiff_note(&r, bi, every, cog, hint_for(cog), summary.as_ref())?;
    if let Some(summary) = summary.as_ref() {
        for n in export_notes(&file_name, &r, &note, Some(summary)) {
            s.say(n);
        }
    } else {
        if r.overview.is_some() {
            s.notify_loss(rustgis_data::loss::LossCode::ApproximatedOverview, format!("Exported {file_name}{note}").into());
        } else if !note.is_empty() {
            s.notify(format!("Exported {file_name}{note}"), false);
        }
        if let Some(note) = (!cog).then(|| color_table_note(&r, bi, every)).flatten() {
            s.say(note);
        }
        if let Some(note) = r.copyright.as_deref().and_then(raster::tag_text_loss) {
            s.say(note.prefixed(&file_name));
        }
    }
    Ok((r.name.clone(), bytes))
}

/// `share.exportRaster`'s inputs, and the work that writes the raster as a GeoTIFF (a
/// cloud-optimised one with `cog`).
pub(crate) fn export_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    super::exports::not_own_source(s, ps(p, "path"))?;
    if let Some(i) = super::tile_export::target(s, p)? {
        return super::tile_export::export_work(s, p, i);
    }
    let path = ps(p, "path").ok_or("path is required")?.to_string();
    // A raster layer is written whole: a box or zoom asked for would be dropped.
    if [p.get("bbox"), p.get("zoom")].into_iter().flatten().any(|v| !v.is_null()) {
        return Err("bbox and zoom are for a tile layer: name it with \"tiles\", or pick it in the Layers pane".into());
    }
    // No layer named or active, nor a tile layer picked: what to pick.
    if matches!(p.get("layer"), None | Some(Value::Null))
        && let Some(why) = need_exportable(s)
    {
        return Err(why.replace("a raster layer", "a raster or tile layer"));
    }
    let options = export_options(p)?;
    // An overview still being read, a preview's or a web address's, is waited for on the worker.
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(layer) = s.layer_id(p).ok().and_then(|id| s.map().layer(id)).and_then(|l| l.raster.as_ref())
        && layer.overview_reading()
    {
        // Only the parameter's shape is checked now, so a malformed `band` is refused at once; the
        // band set, band count and `"all"` with `cog` are decided on the raster the wait returns.
        export_band_shape(p)?;
        let cog = b(p, "cog") == Some(true);
        let params = p.clone();
        let download = s.download_room()?;
        let id = s.layer_id(p)?;
        let name = s.map().layer(id).map(|l| l.name.clone()).unwrap_or_default();
        let mut layer = layer.clone();
        return Ok(Box::new(move || {
            let pixels = layer.wait_for_overview()?;
            let raster = pixels.preview_ok("the export reports the reduced resolution of the file it writes");
            if download.is_none()
                && let Some(full) = export_full::of(id, &name, &layer, raster)
            {
                return full.write(&params, cog, options, &path);
            }
            let (bi, every) = export_band(&params, raster, cog)?;
            export_pixels(raster, bi, every, cog, options, &path, download)
        }));
    }
    let (id, r) = get(s, p, "the export reports the reduced resolution of the file it writes")?;
    let cog = b(p, "cog") == Some(true);
    let (bi, every) = export_band(p, &r, cog)?;
    let download = s.download_room()?;
    #[cfg(not(target_arch = "wasm32"))]
    if download.is_none()
        && let Some(l) = s.map().layer(id)
        && let Some(rl) = l.raster.as_ref()
        && let Some(full) = export_full::of(id, &l.name, rl, &r)
    {
        let params = p.clone();
        return Ok(Box::new(move || full.write(&params, cog, options, &path)));
    }
    if let Some(bytes) = written_export(s, id, &r, bi, cog).filter(|_| !every && options.is_none()) {
        return Ok(Box::new(move || {
            // One write of bytes the layer holds, with no look at Cancel inside it: looked at before.
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let held = super::exports::place(download.is_some(), &path, bytes)?;
            let wrote = wrote_geotiff(&r, bi, false, &path, None, hint_for(false), None)?;
            Ok(super::exports::Wrote { download: held, ..wrote })
        }));
    }
    Ok(Box::new(move || export_pixels(&r, bi, every, cog, options, &path, download)))
}

fn export_pixels(
    r: &Raster,
    bi: usize,
    every: bool,
    cog: bool,
    options: Option<raster::ExportOptions>,
    path: &str,
    room: Option<super::exports::Room>,
) -> Result<super::exports::Wrote, String> {
    let hint = hint_for(cog);
    if let Some(room) = room {
        let (bytes, cog_info, summary) = match options {
            Some(opts) if every => {
                let (bytes, summary) = room.encode(path, |limit| raster::geotiff::write_all_as_within(r, opts, limit))?;
                (bytes, None, Some(summary))
            }
            Some(opts) if cog => {
                let (bytes, info, summary) = room.encode(path, |limit| raster::cogwrite::write_with_info_as_within(r, bi, opts, limit))?;
                (bytes, Some(info), Some(summary))
            }
            Some(opts) => {
                let (bytes, summary) = room.encode(path, |limit| raster::geotiff::write_as_within(r, bi, opts, limit))?;
                (bytes, None, Some(summary))
            }
            None if every => (room.encode(path, |limit| raster::geotiff::write_all_within(r, limit))?, None, None),
            None if cog => {
                let (bytes, info) = room.encode(path, |limit| raster::cogwrite::write_with_info_within(r, bi, limit))?;
                (bytes, Some(info), None)
            }
            None => (room.encode(path, |limit| raster::geotiff::write_within(r, bi, limit))?, None, None),
        };
        let wrote = wrote_geotiff(r, bi, every, path, cog_info, hint, summary.as_ref())?;
        Ok(super::exports::Wrote { download: Some(Arc::new(bytes)), ..wrote })
    } else if every {
        let most = plain_room();
        let (bytes, summary) = match options {
            Some(opts) => {
                let (bytes, summary) = every_band_bytes_as(r, opts, path, most)?;
                (bytes, Some(summary))
            }
            None => (every_band_bytes(r, path, most)?, None),
        };
        rustgis_data::io::write_atomic(Path::new(path), &bytes).map_err(|e| super::exports::io_error(&e, path))?;
        wrote_geotiff(r, bi, true, path, None, hint, summary.as_ref())
    } else if let Some(opts) = options {
        let (cog_info, summary) = if cog {
            let (info, summary) =
                raster::cogwrite::write_file_as(r, bi, opts, Path::new(path)).map_err(|e| super::exports::data_error(&e, path))?;
            (Some(info), summary)
        } else {
            let (bytes, summary) = plain_export(path, |limit| raster::geotiff::write_as_within(r, bi, opts, limit))?;
            rustgis_data::io::write_atomic(Path::new(path), &bytes).map_err(|e| super::exports::io_error(&e, path))?;
            (None, summary)
        };
        wrote_geotiff(r, bi, false, path, cog_info, hint, Some(&summary))
    } else {
        write_geotiff(r, bi, cog, path)
    }
}

/// The file of every band of `r`, encoded in memory for `path` and held to `most` bytes (what the
/// memory plans for: [`plain_room`]). Cancel is looked at as each strip is encoded.
pub(crate) fn every_band_bytes(r: &Raster, path: &str, most: usize) -> Result<Vec<u8>, String> {
    let limit = Limit::new(most);
    raster::geotiff::write_all_within(r, &limit).map_err(|why| {
        if limit.passed() {
            format!(
                "{path}: the file of every band would take more than the {} MiB there is memory for; export one band (give \"band\") or a smaller raster",
                super::exports::mib(most)
            )
        } else {
            super::exports::data_error(&why, path)
        }
    })
}

/// Encode the warp under the plain file's memory limit. The writer reports its sample type when
/// extra bands needed the all-band layout (including grey with alpha).
pub(crate) fn plain_bytes(r: &Raster, path: &str, most: usize) -> Result<(Vec<u8>, Option<raster::PixelType>), String> {
    let limit = Limit::new(most);
    raster::geotiff::write_all_within_report(r, &limit).map_err(|why| {
        if limit.passed() {
            let advice = if raster::cogwrite::bands_written(r, 0).is_ok_and(|bands| bands.len() == r.band_count()) {
                "For a cloud-optimised file written in pieces, leave cog out. You can also write a smaller raster."
            } else {
                "Use a larger cellSize or write a smaller raster."
            };
            rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "{path}: a plain GeoTIFF would take more than the {} MiB there is memory for. {advice}",
                super::exports::mib(most)
            ))
        } else {
            why.code().map_or_else(|| why.to_string(), |code| code.message(&why))
        }
    })
}

/// The available memory share for the encoded file, with a floor of 256 MiB.
pub(crate) fn plain_room() -> usize {
    #[cfg(test)]
    if let Some(room) = PLAIN_ROOM.with(std::cell::Cell::get) {
        return room;
    }
    rustgis_data::memory::planned(256 << 20, usize::MAX, 1)
}

#[cfg(test)]
thread_local! {
    /// What a test says the memory plans for a plain file, on its own thread.
    pub(crate) static PLAIN_ROOM: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// [`every_band_bytes`] with explicit pixel-type / NoData options.
fn every_band_bytes_as(
    r: &Raster,
    options: raster::ExportOptions,
    path: &str,
    most: usize,
) -> Result<(Vec<u8>, raster::ExportSummary), String> {
    let limit = Limit::new(most);
    raster::geotiff::write_all_as_within(r, options, &limit).map_err(|why| {
        if limit.passed() {
            format!(
                "{path}: the file of every band would take more than the {} MiB there is memory for; export one band (give \"band\") or a smaller raster",
                super::exports::mib(most)
            )
        } else {
            super::exports::data_error(&why, path)
        }
    })
}

/// A plain file holds its encoded bytes until they can be written. Unlike a warp, an
/// export or mosaic can deliberately write just the selected band or the colour bands.
fn plain_export<T>(path: &str, encode: impl FnOnce(&Limit) -> rustgis_data::Result<T>) -> Result<T, String> {
    let most = plain_room();
    let limit = Limit::new(most);
    encode(&limit).map_err(|why| {
        if limit.passed() {
            rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "{path}: a plain GeoTIFF would take more than the {} MiB there is memory for. Write a smaller raster or export the layer as a cloud-optimised GeoTIFF with share.exportRaster (\"cog\": true).",
                super::exports::mib(most)
            ))
        } else {
            super::exports::data_error(&why, path)
        }
    })
}

/// The file layer `id` embeds, when a plain export of `r`'s band `bi` (or its colour bands) would
/// write those same bytes: a raster a command made embeds the GeoTIFF it was written as, and an
/// export of every band writes it again rather than encoding it again.
fn written_export(s: &Session, id: u32, r: &Raster, bi: usize, cog: bool) -> Option<Arc<Vec<u8>>> {
    if cog || raster::geotiff::written_bands(r, bi).len() != r.bands.len() {
        return None;
    }
    s.map().layer(id).and_then(|l| l.raster.as_ref()).and_then(|rl| rl.written_file()).cloned()
}

/// Writes raster `r` (band `bi`, or its colour bands) to `path`, and says what the file holds.
pub(super) fn write_geotiff(r: &Raster, bi: usize, cog: bool, path: &str) -> Result<super::exports::Wrote, String> {
    write_geotiff_with_guidance(r, bi, cog, path, hint_for(cog))
}

/// Builds the band instruction before combining the note with any caller-supplied path or name.
pub(super) fn write_geotiff_with_guidance(
    r: &Raster,
    bi: usize,
    cog: bool,
    path: &str,
    band_hint: &str,
) -> Result<super::exports::Wrote, String> {
    let cog = if cog {
        // Tiles go to the file as they are made: the whole file is never held in memory.
        Some(raster::cogwrite::write_file(r, bi, Path::new(path)).map_err(|e| super::exports::data_error(&e, path))?)
    } else {
        let bytes = plain_export(path, |limit| raster::geotiff::write_within(r, bi, limit))?;
        rustgis_data::io::write_atomic(Path::new(path), &bytes).map_err(|e| super::exports::io_error(&e, path))?;
        None
    };
    wrote_geotiff(r, bi, false, path, cog, band_hint, None)
}

/// Writes `bands` of `r` to `path` as a colour Cloud Optimized GeoTIFF
/// ([`raster::cogwrite::write_file_rgb`]), and says what the file holds, as
/// [`write_geotiff_with_guidance`] does; `which` says which bands they are.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn write_rgb_geotiff(r: &Raster, bands: &[usize], path: &str, which: &str) -> Result<super::exports::Wrote, String> {
    let cog = raster::cogwrite::write_file_rgb(r, bands, Path::new(path)).map_err(|e| super::exports::data_error(&e, path))?;
    Ok(wrote_with_note(r, path, Some(cog), &bands_note(r, bands, false, which, None), None))
}

/// The band instruction of a file a tool writes of its result ([`write_geotiff_with_guidance`]).
pub(super) const RESULT_BAND: &str = "export the resulting layer with share.exportRaster and give \"band\" for another, or \"all\"";

/// What a note says to give for the bands a file leaves out.
const BAND_HINT: &str = "give \"band\" for another, or \"all\"";

/// [`BAND_HINT`] for a cloud-optimised file, which holds one band, so "all" is refused with `cog`.
const BAND_HINT_COG: &str = "give \"band\" for another";

/// What a plain export's note says to give for the bands it leaves out: [`BAND_HINT_COG`] when the
/// file is a cloud-optimised one (`cog`), [`BAND_HINT`] otherwise.
fn hint_for(cog: bool) -> &'static str {
    if cog { BAND_HINT_COG } else { BAND_HINT }
}

/// [`write_geotiff_with_guidance`]'s Cloud Optimized GeoTIFF, written beside `path` and put in
/// its place when the returned file is committed (as a background run's raster is added).
pub(super) fn write_cog_staged(
    r: &Raster,
    bi: usize,
    path: &str,
    band_hint: &str,
) -> Result<(super::exports::Wrote, rustgis_data::io::StagedWrite), String> {
    let (cog, staged) = raster::cogwrite::write_staged(r, bi, Path::new(path)).map_err(|e| super::exports::data_error(&e, path))?;
    Ok((wrote_geotiff(r, bi, false, path, Some(cog), band_hint, None)?, staged))
}

/// [`write_geotiff_with_guidance`]'s plain GeoTIFF (every band of `r` when `every`), written beside `path` and put in its place when
/// the returned file is committed, as [`write_cog_staged`]'s is. It is encoded in memory first, as
/// `share.exportRaster`'s plain one is, unless `encoded` is that file already; Cancel is looked at as
/// it is encoded and every megabyte written.
pub(crate) fn write_plain_staged(
    r: &Raster,
    bi: usize,
    every: bool,
    path: &str,
    band_hint: &str,
    encoded: Option<&[u8]>,
) -> Result<(super::exports::Wrote, rustgis_data::io::StagedWrite), String> {
    use std::io::Write;
    let bytes: std::borrow::Cow<'_, [u8]> = match encoded {
        Some(bytes) => bytes.into(),
        None if every => every_band_bytes(r, path, plain_room())?.into(),
        None => plain_export(path, |limit| raster::geotiff::write_within(r, bi, limit))?.into(),
    };
    let look = || rustgis_data::progress::check().map_err(std::io::Error::other);
    let (staged, ()) = rustgis_data::io::stage_streamed(Path::new(path), |w| {
        for piece in bytes.chunks(1 << 20) {
            look()?;
            w.write_all(piece)?;
        }
        look()
    })
    .map_err(|e: std::io::Error| super::exports::io_error(&e, path))?;
    Ok((wrote_geotiff(r, bi, every, path, None, band_hint, None)?, staged))
}

/// Formats an unsigned integer with comma thousands separators (`159101` → `"159,101"`).
fn grouped_u64(n: u64) -> String {
    let digits = n.to_string();
    let len = digits.len();
    let mut out = String::with_capacity(len + len / 3);
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (len - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Formats the largest rounding delta in an export notice (`0.5`, `0.25`, or `<0.001`).
fn round_delta(d: f64) -> String {
    if d > 0.0 && d < 0.0005 {
        return "<0.001".to_string();
    }
    let s = format!("{d:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Formats a NoData value for an export notice (`0`, `-32768`, `-3.4e38`).
fn nodata_text(v: f64) -> String {
    if v == 0.0 {
        return "0".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e16 {
        return format!("{v:.0}");
    }
    if v.abs() >= 1e16 || v.abs() < 1e-5 {
        return if f64::from(v as f32) == v { format!("{:e}", v as f32) } else { format!("{v:e}") };
    }
    twelve(v)
}

/// Builds the export notices (with loss codes when values were rounded/clipped, NoData was fitted,
/// or explicit NoData collided with valid cells).
fn export_notes(path: &str, r: &Raster, note: &str, summary: Option<&raster::ExportSummary>) -> rustgis_data::loss::Notes {
    use rustgis_data::loss::{LossCode, Note, Notes};
    let mut notes = Notes::new();
    if let Some(loss) = r.copyright.as_deref().and_then(raster::tag_text_loss) {
        notes.push(loss.prefixed(path));
    }
    let Some(s) = summary else {
        notes.push(match r.overview {
            Some(_) => Note::loss(LossCode::ApproximatedOverview, format!("Exported {path}{note}")),
            None => Note::plain(format!("Exported {path}{note}")),
        });
        return notes;
    };
    if let Some((fw, fh)) = r.overview {
        notes.push(Note::loss(
            LossCode::ApproximatedOverview,
            format!("{path}: it holds the {} × {} overview, not the full {fw} × {fh} raster", r.width, r.height),
        ));
    }
    let dt = s.data_type.name();
    let rounding = if s.rounded_cells > 0 {
        Some(format!(
            "{} of {} cells rounded (by up to {}), {} clipped",
            grouped_u64(s.rounded_cells),
            grouped_u64(s.valid_cells),
            round_delta(s.max_round),
            grouped_u64(s.clipped_cells),
        ))
    } else if s.clipped_cells > 0 {
        Some(format!("{} of {} cells clipped to {dt}", grouped_u64(s.clipped_cells), grouped_u64(s.valid_cells)))
    } else {
        None
    };
    let nodata_change = if s.nodata_fitted {
        Some(match (s.original_nodata, s.written_nodata) {
            (Some(old), Some(new)) => format!("NoData {} → {}", nodata_text(old), nodata_text(new)),
            (None, Some(new)) => format!("NoData NaN → {}", nodata_text(new)),
            (Some(old), None) if s.empty_cells => format!("NoData {} → NaN (the values tried are all used)", nodata_text(old)),
            (Some(old), None) => format!("NoData {} dropped (no empty cells)", nodata_text(old)),
            (None, None) => String::new(),
        })
        .filter(|t| !t.is_empty())
    } else {
        None
    };
    // A `noData` given by hand that replaces the layer's: said, not a loss (it was asked for).
    let asked = match (s.nodata_explicit, s.original_nodata, s.written_nodata) {
        (true, old, Some(new)) if old != Some(new) => {
            format!(" (NoData {} → {}, as asked)", old.map_or_else(|| "NaN".to_string(), nodata_text), nodata_text(new))
        }
        _ => String::new(),
    };
    let note = format!("{asked}{note}");
    let note = note.as_str();
    if s.nodata_as_colour > 0
        && let Some(nd) = s.original_nodata
    {
        notes.push(Note::loss(
            LossCode::ChangedRepaired,
            format!(
                "{path}: {} colour cell(s) equal to NoData {} are written as colours: alpha marks the empty pixels, so no NoData value is written",
                grouped_u64(s.nodata_as_colour),
                nodata_text(nd)
            ),
        ));
    }
    if s.nodata_collisions > 0
        && let Some(nd) = s.written_nodata
    {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!("{path}: {} valid cell(s) equal NoData {} and will read as NoData", grouped_u64(s.nodata_collisions), nodata_text(nd)),
        ));
    }
    match (rounding, nodata_change) {
        (Some(rc), Some(nd)) => {
            notes.push(Note::loss(LossCode::ChangedRepaired, format!("{path}: {nd}")));
            notes.push(Note::loss(LossCode::ChangedRounded, format!("Exported {path} as {dt}: {rc}{note}")));
        }
        (Some(rc), None) => {
            notes.push(Note::loss(LossCode::ChangedRounded, format!("Exported {path} as {dt}: {rc}{note}")));
        }
        (None, Some(nd)) => {
            notes.push(Note::loss(LossCode::ChangedRepaired, format!("Exported {path} as {dt}: {nd}{note}")));
        }
        (None, None) => {
            notes.push(Note::plain(format!("Exported {path} as {dt}{note}")));
        }
    }
    notes
}

/// Says that a plain GeoTIFF of `r` leaves out its colour table.
fn color_table_note(r: &Raster, bi: usize, every: bool) -> Option<rustgis_data::loss::Note> {
    use rustgis_data::loss::{LossCode, Note};
    let why = if every && r.bands.len() > 1 {
        "it holds several bands"
    } else if bi != 0 {
        "the table is kept only for band 1"
    } else if r.data_type != "UInt8" {
        "RustGIS writes one only for 8-bit rasters"
    } else {
        "its values, or its no-data value, aren't all whole numbers from 0 to 255"
    };
    (!raster::geotiff::keeps_color_table(r, bi, every))
        .then(|| Note::loss(LossCode::DroppedColorTable, format!("{}: the file has no colour table, as {why}", r.name)))
}

/// What writing `r`'s band `bi` to `path` says.
fn wrote_geotiff(
    r: &Raster,
    bi: usize,
    every: bool,
    path: &str,
    cog: Option<raster::cogwrite::CogInfo>,
    band_hint: &str,
    summary: Option<&raster::ExportSummary>,
) -> Result<super::exports::Wrote, String> {
    let note = geotiff_note(r, bi, every, cog.is_some(), band_hint, summary)?;
    let colors = (cog.is_none() && summary.is_none()).then(|| color_table_note(r, bi, every)).flatten();
    let mut wrote = wrote_with_note(r, path, cog, &note, summary);
    wrote.notes.extend(colors);
    Ok(wrote)
}

/// What writing `r` to `path` answers, `note` said of what the file holds.
fn wrote_with_note(
    r: &Raster,
    path: &str,
    cog: Option<raster::cogwrite::CogInfo>,
    note: &str,
    summary: Option<&raster::ExportSummary>,
) -> super::exports::Wrote {
    let mut v = match r.overview {
        Some((fw, fh)) => json!({"path": path, "width": r.width, "height": r.height, "overviewOf": [fw, fh]}),
        None => json!({"path": path}),
    };
    if let (Some(o), Some(c)) = (v.as_object_mut(), cog) {
        o.insert("cog".into(), json!({"overviews": c.levels.len().saturating_sub(1), "bigTiff": c.big, "bytes": c.bytes}));
    }
    let notes = export_notes(path, r, note, summary);
    super::exports::Wrote {
        answer: v,
        diagnostics: Vec::new(),
        refused_notes: Default::default(),
        notes,
        written_path: Some(path.to_string()),
        download: None,
        then: None,
        #[cfg(not(target_arch = "wasm32"))]
        owner: None,
        #[cfg(not(target_arch = "wasm32"))]
        crs_used: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        crs_converted: Vec::new(),
    }
}

/// Writes the warp's file and reports the same export notes as `share.exportRaster`. Returns
/// the COG details and the sample type when a plain file needed the all-band layout.
pub(super) fn write_and_report(s: &mut Session, r: &Raster, path: &str, cog: bool) -> Result<(Value, Option<raster::PixelType>), String> {
    let (wrote, all_band_type) = if cog {
        (write_geotiff_with_guidance(r, 0, true, path, RESULT_BAND)?, None)
    } else {
        let (bytes, kind) = plain_bytes(r, path, plain_room())?;
        rustgis_data::io::write_atomic(Path::new(path), &bytes).map_err(|e| super::exports::io_error(&e, path))?;
        (wrote_geotiff(r, 0, kind.is_some(), path, None, RESULT_BAND, None)?, kind)
    };
    for note in wrote.notes {
        s.say_written(note);
    }
    Ok((wrote.answer.get("cog").cloned().unwrap_or(Value::Null), all_band_type))
}

/// What the selected GeoTIFF writer keeps, changes or leaves out, shared by files and downloads.
fn geotiff_note(
    r: &Raster,
    bi: usize,
    every: bool,
    cog: bool,
    band_hint: &str,
    summary: Option<&raster::ExportSummary>,
) -> Result<String, String> {
    // Values changed when the file was read are written as they are held: those of the bands the
    // writer writes, as it chooses them.
    let bands = if let Some(s) = summary {
        s.bands.clone()
    } else if every {
        (0..r.bands.len()).collect()
    } else if cog {
        raster::cogwrite::written_bands(r, bi).map_err(|e| e.to_string())?
    } else {
        raster::geotiff::written_bands(r, bi)
    };
    let which = if bands != [bi] { "its colour bands" } else { band_hint };
    Ok(bands_note(r, &bands, every, which, summary))
}

/// What a GeoTIFF of `bands` of `r` (`every`: all of them) keeps, changes or leaves out; `which`
/// says which bands they are, when they aren't all. A band a colour image has twice is said once.
fn bands_note(r: &Raster, bands: &[usize], every: bool, which: &str, summary: Option<&raster::ExportSummary>) -> String {
    let mut seen = std::collections::HashSet::new();
    let bands: Vec<usize> = bands.iter().copied().filter(|b| seen.insert(*b)).collect();
    let mut note = match r.overview {
        Some((fw, fh)) => format!(" (the {} × {} overview of the {fw} × {fh} raster)", r.width, r.height),
        None => String::new(),
    };
    let written: u64 = bands.iter().filter_map(|b| r.rounded.get(*b)).sum();
    if written > 0 {
        let (values, verb) = values_were(written);
        note.push_str(&format!("; {values} in it {verb} rounded to 32-bit floats when {} was read", r.name));
    }
    if bands.iter().any(|b| r.rounded_some.get(*b).copied().unwrap_or(false)) {
        // Made from part of a raster with rounded values (a clip, an edit): how many it kept isn't
        // known, so no count is given.
        note.push_str("; some values in it may have been rounded to 32-bit floats when the raster it was made from was read");
    }
    // The bands the writer leaves out (it writes `band`, or a colour raster's colour bands, which
    // `band` doesn't change) are said, names and all.
    if every {
        note.push_str(&format!("; all {} bands written", r.bands.len()));
        if summary.is_none()
            && let Some(nodata) = r.nodata.filter(|_| raster::geotiff::all_writes_nodata_as_nan(r))
        {
            // A float file's alpha is scaled to 0–1, so a valid alpha could come to the no-data value: the file marks no-data as NaN.
            note.push_str(&format!(
                "; no-data {nodata} written as NaN (a valid alpha value scaled to the float file's 0–1 would equal it)"
            ));
        }
    } else if bands.len() < r.bands.len() {
        note.push_str(&format!("; {} of its {} bands written ({which})", bands.len(), r.bands.len()));
    }
    // The file keeps the first written band's class names only (as dataset `CLASS_` items).
    let unnamed: Vec<String> =
        bands.iter().skip(1).filter(|b| r.bands.get(**b).is_some_and(|b| !b.classes.is_empty())).map(|b| (b + 1).to_string()).collect();
    if !unnamed.is_empty() {
        note.push_str(&format!("; the class names of band(s) {} aren't written: a GeoTIFF keeps the first band's", unnamed.join(", ")));
    }
    let spaced = raster::gdal_metadata_changed(r, &bands);
    if spaced > 0 {
        note.push_str(&format!("; {spaced} band or class name(s) held control characters, written as spaces"));
    }
    note
}

/// The layer's `f32` value in full, as the shortest text that reads back the same `f32`, not a
/// legend's rounded number. One too large or too small to read as plain digits has an exponent.
pub(super) fn pixel_text(v: f32) -> String {
    if v == 0.0 || (1e-5..1e16).contains(&v.abs()) { v.to_string() } else { format!("{v:e}") }
}

/// Pixel values of the topmost visible raster under a longitude/latitude point.
pub fn identify(s: &Session, lon: f64, lat: f64) -> Option<Value> {
    pixels_at(s, lon, lat, |_| true, true).into_iter().next().map(|(_, v)| v)
}

/// Whether an identify point is within a raster's grid. An opening COG may have a cached
/// header before it has an overview. Identify can use that geometry without starting a read.
pub(super) fn covers_point(layer: &rustgis_map::Layer, point: rustgis_geom::Coord) -> bool {
    use crate::render::rustgis_tiles::cog;
    let Some(raster) = layer.raster.as_ref() else { return false };
    if let Some(grid) = raster.drawing_grid() {
        return grid.pixel_at(point).is_some();
    }
    // The grid the map draws it with, kept on the layer once its header landed (made here if the
    // map hasn't drawn it yet), found by the address the map reads it by. This reads only what is
    // cached, so a command run anonymously finds it too; its pixel reads stay anonymous.
    let Some(address) = crate::render::in_place_address(layer).filter(|_| raster.is_reading()) else { return false };
    raster
        .header_grid(|| cog::info_landed(&address).and_then(|info| cog::raster::display_grid(&address, &info, raster.scaled).ok()))
        .is_some_and(|grid| grid.pixel_at(point).is_some())
}

/// The pixel values under a longitude/latitude point of each visible raster `keep` takes that has
/// a value there, with the raster's index in the map's layers, the one drawn on top first (the
/// map's drawing order, a higher depth priority above whatever the order); with `first`, the
/// topmost raster's alone. Identify ranks them with the features by that order (#2488).
/// Identify reports what the file holds, including infinities as text; spectral reads use
/// `Raster::value` and exclude non-finite measurements from their numeric results.
pub fn pixels_at(s: &Session, lon: f64, lat: f64, keep: impl Fn(&rustgis_map::Layer) -> bool, first: bool) -> Vec<(usize, Value)> {
    let scale = s.scale();
    let c = rustgis_geom::Coord::new(lon, lat);
    let map = s.map();
    let drawn = map.draw_order().into_iter().filter_map(|d| match d {
        rustgis_map::Drawn::Layer(i) => Some((i, map.layers.get(i)?)),
        rustgis_map::Drawn::Tile(_) => None,
    });
    let pixels = drawn.filter(|(_, l)| l.is_raster() && keep(l) && map.draws_at(l, scale)).filter_map(|(i, l)| {
        let layer = l.raster.as_ref()?;
        if layer.reads_in_place() {
            if !covers_point(l, c) {
                return None;
            }
            let mut pixel = json!({"layer": l.name, "layerId": l.id, "raster": true, "pixelState": "pending"});
            if layer.is_reading() {
                pixel["overviewPending"] = json!(true);
            } else if layer.data.is_none() {
                let reason = layer.error.as_deref().unwrap_or("the raster overview is unavailable. Use Reload Data");
                pixel["pixelState"] = json!("failed");
                pixel["pixelError"] = json!(reason);
            }
            return Some((i, pixel));
        }
        let r = layer.preview_ok("identifying cells in a raster held without a tile reader")?;
        let (col, row) = r.pixel_at(c)?;
        let vals: Vec<Option<f32>> = r
            .bands
            .iter()
            .map(|b| {
                b.data
                    .get(row as usize * r.width as usize + col as usize)
                    .copied()
                    .filter(|v| !v.is_nan() && r.nodata.is_none_or(|d| *v != d as f32))
            })
            .collect();
        if vals.iter().all(Option::is_none) {
            return None;
        }
        let mut attrs = serde_json::Map::new();
        for (b, v) in r.bands.iter().zip(&vals) {
            attrs.insert(b.name.clone(), json!(v.map(pixel_text).unwrap_or_else(|| "NoData".into())));
        }
        attrs.insert("Pixel".into(), json!(format!("{col}, {row}")));
        Some((i, json!({"layer": l.name, "layerId": l.id, "raster": true, "attributes": attrs})))
    });
    if first { pixels.take(1).collect() } else { pixels.collect() }
}

/// Notices for visible in-place rasters whose overview failed or is unavailable before any header
/// landed (so their extent is unknown and Identify cannot tell whether the point falls inside
/// them). `above` lets topmost mode skip layers drawn below an already-found hit.
pub(super) fn extent_unknown_notices(
    s: &Session,
    keep: impl Fn(&rustgis_map::Layer) -> bool,
    above: impl Fn(usize) -> bool,
) -> Vec<String> {
    let scale = s.scale();
    let map = s.map();
    map.draw_order()
        .into_iter()
        .filter_map(|d| match d {
            rustgis_map::Drawn::Layer(i) => Some((i, map.layers.get(i)?)),
            rustgis_map::Drawn::Tile(_) => None,
        })
        .filter(|(i, l)| l.is_raster() && keep(l) && map.draws_at(l, scale) && above(*i))
        .filter_map(|(_, l)| {
            let layer = l.raster.as_ref()?;
            if layer.reads_in_place() && layer.data.is_none() && !layer.is_reading() && layer.drawing_grid().is_none() {
                let reason = layer.error.as_deref().unwrap_or("its overview is unavailable");
                Some(format!("{}: {reason}; its extent is unknown, so Identify skipped it", l.name))
            } else {
                None
            }
        })
        .collect()
}

/// Binds the primary raster and optional actual like raster without copying pixel data.
fn stretch_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let mut inputs = super::Inputs::single_layer(s, p)?;
    if let Some(name) = like_name(p)? {
        inputs.extend(super::Inputs::named(s.map(), [name])?);
    }
    Ok(inputs)
}

/// Selects only the literal like raster consumed by stretch.
fn like_name(p: &Value) -> Result<Option<&str>, String> {
    p.get("like").filter(|v| !v.is_null()).map(|v| v.as_str().ok_or_else(|| "like is a raster layer's name".to_string())).transpose()
}

/// How a reader puts the values it reads from a raster's file (a point, a tile) in the units of
/// the layer's overview: in physical units when the overview was put in them
/// ([`Raster::applied_scales`]), by the scale and offset the file's header gives as it is read,
/// so a file rewritten since the layer was read is scaled as it now says; else as stored. It
/// counts what scaling took away, for the reader to say once ([`say_scaled`]).
#[derive(Clone, Default)]
pub(crate) struct InUnits {
    scaled: bool,
    nodata: Option<f32>,
    counts: raster::ScaleCounts,
}

impl InUnits {
    /// The units of `held`, a layer's overview (none: as stored).
    pub(crate) fn of(held: Option<&Raster>) -> InUnits {
        held.map(|r| InUnits { scaled: !r.applied_scales.is_empty(), nodata: r.nodata.map(|v| v as f32), ..InUnits::default() })
            .unwrap_or_default()
    }

    /// `point` in these units: a band's value with none once scaled (past `f32`'s range, or on
    /// the no-data value) left out, and one `f32` doesn't hold once scaled marked rounded. A
    /// stored infinity stays.
    pub(crate) fn point(&mut self, mut point: crate::render::rustgis_tiles::cog::Point) -> crate::render::rustgis_tiles::cog::Point {
        if !self.scaled {
            return point;
        }
        let whole = point.whole;
        for ((v, rounded), s) in point.values.iter_mut().zip(point.rounded.iter_mut()).zip(&point.scalings) {
            if let (Some(x), Some(s)) = (v.as_mut(), s) {
                let mut one = [*x];
                let counts = raster::scale_part(&mut one, *s, whole, self.nodata);
                *rounded |= counts.rounded > 0;
                self.counts = self.counts + counts;
                *v = Some(one[0]).filter(|f| !f.is_nan() && self.nodata != Some(*f));
            }
        }
        point
    }

    /// `part`, read from the file described by `layout` with all its bands, in these units.
    pub(crate) fn raster(&mut self, part: &mut Raster, layout: &raster::cog::Layout) {
        if !self.scaled {
            return;
        }
        let scalings = raster::cog::layout_scalings(layout);
        let whole = !layout.data_type.starts_with("Float");
        for (band, s) in part.bands.iter_mut().zip(&scalings) {
            if let Some(s) = s {
                self.counts = self.counts + raster::scale_part(&mut band.data, *s, whole, self.nodata);
            }
        }
    }

    /// What scaling changed beyond the values so far ([`say_scaled`]).
    pub(crate) fn counts(&self) -> raster::ScaleCounts {
        self.counts
    }
}

/// Says what scaling took away from the values a reader read for `what` (a layer's identify, its
/// spectral profile), one notice of each kind with its count, as a raster read whole says it.
/// With `tiles`, read by tile (a zone's), values rounded as they were scaled are said too, as
/// counted over the tiles read; a point's are marked on it ([`InUnits::point`]).
pub(crate) fn say_scaled(s: &mut Session, what: &str, counts: raster::ScaleCounts, tiles: bool) {
    let mut notes = raster::ScaleCounts { rounded: 0, ..counts }.notes();
    if tiles && counts.rounded > 0 {
        notes.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::ChangedRounded,
            format!("{} value(s) in the tiles read rounded to 32-bit floats as they were scaled", counts.rounded),
        ));
    }
    for note in notes {
        if let Some(code) = note.loss {
            s.notify_loss(code, format!("{what}: {}", note.text).into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    mod plain_files {
        use super::*;

        fn bands() -> Raster {
            Raster::new(
                "bands",
                2,
                2,
                vec![vec![10., 11., 12., 13.], vec![201., 202., 203., 204.]],
                raster::GeoTransform { origin_x: 10., origin_y: 20., pixel_width: 1., pixel_height: -1. },
                raster::Crs::LonLat,
                None,
                raster::ColorHint::Gray,
                "UInt8",
            )
            .unwrap()
        }

        fn check_write(
            name: &str,
            band: usize,
            options: Option<raster::ExportOptions>,
            write: impl Fn(&Raster, &str) -> Result<(), String>,
        ) {
            let dir = std::env::temp_dir().join(format!("rustgis-plain-{name}-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join(name);
            let text = path.display().to_string();
            std::fs::write(&path, b"earlier").unwrap();
            let r = bands();
            let with_room = |most| {
                let old = PLAIN_ROOM.replace(Some(most));
                let result = write(&r, &text);
                PLAIN_ROOM.set(old);
                result
            };
            let error = with_room(1).unwrap_err();
            assert!(error.starts_with("[error.memory-budget-exceeded]") && error.contains(name), "{error}");
            assert!(error.contains("smaller") && error.contains("cloud-optimised"), "{error}");
            assert_eq!(std::fs::read(&path).unwrap(), b"earlier");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no partial output");

            with_room(1 << 20).unwrap();
            let (expected, kind) = match options {
                Some(opts) => (raster::geotiff::write_as(&r, band, opts).unwrap().0, "UInt16"),
                None => (raster::geotiff::write(&r, band).unwrap(), "UInt8"),
            };
            assert_eq!(std::fs::read(&path).unwrap(), expected);
            let back = raster::read_path(&path).unwrap();
            assert_eq!((back.band_count(), back.data_type.as_str()), (1, kind));
            assert_eq!(back.bands[0].data, r.bands[band].data);
            let _ = std::fs::remove_dir_all(dir);
        }

        #[test]
        fn a_plain_export_holds_to_room_and_keeps_the_selected_band() {
            check_write("selected.tif", 1, None, |r, path| write_geotiff(r, 1, false, path).map(|_| ()));
        }

        #[test]
        fn a_plain_export_with_a_pixel_type_holds_to_room_before_writing() {
            let options = Some(raster::ExportOptions { data_type: Some(raster::PixelType::UInt16), nodata: None });
            check_write("typed.tif", 1, options, |r, path| export_pixels(r, 1, false, false, options, path, None).map(|_| ()));
        }

        #[test]
        fn all_band_writes_refuse_before_replacing_or_staging_a_file() {
            let dir = std::env::temp_dir().join(format!("rustgis-all-bands-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let path = dir.join("all.tif");
            let text = path.display().to_string();
            std::fs::write(&path, b"earlier").unwrap();
            let r = bands();
            let old = PLAIN_ROOM.replace(Some(1));
            let staged = write_plain_staged(&r, 0, true, &text, RESULT_BAND, None).map(|_| ());
            let direct = export_pixels(&r, 0, true, false, None, &text, None).map(|_| ());
            PLAIN_ROOM.set(old);
            for result in [staged, direct] {
                let error = result.unwrap_err();
                assert!(error.contains(&text) && error.contains("every band") && error.contains("smaller raster"), "{error}");
            }
            assert_eq!(std::fs::read(&path).unwrap(), b"earlier");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[test]
        fn all_band_encoding_errors_keep_the_destination() {
            let mut r = bands();
            r.transform.pixel_height = 1.0;
            let path = "south-up.tif";
            let options = Some(raster::ExportOptions { data_type: Some(raster::PixelType::UInt16), nodata: None });
            let staged = write_plain_staged(&r, 0, true, path, RESULT_BAND, None).map(|_| ());
            let typed = export_pixels(&r, 0, true, false, options, path, None).map(|_| ());
            for result in [staged, typed] {
                let error = result.unwrap_err();
                assert!(error.contains(path) && error.contains("north-up"), "{error}");
            }
        }

        #[test]
        fn a_plain_mosaic_holds_to_room_before_staging_its_first_band() {
            check_write("mosaic.tif", 0, None, |r, path| {
                // A mosaic that writes only one of its bands has no encoded file to reuse.
                let (_, staged) = write_plain_staged(r, 0, false, path, RESULT_BAND, None)?;
                assert_eq!(std::fs::read(path).unwrap(), b"earlier");
                staged.commit().unwrap();
                Ok(())
            });
        }
    }

    /// A GeoParquet's bytes read ahead for one geometry column (`"layer"`) or system (`"crs"`) are
    /// never taken for another: the key holds both.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_geoparquet_bytes_read_ahead_is_kept_apart_by_layer_and_crs() {
        let key = |p: Value| bytes_key("b.parquet", &p);
        let main = key(json!({"crs": "EPSG:3857"}));
        assert_ne!(main, key(json!({"crs": "EPSG:3857", "layer": "centroid"})));
        assert_ne!(key(json!({"layer": "geometry"})), key(json!({"layer": "centroid"})));
        assert_ne!(main, key(json!({"crs": "EPSG:4326"})));
        assert_eq!(key(json!({"crs": "EPSG:3857", "layer": " "})), main);
    }

    /// #4229: `raster.info`'s file format comes from the address's path alone, so a signed web
    /// address's token never reaches its output; a local file keeps its extension.
    #[test]
    fn raster_info_takes_no_format_from_an_address_query() {
        assert_eq!(file_extension("https://example.org/dem.tif?X-Amz-Signature=abc.def"), "tif");
        assert_eq!(file_extension("https://example.org/dem?token=1234567890.secret"), "");
        assert_eq!(file_extension("rustgis-s3::0::s3://bucket/k.TIFF#frag"), "tiff");
        assert_eq!(file_extension("https://example.org"), "");
        assert_eq!(file_extension("https://dem.example.com/"), "");
        assert_eq!(file_extension("https://dem.example.com/?f=x.tif"), "");
        assert_eq!(file_extension("/data/grid.asc"), "asc");
        assert_eq!(file_extension("/data/odd.t?f"), "");
        assert_eq!(file_extension("/data/no-extension"), "");
    }

    /// A layer read in place whose overview has values rounded as they were read and again as they
    /// were scaled (how many isn't known) says so as it is added, of its overview, with its code;
    /// one with none says nothing of it.
    #[test]
    fn an_overview_rounded_twice_in_place_is_said() {
        let said = |marked: bool| {
            let mut overview = Raster::new(
                "o",
                2,
                2,
                vec![vec![1.0; 4]],
                raster::GeoTransform { origin_x: 0., origin_y: 2., pixel_width: 1., pixel_height: -1. },
                raster::Crs::LonLat,
                None,
                raster::ColorHint::Gray,
                "Float32",
            )
            .unwrap();
            overview.overview = Some((8, 8));
            overview.rounded_some = if marked { vec![true] } else { Vec::new() };
            let mut layer = rustgis_map::RasterLayer::tiled_file(overview, "/nowhere/aeti.tif".to_string());
            assert!(layer.reads_in_place());
            let mut s = Session::new(crate::Project::default());
            let mark = s.notice_mark();
            read_notices(&mut s, "aeti", &mut layer, None);
            s.notices_since(mark)
                .iter()
                .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedRounded))
                .map(|n| n.text.clone())
                .collect::<Vec<_>>()
        };
        let marked = said(true);
        assert!(marked.len() == 1 && marked[0].contains("2 × 2 overview") && marked[0].contains("scaled"), "{marked:?}");
        assert!(said(false).is_empty());
    }

    /// A point read in place is scaled by the scalings its header gave: a stored infinity stays,
    /// a value scaled past `f32`'s range or onto the no-data value has none and is counted, one
    /// `f32` doesn't hold is marked rounded; a layer left as stored is read as stored.
    #[test]
    fn a_point_read_in_place_is_put_in_the_overviews_units() {
        use crate::render::rustgis_tiles::cog::Point;
        let mut overview = Raster::new(
            "o",
            1,
            1,
            vec![vec![1.0]],
            raster::GeoTransform { origin_x: 0., origin_y: 1., pixel_width: 1., pixel_height: -1. },
            raster::Crs::LonLat,
            Some(-128.0),
            raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        overview.applied_scales = vec![Some(raster::pam::Scaling { scale: 1.0, offset: 0.0 })];
        let point = |values: Vec<Option<f32>>, scale: f64, offset: f64| Point {
            col: 0,
            row: 0,
            rounded: vec![false; values.len()],
            scalings: vec![Some(raster::pam::Scaling { scale, offset }); values.len()],
            values,
            whole: true,
        };
        let mut units = InUnits::of(Some(&overview));
        let p = units.point(point(vec![Some(f32::INFINITY), Some(1e30), Some(-64.0), Some(3.0)], 1e10, 0.0));
        assert_eq!(p.values[0], Some(f32::INFINITY));
        assert_eq!(p.values[1], None);
        assert_eq!(units.counts().overflowed, 1);
        let p = units.point(point(vec![Some(-64.0), Some(1.0)], 2.0, 0.0));
        assert_eq!(p.values, vec![None, Some(2.0)]);
        assert_eq!(units.counts().landed, 1);
        // 123456792 × 1e-7: 12.3456792, which f32 holds as 12.345679 (unscaled, 123456790).
        let p = units.point(point(vec![Some(123_456_792.0), Some(3.0)], 1e-7, 0.0));
        assert_eq!(p.rounded, vec![true, false]);
        // As stored.
        let mut stored = InUnits::of(None);
        assert_eq!(stored.point(point(vec![Some(3.0)], 0.1, 0.0)).values, vec![Some(3.0)]);
        assert_eq!(stored.counts(), raster::ScaleCounts::default());
    }

    #[cfg(not(target_arch = "wasm32"))]
    mod export_wait {
        use super::*;

        fn grid(bands: usize, color: raster::ColorHint) -> Raster {
            Raster::new(
                "scene",
                2,
                2,
                (0..bands).map(|b| vec![10.0 + b as f32; 4]).collect(),
                raster::GeoTransform { origin_x: 10., origin_y: 46., pixel_width: 0.25, pixel_height: -0.25 },
                raster::Crs::LonLat,
                None,
                color,
                "Float32",
            )
            .unwrap()
        }

        // Hold completion until after export preparation has seen only the preview. This uses
        // the real shared overview slot, without a worker thread, timer or filesystem race.
        fn pending(preview: Raster) -> (Session, rustgis_map::raster::OverviewRead) {
            let mut finish = None;
            let layer = RasterLayer::opening_tiled("scene.tif".into(), preview, false, |done| finish = Some(done));
            assert!(layer.overview_reading());
            let mut s = Session::new(crate::Project::default());
            s.queue_gp_files = true;
            s.map_mut().add_raster("scene", layer);
            (s, finish.unwrap())
        }

        fn written(work: crate::cmd::exports::Work) -> Raster {
            let result = work().unwrap();
            let bytes = result.download.unwrap();
            raster::geotiff::read(std::io::Cursor::new(bytes.as_slice()), "export").unwrap()
        }

        #[test]
        fn all_writes_every_band_of_the_gray_fallback() {
            let (s, finish) = pending(grid(3, raster::ColorHint::Rgb { alpha: false }));
            let work = export_work(&s, &json!({"layer":"scene", "path":"all.tif", "band":"all"})).unwrap();
            let final_grid = grid(4, raster::ColorHint::Gray);
            finish(Ok((final_grid.clone(), true)));
            let got = written(work);
            assert_eq!(got.band_count(), 4);
            for (got, expected) in got.bands.iter().zip(&final_grid.bands) {
                assert_eq!(got.data, expected.data);
            }
        }

        #[test]
        fn all_keeps_only_the_final_rasters_color_bands() {
            let (s, finish) = pending(grid(5, raster::ColorHint::Gray));
            let work = export_work(&s, &json!({"layer":"scene", "path":"rgb.tif", "band":"all"})).unwrap();
            finish(Ok((grid(5, raster::ColorHint::Rgb { alpha: false }), true)));
            let got = written(work);
            assert_eq!(got.band_count(), 3);
            assert_eq!(got.color, raster::ColorHint::Rgb { alpha: false });
            assert_eq!(got.bands[2].data, vec![12.; 4]);
        }

        #[test]
        fn all_rechecks_the_final_rasters_cog_restriction() {
            let (s, finish) = pending(grid(3, raster::ColorHint::Rgb { alpha: false }));
            let work = export_work(&s, &json!({"layer":"scene", "path":"all.tif", "band":"all", "cog":true})).unwrap();
            finish(Ok((grid(4, raster::ColorHint::Gray), true)));
            let error = work().err().expect("a multiband non-colour COG must be refused");
            assert!(error.contains("cloud-optimised"), "{error}");
        }

        #[test]
        fn explicit_bands_are_checked_again_after_the_wait() {
            for band in [3, 2] {
                let (s, finish) = pending(grid(4, raster::ColorHint::Gray));
                let work = export_work(&s, &json!({"layer":"scene", "path":"band.tif", "band":band})).unwrap();
                finish(Ok((grid(2, raster::ColorHint::Gray), true)));
                if band == 3 {
                    let error = work().err().expect("the final raster has only two bands");
                    assert!(error.contains("bands 1–2"), "{error}");
                } else {
                    let got = written(work);
                    assert_eq!(got.band_count(), 1);
                    assert_eq!(got.bands[0].data, vec![11.; 4]);
                }
            }
        }

        #[test]
        fn explicit_band_can_be_absent_from_the_preview() {
            let (s, finish) = pending(grid(1, raster::ColorHint::Gray));
            let work = export_work(&s, &json!({"layer":"scene", "path":"band.tif", "band":4, "dataType":"UInt16"})).unwrap();
            finish(Ok((grid(4, raster::ColorHint::Gray), true)));
            let got = written(work);
            assert_eq!(got.band_count(), 1);
            assert_eq!(got.bands[0].data, vec![13.; 4]);
            assert_eq!(got.data_type, "UInt16");
        }

        #[test]
        fn malformed_band_requests_are_still_refused_before_waiting() {
            let (s, _finish) = pending(grid(3, raster::ColorHint::Gray));
            for p in [json!({"layer":"scene", "path":"bad.tif", "band":1.5}), json!({"layer":"scene", "path":"bad.tif", "band":"invalid"})]
            {
                assert!(export_work(&s, &p).is_err());
            }
        }
    }

    /// Holds a preview's whole-overview worker at its first look at Cancel until the test sends
    /// on the channel ([`Pause::new`]), so the test acts while the overview is still being read.
    #[cfg(not(target_arch = "wasm32"))]
    struct Pause {
        caller: std::thread::ThreadId,
        ready: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }
    #[cfg(not(target_arch = "wasm32"))]
    impl Pause {
        /// The probe to install around the read, and the sender that releases the worker.
        fn new() -> (Arc<Pause>, std::sync::mpsc::Sender<()>) {
            let (release, ready) = std::sync::mpsc::channel();
            (Arc::new(Pause { caller: std::thread::current().id(), ready: std::sync::Mutex::new(Some(ready)) }), release)
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    impl rustgis_data::progress::Probe for Pause {
        fn cancelled(&self) -> bool {
            if std::thread::current().id() == self.caller {
                return false;
            }
            let ready = self.ready.lock().unwrap().take();
            // test-wait: the test releases the hold once it has acted.
            ready.is_some_and(|ready| ready.recv_timeout(std::time::Duration::from_secs(30)).is_err())
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_preview_draws_before_the_overview_and_refuses_value_reads() {
        use crate::cmd::reads;
        use crate::render::rustgis_tiles::cog;

        let path = std::env::temp_dir().join(format!("rustgis-open-preview-{}.tif", std::process::id()));
        let name = path.to_str().unwrap();
        std::fs::write(&path, raster::cog::example(32, 16)).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.in_place_wait = false;
        let p = json!({"path": name, "qgisStyle": false});
        let work = reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
        let control = rustgis_analysis::control::Control::stoppable();
        let read = HELD_WHOLE.with(|limit| {
            let before = limit.replace(Some(1));
            let read = work.run(&control);
            limit.set(before);
            read.unwrap()
        });
        // Keep the whole-overview worker paused while the real map renderer fetches tiles.
        let (probe, release) = Pause::new();
        let guard = rustgis_data::progress::install(Some(probe));
        let answer = reads::read_land(&mut s, read).unwrap();
        drop(guard);
        assert_eq!(answer["pending"], true);
        let id = answer["layer"].as_u64().unwrap() as u32;
        let l = s.map().layer(id).unwrap();
        let rl = l.raster.as_ref().unwrap();
        let layer_name = l.name.clone();
        assert!(rl.is_reading());
        assert!(rl.data.is_none());
        let bounds = l.extent();
        assert!(!bounds.is_empty());
        let (lon, lat) = ((bounds.min_x + bounds.max_x) / 2.0, (bounds.min_y + bounds.max_y) / 2.0);
        let point = json!({"lon": lon, "lat": lat, "mode": "topmost"});
        let pending = s.run("identify", &point).unwrap();
        assert_eq!(pending["pixelState"], "pending");
        assert_eq!(pending["overviewPending"], true);
        assert!(pending.get("attributes").is_none());
        let spectral = s.run("raster.spectral", &json!({"layer": id, "lon": lon, "lat": lat})).unwrap_err();
        assert!(spectral.contains(OVERVIEW_PENDING), "{spectral}");
        let batch = s.run("gp.batch", &json!({"tool": "checkDem", "inputs": [layer_name]})).unwrap_err();
        assert!(batch.contains(OVERVIEW_PENDING), "{batch}");
        s.map_mut().editing.settings.elevation = rustgis_map::design::Elevation::Surface(layer_name);
        let edit = s.run("edit.addPoint", &json!({"x": lon, "y": lat, "newLayer": true})).unwrap_err();
        assert!(edit.contains(OVERVIEW_PENDING), "{edit}");
        assert_preview_tiles(&mut s);
        let rl = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
        assert!(rl.data.is_none());
        release.send(()).unwrap();
        let pixels = rl.wait_for_overview().unwrap();
        let held = pixels.preview_ok("checking the loaded overview");
        assert_eq!((held.width, held.height), (32, 32));
        assert_eq!(held.extent(), bounds);
        let full = cog::point_from_file_blocking(name.to_string(), rustgis_geom::Coord::new(lon, lat)).unwrap().unwrap();
        let result = s.run("identify", &point).unwrap();
        assert_eq!(result["pixelState"], "value");
        assert_eq!(result["attributes"]["Band 1"], json!(pixel_text(full.values[0].unwrap())));
        s.run("edit.undo", &Value::Null).unwrap();
        assert!(s.map().layer(id).is_none());
        for wait in [false, true] {
            s.in_place_wait = wait;
            let answer = HELD_WHOLE.with(|limit| {
                let before = limit.replace(Some(1));
                let answer = s.run("layer.addData", &p);
                limit.set(before);
                answer.unwrap()
            });
            if wait {
                assert_eq!((answer["width"].as_u64(), answer["height"].as_u64()), (Some(32), Some(32)));
                assert!(answer.get("pending").is_none());
            } else {
                assert_eq!(answer["pending"], true);
                assert!(answer["width"].is_null() && answer["height"].is_null());
                let id = answer["layer"].as_u64().unwrap() as u32;
                s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap().wait_for_overview().unwrap();
            }
            s.run("edit.undo", &Value::Null).unwrap();
        }
        cog::forget_local_file(name);
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assert_preview_tiles(s: &mut Session) {
        let view = crate::render::View { width: 160.0, height: 160.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
        assert_preview_pixels(s, &view, None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assert_preview_pixels(s: &mut Session, view: &crate::render::View, at: Option<(u32, u32)>) {
        use crate::render::rustgis_tiles::cache;
        let mut empty = s.map().clone();
        empty.layers.clear();
        let blank = crate::render::render(&mut empty, view).unwrap();
        let deadline = web_time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let generation = cache::generation();
            let frame = crate::render::render(s.map_mut(), view).unwrap();
            let draws = match at {
                Some((x, y)) => frame.pixmap.pixel(x, y) != blank.pixmap.pixel(x, y),
                None => frame.pixmap.data() != blank.pixmap.data(),
            };
            if draws {
                break;
            }
            assert!(frame.tile_errors.is_empty() && web_time::Instant::now() < deadline, "{:?}", frame.tile_errors);
            // test-wait: tile fetches wake the cache generation; the timeout bounds the retry.
            cache::wait_for_news(generation, std::time::Duration::from_millis(100));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_preview_keeps_drawing_tiles_after_overview_cancel_or_failure() {
        use crate::render::rustgis_tiles::cog;

        for (cancel, expected) in [(true, "overview was cancelled"), (false, "test overview error")] {
            let path = std::env::temp_dir().join(format!("rustgis-preview-{cancel}-{}.tif", std::process::id()));
            let name = path.to_str().unwrap();
            // With 32 × 32 visible tiles, the corner is outside the opening's central crop.
            let spec = raster::cog::Example { size: if cancel { 512 } else { 32 }, tile: 16, no_overviews: true, ..Default::default() };
            std::fs::write(&path, raster::cog::example_with(&spec)).unwrap();
            let info = cog::info_blocking(name).unwrap();
            let grid = cog::raster::display_grid(name, &info, true).unwrap();
            let bounds = grid.extent();
            let c = bounds.center();
            let mut finish = None;
            let layer = RasterLayer::opening_tiled(name.to_string(), grid, true, |done| finish = Some(done));
            let mut s = Session::new(crate::Project::default());
            s.view_size = (640.0, 640.0);
            let added = add_file_raster(&mut s, "preview", layer, Some(true), None).unwrap();
            let id = added["layer"].as_u64().unwrap() as u32;
            let view = crate::render::View { width: 640.0, height: 640.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
            assert_preview_pixels(&mut s, &view, None);
            if cancel {
                s.map().layer(id).unwrap().raster.as_ref().unwrap().cancel_overview();
            }
            finish.unwrap()(Err("test overview error".into()));
            s.notice_landed_rasters();
            let rl = s.map().layer(id).unwrap().raster.as_ref().unwrap();
            assert!(rl.data.is_none() && !rl.is_reading() && rl.overview_progress().is_none());
            assert!(rl.error.as_deref().unwrap().contains(expected));
            // It still draws: no Needs attention row, so the notice isn't left to one.
            assert_eq!(s.run("project.needsAttention", &Value::Null).unwrap(), json!([]));
            assert!(s.notices.iter().any(|n| n.error && n.text.contains(expected) && !n.is_source_attention()));
            let result = s.run("identify", &json!({"lon":c.x,"lat":c.y,"mode":"topmost","defer":true})).unwrap();
            assert_eq!(result["pixelState"], "failed");
            assert!(result["pixelError"].as_str().unwrap().contains(expected));
            let corner = rustgis_geom::Coord::new(bounds.min_x + bounds.width() * 0.08, bounds.max_y - bounds.height() * 0.08);
            let (x, y) = view.camera.to_screen(s.map().to_map(corner).unwrap(), view.width, view.height);
            assert_preview_pixels(&mut s, &view, cancel.then_some((x as u32, y as u32)));
            cog::forget_local_file(name);
            std::fs::remove_file(&path).unwrap();
        }
    }

    /// A remote COG whose overview failed before any header landed has no extent for Identify to
    /// test, so Identify emits a notice explaining why it skipped the layer instead of staying silent.
    #[test]
    fn identify_notifies_when_remote_cog_failed_without_extent() {
        let mut s = Session::new(crate::Project::default());
        let mut layer = RasterLayer::unread_in_place("https://failed-cog.invalid/dem.tif");
        layer.error = Some("remote overview failed".into());
        assert!(layer.data.is_none() && !layer.is_reading() && layer.drawing_grid().is_none());
        s.map_mut().add_raster("remote", layer);
        let result = s.run("identify", &json!({"lon": 0.0, "lat": 0.0, "mode": "topmost", "defer": true})).unwrap();
        assert!(result.is_null(), "{result}");
        assert!(
            s.notices
                .iter()
                .any(|n| n.text.contains("remote") && n.text.contains("remote overview failed") && n.text.contains("extent is unknown")),
            "{:?}",
            s.notices
        );
    }

    /// A preview whose overview is cancelled says what reading its header lost (here a sidecar's
    /// transform over the file's own, coded) and the scale it applied, once; one whose overview
    /// lands says them once too.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_cancelled_preview_says_its_header_losses_once() {
        use crate::cmd::reads;
        use crate::render::rustgis_tiles::cog;
        use rustgis_data::loss::LossCode;

        let path = std::env::temp_dir().join(format!("rustgis-preview-loss-{}.tif", std::process::id()));
        let name = path.to_str().unwrap();
        let sidecar = raster::pam::sidecar_paths(&path).remove(0);
        std::fs::write(&path, raster::cog::example(32, 16)).unwrap();
        let pam = r#"<PAMDataset><GeoTransform>10, 0.01, 0, 46, 0, -0.01</GeoTransform><PAMRasterBand band="1"><Scale>2</Scale></PAMRasterBand></PAMDataset>"#;
        std::fs::write(&sidecar, pam).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.in_place_wait = false;
        let p = json!({"path": name, "qgisStyle": false, "scaled": true});
        for cancel in [true, false] {
            let work = reads::read_ahead(&mut s, "layer.addData", &p).unwrap();
            let read = HELD_WHOLE.with(|limit| {
                let before = limit.replace(Some(1));
                let read = work.run(&rustgis_analysis::control::Control::stoppable());
                limit.set(before);
                read.unwrap()
            });
            let mark = s.notice_mark();
            // The worker waits until Cancel is pressed, so the overview can't land first.
            let (probe, release) = Pause::new();
            let guard = rustgis_data::progress::install(Some(probe));
            let answer = reads::read_land(&mut s, read).unwrap();
            drop(guard);
            assert_eq!(answer["pending"], true);
            let id = answer["layer"].as_u64().unwrap() as u32;
            let rl = s.map_mut().layer_mut(id).unwrap().raster.as_mut().unwrap();
            assert!(rl.is_reading());
            if cancel {
                rl.cancel_overview();
            }
            release.send(()).unwrap();
            if cancel {
                let error = rl.wait_for_overview().unwrap_err();
                assert!(error.contains("cancelled"), "{error}");
            } else {
                rl.wait_for_overview().unwrap();
            }
            s.notice_landed_rasters();
            s.notice_landed_rasters();
            let replaced = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedGeoreference)).count();
            assert_eq!(replaced, 1, "cancelled {cancel}: {:?}", s.notices_since(mark));
            let scaled = s.notices_since(mark).iter().filter(|n| n.text.contains("band 1 scaled by 2")).count();
            assert_eq!(scaled, 1, "cancelled {cancel}: {:?}", s.notices_since(mark));
            s.run("edit.undo", &Value::Null).unwrap();
        }
        cog::forget_local_file(name);
        std::fs::remove_file(&sidecar).unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn adding_pam_geotiff_twice_shares_a_snapshot_until_the_sidecar_changes() {
        use crate::render::rustgis_tiles::cog;

        let path = std::env::temp_dir().join(format!("rustgis-admission-pam-{}.tif", std::process::id()));
        let name = path.to_str().unwrap();
        let sidecar = raster::pam::sidecar_paths(&path).remove(0);
        std::fs::write(&path, raster::cog::example(32, 16)).unwrap();
        let write_pam = |band| {
            std::fs::write(&sidecar, format!(
                r#"<PAMDataset><PAMRasterBand band="1"><Description>{band}</Description><NoDataValue>0</NoDataValue></PAMRasterBand></PAMDataset>"#,
            )).unwrap();
        };
        write_pam("Height");
        let mut session = Session::new(crate::Project::default());
        HELD_WHOLE.with(|limit| {
            let before = limit.replace(Some(1));
            let params = json!({"path": name});
            let mut add = || session.run("layer.addData", &params).unwrap()["layer"].as_u64().unwrap() as u32;
            let (first, second) = (add(), add());
            for id in [first, second] {
                let layer = session.map().layer(id).unwrap().raster.as_ref().unwrap();
                assert!(layer.reads_in_place());
                assert_eq!(layer.preview_ok("test fixture").unwrap().bands[0].name, "Height");
            }
            let pending = read_raster_as(name, None, false, true, None).unwrap();
            let RasterAdmission::Tiled(pending_header) = &pending.admission else { panic!("expected the in-place header") };
            let kept = cog::info_landed(name).unwrap();
            assert!(Arc::ptr_eq(pending_header, &kept), "adding a second layer must retain the shared header");
            write_pam("Revised elevation");
            let next = read_raster_as(name, None, false, true, None).unwrap();
            assert_eq!(next.raster.bands[0].name, "Revised elevation");
            assert!(kept.version().check().is_err());
            assert!(add_path_read(&mut session, name, None, (None, false, None), None, Ok(pending), true, true).is_err());
            assert_eq!(session.map().layers.len(), 2, "a stale read-ahead result must not add a layer");
            add_path_read(&mut session, name, None, (None, false, None), None, Ok(next), true, true).unwrap();
            assert_eq!(session.map().layers.len(), 3);
            let reopened = session.map_mut().layer_mut(first).unwrap().raster.as_mut().unwrap();
            reopened.reload().unwrap();
            assert!(reopened.reads_in_place());
            assert_eq!(reopened.preview_ok("test fixture").unwrap().bands[0].name, "Revised elevation");
            let other = session.map().layer(second).unwrap().raster.as_ref().unwrap();
            assert_eq!(other.preview_ok("test fixture").unwrap().bands[0].name, "Height");
            limit.set(before);
        });
        cog::forget_local_file(name);
        std::fs::remove_file(&sidecar).unwrap();
        std::fs::remove_file(&path).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_failed_raster_fallback_keeps_the_in_place_overview_error() {
        use crate::render::rustgis_tiles::cog;
        let path = std::env::temp_dir().join(format!("rustgis-unreadable-tile-{}.tif", std::process::id()));
        let mut bytes = raster::cog::example(16, 16);
        let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let count = usize::from(u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()));
        // Keep the layout readable but put its only tile beyond the end of the file.
        let end = (bytes.len() as u32).to_le_bytes();
        let entries = bytes[ifd + 2..ifd + 2 + 12 * count].as_chunks_mut::<12>().0;
        let tile = entries.iter_mut().find(|tag| u16::from_le_bytes(tag[..2].try_into().unwrap()) == 324).unwrap();
        tile[8..12].copy_from_slice(&end);
        std::fs::write(&path, bytes).unwrap();
        let whole_file = raster::read_path_with(&path, None, None).unwrap_err().to_string();
        let name = path.to_str().unwrap();
        let result = HELD_WHOLE.with(|limit| {
            let before = limit.replace(Some(1));
            let read = read_raster_as(name, None, false, false, None);
            limit.set(before);
            read
        });
        cog::forget_local_file(name);
        std::fs::remove_file(path).unwrap();
        let error = result.err().unwrap();
        assert!(error.contains(&whole_file), "{error}");
        assert!(error.contains("an overview chunk is outside the file"), "{error}");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_held_overview_has_one_coded_notice_with_or_without_an_admission_reason() {
        use rustgis_data::loss::LossCode;
        let mut raster = Raster::new(
            "height",
            2,
            2,
            vec![vec![15.0; 4]],
            raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.5, pixel_height: -0.5 },
            raster::Crs::LonLat,
            None,
            raster::ColorHint::Gray,
            "UInt8",
        )
        .unwrap();
        raster.overview = Some((8, 8));
        for reason in [None, Some(AdmissionRefusal::WorldFile.message())] {
            let mut session = Session::new(crate::Project::default());
            let mark = session.notice_mark();
            let has_reason = reason.is_some();
            let read = ReadRaster { raster: raster.clone(), admission: RasterAdmission::Held(reason) };
            let result = add_path_read(&mut session, "height.tif", None, (None, false, None), None, Ok(read), false, true).unwrap();
            let notices = session.notices_since(mark);
            assert_eq!(notices.len(), 1, "{notices:?}");
            let notice = &notices[0];
            assert_eq!(notice.loss(), Some(LossCode::ApproximatedOverview));
            assert!(notice.text.contains("2 × 2 overview of the 8 × 8 raster"), "{}", notice.text);
            assert_eq!(result.get("inPlaceReason").is_some(), has_reason);
            if has_reason {
                let reason = result["inPlaceReason"].as_str().unwrap();
                assert!(reason.contains("world file") && notice.text.contains(reason));
            }
        }
    }

    /// A band rounded as it was read and again as it was scaled (marked, with no count) is said
    /// with `changed.rounded`, as a counted band is; a band with neither says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_band_rounded_with_no_count_is_said() {
        use rustgis_data::loss::LossCode;
        let raster = Raster::new(
            "aeti",
            2,
            1,
            vec![vec![5_033_165.0, 1.0]],
            raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.5, pixel_height: -0.5 },
            raster::Crs::LonLat,
            None,
            raster::ColorHint::Gray,
            "UInt32",
        )
        .unwrap();
        for marked in [true, false] {
            let mut raster = raster.clone();
            raster.rounded_some = if marked { vec![true] } else { Vec::new() };
            let mut session = Session::new(crate::Project::default());
            let mark = session.notice_mark();
            let read = ReadRaster { raster, admission: RasterAdmission::Held(None) };
            add_path_read(&mut session, "aeti.tif", None, (None, false, None), None, Ok(read), false, true).unwrap();
            let rounded: Vec<_> = session.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ChangedRounded)).collect();
            assert_eq!(rounded.len(), usize::from(marked), "{rounded:?}");
            assert!(rounded.iter().all(|n| n.text.contains("some values of band(s) 1 rounded")), "{rounded:?}");
        }
    }

    /// Identify gives each band's value in full, whatever its size (#2761).
    #[test]
    fn identify_gives_pixel_values_in_full() {
        let values = [10_602.0, 65_535.0, 1_234_567.0, 0.1, 273.153, -0.004, 0.0, 1e-30, -3.4e38, 1e-5, 1e-6, 1e16];
        let r = rustgis_data::raster::Raster::new(
            "dn",
            1,
            1,
            values.iter().map(|v| vec![*v]).collect(),
            rustgis_data::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 1.0, pixel_height: -1.0 },
            rustgis_data::raster::Crs::LonLat,
            None,
            rustgis_data::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_raster("dn", RasterLayer::from_path(r, "dn.tif"));
        let v = identify(&s, 10.5, 45.5).unwrap();
        let got: Vec<&str> = (1..=values.len()).map(|b| v["attributes"][format!("Band {b}")].as_str().unwrap()).collect();
        assert_eq!(got, ["10602", "65535", "1234567", "0.1", "273.153", "-0.004", "0", "1e-30", "-3.4e38", "0.00001", "1e-6", "1e16"]);
    }

    /// The last padded quartet must count only the bytes it will decode into.
    #[test]
    fn add_data_bytes_accepts_padded_files_at_the_exact_limit() {
        use base64::{Engine, engine::general_purpose::STANDARD};
        const CSV: &[u8] = b"X,Y\n1,2\n";
        fn check<const LIMIT: usize>(bytes: &[u8]) {
            let mut session = Session::new(crate::Project::default());
            let params = |bytes: &[u8]| json!({"fileName": "points.csv", "data": STANDARD.encode(bytes)});
            add_bytes::<LIMIT>(&mut session, &params(bytes)).unwrap();
            let larger = [bytes, b" "].concat();
            let error = add_bytes::<LIMIT>(&mut session, &params(&larger)).unwrap_err();
            assert!(error.contains("is too large to open"), "{error}");
        }
        check::<{ CSV.len() }>(CSV);
        check::<{ CSV.len() - 1 }>(&CSV[..CSV.len() - 1]);
    }

    /// Exercise upload refusals with a reduced cap across formats with different recovery advice.
    #[test]
    fn oversized_add_data_bytes_reports_limit_and_advice() {
        const LIMIT: usize = 1 << 20;
        let mut session = Session::new(crate::Project::default());
        let data = "YWJj".repeat(LIMIT / 3 + 1);
        let split = "Split the data into smaller files and import each one separately.";
        for (name, advice) in [
            ("permits.csv", split),
            ("imagery.tif", split),
            ("permits.gpkg", split),
            (
                "permits.geojson",
                "Split it into smaller files, or convert vector data to FlatGeobuf or GeoPackage and open it on the desktop.",
            ),
        ] {
            let error = add_bytes::<LIMIT>(&mut session, &json!({"fileName": name, "data": &data})).unwrap_err();
            let size = rustgis_data::io::file_too_large(name, 3 * (LIMIT as u64 / 3 + 1), LIMIT as u64);
            assert_eq!(error, size);
            assert!(size.ends_with(advice), "{size}");
        }
        assert!(session.map().layers.is_empty());
    }

    /// Rasters that leave out the same thing are said together; when their numbers differ, each
    /// is said with its own (a few) or the range is said for each of them (many), never a sum.
    #[test]
    fn losses_are_said_by_kind_and_per_raster_when_they_differ() {
        let said = |losses: &[(&str, &str)]| {
            let mut s = Session::new(crate::Project::default());
            let mark = s.notice_mark();
            say_losses(&mut s, losses.iter().map(|(n, l)| (n.to_string(), rustgis_data::loss::Note::plain(*l))).collect());
            s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
        };
        let cut = |n: u32| format!("{n} band or class name(s) cut to 256 characters");
        let (one, two, three) = (cut(1), cut(2), cut(3));
        assert_eq!(said(&[("a", &two), ("b", &two)]), [format!("2 rasters (a, b): {two}")]);
        assert_eq!(said(&[("a", &one), ("b", &three)]), [format!("a: {one}"), format!("b: {three}")]);
        assert_eq!(
            said(&[("a", &one), ("b", &three), ("c", &two), ("d", &one)]),
            ["4 rasters (a, b, c, …), each: 1–3 band or class name(s) cut to 256 characters"]
        );
        // The same words with a code and without are two kinds, each said with its own.
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let coded = rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::ChangedCut, two.clone());
        say_losses(
            &mut s,
            vec![("a".into(), coded.clone()), ("b".into(), coded), ("c".into(), rustgis_data::loss::Note::plain(two.clone()))],
        );
        let got: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(
            got,
            [(format!("2 rasters (a, b): {two}"), Some(rustgis_data::loss::LossCode::ChangedCut)), (format!("c: {two}"), None)]
        );
    }

    /// `"ctl"` refuses GDAL raster extensions such as `.nc` and `.hdf`, and an Arc/Info grid's
    /// `.adf` files, on every target (desktop and wasm alike), while still accepting `.bin`, `.dat`
    /// and `.grd`.
    #[test]
    fn grads_ctl_refuses_gdal_raster_names_on_all_targets() {
        let p = json!({"ctl": "XDEF 1 LINEAR 0 1\n"});
        for name in [
            "rain.nc",
            "rain.nc4",
            "rain.hdf",
            "rain.h5",
            "scene.img",
            "tile.jp2",
            "rain.json",
            "model.city.json",
            "rain/hdr.adf",
            "rain/w001001.adf",
        ] {
            let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap();
            assert_eq!(grads_ctl(&p, name).unwrap_err(), format!("{GRADS_CTL_READS}, and this names a .{ext} file: leave out \"ctl\""));
        }
        for name in ["rain.bin", "rain.dat", "rain.grd"] {
            assert_eq!(grads_ctl(&p, name).unwrap(), Some("XDEF 1 LINEAR 0 1\n"));
        }
    }
}
