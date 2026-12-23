//! Every control on a surface can be reached: none lies on another drawn on the same layer (a menu
//! or dialog is a layer of its own, drawn over the window on purpose), none is cut off where
//! scrolling doesn't bring it into view, and no text is painted on other text; the same for each
//! menu on it, opened in turn. Drawn in a stand-in for a long language ([`crate::i18n::pseudo`]).
//!
//! The desktop's surfaces are in `desktop`; the phone's, in `rustgis-ui-touch`, which reaches
//! this through the `testing` feature and drives its own window ([`Window`]).
//!
//! It runs on Linux only: what a surface says differs a little by platform (shortcuts, tools found),
//! and one is enough to see a row that doesn't fit.
//!
//! What it can't see: text in an image (a map's labels are the map's), a menu within a menu, and a
//! popup given an id of its own.

use crate::RustGisApp;
use crate::i18n::pseudo;
use egui::accesskit::{Action, ActionRequest, Role, TreeId};
use egui::{Event, Id, LayerId, Rect, Vec2, vec2};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

thread_local! {
    /// Downloads started on this thread through `fetch_within` or the catalogs' `fetch`, so a
    /// surface that downloads that way as it opens fails however quickly the download ends. Code
    /// that calls `cache::download` itself isn't counted.
    static DOWNLOADS: Cell<usize> = const { Cell::new(0) };
    /// The text painted in the last frame, read before the frame ends: its output has no layers.
    static PAINTED: RefCell<Vec<Painted>> = const { RefCell::new(Vec::new()) };
    /// The role and name of each widget the last frame gave one (`widget_info`).
    static NAMED: RefCell<HashMap<Id, (Role, String)>> = RefCell::new(HashMap::new());
}

/// The window a surface is shown in: the app, run a frame at a time (as `egui_kittest`'s harness
/// runs one), each frame ending in [`keep_frame`].
pub trait Window {
    /// The window's context.
    fn ctx(&self) -> &egui::Context;
    /// The app it shows.
    fn app(&mut self) -> &mut RustGisApp;
    /// Runs `steps` frames.
    fn run_steps(&mut self, steps: usize);
    /// Queues `event` for the next frame.
    fn event(&mut self, event: Event);
    /// Makes the window `size`.
    fn set_size(&mut self, size: Vec2);
}

/// A line of text painted in a frame: a control's label, or text painted without one.
#[derive(Clone, Debug)]
struct Painted {
    layer: LayerId,
    text: String,
    /// Where it is, cut to its clip rectangle: empty when it is out of view.
    rect: Rect,
    /// All of it, in view or not.
    full: Rect,
    /// What clips it: two lines clipped alike are in the same scrolled area.
    clip: Rect,
}

/// Keeps what the check reads of this frame: the text painted, and each widget's role and name.
/// The window calls it at the end of each frame, after the app has drawn.
pub fn keep_frame(ctx: &egui::Context) {
    let ids: Vec<Id> = ctx.viewport(|v| v.this_pass.widgets.layers().flat_map(|(_, w)| w.iter().map(|w| w.id)).collect());
    let named = ids
        .into_iter()
        .filter(|id| ctx.has_accesskit_node(*id))
        .filter_map(|id| {
            let found = ctx.accesskit_node_builder(id, |node| {
                let label = node.label().or_else(|| node.placeholder()).unwrap_or_default().to_string();
                (node.role(), label)
            });
            found.map(|named| (id, named))
        })
        .collect();
    NAMED.set(named);
    let mut layers: HashSet<LayerId> = ctx.memory(|m| m.areas().visible_layer_ids().into_iter().collect());
    layers.insert(LayerId::background());
    ctx.viewport(|v| layers.extend(v.this_pass.widgets.layers().map(|(l, _)| *l)));
    let mut out = Vec::new();
    ctx.graphics(|g| {
        for layer in layers {
            for s in g.get(layer).into_iter().flat_map(|list| list.all_entries()) {
                text_rows(layer, s.clip_rect, &s.shape, &mut out);
            }
        }
    });
    PAINTED.set(out);
}

