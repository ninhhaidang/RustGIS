//! Deep learning for imagery: a multilayer perceptron (dense layers with ReLU, softmax output)
//! trained on the pixels under training polygons, then applied to every pixel of a raster.
//! Deterministic (a seeded generator), bounded (samples, layers, units and epochs are capped),
//! and pure Rust.

use rustgis_data::raster::Raster;
use rustgis_geom::Coord;
use serde::{Deserialize, Serialize};

/// Most training samples kept per class, hidden layers, units per layer, and epochs.
pub const MAX_SAMPLES_PER_CLASS: usize = 4000;
pub const MAX_LAYERS: usize = 4;
pub const MAX_UNITS: usize = 256;
pub const MAX_EPOCHS: usize = 500;
/// Most classes and input bands.
pub const MAX_CLASSES: usize = 64;
pub const MAX_INPUTS: usize = 64;
/// Most multiply-adds one training may do (seconds, not minutes): epochs are reduced to fit. A
/// run that can be cancelled takes any amount ([`crate::control::uncapped`]).
pub const MAX_WORK: f64 = 5e9;

/// [`MAX_WORK`], or the limit a test set on this thread ([`WorkLimit`]).
fn max_work() -> f64 {
    #[cfg(any(test, feature = "testing"))]
    if let Some(work) = WORK_LIMIT.with(std::cell::Cell::get) {
        return work;
    }
    MAX_WORK
}

#[cfg(any(test, feature = "testing"))]
thread_local! {
    static WORK_LIMIT: std::cell::Cell<Option<f64>> = const { std::cell::Cell::new(None) };
}

/// The trainings this thread runs take `work` as their limit in place of [`MAX_WORK`] until it is
/// dropped: for tests of what the limit does, which needn't do that much work to reach it.
#[cfg(any(test, feature = "testing"))]
#[must_use = "the limit holds only while this guard is kept"]
pub struct WorkLimit(Option<f64>);

#[cfg(any(test, feature = "testing"))]
impl WorkLimit {
    pub fn at(work: f64) -> WorkLimit {
        WorkLimit(WORK_LIMIT.with(|c| c.replace(Some(work))))
    }
}

#[cfg(any(test, feature = "testing"))]
impl Drop for WorkLimit {
    fn drop(&mut self) {
        WORK_LIMIT.with(|c| c.set(self.0));
    }
}

/// One dense layer: `out × inp` weights (row per output) and `out` biases.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dense {
    pub inp: usize,
    pub out: usize,
    pub w: Vec<f32>,
    pub b: Vec<f32>,
}

/// A trained classifier: input scaling, layers, and the class names.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mlp {
    /// 0-based bands read, in order.
    pub bands: Vec<usize>,
    pub mean: Vec<f32>,
    pub std: Vec<f32>,
    pub layers: Vec<Dense>,
    pub classes: Vec<String>,
}

