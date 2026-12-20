//! Check DEM (#3151): a point for each step, spike, pit and run of implausible values in an
//! elevation model, and a summary of them. It reports and changes nothing: filling or smoothing is
//! the user's choice.
//!
//! A step is measured against the ground on either side of it, on the same line: a drop between
//! two neighbours far larger than both the drop just before it and the one just after it is a
//! break the slope doesn't explain (a seam, a void filled at another level, a reservoir's edge in
//! a surface model), where a cliff, whose face goes on dropping, is not. On a 1-second SRTM tile
//! of the Quadrilátero Ferrífero (S21W044), 82% of its 1,740 steps lie within a cell of where SRTM
//! and the Copernicus 30 m model differ by more than 10 m (12% of all cells do); the ANADEM
//! terrain model of the Serra do Brigadeiro has 16 per million cells, on rock walls, where
//! comparing with the eight neighbours' median drop instead flagged 438.
//!
//! A spike or a pit is a cell far above or below the median of its eight neighbours: a radar
//! artefact, or a hole filled at another level. On the SRTM tile, 88% of its 127 spikes and 105
//! pits lie where SRTM and Copernicus differ by more than 10 m; the clean ANADEM has none.
//!
//! Values no elevation has (below −500 or above 9,000 m by default: a no-data the file doesn't
//! declare) are runs along a row, left out of the rules above, so a hole of them isn't also a
//! ring of pits. A long run of one value is one only at the band's lowest or highest value, where
//! such a no-data sits: on SRTM S10W041 the Sobradinho reservoir, held level at 385 m, would
//! otherwise give 606 runs.
use super::*;
use rustgis_data::loss::{LossCode, LossMessage};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most findings written as points. The rest are counted in the summary only, so a model
/// covered with them still gives a layer that can be drawn and listed.
const MAX_POINTS: usize = 100_000;
/// About how many cells one item of the scan reads: enough to share out on threads, few enough
/// items that a small model is checked in a few looks at Cancel.
const BLOCK_CELLS: usize = 1 << 16;
/// The lowest and highest values an elevation model of the land can hold, in metres: below the
/// Dead Sea's shore and the deepest mine, above Everest. A bathymetry goes deeper.
pub const PLAUSIBLE_ELEVATION: (f64, f64) = (-500.0, 9000.0);
/// The eight neighbours, as (column, row) steps.
const AROUND: [(i64, i64); 8] = [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)];

/// What a finding is, as its `kind` field says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Step,
    Spike,
    Pit,
    OutOfRange,
    FlatRun,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Step => "step",
            Kind::Spike => "spike",
            Kind::Pit => "pit",
            Kind::OutOfRange => "out of range",
            Kind::FlatRun => "flat run",
        }
    }
}

/// One finding: its cell (a run's middle one), what it is, its size (the drop, the height off the
/// median, or a run's length in cells) and the elevation there (a run's first value).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Finding {
    col: u32,
    row: u32,
    kind: Kind,
    size: f64,
    elevation: f64,
}

/// One band of the model, and the thresholds the parameters give.
struct Dem<'a> {
    r: &'a rustgis_data::raster::Raster,
    band: usize,
    ratio: f64,
    height: f64,
    spike: f64,
    low: f64,
    high: f64,
    run: u32,
}