/// The rows of text in `shape`, cut to `clip`.
fn text_rows(layer: LayerId, clip: Rect, shape: &egui::Shape, out: &mut Vec<Painted>) {
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| text_rows(layer, clip, s, out)),
        egui::Shape::Text(t) if t.angle == 0.0 && t.opacity_factor > 0.0 => {
            for row in &t.galley.rows {
                let text: String = row.row.glyphs.iter().map(|g| g.chr).collect();
                // Spaces before a label leave room for its icon, painted there.
                let full = row.rect_without_leading_space().translate(t.pos.to_vec2());
                let rect = full.intersect(clip);
                if !text.trim().is_empty() && full.width() > SLACK && full.height() > SLACK {
                    out.push(Painted { layer, text, rect, full, clip });
                }
            }
        }
        _ => {}
    }
}

/// Counts a download started.
pub(crate) fn downloaded() {
    DOWNLOADS.set(DOWNLOADS.get() + 1);
}

/// How much of a control may be covered or cut off: rounding and borders.
const SLACK: f32 = 2.5;

/// A control drawn in the last frame.
#[derive(Clone)]
struct Control {
    id: Id,
    parent: Id,
    layer: LayerId,
    /// All of it.
    rect: Rect,
    /// The part its clip rectangle leaves.
    seen: Rect,
    role: Role,
    label: String,
}

impl Control {
    /// How much of its width and height is cut off.
    fn cut(&self) -> Vec2 {
        (self.rect.size() - self.seen.size().max(Vec2::ZERO)).max(Vec2::ZERO)
    }

    fn name(&self) -> String {
        format!("{:?} \"{}\"", self.role, pseudo::unpadded(&self.label))
    }
}

/// Whether a user works a widget of this role. Not an edge that resizes a panel or window: those
/// lie along other controls by design, and meet at corners.
fn interactive(role: Role) -> bool {
    egui::accessibility::is_input(role) && role != Role::Splitter
}

/// The controls drawn in the last frame.
fn controls(h: &dyn Window) -> Vec<Control> {
    let named = NAMED.with_borrow(|n| n.clone());
    h.ctx().viewport(|v| {
        let widgets = v.prev_pass.widgets.layers().flat_map(|(layer, widgets)| widgets.iter().map(move |w| (*layer, w)));
        widgets
            .filter(|(_, w)| w.visible && w.rect.is_finite() && w.rect.width() > SLACK && w.rect.height() > SLACK)
            .filter_map(|(layer, w)| {
                let (role, label) = named.get(&w.id)?.clone();
                interactive(role).then_some(Control {
                    id: w.id,
                    parent: w.parent_id,
                    layer,
                    rect: w.rect,
                    seen: w.interact_rect,
                    role,
                    label,
                })
            })
            .collect()
    })
}

/// Whether `a` and `b` lie on each other where they shouldn't.
fn overlap(a: &Control, b: &Control) -> bool {
    lie_on(a, b, a.seen.intersect(b.seen))
}

/// Whether `a` and `b`, in the same scrolled area, lie on each other wherever it is scrolled: their
/// whole rectangles, in view or not.
fn overlap_whole(a: &Control, b: &Control) -> bool {
    lie_on(a, b, a.rect.intersect(b.rect))
}

