//! A warning that names what held the interface thread past a limit: a command run on it, or a
//! step of the frame (the map view, the panes, the attribute table, a layout's page), with how
//! long it took (#1562). It finds freezes that no command's declaration shows, such as a file read
//! or a pane drawn on the frame.
//!
//! It is off until the app turns it on: the desktop app does so in a development build, at
//! 100 ms, and in a release build when `RUSTGIS_UI_HOLD_MS` gives a limit in milliseconds (`0`
//! turns it off in either). Off, a step costs one comparison and never reads the clock.
//!
//! What it measures is the thread's own work in `logic` and `ui`. egui's painting after `ui` and
//! the time between frames aren't in it. A frame that took longer than the limit gives one
//! warning, at most one every [`GAP`], naming its slowest steps and the time outside them; the
//! frames over the limit in between are counted in the next one.

use std::fmt::Display;
use std::time::Duration;
use web_time::Instant;

/// The limit in a development build when `RUSTGIS_UI_HOLD_MS` doesn't set one.
pub(crate) const DEVELOPMENT_LIMIT: Duration = Duration::from_millis(100);
/// The shortest time between two warnings.
pub(crate) const GAP: Duration = Duration::from_secs(2);
/// The most steps a warning names.
const NAMED: usize = 5;
/// The longest limit `RUSTGIS_UI_HOLD_MS` sets, ten minutes.
const MOST_MS: u64 = 600_000;

/// One timed step of a frame.
struct Step {
    name: String,
    took: Duration,
}

/// The frame being timed and the steps in it.
#[derive(Default)]
pub(crate) struct HoldWatch {
    limit: Option<Duration>,
    frame: Option<Instant>,
    steps: Vec<Step>,
    /// The time of the frame's top-level steps, short ones included, so the warning's "outside the
    /// timed steps" is only what no step timed.
    timed: Duration,
    /// When the frame's last top-level step ended: the end of a frame that `ui` never ended (a
    /// hidden window's update runs `logic` alone).
    last_end: Option<Instant>,
    /// How many timed steps are under way, so a step inside another (a command run from the ribbon's step) isn't
    /// counted toward the frame's timed time twice.
    depth: u32,
    last_said: Option<Instant>,
    /// Frames over the limit since the last warning that weren't said.
    unsaid: u32,
}

/// What `start` gave a step, for `finish`.
pub(crate) struct Started {
    at: Instant,
}

impl HoldWatch {
    /// The limit, or `None` to turn the warning off.
    pub(crate) fn set_limit(&mut self, limit: Option<Duration>) {
        *self = Self { limit: limit.filter(|l| !l.is_zero()), ..Self::default() };
    }

    pub(crate) fn on(&self) -> bool {
        self.limit.is_some()
    }

    /// A frame begins. A frame still open, which `ui` never ended (a hidden window's update runs
    /// `logic` alone), is judged first, as ending with its last step: the warning to give for it.
    pub(crate) fn begin_frame(&mut self, now: Instant) -> Option<String> {
        if !self.on() {
            return None;
        }
        let said = match self.last_end {
            Some(ended) if self.frame.is_some() => self.end_frame(ended),
            _ => None,
        };
        self.frame = Some(now);
        self.steps.clear();
        self.timed = Duration::ZERO;
        self.last_end = None;
        self.depth = 0;
        said
    }

    /// A step begins, when the warning is on.
    pub(crate) fn start(&mut self) -> Option<Started> {
        self.on().then(|| {
            self.depth = self.depth.saturating_add(1);
            Started { at: Instant::now() }
        })
    }

    /// The step `start` began has ended; `name` gives its name, only when the warning is on. One
    /// run between frames (a command a script or start-up ran) is judged by itself: the warning
    /// to give, as [`HoldWatch::end_frame`] gives one.
    pub(crate) fn finish<N: Display>(&mut self, started: Option<Started>, name: impl FnOnce() -> N) -> Option<String> {
        // Off, `started` is `None`: the clock isn't read.
        let started = started?;
        self.finish_at(Some(started), name, Instant::now())
    }

