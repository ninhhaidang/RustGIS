//! A raster's profile beside its map frame (#2863 part 2): its samples along a section line, read
//! at each one's point of the page line through the frame's projection, what keeps one from being
//! drawn, and the curve with its axes, lined up with the frame.

use rustgis_map::layout::{MAX_PROFILE_SAMPLES, Profile, ProfileSide};

use super::profile_fills::{self, Split};
use super::*;

/// What a profile reads along its section line ([`profile_samples`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileSamples {
    /// Its section runs over the ground (#5194): it lies along its own box, and `along` is set
    /// from that box ([`ProfileSamples::fitted`]).
    pub free: bool,
    /// Each sample's place along the frame's side, in the frame's points from its left (or top).
    pub along: Vec<f64>,
    /// Each sample's metres along the ground from the section line's start (its A end), on the
    /// WGS 84 ellipsoid, between one sample and the next.
    pub metres: Vec<f64>,
    /// The band's value at each sample; `None` where it has no data.
    pub values: Vec<Option<f64>>,
    /// About the section line's length in the raster's cells, when it is more than the samples read
    /// ([`MAX_PROFILE_SAMPLES`]).
    pub cells: Option<usize>,
    /// The parts its polygons fill under the curve (#5194), when it has `fills`.
    pub fills: Option<Split>,
    /// Why its box isn't as wide as its section at its frame's scale (#5194), when it is meant to
    /// be and an element can't.
    pub unscaled: Option<String>,
    /// Where its section's ticks (#5194) go on the curve: in points along the frame's side, as
    /// `along`, or for a section over the ground in metres from A until [`ProfileSamples::fitted`].
    /// As the frame's own marks are placed, whatever the raster's cells.
    pub ticks: Vec<f64>,
    /// How many of its section's ticks are past [`MAX_SECTION_TICKS`], left out.
    pub unticked: usize,
}

impl ProfileSamples {
    /// The samples laid along `length` points: a section over the ground's by their distance from
    /// A; the others are already where the map has them.
    pub(super) fn fitted(&self, length: f64) -> std::borrow::Cow<'_, ProfileSamples> {
        if !self.free {
            return std::borrow::Cow::Borrowed(self);
        }
        let total = self.metres.last().copied().filter(|t| *t > 0.0).unwrap_or(1.0);
        let along = self.metres.iter().map(|m| m / total * length).collect();
        let ticks = self.ticks.iter().map(|m| m / total * length).collect();
        std::borrow::Cow::Owned(ProfileSamples { along, ticks, ..self.clone() })
    }

    /// The least and most of the values read, if any.
    pub fn range(&self) -> Option<(f64, f64)> {
        let mut it = self.values.iter().flatten().copied();
        let first = it.next()?;
        Some(it.fold((first, first), |(lo, hi), v| (lo.min(v), hi.max(v))))
    }
}

/// How many points of the line a profile probes to measure its length in the raster's cells.
const CELL_PROBES: usize = 64;

/// A profile's frame, section line and raster in `layout` over `maps`, and what it reads along
/// the line: about as many samples as its length in the raster's cells (at most
/// [`MAX_PROFILE_SAMPLES`]; a diagonal reads fewer than the cells it touches), each at
/// its point of the line on the page, taken back through the frame's projection to the ground and
/// read bilinearly there ([`rustgis_data::raster::Raster::bilinear`]), with no smoothing.
/// `Err` says why it draws nothing.
pub fn profile_samples(layout: &Layout, maps: &[Map], p: &Profile) -> Result<(ProfileSamples, Section), String> {
    let frame = layout.element(p.frame).ok_or("its map frame is missing")?;
    let ElementKind::MapFrame { map, center, scale, bearing, pitch, shape, sections, .. } = &frame.kind else {
        return Err("its map frame is missing".into());
    };
    let map = map_index(maps, map).and_then(|i| maps.get(i)).ok_or("its frame's map is missing")?;
    let section = Section::find(sections, &p.section)
        .and_then(|i| sections.get(i))
        .ok_or_else(|| format!("its frame has no section line '{}'", p.section))?;
    let path = section.line.path();
    if !(path.is_some() || p.side.suits(&section.line)) {
        return Err(format!(
            "a {} section line's profile goes {}, not {}",
            section.line.code(),
            if p.side.is_horizontal() { "left or right of its frame" } else { "under or over its frame" },
            p.side.code()
        ));
    }
    let cam = frame_camera(map, *center, *scale, *bearing, *pitch);
    if path.is_none() && (map.projection.is_globe() || cam.pitch.abs() > 1e-9) {
        return Err("its frame is tilted or on the globe, where a line straight on the page isn't a section of the ground".into());
    }
    let layer = map
        .layer_by_name(&p.layer)
        .filter(|l| l.is_raster())
        .ok_or_else(|| format!("the frame's map has no raster layer '{}'", p.layer))?;
    let rl = layer.raster.as_ref().ok_or_else(|| format!("the frame's map has no raster layer '{}'", p.layer))?;
    if rl.in_place || rl.tiled {
        return Err(format!("its layer '{}' is read in place, a part at a time, not held whole", layer.name));
    }
    let pixels = rl.data.as_ref().ok_or_else(|| format!("its layer '{}' has no pixels read", layer.name))?;
    let r = pixels.whole().ok_or_else(|| format!("its layer '{}' holds only an overview of its file", layer.name))?;
    if !r.georeferenced {
        return Err(format!("its layer '{}' isn't placed on the ground", layer.name));
    }
    let band = usize::try_from(p.band).ok().and_then(|b| b.checked_sub(1)).unwrap_or(usize::MAX);
    if band >= r.bands.len() {
        return Err(format!("its layer '{}' has no band {} (it has {})", layer.name, p.band, r.bands.len()));
    }
    let base_env = p.fills.as_ref().map(|_| series_env(layout, maps)).transpose()?;
    let split = |line: &[(Coord, f64)]| {
        p.fills
            .as_ref()
            .map(|f| profile_fills::split(map, f, line, (*scale, layout.decimal_comma), base_env.as_ref().unwrap_or(&Env::default())))
    };
    if let Some(path) = path {
        let mut out = path_samples(r, band, path);
        if p.fills.is_some() {
            out.fills = split(&path_line(path));
        }
        if let Some(step) = section.ticks.map(|km| km * 1000.0).filter(|s| s.is_finite() && *s > 0.0) {
            let total = path_metres(path).last().copied().unwrap_or(0.0);
            let all = tick_count(total, step);
            out.ticks = (1..=all.min(MAX_SECTION_TICKS)).map(|i| (i as f64 * step).min(total)).collect();
            out.unticked = all.saturating_sub(MAX_SECTION_TICKS);
        }
        out.unscaled = layout
            .frame_scale_width(p)
            .filter(|(kept, natural)| kept != natural)
            .map(|(kept, natural)| format!("its section is {natural:.2} mm long at 1:{scale:.0}, and the box is held to {kept} mm"));
        if out.values.iter().all(Option::is_none) {
            return Err(format!("its layer '{}' has no data along section line '{}'", layer.name, section.name));
        }
        return Ok((out, section.clone()));
    }
    let (fw, fh) = (frame.w * PT_PER_MM, frame.h * PT_PER_MM);
    let [start, end] = section_ends(map, &cam, (fw, fh), shape, &section.line)
        .map_err(|why| format!("its section line '{}' isn't drawn: {why}", section.name))?;
    // Along the line and across it: a vertical line is worked out with the axes swapped.
    let vertical = matches!(section.line, SectionLine::Vertical(_));
    let swap = |(x, y): (f64, f64)| if vertical { (y, x) } else { (x, y) };
    let ((a, across), (b, _)) = (swap(start), swap(end));
    let lonlat = |along: f64| {
        let (x, y) = swap((along, across));
        cam.try_to_map(x, y, fw, fh).and_then(|m| map.to_lonlat(m)).filter(|c| c.x.is_finite() && c.y.is_finite())
    };
    // About the line's length in the raster's cells, measured along it in the raster's own grid.
    let probes = (0..=CELL_PROBES).filter_map(|i| lonlat(a + (b - a) * i as f64 / CELL_PROBES as f64));
    let cells = cells_crossed(r, probes);
    let n = cells.saturating_add(1).clamp(2, MAX_PROFILE_SAMPLES);
    let mut out = ProfileSamples { cells: (cells.saturating_add(1) > MAX_PROFILE_SAMPLES).then_some(cells), ..ProfileSamples::default() };
    let (mut metres, mut last) = (0.0, None);
    for i in 0..n {
        let along = a + (b - a) * i as f64 / (n - 1) as f64;
        // Off the ground there is no distance from A to measure.
        let at =
            lonlat(along).ok_or_else(|| format!("its section line '{}' runs off the ground of the frame's projection", section.name))?;
        if let Some(p) = last {
            metres += rustgis_geom::wgs84_distance_m(p, at);
        }
        last = Some(at);
        out.along.push(along);
        out.metres.push(metres);
        out.values.push(r.bilinear(band, at));
    }
    if out.values.iter().all(Option::is_none) {
        return Err(format!("its layer '{}' has no data along section line '{}'", layer.name, section.name));
    }
    // (Every place of the line was on the ground above: one off it between them has no marks, as on
    // the frame, which says it.)
    if let Ok((marks, past)) = section_ticks(map, &cam, (fw, fh), section, &[start, end]) {
        out.ticks = marks.into_iter().map(|(at, _)| swap(at).0).collect();
        out.unticked = past;
    }
    if p.fills.is_some() {
        // Between samples far apart, more places of the line, as it is straight on the page and
        // not in longitude/latitude.
        let pieces = FILL_PIECES.div_ceil(n - 1).max(1);
        let mut line: Vec<(Coord, f64)> = Vec::with_capacity(pieces * (n - 1) + 1);
        for i in 0..(n - 1) * pieces + 1 {
            let t = i as f64 / pieces as f64;
            let (j, f) = ((i / pieces).min(n - 2), t - (i / pieces).min(n - 2) as f64);
            let (Some(m0), Some(m1)) = (out.metres.get(j), out.metres.get(j + 1)) else { break };
            let Some(mut at) = lonlat(a + (b - a) * t / (n - 1) as f64) else { continue };
            // Longitudes running on over 180°.
            if let Some((before, _)) = line.last() {
                at.x = before.x + rustgis_geom::fold_lon(at.x - before.x);
            }
            line.push((at, m0 + (m1 - m0) * f));
        }
        out.fills = split(&line);
    }
    Ok((out, section.clone()))
}