/// Whether `a` and `b` lie on each other over `both` where they shouldn't.
fn lie_on(a: &Control, b: &Control, both: Rect) -> bool {
    if a.layer != b.layer || a.parent == b.id || b.parent == a.id || both.width() <= SLACK || both.height() <= SLACK {
        return false;
    }
    // A tab's own close button: small, on the tab, and named for it.
    let closes = |tab: &Control, close: &Control| {
        tab.rect.expand(0.5).contains_rect(close.rect)
            && close.rect.width() <= 20.0
            && pseudo::unpadded(&close.label) == format!("Close {}", pseudo::unpadded(&tab.label))
    };
    // An arrow that scrolls a strip lies on the end of what it scrolls: narrow, as tall as the
    // strip, with the control it covers inside its height.
    let scrolls = |arrow: &Control, under: &Control| {
        arrow.rect.width() <= 26.0
            && arrow.rect.expand2(vec2(0.0, SLACK)).y_range().contains(under.rect.min.y)
            && arrow.rect.expand2(vec2(0.0, SLACK)).y_range().contains(under.rect.max.y)
            && pseudo::unpadded(&arrow.label).starts_with("Scroll the ")
    };
    !(closes(a, b) || closes(b, a) || scrolls(a, b) || scrolls(b, a))
}

/// Scrolls the control into view, as a screen reader asks for it. `None` when it is gone then;
/// else it where it is then, and the controls it lies on there.
fn cut_after_scrolling(h: &mut dyn Window, id: Id) -> Option<(Control, Vec<Control>)> {
    let request = ActionRequest { action: Action::ScrollIntoView, target_tree: TreeId::ROOT, target_node: id.accesskit_id(), data: None };
    h.event(Event::AccessKitActionRequest(request));
    h.run_steps(3);
    let now = controls(h);
    let it = now.iter().find(|c| c.id == id)?;
    Some((it.clone(), now.iter().filter(|o| o.id != id && overlap(it, o)).cloned().collect()))
}

/// The most controls cut off sideways, and places that cut them off at the top or bottom, a surface
/// may have. Each costs a scroll; a surface with more fails rather than leaving some unchecked.
const MOST_CLIPS: usize = 80;

/// What the bare window shows: where each control is and what of it is in view, and the text
/// painted, with where.
#[derive(Default)]
struct Bare {
    controls: HashMap<Id, (Rect, Rect)>,
    /// Each caption, by layer, text and place, with how many times it is painted there.
    texts: HashMap<(LayerId, String, [i32; 4]), usize>,
    /// Layers left out altogether: under a menu, what the surface shows.
    under: HashSet<LayerId>,
}

impl Bare {
    /// What the harness shows now.
    fn of(h: &dyn Window) -> Self {
        let controls = controls(h).iter().map(|c| (c.id, (c.rect, c.seen))).collect();
        let mut texts = HashMap::new();
        PAINTED.with_borrow(|p| p.iter().for_each(|t| *texts.entry((t.layer, t.text.clone(), corners(t.full))).or_default() += 1));
        Bare { controls, texts, under: HashSet::new() }
    }
}

/// `r`'s corners, to the pixel.
fn corners(r: Rect) -> [i32; 4] {
    [r.min.x, r.min.y, r.max.x, r.max.y].map(|v| v.round() as i32)
}

/// Whether `c` is where the bare window has it, so its own surfaces test it.
fn unmoved(bare: &Bare, c: &Control) -> bool {
    bare.controls.get(&c.id).is_some_and(|(rect, seen)| {
        let same = |a: Rect, b: Rect| (a.min - b.min).length() < 0.5 && (a.max - b.max).length() < 0.5;
        same(*rect, c.rect) && same(*seen, c.seen)
    })
}

