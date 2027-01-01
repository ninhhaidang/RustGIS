//! `map.suggestScaleRanges` and `map.setScaleRanges` (#6287): the scale each layer stops being
//! readable at, worked out from its features, and the ranges of many layers set in one Undo step.
//!
//! The suggestion reads only the data, so it works for any layer name and language. It measures a
//! typical feature's size and how close together the features are where most of them lie, and
//! gives the smallest scale of [`LADDER`] at which a screen of them can still be read: polygons at
//! least [`READABLE_PX`] across, lines and points covering no more of the screen than
//! [`MOST_LINE_COVER`] and [`MOST_POINT_COVER`]. A layer that can still be read with the whole map
//! in the window needs no range.
//!
//! The work grows with the layers, so the app does it on a thread with progress and Cancel, as
//! `labels.report` does; a script or the command line does it where the command runs.

use std::collections::{HashMap, HashSet};

use rustgis_data::{Dataset, Geometry, GeometryType, progress};
use rustgis_geom::{Coord, Extent, PIXEL_M};
use rustgis_map::{Layer, Map};
use serde_json::{Value, json};

use super::label_report::named;
use crate::{CmdResult, CommandSpec as C, Session};

/// The key the answer prepared on a thread is taken by.
const KEY: &str = "map.suggestScaleRanges";

/// The scales suggested, a layer drawing from the last one at which it can be read.
const LADDER: [f64; 16] = [1e3, 2.5e3, 5e3, 1e4, 2.5e4, 5e4, 1e5, 2.5e5, 5e5, 1e6, 2.5e6, 5e6, 1e7, 2.5e7, 5e7, 1e8];

/// The window the features are counted in, in pixels.
const WINDOW: (f64, f64) = (1280.0, 800.0);

/// Fewer features than this in the window aren't a crowd, however small they are.
const CROWD: f64 = 300.0;

/// How many pixels across a typical polygon has to be.
const READABLE_PX: f64 = 2.0;

/// The most of the window that lines one pixel wide, and points [`POINT_PX`] wide, may cover.
const MOST_LINE_COVER: f64 = 0.2;
const MOST_POINT_COVER: f64 = 0.25;
const POINT_PX: f64 = 6.0;

/// The most features measured in a layer. One with more is measured by every nth of them. Fewer in
/// the tests, which would be slow with more.
const MOST_MEASURED: usize = if cfg!(test) { 50_000 } else { 200_000 };

/// The most places kept to measure the crowding from, for features of many points: past it, they are
/// every other place, then every fourth ([`Places`]). Even, and fewer in the tests, which would be
/// slow with more.
const MOST_PLACES: usize = if cfg!(test) { 20_000 } else { 2_000_000 };

/// Features to a cell of the grid the crowding is measured on, on average.
const PER_CELL: f64 = 32.0;

/// The most pieces one straight segment of a line is counted in.
const MOST_PIECES: f64 = 1000.0;

/// The most cells the crowding is measured in.
const MOST_CELLS: usize = if cfg!(test) { 2_000 } else { 1_000_000 };

/// The most ranges [`set`] takes.
const MOST_RANGES: usize = 10_000;

/// How many places or pieces are counted between two looks at Cancel: one feature can have millions.
const LOOK_EVERY: usize = 4096;

/// Why a layer whose features draw nothing that can be measured has no suggestion.
const NO_SIZE: &str = "its features have no length or size to measure";

/// Metres in a degree of latitude.
const DEGREE_M: f64 = 111_195.0;

pub(super) fn commands() -> Vec<C> {
    vec![
        C::new("map.suggestScaleRanges", "Suggest Visibility Ranges", "Style › Visibility Range", suggest)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Suggest Visibility Ranges", true, prepare)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .view()
            .params(
                r#"{"layers"?: name|id|[names or ids] (none: every layer), "replace"?: bool (also suggest for layers that have a range; false)} → {layers: [{"layer", "layerId", "min": scale (its range now: out beyond) | null, "max": scale (in beyond) | null, "status": "suggested" | "kept" (it has a range) | "always" (no scale of the map is too small for it: it can be read there, or has too few features to crowd the window) | "unknown" (it can't be measured), "suggested": scale to draw it from (as "min" in map.setScaleRanges) | null, "reason": text, "features": how many it has | null, "measured": how many the suggestion was worked out from}]}, in the layers' order; it changes nothing: apply the ones you want with map.setScaleRanges. The scale comes from the size of a typical feature and how many share a screen where they are densest, not from the layer's name or symbols. A layer read in place is measured from the features read for the view"#,
            ),
        C::new("map.setScaleRanges", "Set Visibility Ranges", "Style › Visibility Range", set)
            .inputs(set_inputs)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .params(
                r#"{"ranges": [{"layer": name|id, "min"?: scale (out beyond) | null (no limit), "max"?: scale (in beyond) | null}] (1 to 10000 layers, each once; a bound left out stays as it is, where layer.scaleRange clears it)} → {changed: layers whose range is another now}; all in one undo step, and none when one of them can't be set"#,
            ),
    ]
}