    fn finish_at<N: Display>(&mut self, started: Option<Started>, name: impl FnOnce() -> N, now: Instant) -> Option<String> {
        let started = started?;
        self.depth = self.depth.saturating_sub(1);
        let took = now.saturating_duration_since(started.at);
        let nested = self.depth > 0;
        if self.frame.is_none() && !nested {
            let step = Step { name: name().to_string(), took };
            return self.judge(took, took, vec![step], now);
        }
        if !nested {
            self.last_end = Some(now);
        }
        self.note(name(), took, nested);
        None
    }

    /// Records a step that took `took`. A top-level one counts toward the frame's timed time; only
    /// one that could be named is kept: a quarter of the limit or more.
    pub(crate) fn note(&mut self, name: impl Display, took: Duration, nested: bool) {
        let Some(limit) = self.limit else { return };
        if self.frame.is_none() {
            return;
        }
        if !nested {
            self.timed = self.timed.saturating_add(took);
        }
        if took >= limit / 4 {
            self.steps.push(Step { name: name.to_string(), took });
        }
    }

    /// The frame has ended at `now`: the warning to give, if it held the thread past the limit and
    /// the last warning was at least [`GAP`] ago.
    pub(crate) fn end_frame(&mut self, now: Instant) -> Option<String> {
        let began = self.frame.take()?;
        self.last_end = None;
        let steps = std::mem::take(&mut self.steps);
        let timed = std::mem::take(&mut self.timed);
        self.judge(now.saturating_duration_since(began), timed, steps, now)
    }

    /// The warning for the thread held `held` at `now`, `timed` of it in steps, through the steps
    /// that could be named: none within the limit, or within [`GAP`] of the last one.
    fn judge(&mut self, held: Duration, timed: Duration, mut steps: Vec<Step>, now: Instant) -> Option<String> {
        let limit = self.limit?;
        if held <= limit {
            return None;
        }
        if self.last_said.is_some_and(|said| now.saturating_duration_since(said) < GAP) {
            self.unsaid = self.unsaid.saturating_add(1);
            return None;
        }
        self.last_said = Some(now);
        let outside = held.saturating_sub(timed);
        steps.sort_by_key(|s| std::cmp::Reverse(s.took));
        let mut named: Vec<String> =
            steps.iter().take(NAMED).map(|s| crate::i18n::fmt_raw("{name} {ms}", &[("name", &s.name), ("ms", &ms(s.took))])).collect();
        if outside >= limit / 4 {
            named.push(crate::i18n::fmt_raw("outside the timed steps {ms}", &[("ms", &ms(outside))]));
        }
        if named.is_empty() {
            // Many short steps, none long enough to name.
            named.push(crate::i18n::fmt_raw("no step took {ms} or more", &[("ms", &ms(limit / 4))]));
        }
        let mut text = crate::i18n::fmt(
            "The interface thread was held {held}, over {limit}: {steps}",
            &[("held", &ms(held)), ("limit", &ms(limit)), ("steps", &named.join(", "))],
        );
        let unsaid = std::mem::take(&mut self.unsaid);
        if unsaid > 0 {
            text.push_str(&crate::i18n::fmt_raw(
                " ({n} more slow frames or commands since the last warning)",
                &[("n", &unsaid.to_string())],
            ));
        }
        Some(text)
    }
}

fn ms(d: Duration) -> String {
    crate::i18n::fmt_raw("{n} ms", &[("n", &d.as_millis().to_string())])
}

/// The limit `RUSTGIS_UI_HOLD_MS` sets (`value`), in a development build or not, and what to say
/// when the value can't be read (the default is kept then) or is over ten minutes (that is used).
/// A blank value is taken as unset.
pub(crate) fn limit_from(value: Option<&str>, development: bool) -> (Option<Duration>, Option<String>) {
    let default = development.then_some(DEVELOPMENT_LIMIT);
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else { return (default, None) };
    let over_the_most = || {
        (
            Some(Duration::from_millis(MOST_MS)),
            Some(crate::i18n::fmt(
                "RUSTGIS_UI_HOLD_MS={value} is over the most, {most} ms, which is used",
                &[("value", value), ("most", &MOST_MS.to_string())],
            )),
        )
    };
    match value.parse::<u64>() {
        Ok(0) => (None, None),
        Ok(n) if n > MOST_MS => over_the_most(),
        Ok(n) => (Some(Duration::from_millis(n)), None),
        // Digits past what a u64 holds are over the most too.
        Err(_) if value.bytes().all(|b| b.is_ascii_digit()) => over_the_most(),
        Err(_) => (
            default,
            Some(crate::i18n::fmt("RUSTGIS_UI_HOLD_MS={value} is ignored: it takes a whole number of milliseconds", &[("value", value)])),
        ),
    }
}