impl Dem<'_> {
    /// The value at a cell: `None` off the grid and for no-data.
    fn value(&self, col: i64, row: i64) -> Option<f64> {
        self.r.value(self.band, col, row).map(f64::from)
    }

    /// The value at a cell when it is one an elevation can have: the rules compare only these.
    fn level(&self, col: i64, row: i64) -> Option<f64> {
        self.value(col, row).filter(|v| (self.low..=self.high).contains(v))
    }

    /// How far `v`, at a cell, stands above (positive) or below the median of its eight
    /// neighbours; `None` when one of them has no value.
    fn above_median(&self, col: i64, row: i64, v: f64) -> Option<f64> {
        let mut around = [0.0; 8];
        for (slot, (dc, dr)) in around.iter_mut().zip(AROUND) {
            *slot = self.level(col + dc, row + dr)?;
        }
        around.sort_unstable_by(f64::total_cmp);
        let [_, _, _, below, above, ..] = around;
        Some(v - (below + above) / 2.0)
    }

    /// The largest drop from a cell, at `v`, to a neighbour that is a step: more than the step
    /// height and more than `ratio` times the drops beside it on the same line (from the cell
    /// behind to this one, and from the neighbour to the one beyond it, the larger of the two).
    /// With it, `false` when a line lacks one of those cells (at the edge and next to no-data), so
    /// the rule skipped that line.
    fn step(&self, col: i64, row: i64, v: f64) -> (Option<f64>, bool) {
        let (mut largest, mut whole): (Option<f64>, bool) = (None, true);
        for (dc, dr) in AROUND {
            let (Some(next), Some(behind), Some(beyond)) =
                (self.level(col + dc, row + dr), self.level(col - dc, row - dr), self.level(col + 2 * dc, row + 2 * dr))
            else {
                whole = false;
                continue;
            };
            let (drop, beside) = (v - next, (behind - v).abs().max((next - beyond).abs()));
            if drop > self.height && drop > self.ratio * beside && largest.is_none_or(|l| drop > l) {
                largest = Some(drop);
            }
        }
        (largest, whole)
    }
}

/// What one block of rows holds, counted: cells with a value, those with a line that couldn't be
/// followed, each kind of finding, and the cells found something, each once.
#[derive(Clone, Copy, Debug, Default)]
struct Counts {
    cells: u64,
    partial: u64,
    steps: u64,
    spikes: u64,
    pits: u64,
    out_runs: u64,
    out_cells: u64,
    flat_runs: u64,
    flat_cells: u64,
    affected: u64,
}

impl Counts {
    fn add(self, o: &Counts) -> Counts {
        Counts {
            cells: self.cells + o.cells,
            partial: self.partial + o.partial,
            steps: self.steps + o.steps,
            spikes: self.spikes + o.spikes,
            pits: self.pits + o.pits,
            out_runs: self.out_runs + o.out_runs,
            out_cells: self.out_cells + o.out_cells,
            flat_runs: self.flat_runs + o.flat_runs,
            flat_cells: self.flat_cells + o.flat_cells,
            affected: self.affected + o.affected,
        }
    }

    fn findings(&self) -> usize {
        usize::try_from(self.steps + self.spikes + self.pits + self.out_runs + self.flat_runs).unwrap_or(usize::MAX)
    }
}

/// The lowest and highest values of `rows` an elevation can have.
fn extremes(dem: &Dem<'_>, rows: Range<u32>) -> Result<Option<(f64, f64)>, String> {
    let mut found: Option<(f64, f64)> = None;
    let mut pace = crate::control::Pace::default();
    for row in rows {
        for col in 0..dem.r.width {
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            if let Some(v) = dem.level(i64::from(col), i64::from(row)) {
                found = Some(found.map_or((v, v), |(lo, hi)| (lo.min(v), hi.max(v))));
            }
        }
    }
    Ok(found)
}

/// A run along a row going on: its first column and value, and how many of its cells the other
/// rules found something in.
type Run = Option<(u32, f64, u64)>;

/// Ends the run of values out of range at column `end`: always a finding.
fn close_out(run: &mut Run, end: u32, row: u32, n: &mut Counts, keep: &mut dyn FnMut(Finding)) {
    if let Some((start, v, _)) = run.take() {
        let len = end.saturating_sub(start);
        (n.out_runs, n.out_cells, n.affected) = (n.out_runs + 1, n.out_cells + u64::from(len), n.affected + u64::from(len));
        keep(Finding { col: start + len / 2, row, kind: Kind::OutOfRange, size: f64::from(len), elevation: v });
    }
}