/// What the answer is made from, taken where the command is asked.
struct Job {
    /// Every layer of the map, as the scale the whole of it is seen at counts, and the ones asked for.
    layers: Vec<Layer>,
    ids: Option<HashSet<u32>>,
    replace: bool,
    /// How long a metre of the Earth is on the map's planet.
    unit: f64,
}

impl Job {
    fn of(s: &Session, p: &Value) -> Result<Job, String> {
        let replace = match p.get("replace") {
            None | Some(Value::Null) => false,
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err("replace must be true or false".into()),
        };
        let map = s.map();
        let ids = match p.get("layers") {
            None | Some(Value::Null) => None,
            Some(given) => Some(named(map, given)?.into_iter().collect()),
        };
        let unit = map.body().length(1.0);
        Ok(Job { layers: map.detached().layers, ids, replace, unit })
    }

    /// The scale the whole map is seen at in [`WINDOW`]: a layer readable there needs no range. It may
    /// read every feature, so it is worked out with the answer, not where the command is asked.
    fn whole(&self) -> Result<Whole, String> {
        let (mut all, mut partly) = (Extent::EMPTY, 0);
        for l in &self.layers {
            progress::check().map_err(|e| e.to_string())?;
            // One not found yet is a look at every row, which Cancel stops too. An image and most
            // sources know theirs.
            let known = l.is_raster() || l.source.as_ref().and_then(|s| s.info()).is_some_and(|i| !i.extent.is_empty());
            let e = if known { l.extent() } else { l.dataset.lonlat_extent_checked().map_err(|e| e.to_string())? };
            // Of one read in place that doesn't, only what was read for the view is here.
            partly += usize::from(!known && l.is_streamed());
            if !e.is_empty() {
                all = all.union(&e);
            }
        }
        Ok(Whole { scale: whole_scale(&all) * self.unit, partly })
    }
}

/// The whole map, as [`Job::whole`] finds it.
struct Whole {
    scale: f64,
    /// How many layers read in place reach further than is known.
    partly: usize,
}

/// The scale an extent in longitude/latitude fits [`WINDOW`] at.
fn whole_scale(e: &Extent) -> f64 {
    if e.is_empty() {
        return 0.0;
    }
    let c = e.center();
    let width = e.width() * DEGREE_M * c.y.to_radians().cos().abs();
    let height = e.height() * DEGREE_M;
    (width / WINDOW.0).max(height / WINDOW.1) / PIXEL_M
}

fn prepare(s: &mut Session, p: &Value, _: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let job = Job::of(s, p)?;
    let work = super::reads::ahead("Suggest Visibility Ranges", KEY.into(), move || answer(&job));
    Ok(super::reads::Preparation { work: Some(work), ..Default::default() })
}

fn suggest(s: &mut Session, p: &Value) -> CmdResult {
    match super::reads::take::<CmdResult>(s, KEY) {
        Some(done) => done,
        // A script or the command line measures the layers here.
        None => answer(&Job::of(s, p)?),
    }
}

fn answer(job: &Job) -> CmdResult {
    let mut rows = Vec::new();
    let asked = |l: &&Layer| job.ids.as_ref().is_none_or(|ids| ids.contains(&l.id));
    progress::begin(job.layers.iter().filter(asked).count());
    let whole = job.whole()?;
    for l in job.layers.iter().filter(asked) {
        let mut found = verdict(job, &whole, l)?;
        if found.status == "always" && (l.min_scale.is_some() || l.max_scale.is_some()) {
            found.reason.push_str("; it doesn't need the range it has: min and max set to null take that off");
        }
        rows.push(json!({
            "layer": l.name,
            "layerId": l.id,
            "min": l.min_scale,
            "max": l.max_scale,
            "status": found.status,
            "suggested": found.scale,
            "reason": found.reason,
            "features": if l.is_raster() { None } else { l.feature_count() },
            "measured": found.measured,
        }));
        progress::step(1).map_err(|e| e.to_string())?;
    }
    Ok(json!({"layers": rows}))
}

