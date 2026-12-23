//! Ordinary Kriging spatial interpolation.
//!
//! Ordinary Kriging calculates the best linear unbiased estimator (BLUE) of a spatial process
//! across a raster grid from scattered point measurements. It models spatial autocorrelation
//! via a theoretical semivariogram (Spherical, Exponential, or Gaussian) and solves a local
//! linear system of Kriging equations for each grid cell.
//!
//! Output is a 2-band raster:
//! - Band 1: Predicted value surface
//! - Band 2: Estimation variance (uncertainty/error surface)

use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_geom::{Coord, Extent};

use crate::rasterops::{NODATA, max_pixels};

/// Maximum cell-point pairs Kriging computes on one thread (about a second's work); a run on several
/// threads may take as many times more, and one that can be cancelled any amount
/// ([`crate::parallel::work_cap`]).
pub const MAX_KRIGING_WORK: usize = 40_000_000;

/// Theoretical semivariogram models for spatial autocorrelation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VariogramModel {
    /// Spherical model: reaches the sill at range `a`. Most commonly used in GIS.
    Spherical,
    /// Exponential model: approaches sill asymptotically (95% at range `a`).
    Exponential,
    /// Gaussian model: parabolic behavior near the origin, suitable for extremely smooth phenomena.
    Gaussian,
}

impl std::str::FromStr for VariogramModel {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "spherical" => Ok(Self::Spherical),
            "exponential" => Ok(Self::Exponential),
            "gaussian" => Ok(Self::Gaussian),
            _ => Err(()),
        }
    }
}

impl VariogramModel {
    pub fn parse(s: &str) -> Option<Self> {
        s.parse().ok()
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Spherical => "Spherical",
            Self::Exponential => "Exponential",
            Self::Gaussian => "Gaussian",
        }
    }
}

/// Parameters defining a theoretical semivariogram γ(h).
#[derive(Clone, Copy, Debug)]
pub struct VariogramParams {
    pub model: VariogramModel,
    /// Nugget effect c₀: micro-scale variance and measurement error at h -> 0.
    pub nugget: f64,
    /// Sill (c₀ + c): asymptotic variance at large distances.
    pub sill: f64,
    /// Range a: spatial correlation distance (lag), in the units of the grid's coordinate system.
    /// Semivariance reaches or approaches the sill at this distance.
    pub range: f64,
}

impl VariogramParams {
    /// Computes semivariance γ(h) for distance h.
    pub fn semivariance(&self, h: f64) -> f64 {
        if h <= 0.0 || !h.is_finite() {
            return 0.0;
        }
        let a = self.range.max(1e-9);
        let c0 = self.nugget.max(0.0);
        let c = (self.sill - c0).max(0.0);

        match self.model {
            VariogramModel::Spherical => {
                if h >= a {
                    c0 + c
                } else {
                    let hr = h / a;
                    c0 + c * (1.5 * hr - 0.5 * hr * hr * hr)
                }
            }
            VariogramModel::Exponential => {
                let hr = h / a;
                c0 + c * (1.0 - (-3.0 * hr).exp())
            }
            VariogramModel::Gaussian => {
                let hr = h / a;
                c0 + c * (1.0 - (-3.0 * hr * hr).exp())
            }
        }
    }
}

/// Preallocated reusable workspace buffers for solving the Kriging linear system.
#[derive(Clone, Debug)]
pub struct KrigingBuffers {
    a_mat: Vec<f64>,
    b_vec: Vec<f64>,
    solution: Vec<f64>,
}

impl Default for KrigingBuffers {
    fn default() -> Self {
        Self::new()
    }
}

impl KrigingBuffers {
    /// The largest system solved: 32 neighbours and the Lagrange multiplier.
    const MAX_M: usize = 33;
    /// What one holds on the heap: the `MAX_M` × `MAX_M` matrix and two vectors of `MAX_M`.
    pub const HEAP_BYTES: usize = (Self::MAX_M * Self::MAX_M + 2 * Self::MAX_M) * std::mem::size_of::<f64>();

    pub fn new() -> Self {
        Self { a_mat: vec![0.0; Self::MAX_M * Self::MAX_M], b_vec: vec![0.0; Self::MAX_M], solution: vec![0.0; Self::MAX_M] }
    }
}

/// Estimates sensible default variogram parameters from sample points and extent.
pub fn auto_variogram(points: &[(Coord, f64)], extent: &Extent, model: VariogramModel) -> VariogramParams {
    let n = points.len();
    if n == 0 {
        return VariogramParams { model, nugget: 0.0, sill: 1.0, range: 1.0 };
    }
    let mean = points.iter().map(|(_, v)| *v).sum::<f64>() / (n as f64);
    let var = points.iter().map(|(_, v)| (v - mean).powi(2)).sum::<f64>() / ((n.max(2) - 1) as f64);
    let sill = if var.is_finite() && var > 1e-12 { var } else { 1.0 };
    let diag = (extent.width().powi(2) + extent.height().powi(2)).sqrt();
    let range = if diag.is_finite() && diag > 1e-6 { diag / 3.0 } else { 1.0 };
    VariogramParams { model, nugget: 0.0, sill, range }
}

/// How many lags [`default_lag_size`] spreads the empirical semivariogram over.
pub const DEFAULT_LAGS: usize = 12;

/// The most lags [`empirical_semivariogram`] takes.
pub const MAX_LAGS: usize = 100;

/// The most point pairs [`empirical_semivariogram`] looks at; past it, it takes every `n`-th point.
pub const MAX_PAIR_WORK: usize = 50_000_000;

/// The lag for [`empirical_semivariogram`] when none is given: the mean distance to the nearest
/// point were `n` points spread evenly over `extent` (half the square root of the area per point),
/// at most what has `lags` lags reach half the extent's diagonal, past which few pairs are left to
/// average. `kx` scales east-west distances (the cosine of the latitude for
/// longitude/latitude, 1 in a projected system).
pub fn default_lag_size(extent: &Extent, n: usize, kx: f64, lags: usize) -> f64 {
    let (w, h) = (extent.width() * kx, extent.height());
    let reach = 0.5 * w.hypot(h) / lags.max(1) as f64;
    let even = 0.5 * (w * h / n.max(1) as f64).sqrt();
    if even.is_finite() && even > 0.0 && even < reach { even } else { reach }
}

/// One lag of the empirical semivariogram: the point pairs whose distance falls in it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lag {
    /// The mean distance of its pairs.
    pub distance: f64,
    /// Half the mean squared difference of their values (Matheron's estimator).
    pub semivariance: f64,
    /// How many pairs it holds.
    pub pairs: usize,
}

/// What [`empirical_semivariogram`] found.
#[derive(Clone, Debug, PartialEq)]
pub struct Empirical {
    /// The lags holding at least one pair, nearest first.
    pub lags: Vec<Lag>,
    /// It took every `every`-th point (1: all of them), so as not to look at more than
    /// [`MAX_PAIR_WORK`] pairs.
    pub every: usize,
}