/// About how many places of a section straight on the page its polygons are crossed along.
const FILL_PIECES: usize = 512;

/// A section over the ground's places with the metres from A to each.
fn path_line(path: &[Coord]) -> Vec<(Coord, f64)> {
    let mut total = 0.0;
    let mut before: Option<Coord> = None;
    path_points(path)
        .into_iter()
        .map(|p| {
            total += before.map_or(0.0, |b| rustgis_geom::wgs84_distance_m(b, p));
            before = Some(p);
            (p, total)
        })
        .collect()
}

/// About the length of the line through `points` in the cells of `r`, on its own grid.
fn cells_crossed(r: &rustgis_data::raster::Raster, points: impl Iterator<Item = Coord>) -> usize {
    let cell = |c: Coord| r.transformer().from_lonlat(c).map(|w| r.transform.to_pixel(w));
    let cells: Vec<(f64, f64)> = points.filter_map(cell).collect();
    // A geographic grid's columns either side of 180° are a turn apart: a step between them is
    // the short way round.
    let turn = r.transformer().is_geographic().then(|| 360.0 / r.transform.pixel_width.abs());
    let step = |d: f64| turn.map_or(d, |t| (d + t / 2.0).rem_euclid(t) - t / 2.0);
    let crossed: f64 = cells.windows(2).map(|w| if let [p, q] = w { step(q.0 - p.0).hypot(q.1 - p.1) } else { 0.0 }).sum();
    if crossed.is_finite() { crossed.ceil() as usize } else { 0 }
}

/// What a profile reads along a section over the ground (#5194): samples evenly spaced in metres
/// from A, on the WGS 84 ellipsoid, each leg straight in longitude/latitude, as `profile.create`
/// runs it.
fn path_samples(r: &rustgis_data::raster::Raster, band: usize, path: &[Coord]) -> ProfileSamples {
    let points = path_points(path);
    let mut reach = Vec::with_capacity(points.len());
    let mut total = 0.0;
    for (i, p) in points.iter().enumerate() {
        if let Some(before) = i.checked_sub(1).and_then(|j| points.get(j)) {
            total += rustgis_geom::wgs84_distance_m(*before, *p);
        }
        reach.push(total);
    }
    let cells = cells_crossed(r, points.iter().copied());
    let n = cells.saturating_add(1).clamp(2, MAX_PROFILE_SAMPLES);
    let mut out =
        ProfileSamples { free: true, cells: (cells.saturating_add(1) > MAX_PROFILE_SAMPLES).then_some(cells), ..ProfileSamples::default() };
    for i in 0..n {
        let d = total * i as f64 / (n - 1) as f64;
        // The piece `d` is on: the first whose end reaches it.
        let j = reach.partition_point(|m| *m < d).clamp(1, points.len().saturating_sub(1).max(1));
        let (Some(a), Some(b), Some(from), Some(to)) = (points.get(j - 1), points.get(j), reach.get(j - 1), reach.get(j)) else { break };
        let t = if to > from { ((d - from) / (to - from)).clamp(0.0, 1.0) } else { 0.0 };
        let at = Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
        out.metres.push(d);
        out.values.push(r.bilinear(band, at));
    }
    out.along = out.metres.clone();
    out
}

/// A profile its layout doesn't draw, or draws from fewer samples than its raster's cells along
/// its section line, with gaps where the line has no data or runs off its raster, or cut at its
/// axis' given ends ([`profile_samples`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProfileNote {
    /// The layout it is in, named where several are said together (a report's); empty otherwise.
    pub layout: String,
    pub element: u32,
    pub name: String,
    /// Why it isn't drawn; `None` for one drawn.
    pub why: Option<String>,
    /// Drawn, the cells along its section line when they are more than its samples; 0 otherwise.
    pub cells: usize,
    /// Drawn, its samples without a value (off its raster or over no data), and all of them.
    pub blank: (usize, usize),
    /// Drawn, its samples past the ends given to its value axis, drawn flat at its edge.
    pub cut: usize,
    /// Drawn, its samples over the top its `exaggeration` leaves room for, drawn flat there.
    pub over: usize,
    /// Drawn, why its `fills` colour nothing, or the patterns they leave out.
    pub unfilled: Option<String>,
    pub unpatterned: bool,
    /// Drawn, its parts' labels left out for want of room, and all the labels its parts have.
    pub unlabelled: (usize, usize),
    /// Drawn, the `fills.field` name missing when `labels` is on (fell back to class labels).
    pub missing_field: Option<String>,
    /// Drawn, its parts' labels cut to the maximum length.
    pub cut_labels: usize,
    /// Drawn, control characters replaced by spaces in its parts' labels.
    pub cleaned_chars: usize,
    /// Drawn, polygon rows skipped because their coordinates could not be converted to lon/lat.
    pub unprojected: usize,
    /// Drawn, why it isn't at its frame's scale.
    pub unscaled: Option<String>,
    /// Drawn, its section's ticks left off the curve, past [`MAX_SECTION_TICKS`].
    pub unticked: usize,
    /// Drawn, what of its highlighted stretch or that stretch's label isn't drawn.
    pub highlight: Option<String>,
}

