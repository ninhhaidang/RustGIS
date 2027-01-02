//! Whether the active layer has road types, for the Symbology pane to offer Roads by Type (#6288).
//! That can take a look at every feature, so it is not done in each frame: once for a layer's
//! features, fields and definition query, on a thread of its own on the desktop (the browser has
//! none, so it looks inline, still once per change).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rustgis_engine::cmd::roads::{has_road_types, road_fields};
use rustgis_engine::data::progress;
use rustgis_engine::map::Layer;

use crate::Slot;
use crate::matchcount::Key;

/// A layer of at most this many features without a query is looked at in the frame.
const FEW: usize = 1000;

enum State {
    /// On a thread of its own.
    Looking(Slot<Result<bool, String>>),
    Done(bool),
}

/// The answer between frames. Another layer, or a change to this one, stops a look on its way.
#[derive(Default)]
pub(crate) struct Look {
    key: Option<Key>,
    state: Option<State>,
    stop: Arc<AtomicBool>,
    /// Whether the pane asked in this frame.
    asked: bool,
    /// How many looks were started: once per change, not once per frame.
    #[cfg(test)]
    pub(crate) starts: usize,
}

impl Drop for Look {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Look {
    /// Whether `l` has road types: no while it looks. `off_frame`: look on a thread of its own.
    pub(crate) fn has(&mut self, ctx: &egui::Context, l: &Layer, off_frame: bool) -> bool {
        self.asked = true;
        let query = l.definition_query.as_deref().unwrap_or_default();
        let layer = l.instance_id().to_string();
        if !self.key.as_ref().is_some_and(|key| key.is(query, &layer, &l.dataset)) {
            self.stop.store(true, Ordering::Relaxed);
            self.stop = Arc::default();
            self.key = Some(Key::of(query, &layer, &l.dataset));
            self.state = Some(self.start(ctx, l, off_frame && !(query.trim().is_empty() && l.dataset.features.len() <= FEW)));
        }
        if let Some(State::Looking(slot)) = &self.state {
            let landed = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            match landed {
                // A look that failed doesn't hide the style: the command says what is wrong.
                Some(answer) => self.state = Some(State::Done(answer.unwrap_or(true))),
                // The thread asks for a frame when it lands; this is for one that never does.
                None => ctx.request_repaint_after(std::time::Duration::from_millis(250)),
            }
        }
        matches!(self.state, Some(State::Done(true)))
    }

    /// Whether it is still looking, for the pane to say so.
    pub(crate) fn looking(&self) -> bool {
        matches!(self.state, Some(State::Looking(_)))
    }

    /// Once a frame: a look that the pane no longer asks for is stopped, as another kind of layer
    /// was selected, say, or the pane was closed. It holds the layer's rows.
    pub(crate) fn frame(&mut self) {
        if !std::mem::take(&mut self.asked) && self.looking() {
            self.stop.store(true, Ordering::Relaxed);
            (self.key, self.state) = (None, None);
        }
    }

    fn start(&mut self, ctx: &egui::Context, l: &Layer, off_frame: bool) -> State {
        if road_fields(l).is_empty() {
            return State::Done(false);
        }
        #[cfg(test)]
        {
            self.starts += 1;
        }
        if !off_frame {
            return State::Done(has_road_types(l).unwrap_or(true));
        }
        let slot: Slot<Result<bool, String>> = Slot::default();
        let (land, layer, stop, repaint) = (slot.clone(), l.clone(), self.stop.clone(), ctx.clone());
        crate::work_off_frame("rustgis-road-types", &slot, move || {
            let _stops = progress::also_stop_when(stop.clone());
            let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| has_road_types(&layer)))
                .unwrap_or(Ok(true))
                .map_err(|e| e.to_string());
            if !stop.load(Ordering::Relaxed) {
                *land.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
                repaint.request_repaint();
            }
        });
        State::Looking(slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType, Value};

    /// A layer of `rows` lines without a road type but for the one at `road`.
    fn layer(rows: usize, road: usize) -> Layer {
        let mut ds = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("highway", FieldType::Text)]);
        for row in 0..rows {
            ds.push(None, vec![Value::Text(if row == road { "primary" } else { "raceway" }.into())]);
        }
        Layer::new(1, ds)
    }

    fn landed(look: &mut Look, l: &Layer) -> bool {
        let ctx = egui::Context::default();
        for _ in 0..2_000 {
            look.has(&ctx, l, true);
            if matches!(look.state, Some(State::Done(_))) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the look runs on a thread of its own
        }
        assert!(matches!(look.state, Some(State::Done(_))), "it never landed");
        look.has(&ctx, l, true)
    }

    /// A road type counts wherever it is, and also where a query keeps only that feature.
    #[test]
    fn one_road_among_many_features_is_found_off_the_frame() {
        let mut look = Look::default();
        let mut roads = layer(100_001, 1);
        assert!(landed(&mut look, &roads));
        roads.definition_query = Some("highway = 'primary'".into());
        assert!(landed(&mut look, &roads));
        roads.definition_query = Some("highway = 'raceway'".into());
        assert!(!landed(&mut look, &roads));
        assert_eq!(look.starts, 3, "once for each query");
    }

    /// A change to the layer stops the look on its way, and so does closing the app.
    #[test]
    fn a_change_stops_the_look() {
        let mut look = Look::default();
        let ctx = egui::Context::default();
        let mut roads = layer(5_000, 4_999);
        look.has(&ctx, &roads, true);
        let first = look.stop.clone();
        roads.dataset.features.set_value(4_999, 0, Value::Text("raceway".into()));
        look.has(&ctx, &roads, true);
        assert!(first.load(Ordering::Relaxed));
        assert!(!landed(&mut look, &roads), "the features as they are now");
        // A few features are looked at in the frame, and so are all in the browser.
        assert!(look.has(&ctx, &layer(10, 3), true) && look.has(&ctx, &layer(5_000, 3), false));
        let last = look.stop.clone();
        drop(look);
        assert!(last.load(Ordering::Relaxed));
    }

    /// A look goes on while the pane asks for it in each frame, and is stopped when it doesn't.
    #[test]
    fn a_look_nobody_asks_for_is_stopped() {
        let mut look = Look::default();
        let ctx = egui::Context::default();
        let roads = layer(5_000, 4_999);
        look.has(&ctx, &roads, true);
        // As when the thread hasn't landed yet, however fast it is.
        look.state = Some(State::Looking(Slot::default()));
        look.frame();
        assert!(look.looking() && !look.stop.load(Ordering::Relaxed));
        look.frame();
        assert!(!look.looking() && look.stop.load(Ordering::Relaxed));
        // An answer is kept.
        assert!(landed(&mut look, &roads));
        look.frame();
        look.frame();
        assert!(look.has(&ctx, &roads, true));
        assert_eq!(look.starts, 2);
    }

    /// A look stopped among the features ends there. The first check is the one of the query.
    #[test]
    fn a_stopped_look_ends() {
        struct AtThird(std::sync::atomic::AtomicUsize);
        impl progress::Probe for AtThird {
            fn cancelled(&self) -> bool {
                self.0.fetch_add(1, Ordering::Relaxed) >= 2
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let probe = Arc::new(AtThird(Default::default()));
        let _installed = progress::install(Some(probe.clone()));
        assert!(has_road_types(&layer(5_000, 4_999)).is_err());
        assert_eq!(probe.0.load(Ordering::Relaxed), 3, "it went on after it was stopped");
    }
}