/// The empirical semivariogram of `points` over `lags` lags of `lag_size`, in the points' units
/// (east-west distances scaled by the cosine of the latitude when `geographic`). Pairs are found
/// through cells as wide as the lags reach, each point looking in its own and the eight around it;
/// with more than [`MAX_PAIR_WORK`] points to look at that way, every `n`-th point is taken
/// instead, which [`Empirical::every`] says. Looks at Cancel every 4,096 points.
pub fn empirical_semivariogram(points: &[(Coord, f64)], lag_size: f64, lags: usize, geographic: bool) -> Result<Empirical, String> {
    if !(lag_size.is_finite() && lag_size > 0.0) || lags == 0 {
        return Err("the lag size must be more than zero, with at least one lag".into());
    }
    let reach = lag_size * lags as f64;
    // East-west degrees shrink with latitude: the cells are as wide as the reach where they shrink
    // the most.
    let kx_min =
        if geographic { points.iter().map(|(c, _)| c.y.abs().min(90.0).to_radians().cos()).fold(1.0_f64, f64::min).max(1e-6) } else { 1.0 };
    let (cell_x, cell_y) = (reach / kx_min, reach);
    let cell = |c: Coord| ((c.x / cell_x).floor() as i64, (c.y / cell_y).floor() as i64);
    // The cells filed hold one record a point taken: as many points as the scratch allowed holds.
    let per_point = std::mem::size_of::<((i64, i64), usize)>();
    let mut every = points.len().saturating_mul(per_point).div_ceil(crate::parallel::scratch_budget().max(1)).max(1);
    loop {
        let mut cells: Vec<((i64, i64), usize)> = Vec::new();
        cells
            .try_reserve_exact(points.len().div_ceil(every))
            .map_err(|_| "not enough memory to file the points for the semivariogram".to_string())?;
        cells.extend((0..points.len()).step_by(every).map(|i| (cell(points[i].0), i)));
        cells.sort_unstable();
        let (mut sum_d, mut sum_sq, mut count) = (vec![0.0; lags], vec![0.0; lags], vec![0_usize; lags]);
        let mut work = 0_usize;
        let mut over = None;
        for (at, &((cx, cy), i)) in cells.iter().enumerate() {
            if at % 4096 == 0 {
                crate::control::check()?;
            }
            let (pi, vi) = points[i];
            // The cells of one column next to each other are one run of the sorted cells.
            for column in cx.saturating_sub(1)..=cx.saturating_add(1) {
                let from = cells.partition_point(|&(c, _)| c < (column, cy.saturating_sub(1)));
                let to = cells.partition_point(|&(c, _)| c <= (column, cy.saturating_add(1)));
                for &(_, j) in &cells[from..to] {
                    work += 1;
                    if j <= i {
                        continue;
                    }
                    let (pj, vj) = points[j];
                    let kx = if geographic { (0.5 * (pi.y + pj.y)).to_radians().cos().abs().max(kx_min) } else { 1.0 };
                    let d = ((pj.x - pi.x) * kx).hypot(pj.y - pi.y);
                    if d > 0.0 && d < reach {
                        let bin = ((d / lag_size) as usize).min(lags - 1);
                        sum_d[bin] += d;
                        sum_sq[bin] += (vi - vj) * (vi - vj);
                        count[bin] += 1;
                    }
                }
            }
            if work > MAX_PAIR_WORK {
                over = Some((at + 1) as f64 / cells.len() as f64);
                break;
            }
        }
        if let Some(done) = over {
            // Pairs grow as the square of the points taken: take few enough for the rest to fit.
            let estimate = work as f64 / done.max(1e-9);
            let more = (estimate / MAX_PAIR_WORK as f64).sqrt().ceil().max(2.0);
            every = every.saturating_mul(more as usize);
            continue;
        }
        let lags = (0..lags)
            .filter(|&k| count[k] > 0)
            .map(|k| Lag { distance: sum_d[k] / count[k] as f64, semivariance: sum_sq[k] / (2.0 * count[k] as f64), pairs: count[k] })
            .collect();
        return Ok(Empirical { lags, every });
    }
}

/// What the user gave of a variogram: held as given while [`fit_variogram`] fits the rest.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Held {
    pub nugget: Option<f64>,
    pub sill: Option<f64>,
    pub range: Option<f64>,
}

/// Cressie's weighted least-squares criterion: each lag's pairs times the squared relative misfit,
/// `Σ N(h) (γ̂(h) / γ(h) − 1)²`. Infinite where the model is zero at a lag.
fn cressie(lags: &[Lag], params: &VariogramParams) -> f64 {
    lags.iter()
        .map(|l| {
            let g = params.semivariance(l.distance);
            if g > 0.0 { l.pairs as f64 * (l.semivariance / g - 1.0).powi(2) } else { f64::INFINITY }
        })
        .sum()
}

/// The nugget and sill that best fit `lags` at range `range` under [`cressie`], with what `held`
/// gives held: the model is `nugget (1 − f) + sill f` with `f` the unit model at the range, linear
/// in both, so each step is a weighted linear fit, its weights taken again from the last fit.
/// `None` when no nugget and sill fit (nugget at least 0, sill above 0 and at least the nugget),
/// as when the weights aren't finite numbers.
fn fit_at_range(lags: &[Lag], model: VariogramModel, held: Held, range: f64) -> Option<VariogramParams> {
    let unit = VariogramParams { model, nugget: 0.0, sill: 1.0, range };
    let f: Vec<f64> = lags.iter().map(|l| unit.semivariance(l.distance)).collect();
    // A lag whose pairs all hold equal values (quantised values, a short lag of a pair or two) has a
    // semivariance of 0: its first weight is taken as a tenth of the largest lag's, so it doesn't
    // outweigh the others and pin the fit there.
    let tiny = lags.iter().map(|l| l.semivariance).fold(0.0_f64, f64::max) * 0.1 + f64::MIN_POSITIVE;
    let mut w: Vec<f64> = lags.iter().map(|l| l.pairs as f64 / l.semivariance.max(tiny).powi(2)).collect();
    let mut best = None;
    for _ in 0..6 {
        let sums = |g: &dyn Fn(usize) -> f64| (0..lags.len()).map(|k| w[k] * g(k)).sum::<f64>();
        let (y, u, v) = (|k: usize| lags[k].semivariance, |k: usize| 1.0 - f[k], |k: usize| f[k]);
        let alone = |basis: &dyn Fn(usize) -> f64, rest: &dyn Fn(usize) -> f64| {
            let den = sums(&|k| basis(k) * basis(k));
            if den > 0.0 { sums(&|k| basis(k) * (y(k) - rest(k))) / den } else { f64::NAN }
        };
        let mut candidates: Vec<(f64, f64)> = Vec::with_capacity(3);
        match (held.nugget, held.sill) {
            (Some(c0), Some(s)) => candidates.push((c0, s)),
            (Some(c0), None) => {
                candidates.push((c0, alone(&v, &|k| c0 * u(k))));
                candidates.push((c0, c0));
            }
            (None, Some(s)) => {
                candidates.push((alone(&u, &|k| s * v(k)), s));
                candidates.push((0.0, s));
                candidates.push((s, s));
            }
            (None, None) => {
                let (uu, uv, vv) = (sums(&|k| u(k) * u(k)), sums(&|k| u(k) * v(k)), sums(&|k| v(k) * v(k)));
                let (uy, vy) = (sums(&|k| u(k) * y(k)), sums(&|k| v(k) * y(k)));
                let det = uu * vv - uv * uv;
                if det.abs() > f64::EPSILON * (uu * vv).abs() {
                    candidates.push(((uy * vv - vy * uv) / det, (vy * uu - uy * uv) / det));
                }
                candidates.push((0.0, alone(&v, &|_| 0.0)));
                // A pure nugget: the same at every lag.
                let flat = sums(&y) / sums(&|_| 1.0);
                candidates.push((flat, flat));
            }
        }
        let feasible = candidates
            .into_iter()
            .filter(|&(c0, s)| c0.is_finite() && s.is_finite() && c0 >= 0.0 && s > 0.0 && s >= c0)
            .map(|(nugget, sill)| VariogramParams { model, nugget, sill, range })
            .filter(|p| cressie(lags, p).is_finite())
            .min_by(|a, b| cressie(lags, a).total_cmp(&cressie(lags, b)));
        let Some(fit) = feasible else { break };
        best = Some(fit);
        w = lags.iter().map(|l| l.pairs as f64 / fit.semivariance(l.distance).max(tiny).powi(2)).collect();
    }
    best
}

/// Fits `model` to `lags` by weighted least squares with Cressie's weights (each lag's pairs over
/// the squared model value), holding what `held` gives. The range is searched from a quarter of
/// the nearest lag to `max_range`. `None` when fewer than three lags hold pairs, the values don't
/// vary, or no nugget and sill fit, so there is nothing to fit.
pub fn fit_variogram(lags: &[Lag], model: VariogramModel, held: Held, max_range: f64) -> Option<VariogramParams> {
    let lags: Vec<Lag> =
        lags.iter().copied().filter(|l| l.pairs > 0 && l.distance.is_finite() && l.distance > 0.0 && l.semivariance.is_finite()).collect();
    if lags.len() < 3 || lags.iter().all(|l| l.semivariance <= 0.0) {
        return None;
    }
    let score = |range: f64| match fit_at_range(&lags, model, held, range) {
        Some(p) => (cressie(&lags, &p), Some(p)),
        None => (f64::INFINITY, None),
    };
    match held.range {
        Some(range) => score(range).1,
        None => {
            let low = lags[0].distance * 0.25;
            let high = max_range.max(low * 2.0);
            const STEPS: usize = 160;
            let at = |i: usize| low * (high / low).powf(i as f64 / (STEPS - 1) as f64);
            let scores: Vec<(f64, Option<VariogramParams>)> = (0..STEPS).map(|i| score(at(i))).collect();
            let i = (0..STEPS).min_by(|&a, &b| scores[a].0.total_cmp(&scores[b].0)).unwrap_or(0);
            // Narrowed down between the steps on either side (golden section, on the log scale).
            let (mut a, mut b) = (at(i.saturating_sub(1)).ln(), at((i + 1).min(STEPS - 1)).ln());
            let golden = (5.0_f64.sqrt() - 1.0) / 2.0;
            for _ in 0..40 {
                let (c, d) = (b - golden * (b - a), a + golden * (b - a));
                if score(c.exp()).0 <= score(d.exp()).0 {
                    b = d;
                } else {
                    a = c;
                }
            }
            let refined = score((0.5 * (a + b)).exp());
            if refined.1.is_some() && refined.0 <= scores[i].0 { refined.1 } else { scores[i].1 }
        }
    }
}