/// Text painted on other text in the last frame, in the part of each in view: a caption over a
/// caption, a label run past its control's edge onto the next. Text the bare window shows where it
/// shows it is left to the surfaces of the whole window, as its controls are.
fn text_on_text(at: &str, whole_window: bool, bare: &Bare) -> BTreeSet<String> {
    let texts: Vec<Painted> = PAINTED.with_borrow(|p| p.iter().filter(|t| !bare.under.contains(&t.layer)).cloned().collect());
    // Which are the bare window's, each of its captions matched once: one more like it is new.
    let mut left = bare.texts.clone();
    let window: Vec<bool> = texts
        .iter()
        .map(|t| {
            let n = left.get_mut(&(t.layer, t.text.clone(), corners(t.full)));
            !whole_window && n.is_some_and(|n| std::mem::replace(n, n.saturating_sub(1)) > 0)
        })
        .collect();
    let mut found = BTreeSet::new();
    for (i, a) in texts.iter().enumerate() {
        for (j, b) in texts.iter().enumerate().skip(i + 1) {
            // In the same scrolled area, whole, wherever it is scrolled: a row out of view counts.
            let both = if a.clip == b.clip { a.full.intersect(b.full) } else { a.rect.intersect(b.rect) };
            // A halo or shadow is the same text again, a pixel or two off; the same text in the same
            // place is two captions drawn on each other.
            let apart = (a.full.center() - b.full.center()).length();
            let halo = a.text == b.text && apart > 0.1 && apart < 3.0;
            if a.layer != b.layer || both.width() <= SLACK || both.height() <= SLACK || halo || (window[i] && window[j]) {
                continue;
            }
            let (a, b) = if (a.full.min.y, a.full.min.x) <= (b.full.min.y, b.full.min.x) { (a, b) } else { (b, a) };
            found.insert(format!("{at}: text \"{}\" on text \"{}\"", pseudo::unpadded(&a.text), pseudo::unpadded(&b.text)));
        }
    }
    found
}