/// A small, seeded generator (xorshift), so training is repeatable.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    /// Uniform in [-1, 1).
    fn sym(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

impl Mlp {
    /// Checks a model read from a file: sizes agree, numbers are finite, within the caps.
    pub fn validate(&self) -> Result<(), String> {
        let n = self.bands.len();
        if n == 0 || n > MAX_INPUTS || self.mean.len() != n || self.std.len() != n {
            return Err("the model's inputs don't agree".into());
        }
        if self.layers.is_empty() || self.layers.len() > MAX_LAYERS + 1 {
            return Err("the model has no layers, or too many".into());
        }
        let mut inp = n;
        for l in &self.layers {
            if l.inp != inp || l.out == 0 || l.out > MAX_UNITS.max(MAX_CLASSES) || l.w.len() != l.inp * l.out || l.b.len() != l.out {
                return Err("the model's layers don't fit together".into());
            }
            if !l.w.iter().chain(&l.b).all(|v| v.is_finite()) {
                return Err("the model has invalid weights".into());
            }
            inp = l.out;
        }
        if inp != self.classes.len() || self.classes.len() < 2 || self.classes.len() > MAX_CLASSES {
            return Err("the model's classes don't match its output".into());
        }
        if !self.mean.iter().chain(&self.std).all(|v| v.is_finite()) || self.std.iter().any(|s| *s <= 0.0) {
            return Err("the model's input scaling is invalid".into());
        }
        Ok(())
    }

    /// Class probabilities for one pixel's band values.
    pub fn probabilities(&self, x: &[f32]) -> Vec<f32> {
        let out_len = self.layers.last().map_or(0, |l| l.out);
        let mut a: Vec<f32> = x.iter().zip(self.mean.iter().zip(&self.std)).map(|(v, (m, s))| (v - m) / s).collect();
        if !a.iter().all(|v| v.is_finite()) {
            return vec![f32::NAN; out_len];
        }
        let last = self.layers.len().saturating_sub(1);
        for (k, l) in self.layers.iter().enumerate() {
            let mut z = l.b.clone();
            for (o, zo) in z.iter_mut().enumerate() {
                let row = l.w.get(o * l.inp..(o + 1) * l.inp).unwrap_or(&[]);
                *zo += row.iter().zip(&a).map(|(w, v)| w * v).sum::<f32>();
            }
            // Reject non-finite activations before ReLU: `f32::NAN.max(0.0)` returns `0.0`, which
            // would silently mask a hidden-layer overflow into finite probabilities.
            if !z.iter().all(|v| v.is_finite()) {
                return vec![f32::NAN; out_len];
            }
            if k < last {
                z.iter_mut().for_each(|v| *v = v.max(0.0));
            }
            a = z;
        }
        softmax(&mut a);
        a
    }

    /// The most likely class (0-based) and its probability, or `None` when the pixel's values
    /// overflowed the network and produced non-finite probabilities.
    pub fn predict_checked(&self, x: &[f32]) -> Option<(usize, f32)> {
        let p = self.probabilities(x);
        if p.is_empty() || !p.iter().all(|v| v.is_finite()) {
            return None;
        }
        let mut best = (0, f32::NEG_INFINITY);
        for (i, &v) in p.iter().enumerate() {
            if v > best.1 {
                best = (i, v);
            }
        }
        Some(best)
    }

    /// The most likely class (0-based) and its probability. When the network overflows the
    /// probability is NaN and the class (0) means nothing; [`Mlp::predict_checked`] says so with
    /// `None` instead.
    pub fn predict(&self, x: &[f32]) -> (usize, f32) {
        self.predict_checked(x).unwrap_or((0, f32::NAN))
    }
}

fn softmax(a: &mut [f32]) {
    if a.is_empty() {
        return;
    }
    if a.iter().any(|v| !v.is_finite()) {
        a.fill(f32::NAN);
        return;
    }
    let m = a.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    for v in a.iter_mut() {
        *v = (*v - m).exp();
        sum += *v;
    }
    if sum > 0.0 && sum.is_finite() {
        a.iter_mut().for_each(|v| *v /= sum);
    } else {
        a.fill(f32::NAN);
    }
}

/// The samples of a model's classes under its training polygons, each polygon's outline given
/// with its class and its share of the class's samples, and each class taking up to
/// `max_per_class`: the samples, and how many each class got. The polygons are counted for the
/// run's progress, and a cancelled run stops between rows of a polygon (see [`crate::control`]).
pub fn training_samples(
    r: &Raster,
    bands: &[usize],
    polygons: &[(Vec<Vec<Coord>>, usize, usize)],
    classes: usize,
    max_per_class: usize,
) -> Result<(Vec<(Vec<f32>, usize)>, Vec<usize>), String> {
    training_samples_in(r, rustgis_data::raster::Crs::LonLat, bands, polygons, classes, max_per_class)
}

/// [`training_samples`] of polygons whose rings are in `from`: longitude/latitude, or the system
/// their layer holds its coordinates in, a pixel's centre tested there (none of it converted
/// when that is the raster's own).
pub fn training_samples_in(
    r: &Raster,
    from: rustgis_data::raster::Crs,
    bands: &[usize],
    polygons: &[(Vec<Vec<Coord>>, usize, usize)],
    classes: usize,
    max_per_class: usize,
) -> Result<(Vec<(Vec<f32>, usize)>, Vec<usize>), String> {
    let zone = crate::rasterops::ZoneIn::new(r, from)?;
    crate::control::begin(polygons.len());
    let mut samples: Vec<(Vec<f32>, usize)> = Vec::new();
    let mut per_class = vec![0usize; classes];
    for (rings, ci, share) in polygons {
        let room = max_per_class.saturating_sub(per_class.get(*ci).copied().unwrap_or(0)).min(*share);
        let got = samples_under(r, &zone, bands, rings, room);
        // Stopped part of the way through the polygon: what it got isn't its share.
        crate::control::check()?;
        if let Some(n) = per_class.get_mut(*ci) {
            *n += got.len();
        }
        samples.extend(got.into_iter().map(|x| (x, *ci)));
        crate::control::advance(1);
    }
    Ok((samples, per_class))
}

/// Band values of the pixels inside a polygon (`rings`, longitude/latitude), up to `max`. Only
/// the pixels under the polygon's outline are visited, every `step`-th one in each direction when
/// there are many more than `max`, so the samples spread across the polygon. A cancelled run
/// stops between rows, with the pixels found so far. If an outline vertex can't be placed,
/// search the whole raster instead of bounding the polygon by only its surviving vertices.
pub fn polygon_samples(r: &Raster, bands: &[usize], rings: &[Vec<Coord>], max: usize) -> Vec<Vec<f32>> {
    samples_under(r, &crate::rasterops::ZoneIn::LonLat, bands, rings, max)
}

/// [`polygon_samples`] of rings in the zone's system (`zone`), each pixel's centre tested in that
/// system.
fn samples_under(r: &Raster, zone: &crate::rasterops::ZoneIn, bands: &[usize], rings: &[Vec<Coord>], max: usize) -> Vec<Vec<f32>> {
    let mut out = Vec::new();
    // The pixel window under the outline: in longitude/latitude its vertices projected into the
    // raster (the whole raster when one can't be); in a system of its own the zone's conservative
    // window over the outline's box ([`crate::rasterops::ZoneIn::window`]: its sides and inside
    // sampled, the whole raster when it holds a pole), since a straight side there can bow on the
    // raster's grid past the vertices' places.
    let (mut c0, mut r0, mut c1, mut r1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    if matches!(zone, crate::rasterops::ZoneIn::LonLat) {
        for v in rings.iter().flatten().take(1_000_000) {
            let Some(w) = zone.grid(r, *v) else {
                (c0, r0, c1, r1) = (0.0, 0.0, f64::from(r.width), f64::from(r.height));
                break;
            };
            let (c, rw) = r.transform.to_pixel(w);
            if c.is_finite() && rw.is_finite() {
                (c0, r0, c1, r1) = (c0.min(c), r0.min(rw), c1.max(c), r1.max(rw));
            }
        }
    } else {
        let mut e = rustgis_geom::Extent::EMPTY;
        rings.iter().flatten().for_each(|c| e.expand(*c));
        let (cols, rows) = zone.window(r, &e);
        if !cols.is_empty() && !rows.is_empty() {
            (c0, r0, c1, r1) = (f64::from(cols.start), f64::from(rows.start), f64::from(cols.end), f64::from(rows.end));
        }
    }
    if c0 > c1 || max == 0 {
        return out;
    }
    let clamp = |v: f64, n: u32| v.clamp(0.0, n as f64) as i64;
    let (c0, c1) = (clamp(c0.floor() - 1.0, r.width), clamp(c1.ceil() + 1.0, r.width));
    let (r0, r1) = (clamp(r0.floor() - 1.0, r.height), clamp(r1.ceil() + 1.0, r.height));
    let window = ((c1 - c0).max(0) as f64) * ((r1 - r0).max(0) as f64);
    // A thin polygon in a large window can slip between the grid's points: the grid is made
    // denser until it finds enough pixels, within 4 million visits over all passes.
    let mut step = ((window / max as f64).sqrt().ceil() as i64).max(1);
    let mut visits = 0f64;
    loop {
        visits += window / (step * step) as f64;
        out.clear();
        let mut row = r0;
        'scan: while row < r1 {
            if crate::control::cancelled() {
                return out;
            }
            let mut col = c0;
            while col < c1 {
                if out.len() >= max {
                    break 'scan;
                }
                let w = r.transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
                if let Some(ll) = zone.zone(r, w)
                    && rustgis_data::geometry::polygon_contains(rings, ll)
                    && let Some(v) = bands.iter().map(|b| r.value(*b, col, row)).collect::<Option<Vec<f32>>>()
                {
                    out.push(v);
                }
                col += step;
            }
            row += step;
        }
        let denser = step / 2;
        if out.len() * 2 >= max || denser < 1 || visits + window / (denser * denser) as f64 > 4e6 {
            return out;
        }
        step = denser;
    }
}

/// What training reached: the model and its accuracy on held-back samples (a fifth of them).
pub struct Trained {
    pub model: Mlp,
    pub accuracy: f64,
    pub samples: usize,
    /// The epochs run (fewer than asked when the work would pass [`MAX_WORK`] in a run that can't
    /// be cancelled).
    pub epochs: usize,
    /// The epochs asked (within 1 to [`MAX_EPOCHS`]).
    pub epochs_asked: usize,
    /// The training samples fitted each epoch (fewer than [`Trained::training`] when they would
    /// pass [`MAX_WORK`] in a run that can't be cancelled: a random subset).
    pub fitted: usize,
    /// The samples kept for training (the rest are held back to measure the accuracy).
    pub training: usize,
}

impl Trained {
    /// What a run that can't be cancelled left out to stay within its work limit, to be said: `None`
    /// when it fitted every training sample for every epoch asked.
    pub fn limited(&self) -> Option<String> {
        if self.fitted >= self.training && self.epochs >= self.epochs_asked {
            return None;
        }
        Some(format!(
            "trained on {} of {} training samples for {} of {} epochs, the work limit of a run that can't be cancelled{}",
            self.fitted,
            self.training,
            self.epochs,
            self.epochs_asked,
            crate::parallel::UNCAPPED_HINT
        ))
    }
}

/// Trains a classifier. `samples` are (band values, class index); `hidden` the units per hidden
/// layer.
pub fn train(
    bands: &[usize],
    classes: Vec<String>,
    samples: &[(Vec<f32>, usize)],
    hidden: &[usize],
    epochs: usize,
) -> Result<Trained, String> {
    let n_in = bands.len();
    if n_in == 0 || n_in > MAX_INPUTS {
        return Err(format!("use 1 to {MAX_INPUTS} bands"));
    }
    let k = classes.len();
    if !(2..=MAX_CLASSES).contains(&k) {
        return Err(format!("training needs 2 to {MAX_CLASSES} classes"));
    }
    let samples: Vec<&(Vec<f32>, usize)> =
        samples.iter().filter(|(x, c)| x.len() == n_in && *c < k && x.iter().all(|v| v.is_finite())).collect();
    if samples.len() < 2 * k {
        return Err("too few training pixels: draw larger training polygons".into());
    }
    // Input scaling from the samples, accumulated in f64 so large finite f32 values don't overflow.
    let mut mean64 = vec![0.0f64; n_in];
    let mut var64 = vec![0.0f64; n_in];
    let n_samples = samples.len() as f64;
    for (x, _) in &samples {
        mean64.iter_mut().zip(x).for_each(|(m, v)| *m += f64::from(*v));
    }
    mean64.iter_mut().for_each(|m| *m /= n_samples);
    for (x, _) in &samples {
        var64.iter_mut().zip(x.iter().zip(&mean64)).for_each(|(s, (v, m))| {
            let d = f64::from(*v) - m;
            *s += d * d;
        });
    }
    let mean: Vec<f32> = mean64.iter().map(|m| *m as f32).collect();
    let std: Vec<f32> = var64.iter().map(|s| ((s / n_samples).sqrt() as f32).max(1e-6)).collect();
    if !mean.iter().chain(&std).all(|v| v.is_finite()) {
        return Err("training values are out of range to scale".into());
    }
    // Layers, He-initialised.
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut sizes = vec![n_in];
    sizes.extend(hidden.iter().take(MAX_LAYERS).map(|u| (*u).clamp(2, MAX_UNITS)));
    sizes.push(k);
    let mut layers: Vec<Dense> = sizes
        .windows(2)
        .map(|w| {
            let (inp, out) = (w[0], w[1]);
            let scale = (2.0 / inp as f32).sqrt();
            Dense { inp, out, w: (0..inp * out).map(|_| rng.sym() * scale).collect(), b: vec![0.0; out] }
        })
        .collect();
    // Shuffle, then hold back every fifth sample for the accuracy check.
    let mut order: Vec<usize> = (0..samples.len()).collect();
    for i in (1..order.len()).rev() {
        let j = rng.below(i + 1);
        order.swap(i, j);
    }
    let (test, fit): (Vec<usize>, Vec<usize>) = order.iter().enumerate().fold((Vec::new(), Vec::new()), |(mut t, mut f), (i, s)| {
        if i % 5 == 0 {
            t.push(*s)
        } else {
            f.push(*s)
        }
        (t, f)
    });
    let scaled = |x: &[f32]| -> Vec<f32> { x.iter().zip(mean.iter().zip(&std)).map(|(v, (m, s))| (v - m) / s).collect() };
    let inputs: Vec<Vec<f32>> = samples.iter().map(|(x, _)| scaled(x)).collect();
    // Mini-batch gradient descent with momentum.
    // Each sample costs about three passes over the weights (forward, backward, update).
    // Too many samples for even one epoch: a random subset (they're shuffled) is fitted. A run
    // that can be cancelled fits them all, for every epoch asked.
    let per_sample = 3.0 * layers.iter().map(|l| l.w.len() + l.b.len()).sum::<usize>() as f64;
    let max_work = if crate::control::uncapped() { f64::INFINITY } else { max_work() };
    let mut fit = fit;
    let training = fit.len();
    fit.truncate(((max_work / per_sample).min(usize::MAX as f64) as usize).max(1));
    let per_epoch = per_sample * fit.len().max(1) as f64;
    if !(1..=MAX_EPOCHS).contains(&epochs) {
        return Err(format!("epochs is 1 to {MAX_EPOCHS}, not {epochs}"));
    }
    let epochs_asked = epochs;
    let epochs = epochs_asked.min(((max_work / per_epoch).min(usize::MAX as f64) as usize).max(1));
    let (lr, momentum, batch) = (0.05f32, 0.9f32, 32usize);
    let mut vel: Vec<(Vec<f32>, Vec<f32>)> = layers.iter().map(|l| (vec![0.0; l.w.len()], vec![0.0; l.b.len()])).collect();
    crate::control::begin(epochs);
    'epochs: for epoch in 0..epochs {
        crate::control::reached(epoch);
        for i in (1..fit.len()).rev() {
            let j = rng.below(i + 1);
            fit.swap(i, j);
        }
        for chunk in fit.chunks(batch) {
            // An epoch of every sample takes long without a cap: Cancel is looked at each batch.
            if crate::control::cancelled() {
                break 'epochs;
            }
            let mut grads: Vec<(Vec<f32>, Vec<f32>)> = layers.iter().map(|l| (vec![0.0; l.w.len()], vec![0.0; l.b.len()])).collect();
            for &si in chunk {
                let (Some(x), Some((_, class))) = (inputs.get(si), samples.get(si)) else { continue };
                // Forward, keeping each layer's activations.
                let mut acts: Vec<Vec<f32>> = vec![x.clone()];
                for (li, l) in layers.iter().enumerate() {
                    let a = acts.last().cloned().unwrap_or_default();
                    let mut z = l.b.clone();
                    for (o, zo) in z.iter_mut().enumerate() {
                        let row = l.w.get(o * l.inp..(o + 1) * l.inp).unwrap_or(&[]);
                        *zo += row.iter().zip(&a).map(|(w, v)| w * v).sum::<f32>();
                    }
                    if li + 1 < layers.len() {
                        z.iter_mut().for_each(|v| *v = v.max(0.0));
                    }
                    acts.push(z);
                }
                // Backward: softmax cross-entropy, then ReLU layers.
                let mut delta = acts.last().cloned().unwrap_or_default();
                softmax(&mut delta);
                if let Some(d) = delta.get_mut(*class) {
                    *d -= 1.0;
                }
                for li in (0..layers.len()).rev() {
                    let (Some(l), Some(a_in), Some(g)) = (layers.get(li), acts.get(li), grads.get_mut(li)) else { break };
                    for o in 0..l.out {
                        let d = delta.get(o).copied().unwrap_or(0.0);
                        if let Some(gb) = g.1.get_mut(o) {
                            *gb += d;
                        }
                        for (i, av) in a_in.iter().enumerate() {
                            if let Some(gw) = g.0.get_mut(o * l.inp + i) {
                                *gw += d * av;
                            }
                        }
                    }
                    if li > 0 {
                        let mut prev = vec![0.0f32; l.inp];
                        for (o, d) in delta.iter().enumerate() {
                            for (i, pv) in prev.iter_mut().enumerate() {
                                *pv += l.w.get(o * l.inp + i).copied().unwrap_or(0.0) * d;
                            }
                        }
                        // ReLU: no gradient where the unit was off.
                        for (pv, av) in prev.iter_mut().zip(a_in) {
                            if *av <= 0.0 {
                                *pv = 0.0;
                            }
                        }
                        delta = prev;
                    }
                }
            }
            let scale = lr / chunk.len().max(1) as f32;
            for ((l, g), v) in layers.iter_mut().zip(&grads).zip(vel.iter_mut()) {
                for ((w, gw), vw) in l.w.iter_mut().zip(&g.0).zip(v.0.iter_mut()) {
                    *vw = momentum * *vw - scale * gw.clamp(-50.0, 50.0);
                    *w += *vw;
                }
                for ((b, gb), vb) in l.b.iter_mut().zip(&g.1).zip(v.1.iter_mut()) {
                    *vb = momentum * *vb - scale * gb.clamp(-50.0, 50.0);
                    *b += *vb;
                }
            }
        }
    }
    // A cancelled run makes no model: the accuracy check on held-back samples can take long too.
    crate::control::check()?;
    if !mean.iter().chain(&std).all(|v| v.is_finite()) || !layers.iter().all(|l| l.w.iter().chain(&l.b).all(|v| v.is_finite())) {
        return Err("training diverged; try fewer epochs or smaller layers".into());
    }
    let model = Mlp { bands: bands.to_vec(), mean, std, layers, classes };
    let correct =
        test.iter().filter(|&&i| samples.get(i).is_some_and(|(x, c)| model.predict_checked(x).is_some_and(|(p, _)| p == *c))).count();
    let accuracy = if test.is_empty() { 1.0 } else { correct as f64 / test.len() as f64 };
    Ok(Trained { model, accuracy, samples: samples.len(), epochs, epochs_asked, fitted: fit.len(), training })
}