/// One point of a leave-one-out cross-validation: predicted from its neighbours without it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Validated {
    pub at: Coord,
    pub measured: f64,
    pub predicted: f64,
    /// The kriging variance of the prediction.
    pub variance: f64,
}

/// The summary ArcGIS's Cross Validation gives of a [`cross_validate`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrossValidation {
    pub mean: f64,
    pub rms: f64,
    pub mean_standardized: f64,
    pub rms_standardized: f64,
    pub average_standard_error: f64,
    /// Points whose variance is above zero, which the standardized errors are taken over.
    pub standardized: usize,
}

/// Leave-one-out cross-validation: each point predicted, by ordinary kriging with `params` and up
/// to `neighbours` nearest points, from the others. `points` must be finite and apart (as
/// [`kriging`] takes them). Looks at Cancel as it goes. A point whose equations can't be solved is
/// predicted by inverse distance weighting, with the sill as its variance, and the rows don't say so.
pub fn cross_validate(
    points: &[(Coord, f64)],
    params: &VariogramParams,
    neighbours: usize,
    geographic: bool,
) -> Result<Vec<Validated>, String> {
    cross_validate_counting(points, params, neighbours, geographic).map(|(rows, _)| rows)
}

/// [`cross_validate`], and how many points' kriging equations could not be solved.
pub(crate) fn cross_validate_counting(
    points: &[(Coord, f64)],
    params: &VariogramParams,
    neighbours: usize,
    geographic: bool,
) -> Result<(Vec<Validated>, usize), String> {
    if points.len() < 2 {
        return Err("cross-validation needs at least two points with values".into());
    }
    let k = cross_validation_fits(points.len(), neighbours)?;
    // The rows made are held with the index, in the scratch allowed: each with its position up to
    // three times while the threads' rows are put in order (`parallel::try_map_by`): a thread's
    // rows grown by push (up to twice their count), and the rows in order beside them.
    let budget = crate::parallel::scratch_budget();
    let rows = points.len().saturating_mul(3 * std::mem::size_of::<(usize, Validated)>());
    if rows >= budget {
        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "cross-validating {} points needs more than the {budget} bytes of memory this computer allows; run it without crossValidation",
            points.len()
        )));
    }
    let index = crate::knn::KnnIndex::build_with_budget(points, budget - rows)?;
    let unsolved = std::sync::atomic::AtomicUsize::new(0);
    let rows = crate::parallel::try_map_indices(
        points.len(),
        256,
        || (Vec::with_capacity(k + 1), Vec::with_capacity(k + 1), KrigingBuffers::new()),
        |(candidates, near, buffers), i| {
            if i % 256 == 0 {
                crate::control::check()?;
            }
            let (at, measured) = points[i];
            let kx = if geographic { at.y.to_radians().cos().abs().max(1e-6) } else { 1.0 };
            index.nearest(at, kx, k + 1, candidates);
            near.clear();
            near.extend(
                candidates.iter().filter(|c| c.index != i).take(k).filter_map(|c| points.get(c.index).map(|(p, v)| (c.d2.sqrt(), *v, *p))),
            );
            let (predicted, variance, solved) = kriged_or_weighted(at, near, params, kx, buffers);
            if !solved {
                unsolved.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            Ok::<_, String>(Validated { at, measured, predicted, variance })
        },
    )?;
    Ok((rows, unsolved.into_inner()))
}

/// The neighbours [`cross_validate`] takes for `n` points; refused when predicting each of them is
/// more work than kriging takes on one thread (none for a run that can be cancelled), so a run can
/// say so before it makes its rasters.
pub fn cross_validation_fits(n: usize, neighbours: usize) -> Result<usize, String> {
    // None given takes kriging's 12.
    let k = if neighbours == 0 { 12 } else { neighbours }.clamp(2, MAX_NEIGHBOURS).min(n.saturating_sub(1)).max(1);
    let work = n.saturating_mul(crate::knn::query_work(n, k + 1).saturating_add(k * k * k / 3));
    let cap = crate::parallel::work_cap(MAX_KRIGING_WORK, 1);
    if work > cap {
        return Err(format!(
            "cross-validating {n} points with {k} neighbours is too much work, more than the {cap} this computer takes on; run it without crossValidation, or with fewer neighbours{}",
            crate::parallel::UNCAPPED_HINT
        ));
    }
    Ok(k)
}

/// Mean error, root-mean-square error, their standardized forms (each error over its standard
/// error, for the points whose variance is above zero) and the average standard error (the root
/// of the mean variance).
pub fn summarize(rows: &[Validated]) -> CrossValidation {
    let n = rows.len().max(1) as f64;
    let errors = || rows.iter().map(|r| r.predicted - r.measured);
    let (mut standardized, mut sum, mut squares) = (0_usize, 0.0, 0.0);
    for r in rows.iter().filter(|r| r.variance > 0.0) {
        let e = (r.predicted - r.measured) / r.variance.sqrt();
        (standardized, sum, squares) = (standardized + 1, sum + e, squares + e * e);
    }
    let m = standardized.max(1) as f64;
    CrossValidation {
        mean: errors().sum::<f64>() / n,
        rms: (errors().map(|e| e * e).sum::<f64>() / n).sqrt(),
        mean_standardized: sum / m,
        rms_standardized: (squares / m).sqrt(),
        average_standard_error: (rows.iter().map(|r| r.variance.max(0.0)).sum::<f64>() / n).sqrt(),
        standardized,
    }
}

/// Solves a linear system A * x = b of size `n` with Gaussian elimination and partial pivoting.
/// `a` is stored row-major with size `n * n`.
/// Returns false if the matrix is singular or ill-conditioned.
fn solve_linear_system(n: usize, a: &mut [f64], b: &mut [f64], x: &mut [f64]) -> bool {
    if n == 0 || a.len() < n * n || b.len() < n || x.len() < n {
        return false;
    }
    for col in 0..n {
        let mut pivot_row = col;
        let mut max_val = a.get(col * n + col).copied().unwrap_or(0.0).abs();
        for row in (col + 1)..n {
            let val = a.get(row * n + col).copied().unwrap_or(0.0).abs();
            if val > max_val {
                max_val = val;
                pivot_row = row;
            }
        }
        if !max_val.is_finite() || max_val < 1e-12 {
            return false;
        }
        if pivot_row != col {
            for j in 0..n {
                let idx1 = col * n + j;
                let idx2 = pivot_row * n + j;
                a.swap(idx1, idx2);
            }
            b.swap(col, pivot_row);
        }
        let pivot = match a.get(col * n + col).copied() {
            Some(p) if p.abs() >= 1e-12 => p,
            _ => return false,
        };
        for row in (col + 1)..n {
            let factor = a.get(row * n + col).copied().unwrap_or(0.0) / pivot;
            if !factor.is_finite() {
                return false;
            }
            for j in col..n {
                let col_val = a.get(col * n + j).copied().unwrap_or(0.0);
                if let Some(target) = a.get_mut(row * n + j) {
                    *target -= factor * col_val;
                }
            }
            let b_col = b.get(col).copied().unwrap_or(0.0);
            if let Some(b_target) = b.get_mut(row) {
                *b_target -= factor * b_col;
            }
        }
    }
    // Back substitution
    for i in (0..n).rev() {
        let mut sum = b.get(i).copied().unwrap_or(0.0);
        for j in (i + 1)..n {
            let a_val = a.get(i * n + j).copied().unwrap_or(0.0);
            let x_val = x.get(j).copied().unwrap_or(0.0);
            sum -= a_val * x_val;
        }
        let diag = a.get(i * n + i).copied().unwrap_or(0.0);
        if !diag.is_finite() || diag.abs() < 1e-12 {
            return false;
        }
        if let Some(x_target) = x.get_mut(i) {
            *x_target = sum / diag;
        }
    }
    true
}

/// Performs Ordinary Kriging interpolation for a query point given its nearest neighbors.
/// `near`: slice of `(distance, value, point_coord)` sorted or unsorted.
/// `kx`: cosine of query latitude for metric consistency across both system sides (1 in a
/// projected system).
/// `buffers`: reusable linear system buffers to eliminate per-pixel heap allocations.
/// Returns `(predicted_value, estimation_variance)`: the inverse distance weighting of `near` and
/// the sill when the equations can't be solved, which the pair doesn't say.
pub fn ordinary_kriging_point(
    query: Coord,
    near: &[(f64, f64, Coord)],
    params: &VariogramParams,
    kx: f64,
    buffers: &mut KrigingBuffers,
) -> (f64, f64) {
    let (value, variance, _) = kriged_or_weighted(query, near, params, kx, buffers);
    (value, variance)
}