/// What `layout`'s visible profiles say as the page is now: those not drawn, and why, those read
/// at fewer samples than their raster's cells along the line, those drawn with gaps, and those cut
/// at their axis' given ends.
pub fn profiles_not_drawn(layout: &Layout, maps: &[Map]) -> Vec<ProfileNote> {
    let profiles = layout.elements.iter().filter(|e| e.visible).filter_map(|e| match &e.kind {
        ElementKind::Profile(p) => Some((e, p)),
        _ => None,
    });
    profiles.filter_map(|(e, p)| profile_note(e, &profile_samples(layout, maps, p))).collect()
}

/// What one visible profile (`id`) of `layout` says as the page is now, without reading other
/// profiles on the page.
pub fn profile_not_drawn(layout: &Layout, maps: &[Map], id: u32) -> Option<ProfileNote> {
    let e = layout.element(id).filter(|e| e.visible)?;
    let ElementKind::Profile(p) = &e.kind else { return None };
    profile_note(e, &profile_samples(layout, maps, p))
}

/// What profile `e` says of what it read ([`profiles_not_drawn`]), if anything.
pub(super) fn profile_note(e: &rustgis_map::layout::Element, read: &Result<(ProfileSamples, Section), String>) -> Option<ProfileNote> {
    let (min, max) = match &e.kind {
        ElementKind::Profile(p) => p.given_range(),
        _ => (None, None),
    };
    let none = ProfileNote {
        layout: String::new(),
        element: e.id,
        name: e.name.clone(),
        why: None,
        cells: 0,
        blank: (0, 0),
        cut: 0,
        over: 0,
        unfilled: None,
        unpatterned: false,
        unlabelled: (0, 0),
        missing_field: None,
        cut_labels: 0,
        cleaned_chars: 0,
        unprojected: 0,
        unscaled: None,
        unticked: 0,
        highlight: None,
    };
    match read {
        Err(why) => Some(ProfileNote { why: Some(why.clone()), ..none }),
        Ok((s, section)) => {
            // Drawn as the placeholder when its box can't hold its axes and names.
            let (mut over, mut unlabelled, mut highlight) = (0, (0, 0), None);
            if let ElementKind::Profile(p) = &e.kind {
                // A section over the ground runs along the box's width.
                let horizontal = s.free || p.side.is_horizontal();
                let (length, thick) = if horizontal { (e.w, e.h) } else { (e.h, e.w) };
                let (length, thick) = ((length * PT_PER_MM) as f32, (thick * PT_PER_MM) as f32);
                let fitted = s.fitted(f64::from(length));
                let (_, _, (_, _, plot)) = profile_strips(p, (&fitted, section), thick, 1.0, false);
                if let (Some(range), Some(exaggeration)) = (s.range(), p.exaggeration) {
                    let (_, top, _) = scaled_axis(p, range, exaggeration, s, length, plot);
                    over = s.values.iter().flatten().filter(|v| **v > top + top.abs() * 1e-9).count();
                }
                if plot < 2.0 {
                    return Some(ProfileNote { why: Some("its box is too thin to hold its axes and names".into()), ..none });
                }
                highlight = highlight_gap(p, &fitted, (length, plot), horizontal);
                if p.fills.as_ref().is_some_and(|f| f.labels) {
                    let side = if s.free { ProfileSide::Bottom } else { p.side };
                    let p = Profile { side, ..p.clone() };
                    if let Some(curve) = Curve::of(&p, &fitted, (length, plot), 1.0) {
                        let (places, left_out) = curve.labels(&p, &fitted, 1.0);
                        unlabelled = (left_out, places.len() + left_out);
                    }
                }
            }
            let blank = (s.values.iter().filter(|v| v.is_none()).count(), s.values.len());
            let cut = s.values.iter().flatten().filter(|v| min.is_some_and(|m| **v < m) || max.is_some_and(|m| **v > m)).count();
            let unfilled = s.fills.as_ref().and_then(|f| f.why.clone());
            let unpatterned = s.fills.as_ref().is_some_and(|f| f.patterns);
            let missing_field = s.fills.as_ref().and_then(|f| f.missing_field.clone());
            let cut_labels = s.fills.as_ref().map_or(0, |f| f.cut_labels);
            let cleaned_chars = s.fills.as_ref().map_or(0, |f| f.cleaned_chars);
            let unprojected = s.fills.as_ref().map_or(0, |f| f.unprojected);
            let unticked = s.unticked;
            if s.cells.is_none()
                && blank.0 == 0
                && cut == 0
                && over == 0
                && unfilled.is_none()
                && !unpatterned
                && unlabelled.0 == 0
                && missing_field.is_none()
                && cut_labels == 0
                && cleaned_chars == 0
                && unprojected == 0
                && s.unscaled.is_none()
                && unticked == 0
                && highlight.is_none()
            {
                return None;
            }
            Some(ProfileNote {
                cells: s.cells.unwrap_or(0),
                blank,
                cut,
                over,
                unfilled,
                unpatterned,
                unlabelled,
                missing_field,
                cut_labels,
                cleaned_chars,
                unprojected,
                unscaled: s.unscaled.clone(),
                unticked,
                highlight,
                ..none
            })
        }
    }
}

/// Whether a highlight's `label`, written level at `k` pixels a point, has room in a profile
/// `length` pixels long and `plot` high: its width along it and its height across it, or the
/// other way round in one that lies beside its frame.
fn highlight_label_fits(label: &str, k: f32, (length, plot): (f32, f32), horizontal: bool) -> bool {
    let (wide, tall) = (text::measure(label, PROFILE_LABEL_PT * k, true), PROFILE_LABEL_PT * 1.33 * k * 1.2);
    let (along, across) = if horizontal { (wide, tall) } else { (tall, wide) };
    along <= length && across <= plot
}

/// What of profile `p`'s highlighted stretch, or of its label, the `samples` (laid along its box,
/// `size` its length and the depth of its curve in points) don't let it draw.
fn highlight_gap(p: &Profile, samples: &ProfileSamples, size: (f32, f32), horizontal: bool) -> Option<String> {
    let h = p.highlight.as_ref()?;
    let total = samples.metres.last().copied().unwrap_or(0.0);
    let (from, to) = (h.from * 1000.0, h.to * 1000.0);
    let km = total / 1000.0;
    if from >= total {
        return Some(format!("{} to {} km is past its section's {km:.3} km: not drawn", h.from, h.to));
    }
    let mut why = Vec::new();
    if to > total * (1.0 + 1e-9) {
        why.push(format!("it ends at {} km, past its section's {km:.3} km: drawn to the section's end", h.to));
    }
    let blank = samples.metres.iter().zip(&samples.values).filter(|(m, v)| (from..=to).contains(*m) && v.is_none()).count();
    // A stretch between two samples can lie in a gap without holding either.
    let in_gap = || {
        samples
            .metres
            .windows(2)
            .zip(samples.values.windows(2))
            .any(|(m, v)| matches!((m, v), ([a, b], [x, y]) if (x.is_none() || y.is_none()) && *a < to && *b > from))
    };
    if blank > 0 {
        why.push(format!("{blank} of its samples have no data"));
    } else if in_gap() {
        why.push("part of it lies in a gap in the data".to_string());
    }
    // (As `text_at` measures `PROFILE_LABEL_PT * 1.33` pixels a point.)
    if !h.label.is_empty() && !highlight_label_fits(&h.label, 1.0, size, horizontal) {
        why.push("its label doesn't fit the profile: left out".to_string());
    }
    (!why.is_empty()).then(|| why.join("; "))
}