struct Verdict {
    status: &'static str,
    scale: Option<f64>,
    reason: String,
    measured: usize,
}

impl Verdict {
    fn without(status: &'static str, reason: impl Into<String>) -> Self {
        Verdict { status, scale: None, reason: reason.into(), measured: 0 }
    }
}

fn verdict(job: &Job, whole: &Whole, l: &Layer) -> Result<Verdict, String> {
    if (l.min_scale.is_some() || l.max_scale.is_some()) && !job.replace {
        return Ok(Verdict::without("kept", "it has a range already"));
    }
    if l.is_raster() {
        return Ok(Verdict::without("always", "an image is drawn at every scale"));
    }
    if l.heat_map().is_some() || l.bins_points() || l.clusters().is_some() {
        return Ok(Verdict::without("always", "its points are drawn together, not one by one"));
    }
    if l.dataset.geometry_type == GeometryType::None && !l.is_streamed() {
        return Ok(Verdict::without("unknown", "it is a table: it has nothing to draw"));
    }
    let drawn = l.query_rows_with_checked(&l.dataset, &rustgis_data::query::Env::default()).map_err(|e| e.to_string())?;
    let found = match measure(&l.dataset, drawn.as_deref(), job.unit)? {
        Ok(found) => found,
        Err(why) => return Ok(Verdict::without("unknown", why)),
    };
    if found.features == 0 {
        let why = match (l.is_streamed(), l.dataset.features.is_empty()) {
            (true, true) => "it is read in place and none of its features has been read: zoom to it first",
            (_, true) => "it has no features",
            _ => "none of its features that are drawn has a shape",
        };
        return Ok(Verdict::without("unknown", why));
    }
    let measured = found.measured;
    if measured == 0 {
        return Ok(Verdict::without("unknown", "none of its features has a place on the globe"));
    }
    let mut reason = String::new();
    // Every limit is one scale past which the layer can't be read, so the last scale of the
    // ladder before it is the one to draw it from.
    let total = found.marks.max(if l.is_streamed() { stated(l, found.features) } else { 0.0 });
    let mut notes = String::new();
    let (looked_at, all) = (found.looked_at, found.features);
    match (l.is_streamed(), found.every_feature) {
        (true, false) => {
            notes.push_str(&format!("; it is read in place, so only {looked_at} of the {all} features read for the view were measured"));
        }
        (true, true) => notes.push_str("; it is read in place, so only the features read for the view were measured"),
        (false, false) => notes.push_str(&format!("; measured from {looked_at} of its {all} features")),
        (false, true) => {}
    }
    let cells = thousands(MOST_CELLS as f64);
    // The cells see only what was measured, so these are parts of that and not of the whole layer.
    let sampled = |of_all: bool| if of_all { "" } else { "sampled " };
    if measured < looked_at {
        let (out, sampled) = (looked_at - measured, sampled(found.every_feature));
        notes.push_str(&format!("; {out} of the {looked_at} {sampled}features have no place on the globe and were not counted"));
    }
    if found.no_place > 0 {
        let (out, sampled) = (found.no_place, sampled(found.every_feature));
        notes.push_str(&format!("; {out} {sampled}points of features have a coordinate that is not a number and were not counted"));
    }
    if found.no_length > 0 {
        let (out, sampled) = (found.no_length, sampled(found.every_feature));
        notes.push_str(&format!("; {out} {sampled}line segments have a coordinate that is not a number and were not counted"));
    }
    if let Some((kept, of)) = found.thinned {
        let sampled = sampled(found.every_feature);
        notes.push_str(&format!("; its crowding was measured from {kept} of the {of} {sampled}places"));
    }
    if found.places_out > 0 {
        notes.push_str(&format!(
            "; {} of the {} {}places were not counted, as they are in more than {cells} cells",
            found.places_out,
            found.places,
            sampled(found.every_feature && found.thinned.is_none())
        ));
    }
    if found.length_out > 0.0 {
        let (out, all) = (metres(found.length_out), metres(found.length));
        let sampled = sampled(found.every_feature);
        notes.push_str(&format!("; {out} of the {all} of {sampled}line was not counted, as it runs through more than {cells} cells"));
    }
    if found.coarse > 0 {
        notes.push_str(&format!(
            "; {} of the {} {}line segments were counted in {} pieces longer than a cell",
            found.coarse,
            found.segments,
            sampled(found.every_feature),
            thousands(MOST_PIECES)
        ));
    }
    if found.marks == 0.0 {
        return Ok(Verdict { measured, ..Verdict::without("unknown", format!("{NO_SIZE}{notes}")) });
    }
    if found.one_place && total > CROWD {
        let reason = format!("most of its features lie at one place: no scale tells them apart{notes}");
        return Ok(Verdict { measured, ..Verdict::without("unknown", reason) });
    }
    let (status, scale) = match found.limit(total) {
        // Polygons of no size, say, at more than one place.
        None if total > CROWD => {
            reason.push_str(NO_SIZE);
            ("unknown", None)
        }
        Some(limit) if limit.scale < whole.scale => {
            let scale = LADDER.iter().rev().find(|s| **s <= limit.scale).copied();
            reason.push_str(&limit.reason);
            if scale.is_none() {
                reason.push_str(&format!(", and 1:{} is the closest scale suggested", thousands(LADDER[0])));
                ("unknown", None)
            } else if let Some(max) = l.max_scale.filter(|max| scale.is_some_and(|scale| *max >= scale)) {
                reason.push_str(&format!(", but it isn't drawn when zoomed in past 1:{} (in beyond)", thousands(max)));
                ("unknown", None)
            } else {
                ("suggested", scale)
            }
        }
        _ => {
            reason.push_str(if total <= CROWD {
                "there are too few features to crowd the window with the whole map in it"
            } else {
                "its features can be told apart with the whole map in the window"
            });
            if total > CROWD && whole.partly > 0 {
                let n = whole.partly;
                reason
                    .push_str(&format!("; how far {n} of the map's layers read in place reach isn't known, so the whole map may be wider"));
            }
            ("always", None)
        }
    };
    reason.push_str(&notes);
    Ok(Verdict { status, scale, reason, measured })
}