/// Result of classifying a raster: 1-based class numbers (`nodata` where a band has no data or
/// where the network overflowed), each pixel's probability of that class, and how many valid
/// pixels overflowed to non-finite probabilities and were left as `nodata`.
#[derive(Clone, Debug, PartialEq)]
pub struct Classified {
    pub class: Vec<f32>,
    pub prob: Vec<f32>,
    pub overflowed: usize,
}

/// Classifies every pixel: class numbers (1-based, `nodata` where a band has no data) and each
/// pixel's probability of that class, and counts valid pixels whose values overflowed the network
/// to non-finite probabilities and were left as `nodata`, for the caller to report. Rows go on
/// several threads when the work is large, except in the browser, which uses one (#1252).
pub fn classify_reporting(r: &Raster, model: &Mlp, nodata: f32) -> Result<Classified, String> {
    classify_on(r, model, nodata, None)
}

/// [`classify_reporting`] on `threads` threads (none: as many as pay off).
fn classify_on(r: &Raster, model: &Mlp, nodata: f32, threads: Option<usize>) -> Result<Classified, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    model.validate()?;
    // A large model on a large raster is refused rather than run for minutes, unless the run can
    // be cancelled.
    let weights: usize = model.layers.iter().map(|l| l.w.len() + l.b.len()).sum();
    if !crate::control::uncapped() && f64::from(r.width) * f64::from(r.height) * weights as f64 > 4.0 * MAX_WORK {
        return Err(format!(
            "that model is too large for this raster; use a smaller model or clip the raster first{}",
            crate::parallel::UNCAPPED_HINT
        ));
    }
    if let Some(b) = model.bands.iter().find(|b| **b >= r.bands.len()) {
        return Err(format!("{} has no band {}", r.name, b + 1));
    }
    let (w, h) = (r.width as usize, r.height as usize);
    let (mut class, mut prob) = (crate::rasterops::new_band(w, h, nodata)?, crate::rasterops::new_band(w, h, nodata)?);
    let overflowed = AtomicUsize::new(0);
    // In [`crate::parallel::MIN_ROW_WORK`]'s units (about 30 ns each): a weight of a pixel costs
    // about 1 ns.
    let work = w.saturating_mul(h).saturating_mul(weights) / 30;
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(h, work, model.bands.len() * 4));
    crate::control::begin(h);
    // Each row writes only its own pixels of both bands; each thread reads into its own buffer.
    crate::parallel::for_each_row(
        class.chunks_mut(w.max(1)).zip(prob.chunks_mut(w.max(1))),
        threads,
        || (vec![0.0f32; model.bands.len()], crate::control::Pace::default()),
        |(x, pace): &mut (Vec<f32>, crate::control::Pace), row, (class, prob): (&mut [f32], &mut [f32])| {
            let mut row_overflowed = 0usize;
            for (col, (c_out, p_out)) in class.iter_mut().zip(prob.iter_mut()).enumerate() {
                // A large model on a wide row takes long without a cap: Cancel is looked at
                // within it.
                if pace.stop(weights) {
                    return;
                }
                // A non-finite value is treated as no data.
                let ok = model.bands.iter().zip(x.iter_mut()).all(|(b, xv)| {
                    match r.value(*b, col as i64, row as i64).filter(|v| v.is_finite()) {
                        Some(v) => {
                            *xv = v;
                            true
                        }
                        None => false,
                    }
                });
                if ok {
                    if let Some((c, p)) = model.predict_checked(x) {
                        (*c_out, *p_out) = ((c + 1) as f32, p);
                    } else {
                        row_overflowed += 1;
                    }
                }
            }
            if row_overflowed > 0 {
                overflowed.fetch_add(row_overflowed, Ordering::Relaxed);
            }
        },
    )?;
    Ok(Classified { class, prob, overflowed: overflowed.load(Ordering::Relaxed) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused outline vertex cannot narrow the search past a valid pixel inside the polygon.
    #[test]
    fn polygon_samples_keep_a_pixel_when_outline_vertices_are_refused() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
        let crs = Crs::from_epsg(32617).unwrap();
        let t = crs.transformer().unwrap();
        let at = Coord::new(-169.0, 10.5);
        let native = t.from_lonlat(at).unwrap();
        let gt = GeoTransform { origin_x: native.x - 0.5, origin_y: native.y + 0.5, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("pixel", 1, 1, vec![vec![42.0]], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
        let ring = vec![Coord::new(-170.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 50.0), Coord::new(-170.0, 50.0)];
        assert!(t.from_lonlat(ring[0]).is_none());
        assert!(rustgis_data::geometry::polygon_contains(std::slice::from_ref(&ring), at));
        assert_eq!(polygon_samples(&r, &[0], &[ring], 10), [vec![42.0]]);
    }

    /// A training polygon held in its own system is sampled wherever its pixels are, even where its
    /// straight sides bow on the raster's grid past its corners: a rectangle 2000 km by 100 km in
    /// polar stereographic north (EPSG:3413), over a small raster in degrees at its middle, which
    /// lies north of all four corners there.
    #[test]
    fn a_held_polygon_is_sampled_between_its_corners() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
        let polar = Crs::Epsg(3413);
        let t = polar.transformer().unwrap();
        let mid = t.to_lonlat(Coord::new(0.0, -950_000.0)).unwrap();
        let corners: Vec<Coord> = [(-1e6, -1e6), (1e6, -1e6), (1e6, -0.9e6), (-1e6, -0.9e6)]
            .iter()
            .map(|(x, y)| t.to_lonlat(Coord::new(*x, *y)).unwrap())
            .collect();
        assert!(corners.iter().all(|c| c.y < mid.y - 0.05), "{corners:?} {mid:?}");
        let (w, h) = (40u32, 40u32);
        let gt = GeoTransform { origin_x: mid.x - 0.02, origin_y: mid.y + 0.02, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("mid", w, h, vec![vec![7.0; (w * h) as usize]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let ring =
            vec![Coord::new(-1e6, -1e6), Coord::new(1e6, -1e6), Coord::new(1e6, -0.9e6), Coord::new(-1e6, -0.9e6), Coord::new(-1e6, -1e6)];
        let zone = crate::rasterops::ZoneIn::new(&r, polar).unwrap();
        assert_eq!(samples_under(&r, &zone, &[0], &[ring], 10_000).len(), (w * h) as usize);
    }

    /// Rows classified on several threads give the same classes and probabilities, bit for bit,
    /// as one thread (#1252), no-data pixels included.
    #[test]
    fn classify_on_several_threads_is_classify_on_one() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
        let mut samples = Vec::new();
        let mut rng = Rng(11);
        for _ in 0..600 {
            let (x, y) = (rng.sym() * 2.0, rng.sym() * 2.0);
            samples.push((vec![x * 100.0 + 500.0, y * 50.0], usize::from((x * x + y * y).sqrt() < 1.0)));
        }
        let model = train(&[0, 1], vec!["out".into(), "in".into()], &samples, &[8], 40).unwrap().model;
        let (w, h) = (90u32, 70u32);
        let band = |f: &dyn Fn(f32, f32) -> f32| {
            (0..w * h).map(|i| f((i % w) as f32 / w as f32 * 4.0 - 2.0, (i / w) as f32 / h as f32 * 4.0 - 2.0)).collect()
        };
        let a: Vec<f32> = band(&|x, _| x * 100.0 + 500.0);
        let mut b: Vec<f32> = band(&|_, y| y * 50.0);
        for v in b.iter_mut().step_by(53) {
            *v = f32::NAN;
        }
        let transform = GeoTransform { origin_x: 0.0, origin_y: 45.0, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("img", w, h, vec![a, b], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let Classified { class: c1, prob: p1, overflowed } = classify_on(&r, &model, -1.0, Some(1)).unwrap();
        assert_eq!(overflowed, 0);
        assert!(c1.contains(&1.0) && c1.contains(&2.0) && c1.contains(&-1.0), "both classes and no data");
        // A classified pixel has its class's probability; one with no data has none.
        assert!(c1.iter().zip(&p1).all(|(c, p)| if *c == -1.0 { *p == -1.0 } else { (0.0..=1.0).contains(p) && *p >= 0.5 }));
        for threads in [2, 7, 16] {
            let Classified { class: c, prob: p, overflowed: ov } = classify_on(&r, &model, -1.0, Some(threads)).unwrap();
            assert_eq!(ov, 0);
            let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!((bits(&c), bits(&p)), (bits(&c1), bits(&p1)), "{threads} threads");
        }
        // As many threads as pay off, which `classify_reporting` picks, give the same.
        let Classified { class: c, prob: p, overflowed: ov } = classify_reporting(&r, &model, -1.0).unwrap();
        assert_eq!(ov, 0);
        assert_eq!((c, p), (c1, p1));
    }

    /// A model too large for a raster is refused where nothing can stop the run, and taken on by
    /// a run that can be cancelled (#1291 step 2).
    #[test]
    fn a_large_model_on_a_large_raster_runs_only_when_it_can_be_cancelled() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
        let samples: Vec<(Vec<f32>, usize)> = (0..40).map(|i| (vec![i as f32], usize::from(i >= 20))).collect();
        // About 5,500 weights on 2000 × 2000 pixels: past four times MAX_WORK.
        let model = train(&[0], vec!["a".into(), "b".into()], &samples, &[80, 64], 1).unwrap().model;
        let (w, h) = (2000u32, 2000u32);
        let transform = GeoTransform { origin_x: 0.0, origin_y: 45.0, pixel_width: 0.001, pixel_height: -0.001 };
        let r =
            Raster::new("img", w, h, vec![vec![1.0; (w * h) as usize]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let e = classify_on(&r, &model, -1.0, Some(1)).unwrap_err();
        assert!(e.starts_with("that model is too large for this raster"), "{e}");
        let run = crate::control::Control::stoppable();
        run.cancel();
        let _installed = crate::control::install(Some(run));
        assert_eq!(classify_on(&r, &model, -1.0, Some(1)).unwrap_err(), crate::control::CANCELLED);
    }

    #[test]
    fn learns_a_nonlinear_boundary_and_validates() {
        // Class 1 inside a ring, class 0 outside: not separable by a line.
        let mut samples = Vec::new();
        let mut rng = Rng(7);
        for _ in 0..1200 {
            let (x, y) = (rng.sym() * 2.0, rng.sym() * 2.0);
            let c = usize::from((x * x + y * y).sqrt() < 1.0);
            samples.push((vec![x * 100.0 + 500.0, y * 50.0], c));
        }
        let t = train(&[0, 1], vec!["out".into(), "in".into()], &samples, &[16, 16], 150).unwrap();
        assert!(t.accuracy > 0.9, "accuracy {}", t.accuracy);
        assert_eq!(t.epochs, 150, "small trainings run every epoch asked for");
        assert_eq!(t.model.predict(&[500.0, 0.0]).0, 1);
        assert_eq!(t.model.predict(&[690.0, 95.0]).0, 0);
        t.model.validate().unwrap();
        let mut bad = t.model.clone();
        bad.layers[0].w.pop();
        assert!(bad.validate().is_err());
        let mut bad = t.model.clone();
        bad.std[0] = 0.0;
        assert!(bad.validate().is_err());
        assert!(train(&[0], vec!["a".into()], &samples, &[4], 1).is_err(), "one class");
        // Every epoch asked would pass the work cap: fewer epochs run. (A lower cap than the
        // real one, which takes seconds of work to reach.)
        let limit = WorkLimit::at(5e7);
        let big = train(&[0, 1], vec!["out".into(), "in".into()], &samples, &[16, 16], MAX_EPOCHS).unwrap();
        assert_eq!(big.fitted, big.training, "every sample is fitted, for fewer epochs");
        assert!(big.epochs < MAX_EPOCHS, "{} epochs", big.epochs);
        // ...and it says so, with what it ran of what was asked.
        let said = big.limited().expect("a capped run says what it left out");
        assert!(said.contains(&format!("for {} of {MAX_EPOCHS} epochs", big.epochs)), "{said}");
        assert_eq!(t.limited(), None, "a run within the limit says nothing");
        // Too many samples for even one epoch of the largest network: a random subset is fitted,
        // and said with its count.
        let many: Vec<(Vec<f32>, usize)> = (0..12_000).map(|i| (vec![(i % 97) as f32, (i % 89) as f32], i % 2)).collect();
        let cut = train(&[0, 1], vec!["a".into(), "b".into()], &many, &[MAX_UNITS; MAX_LAYERS], 1).unwrap();
        assert!(cut.fitted < cut.training && cut.epochs == 1, "{} of {}", cut.fitted, cut.training);
        let said = cut.limited().expect("a cut sample set is said");
        assert!(said.contains(&format!("on {} of {} training samples for 1 of 1 epochs", cut.fitted, cut.training)), "{said}");
        drop(limit);
        // Run so it can be cancelled, it fits every sample for every epoch and says nothing.
        let control = crate::control::Control::stoppable();
        let whole = crate::run_under("Train", &control, || train(&[0, 1], vec!["out".into(), "in".into()], &samples, &[8], 3)).unwrap();
        assert_eq!((whole.fitted, whole.epochs, whole.limited()), (whole.training, 3, None));
        assert!(train(&[0, 1], vec!["a".into(), "b".into()], &samples[..2], &[4], 1).is_err(), "too few");
    }

    #[test]
    fn large_scale_training_and_overflowing_inference_stay_finite() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
        // Large finite f32 samples overflow `(v - m) * (v - m)` if variance is summed in f32.
        let mut samples = Vec::new();
        for i in 0..40 {
            let class = usize::from(i >= 20);
            let base = if class == 0 { 1.0e25f32 } else { 2.0e25f32 };
            samples.push((vec![base + (i % 5) as f32 * 1.0e23f32], class));
        }
        let trained = train(&[0], vec!["low".into(), "high".into()], &samples, &[4], 30).unwrap();
        trained.model.validate().unwrap();
        assert!(trained.model.mean.iter().all(|v| v.is_finite()));
        assert!(trained.model.std.iter().all(|v| v.is_finite() && *v > 0.0));
        assert_eq!(trained.model.predict(&[1.0e25]).0, 0);
        assert_eq!(trained.model.predict(&[2.0e25]).0, 1);

        // An extreme finite pixel overflowing logits to +/-inf must stay nodata rather than
        // writing a bogus class or f32::MIN probability.
        let model = Mlp {
            bands: vec![0],
            mean: vec![0.0],
            std: vec![1.0],
            layers: vec![Dense { inp: 1, out: 2, w: vec![10.0, -10.0], b: vec![0.0, 0.0] }],
            classes: vec!["a".into(), "b".into()],
        };
        model.validate().unwrap();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("img", 2, 1, vec![vec![1.0, 1.0e38]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let classified = classify_reporting(&r, &model, -1.0).unwrap();
        let (class, prob) = (classified.class, classified.prob);
        assert_eq!(classified.overflowed, 1, "one valid pixel overflowed the network");
        assert_eq!(model.predict_checked(&[1.0e38]), None);
        assert!(model.predict(&[1.0e38]).1.is_nan());
        assert_eq!(class[0], 1.0);
        assert!(prob[0] > 0.9 && prob[0].is_finite());
        assert_eq!(class[1], -1.0, "overflowing pixel stays nodata, got class {} prob {}", class[1], prob[1]);
        assert_eq!(prob[1], -1.0, "overflowing pixel stays nodata, got prob {}", prob[1]);

        let clean = Raster::new("clean", 2, 1, vec![vec![1.0, -1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        assert_eq!(classify_reporting(&clean, &model, -1.0).unwrap().overflowed, 0);

        // A hidden-layer NaN (+inf + -inf) must not be turned into 0.0 by ReLU.
        let hidden_model = Mlp {
            bands: vec![0, 1],
            mean: vec![0.0, 0.0],
            std: vec![1.0, 1.0],
            layers: vec![
                Dense { inp: 2, out: 1, w: vec![10.0, -5.0], b: vec![0.0] },
                Dense { inp: 1, out: 2, w: vec![1.0, -1.0], b: vec![-1.0, 1.0] },
            ],
            classes: vec!["a".into(), "b".into()],
        };
        hidden_model.validate().unwrap();
        assert_eq!(hidden_model.predict_checked(&[1.0e38, 1.0e38]), None);
        assert!(hidden_model.predict_checked(&[1.0, 1.0]).is_some_and(|(c, p)| c == 0 && p > 0.9));
        let r_hidden =
            Raster::new("hidden_img", 2, 1, vec![vec![1.0, 1.0e38], vec![1.0, 1.0e38]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32")
                .unwrap();
        let res_hidden = classify_reporting(&r_hidden, &hidden_model, -1.0).unwrap();
        assert_eq!(res_hidden.overflowed, 1);
        assert_eq!(res_hidden.class[0], 1.0);
        assert_eq!(res_hidden.class[1], -1.0);
        assert_eq!(res_hidden.prob[1], -1.0);
    }
}