/// What an export of `pages` pages says of its profiles ([`profiles_not_drawn`]): one notice of
/// each kind (not drawn, read at fewer samples than cells, drawn with gaps and so on), the profiles
/// counted and the first ten named, each with its reason or count and, over several pages, the pages
/// it is on. Each notice has its loss code: what was left out as `dropped.profile`, what was drawn
/// otherwise than given as `approximated.profile`.
pub fn profiles_notice(notes: &BTreeMap<ProfileNote, usize>, pages: usize) -> Vec<rustgis_data::loss::Note> {
    use rustgis_data::loss::{LossCode, Note};
    let dropped = |text| Note::loss(LossCode::DroppedProfile, text);
    let approximated = |text| Note::loss(LossCode::ApproximatedProfile, text);
    let on = |n: usize| if pages > 1 { format!(" on {n} of {pages} pages") } else { String::new() };
    let list = |items: Vec<String>| {
        let more = items.len().saturating_sub(10);
        let mut named = items.into_iter().take(10).collect::<Vec<_>>().join("; ");
        if more > 0 {
            named.push_str(&format!("; and {more} more"));
        }
        named
    };
    // A profile can be missing for one reason on some pages and another on others: one profile still.
    let mut missing: BTreeMap<(&str, u32, &str), Vec<String>> = BTreeMap::new();
    // The most a page says of each, and the pages saying it.
    let mut thinned: BTreeMap<(&str, u32, &str), (usize, usize)> = BTreeMap::new();
    let mut gaps: BTreeMap<(&str, u32, &str), ((usize, usize), usize)> = BTreeMap::new();
    let mut cut: BTreeMap<(&str, u32, &str), ((usize, usize), usize)> = BTreeMap::new();
    let mut over: BTreeMap<(&str, u32, &str), ((usize, usize), usize)> = BTreeMap::new();
    let mut unfilled: BTreeMap<(&str, u32, &str), Vec<String>> = BTreeMap::new();
    let mut unpatterned: BTreeMap<(&str, u32, &str), usize> = BTreeMap::new();
    let mut unlabelled: BTreeMap<(&str, u32, &str), ((usize, usize), usize)> = BTreeMap::new();
    let mut missing_field: BTreeMap<(&str, u32, &str), Vec<String>> = BTreeMap::new();
    let mut cut_labels: BTreeMap<(&str, u32, &str), (usize, usize)> = BTreeMap::new();
    let mut cleaned_chars: BTreeMap<(&str, u32, &str), (usize, usize)> = BTreeMap::new();
    let mut unprojected: BTreeMap<(&str, u32, &str), (usize, usize)> = BTreeMap::new();
    let mut unscaled: BTreeMap<(&str, u32, &str), Vec<String>> = BTreeMap::new();
    let mut unticked: BTreeMap<(&str, u32, &str), (usize, usize)> = BTreeMap::new();
    let mut highlights: BTreeMap<(&str, u32, &str), Vec<String>> = BTreeMap::new();
    for (n, count) in notes {
        let key = (n.layout.as_str(), n.element, n.name.as_str());
        match &n.why {
            Some(why) => missing.entry(key).or_default().push(format!("{}: {why}", on(*count))),
            None => {
                if n.cells > 0 {
                    let (most, on) = thinned.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.cells), *on + count);
                }
                if n.blank.0 > 0 {
                    let (most, on) = gaps.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.blank), *on + count);
                }
                if n.cut > 0 {
                    let (most, on) = cut.entry(key).or_default();
                    (*most, *on) = ((*most).max((n.cut, n.blank.1)), *on + count);
                }
                if n.over > 0 {
                    let (most, on) = over.entry(key).or_default();
                    (*most, *on) = ((*most).max((n.over, n.blank.1)), *on + count);
                }
                if let Some(why) = &n.unfilled {
                    unfilled.entry(key).or_default().push(format!("{}: {why}", on(*count)));
                }
                if n.unpatterned {
                    *unpatterned.entry(key).or_default() += count;
                }
                if n.unlabelled.0 > 0 {
                    let (most, on) = unlabelled.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.unlabelled), *on + count);
                }
                if let Some(field) = &n.missing_field {
                    missing_field.entry(key).or_default().push(format!("{}: no field '{field}'", on(*count)));
                }
                if n.cut_labels > 0 {
                    let (most, on) = cut_labels.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.cut_labels), *on + count);
                }
                if n.cleaned_chars > 0 {
                    let (most, on) = cleaned_chars.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.cleaned_chars), *on + count);
                }
                if let Some(why) = &n.unscaled {
                    unscaled.entry(key).or_default().push(format!("{}: {why}", on(*count)));
                }
                if n.unticked > 0 {
                    let (most, on) = unticked.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.unticked), *on + count);
                }
                if let Some(why) = &n.highlight {
                    highlights.entry(key).or_default().push(format!("{}: {why}", on(*count)));
                }
                if n.unprojected > 0 {
                    let (most, on) = unprojected.entry(key).or_default();
                    (*most, *on) = ((*most).max(n.unprojected), *on + count);
                }
            }
        }
    }
    let named = |(layout, id, name): (&str, u32, &str)| {
        if layout.is_empty() { format!("'{name}' ({id})") } else { format!("'{name}' ({id}) in layout '{layout}'") }
    };
    let mut out = Vec::new();
    if !missing.is_empty() {
        let count = missing.len();
        let items = missing.into_iter().map(|(key, why)| format!("{}{}", named(key), why.join(","))).collect();
        out.push(dropped(format!("{count} profile(s) not drawn: {}", list(items))));
    }
    if !thinned.is_empty() {
        let count = thinned.len();
        let items = thinned.into_iter().map(|(key, (cells, n))| format!("{}, across {cells} cells{}", named(key), on(n))).collect();
        out.push(approximated(format!(
            "{count} profile(s) read at {MAX_PROFILE_SAMPLES} samples, fewer than their raster's cells along the line: {}",
            list(items)
        )));
    }
    if !gaps.is_empty() {
        let count = gaps.len();
        let items = gaps.into_iter().map(|(key, ((blank, all), n))| format!("{}, {blank} of {all} samples{}", named(key), on(n))).collect();
        out.push(dropped(format!(
            "{count} profile(s) drawn with gaps, where the line has no data or runs off its raster: {}",
            list(items)
        )));
    }
    if !cut.is_empty() {
        let count = cut.len();
        let items =
            cut.into_iter().map(|(key, ((past, all), n))| format!("{}, {past} of {all} samples past them{}", named(key), on(n))).collect();
        out.push(approximated(format!("{count} profile(s) drawn cut at their axis' given ends: {}", list(items))));
    }
    if !over.is_empty() {
        let count = over.len();
        let items =
            over.into_iter().map(|(key, ((past, all), n))| format!("{}, {past} of {all} samples over it{}", named(key), on(n))).collect();
        out.push(approximated(format!(
            "{count} profile(s) drawn cut at the top, their box too low for their exaggeration: {}",
            list(items)
        )));
    }
    if !unfilled.is_empty() {
        let count = unfilled.len();
        let items = unfilled.into_iter().map(|(key, why)| format!("{}{}", named(key), why.join(","))).collect();
        out.push(dropped(format!("{count} profile(s) drawn without their polygons' colours: {}", list(items))));
    }
    if !unpatterned.is_empty() {
        let count = unpatterned.len();
        let items = unpatterned.into_iter().map(|(key, n)| format!("{}{}", named(key), on(n))).collect();
        out.push(dropped(format!("{count} profile(s) filled with their polygons' colours alone, without their patterns: {}", list(items))));
    }
    if !unlabelled.is_empty() {
        let count = unlabelled.len();
        let items =
            unlabelled.into_iter().map(|(key, ((left, all), n))| format!("{}, {left} of {all} labels{}", named(key), on(n))).collect();
        out.push(dropped(format!("{count} profile(s) with labels left out, their parts too small to hold them: {}", list(items))));
    }
    if !missing_field.is_empty() {
        let count = missing_field.len();
        let items = missing_field.into_iter().map(|(key, why)| format!("{}{}", named(key), why.join(","))).collect();
        out.push(approximated(format!(
            "{count} profile(s) labelling parts by their legend classes, their fill field missing: {}",
            list(items)
        )));
    }
    if !cut_labels.is_empty() {
        let count = cut_labels.len();
        let items = cut_labels.into_iter().map(|(key, (most, n))| format!("{}, {most} label(s){}", named(key), on(n))).collect();
        out.push(approximated(format!("{count} profile(s) with fill labels cut to 100 characters: {}", list(items))));
    }
    if !cleaned_chars.is_empty() {
        let count = cleaned_chars.len();
        let items = cleaned_chars.into_iter().map(|(key, (most, n))| format!("{}, {most} character(s){}", named(key), on(n))).collect();
        out.push(approximated(format!(
            "{count} profile(s) with control characters replaced by spaces in their fill labels: {}",
            list(items)
        )));
    }
    if !unscaled.is_empty() {
        let count = unscaled.len();
        let items = unscaled.into_iter().map(|(key, why)| format!("{}{}", named(key), why.join(","))).collect();
        out.push(approximated(format!("{count} profile(s) not at their map's scale: {}", list(items))));
    }
    if !unticked.is_empty() {
        let count = unticked.len();
        let items = unticked.into_iter().map(|(key, (most, n))| format!("{}, {most} tick(s){}", named(key), on(n))).collect();
        out.push(dropped(format!(
            "{count} profile(s) with section ticks past the first {MAX_SECTION_TICKS} left off their curve: {}",
            list(items)
        )));
    }
    if !highlights.is_empty() {
        let count = highlights.len();
        let items = highlights.into_iter().map(|(key, why)| format!("{}{}", named(key), why.join(","))).collect();
        out.push(dropped(format!("{count} profile(s) with their highlighted stretch not wholly drawn: {}", list(items))));
    }
    if !unprojected.is_empty() {
        let count = unprojected.len();
        let items = unprojected.into_iter().map(|(key, (most, n))| format!("{}, {most} polygon(s){}", named(key), on(n))).collect();
        out.push(dropped(format!(
            "{count} profile(s) skipped polygons whose coordinates could not be converted to longitude and latitude: {}",
            list(items)
        )));
    }
    out
}