/// How many features a layer read in place draws in all: what its source says it has, less the
/// part of the features read so far that has no shape, as `kept` of them have one. None are counted
/// on with a definition query: the source may have applied it before it read them, and its own
/// count is without it.
fn stated(l: &Layer, kept: usize) -> f64 {
    if l.definition_query.as_deref().is_some_and(|q| !q.trim().is_empty()) {
        return 0.0;
    }
    let read = l.dataset.features.len().max(1);
    l.feature_count().unwrap_or(0) as f64 * kept as f64 / read as f64
}

/// A scale past which a layer can't be read, and why.
struct Limit {
    scale: f64,
    reason: String,
}

/// What was measured of a layer's features.
#[derive(Default)]
struct Measured {
    /// How many are drawn and have a shape, and how many of those were measured.
    features: usize,
    measured: usize,
    /// How many of them were gone over, with those that turned out to have no place on the globe.
    looked_at: usize,
    /// Whether that is all of them, not every second, third and so on.
    every_feature: bool,
    /// Points of multipoints, and line segments, left out as a coordinate isn't a number.
    no_place: usize,
    no_length: usize,
    /// How many places they are drawn at: more than one for a feature of many points or lines, and
    /// none for a line of no length.
    marks: f64,
    /// How far across a typical polygon is (metres).
    size: Option<f64>,
    /// Features to a square metre where a typical one lies.
    density: f64,
    /// Metres of line to a square metre where a typical one lies.
    line_density: f64,
    points: bool,
    /// Whether most of them lie at one place, so that they have no density.
    one_place: bool,
    /// How many places the crowding was measured from, of how many, when not from all of them.
    thinned: Option<(usize, usize)>,
    /// How many places were counted by cell, and how many of them were not, as they lie in cells past
    /// [`MOST_CELLS`].
    places: usize,
    places_out: usize,
    /// The same for the lines: metres of them.
    length: f64,
    length_out: f64,
    /// How many straight segments the lines have, and how many are counted in [`MOST_PIECES`] pieces
    /// that are longer than a cell: all of their length, but in only some of the cells they cross.
    segments: usize,
    coarse: usize,
}