/// Ends the run of one value at column `end`: a finding when it is `dem.run` cells or more at the
/// band's lowest or highest value (`ends`), where an undeclared no-data lies. A lake held level at
/// any other value is not one.
fn close_flat(dem: &Dem<'_>, run: &mut Run, end: u32, row: u32, ends: Option<(f64, f64)>, n: &mut Counts, keep: &mut dyn FnMut(Finding)) {
    if let Some((start, v, hits)) = run.take() {
        let len = end.saturating_sub(start);
        if len >= dem.run && ends.is_some_and(|(lo, hi)| v == lo || v == hi) {
            (n.flat_runs, n.flat_cells) = (n.flat_runs + 1, n.flat_cells + u64::from(len));
            // Its cells found something already are affected once.
            n.affected += u64::from(len).saturating_sub(hits);
            keep(Finding { col: start + len / 2, row, kind: Kind::FlatRun, size: f64::from(len), elevation: v });
        }
    }
}

/// Checks `rows`, counting what it finds and handing each finding to `keep`, in row order.
fn scan(dem: &Dem<'_>, rows: Range<u32>, ends: Option<(f64, f64)>, keep: &mut dyn FnMut(Finding)) -> Result<Counts, String> {
    let mut n = Counts::default();
    let mut pace = crate::control::Pace::default();
    for row in rows {
        let (mut out, mut flat): (Run, Run) = (None, None);
        for col in 0..dem.r.width {
            if pace.stop(1) {
                return Err(crate::control::Cancelled.into());
            }
            let (c, r) = (i64::from(col), i64::from(row));
            let Some(v) = dem.value(c, r) else {
                close_out(&mut out, col, row, &mut n, keep);
                close_flat(dem, &mut flat, col, row, ends, &mut n, keep);
                continue;
            };
            if dem.level(c, r).is_none() {
                n.cells += 1;
                close_flat(dem, &mut flat, col, row, ends, &mut n, keep);
                out.get_or_insert((col, v, 0));
                continue;
            }
            close_out(&mut out, col, row, &mut n, keep);
            if flat.is_some_and(|(_, f, _)| f != v) {
                close_flat(dem, &mut flat, col, row, ends, &mut n, keep);
            }
            flat.get_or_insert((col, v, 0));
            let (step, whole) = dem.step(c, r, v);
            n.cells += 1;
            n.partial += u64::from(!whole);
            // A cell can be a step and a spike at once (a plateau's corner): affected once.
            let mut hit = false;
            match dem.above_median(c, r, v) {
                Some(d) if d > dem.spike => {
                    (n.spikes, hit) = (n.spikes + 1, true);
                    keep(Finding { col, row, kind: Kind::Spike, size: d, elevation: v });
                }
                Some(d) if -d > dem.spike => {
                    (n.pits, hit) = (n.pits + 1, true);
                    keep(Finding { col, row, kind: Kind::Pit, size: -d, elevation: v });
                }
                _ => {}
            }
            if let Some(size) = step {
                (n.steps, hit) = (n.steps + 1, true);
                keep(Finding { col, row, kind: Kind::Step, size, elevation: v });
            }
            n.affected += u64::from(hit);
            if let Some((_, _, hits)) = flat.as_mut() {
                *hits += u64::from(hit);
            }
        }
        close_out(&mut out, dem.r.width, row, &mut n, keep);
        close_flat(dem, &mut flat, dem.r.width, row, ends, &mut n, keep);
    }
    Ok(n)
}

/// Checks a band of an elevation model and writes a point for each finding.
pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    run_on(inp, p, None)
}

/// A threshold from the parameters: `default` when left out or empty.
fn threshold(p: &Json, key: &str, default: f64) -> Result<f64, String> {
    match p.get(key) {
        None | Some(Json::Null) => Ok(default),
        Some(Json::String(s)) if s.trim().is_empty() => Ok(default),
        Some(_) => num(p, key).ok_or_else(|| format!("{key} must be a number")),
    }
}