/// The size of a profile's numbers, its title and its section's names, in points.
const PROFILE_LABEL_PT: f32 = 7.0;
const PROFILE_TITLE_PT: f32 = 7.5;
const PROFILE_NAME_PT: f32 = 8.0;

/// A round step that splits `span` into about `parts`: 1, 2 or 5 times a power of ten.
fn round_step(span: f64, parts: f64) -> f64 {
    let rough = (span / parts).abs();
    if !(rough.is_finite() && rough > 0.0) {
        return 1.0;
    }
    let p = 10f64.powf(rough.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|k| k * p).find(|s| *s >= rough * 0.999).unwrap_or(10.0 * p)
}

/// `v` written with the decimals a step of `step` needs, with a decimal comma when `comma`.
fn number(v: f64, step: f64, comma: bool) -> String {
    // A step under a millionth in powers of ten, with the digits that tell its numbers apart.
    if step > 0.0 && step < 1e-6 {
        if v == 0.0 {
            return "0".into();
        }
        let digits = (v.abs().log10().floor() - step.log10().floor()).clamp(0.0, 15.0) as usize;
        return decimal(format!("{v:.digits$e}"), comma);
    }
    let decimals = if step >= 1.0 || step <= 0.0 { 0 } else { (-step.log10().floor()).clamp(0.0, 6.0) as usize };
    let k = 10f64.powi(decimals as i32);
    super::scale_bar::fixed_number((v * k).round() / k, decimals, comma)
}

/// The value axis' ends and step for a profile whose samples run from `lo` to `hi`, the ends it is
/// given taking their place: each end not given out to a round number past the samples.
pub(super) fn value_axis(p: &Profile, (lo, hi): (f64, f64)) -> (f64, f64, f64) {
    let (min, max) = p.given_range();
    // One end given past the samples' other end: that end a span away from it, on its own side.
    let span = if hi > lo { hi - lo } else { (hi.abs() * 0.1).max(1.0) };
    let (lo, hi) = match (min, max) {
        (Some(m), None) if hi <= m => (m, m + span),
        (None, Some(m)) if lo >= m => (m - span, m),
        _ => (min.unwrap_or(lo), max.unwrap_or(hi)),
    };
    let (lo, hi) = if hi > lo { (lo, hi) } else { (lo - (lo.abs() * 0.1).max(1.0), hi + (hi.abs() * 0.1).max(1.0)) };
    let step = round_step(hi - lo, 4.0);
    let lo = min.unwrap_or_else(|| (lo / step).floor() * step);
    let hi = max.unwrap_or_else(|| (hi / step).ceil() * step);
    (lo, hi.max(lo + step * 1e-6), step)
}

/// The value axis of a profile whose `exaggeration` sets its vertical scale (#5194): over `plot`
/// pixels, as much as the ground distance along `length` pixels holds, over the exaggeration,
/// from a round number under the samples, or the `min` given.
fn scaled_axis(p: &Profile, (data, _): (f64, f64), exaggeration: f64, s: &ProfileSamples, length: f32, plot: f32) -> (f64, f64, f64) {
    let total = s.metres.last().copied().unwrap_or(0.0);
    // A side profile's samples run only from its section's end to end; the box holds the same
    // metres a pixel throughout.
    let run = if s.free { f64::from(length) } else { s.along.last().zip(s.along.first()).map_or(0.0, |(b, a)| b - a) };
    let span = (f64::from(plot.max(0.0)) * total / (run.abs().max(1e-9) * exaggeration)).max(1e-9);
    let step = round_step(span, 4.0);
    let lo = p.given_range().0.unwrap_or_else(|| (data / step).floor() * step);
    // (Values so large that the span is lost beside them still have an axis.)
    (lo, (lo + span).max(lo.next_up()), step)
}

/// Across a profile `thick` pixels deep at `k` pixels a point: its distance axis' ticks (pixels
/// along, number) and unit, and the depths of the strips its distance axis, its names and its
/// curve take; the curve's, under 2 points, too thin to draw ([`draw_profile`]).
fn profile_strips(
    p: &Profile,
    (samples, section): (&ProfileSamples, &Section),
    thick: f32,
    k: f32,
    comma: bool,
) -> (Vec<(f32, String)>, &'static str, (f32, f32, f32)) {
    // A section over the ground runs along its own box, as it is drawn, whatever side is saved.
    let horizontal = samples.free || p.side.is_horizontal();
    let (label_px, name_px, title_px) = (PROFILE_LABEL_PT * 1.33 * k, PROFILE_NAME_PT * 1.33 * k, PROFILE_TITLE_PT * 1.33 * k);
    let width = |s: &str, px: f32, bold: bool| text::measure(s, px / 1.33, bold);
    // The distance axis' numbers, in the unit that reads best over the whole line.
    let total = samples.metres.last().copied().unwrap_or(0.0);
    let (unit_m, abbr) = p.units.resolve(total);
    let step_d = round_step(total / unit_m, 5.0);
    let ticks: Vec<(f32, String)> = (0..=200)
        .map(|i| f64::from(i) * step_d)
        .take_while(|d| *d * unit_m <= total * (1.0 + 1e-9))
        .filter_map(|d| along_at(samples, d * unit_m).map(|a| (a as f32 * k, number(d, step_d, comma))))
        .collect();
    let widest = ticks.iter().map(|(_, s)| width(&format!("{s} {abbr}"), label_px, false)).fold(0.0, f32::max);
    let axis = if horizontal { 3.0 * k + label_px * 1.3 } else { 3.0 * k + widest + 2.0 * k };
    // Across a vertical one the names and the title share a strip, the title taking at most half.
    let title = if p.title.trim().is_empty() { 0.0 } else { width(p.title.trim(), title_px, true).min((thick - axis) / 2.0) };
    let names = [section.name.clone(), format!("{}'", section.name)];
    let head = if horizontal { name_px * 1.5 } else { names.iter().map(|n| width(n, name_px, true)).fold(title, f32::max) + 3.0 * k };
    (ticks, abbr, (axis, head, thick - axis - head))
}