impl Measured {
    /// The nearest scale at which something of the layer can't be read any more. `total` is how
    /// many marks it draws in all: there are never more of them in the window.
    fn limit(&self, total: f64) -> Option<Limit> {
        if total <= CROWD || self.density <= 0.0 {
            return None;
        }
        // Metres to a pixel from which the window holds a crowd.
        let crowd = (CROWD / (self.density * WINDOW.0 * WINDOW.1)).sqrt();
        let mut limits: Vec<(f64, String)> = Vec::new();
        if let Some(size) = self.size {
            limits.push((size / READABLE_PX, format!("a typical one is {} across, which is under {READABLE_PX} pixels", metres(size))));
        }
        if self.line_density > 0.0 {
            limits.push((
                MOST_LINE_COVER / self.line_density,
                format!("its lines cover more than {:.0}% of the screen where they are close together", MOST_LINE_COVER * 100.0),
            ));
        }
        if self.points {
            limits.push((
                (MOST_POINT_COVER / self.density).sqrt() / POINT_PX,
                format!("its points cover more than {:.0}% of the screen where they are close together", MOST_POINT_COVER * 100.0),
            ));
        }
        limits
            .into_iter()
            .map(|(per_pixel, why)| (per_pixel.max(crowd) / PIXEL_M, why))
            .filter(|(scale, _)| scale.is_finite())
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(scale, why)| Limit { scale, reason: format!("past 1:{} {why}", thousands(scale)) })
    }
}

/// A length with two digits: `13 m`, `2.4 km`.
fn metres(m: f64) -> String {
    let rounded = |v: f64| {
        let digits = (1.0 - v.abs().max(f64::MIN_POSITIVE).log10().floor()).clamp(0.0, 3.0);
        let ten = 10f64.powf(digits);
        (v * ten).round() / ten
    };
    if m >= 1000.0 { format!("{} km", rounded(m / 1000.0)) } else { format!("{} m", rounded(m)) }
}

/// A scale's number to three digits, its thousands apart: `23,200`.
fn thousands(scale: f64) -> String {
    let step = 10f64.powf((scale.max(1.0).log10().floor() - 2.0).max(0.0));
    let digits = format!("{:.0}", (scale / step).round() * step);
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

/// A plane in metres that keeps areas, so features can be counted by the square metre. It is cut on
/// the far side of the Earth from the layer, so one on both sides of ±180° stays in one piece.
struct Plane {
    middle: f64,
    unit: f64,
}

impl Plane {
    /// The plane for `places` (longitude/latitude), around the middle of them.
    fn around(places: &[Coord], unit: f64) -> Self {
        let (east, north) = places.iter().fold((0.0, 0.0), |(e, n), c| {
            let (sin, cos) = c.x.to_radians().sin_cos();
            (e + sin, n + cos)
        });
        Plane { middle: f64::atan2(east, north).to_degrees(), unit }
    }

    fn at(&self, c: Coord) -> (f64, f64) {
        self.place(short_way(c.x - self.middle), c.y)
    }

    /// The two ends of a straight segment, which goes the short way round.
    fn segment(&self, a: Coord, b: Coord) -> [(f64, f64); 2] {
        let from = short_way(a.x - self.middle);
        [self.place(from, a.y), self.place(from + short_way(b.x - a.x), b.y)]
    }

    fn place(&self, east: f64, y: f64) -> (f64, f64) {
        (east * DEGREE_M * self.unit * y.to_radians().cos(), y * DEGREE_M * self.unit)
    }
}

/// A difference in longitude, taken the short way round: -180 to 180.
fn short_way(degrees: f64) -> f64 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

/// Stops on Cancel, after `n` things were counted.
fn look(n: usize) -> Result<(), String> {
    if n.is_multiple_of(LOOK_EVERY) { progress::check().map_err(|e| e.to_string()) } else { Ok(()) }
}

/// The places features are drawn at (longitude/latitude), at most [`MOST_PLACES`] of them: every
/// `every`th of all that were added, so what is kept is spread over the layer as all of it is.
struct Places {
    kept: Vec<Coord>,
    every: usize,
    all: usize,
    /// How many more were given with a coordinate that isn't a number.
    bad: usize,
}

impl Places {
    fn add(&mut self, c: Coord) -> Result<(), String> {
        look(self.all + self.bad)?;
        if !(c.x.is_finite() && c.y.is_finite()) {
            self.bad += 1;
            return Ok(());
        }
        if self.all.is_multiple_of(self.every) {
            if self.kept.len() == MOST_PLACES {
                let mut nth = 0usize;
                self.kept.retain(|_| {
                    nth += 1;
                    !nth.is_multiple_of(2)
                });
                self.every *= 2;
            }
            self.kept.push(c);
        }
        self.all += 1;
        Ok(())
    }
}

/// The rows measured of a layer: every `step`th of those `drawn` keeps that have a shape.
struct Sample<'a> {
    ds: &'a Dataset,
    drawn: Option<&'a [bool]>,
    to: rustgis_data::raster::Reprojection,
    step: usize,
}