/// [`run`] on `threads` threads (the shared count when `None`): the same layer and summary on any.
///
/// The rows are scanned in blocks of about [`BLOCK_CELLS`] cells on the threads, looking at
/// Cancel between blocks (and along a row of millions of cells), the findings counted and kept as
/// they come while fewer than [`MAX_POINTS`] are. Past that many, which ones were kept depends on
/// the threads, so a second pass takes the first [`MAX_POINTS`] again, block by block from the
/// top. Beyond the raster as it is held, memory is the counts of each block and at most
/// [`MAX_POINTS`] findings and points.
pub(super) fn run_on(inp: &dyn Inputs, p: &Json, threads: Option<usize>) -> Result<ToolResult, String> {
    let name = s(p, "input");
    let r = inp.raster(name).ok_or("choose an elevation raster")?.raster;
    r.require_coordinates_coded()?;
    let bands = zonal_bands(p.get("band").unwrap_or(&Json::Null), r.band_count())?;
    let [band] = bands.as_slice() else { return Err("choose one band of elevations".into()) };
    let (ratio, height) = (threshold(p, "stepRatio", 5.0)?, threshold(p, "stepHeight", 20.0)?);
    if ratio < 1.0 {
        return Err("stepRatio must be 1 or more: a step is a drop that many times the drops beside it".into());
    }
    if height <= 0.0 {
        return Err("stepHeight must be more than 0".into());
    }
    let spike = threshold(p, "spikeHeight", 30.0)?;
    if spike <= 0.0 {
        return Err("spikeHeight must be more than 0".into());
    }
    let (low, high) = (threshold(p, "lowest", PLAUSIBLE_ELEVATION.0)?, threshold(p, "highest", PLAUSIBLE_ELEVATION.1)?);
    if low >= high {
        return Err("lowest must be below highest".into());
    }
    let run = threshold(p, "runLength", 100.0)?;
    if run < 2.0 || run.fract() != 0.0 || run > f64::from(u32::MAX) {
        return Err("runLength must be a whole number of cells, 2 or more".into());
    }
    let dem = Dem { r, band: *band, ratio, height, spike, low, high, run: run as u32 };
    let per = (BLOCK_CELLS / (r.width as usize).max(1)).clamp(1, u32::MAX as usize) as u32;
    let blocks: Vec<Range<u32>> = (0..r.height).step_by(per as usize).map(|top| top..top.saturating_add(per).min(r.height)).collect();
    let cells = (r.width as usize).saturating_mul(r.height as usize);
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(blocks.len(), cells, 0));
    // A first pass for the band's lowest and highest values, the ends a flat run is looked for at.
    crate::control::begin(blocks.len());
    let ends = crate::parallel::try_map_on(&blocks, threads, || (), |_, _, rows| extremes(&dem, rows.clone()))?
        .into_iter()
        .flatten()
        .reduce(|(lo, hi), (l, h)| (lo.min(l), hi.max(h)));
    crate::control::begin(blocks.len());
    let taken = AtomicUsize::new(0);
    let scanned = crate::parallel::try_map_on(
        &blocks,
        threads,
        || (),
        |_, _, rows| {
            let mut kept = Vec::new();
            let n = scan(&dem, rows.clone(), ends, &mut |f| {
                if taken.fetch_add(1, Ordering::Relaxed) < MAX_POINTS {
                    kept.push(f);
                }
            })?;
            Ok::<_, String>((n, kept))
        },
    )?;
    let total = scanned.iter().fold(Counts::default(), |t, (n, _)| t.add(n));
    let findings: Vec<Finding> = if total.findings() <= MAX_POINTS {
        scanned.into_iter().flat_map(|(_, kept)| kept).collect()
    } else {
        // The first MAX_POINTS findings by block, scanned again for them alone.
        let mut left = MAX_POINTS;
        let mut plan = Vec::new();
        for (rows, (n, _)) in blocks.iter().zip(&scanned) {
            let here = n.findings().min(left);
            if here > 0 {
                plan.push((rows.clone(), here));
                left -= here;
            }
        }
        drop(scanned);
        // A step of its own: the progress starts again for it.
        crate::control::begin(plan.len());
        let parts = crate::parallel::try_map_on(
            &plan,
            threads,
            || (),
            |_, _, (rows, take)| {
                let mut kept = Vec::with_capacity(*take);
                scan(&dem, rows.clone(), ends, &mut |f| {
                    if kept.len() < *take {
                        kept.push(f);
                    }
                })?;
                Ok::<_, String>(kept)
            },
        )?;
        parts.into_iter().flatten().collect()
    };
    crate::control::finish();
    if total.cells == 0 {
        return Err(format!("band {} of '{name}' has no values to check", band + 1));
    }
    let fields =
        vec![Field::new("kind", FieldType::Text), Field::new("size", FieldType::Double), Field::new("elevation", FieldType::Double)];
    let mut out = Dataset::new(out_name(p, format!("{name}_CheckDEM")), GeometryType::Point, fields);
    let mut placeless = 0usize;
    let mut pace = crate::control::Pace::default();
    for f in &findings {
        if pace.stop(64) {
            return Err(crate::control::Cancelled.into());
        }
        match r.transformer().to_lonlat(r.transform.to_world(f64::from(f.col) + 0.5, f64::from(f.row) + 0.5)) {
            Some(at) => out.push_next(
                Some(Geometry::Point(at)),
                vec![Value::Text(f.kind.name().into()), Value::Float(f.size), Value::Float(f.elevation)],
            ),
            None => placeless += 1,
        }
    }
    let mut messages = vec![format!(
        "Checked {} cell(s) of band {} of '{name}': {} step(s), {} spike(s), {} pit(s), {} run(s) of values out of range ({} cells), {} flat run(s) at the band's lowest or highest value ({} cells); {:.3}% of the cells with a value are affected",
        total.cells,
        band + 1,
        total.steps,
        total.spikes,
        total.pits,
        total.out_runs,
        total.out_cells,
        total.flat_runs,
        total.flat_cells,
        total.affected as f64 * 100.0 / total.cells as f64,
    )];
    if total.partial > 0 {
        messages.push(format!(
            "{} cell(s) at the edge, or next to no-data or a value out of range, lack a neighbour to compare with on some line: the step rule skips those lines, and the spike and pit rule skips a cell missing one of its eight neighbours",
            total.partial
        ));
    }
    if total.flat_runs > 0 {
        messages.push(format!(
            "The {} flat run(s) hold the band's lowest or highest value in range: a no-data the file doesn't declare, or water held at that level, such as the sea at 0. Look at them before masking them",
            total.flat_runs
        ));
    }
    if let Some((fw, fh)) = r.overview {
        messages.push(format!(
            "'{name}' is held as an overview of its file ({} × {} of its {fw} × {fh} cells): a step, spike or pit a cell or two wide at full resolution may not show in it",
            r.width, r.height
        ));
    }
    let mut losses = Vec::new();
    let found = total.findings();
    if found > findings.len() {
        // Those that couldn't be placed are left out of the first ones too, and said apart.
        let (kept, written) = (findings.len(), out.features.len());
        let holds = if written == kept { format!("the first {kept}") } else { format!("{written} of the first {kept}") };
        let text = format!(
            "{} of the {found} findings are counted but not written as points: the layer holds {holds}, from the top row down. Raise the thresholds, or check part of the model, to see the rest",
            found - kept
        );
        losses.push(LossMessage { code: LossCode::DroppedOverLimit, text });
    }
    if placeless > 0 {
        let text = format!("{placeless} finding(s) whose cell couldn't be placed in longitude and latitude were left out of the layer");
        losses.push(LossMessage { code: LossCode::DroppedFeature, text });
    }
    Ok(ToolResult { findings: None, output: Output::Layer(out), messages, losses })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, GeoTransform, Raster};

    struct One<'a>(&'a Raster);

    impl Inputs for One<'_> {
        fn dataset(&self, _: &str) -> Option<&Dataset> {
            None
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, layer: &str) -> Option<crate::RasterInput<'_>> {
            (layer == "dem").then_some(crate::RasterInput { raster: self.0, path: None, embedded: None, header_only: false })
        }
    }

    /// A 30 m grid in UTM 23S of `width × height` cells, each `z(col, row)`.
    fn dem(width: u32, height: u32, z: impl Fn(u32, u32) -> f32) -> Raster {
        let values = (0..height).flat_map(|row| (0..width).map(move |col| (col, row))).map(|(c, r)| z(c, r)).collect();
        let transform = GeoTransform { origin_x: 600_000., origin_y: 7_750_000., pixel_width: 30., pixel_height: -30. };
        Raster::new("dem", width, height, vec![values], transform, Crs::Epsg(32723), Some(-9999.), ColorHint::Gray, "Float32").unwrap()
    }

    /// A slope with a little roughness.
    fn rough(col: u32, row: u32) -> f32 {
        800.0 + 3.0 * row as f32 + ((col * 7 + row * 13) % 5) as f32
    }

    /// The findings as (kind, size, cell), and what was said.
    fn found(r: &Raster, p: Json, threads: usize) -> (Vec<(String, f64, (i64, i64))>, Vec<String>) {
        let mut p = p;
        p["input"] = Json::from("dem");
        let result = run_on(&One(r), &p, Some(threads)).unwrap();
        let Output::Layer(out) = &result.output else { panic!("a point layer") };
        let rows = out.features.iter().map(|f| match (&f.attrs[..], &f.geometry) {
            ([Value::Text(kind), Value::Float(size), _], Some(Geometry::Point(at))) => (kind.clone(), *size, r.pixel_at(*at).unwrap()),
            _ => panic!("{f:?}"),
        });
        (rows.collect(), result.messages.into_iter().chain(result.losses.into_iter().map(|l| l.text)).collect())
    }

    /// The findings, all steps, as (size, cell), and what was said.
    fn check(r: &Raster, p: Json, threads: usize) -> (Vec<(f64, (i64, i64))>, Vec<String>) {
        let (rows, said) = found(r, p, threads);
        assert!(rows.iter().all(|f| f.0 == "step"), "{rows:?}");
        (rows.into_iter().map(|(_, size, at)| (size, at)).collect(), said)
    }

    #[test]
    fn mountain_ground_with_a_cliff_has_no_steps() {
        // A round hill and a face dropping 40 m a cell for six cells: slopes, not breaks.
        let ground = |c: u32, r: u32| {
            let (x, y) = (c as f32, r as f32);
            rough(c, r) + 300.0 * (-((x - 20.0).powi(2) + (y - 20.0).powi(2)) / 60.0).exp() - 40.0 * (x - 30.0).clamp(0.0, 6.0)
        };
        let (rows, said) = check(&dem(60, 50, ground), serde_json::json!({}), 1);
        assert_eq!(rows, []);
        assert_eq!(
            said[0],
            "Checked 3000 cell(s) of band 1 of 'dem': 0 step(s), 0 spike(s), 0 pit(s), 0 run(s) of values out of range (0 cells), 0 flat run(s) at the band's lowest or highest value (0 cells); 0.000% of the cells with a value are affected"
        );
        // The two outer rings of cells can't follow every line, and that is said.
        assert!(said[1].starts_with("424 cell(s) at the edge"), "{said:?}");
    }

    #[test]
    fn a_seam_is_a_line_of_steps_on_its_high_side_on_any_threads() {
        // The right part 25 m lower than the left, as two tiles mosaicked at different levels.
        let r = dem(40, 300, |c, r| rough(c, r) - if c >= 12 { 25.0 } else { 0.0 });
        let (rows, said) = check(&r, serde_json::json!({}), 1);
        assert_eq!(rows.iter().map(|f| f.1).collect::<Vec<_>>(), (0..300).map(|row| (11, row)).collect::<Vec<_>>());
        assert!(rows.iter().all(|f| (20.0..33.0).contains(&f.0)), "{rows:?}");
        assert!(said[0].contains(": 300 step(s)"), "{said:?}");
        assert_eq!(check(&r, serde_json::json!({}), 4), (rows, said));
        // Below the step height, or with a ratio its sides reach, it isn't one.
        assert_eq!(check(&r, serde_json::json!({"stepHeight": 40}), 1).0, []);
        assert_eq!(check(&r, serde_json::json!({"stepRatio": 100}), 1).0, []);
    }

    #[test]
    fn spikes_and_pits_stand_off_the_median_of_their_neighbours() {
        let r = dem(30, 30, |c, r| match (c, r) {
            (10, 10) => rough(c, r) + 50.0,
            (20, 15) => rough(c, r) - 45.0,
            _ => rough(c, r),
        });
        let (rows, said) = found(&r, serde_json::json!({}), 1);
        // Neither is also a step, nor are its neighbours: the drops beside them are as large.
        let [(spike, up, (10, 10)), (pit, down, (20, 15))] = &rows[..] else { panic!("{rows:?}") };
        assert_eq!((spike.as_str(), pit.as_str()), ("spike", "pit"));
        assert!((45.0..55.0).contains(up) && (40.0..50.0).contains(down), "{rows:?}");
        assert!(said[0].contains(": 0 step(s), 1 spike(s), 1 pit(s), 0 run(s)") && said[0].contains("; 0.222%"), "{said:?}");
        assert_eq!(found(&r, serde_json::json!({"spikeHeight": 60}), 1).0, []);
    }

    #[test]
    fn a_cell_both_a_step_and_a_spike_is_affected_once() {
        // A plateau 100 m high: its 36 edge cells are steps, and its 4 corners spikes as well.
        let r = dem(30, 30, |c, r| if (10..20).contains(&c) && (10..20).contains(&r) { 100.0 } else { 0.0 });
        let (rows, said) = found(&r, serde_json::json!({}), 1);
        assert_eq!(rows.len(), 40);
        assert_eq!(
            said[0],
            "Checked 900 cell(s) of band 1 of 'dem': 36 step(s), 4 spike(s), 0 pit(s), 0 run(s) of values out of range (0 cells), 0 flat run(s) at the band's lowest or highest value (0 cells); 4.000% of the cells with a value are affected"
        );
    }

    #[test]
    fn values_out_of_range_and_flat_runs_at_the_ends_are_runs() {
        // An undeclared no-data of -32768 five cells long, a sea at 0 (the band's lowest) along
        // the last row, and a lake held level at 809 (inside the range): only the first two count.
        let r = dem(120, 12, |c, r| match (c, r) {
            (40..45, 5) => -32768.0,
            (_, 11) => 0.0,
            (60..120, 3) => 809.0,
            _ => rough(c, r),
        });
        let (rows, said) = found(&r, serde_json::json!({}), 1);
        // A run is placed on its middle cell. The out-of-range cells aren't compared, so their
        // neighbours aren't spikes or pits.
        let want = [("out of range".to_string(), 5.0, (42, 5)), ("flat run".to_string(), 120.0, (60, 11))];
        assert_eq!(rows, want);
        assert!(
            said[0].contains("1 run(s) of values out of range (5 cells), 1 flat run(s) at the band's lowest or highest value (120 cells)"),
            "{said:?}"
        );
        // Water at the band's lowest value is counted too, and the summary says so.
        assert!(said.iter().any(|s| s.starts_with("The 1 flat run(s) hold") && s.contains("the sea at 0")), "{said:?}");
        // A run shorter than asked is not one, nor a value inside a wider range.
        assert!(found(&r, serde_json::json!({"runLength": 121}), 1).0.iter().all(|f| f.0 != "flat run"));
        assert!(found(&r, serde_json::json!({"lowest": -40000}), 1).0.iter().all(|f| f.0 != "out of range"));
    }

    #[test]
    fn a_flat_run_of_pits_is_affected_once() {
        // A row of 0 (the band's lowest) between rows near 100: its 118 inner cells are pits, and
        // all 120 a flat run.
        let r = dem(120, 9, |c, r| if r == 4 { 0.0 } else { 100.0 + ((c * 7 + r * 13) % 5) as f32 });
        let (rows, said) = found(&r, serde_json::json!({}), 1);
        assert_eq!(rows.len(), 119);
        assert!(said[0].ends_with("118 pit(s), 0 run(s) of values out of range (0 cells), 1 flat run(s) at the band's lowest or highest value (120 cells); 11.111% of the cells with a value are affected"), "{said:?}");
    }

    #[test]
    fn past_the_point_limit_the_first_steps_are_kept_alike_on_any_threads() {
        // Terraces two cells wide, 100 m apart: each high terrace's edge cell is a step.
        let r = dem(500, 500, |c, _| if (c / 2) % 2 == 0 { 100.0 } else { 0.0 });
        let (rows, said) = check(&r, serde_json::json!({}), 1);
        assert_eq!(rows.len(), MAX_POINTS);
        assert!(said.iter().any(|s| s.starts_with("24500 of the 124500 findings")), "{said:?}");
        assert_eq!(check(&r, serde_json::json!({}), 7).0, rows);
    }

    #[test]
    fn past_the_point_limit_the_notice_counts_only_the_points_written() {
        // The same terraces in SIRGAS 2000 degrees, the top 100 rows past the pole: their 24,900
        // steps are found but can't be placed, so the layer holds fewer than the first 100,000.
        let values = (0..500u32).flat_map(|_| (0..500u32).map(|c| if (c / 2) % 2 == 0 { 100.0 } else { 0.0 })).collect();
        let transform = GeoTransform { origin_x: -45.0, origin_y: 90.1, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("dem", 500, 500, vec![values], transform, Crs::Epsg(4674), Some(-9999.), ColorHint::Gray, "Float32").unwrap();
        let result = run_on(&One(&r), &serde_json::json!({"input": "dem"}), Some(1)).unwrap();
        let Output::Layer(out) = &result.output else { panic!("a point layer") };
        assert_eq!(out.features.len(), MAX_POINTS - 24_900);
        let said: Vec<&str> = result.losses.iter().map(|l| l.text.as_str()).collect();
        assert!(said[0].starts_with("24500 of the 124500 findings"), "{said:?}");
        assert!(said[0].contains(&format!("the layer holds {} of the first {MAX_POINTS}", MAX_POINTS - 24_900)), "{said:?}");
        assert!(said[1].starts_with("24900 finding(s) whose cell couldn't be placed"), "{said:?}");
    }

    #[test]
    fn the_progress_counts_the_scan_as_the_whole_step_when_no_second_pass_runs() {
        // Four blocks of 256 rows, on one thread: stopped at the scan's look before its last block
        // (after the four of the pass for the band's ends), three of the four are done.
        let r = dem(256, 1024, rough);
        let run = crate::control::Control::cancelled_at_look(8);
        let _installed = crate::control::install(Some(run.clone()));
        assert!(run_on(&One(&r), &serde_json::json!({"input": "dem"}), Some(1)).is_err());
        assert_eq!(run.progress(), Some((3, 4)));
    }

    #[test]
    fn thresholds_that_make_no_sense_are_refused() {
        let r = dem(10, 10, rough);
        for (p, says) in [
            (serde_json::json!({"stepRatio": 0.5}), "stepRatio must be 1 or more"),
            (serde_json::json!({"stepHeight": 0}), "stepHeight must be more than 0"),
            (serde_json::json!({"spikeHeight": -5}), "spikeHeight must be more than 0"),
            (serde_json::json!({"lowest": 10, "highest": 10}), "lowest must be below highest"),
            (serde_json::json!({"runLength": 1.5}), "runLength must be a whole number"),
            (serde_json::json!({"stepHeight": "high"}), "stepHeight must be a number"),
            (serde_json::json!({"band": 2}), "band"),
        ] {
            let mut p = p;
            p["input"] = Json::from("dem");
            assert!(run(&One(&r), &p).unwrap_err().contains(says), "{p}");
        }
        let empty = dem(5, 5, |_, _| -9999.0);
        assert!(run(&One(&empty), &serde_json::json!({"input": "dem"})).unwrap_err().contains("has no values to check"));
    }
}