/// The problems on the surface shown, each as `surface at width: what control`.
fn problems(h: &mut dyn Window, surface: &str, whole_window: bool, bare: &Bare) -> Vec<String> {
    let at = format!("{surface} at {}", h.ctx().content_rect().width());
    let mut found = Vec::new();
    let all: Vec<Control> = controls(h).into_iter().filter(|c| !bare.under.contains(&c.layer)).collect();
    // In a menu, `under` holds the layers already drawn before it opened. Every control
    // left in `all` is on the popup's layers. Egui keeps one popup open per viewport.
    if !bare.under.is_empty() {
        for control in &all {
            let advice = match control.role {
                Role::ComboBox => "Put the choices in menu rows or a submenu (submenu, submenu_row or long_submenu).",
                Role::ColorWell => "Draw the picker in the menu with CloseOnClickOutside, or put the colour button in a pane or dialog.",
                _ => continue,
            };
            found.push(format!("{at}: {} opens a popup that closes its menu. {advice}", control.name()));
        }
    }
    // What the bare window shows (the header, the ribbon, the Layers pane) is tested on the surfaces
    // of the whole window, not again on each of the rest, unless this surface moves or narrows it.
    let here: Vec<&Control> = all.iter().filter(|c| whole_window || !unmoved(bare, c)).collect();
    // Each pair once, by its controls: two pairs of the same names are two problems.
    let mut overlaps: HashMap<(u64, u64), String> = HashMap::new();
    let mut note = |a: &Control, b: &Control| {
        // Named in the order drawn, so one pair is one line however it was found.
        let (a, b) = if (a.rect.min.y, a.rect.min.x) <= (b.rect.min.y, b.rect.min.x) { (a, b) } else { (b, a) };
        let ids = (a.id.value().min(b.id.value()), a.id.value().max(b.id.value()));
        overlaps.entry(ids).or_insert_with(|| format!("{at}: overlap {} and {}", a.name(), b.name()));
    };
    // The window's own controls, left where they are, aren't checked again, but nothing of this
    // surface may lie on them.
    let kept: Vec<&Control> = all.iter().filter(|c| !whole_window && unmoved(bare, c)).collect();
    for (i, a) in here.iter().enumerate() {
        for b in here[i + 1..].iter().chain(&kept).filter(|b| overlap(a, b)) {
            note(a, b);
        }
    }
    // Controls cut off by the same edge are in the same clipped area: scrolling to the one furthest
    // past it shows whether that area scrolls.
    // (furthest past the edge, tallest, how many).
    let mut clips: HashMap<(LayerId, [i32; 4]), (&Control, &Control, usize)> = HashMap::new();
    // The controls each edge cuts: in one scrolled area, so they are compared whole.
    let mut members: HashMap<(LayerId, [i32; 4]), Vec<&Control>> = HashMap::new();
    // The Script pane's box scrolls its own text inside a view the pane sizes: cut off at the top
    // or bottom, with a few lines in view, is how it is used. Only it is let through.
    let scrolls_itself = |c: &Control| c.id == egui::Id::unique("script_text") && c.seen.height() >= 3.0 * 16.0;
    for c in here.iter().filter(|c| c.cut().x <= SLACK && c.cut().y > SLACK && !scrolls_itself(c)) {
        let past = |e: f32, v: f32, sign: f32| if (v - e) * sign > SLACK { e.round() as i32 } else { i32::MIN };
        let edges = [
            past(c.seen.min.x, c.rect.min.x, -1.0),
            past(c.seen.max.x, c.rect.max.x, 1.0),
            past(c.seen.min.y, c.rect.min.y, -1.0),
            past(c.seen.max.y, c.rect.max.y, 1.0),
        ];
        // How far past the edge: these are cut on one axis, so their cut is that distance.
        let beyond = |c: &Control| c.cut().length();
        members.entry((c.layer, edges)).or_default().push(c);
        let entry = clips.entry((c.layer, edges)).or_insert((c, c, 0));
        entry.2 += 1;
        if beyond(c) > beyond(entry.0) {
            entry.0 = c;
        }
        // The tallest too: one too tall for the area never fits, wherever it is scrolled.
        if c.rect.height() > entry.1.rect.height() {
            entry.1 = c;
        }
    }
    assert!(clips.len() <= MOST_CLIPS, "{at}: {} places clip controls; check them in parts", clips.len());
    for group in members.values() {
        for (i, a) in group.iter().enumerate() {
            for b in group[i + 1..].iter().filter(|b| overlap_whole(a, b)) {
                note(a, b);
            }
        }
    }
    // Text painted on other text: before the probes, and after each for rows it scrolled into
    // view.
    let on_text = text_on_text(&at, whole_window, bare);
    found.extend(on_text.iter().cloned());
    // Scrolled into view, a control is checked again for lying on another: one out of view had no
    // part in view to compare.
    // Text on text each probe brings into view, before the next scrolls it away again.
    let mut scrolled = BTreeSet::new();
    let mut probe = |h: &mut dyn Window, c: &Control, more: &str, found: &mut Vec<String>| match cut_after_scrolling(h, c.id) {
        None => found.push(format!("{at}: gone when scrolled to {}{more}", c.name())),
        Some((now, on)) => {
            scrolled.extend(text_on_text(&at, whole_window, bare));
            if now.cut().max_elem() > SLACK {
                found.push(format!("{at}: cut off {}{more}", c.name()));
            }
            // Against the window's unmoved controls too: what is scrolled to is the surface's.
            for o in &on {
                note(&now, o);
            }
        }
    };
    // Cut off sideways: each is scrolled to, since a row that doesn't scroll can share its edge with
    // one that does. Cut off at the bottom or top, they are mostly the rows of a list that scrolls.
    let mut sideways: Vec<&&Control> = here.iter().filter(|c| c.cut().x > SLACK).collect();
    // In the order drawn, as the clipped areas below.
    sideways.sort_by(|a, b| (a.rect.min.y, a.rect.min.x).partial_cmp(&(b.rect.min.y, b.rect.min.x)).unwrap_or(std::cmp::Ordering::Equal));
    assert!(sideways.len() <= MOST_CLIPS, "{at}: {} controls are cut off sideways; check them in parts", sideways.len());
    for c in sideways {
        probe(h, c, "", &mut found);
    }
    // In the order drawn: each scroll leaves its area where it stopped, so the order must not
    // change from run to run.
    let mut clips: Vec<_> = clips.into_values().collect();
    clips.sort_by(|a, b| {
        (a.0.rect.min.y, a.0.rect.min.x).partial_cmp(&(b.0.rect.min.y, b.0.rect.min.x)).unwrap_or(std::cmp::Ordering::Equal)
    });
    for (furthest, tallest, n) in clips {
        // How many it cuts: an area that cuts off one more is a new problem.
        let more = if n > 1 { format!(" and {} more", n - 1) } else { String::new() };
        probe(h, furthest, &more, &mut found);
        if tallest.id != furthest.id {
            probe(h, tallest, "", &mut found);
        }
    }
    found.extend(scrolled.difference(&on_text).cloned());
    let mut overlaps: Vec<String> = overlaps.into_values().collect();
    overlaps.sort();
    found.extend(overlaps);
    // Two controls of one name can't share a line.
    let mut seen: HashMap<String, usize> = HashMap::new();
    found
        .into_iter()
        .map(|f| {
            let n = seen.entry(f.clone()).or_default();
            *n += 1;
            if *n == 1 { f } else { format!("{f} ({n})") }
        })
        .collect()
}