impl Sample<'_> {
    /// How many rows are drawn and have a shape.
    fn count(&self) -> Result<usize, String> {
        let mut n = 0;
        for (row, f) in self.ds.features.rows().enumerate() {
            if row.is_multiple_of(4096) {
                progress::check().map_err(|e| e.to_string())?;
            }
            n += usize::from(self.keeps(row) && f.has_geometry());
        }
        Ok(n)
    }

    fn keeps(&self, row: usize) -> bool {
        self.drawn.is_none_or(|d| d.get(row).copied().unwrap_or(false))
    }

    /// Gives each shape measured, in longitude/latitude, with its extent. One that has no place
    /// there is left out.
    fn each(&self, mut take: impl FnMut(&Geometry, Extent) -> Result<(), String>) -> Result<(), String> {
        let mut nth = 0usize;
        for (row, f) in self.ds.features.rows().enumerate() {
            if row.is_multiple_of(256) {
                progress::check().map_err(|e| e.to_string())?;
            }
            if !self.keeps(row) || !f.has_geometry() {
                continue;
            }
            nth += 1;
            if !(nth - 1).is_multiple_of(self.step) {
                continue;
            }
            let Some(g) = f.geometry().and_then(|g| Dataset::converted_row_to_lonlat(&self.to, g)) else { continue };
            let e = g.extent();
            let c = e.center();
            if !e.is_empty() && c.x.is_finite() && c.y.is_finite() {
                take(&g, e)?;
            }
        }
        Ok(())
    }
}

/// The middle of a box, and whether it is one on both sides of ±180°, as one wider than half the
/// Earth is.
fn middle(e: &Extent) -> (Coord, bool) {
    let c = e.center();
    if e.width() > 180.0 { (Coord::new(c.x + 180.0, c.y), true) } else { (c, false) }
}

/// Measures the features `drawn` keeps. The inner error says why the layer can't be measured.
///
/// It is quick on one thread, as it looks at no more than [`MOST_MEASURED`] of them. It keeps a
/// place and a size of each and a number to a cell, never a copy of a shape.
fn measure(ds: &Dataset, drawn: Option<&[bool]>, unit: f64) -> Result<Result<Measured, String>, String> {
    let to = match ds.lonlat_conversion() {
        Ok(to) => to,
        Err(why) => return Ok(Err(why)),
    };
    let mut sample = Sample { ds, drawn, to, step: 1 };
    let mut found = Measured { features: sample.count()?, ..Default::default() };
    sample.step = found.features.div_ceil(MOST_MEASURED).max(1);
    found.every_feature = sample.step == 1;
    found.looked_at = found.features.div_ceil(sample.step);
    let mut sizes: Vec<f64> = Vec::new();
    let mut places = Places { kept: Vec::new(), every: 1, all: 0, bad: 0 };
    let (mut points, mut lines) = (0usize, 0usize);
    sample.each(|g, e| {
        found.measured += 1;
        let (c, over) = middle(&e);
        match g {
            Geometry::MultiPoint(many) => many.iter().try_for_each(|p| places.add(*p))?,
            // Streets are as dense in one feature as in one each. A part that goes nowhere isn't one.
            Geometry::Line(parts) => {
                parts.iter().filter(|part| part.windows(2).any(|ends| ends.first() != ends.last())).try_for_each(|part| {
                    let mut e = Extent::EMPTY;
                    part.iter().for_each(|c| e.expand(*c));
                    if e.is_empty() { Ok(()) } else { places.add(middle(&e).0) }
                })?
            }
            _ => places.add(c)?,
        }
        match g {
            Geometry::Point(_) | Geometry::MultiPoint(_) => points += 1,
            Geometry::Line(_) => lines += 1,
            Geometry::Polygon(_) => {
                let width = if over { 360.0 - e.width() } else { e.width() };
                sizes.push((width * c.y.to_radians().cos()).max(e.height()) * DEGREE_M * unit);
            }
        }
        Ok(())
    })?;
    found.marks = places.all as f64 * sample.step as f64;
    found.no_place = places.bad;
    found.thinned = (places.every > 1).then_some((places.kept.len(), places.all));
    found.points = points * 2 > found.measured;
    if !sizes.is_empty() {
        let middle = sizes.len() / 2;
        found.size = Some(*sizes.select_nth_unstable_by(middle, f64::total_cmp).1).filter(|s| *s > 0.0);
    }
    let plane = Plane::around(&places.kept, unit);
    let every = places.every;
    let on_plane: Vec<(f64, f64)> = places.kept.into_iter().map(|c| plane.at(c)).collect();
    let Some(side) = cell_side(&on_plane) else {
        found.one_place = true;
        return Ok(Ok(found));
    };
    let share = sample.step as f64;
    let mut cells = Cells::new(side);
    on_plane.iter().try_for_each(|p| cells.add(*p, 1.0))?;
    // Each weighs 1.
    (found.places, found.places_out) = (on_plane.len(), cells.over as usize);
    found.density = cells.typical() * share * every as f64;
    if lines > 0 {
        let mut cells = Cells::new(side);
        sample.each(|g, _| {
            let Geometry::Line(parts) = g else { return Ok(()) };
            for pair in parts.iter().flat_map(|p| p.windows(2)) {
                let [a, b] = pair else { continue };
                let across = short_way(b.x - a.x) * ((a.y + b.y) / 2.0).to_radians().cos();
                let length = across.hypot(b.y - a.y) * DEGREE_M * unit;
                if length.is_finite() {
                    let [from, to] = plane.segment(*a, *b);
                    found.segments += 1;
                    found.length += length;
                    found.coarse += usize::from(cells.add_segment(from, to, length)?);
                } else {
                    found.no_length += 1;
                }
            }
            Ok(())
        })?;
        found.length_out = cells.over;
        found.line_density = cells.typical() * share;
    }
    Ok(Ok(found))
}