/// A profile's curve over `length` pixels and `plot` pixels high: its value axis and its runs
/// between gaps in the data, each sample `u` pixels along and `v` above the base.
struct Curve {
    lo: f64,
    hi: f64,
    step: f64,
    length: f32,
    plot: f32,
    runs: Vec<Vec<(f32, f32)>>,
}

/// A part of a curve filled by a polygon: from and to (pixels along), its colour and label.
struct Part<'a> {
    from: f32,
    to: f32,
    colour: Rgba,
    label: &'a str,
}

impl Curve {
    /// Of `samples`, laid along the profile already, at `k` pixels a point; `None` without values.
    fn of(p: &Profile, samples: &ProfileSamples, (length, plot): (f32, f32), k: f32) -> Option<Curve> {
        let (lo_v, hi_v) = samples.range()?;
        // (`along` is in points: its run in pixels against the plot's.)
        let (lo, hi, step) = match p.exaggeration {
            Some(e) => scaled_axis(p, (lo_v, hi_v), e, samples, length / k, plot / k),
            None => value_axis(p, (lo_v, hi_v)),
        };
        let mut curve = Curve { lo, hi, step, length, plot, runs: vec![Vec::new()] };
        for (a, v) in samples.along.iter().zip(&samples.values) {
            let at = v.map(|v| (*a as f32 * k, curve.v_of(v)));
            match (at, curve.runs.last_mut()) {
                (Some(at), Some(run)) => run.push(at),
                (None, Some(run)) if !run.is_empty() => curve.runs.push(Vec::new()),
                _ => {}
            }
        }
        curve.runs.retain(|r| !r.is_empty());
        Some(curve)
    }

    fn v_of(&self, value: f64) -> f32 {
        (((value - self.lo) / (self.hi - self.lo)) as f32 * self.plot).clamp(0.0, self.plot)
    }

    /// The parts its polygons fill; with `start` (where the profile starts on the page), their
    /// ends at whole pixels so that no seam shows between two that meet.
    fn parts<'a>(&self, samples: &'a ProfileSamples, k: f32, start: Option<f32>) -> Vec<Part<'a>> {
        let Some(split) = &samples.fills else { return Vec::new() };
        let total = samples.metres.last().copied().unwrap_or(0.0);
        let whole = |u: f32| start.map_or(u, |start| (start + u).round() - start);
        let u = |metres: f64| along_at(samples, metres.clamp(0.0, total)).map(|a| whole(a as f32 * k));
        split
            .bands
            .iter()
            .filter_map(|b| Some(Part { from: u(b.from)?, to: u(b.to)?, colour: b.colour, label: &b.label }))
            .filter(|p| p.to > p.from)
            .collect()
    }

    /// Where each part's label goes (pixels along and up, its middle), and how many parts with a
    /// label have no room for it: under the curve, clear of the value axis' numbers.
    fn labels(&self, p: &Profile, samples: &ProfileSamples, k: f32) -> (Vec<(f32, f32, String, Rgba)>, usize) {
        let px = PROFILE_LABEL_PT * 1.33 * k;
        let width = |s: &str| text::measure(s, px / 1.33, false);
        let horizontal = p.side.is_horizontal();
        // The room the value axis' numbers take, at the start or (vertical) the end.
        let numbers = if horizontal {
            let unit = if p.unit.trim().is_empty() { String::new() } else { format!(" {}", p.unit.trim()) };
            let widest = [self.lo, self.hi].iter().map(|v| width(&format!("{}{unit}", number(*v, self.step, false)))).fold(0.0, f32::max);
            (widest + 4.0 * k, self.length)
        } else {
            (0.0, self.length - px * 1.3)
        };
        let (mut out, mut left_out) = (Vec::new(), 0);
        for part in self.parts(samples, k, None) {
            // Parts with no label (such as a null field value or an empty class name) have
            // nothing to write, so they are skipped rather than counted as omitted for space.
            if part.label.is_empty() {
                continue;
            }
            // Half its box along the curve, and its height over the base.
            let (half, high) =
                if horizontal { (width(part.label) / 2.0 + 2.0 * k, px + 2.0 * k) } else { (px / 2.0 + k, width(part.label) + 4.0 * k) };
            let (from, to) = (part.from.max(numbers.0) + half, part.to.min(numbers.1) - half);
            // The middle of the part first, then further out on either side.
            let place = (from <= to).then_some(()).and_then(|()| {
                (0..=16).find_map(|i| {
                    let step = (to - from) / 16.0 * f32::from(((i + 1) / 2) as u8);
                    let u = (from + to) / 2.0 + if i % 2 == 0 { step } else { -step };
                    let u = u.clamp(from, to);
                    let low = self.runs.iter().find_map(|run| lowest(run, u - half, u + half))?;
                    (low >= high).then_some((u, low / 2.0))
                })
            });
            match place {
                Some((u, v)) => out.push((u, v, part.label.to_string(), part.colour)),
                None => left_out += 1,
            }
        }
        (out, left_out)
    }
}

/// The part of a run from `u0` to `u1` pixels along, its ends on the curve there.
fn clipped(run: &[(f32, f32)], u0: f32, u1: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    let at = |(a, b): ((f32, f32), (f32, f32)), u: f32| (u, a.1 + (b.1 - a.1) * (u - a.0) / (b.0 - a.0));
    for (i, &p) in run.iter().enumerate() {
        if let Some(&before) = i.checked_sub(1).and_then(|j| run.get(j)) {
            for u in [u0, u1] {
                if before.0 < u && u < p.0 {
                    out.push(at((before, p), u));
                }
            }
        }
        if (u0..=u1).contains(&p.0) {
            out.push(p);
        }
    }
    out
}

/// The least height of a run from `u0` to `u1`, when the run covers all of it.
fn lowest(run: &[(f32, f32)], u0: f32, u1: f32) -> Option<f32> {
    let (first, last) = (run.first()?, run.last()?);
    (first.0 <= u0 && last.0 >= u1).then(|| clipped(run, u0, u1).iter().map(|p| p.1).fold(f32::INFINITY, f32::min))
}

/// The ink of a label on a part of `colour` over `paper`: dark on what looks light over the
/// effective background, which shows through a transparent layer, else white.
fn label_ink(colour: Rgba, paper: Rgba) -> Rgba {
    let [r, g, b, a] = colour.0.map(f32::from);
    let [pr, pg, pb, _] = paper.0.map(f32::from);
    let alpha = a / 255.0;
    let rr = r * alpha + pr * (1.0 - alpha);
    let gg = g * alpha + pg * (1.0 - alpha);
    let bb = b * alpha + pb * (1.0 - alpha);
    let seen = 0.299 * rr + 0.587 * gg + 0.114 * bb;
    if seen > 150.0 { INK } else { Rgba::rgb(255, 255, 255) }
}