/// The menus on the surface shown, each opened in turn: the problems in each, as
/// `surface at width: in the menu of control: what control`.
///
/// A menu is found by its popup: egui keeps a popup open only while it is drawn, so one opened for
/// a control stays open only when the control has one (`Popup::menu`, a combo box, a context
/// menu). A popup given an id of its own isn't found, nor a menu within a menu.
fn menus(h: &mut dyn Window, surface: &str, whole_window: bool, bare: &Bare) -> Vec<String> {
    let at = format!("{surface} at {}", h.ctx().content_rect().width());
    let mut found = Vec::new();
    let before = controls(h);
    let mut shown = Bare::of(h);
    // Every layer drawn on: a menu draws on one of its own.
    let drawn = |h: &dyn Window| -> HashSet<LayerId> {
        // An empty list (nothing to pick yet) is open too: its area is shown.
        let mut layers: HashSet<LayerId> = h.ctx().memory(|m| m.areas().visible_layer_ids().into_iter().collect());
        layers.extend(controls(h).iter().map(|c| c.layer));
        layers.extend(PAINTED.with_borrow(|p| p.iter().map(|t| t.layer).collect::<Vec<_>>()));
        layers
    };
    let layers = drawn(h);
    shown.under = layers.clone();
    let mut openers: Vec<Control> = before.iter().filter(|c| whole_window || !unmoved(bare, c)).cloned().collect();
    openers.sort_by(|a, b| (a.rect.min.y, a.rect.min.x).partial_cmp(&(b.rect.min.y, b.rect.min.x)).unwrap_or(std::cmp::Ordering::Equal));
    for c in openers {
        let popup = c.id.with("popup");
        egui::Popup::open_id(h.ctx(), popup);
        // A popup no control showed is forgotten at the end of the second frame, and stays so:
        // most controls open none, so they are told apart then, not after four frames.
        h.run_steps(2);
        if !egui::Popup::is_id_open(h.ctx(), popup) {
            continue;
        }
        // Opened, a long menu takes a few frames to settle: its first is laid out to measure it.
        h.run_steps(2);
        if !egui::Popup::is_id_open(h.ctx(), popup) {
            continue;
        }
        // A context menu opens where it is clicked: open it so.
        if drawn(h).is_subset(&layers) {
            egui::Popup::close_all(h.ctx());
            h.run_steps(1);
            // Scrolled into view first, as a user would: checking the surface can have scrolled its
            // list so the row is a sliver at the edge.
            let Some((now, _)) = cut_after_scrolling(h, c.id) else { continue };
            let pos = now.seen.center();
            h.event(Event::PointerMoved(pos));
            h.run_steps(1);
            for pressed in [true, false] {
                h.event(Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: Default::default() });
                h.run_steps(1);
            }
            h.run_steps(4);
        }
        let menu = format!("{at}: in the menu of {}: ", c.name());
        // Its own popup, open and drawn: a click that opened another's isn't this menu.
        if !egui::Popup::is_id_open(h.ctx(), popup) || drawn(h).is_subset(&layers) {
            found.push(format!("{menu}it doesn't open"));
        } else {
            // Only the menu's own controls and text: what was shown before is the surface's.
            for p in problems(h, "menu", false, &shown) {
                found.push(format!("{menu}{}", p.split_once(": ").map_or(p.as_str(), |(_, what)| what)));
            }
        }
        egui::Popup::close_all(h.ctx());
        h.event(Event::PointerGone);
        h.run_steps(2);
    }
    found
}