/// The side of the cells to count `places` in, so that one holds [`PER_CELL`] of them on average
/// over the ground most of them are on: a few far away don't make the cells larger. `None` when
/// most of them are at one place.
fn cell_side(places: &[(f64, f64)]) -> Option<f64> {
    let span = |of: fn(&(f64, f64)) -> f64| {
        let mut along: Vec<f64> = places.iter().map(of).collect();
        let last = along.len().checked_sub(1)?;
        let mut at = |share: f64| *along.select_nth_unstable_by((last as f64 * share) as usize, f64::total_cmp).1;
        let (low, high) = (at(0.02), at(0.98));
        Some(high - low)
    };
    let (width, height) = (span(|p| p.0)?, span(|p| p.1)?);
    let longest = width.max(height);
    // Features along one straight line are on a strip, not on no ground at all.
    let area = width.max(longest / 100.0) * height.max(longest / 100.0);
    let side = (area * PER_CELL / places.len() as f64).sqrt();
    (side.is_finite() && side > 0.0).then_some(side)
}

/// How much of a layer lies in each cell of a grid.
struct Cells {
    side: f64,
    held: HashMap<(i64, i64), f64>,
    /// What lies in cells past [`MOST_CELLS`].
    over: f64,
    /// How many times something was added.
    added: usize,
}

impl Cells {
    fn new(side: f64) -> Self {
        Cells { side, held: HashMap::new(), over: 0.0, added: 0 }
    }

    fn add(&mut self, (x, y): (f64, f64), weight: f64) -> Result<(), String> {
        look(self.added)?;
        self.added += 1;
        let at = ((x / self.side).floor() as i64, (y / self.side).floor() as i64);
        // Past the limit only cells already known fill up.
        if self.held.len() < MOST_CELLS || self.held.contains_key(&at) {
            *self.held.entry(at).or_default() += weight;
        } else {
            self.over += weight;
        }
        Ok(())
    }

    /// Adds a straight segment in pieces, each at its middle: no longer than a cell, or in
    /// [`MOST_PIECES`] longer ones, and then it returns true. All of its length is counted either way.
    fn add_segment(&mut self, a: (f64, f64), b: (f64, f64), length: f64) -> Result<bool, String> {
        let cells = (length / self.side).ceil();
        let n = cells.clamp(1.0, MOST_PIECES);
        for i in 0..n as usize {
            let t = (i as f64 + 0.5) / n;
            self.add((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), length / n)?;
        }
        Ok(cells > MOST_PIECES)
    }