/// [`ordinary_kriging_point`], and whether its equations could be solved: when not, the value is
/// the inverse distance weighting of `near` and the variance the sill, for the caller to count
/// ([`unsolved_text`]).
fn kriged_or_weighted(
    query: Coord,
    near: &[(f64, f64, Coord)],
    params: &VariogramParams,
    kx: f64,
    buffers: &mut KrigingBuffers,
) -> (f64, f64, bool) {
    if near.is_empty() {
        return (0.0, params.sill, true);
    }
    // Exact interpolator: if on or extremely close to a sample point, return its value exactly.
    // Check both metric distance and raw coordinate proximity so high latitudes don't false-trigger.
    if let Some((_, exact_val, _)) =
        near.iter().find(|(d, _, p)| *d < 1e-10 && (p.x - query.x).abs() < 1e-8 && (p.y - query.y).abs() < 1e-8)
    {
        return (*exact_val, 0.0, true);
    }

    let k = near.len().min(32);
    let m = k + 1; // system size (k weights + 1 Lagrange multiplier)

    // Solve with gamma / scale so the pivot tolerance does not depend on the data's units.
    // Weights are invariant; the Lagrange multiplier scales by `scale`.
    let scale = {
        let s = params.sill.max(params.nugget);
        if s.is_finite() && s > 0.0 { s } else { 1.0 }
    };

    for i in 0..k {
        let (di, _, pi) = match near.get(i) {
            Some(n) => *n,
            None => continue,
        };
        for j in 0..k {
            let (_, _, pj) = match near.get(j) {
                Some(n) => *n,
                None => continue,
            };
            let dx = (pi.x - pj.x) * kx;
            let dy = pi.y - pj.y;
            let hij = (dx * dx + dy * dy).sqrt();
            let gamma = params.semivariance(hij);
            if let Some(cell) = buffers.a_mat.get_mut(i * m + j) {
                *cell = gamma / scale;
            }
        }
        // Constraint: sum(w_i) = 1
        if let Some(cell) = buffers.a_mat.get_mut(i * m + k) {
            *cell = 1.0;
        }
        if let Some(cell) = buffers.a_mat.get_mut(k * m + i) {
            *cell = 1.0;
        }
        // Right hand side: gamma(h_i0) / scale
        let gamma_0 = params.semivariance(di);
        if let Some(b_val) = buffers.b_vec.get_mut(i) {
            *b_val = gamma_0 / scale;
        }
    }
    // A_mat[k, k] = 0.0
    if let Some(cell) = buffers.a_mat.get_mut(k * m + k) {
        *cell = 0.0;
    }
    // b_vec[k] = 1.0
    if let Some(b_val) = buffers.b_vec.get_mut(k) {
        *b_val = 1.0;
    }

    if solve_linear_system(m, &mut buffers.a_mat[..m * m], &mut buffers.b_vec[..m], &mut buffers.solution[..m]) {
        let mut est = 0.0;
        let mut variance = buffers.solution.get(k).copied().unwrap_or(0.0) * scale; // Lagrange multiplier μ

        for i in 0..k {
            let w = buffers.solution.get(i).copied().unwrap_or(0.0);
            let (_, val, _) = near.get(i).copied().unwrap_or((0.0, 0.0, query));
            est += w * val;
            let gamma_0 = params.semivariance(near.get(i).map(|(d, _, _)| *d).unwrap_or(0.0));
            variance += w * gamma_0;
        }

        // Clamp negative numerical rounding in variance
        let variance = if variance.is_finite() && variance > 0.0 { variance } else { 0.0 };
        (est, variance, true)
    } else {
        // Fallback to IDW when the matrix is singular (e.g. collinear points or duplicate coords)
        let nearest = near.iter().map(|(d, _, _)| *d).fold(f64::INFINITY, f64::min);
        let (num, den) = near.iter().fold((0.0, 0.0), |(n, d), (dist, val, _)| {
            let wgt = if *dist > 1e-12 { (nearest / dist).powi(2) } else { 1.0 };
            (n + wgt * val, d + wgt)
        });
        let fallback_est = if den > 0.0 { num / den } else { near.first().map(|(_, v, _)| *v).unwrap_or(0.0) };
        (fallback_est, params.sill, false)
    }
}

/// What a loss says of `which`, a count of cells or points whose kriging equations could not be
/// solved.
pub(crate) fn unsolved_text(which: &str) -> String {
    format!(
        "{which} could not be kriged, as their kriging equations could not be solved: each takes the inverse distance weighting of its nearest points instead, with the sill as its variance"
    )
}

/// Ordinary Kriging interpolation of point values onto a raster grid in `crs`. The points, extent,
/// cell size and variogram range are in `crs`: degrees for longitude/latitude, where east-west
/// distances shrink with latitude, or the projected system's units, where they are measured as
/// they are. Returns a 2-band raster:
/// - Band 1: Prediction
/// - Band 2: Variance
pub fn kriging(
    points: &[(Coord, f64)],
    extent: &Extent,
    cell: f64,
    params: &VariogramParams,
    neighbours: usize,
    name: &str,
    crs: Crs,
) -> Result<Raster, String> {
    kriging_on(None, points, extent, cell, params, neighbours, name, crs)
}

/// The most nearest points [`kriging`] uses for a cell: solving the `(k + 1) × (k + 1)` kriging
/// system grows as `k³`.
pub const MAX_NEIGHBOURS: usize = 32;