/// A surface: what a user sees at once, such as a pane, a dialog or a phone's sheet.
pub struct Surface {
    /// Its name, which starts each problem found on it.
    pub name: String,
    /// The commands that show it, run on a fresh app.
    pub commands: Vec<(&'static str, Value)>,
    /// What else readies it, after the commands: a page picked, a sheet raised in egui's memory.
    pub then: Box<dyn Fn(&mut RustGisApp, &egui::Context)>,
    /// Whether it is shown.
    pub shown: Box<dyn Fn(&RustGisApp, &egui::Context) -> bool>,
    /// It is the whole window (a ribbon tab, the start page): what the bare window shows is tested
    /// on it, rather than left to the surfaces that are.
    pub whole: bool,
    /// It shows the window as it is with nothing opened (the first ribbon tab, the phone's map),
    /// so it needn't show a control the bare window hasn't got.
    pub bare: bool,
}

impl Surface {
    /// `name`, shown by `commands` and shown while `shown` says so.
    pub fn new(
        name: impl Into<String>,
        commands: Vec<(&'static str, Value)>,
        shown: impl Fn(&RustGisApp, &egui::Context) -> bool + 'static,
    ) -> Self {
        Surface { name: name.into(), commands, then: Box::new(|_, _| {}), shown: Box::new(shown), whole: false, bare: false }
    }

    /// Readied by `then` after its commands.
    pub fn then(mut self, then: impl Fn(&mut RustGisApp, &egui::Context) + 'static) -> Self {
        self.then = Box::new(then);
        self
    }

    /// The whole window: see [`Surface::whole`].
    pub fn whole(mut self) -> Self {
        self.whole = true;
        self
    }

    /// The bare window: see [`Surface::bare`].
    pub fn bare(mut self) -> Self {
        self.whole = true;
        self.bare = true;
        self
    }
}

/// Where surfaces are tested: the window's sizes, the problems known there, and the app.
pub struct Suite {
    /// The window's sizes, each surface shown at every one.
    pub sizes: Vec<Vec2>,
    /// Problems there are today, as the test names them. Only take lines out: a new problem is
    /// fixed, not listed, and a line whose problem is gone fails the test.
    pub known: &'static [&'static str],
    /// The fewest controls read on a surface, on average: reading few would pass as few problems.
    pub min_controls: usize,
    /// A fresh app for the surface named.
    pub app: fn(&str) -> RustGisApp,
}

/// Shows `surface` in a fresh app; an error when it isn't shown or starts a download.
fn open(h: &mut dyn Window, suite: &Suite, surface: &Surface) -> Result<(), String> {
    let name = &surface.name;
    let downloads = DOWNLOADS.get();
    // A fresh app in the same window: fonts are loaded once, and nothing stays open.
    *h.app() = (suite.app)(name);
    h.ctx().memory_mut(|m| {
        m.data.clear();
        m.reset_areas();
    });
    if let Some(size) = suite.sizes.first() {
        h.set_size(*size);
    }
    h.run_steps(3);
    for (id, params) in &surface.commands {
        h.app().run(id, params.clone()).map_err(|e| format!("{name}: {id}: {e}"))?;
    }
    let ctx = h.ctx().clone();
    (surface.then)(h.app(), &ctx);
    h.run_steps(4);
    if DOWNLOADS.get() > downloads {
        return Err(format!("{name}: it downloads as it opens"));
    }
    if !(surface.shown)(h.app(), &ctx) { Err(format!("{name}: not shown")) } else { Ok(()) }
}

/// Shows each surface in `window` at each of the suite's sizes, in a stand-in for a long language,
/// and compares the problems found, on it and in its menus, with those the suite knows.
///
/// # Panics
///
/// On a problem found that the suite doesn't know, on one it knows that is gone, and on a surface
/// that doesn't open: it is a test's body.
pub fn run(window: &mut dyn Window, suite: &Suite, surfaces: Vec<Surface>) {
    assert!(!suite.sizes.is_empty(), "a suite shows its surfaces at one size at least");
    // Back as it was however this ends, a failed check included.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            pseudo::set(self.0);
        }
    }
    let _restore = Restore(pseudo::on());
    pseudo::set(true);
    let h = window;
    // The window with nothing opened: a surface shows controls it hasn't got.
    let opened = open(h, suite, &Surface::new("bare", Vec::new(), |_, _| true));
    assert!(opened.is_ok(), "{opened:?}. Fix the shared test window setup");
    let bare: Vec<Bare> = suite
        .sizes
        .iter()
        .map(|size| {
            h.set_size(*size);
            h.run_steps(3);
            Bare::of(h)
        })
        .collect();
    let (mut found, mut tested, mut read) = (BTreeSet::new(), BTreeSet::new(), 0);
    for surface in &surfaces {
        let opened = open(h, suite, surface);
        assert!(
            opened.is_ok(),
            "{opened:?}. For a new pane, dialog, view or sheet, add a surface with setup and a shown predicate that confirms it opened"
        );
        let name = &surface.name;
        for (size, bare) in suite.sizes.iter().zip(&bare) {
            // A surface that downloads as it is laid out at another size fails as one that
            // downloads as it opens does.
            let downloads = DOWNLOADS.get();
            h.set_size(*size);
            h.run_steps(3);
            let ctx = h.ctx().clone();
            assert!((surface.shown)(h.app(), &ctx), "{name} at {}: not shown. Fix the surface setup or its shown predicate", size.x);
            let all = controls(h);
            let own = surface.bare || all.iter().any(|c| !bare.controls.contains_key(&c.id));
            assert!(own, "{name} at {}: shows no control of its own. Give custom controls a role and name with widget_info", size.x);
            read += all.len();
            found.extend(problems(h, name, surface.whole, bare));
            assert!(DOWNLOADS.get() == downloads, "{name} at {}: it downloads as it is laid out", size.x);
            found.extend(menus(h, name, surface.whole, bare));
        }
        tested.insert(name.clone());
    }
    assert!(!tested.is_empty(), "no surfaces to test");
    assert_eq!(tested.len(), surfaces.len(), "two surfaces share a name");
    // Reading few of the controls would pass as few problems.
    let each = read / (tested.len() * suite.sizes.len());
    assert!(
        each >= suite.min_controls,
        "only {each} controls were read on a surface, on average. Check surface setup and give custom controls a role and name with widget_info"
    );
    let known: BTreeSet<String> =
        suite.known.iter().filter(|k| tested.iter().any(|s| k.starts_with(&format!("{s} at ")))).map(|k| k.to_string()).collect();
    let new: Vec<&String> = found.difference(&known).collect();
    assert!(
        new.is_empty(),
        "layout reach found new problems. For overlap or clipping, let the row wrap, scroll or shrink. For nested popups, follow the guidance below. Don't list new problems as known:\n{new:#?}"
    );
    let gone: Vec<&String> = known.difference(&found).collect();
    assert!(gone.is_empty(), "no longer there: take these out of the known problems:\n{gone:#?}");
}

#[cfg(test)]
mod desktop;