/// A profile in `r` (pixels, at `ppp` pixels a point): the frame's side along its length, so a
/// sample `along` points from the frame's start is drawn at `along` × `ppp` pixels from the
/// element's. Along a horizontal side the values rise up the page; along a vertical one, away from
/// the frame. The distance axis runs under the curve (beside it, on the frame's side, for a
/// vertical one), the section's names at its ends over it, and the value axis' numbers on its
/// guide lines at the start (at the end for a vertical one).
pub(super) fn draw_profile(
    pm: &mut Canvas,
    r: Rect,
    p: &Profile,
    (samples, section): (&ProfileSamples, &Section),
    comma: bool,
    paper: Rgba,
    ppp: f64,
) {
    let k = ppp as f32;
    let ink = p.color.unwrap_or(INK);
    let label_px = PROFILE_LABEL_PT * 1.33 * k;
    let name_px = PROFILE_NAME_PT * 1.33 * k;
    let title_px = PROFILE_TITLE_PT * 1.33 * k;
    let width = |s: &str, px: f32, bold: bool| text::measure(s, px / 1.33, bold);
    // A section over the ground runs along its own box, as under a frame.
    let side = if samples.free { ProfileSide::Bottom } else { p.side };
    let p = &Profile { side, ..p.clone() };
    let horizontal = p.side.is_horizontal();
    let (start, length, thick) = if horizontal { (r.x(), r.width(), r.height()) } else { (r.y(), r.height(), r.width()) };
    let samples = &*samples.fitted(f64::from(length) / ppp);
    let (ticks, abbr, (axis, head, plot)) = profile_strips(p, (samples, section), thick, k, comma);
    let tick = 3.0 * k;
    let names = [section.name.clone(), format!("{}'", section.name)];
    if plot < 2.0 * k {
        placeholder(pm, r, "Profile", ppp);
        return;
    }
    // A point `u` pixels along the profile and `v` above its base, on the page.
    let page = |u: f32, v: f32| match p.side {
        ProfileSide::Bottom | ProfileSide::Top => (r.x() + u, r.y() + r.height() - axis - v),
        ProfileSide::Right => (r.x() + axis + v, r.y() + u),
        ProfileSide::Left => (r.x() + r.width() - axis - v, r.y() + u),
    };
    let Some(curve) = Curve::of(p, samples, (length, plot), k) else { return };
    let Curve { lo, hi, step, .. } = curve;
    let v_of = |val: f64| curve.v_of(val);
    let line = |pts: &[(f32, f32)]| {
        let mut pb = PathBuilder::new();
        for (i, &(u, v)) in pts.iter().enumerate() {
            let (x, y) = page(u, v);
            if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
        pb.finish()
    };
    let thin = |pm: &mut Canvas, pts: &[(f32, f32)], colour: Rgba, w: f32| {
        if let Some(path) = line(pts) {
            pm.stroke_path(&path, &paint(colour, 1.0), &Stroke { width: w, ..Stroke::default() }, Transform::identity(), None);
        }
    };
    // Guide lines at the round values, under the curve.
    let guides: Vec<f64> = (0..=40).map(|i| ((lo / step).ceil() + f64::from(i)) * step).take_while(|g| *g <= hi + step * 1e-9).collect();
    if p.guides {
        for g in guides.iter().filter(|g| **g > lo + step * 1e-9) {
            thin(pm, &[(0.0, v_of(*g)), (length, v_of(*g))], ink.with_alpha(70), 0.35 * k);
        }
    }
    // The curve, a run between gaps in the data at a time, filled down to the base or not: by
    // its polygons' colours where it has them, `fill` elsewhere.
    let parts = curve.parts(samples, k, Some(start));
    // The highlighted stretch's ends in pixels along, held to the section's length.
    let marked = p.highlight.as_ref().and_then(|h| {
        let total = samples.metres.last().copied()?;
        let u = |km: f64| along_at(samples, (km * 1000.0).min(total)).map(|a| a as f32 * k);
        (h.from * 1000.0 < total).then(|| Some((u(h.from)?, u(h.to)?)))?
    });
    for run in &curve.runs {
        let mut area = |u0: f32, u1: f32, colour: Rgba| {
            let top = clipped(run, u0, u1);
            let (Some(first), Some(last)) = (top.first(), top.last()) else { return };
            let mut pb = PathBuilder::new();
            let (x, y) = page(first.0, 0.0);
            pb.move_to(x, y);
            for (x, y) in top.iter().chain([&(last.0, 0.0)]).map(|&(u, v)| page(u, v)) {
                pb.line_to(x, y);
            }
            pb.close();
            if let Some(area) = pb.finish() {
                pm.fill_path(&area, &paint(colour, 1.0), FillRule::Winding, Transform::identity(), None);
            }
        };
        let mut from = f32::NEG_INFINITY;
        for part in &parts {
            if let Some(fill) = p.fill {
                area(from, part.from, fill);
            }
            area(part.from, part.to, part.colour);
            from = part.to;
        }
        if let Some(fill) = p.fill {
            area(from, f32::INFINITY, fill);
        }
        if let (Some(h), Some((u0, u1))) = (&p.highlight, marked) {
            area(u0, u1, h.color);
        }
        // A sample alone between gaps has no line to draw: a dot, as wide as the line.
        if let [(u, v)] = run.as_slice() {
            let (x, y) = page(*u, *v);
            // In the highlighted stretch it takes that stretch's colour and width.
            let (colour, wide) = match (&p.highlight, marked) {
                (Some(h), Some((u0, u1))) if (u0..=u1).contains(u) => (h.color, p.line_width as f32 + 1.0),
                _ => (p.line_color, p.line_width as f32),
            };
            if let Some(dot) = PathBuilder::from_circle(x, y, (wide * k / 2.0).max(0.5)) {
                pm.fill_path(&dot, &paint(colour, 1.0), FillRule::Winding, Transform::identity(), None);
            }
        }
        if run.len() > 1
            && let Some(path) = line(run)
        {
            let stroke = Stroke {
                width: p.line_width as f32 * k,
                line_join: tiny_skia::LineJoin::Round,
                line_cap: tiny_skia::LineCap::Round,
                ..Stroke::default()
            };
            pm.stroke_path(&path, &paint(p.line_color, 1.0), &stroke, Transform::identity(), None);
        }
        // The curve again over the highlighted stretch, in its colour and a point wider.
        if let (Some(h), Some((u0, u1))) = (&p.highlight, marked)
            && let Some(path) = line(&clipped(run, u0, u1))
        {
            let stroke = Stroke {
                width: (p.line_width as f32 + 1.0) * k,
                line_join: tiny_skia::LineJoin::Round,
                line_cap: tiny_skia::LineCap::Round,
                ..Stroke::default()
            };
            pm.stroke_path(&path, &paint(h.color, 1.0), &stroke, Transform::identity(), None);
        }
    }
    // The section's ticks on the curve too (#5194), where the frame marks them, in the same colour.
    for u in samples.ticks.iter().map(|a| *a as f32 * k) {
        // Over a gap in the data there is no curve to mark.
        let Some(v) = curve.runs.iter().find_map(|run| lowest(run, u, u)).filter(|v| v.is_finite()) else { continue };
        thin(pm, &[(u, (v - tick).max(0.0)), (u, (v + tick).min(plot))], section.color, 1.0 * k);
    }
    if p.fills.as_ref().is_some_and(|f| f.labels) {
        for (u, v, label, colour) in curve.labels(p, samples, k).0 {
            let on = label_ink(colour, paper);
            let (x, y) = page(u, v);
            text::text_at(pm, &label, x, y, label_px, on, false, text::Align::Center, false);
        }
    }
    // The highlighted stretch's label over it, above the curve where there is room, held inside
    // the profile; one with no room is left out, which the profile's notice says.
    if let (Some(h), Some((u0, u1))) = (&p.highlight, marked)
        && !h.label.is_empty()
        && highlight_label_fits(&h.label, k, (length, plot), horizontal)
    {
        let (wide, tall) = (width(&h.label, label_px, true) / 2.0 + k, label_px * 0.6);
        // Half its box along the curve, and across it.
        let (along, across) = if horizontal { (wide, tall) } else { (tall, wide) };
        let high = curve.runs.iter().flat_map(|run| clipped(run, u0, u1)).map(|p| p.1).fold(0.0, f32::max);
        let v = (high + across + 2.0 * k).min(plot - across).max(across);
        let u = ((u0 + u1) / 2.0).clamp(along.min(length / 2.0), (length - along).max(length / 2.0));
        let (x, y) = page(u, v);
        text::text_at(pm, &h.label, x, y, label_px, ink, true, text::Align::Center, true);
    }
    // The base and the distance axis: a tick and a number at each round distance, the unit after
    // the last, each number clear of the one before and inside the element.
    thin(pm, &[(0.0, 0.0), (length, 0.0)], ink, 0.6 * k);
    let mut before = f32::NEG_INFINITY;
    let last = ticks.len().saturating_sub(1);
    for (i, (u, s)) in ticks.iter().enumerate() {
        thin(pm, &[(*u, 0.0), (*u, -tick)], ink, 0.5 * k);
        let s = if i == last { format!("{s} {abbr}") } else { s.clone() };
        let (x, y) = page(*u, -tick);
        if horizontal {
            let half = width(&s, label_px, false) / 2.0 + k;
            let cx = (x).clamp(r.x() + half, (r.x() + r.width() - half).max(r.x() + half));
            if cx - half < before {
                continue;
            }
            before = cx + half;
            text::text_at(pm, &s, cx, y + label_px * 0.65, label_px, ink, false, text::Align::Center, false);
        } else {
            let half = label_px * 0.6;
            let cy = y.clamp(r.y() + half, (r.y() + r.height() - half).max(r.y() + half));
            if cy - half < before {
                continue;
            }
            before = cy + half;
            let (tx, align) = if p.side == ProfileSide::Right { (x - k, text::Align::Right) } else { (x + k, text::Align::Left) };
            text::text_at(pm, &s, tx, cy, label_px, ink, false, align, false);
        }
    }
    // The value axis' numbers, on their guides (the base's on it): at the start along a
    // horizontal side, at the end along a vertical one, each clear of the one before.
    let unit = if p.unit.trim().is_empty() { String::new() } else { format!(" {}", p.unit.trim()) };
    let mut before = f32::NEG_INFINITY;
    for g in &guides {
        let s = format!("{}{unit}", number(*g, step, comma));
        let v = v_of(*g);
        if horizontal {
            let (_, y) = page(0.0, v);
            // Over its guide, inside the plot: the top one under it, clear of the names.
            let cy = (y - label_px * 0.55).max(page(0.0, plot).1 + label_px * 0.55);
            // Stacked up the page: each over the one before.
            if before.is_finite() && cy + label_px * 0.5 > before {
                continue;
            }
            before = cy - label_px * 0.5;
            text::text_at(pm, &s, start + 2.0 * k, cy, label_px, ink, false, text::Align::Left, true);
        } else {
            let (x, _) = page(length, v);
            let half = width(&s, label_px, false) / 2.0 + k;
            // Side by side away from the frame: each past the one before.
            let (lo_x, hi_x) = if p.side == ProfileSide::Right { (x - half, x + half) } else { (-(x + half), -(x - half)) };
            if lo_x < before || x - half < r.x() || x + half > r.x() + r.width() {
                continue;
            }
            before = hi_x;
            text::text_at(pm, &s, x, r.y() + r.height() - label_px * 0.6, label_px, ink, false, text::Align::Center, true);
        }
    }
    // The section's names at the ends, in its colour, and the title after the first.
    let [first, second] = names;
    let colour = section.color.with_alpha(255);
    if horizontal {
        let cy = r.y() + head / 2.0;
        text::text_at(pm, &first, start + 2.0 * k, cy, name_px, colour, true, text::Align::Left, false);
        text::text_at(pm, &second, start + length - 2.0 * k, cy, name_px, colour, true, text::Align::Right, false);
        if let (x, Some(title)) = profile_title_fit(p.title.trim(), [&first, &second], start, length, k) {
            text::text_at(pm, &title, x, cy, title_px, ink, true, text::Align::Left, false);
        }
    } else {
        let (cx, align) =
            if p.side == ProfileSide::Right { (r.x() + r.width() - k, text::Align::Right) } else { (r.x() + k, text::Align::Left) };
        text::text_at(pm, &first, cx, start + name_px * 0.7, name_px, colour, true, align, false);
        text::text_at(pm, &second, cx, start + length - name_px * 0.7, name_px, colour, true, align, false);
        if !p.title.trim().is_empty() {
            text::text_at(pm, p.title.trim(), cx, start + name_px * 2.0, title_px, ink, true, align, false);
        }
    }
}

/// A horizontal profile's `title` as it is drawn after the first of its section's `names` (#3316),
/// the profile running `length` pixels from `start` at `k` pixels a point: where it starts, and
/// its text, shortened with an ellipsis to the room before the second name, `None` when not even
/// one character fits (or it has none). [`profile_title_cut`] says it.
pub(super) fn profile_title_fit(title: &str, [first, second]: [&str; 2], start: f32, length: f32, k: f32) -> (f32, Option<String>) {
    let (name_px, title_px) = (PROFILE_NAME_PT * 1.33 * k, PROFILE_TITLE_PT * 1.33 * k);
    let width = |s: &str, px: f32| text::measure(s, px / 1.33, true);
    let x = start + 2.0 * k + width(first, name_px) + 4.0 * k;
    let room = start + length - 2.0 * k - width(second, name_px) - 4.0 * k - x;
    let drawn = if title.is_empty() || room <= 0.0 { None } else { shortened(title, room, |t| width(t, title_px)) };
    (x, drawn)
}

/// Whether profile `p`, drawn in `r` at `ppp` pixels a point, draws its title shortened or leaves
/// it out ([`profile_title_fit`]): a horizontal one whose title is wider than the room between its
/// section's names. A profile drawn as its placeholder, or not at all, says nothing of its title
/// (its own notice says why: [`profile_note`]).
pub(super) fn profile_title_cut(layout: &Layout, maps: &[Map], p: &Profile, r: Rect, ppp: f32) -> bool {
    let title = p.title.trim();
    // A title in a transparent ink draws nothing to cut, as a text without ink.
    if title.is_empty() || !(p.side.is_horizontal() || layout.is_free_profile(p)) || p.color.unwrap_or(INK).a() == 0 {
        return false;
    }
    // (The title has no use for the fills, which walk a layer.)
    let Ok((samples, section)) = profile_samples(layout, maps, &Profile { fills: None, ..p.clone() }) else { return false };
    // (A section over the ground runs along the box's width whatever side is saved.)
    let samples = samples.fitted(f64::from(r.width() / ppp));
    let (_, _, (_, _, plot)) = profile_strips(p, (&samples, &section), r.height(), ppp, false);
    if plot < 2.0 * ppp || samples.range().is_none() {
        return false;
    }
    let second = format!("{}'", section.name);
    profile_title_fit(title, [&section.name, &second], r.x(), r.width(), ppp).1.as_deref() != Some(title)
}

/// The place along the frame's side (points) where the ground distance from the section's start is
/// `metres`, between the samples around it; `None` past the last.
fn along_at(s: &ProfileSamples, metres: f64) -> Option<f64> {
    let i = s.metres.partition_point(|m| *m < metres);
    match (i.checked_sub(1).and_then(|j| s.metres.get(j).zip(s.along.get(j))), s.metres.get(i).zip(s.along.get(i))) {
        (_, Some((m, a))) if (*m - metres).abs() < 1e-9 => Some(*a),
        (Some((m0, a0)), Some((m1, a1))) if m1 > m0 => Some(a0 + (a1 - a0) * (metres - m0) / (m1 - m0)),
        (None, Some((_, a))) => Some(*a),
        _ => None,
    }
}

#[cfg(test)]
#[path = "profile_tests.rs"]
mod tests;