/// [`kriging`] on `threads` threads, or as many as its work calls for.
fn kriging_on(
    threads: Option<usize>,
    points: &[(Coord, f64)],
    extent: &Extent,
    cell: f64,
    params: &VariogramParams,
    neighbours: usize,
    name: &str,
    crs: Crs,
) -> Result<Raster, String> {
    let finite = crate::knn::filter_finite_points(points, crate::parallel::scratch_budget())?;
    let points: &[(Coord, f64)] = &finite.points;
    if points.len() < 2 {
        return Err(match finite.left_out_summary() {
            Some(why) => format!("kriging needs at least two points with values ({why})"),
            None => "kriging needs at least two points with values".into(),
        });
    }
    crate::rasterops::usable_cell(cell, crs)?;
    if extent.is_empty() {
        return Err("the area to interpolate over is empty".into());
    }
    let (w, h, top, pole_note) = crate::rasterops::grid_over(extent, cell, crs);
    if w.saturating_mul(h) > max_pixels() / 4 {
        return Err(crate::rasterops::grid_budget_error(w, h, max_pixels() / 4));
    }
    let geographic = crs.is_geographic();
    let k = if neighbours == 0 { 12.min(points.len()) } else { neighbours.clamp(2, points.len().min(MAX_NEIGHBOURS)) };
    let k3 = (k * k * k) / 3;
    let work_per_cell = crate::knn::query_work(points.len(), k).saturating_add(k3);
    // The cells' work: the index build is the same at any cell size, so the cap (and the larger
    // cell size it suggests) and the automatic cell size count only this.
    let work = w.saturating_mul(h).saturating_mul(work_per_cell);

    // Each row on its own, on several threads when the work is large (#1252), and as many times
    // the work (#1291); the spatial index is built once and shared across threads, so each thread
    // only holds k candidates and its small linear-system buffers.
    // The filtered copy of the points, when there is one, stays alive with the index.
    let index_bytes = crate::knn::index_bytes(points.len()).saturating_add(finite.retained_bytes());
    let per_thread_scratch = k
        .saturating_mul(std::mem::size_of::<crate::knn::Candidate>().saturating_add(std::mem::size_of::<(f64, f64, Coord)>()))
        .saturating_add(std::mem::size_of::<KrigingBuffers>() + KrigingBuffers::HEAP_BYTES);
    let budget = crate::parallel::scratch_budget();
    if index_bytes.saturating_add(per_thread_scratch) > budget {
        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "not enough memory to index {} points (needs about {} MiB, more than this computer's {} MiB scratch budget); filter or clip the points first",
            points.len(),
            index_bytes.saturating_add(per_thread_scratch).div_ceil(1 << 20),
            budget / (1 << 20),
        )));
    }
    let remaining_budget = budget.saturating_sub(index_bytes);
    let threads = threads.unwrap_or_else(|| {
        crate::parallel::threads_for_rows(h, work, per_thread_scratch).min(1 + remaining_budget / per_thread_scratch.max(1))
    });
    let cap = crate::parallel::work_cap(MAX_KRIGING_WORK, threads);
    if work > cap {
        return Err(format!(
            "{w} × {h} cells from {} points is too much work, more than the {cap} this computer takes on {threads} thread(s); use a larger cell size{}",
            points.len(),
            crate::parallel::UNCAPPED_HINT
        ));
    }
    let index = crate::knn::KnnIndex::build_with_budget(points, budget)?;
    let scratch = || {
        (
            Vec::<crate::knn::Candidate>::with_capacity(k),
            Vec::<(f64, f64, Coord)>::with_capacity(k),
            KrigingBuffers::new(),
            crate::control::Pace::default(),
        )
    };
    let (mut pred_data, mut var_data) = (crate::rasterops::new_band(w, h, NODATA)?, crate::rasterops::new_band(w, h, NODATA)?);
    let rows = pred_data.chunks_mut(w).zip(var_data.chunks_mut(w));
    let (past_pred, past_var) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
    // Neighbours the index named that `points` doesn't hold: none, as it was built on them, but
    // one would leave a cell short of a neighbour, so it fails the run.
    let unfound = std::sync::atomic::AtomicUsize::new(0);
    let unsolved = std::sync::atomic::AtomicUsize::new(0);
    crate::control::begin(h);
    crate::parallel::for_each_row(
        rows,
        threads,
        scratch,
        |(candidates, near, buffers, pace), row, (pred, var): (&mut [f32], &mut [f32])| {
            // East-west degrees shrink with latitude; a projected system's units don't.
            let kx = if geographic { (top - (row as f64 + 0.5) * cell).to_radians().cos().abs().max(1e-6) } else { 1.0 };
            for (col, (pred, var)) in pred.iter_mut().zip(var.iter_mut()).enumerate() {
                let c = Coord::new(extent.min_x + (col as f64 + 0.5) * cell, top - (row as f64 + 0.5) * cell);
                let visited = index.nearest(c, kx, k, candidates);
                // A wide row of many points takes long without a cap: Cancel is looked at within it.
                if pace.stop(visited.saturating_add(k3)) {
                    return;
                }
                near.clear();
                near.extend(candidates.iter().filter_map(|cand| {
                    let found = points.get(cand.index).map(|(p, v)| (cand.d2.sqrt(), *v, *p));
                    if found.is_none() {
                        unfound.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    found
                }));

                let (val, var_est, solved) = kriged_or_weighted(c, near, params, kx, buffers);
                if !solved {
                    unsolved.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                // Each band counted on its own, so its note says which output lost the values.
                *pred = crate::rasterops::stored_counting(val, &past_pred);
                *var = crate::rasterops::stored_counting(var_est, &past_var);
            }
        },
    )?;
    if let n @ 1.. = unfound.into_inner() {
        return Err(format!("Kriging: {n} nearest-point lookups found no point; nothing was made"));
    }

    let gt = GeoTransform { origin_x: extent.min_x, origin_y: top, pixel_width: cell, pixel_height: -cell };
    let mut r = Raster::new(name, w as u32, h as u32, vec![pred_data, var_data], gt, crs, Some(NODATA as f64), ColorHint::Gray, "Float32")
        .map_err(|e| e.to_string())?;
    finite.push_losses(&mut r);
    r.lost.extend(pole_note.map(|n| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedCells, n)));
    if let n @ 1.. = unsolved.into_inner() {
        let text = unsolved_text(&format!("{name} and {name}_variance: {n} of {} cell(s)", w * h));
        r.lost.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::ApproximatedKrigingFallback, text));
    }
    // Named as the tool names its two outputs: the prediction, and `{name}_variance`.
    for (band, past) in [(name.to_string(), past_pred), (format!("{name}_variance"), past_var)] {
        if let Some(note) = crate::rasterops::past_f32_note(past.into_inner()) {
            r.lost.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, format!("{band}: {note}")));
        }
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 150 points over 50 × 50 km with values drawn from a spherical variogram (nugget 1, partial
    /// sill 4, range 15 km), as in #4523: from a fixed seed, the covariance's Cholesky factor times
    /// standard normal draws, around 10.
    fn drawn(seed: u64) -> (Vec<(Coord, f64)>, VariogramParams) {
        let truth = VariogramParams { model: VariogramModel::Spherical, nugget: 1.0, sill: 5.0, range: 15_000.0 };
        let mut state = seed;
        let mut uniform = move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((state >> 11) as f64 + 0.5) / (1_u64 << 53) as f64
        };
        let n = 150;
        let at: Vec<Coord> = (0..n).map(|_| Coord::new(uniform() * 50_000.0, uniform() * 50_000.0)).collect();
        let mut l = vec![0.0; n * n];
        for i in 0..n {
            for j in 0..=i {
                let c = if i == j { truth.sill } else { truth.sill - truth.semivariance((at[i].x - at[j].x).hypot(at[i].y - at[j].y)) };
                let s = c - (0..j).map(|k| l[i * n + k] * l[j * n + k]).sum::<f64>();
                l[i * n + j] = if i == j { s.max(0.0).sqrt() } else { s / l[j * n + j] };
            }
        }
        let z: Vec<f64> = (0..n).map(|_| (-2.0 * uniform().ln()).sqrt() * (std::f64::consts::TAU * uniform()).cos()).collect();
        ((0..n).map(|i| (at[i], 10.0 + (0..=i).map(|k| l[i * n + k] * z[k]).sum::<f64>())).collect(), truth)
    }

    /// `model` fitted to `points` as the tool fits it: the default lags over the points' extent.
    fn fit_of(points: &[(Coord, f64)], model: VariogramModel, held: Held) -> Option<VariogramParams> {
        let mut extent = Extent::EMPTY;
        points.iter().for_each(|(c, _)| extent.expand(*c));
        let lag = default_lag_size(&extent, points.len(), 1.0, DEFAULT_LAGS);
        let found = empirical_semivariogram(points, lag, DEFAULT_LAGS, false).unwrap();
        assert_eq!(found.every, 1);
        fit_variogram(&found.lags, model, held, 3.0 * lag * DEFAULT_LAGS as f64)
    }

    /// The seed [`drawn`] draws the case of #4523 with: one realization, picked so its empirical
    /// semivariogram is a fair sample of the variogram it was drawn from.
    const SEED: u64 = 6;

    /// #4523: fitted to the points' empirical semivariogram, the variogram is near the one the
    /// values were drawn from (nugget 1, sill 5, range 15 km), not the fixed rules'.
    #[test]
    fn the_fitted_variogram_is_near_the_one_the_values_were_drawn_from() {
        let (points, truth) = drawn(SEED);
        let fit = fit_of(&points, VariogramModel::Spherical, Held::default()).unwrap();
        assert!((0.5..=1.5).contains(&fit.nugget), "{fit:?}");
        assert!((fit.sill / truth.sill - 1.0).abs() <= 0.3, "{fit:?}");
        assert!((fit.range / truth.range - 1.0).abs() <= 0.3, "{fit:?}");
        let mut extent = Extent::EMPTY;
        points.iter().for_each(|(c, _)| extent.expand(*c));
        let rule = auto_variogram(&points, &extent, VariogramModel::Spherical);
        assert!(rule.nugget == 0.0 && (rule.range / truth.range - 1.0).abs() > 0.3, "{rule:?}");
    }

    /// #4523: leave-one-out with the fitted variogram gives standardized errors near 1 and an RMS
    /// within 0.02 of the true variogram's.
    #[test]
    fn cross_validation_with_the_fitted_variogram_is_calibrated() {
        let (points, truth) = drawn(SEED);
        let fit = fit_of(&points, VariogramModel::Spherical, Held::default()).unwrap();
        let rows = cross_validate(&points, &fit, 12, false).unwrap();
        assert_eq!(rows.len(), 150);
        assert!(rows.iter().zip(&points).all(|(r, p)| r.at == p.0 && r.measured == p.1 && r.variance > 0.0));
        let cv = summarize(&rows);
        assert_eq!(cv.standardized, 150);
        assert!((0.9..=1.1).contains(&cv.rms_standardized), "{cv:?}");
        let true_cv = summarize(&cross_validate(&points, &truth, 12, false).unwrap());
        assert!((cv.rms - true_cv.rms).abs() <= 0.02, "{cv:?} {true_cv:?}");
        // A point is never its own neighbour: one far from the rest is predicted from them.
        let mut lone = points.clone();
        lone.push((Coord::new(1e7, 1e7), 1000.0));
        let last = *cross_validate(&lone, &fit, 12, false).unwrap().last().unwrap();
        assert!(last.predicted < 100.0, "{last:?}");
    }

    /// #4523: values the user gave are held as given; the rest is fitted.
    #[test]
    fn values_given_are_held_and_the_rest_fitted() {
        let (points, _) = drawn(SEED);
        let all = Held { nugget: Some(0.25), sill: Some(7.0), range: Some(9_000.0) };
        let held = fit_of(&points, VariogramModel::Exponential, all).unwrap();
        assert_eq!((held.model, held.nugget, held.sill, held.range), (VariogramModel::Exponential, 0.25, 7.0, 9_000.0));
        let nugget = fit_of(&points, VariogramModel::Spherical, Held { nugget: Some(2.0), ..Held::default() }).unwrap();
        assert_eq!(nugget.nugget, 2.0);
        assert!(nugget.sill > 2.0 && nugget.range > 0.0, "{nugget:?}");
        let range = fit_of(&points, VariogramModel::Spherical, Held { range: Some(20_000.0), ..Held::default() }).unwrap();
        assert_eq!(range.range, 20_000.0);
    }

    /// #4523: nothing to fit, so `None`: fewer than three lags holding pairs, or values that don't
    /// vary.
    /// A short lag whose pairs all hold equal values has a semivariance of 0: its first weight doesn't
    /// pin the fit there (claude-review on #4977). With it at 250 m, of 200 pairs, under a Gaussian
    /// model of nugget 1, sill 5 and range 15 km, the fit had nugget 0 and range 3.6 km.
    #[test]
    fn a_lag_of_equal_values_does_not_pin_the_nugget() {
        let truth = VariogramParams { model: VariogramModel::Gaussian, nugget: 1.0, sill: 5.0, range: 15_000.0 };
        let mut lags: Vec<Lag> = (1..=12)
            .map(|k| {
                let distance = 2_000.0 * k as f64 - 1_000.0;
                let noise = 1.0 + 0.05 * ((k * 7 % 5) as f64 - 2.0);
                Lag { distance, semivariance: truth.semivariance(distance) * noise, pairs: 100 + 30 * k }
            })
            .collect();
        lags.insert(0, Lag { distance: 250.0, semivariance: 0.0, pairs: 200 });
        let fitted = fit_variogram(&lags, VariogramModel::Gaussian, Held::default(), 72_000.0);
        assert!(fitted.is_some_and(|f| f.nugget > 0.2 && (f.range / 15_000.0 - 1.0).abs() < 0.1), "{fitted:?}");
        // No neighbours given takes kriging's 12.
        assert_eq!(cross_validation_fits(100, 0), Ok(12));
        assert_eq!(cross_validation_fits(5, 0), Ok(4));
    }

    #[test]
    fn nothing_to_fit_gives_none() {
        let lag = |distance: f64, semivariance: f64| Lag { distance, semivariance, pairs: 4 };
        assert!(fit_variogram(&[lag(1.0, 1.0), lag(2.0, 2.0)], VariogramModel::Spherical, Held::default(), 10.0).is_none());
        assert!(fit_variogram(&[lag(1.0, 1.0), lag(2.0, 2.0), lag(3.0, 2.5)], VariogramModel::Spherical, Held::default(), 10.0).is_some());
        let flat: Vec<(Coord, f64)> = (0..40).map(|i| (Coord::new(f64::from(i % 7) * 10.0, f64::from(i / 7) * 10.0), 5.0)).collect();
        assert!(fit_of(&flat, VariogramModel::Spherical, Held::default()).is_none());
    }

    /// The cells find every pair a full comparison of the points finds: negative coordinates, pairs
    /// across the cells' edges, and degrees, where east-west distances shrink with latitude.
    #[test]
    fn the_cells_find_the_pairs_a_full_comparison_finds() {
        let mut state = 7_u64;
        let mut uniform = move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((state >> 11) as f64 + 0.5) / (1_u64 << 53) as f64
        };
        for geographic in [false, true] {
            let points: Vec<(Coord, f64)> = (0..400)
                .map(|_| {
                    let c = if geographic {
                        Coord::new(uniform() * 40.0 - 20.0, uniform() * 150.0 - 75.0)
                    } else {
                        Coord::new(uniform() * 200.0 - 100.0, uniform() * 200.0 - 100.0)
                    };
                    (c, uniform() * 10.0)
                })
                .collect();
            let (lag, lags) = if geographic { (1.5, 5) } else { (7.0, 4) };
            let (mut count, mut squares) = (vec![0_usize; lags], vec![0.0; lags]);
            for (i, a) in points.iter().enumerate() {
                for b in &points[i + 1..] {
                    let kx = if geographic { (0.5 * (a.0.y + b.0.y)).to_radians().cos().abs() } else { 1.0 };
                    let d = ((b.0.x - a.0.x) * kx).hypot(b.0.y - a.0.y);
                    if d > 0.0 && d < lag * lags as f64 {
                        let k = ((d / lag) as usize).min(lags - 1);
                        count[k] += 1;
                        squares[k] += (a.1 - b.1).powi(2);
                    }
                }
            }
            let found = empirical_semivariogram(&points, lag, lags, geographic).unwrap();
            let expected: Vec<(usize, f64)> =
                (0..lags).filter(|&k| count[k] > 0).map(|k| (count[k], squares[k] / (2.0 * count[k] as f64))).collect();
            assert_eq!(found.lags.len(), expected.len(), "{geographic}");
            assert!(count.iter().sum::<usize>() > 1000, "{count:?}");
            for (l, (pairs, semivariance)) in found.lags.iter().zip(expected) {
                assert_eq!(l.pairs, pairs, "{geographic}");
                assert!((l.semivariance - semivariance).abs() < 1e-9 * semivariance.max(1.0), "{geographic}");
            }
        }
    }

    /// The empirical semivariogram's lags: Matheron's estimator, each pair in the lag its distance
    /// falls in, none past the last.
    #[test]
    fn the_empirical_semivariogram_bins_pairs_by_distance() {
        let points = [(Coord::new(0.0, 0.0), 0.0), (Coord::new(1.5, 0.0), 2.0), (Coord::new(0.0, 2.5), 4.0)];
        let found = empirical_semivariogram(&points, 1.0, 3, false).unwrap();
        // Pairs 1.5 apart (in lag 1) and 2.5 apart (in lag 2); the third is √8.5 ≈ 2.92 apart (lag 2).
        assert_eq!(found.every, 1);
        assert_eq!(found.lags.len(), 2);
        assert_eq!((found.lags[0].pairs, found.lags[0].semivariance), (1, 2.0));
        assert_eq!(found.lags[1].pairs, 2);
        assert!((found.lags[1].semivariance - (16.0 + 4.0) / 4.0).abs() < 1e-12);
        assert!((found.lags[1].distance - (2.5 + 8.5_f64.sqrt()) / 2.0).abs() < 1e-12);
        assert!(empirical_semivariogram(&points, 0.0, 3, false).is_err());
    }

    /// A run past one thread's work is refused where nothing can stop it, and taken on by a run
    /// that can be cancelled (#1291 step 2).
    #[test]
    fn kriging_past_the_cap_runs_only_when_it_can_be_cancelled() {
        // 500 × 500 cells from 300 points (and 12 neighbours): about 220 million units, past one
        // thread's 40 million.
        let pts: Vec<(Coord, f64)> =
            (0..300).map(|i| (Coord::new((i % 20) as f64 / 2.0, 40.0 + (i / 20) as f64 / 1.5), i as f64)).collect();
        let extent = Extent::new(0.0, 40.0, 10.0, 50.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        let e = kriging_on(Some(1), &pts, &extent, 0.02, &params, 12, "k", Crs::LonLat).unwrap_err();
        assert!(e.contains("too much work") && e.contains("on 1 thread(s)"), "{e}");
        let run = crate::control::Control::stoppable();
        run.cancel();
        let _installed = crate::control::install(Some(run));
        assert_eq!(kriging_on(Some(1), &pts, &extent, 0.02, &params, 12, "k", Crs::LonLat).unwrap_err(), crate::control::CANCELLED);
    }

    #[test]
    fn test_exact_interpolation_at_sample_points() {
        let sample_pts = vec![
            (Coord::new(0.0, 0.0), 10.0),
            (Coord::new(10.0, 0.0), 20.0),
            (Coord::new(0.0, 10.0), 30.0),
            (Coord::new(10.0, 10.0), 40.0),
            (Coord::new(5.0, 5.0), 25.0),
        ];
        let extent = Extent::new(0.0, 0.0, 10.0, 10.0);
        let params = auto_variogram(&sample_pts, &extent, VariogramModel::Spherical);
        let mut buffers = KrigingBuffers::new();

        for (pt, expected_val) in &sample_pts {
            let mut near: Vec<(f64, f64, Coord)> =
                sample_pts.iter().map(|(p, v)| (((p.x - pt.x).powi(2) + (p.y - pt.y).powi(2)).sqrt(), *v, *p)).collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));

            let (val, var) = ordinary_kriging_point(*pt, &near, &params, 1.0, &mut buffers);
            assert!((val - expected_val).abs() < 1e-6, "Kriging at sample point {:?} gave {}, expected {}", pt, val, expected_val);
            assert!(var.abs() < 1e-6, "Variance at sample point {:?} was {}, expected 0.0", pt, var);
        }
    }

    #[test]
    fn test_planar_surface_reconstruction_accuracy() {
        // True function: z = 5.0 + 2.0*x + 3.0*y
        let f = |x: f64, y: f64| 5.0 + 2.0 * x + 3.0 * y;

        let mut pts = Vec::new();
        for i in 0..5 {
            for j in 0..5 {
                let x = i as f64 * 2.0;
                let y = j as f64 * 2.0;
                pts.push((Coord::new(x, y), f(x, y)));
            }
        }
        let _extent = Extent::new(0.0, 0.0, 8.0, 8.0);
        let params = VariogramParams { model: VariogramModel::Spherical, nugget: 0.0, sill: 50.0, range: 12.0 };
        let mut buffers = KrigingBuffers::new();

        // Test at intermediate points not in the training set
        let test_coords = vec![Coord::new(1.0, 1.0), Coord::new(3.0, 3.0), Coord::new(5.0, 1.0), Coord::new(3.0, 5.0)];

        for query in test_coords {
            let mut near: Vec<(f64, f64, Coord)> =
                pts.iter().map(|(p, v)| (((p.x - query.x).powi(2) + (p.y - query.y).powi(2)).sqrt(), *v, *p)).collect();
            near.sort_by(|a, b| a.0.total_cmp(&b.0));

            // With the 4 closest symmetric neighbors, Ordinary Kriging reproduces the plane with sub-millimeter precision
            let mut near_4 = near.clone();
            near_4.truncate(4);
            let (val_4, _) = ordinary_kriging_point(query, &near_4, &params, 1.0, &mut buffers);
            let expected = f(query.x, query.y);
            assert!((val_4 - expected).abs() < 1e-4, "4-neighbor query at {:?}: predicted {}, expected {}", query, val_4, expected);

            // With 12 neighbors, smoothing bias on an un-detrended ramp is within 1.5% relative error
            near.truncate(12);
            let (val, var) = ordinary_kriging_point(query, &near, &params, 1.0, &mut buffers);
            let error = (val - expected).abs();
            assert!(error < 0.75, "12-neighbor query at {:?}: predicted {}, expected {}, error {}", query, val, expected, error);
            assert!(var >= 0.0, "Variance should be non-negative: {}", var);
        }
    }

    /// Rows made on several threads give the same surfaces, bit for bit, as one thread (#1252).
    #[test]
    fn kriging_on_several_threads_is_kriging_on_one() {
        let pts: Vec<(Coord, f64)> = (0..300)
            .map(|i| {
                let (x, y) = ((i * 37 % 300) as f64 / 30.0, (i * 91 % 300) as f64 / 30.0);
                (Coord::new(x, 40.0 + y), (x * 1.3).sin() * 100.0 + y * 7.0)
            })
            .collect();
        let extent = Extent::new(0.0, 40.0, 10.0, 50.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        let one = kriging_on(Some(1), &pts, &extent, 0.2, &params, 12, "k", Crs::LonLat).unwrap();
        for threads in [2, 7, 16] {
            let many = kriging_on(Some(threads), &pts, &extent, 0.2, &params, 12, "k", Crs::LonLat).unwrap();
            for (a, b) in one.bands.iter().zip(&many.bands) {
                assert!(a.data.iter().map(|v| v.to_bits()).eq(b.data.iter().map(|v| v.to_bits())), "{threads} threads");
            }
        }
    }

    #[test]
    fn test_high_latitude_metric_consistency() {
        let lat = 60.0;
        let pts = vec![(Coord::new(0.0, lat), 10.0), (Coord::new(1.0, lat), 20.0), (Coord::new(0.0, lat + 1.0), 30.0)];
        let extent = Extent::new(0.0, lat, 1.0, lat + 1.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        let r = kriging(&pts, &extent, 0.25, &params, 3, "kriging_hi_lat", Crs::LonLat).unwrap();
        assert_eq!(r.bands.len(), 2);
        for band in &r.bands {
            for v in &band.data {
                assert!(r.is_valid(*v));
            }
        }
    }

    #[test]
    fn test_variogram_models_monotonicity_and_sill() {
        let models = [VariogramModel::Spherical, VariogramModel::Exponential, VariogramModel::Gaussian];
        for model in models {
            let p = VariogramParams { model, nugget: 1.0, sill: 10.0, range: 5.0 };
            assert_eq!(p.semivariance(0.0), 0.0);
            assert!(p.semivariance(1.0) > 0.0);
            assert!(p.semivariance(3.0) >= p.semivariance(1.0));
            // Beyond range
            let beyond = p.semivariance(10.0);
            assert!((beyond - 10.0).abs() < 0.1, "{:?} at 10.0 was {}", model, beyond);
        }
    }

    #[test]
    fn test_kriging_raster_output_has_two_bands() {
        let pts =
            vec![(Coord::new(0.0, 0.0), 10.0), (Coord::new(2.0, 0.0), 20.0), (Coord::new(0.0, 2.0), 15.0), (Coord::new(2.0, 2.0), 25.0)];
        let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        let r = kriging(&pts, &extent, 0.5, &params, 4, "test_kriging", Crs::LonLat).unwrap();
        assert_eq!(r.bands.len(), 2, "Kriging should produce Prediction and Variance bands");
        assert_eq!(r.width, 4);
        assert_eq!(r.height, 4);
        // All cells should be valid finite values
        for band in &r.bands {
            for v in &band.data {
                assert!(r.is_valid(*v));
            }
        }
    }

    #[test]
    fn test_hostile_inputs_never_panic() {
        let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
        let params = VariogramParams { model: VariogramModel::Spherical, nugget: 0.0, sill: 1.0, range: 1.0 };
        // Less than 2 points
        assert!(kriging(&[], &extent, 0.5, &params, 4, "t", Crs::LonLat).is_err());
        assert!(kriging(&[(Coord::new(0.0, 0.0), 1.0)], &extent, 0.5, &params, 4, "t", Crs::LonLat).is_err());
        // Negative / invalid cell size
        let pts = vec![(Coord::new(0.0, 0.0), 1.0), (Coord::new(1.0, 1.0), 2.0)];
        assert!(kriging(&pts, &extent, -1.0, &params, 4, "t", Crs::LonLat).is_err());
        assert!(kriging(&pts, &extent, 0.0, &params, 4, "t", Crs::LonLat).is_err());
        assert!(kriging(&pts, &extent, f64::NAN, &params, 4, "t", Crs::LonLat).is_err());
        // Empty extent
        assert!(kriging(&pts, &Extent::EMPTY, 0.5, &params, 4, "t", Crs::LonLat).is_err());
    }

    #[test]
    fn test_kriging_scale_invariance_with_small_values() {
        let pts =
            vec![(Coord::new(0.0, 0.0), 10.0), (Coord::new(2.0, 0.0), 20.0), (Coord::new(0.0, 2.0), 15.0), (Coord::new(2.0, 2.0), 25.0)];
        let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        let r_orig = kriging(&pts, &extent, 0.5, &params, 4, "orig", Crs::LonLat).unwrap();

        let scale = 1e-6_f64;
        let scaled_pts: Vec<(Coord, f64)> = pts.iter().map(|(c, v)| (*c, v * scale)).collect();
        let scaled_params = auto_variogram(&scaled_pts, &extent, VariogramModel::Spherical);
        let r_scaled = kriging(&scaled_pts, &extent, 0.5, &scaled_params, 4, "scaled", Crs::LonLat).unwrap();

        for (v_orig, v_scaled) in r_orig.bands[0].data.iter().zip(&r_scaled.bands[0].data) {
            let expected = *v_orig * (scale as f32);
            assert!((*v_scaled - expected).abs() <= 1e-10, "scaled {v_scaled} vs expected {expected}");
        }

        let scale_sq = (scale * scale) as f32;
        for (v_orig, v_scaled) in r_orig.bands[1].data.iter().zip(&r_scaled.bands[1].data) {
            let expected = *v_orig * scale_sq;
            assert!((*v_scaled - expected).abs() <= 1e-12, "variance {v_scaled} vs expected {expected}");
        }
    }

    /// Brute-force reference for `kriging_on` with the same `(d2, index)` tie-breaking.
    fn kriging_brute_force(
        points: &[(Coord, f64)],
        extent: &Extent,
        cell: f64,
        params: &VariogramParams,
        neighbours: usize,
        crs: Crs,
    ) -> (Vec<f32>, Vec<f32>) {
        let (w, h) = ((extent.width() / cell).ceil().max(1.0) as usize, (extent.height() / cell).ceil().max(1.0) as usize);
        let k = if neighbours == 0 { 12.min(points.len()) } else { neighbours.clamp(2, points.len().min(MAX_NEIGHBOURS)) };
        let geographic = crs.is_geographic();
        let (mut pred, mut var) = (vec![NODATA; w * h], vec![NODATA; w * h]);
        let mut buffers = KrigingBuffers::new();
        let mut dists: Vec<(f64, usize)> = Vec::with_capacity(points.len());
        let mut near: Vec<(f64, f64, Coord)> = Vec::with_capacity(k);
        let dummy = std::sync::atomic::AtomicUsize::new(0);
        for row in 0..h {
            let kx = if geographic { (extent.max_y - (row as f64 + 0.5) * cell).to_radians().cos().abs().max(1e-6) } else { 1.0 };
            for col in 0..w {
                let c = Coord::new(extent.min_x + (col as f64 + 0.5) * cell, extent.max_y - (row as f64 + 0.5) * cell);
                dists.clear();
                dists.extend(points.iter().enumerate().map(|(i, (p, _))| {
                    let dx = (p.x - c.x) * kx;
                    let dy = p.y - c.y;
                    (dx * dx + dy * dy, i)
                }));
                if k < dists.len() {
                    dists.select_nth_unstable_by(k - 1, |a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    dists.truncate(k);
                }
                dists.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                near.clear();
                near.extend(dists.iter().take(k).map(|&(d2, i)| (d2.sqrt(), points[i].1, points[i].0)));
                let (v, vr) = ordinary_kriging_point(c, &near, params, kx, &mut buffers);
                pred[row * w + col] = crate::rasterops::stored_counting(v, &dummy);
                var[row * w + col] = crate::rasterops::stored_counting(vr, &dummy);
            }
        }
        (pred, var)
    }

    #[test]
    fn kriging_indexed_matches_brute_force_bit_for_bit() {
        let mut seed = 0xCAFE_BABE_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let pts: Vec<(Coord, f64)> = (0..350).map(|_| (Coord::new(next() * 10.0, 50.0 + next() * 10.0), next() * 100.0 - 50.0)).collect();
        let extent = Extent::new(0.0, 50.0, 10.0, 60.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        for crs in [Crs::LonLat, Crs::Epsg(3857)] {
            let got = kriging_on(Some(1), &pts, &extent, 0.25, &params, 12, "k", crs).unwrap();
            let (want_pred, want_var) = kriging_brute_force(&pts, &extent, 0.25, &params, 12, crs);
            assert!(got.bands[0].data.iter().map(|v| v.to_bits()).eq(want_pred.iter().map(|v| v.to_bits())), "{crs:?} pred");
            assert!(got.bands[1].data.iter().map(|v| v.to_bits()).eq(want_var.iter().map(|v| v.to_bits())), "{crs:?} var");
        }
    }

    #[test]
    fn kriging_filters_and_reports_non_finite_points() {
        use rustgis_data::loss::LossCode;

        let clean =
            vec![(Coord::new(0.0, 0.0), 10.0), (Coord::new(2.0, 0.0), 20.0), (Coord::new(0.0, 2.0), 15.0), (Coord::new(2.0, 2.0), 25.0)];
        let mut dirty = clean.clone();
        dirty.push((Coord::new(f64::NAN, 1.0), 12.0));
        dirty.push((Coord::new(1.0, f64::INFINITY), 14.0));
        dirty.push((Coord::new(1.0, 1.0), f64::NAN));
        dirty.push((Coord::new(1.0, 1.0), f64::NEG_INFINITY));

        let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
        let params = auto_variogram(&clean, &extent, VariogramModel::Spherical);

        let r_clean = kriging(&clean, &extent, 0.5, &params, 4, "clean", Crs::LonLat).unwrap();
        assert!(r_clean.lost.is_empty(), "{:?}", r_clean.lost);

        let r_dirty = kriging(&dirty, &extent, 0.5, &params, 4, "dirty", Crs::LonLat).unwrap();
        for (a, b) in r_clean.bands.iter().zip(&r_dirty.bands) {
            assert!(a.data.iter().map(|v| v.to_bits()).eq(b.data.iter().map(|v| v.to_bits())));
        }
        assert!(r_dirty.lost.iter().any(|n| n.loss == Some(LossCode::DroppedFeature) && n.text.contains("2 of 8")));
        assert!(r_dirty.lost.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry) && n.text.contains("2 of 8")));

        let too_few = vec![(Coord::new(0.0, 0.0), 1.0), (Coord::new(f64::NAN, 0.0), 2.0), (Coord::new(1.0, 1.0), f64::NAN)];
        let err = kriging(&too_few, &extent, 0.5, &params, 4, "few", Crs::LonLat).unwrap_err();
        assert!(err.contains("at least two points") && err.contains("left out"), "{err}");
    }

    /// A cell whose kriging equations can't be solved is said and counted, with its numbers as they
    /// were: inverse distance weighting, and the sill as its variance (#2008).
    #[test]
    fn cells_that_cannot_be_kriged_are_counted() {
        use rustgis_data::loss::LossCode;

        let pts: Vec<(Coord, f64)> =
            (0..16).map(|i| (Coord::new(f64::from(i / 4), f64::from(i % 4)), f64::from((i / 4) * (i / 4)))).collect();
        // Cells centred every 0.5 from 0 to 3: 16 of the 49 on a point, which takes its value.
        let extent = Extent::new(-0.25, -0.25, 3.25, 3.25);
        let run = |threads: usize, range: f64| {
            let params = VariogramParams { model: VariogramModel::Gaussian, nugget: 0.0, sill: 2.0, range };
            kriging_on(Some(threads), &pts, &extent, 0.5, &params, 16, "k", Crs::Epsg(3857)).unwrap()
        };
        for threads in [1, 7] {
            let r = run(threads, 80.0);
            // The cell at (1.5, 0.5), by hand.
            let (sum, weights) = pts.iter().fold((0.0, 0.0), |(s, w), (p, v)| {
                let weight = 1.0 / ((p.x - 1.5).powi(2) + (p.y - 0.5).powi(2));
                (s + weight * v, w + weight)
            });
            let at = 5 * 7 + 3;
            assert!((f64::from(r.bands[0].data[at]) - sum / weights).abs() < 1e-6, "{} {}", r.bands[0].data[at], sum / weights);
            assert_eq!(r.bands[1].data.iter().filter(|v| **v == 2.0).count(), 33);
            assert_eq!(r.bands[1].data.iter().filter(|v| **v == 0.0).count(), 16);
            let lost: Vec<_> = r.lost.iter().map(|n| (n.loss, n.text.as_str())).collect();
            let text = "k and k_variance: 33 of 49 cell(s) could not be kriged, as their kriging equations could not be solved: each takes the inverse distance weighting of its nearest points instead, with the sill as its variance";
            assert_eq!(lost, [(Some(LossCode::ApproximatedKrigingFallback), text)], "{threads} threads");
        }
        // Solved, nothing is said.
        let clean = run(1, 10.0);
        assert!(clean.bands[1].data.iter().all(|v| *v < 1e-4));
        assert!(clean.lost.is_empty(), "{:?}", clean.lost);
    }

    #[test]
    #[ignore = "timing benchmark comparing indexed kriging against brute force"]
    fn bench_kriging_20k_points_200x200_k12() {
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let pts: Vec<(Coord, f64)> = (0..20_000).map(|_| (Coord::new(next() * 10.0, 40.0 + next() * 10.0), next() * 100.0)).collect();
        let extent = Extent::new(0.0, 40.0, 10.0, 50.0);
        let params = auto_variogram(&pts, &extent, VariogramModel::Spherical);
        let cell = 10.0 / 200.0;

        let t0 = std::time::Instant::now();
        let (bf_pred, bf_var) = kriging_brute_force(&pts, &extent, cell, &params, 12, Crs::LonLat);
        let bf_elapsed = t0.elapsed();

        let t1 = std::time::Instant::now();
        let idx_one = kriging_on(Some(1), &pts, &extent, cell, &params, 12, "k", Crs::LonLat).unwrap();
        let idx_one_elapsed = t1.elapsed();

        let t2 = std::time::Instant::now();
        let idx_auto = kriging(&pts, &extent, cell, &params, 12, "k", Crs::LonLat).unwrap();
        let idx_auto_elapsed = t2.elapsed();

        assert!(idx_one.bands[0].data.iter().map(|v| v.to_bits()).eq(bf_pred.iter().map(|v| v.to_bits())));
        assert!(idx_one.bands[1].data.iter().map(|v| v.to_bits()).eq(bf_var.iter().map(|v| v.to_bits())));
        assert!(idx_auto.bands[0].data.iter().map(|v| v.to_bits()).eq(bf_pred.iter().map(|v| v.to_bits())));
        eprintln!(
            "kriging 20,000 pts, 200x200 cells, k=12: brute-force 1T = {:.3}s, indexed 1T = {:.3}s ({:.1}x), indexed multiT = {:.3}s ({:.1}x)",
            bf_elapsed.as_secs_f64(),
            idx_one_elapsed.as_secs_f64(),
            bf_elapsed.as_secs_f64() / idx_one_elapsed.as_secs_f64(),
            idx_auto_elapsed.as_secs_f64(),
            bf_elapsed.as_secs_f64() / idx_auto_elapsed.as_secs_f64(),
        );
    }
}