/// Runs `f` as the step of the frame `name` names, translated: `name` runs only when the warning
/// is on.
pub(crate) fn step<R, N: Display>(app: &mut crate::RustGisApp, name: impl FnOnce() -> N, f: impl FnOnce(&mut crate::RustGisApp) -> R) -> R {
    let started = app.holds.start();
    let out = f(app);
    if let Some(text) = app.holds.finish(started, name) {
        app.say_hold(&text);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watching(limit_ms: u64) -> HoldWatch {
        let mut w = HoldWatch::default();
        w.set_limit(Some(Duration::from_millis(limit_ms)));
        w
    }

    fn millis(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// A step over the limit is named with its time; a short one isn't.
    #[test]
    fn a_step_over_the_limit_is_named_and_a_short_one_is_not() {
        let mut w = watching(100);
        let t0 = Instant::now();
        w.begin_frame(t0);
        w.note("map view", millis(150), false);
        w.note("ribbon", millis(10), false);
        w.note("command layer.addData", millis(140), true);
        let said = w.end_frame(t0 + millis(170)).unwrap_or_default();
        assert!(said.contains("170 ms") && said.contains("map view 150 ms"), "{said}");
        assert!(said.contains("command layer.addData 140 ms"), "{said}");
        assert!(!said.contains("ribbon"), "{said}");
        // 170 - 160 timed at the top (map view 150, ribbon 10): 10 ms outside, under a quarter of the limit.
        assert!(!said.contains("outside"), "{said}");
    }

    /// A frame under the limit says nothing, whatever its steps.
    #[test]
    fn a_frame_under_the_limit_says_nothing() {
        let mut w = watching(100);
        let t0 = Instant::now();
        w.begin_frame(t0);
        w.note("map view", millis(60), false);
        assert_eq!(w.end_frame(t0 + millis(90)), None);
    }

    /// Time no step accounts for is said as such.
    #[test]
    fn time_outside_the_steps_is_said() {
        let mut w = watching(100);
        let t0 = Instant::now();
        w.begin_frame(t0);
        let said = w.end_frame(t0 + millis(400)).unwrap_or_default();
        assert!(said.contains("outside the timed steps 400 ms"), "{said}");
    }

    /// Slow frames close together give one warning, and the next counts those left unsaid.
    #[test]
    fn slow_frames_are_said_at_most_once_per_gap() {
        let mut w = watching(100);
        let t0 = Instant::now();
        let mut at = t0;
        let mut said = Vec::new();
        for _ in 0..3 {
            w.begin_frame(at);
            at += millis(200);
            said.push(w.end_frame(at));
        }
        assert!(said[0].is_some() && said[1].is_none() && said[2].is_none(), "{said:?}");
        let later = at + GAP;
        w.begin_frame(later);
        let text = w.end_frame(later + millis(200)).unwrap_or_default();
        assert!(text.contains("2 more slow frames or commands since the last warning"), "{text}");
    }

    /// A command run between frames is judged by itself; one run in a frame waits for its end.
    #[test]
    fn a_command_between_frames_is_judged_by_itself() {
        let mut w = watching(100);
        let at = Instant::now();
        let said = w.finish_at(Some(Started { at }), || "command layer.addData", at + millis(300)).unwrap_or_default();
        assert!(said.contains("command layer.addData 300 ms"), "{said}");
        // A fresh watch, so the warning above doesn't hold back the frame's.
        let mut w = watching(100);
        w.begin_frame(at);
        assert_eq!(w.finish_at(Some(Started { at }), || "command layer.addData", at + millis(300)), None);
        let said = w.end_frame(at + millis(310)).unwrap_or_default();
        assert!(said.contains("310 ms") && said.contains("command layer.addData 300 ms"), "{said}");
    }

    /// A blank `RUSTGIS_UI_HOLD_MS` is unset; one past what a number holds is over the most.
    #[test]
    fn a_blank_limit_is_unset_and_an_overflowing_one_is_capped() {
        assert_eq!(limit_from(Some("  "), true), (Some(DEVELOPMENT_LIMIT), None));
        assert_eq!(limit_from(Some(""), false), (None, None));
        let (limit, said) = limit_from(Some("123456789012345678901234567890"), false);
        assert_eq!(limit, Some(Duration::from_millis(MOST_MS)));
        assert!(said.is_some_and(|s| s.contains("is over the most")));
        let (limit, said) = limit_from(Some("12x"), true);
        assert_eq!(limit, Some(DEVELOPMENT_LIMIT));
        assert!(said.is_some_and(|s| s.contains("is ignored")));
    }

    /// Many short steps count as timed: only what no step timed is said as outside them.
    #[test]
    fn short_steps_are_not_said_as_outside() {
        let mut w = watching(100);
        let t0 = Instant::now();
        w.begin_frame(t0);
        for _ in 0..8 {
            w.note("pane", millis(20), false);
        }
        let said = w.end_frame(t0 + millis(200)).unwrap_or_default();
        assert!(said.contains("200 ms") && !said.contains("pane"), "{said}");
        assert!(!said.contains("outside the timed steps 200 ms"), "{said}");
        // 200 - 8 × 20 = 40 ms untimed, at or over a quarter of the limit.
        assert!(said.contains("outside the timed steps 40 ms"), "{said}");
    }

    /// A frame `ui` never ended (a hidden window runs `logic` alone) is judged when the next
    /// begins, as ending with its last step, so the time between the two isn't counted.
    #[test]
    fn a_frame_logic_alone_ran_is_judged_when_the_next_begins() {
        let mut w = watching(100);
        let t0 = Instant::now();
        assert_eq!(w.begin_frame(t0), None);
        assert_eq!(w.finish_at(Some(Started { at: t0 }), || "frame logic", t0 + millis(300)), None);
        let said = w.begin_frame(t0 + millis(5000)).unwrap_or_default();
        assert!(said.contains("held 300 ms") && said.contains("frame logic 300 ms"), "{said}");
        // The new frame is timed afresh.
        assert_eq!(w.end_frame(t0 + millis(5050)), None);
    }

    /// A frame over the limit made only of short steps says so rather than naming nothing.
    #[test]
    fn a_frame_of_short_steps_says_none_was_long() {
        let mut w = watching(100);
        let t0 = Instant::now();
        w.begin_frame(t0);
        for _ in 0..5 {
            w.note("pane", millis(24), false);
        }
        let said = w.end_frame(t0 + millis(120)).unwrap_or_default();
        assert!(said.contains("no step took 25 ms or more"), "{said}");
    }

    /// Off, nothing is timed or said.
    #[test]
    fn off_it_times_nothing() {
        let mut w = HoldWatch::default();
        assert!(w.start().is_none());
        let t0 = Instant::now();
        w.begin_frame(t0);
        w.note("map view", millis(500), false);
        assert_eq!(w.end_frame(t0 + millis(500)), None);
    }

    /// The limit: 100 ms in a development build, off in a release one, a number given, `0` off,
    /// and an unreadable value said and left at the default.
    #[test]
    fn the_limit_follows_the_build_and_the_variable() {
        assert_eq!(limit_from(None, true).0, Some(DEVELOPMENT_LIMIT));
        assert_eq!(limit_from(None, false).0, None);
        assert_eq!(limit_from(Some("250"), false), (Some(millis(250)), None));
        assert_eq!(limit_from(Some("0"), true), (None, None));
        let (limit, said) = limit_from(Some("fast"), true);
        assert_eq!(limit, Some(DEVELOPMENT_LIMIT));
        assert!(said.is_some_and(|s| s.contains("RUSTGIS_UI_HOLD_MS=fast")));
        let (limit, said) = limit_from(Some("900000"), false);
        assert_eq!(limit, Some(millis(MOST_MS)));
        assert!(said.is_some_and(|s| s.contains("600000 ms")));
    }
}