    /// How much there is to a square metre in the cell where the middle of it lies, going from the
    /// fullest cell down: what a reader sees where the layer is, not over its empty corners.
    fn typical(self) -> f64 {
        let mut weights: Vec<f64> = self.held.into_values().collect();
        weights.sort_unstable_by(|a, b| b.total_cmp(a));
        let half = weights.iter().sum::<f64>() / 2.0;
        let mut so_far = 0.0;
        let middle = weights.into_iter().find(|w| {
            so_far += w;
            so_far >= half
        });
        middle.unwrap_or(0.0) / (self.side * self.side)
    }
}

/// The ranges [`set`] is given.
fn given_ranges(p: &Value) -> Result<&Vec<Value>, String> {
    let ranges = p.get("ranges").and_then(Value::as_array).ok_or("ranges is a list of {\"layer\", \"min\"?, \"max\"?}")?;
    if ranges.is_empty() || ranges.len() > MOST_RANGES {
        return Err(format!("ranges names 1 to {MOST_RANGES} layers"));
    }
    Ok(ranges)
}

/// The layers of a map by name and id, for looking up thousands of them. It finds the same layer as
/// [`super::given_layer`], which reads the whole list for each.
struct Named<'a> {
    names: HashMap<String, &'a Layer>,
    ids: HashMap<u32, &'a Layer>,
}

impl<'a> Named<'a> {
    fn of(map: &'a Map) -> Self {
        let mut found = Named { names: HashMap::new(), ids: HashMap::new() };
        for l in &map.layers {
            // Of layers that share a name, the first one has it.
            found.names.entry(l.name.to_ascii_lowercase()).or_insert(l);
            found.ids.entry(l.id).or_insert(l);
        }
        found
    }

    /// The layer a range is for.
    fn ranged(&self, range: &Value) -> Result<&'a Layer, String> {
        use rustgis_data::error::ErrorCode::LayerNotFound;
        match range.get("layer") {
            Some(Value::Number(n)) => n
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .and_then(|id| self.ids.get(&id).copied())
                .ok_or_else(|| LayerNotFound.message(format!("no layer with id {n}"))),
            Some(Value::String(s)) => (self.names.get(&s.to_ascii_lowercase()).copied())
                .or_else(|| s.parse::<u32>().ok().and_then(|id| self.ids.get(&id).copied()))
                .ok_or_else(|| LayerNotFound.message(format!("no layer named '{s}'"))),
            _ => Err("each range names its layer by name or id (\"layer\")".into()),
        }
    }
}

/// Binds the layers named, so that an approved step sets no other layer of the same name. A name
/// that isn't there yet may be one an earlier step makes.
fn set_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let map = input.map();
    let named = Named::of(map);
    let (mut layers, mut later) = (Vec::new(), Vec::new());
    for r in given_ranges(p)? {
        match (named.ranged(r), r.get("layer")) {
            (Ok(l), _) => layers.push((map, l)),
            (Err(_), Some(Value::String(name))) => later.push(name.clone()),
            (Err(e), _) => return Err(e),
        }
    }
    let mut inputs = super::Inputs::layers(layers);
    inputs.future_layers = later;
    Ok(inputs)
}

fn set(s: &mut Session, p: &Value) -> CmdResult {
    let ranges = given_ranges(p)?;
    // Every range is looked at before the first is set.
    let mut wanted: HashMap<u32, (Option<f64>, Option<f64>)> = HashMap::new();
    let named = Named::of(s.map());
    for r in ranges {
        let l = named.ranged(r)?;
        let bound = |key: &str, now: Option<f64>| match r.get(key) {
            None => Ok(now),
            Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(Some)
                .ok_or_else(|| format!("{}: {key} is a scale greater than 0, or null for no limit", l.name)),
        };
        let (min, max) = (bound("min", l.min_scale)?, bound("max", l.max_scale)?);
        if let (Some(min), Some(max)) = (min, max)
            && max > min
        {
            return Err(format!("{}: it would never be drawn: in beyond (max, {max}) is further out than out beyond (min, {min})", l.name));
        }
        if wanted.insert(l.id, (min, max)).is_some() {
            return Err(format!("{}: named more than once", l.name));
        }
    }
    let mut changed = 0usize;
    for l in &mut s.map_mut().layers {
        let Some(range) = wanted.get(&l.id) else { continue };
        changed += usize::from((l.min_scale, l.max_scale) != *range);
        (l.min_scale, l.max_scale) = *range;
    }
    Ok(json!({"changed": changed}))
}
