//! The wizard's review step.
use super::elements::elements_value;
use super::map::{area_label, name_label};
use super::panels::panels_value;
use super::*;
use rustgis_engine::analysis::control::Control;
use rustgis_engine::cmd::layout::{PublicationPreview, publication_preview_work};
use rustgis_engine::map::Camera;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// The review step: the sheet once asked for, then what was picked; what to say in Messages, a
/// bug the preview's drawing met.
pub(super) fn review_step(ui: &mut egui::Ui, s: &Session, d: &mut Draft, off_frame: bool) -> Option<String> {
    let bug = preview_part(ui, s, d, off_frame);
    picked_rows(ui, s, d);
    bug
}

/// What was picked, step by step.
fn picked_rows(ui: &mut egui::Ui, s: &Session, d: &Draft) {
    let none = tl!("(none)");
    let or_none = |t: &str| if t.trim().is_empty() { none.to_string() } else { t.trim().to_string() };
    egui::Grid::new("publication_wizard_review").num_columns(2).spacing(egui::vec2(12.0, 6.0)).show(ui, |ui| {
        let mut row = |key: &str, value: String| {
            ui.label(egui::RichText::new(key).weak());
            // A long value wraps in what the keys leave rather than widening the window.
            ui.add(egui::Label::new(value).wrap());
            ui.end_row();
        };
        row(tl!("Size"), size_label(&d.size));
        // A mosaic's key map holds the panels when no area is picked.
        let extent = if d.mosaic() && d.area == Area::View {
            tl!("Around the panels").to_string()
        } else {
            area_label(s, &d.area, d.coords.as_ref())
        };
        row(tl!("Map extent"), extent);
        row(tl!("Name"), name_label(s, &d.name));
        if d.figure() {
            row(tl!("Elements"), elements_value(s, d));
            placement_rows(&mut row, s, d);
            row(tl!("Reference"), reference_value(d));
            return;
        }
        let turned = if rustgis_engine::map::layout::is_slide_page(&d.size) {
            tl!("Landscape")
        } else {
            match d.orientation {
                Orientation::Auto => tl!("Auto: the way the map comes out larger"),
                Orientation::Portrait => tl!("Portrait"),
                Orientation::Landscape => tl!("Landscape"),
            }
        };
        row(tl!("Orientation"), turned.to_string());
        let style = crate::ribbon::publication_style(&d.style).map(|s| s.0.to_string()).unwrap_or_else(|| d.style.clone());
        row(tl!("Style"), style);
        if d.mosaic() {
            row(tl!("Panels"), panels_value(s, d));
        }
        row(tl!("Elements"), elements_value(s, d));
        placement_rows(&mut row, s, d);
        kicker_row(&mut row, d);
        row(tl!("Title"), or_none(&d.title));
        row(tl!("Subtitle"), or_none(&d.subtitle));
        row(tl!("Note"), or_none(&d.note));
        figures_row(&mut row, d);
        let sources = lines(&d.sources).collect::<Vec<_>>().join("\n");
        row(tl!("Sources"), or_none(&sources));
        let headings = sheet_language().headings;
        heading_row(&mut row, d, 0, tl!("Sources heading"), headings[0]);
        row(tl!("Reference"), reference_value(d));
        heading_row(&mut row, d, 1, tl!("Reference heading"), headings[1]);
        heading_row(&mut row, d, 2, tl!("Column heading"), none);
        row(tl!("Credit line"), credit_value(d));
        let accent = d.accent.map(hex).unwrap_or_else(|| tl!("The style's own").to_string());
        row(tl!("Accent"), accent);
        paper_review_row(&mut row, d);
    });
    if d.figure() {
        figure_note(ui);
    }
}

/// What a preview was drawn from, compared each frame it is shown: the area as picked, not
/// resolved ([`create_params`] may walk a whole layer), and what of the session the sheet reads
/// (`revision` moves with every command).
#[derive(PartialEq)]
struct Key {
    sent: Value,
    area: Area,
    coords: Option<Coords>,
    revision: u64,
    opened: u64,
    camera: Camera,
    view: (f64, f64),
}

impl Key {
    fn now(s: &Session, d: &Draft) -> Self {
        Self {
            sent: d.sent(s),
            area: d.area.clone(),
            coords: d.coords.clone(),
            revision: s.revision,
            opened: s.opened,
            camera: s.map().camera,
            view: s.view_size,
        }
    }
}

/// The sheet asked for last: being drawn, drawn, or why there is none.
pub(super) struct Preview {
    key: Key,
    shown: Shown,
}

enum Shown {
    Drawing(Drawing),
    /// Told to stop, by Cancel or a change of what it draws, and not ended yet: a long step (a
    /// raster, one feature's path) runs to its end, so no other starts beside it.
    Stopping(Drawing),
    Drawn(Result<Picture, String>),
}

impl Preview {
    /// What is left of it once Cancel is pressed or what it was drawn from changes: only a
    /// drawing still running, told to stop.
    fn stopped(self) -> Option<Self> {
        match self.shown {
            Shown::Drawing(drawing) | Shown::Stopping(drawing) => {
                drawing.stop();
                Some(Self { key: self.key, shown: Shown::Stopping(drawing) })
            }
            Shown::Drawn(_) => None,
        }
    }
}

/// A sheet being drawn on a thread of its own, cancelled when dropped, as the wizard closing
/// drops it; its thread ends at its next look.
struct Drawing {
    made: Receiver<Result<PublicationPreview, String>>,
    control: std::sync::Arc<Control>,
    /// The page drawing's own stop ([`rustgis_engine::render::cancel`]).
    frames: std::sync::Arc<AtomicBool>,
}

impl Drawing {
    /// Tells the thread to stop: its reads look at the control, the page drawing at the flag.
    fn stop(&self) {
        self.control.cancel();
        self.frames.store(true, Ordering::Relaxed);
    }
}

impl Drop for Drawing {
    fn drop(&mut self) {
        self.stop();
        // What it met is still to be heard: the wizard goes in many places, none with the app at
        // hand, so its answer is kept for [`land_left`].
        let made = std::mem::replace(&mut self.made, channel().1);
        // Not kept while the thread itself is ending, with the app, or while the list is being
        // read: a destructor never panics.
        let _ = LEFT.try_with(|left| left.try_borrow_mut().map(|mut left| left.push(made)));
    }
}

thread_local! {
    /// The answers of drawings whose [`Drawing`] was dropped, on the interface's thread. One
    /// already read has nothing more to say.
    static LEFT: RefCell<Vec<Receiver<Result<PublicationPreview, String>>>> = const { RefCell::new(Vec::new()) };
}

struct Picture {
    texture: egui::TextureHandle,
    warnings: Vec<String>,
    /// Something was still on its way when it was drawn.
    pending: bool,
}

fn picture(ctx: &egui::Context, made: PublicationPreview) -> Picture {
    let size = [made.pixmap.width() as usize, made.pixmap.height() as usize];
    let pixels = egui::ColorImage::from_rgba_premultiplied(size, made.pixmap.data());
    Picture {
        texture: ctx.load_texture("publication_preview", pixels, egui::TextureOptions::LINEAR),
        warnings: made.warnings,
        pending: made.pending.frames || made.pending.legends,
    }
}

/// Starts drawing the sheet Create would make: on a thread of its own with `off_frame` (the
/// desktop app, and the phone's desktop interface, whose windows it would otherwise hold), else
/// here (the browser, which has one thread, tests and the examples). The area is resolved here
/// either way, as Create does, since it reads the wizard's draft and the session: about 2 ms for
/// 100,000 selected features and 4 ms for a layer of as many with a definition query (a debug
/// build).
fn draw(ctx: &egui::Context, s: &Session, d: &Draft, off_frame: bool) -> Shown {
    let params = match create_params(s, d) {
        Ok(params) => params,
        Err(e) => return Shown::Drawn(Err(e)),
    };
    let work = publication_preview_work(s, params);
    if !off_frame {
        return Shown::Drawn(work().map(|made| picture(ctx, made)));
    }
    let (send, made) = channel();
    let control = Control::stoppable();
    let frames = std::sync::Arc::new(AtomicBool::new(false));
    let (stop, stop_frames, repaint) = (control.clone(), frames.clone(), ctx.clone());
    let spawned = std::thread::Builder::new().name("Layout preview".into()).spawn(move || {
        let _frames = rustgis_engine::render::cancel::install(stop_frames);
        let drawn = rustgis_engine::analysis::run_under("Layout preview", &stop, work);
        // A dropped one's answer is read by [`land_left`].
        let _ = send.send(drawn);
        repaint.request_repaint();
    });
    match spawned {
        Ok(_) => Shown::Drawing(Drawing { made, control, frames }),
        Err(e) => refused(&e),
    }
}

/// Says in Messages a bug met by a drawing the wizard left before hearing of it: called every
/// frame, whatever dialog is open. `true` while one is still drawing.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn land_left(app: &mut RustGisApp) -> bool {
    LEFT.with(|left| {
        let mut left = left.borrow_mut();
        left.retain(|made| match made.try_recv() {
            Err(TryRecvError::Empty) => true,
            answer => {
                if let Some(bug) = answer.ok().and_then(bug_met) {
                    app.session.warn(bug);
                }
                false
            }
        });
        !left.is_empty()
    })
}

/// The bug a drawing nothing is shown of met, for Messages.
fn bug_met(made: Result<PublicationPreview, String>) -> Option<String> {
    made.err().filter(|e| rustgis_engine::data::incident::named(e).is_some())
}

/// A preview the system refused a thread for.
fn refused(e: &std::io::Error) -> Shown {
    Shown::Drawn(Err(crate::thread_refused(e)))
}

/// Drops the preview, its drawing told to stop, once what it was drawn from changes: asked each
/// frame whatever the step, so a choice changed elsewhere stops a drawing then.
pub(super) fn drop_stale_preview(s: &Session, d: &mut Draft) {
    if d.preview.as_ref().is_some_and(|p| p.key != Key::now(s, d)) {
        d.preview = d.preview.take().and_then(Preview::stopped);
    }
}

/// The Preview button, and under it the sheet it last drew, as wide as the step, with what Create
/// would warn of; a refusal in its place. While it draws, a spinner and Cancel. Returns the text
/// of a bug caught in a drawing that just ended, for Messages.
fn preview_part(ui: &mut egui::Ui, s: &Session, d: &mut Draft, off_frame: bool) -> Option<String> {
    let mut bug = None;
    if let Some(preview) = &mut d.preview
        && let Shown::Drawing(drawing) | Shown::Stopping(drawing) = &preview.shown
    {
        let made = match drawing.made.try_recv() {
            Ok(made) => Some(made),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(tl!("The preview couldn't be drawn.").to_string())),
        };
        if let Some(made) = made {
            if matches!(preview.shown, Shown::Stopping(_)) {
                // Cancelled, so nothing of it is shown; a bug it met is still said.
                bug = bug_met(made);
                d.preview = None;
            } else {
                preview.shown = Shown::Drawn(made.map(|made| picture(ui.ctx(), made)));
                bug = incident(&preview.shown);
            }
        }
    }
    let busy = d.preview.as_ref().is_some_and(|p| !matches!(p.shown, Shown::Drawn(_)));
    let mut cancel = false;
    ui.horizontal(|ui| {
        if ui.add_enabled(!busy, egui::Button::new(tl!("Preview"))).clicked() {
            let shown = draw(ui.ctx(), s, d, off_frame);
            bug = incident(&shown);
            d.preview = Some(Preview { key: Key::now(s, d), shown });
        }
        // Asked after the click, so Cancel shows from the frame the drawing starts.
        match d.preview.as_ref().map(|p| &p.shown) {
            Some(Shown::Drawing(_)) => {
                ui.spinner();
                cancel = ui.button(tl!("Cancel preview")).clicked();
            }
            Some(Shown::Stopping(_)) => {
                ui.spinner();
                ui.label(tl!("Cancelling the preview…"));
            }
            _ => {}
        }
    });
    if cancel {
        d.preview = d.preview.take().and_then(Preview::stopped);
    }
    let Some(Preview { shown: Shown::Drawn(shown), .. }) = &d.preview else {
        ui.separator();
        return bug;
    };
    match shown {
        Err(e) => {
            ui.add(egui::Label::new(egui::RichText::new(e).color(ui.visuals().error_fg_color)).wrap());
        }
        Ok(shown) => {
            let size = shown.texture.resolution_vec2();
            let size = size * (ui.available_width() / size.x);
            let picture = egui::Image::new((shown.texture.id(), size)).alt_text(tl!("Preview of the sheet"));
            ui.add(picture);
            if shown.pending {
                ui.add(egui::Label::new(tl!("Some content was still loading: press Preview to draw it again.")).wrap());
            }
            for warning in &shown.warnings {
                ui.add(egui::Label::new(warning).wrap());
            }
        }
    }
    ui.separator();
    bug
}

/// What `shown` says of a bug caught while drawing it ([`rustgis_engine::data::incident`]).
fn incident(shown: &Shown) -> Option<String> {
    match shown {
        Shown::Drawn(Err(e)) if rustgis_engine::data::incident::named(e).is_some() => Some(e.clone()),
        _ => None,
    }
}

/// The placement's row, and one more when Create also makes it the favourite.
fn placement_rows(row: &mut impl FnMut(&str, String), s: &Session, d: &Draft) {
    row(tl!("Placement"), d.arrangement.label(s));
    if d.favourite_to_set(s).is_some() {
        row(tl!("Favourite"), tl!("Create makes this arrangement the favourite").to_string());
    }
}

/// The reference as it will be drawn: the lines typed, or the command's default; left out, none,
/// but lines typed then are said not to be used.
fn reference_value(d: &Draft) -> String {
    let typed = lines(&d.reference).collect::<Vec<_>>().join("\n");
    match d.left_out(Field::Reference) {
        Some(_) if typed.is_empty() => tl!("(none)").to_string(),
        Some(_) => tl!("(none; the lines typed aren't used)").to_string(),
        None if typed.is_empty() && d.elements.frame_grid => {
            tl!("The default: projection, datum and graticule, filled in on the sheet").to_string()
        }
        None if typed.is_empty() => tl!("The default: projection and datum, filled in on the sheet").to_string(),
        None => typed,
    }
}

/// The credit line as it will be drawn: the one typed, or the command's default; switched off,
/// none, but one typed then is said not to be used.
fn credit_value(d: &Draft) -> String {
    let typed = d.author.trim();
    match d.off(Field::Author) {
        true if typed.is_empty() => tl!("(none)").to_string(),
        true => tl!("(none; the line typed isn't used)").to_string(),
        false if typed.is_empty() => default_credit(),
        false => typed.to_string(),
    }
}

/// A heading's row: the one typed, or `or` for the command's; for a section left out, none, but
/// one typed there is said not to be used rather than dropped unseen.
fn heading_row(row: &mut impl FnMut(&str, String), d: &Draft, at: usize, label: &str, or: &str) {
    let typed = d.headings[at].trim();
    let value = match d.left_out(Field::Heading(at)) {
        None if typed.is_empty() => or.to_string(),
        None => typed.to_string(),
        Some(_) if typed.is_empty() => return,
        Some(why) => not_used(why, typed),
    };
    row(label, value);
}

/// `typed`, said not to be used and why, rather than dropped unseen.
fn not_used(why: LeftOut, typed: &str) -> String {
    let text = [("text", typed)];
    // Each template at its own call, where catalog extraction sees it.
    match why {
        LeftOut::NoSources => i18n::fmt("{text} (not used: no sources)", &text),
        LeftOut::NoReference => i18n::fmt("{text} (not used: no reference)", &text),
        LeftOut::NotEditorial => i18n::fmt("{text} (not used: not an editorial sheet)", &text),
        LeftOut::NotEdge => i18n::fmt("{text} (not used: not an edge sheet)", &text),
        LeftOut::NoFigures => i18n::fmt("{text} (not used: not an edge or panel sheet)", &text),
    }
}

/// The kicker: its text on an edge sheet; on another, said not to be used, and no row with nothing
/// typed.
fn kicker_row(row: &mut impl FnMut(&str, String), d: &Draft) {
    let typed = d.kicker.trim();
    let value = match d.left_out(Field::Kicker) {
        None if typed.is_empty() => tl!("(none)").to_string(),
        None => typed.to_string(),
        Some(_) if typed.is_empty() => return,
        Some(why) => not_used(why, typed),
    };
    row(tl!("Kicker"), value);
}

/// The headline figures, one per line, as `kicker_row` says the kicker; a label typed with no value
/// is said not to be used.
fn figures_row(row: &mut impl FnMut(&str, String), d: &Draft) {
    let left_out = d.left_out(Field::FigureValue(0));
    let typed: Vec<String> = d
        .figures
        .iter()
        .map(|(value, label)| (value.trim(), label.trim()))
        .filter_map(|(value, label)| match (value.is_empty(), label.is_empty()) {
            (true, true) => None,
            (false, true) => Some(value.to_string()),
            (false, false) => Some(format!("{value} · {label}")),
            (true, false) if left_out.is_some() => Some(label.to_string()),
            (true, false) => Some(i18n::fmt("{label} (label without a value isn't used)", &[("label", label)])),
        })
        .collect();
    let typed = typed.join("\n");
    let value = match left_out {
        None if typed.is_empty() => tl!("(none)").to_string(),
        None => typed,
        Some(_) if typed.is_empty() => return,
        // Each line says it: said once, it would read as the last figure's alone.
        Some(why) => typed.lines().map(|line| not_used(why, line)).collect::<Vec<_>>().join("\n"),
    };
    row(tl!("Figures"), value);
}

/// An edge sheet's paper; one picked for another style is said not to be used.
fn paper_review_row(row: &mut impl FnMut(&str, String), d: &Draft) {
    let value = match (d.paper_sent(), d.paper.filter(|&c| c != egui::Color32::WHITE)) {
        (Some(c), _) => hex(c),
        _ if d.edge() => tl!("White").to_string(),
        (None, Some(c)) => not_used(LeftOut::NotEdge, &hex(c)),
        (None, None) => return,
    };
    row(tl!("Paper"), value);
}

#[cfg(test)]
mod tests {
    use super::harness::*;
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::kittest::{NodeT, Queryable};

    #[test]
    fn slide_review_shows_landscape_and_preserves_each_paper_choice() {
        for size in ["slide-16x9", "slide-4x3"] {
            for (orientation, radio, paper_value, profile) in [
                (Orientation::Auto, "Auto", "Auto: the way the map comes out larger", "a4"),
                (Orientation::Portrait, "Portrait", "Portrait", "a4-portrait"),
                (Orientation::Landscape, "Landscape", "Landscape", "a4-landscape"),
            ] {
                let mut app = app();
                open(&mut app);
                let mut h = harness(app);
                h.get_by_role_and_label(Role::RadioButton, radio).click();
                h.run_steps(4);
                h.get_by_role(Role::ComboBox).click();
                h.run_steps(4);
                h.get_by_label(&size_label(size)).scroll_to_me();
                h.run_steps(4);
                h.get_by_label(&size_label(size)).click();
                h.run_steps(4);
                h.get_by_role_and_label(Role::Button, "Review").click();
                h.run_steps(4);
                assert!(h.query_by_label("Landscape").is_some(), "{size} with {radio}");
                assert!(h.query_by_label("Portrait").is_none());
                assert!(h.query_by_label("Auto: the way the map comes out larger").is_none());
                let d = h.state().dialogs.publication.as_ref().unwrap();
                assert_eq!(d.orientation, orientation);
                assert_eq!(d.params()["profile"], size);
                h.get_by_role_and_label(Role::Button, "Size").click();
                h.run_steps(4);
                h.get_by_role(Role::ComboBox).click();
                h.run_steps(4);
                h.get_by_label(&size_label("a4")).scroll_to_me();
                h.run_steps(4);
                h.get_by_label(&size_label("a4")).click();
                h.run_steps(4);
                h.get_by_role_and_label(Role::Button, "Review").click();
                h.run_steps(4);
                assert!(h.query_by_label(paper_value).is_some(), "paper after {size} with {radio}");
                let d = h.state().dialogs.publication.as_ref().unwrap();
                assert_eq!(d.orientation, orientation);
                assert_eq!(d.params()["profile"], profile);
            }
        }
    }

    #[test]
    fn figure_review_omits_orientation_without_changing_the_paper_choice() {
        for size in ["figure-1col", "thesis-full"] {
            let h = reviewing(|app| {
                let d = app.dialogs.publication.as_mut().unwrap();
                d.size = size.into();
                d.orientation = Orientation::Portrait;
            });
            assert!(h.query_by_label("Orientation").is_none());
            assert!(h.query_by_label("Portrait").is_none());
            let d = h.state().dialogs.publication.as_ref().unwrap();
            assert_eq!(d.orientation, Orientation::Portrait);
            assert_eq!(d.params()["profile"], size);
        }
    }

    /// The review says what will be drawn: the default credit line, dated when the layout is made, and for
    /// a figure, that its texts and accent are left to the caption.
    #[test]
    fn the_review_says_what_will_be_drawn() {
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Review;
        let mut h = harness(app);
        assert!(h.query_by_label("Made with RustGIS · today's date").is_some());
        assert!(h.query_by_label("Auto: the way the map comes out larger").is_some(), "the turn, decided at Create");
        h.state_mut().dialogs.publication.as_mut().unwrap().size = "figure-1col".into();
        h.run_steps(2);
        assert!(h.query_by_label_contains("its caption").is_some(), "a figure's texts aren't drawn");
    }

    /// A credit line typed and then switched off is said not to be used, as reference lines are;
    /// with none typed, the row says "(none)" and nothing more.
    #[test]
    fn the_review_says_a_credit_line_switched_off_isnt_used() {
        let default = "Made with RustGIS · today's date";
        let unused = "(none; the line typed isn't used)";
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Review;
        let mut h = harness(app);
        // Other empty rows say "(none)" too: the credit row's is the one more.
        let others = h.query_all_by_label("(none)").count();
        for (author, no_author, listed) in [
            ("", false, default),
            ("J. G.", false, "J. G."),
            ("   ", false, default),
            ("J. G.", true, unused),
            ("", true, "(none)"),
            ("   ", true, "(none)"),
        ] {
            let d = h.state_mut().dialogs.publication.as_mut().unwrap();
            (d.author, d.no_author) = (author.into(), no_author);
            h.run_steps(4);
            for text in [default, "J. G.", unused] {
                assert_eq!(h.query_by_label(text).is_some(), text == listed, "{text}: {author:?}, off {no_author}");
            }
            let none = h.query_all_by_label("(none)").count();
            assert_eq!(none, others + usize::from(listed == "(none)"), "(none): {author:?}, off {no_author}");
        }
    }

    /// The review lists the kicker, figures and paper a sheet draws, says those typed that its
    /// style doesn't, and lists none of them where there is nothing to say.
    #[test]
    fn the_review_lists_the_kicker_figures_and_paper() {
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Review;
        let mut h = harness(app);
        for key in ["Kicker", "Figures", "Paper"] {
            assert!(h.query_by_label(key).is_none(), "{key} on an empty classic sheet");
        }
        {
            let d = h.state_mut().dialogs.publication.as_mut().unwrap();
            d.style = "edge".into();
        }
        h.run_steps(4);
        for key in ["Kicker", "Figures", "Paper", "White"] {
            assert!(h.query_by_label(key).is_some(), "{key} on an empty edge sheet");
        }
        {
            let d = h.state_mut().dialogs.publication.as_mut().unwrap();
            d.kicker = " Census ".into();
            d.figures = [(" 12 ".into(), "towns".into()), (String::new(), "lost".into()), ("40".into(), String::new())];
            d.paper = Some(egui::Color32::from_rgb(0x1B, 0x24, 0x30));
        }
        h.run_steps(4);
        for text in ["Census", "12 · towns\nlost (label without a value isn't used)\n40", "#1B2430"] {
            assert!(h.query_by_label(text).is_some(), "{text}");
        }
        h.state_mut().dialogs.publication.as_mut().unwrap().style = "classic".into();
        h.run_steps(4);
        for text in [
            "Census (not used: not an edge sheet)",
            "12 · towns (not used: not an edge or panel sheet)\nlost (not used: not an edge or panel sheet)\n40 (not used: not an edge or panel sheet)",
            "#1B2430 (not used: not an edge sheet)",
        ] {
            assert!(h.query_by_label(text).is_some(), "{text}");
        }
    }

    type Wizard = egui_kittest::Harness<'static, RustGisApp>;

    const PICTURE: &str = "Preview of the sheet";

    /// The wizard on its review, `set` applied to the app first.
    fn reviewing(set: impl FnOnce(&mut RustGisApp)) -> Wizard {
        let mut app = app();
        open(&mut app);
        app.dialogs.publication.as_mut().unwrap().step = Step::Review;
        set(&mut app);
        harness(app)
    }

    fn preview(h: &mut Wizard) {
        h.get_by_role_and_label(Role::Button, "Preview").click();
        h.run_steps(4);
    }

    fn pictured(h: &Wizard) -> bool {
        h.query_by_role_and_label(Role::Image, PICTURE).is_some()
    }

    /// The layouts there are and the step Undo would take.
    fn made(h: &Wizard) -> (usize, Option<&'static str>) {
        let s = &h.state().session;
        (s.project.layouts.len(), s.undo_label())
    }

    #[test]
    fn a_preview_shows_the_sheet_and_makes_nothing() {
        let mut h = reviewing(|_| {});
        assert!(!pictured(&h), "drawn only on request");
        let before = made(&h);
        preview(&mut h);
        h.run_steps(20);
        assert!(pictured(&h), "it stays while nothing changes");
        assert_eq!(made(&h), before);
        assert!(h.query_by_role_and_label(Role::Button, "Preview").is_some(), "pressed again, it draws again");
    }

    /// The button and its picture come before the rows, which a sheet has more of than the step
    /// shows at once.
    #[test]
    fn preview_and_its_picture_come_before_the_rows() {
        let mut h = reviewing(|_| {});
        let top = |h: &Wizard, label: &str| h.get_by_label(label).rect().top();
        let button = h.get_by_role_and_label(Role::Button, "Preview").rect();
        assert!(button.bottom() <= top(&h, "Map extent"), "{button:?}");
        preview(&mut h);
        let picture = h.get_by_role_and_label(Role::Image, PICTURE).rect();
        assert!(button.bottom() <= picture.top() && picture.bottom() <= top(&h, "Map extent"), "{picture:?}");
    }

    #[test]
    fn a_choice_changed_removes_the_preview_and_going_back_and_forth_keeps_it() {
        let mut h = reviewing(|_| {});
        preview(&mut h);
        click(&mut h, "Back");
        click(&mut h, "Next");
        assert!(pictured(&h), "nothing changed");
        click(&mut h, "Back");
        {
            let d = h.state_mut().dialogs.publication.as_mut().unwrap();
            (d.title, d.title_typed) = ("Another".into(), true);
        }
        click(&mut h, "Next");
        assert!(!pictured(&h));
    }

    #[test]
    fn moving_the_map_removes_the_preview() {
        let mut h = reviewing(|_| {});
        preview(&mut h);
        h.state_mut().session.map_mut().camera.center.x += 1000.0;
        h.run_steps(4);
        assert!(!pictured(&h));
        preview(&mut h);
        h.state_mut().session.view_size = (400.0, 900.0);
        h.run_steps(4);
        assert!(!pictured(&h), "the view resized");
    }

    #[test]
    fn a_change_to_the_project_removes_the_preview() {
        let mut h = reviewing(|_| {});
        preview(&mut h);
        h.state_mut().run("layout.new", json!({"page": "a4", "template": "map"})).unwrap();
        h.run_steps(4);
        assert!(!pictured(&h));
        preview(&mut h);
        h.state_mut().run("edit.undo", Value::Null).unwrap();
        h.run_steps(4);
        assert!(!pictured(&h), "undone");
    }

    /// The favourite is the app's, not the project's: Create reads it all the same.
    #[test]
    fn a_favourite_changed_removes_the_preview() {
        let mut h = reviewing(|app| app.dialogs.publication.as_mut().unwrap().arrangement = Arrangement::Favourite);
        preview(&mut h);
        h.state_mut().run("layout.arrangement", json!({"favourite": "mirrored"})).unwrap();
        h.run_steps(4);
        assert!(!pictured(&h));
    }

    #[test]
    fn the_preview_says_what_create_warns_of_under_the_picture() {
        let mut h = reviewing(|app| {
            app.run("map.projection", json!({"type": "globe"})).unwrap();
            app.dialogs.publication.as_mut().unwrap().elements.scale_bar = true;
        });
        let said = h.state().session.notices.len();
        let s = &h.state().session;
        let params = create_params(s, h.state().dialogs.publication.as_ref().unwrap()).unwrap();
        let warnings = rustgis_engine::cmd::layout::publication_preview(s, &params).unwrap().warnings;
        assert!(!warnings.is_empty());
        preview(&mut h);
        for w in &warnings {
            assert!(h.query_by_label(w).is_some(), "{w}");
        }
        assert_eq!(h.state().session.notices.len(), said);
    }

    #[test]
    fn a_refused_sheet_is_said_in_place_of_the_picture() {
        let mut h = reviewing(|app| app.dialogs.publication.as_mut().unwrap().style = "unknown".into());
        let said = h.state().session.notices.len();
        preview(&mut h);
        assert!(!pictured(&h));
        assert!(h.query_all_by_label_contains("unknown").count() > 1, "the refusal, besides the style's row");
        assert_eq!(h.state().session.notices.len(), said);
    }

    #[test]
    fn create_makes_the_same_layout_after_a_preview() {
        let sheet = |previewed: bool| {
            let mut h = reviewing(|_| {});
            if previewed {
                preview(&mut h);
            }
            click(&mut h, "Create");
            serde_json::to_value(h.state().session.project.layouts.last().expect("made")).unwrap()
        };
        assert_eq!(sheet(true), sheet(false));
    }

    /// The desktop app's wizard, which draws on a thread of its own, just asked for a preview.
    fn drawing() -> Wizard {
        let mut h = reviewing(|app| app.reads_off_frame = true);
        h.get_by_role_and_label(Role::Button, "Preview").click();
        h.step();
        h
    }

    fn cancel_of_the_preview(h: &Wizard) -> bool {
        h.query_by_role_and_label(Role::Button, "Cancel preview").is_some()
    }

    /// Runs frames until the drawing thread has had time to answer.
    fn settle(h: &mut Wizard) {
        let start = std::time::Instant::now();
        while cancel_of_the_preview(h) && start.elapsed() < std::time::Duration::from_secs(30) {
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: the preview's thread answers
            h.step();
        }
        std::thread::sleep(std::time::Duration::from_millis(500)); // test-wait: a dropped drawing must not land
        h.run_steps(4);
    }

    #[test]
    fn on_the_desktop_the_preview_draws_off_the_window_with_cancel() {
        let mut h = drawing();
        assert!(cancel_of_the_preview(&h) && !pictured(&h), "drawing, not drawn on the click");
        settle(&mut h);
        assert!(pictured(&h) && !cancel_of_the_preview(&h));
    }

    #[test]
    fn a_cancelled_preview_shows_no_picture() {
        let mut h = drawing();
        h.get_by_role_and_label(Role::Button, "Cancel preview").click();
        // The click's frame still draws the button; the next doesn't.
        h.run_steps(2);
        assert!(!cancel_of_the_preview(&h));
        settle(&mut h);
        assert!(!pictured(&h));
    }

    #[test]
    fn a_change_while_drawing_drops_the_preview() {
        let mut h = drawing();
        h.state_mut().session.view_size = (400.0, 900.0);
        h.step();
        assert!(!cancel_of_the_preview(&h));
        settle(&mut h);
        assert!(!pictured(&h));
    }

    /// The two things a held drawing is told to stop by.
    struct Stops(std::sync::Arc<Control>, std::sync::Arc<AtomicBool>);

    impl Stops {
        fn told(&self) -> bool {
            self.0.is_cancelled() && self.1.load(Ordering::Relaxed)
        }
    }

    /// A wizard whose preview's drawing the test answers for, with that drawing's control.
    fn held() -> (Wizard, std::sync::mpsc::Sender<Result<PublicationPreview, String>>, Stops) {
        let mut h = reviewing(|_| {});
        let (send, made) = channel();
        let control = Control::stoppable();
        let app = h.state_mut();
        let d = app.dialogs.publication.as_mut().unwrap();
        let frames = std::sync::Arc::new(AtomicBool::new(false));
        let drawing = Drawing { made, control: control.clone(), frames: frames.clone() };
        d.preview = Some(Preview { key: Key::now(&app.session, d), shown: Shown::Drawing(drawing) });
        h.run_steps(2);
        (h, send, Stops(control, frames))
    }

    fn can_preview(h: &Wizard) -> bool {
        !h.get_by_role_and_label(Role::Button, "Preview").accesskit_node().is_disabled()
    }

    /// A drawing told to stop may run on, so no other starts beside it.
    #[test]
    fn preview_waits_for_a_cancelled_drawing_to_end() {
        let stops: [fn(&mut Wizard); 2] =
            [|h| h.get_by_role_and_label(Role::Button, "Cancel preview").click(), |h| h.state_mut().session.view_size = (400.0, 900.0)];
        for stop in stops {
            let (mut h, send, stops) = held();
            stop(&mut h);
            h.run_steps(3);
            assert!(stops.told() && !can_preview(&h) && !cancel_of_the_preview(&h));
            let sheet = publication_preview_work(&h.state().session, json!({"profile": "a4-portrait"}))();
            send.send(sheet).unwrap();
            h.run_steps(3);
            assert!(can_preview(&h) && !pictured(&h), "ended, and nothing of it shown");
        }
    }

    #[test]
    fn closing_the_wizard_stops_its_drawing() {
        let (mut h, _send, stops) = held();
        assert!(!stops.told());
        click(&mut h, "Cancel");
        assert!(stops.told());
    }

    /// What a bug caught in a drawing says.
    fn a_bug() -> String {
        let caught = std::panic::catch_unwind(|| panic!("a drawing's bug")).unwrap_err();
        rustgis_engine::data::incident::bug("The preview", caught.as_ref())
    }

    fn times_said(h: &Wizard, text: &str) -> usize {
        h.state().session.notices.iter().filter(|n| n.text == text).count()
    }

    /// A frame's landing of the drawings the wizard left; whether one is still awaited.
    fn land(h: &mut Wizard) -> bool {
        land_left(h.state_mut())
    }

    #[test]
    fn a_bug_in_the_drawing_is_said_in_messages_once() {
        let (mut h, send, _) = held();
        let said = a_bug();
        send.send(Err(said.clone())).unwrap();
        h.run_steps(8);
        assert_eq!(times_said(&h, &said), 1);
        assert!(h.query_by_label(&said).is_some(), "and in the step");
        drop(send);
        click(&mut h, "Cancel");
        assert!(!land(&mut h));
        assert_eq!(times_said(&h, &said), 1, "not again once the wizard closes");
    }

    /// The ways the wizard goes while it draws: closed, or another dialog taking its place.
    #[test]
    fn a_bug_met_after_the_wizard_goes_is_still_said() {
        let goes: [fn(&mut Wizard); 2] = [|h| click(h, "Cancel"), |h| h.state_mut().dialogs = Default::default()];
        for go in goes {
            let (mut h, send, _) = held();
            go(&mut h);
            assert!(land(&mut h), "still awaited");
            let said = a_bug();
            send.send(Err(said.clone())).unwrap();
            drop(send);
            assert!(!land(&mut h));
            assert!(!land(&mut h));
            assert_eq!(times_said(&h, &said), 1);
        }
    }

    /// Only the review step reads the drawing, so one that ends on another step waits there.
    #[test]
    fn a_bug_unread_when_the_wizard_closes_on_another_step_is_still_said() {
        let (mut h, send, _) = held();
        click(&mut h, "Back");
        let said = a_bug();
        send.send(Err(said.clone())).unwrap();
        drop(send);
        h.run_steps(4);
        click(&mut h, "Cancel");
        assert!(!land(&mut h));
        assert_eq!(times_said(&h, &said), 1);
    }

    /// A destructor never panics, so one met while the left drawings are being read gives up its
    /// answer instead.
    #[test]
    fn a_drawing_dropped_while_the_left_ones_are_read_does_not_panic() {
        let (_send, made) = channel();
        let drawing = Drawing { made, control: Control::stoppable(), frames: Default::default() };
        LEFT.with(|left| {
            let _reading = left.borrow_mut();
            drop(drawing);
        });
    }

    #[test]
    fn a_drawing_left_that_met_no_bug_says_nothing() {
        let ends: [fn(&Wizard) -> Option<Result<PublicationPreview, String>>; 3] = [
            |h| Some(publication_preview_work(&h.state().session, json!({"profile": "a4-portrait"}))()),
            |_| Some(Err("Layout preview was cancelled".into())),
            // The thread ends without answering.
            |_| None,
        ];
        for end in ends {
            let (mut h, send, _) = held();
            click(&mut h, "Cancel");
            assert!(land(&mut h), "still awaited");
            let notices = h.state().session.notices.len();
            if let Some(made) = end(&h) {
                send.send(made).unwrap();
            }
            drop(send);
            assert!(!land(&mut h), "and no longer");
            assert_eq!(h.state().session.notices.len(), notices);
        }
    }

    #[test]
    fn a_bug_in_a_cancelled_drawing_is_still_said() {
        let (mut h, send, _) = held();
        click(&mut h, "Cancel preview");
        let caught = std::panic::catch_unwind(|| panic!("a drawing's bug")).unwrap_err();
        let said = rustgis_engine::data::incident::bug("The preview", caught.as_ref());
        send.send(Err(said.clone())).unwrap();
        h.run_steps(8);
        assert_eq!(h.state().session.notices.iter().filter(|n| n.text == said).count(), 1);
        assert!(h.query_by_label(&said).is_none(), "no picture or refusal for a cancelled one");
    }

    #[test]
    fn a_preview_refused_a_thread_says_so_as_other_jobs_do() {
        let e = std::io::Error::other("no threads left");
        let Shown::Drawn(Err(said)) = refused(&e) else { panic!("a refusal") };
        assert_eq!(said, "The system refused a thread to do this on (no threads left); try again");
    }

    #[test]
    fn a_choice_changed_on_another_step_stops_the_drawing_there() {
        let (mut h, _send, stops) = held();
        click(&mut h, "Back");
        assert!(!stops.told(), "another step alone changes nothing");
        let d = h.state_mut().dialogs.publication.as_mut().unwrap();
        (d.title, d.title_typed) = ("Another".into(), true);
        h.run_steps(4);
        assert!(stops.told());
    }

    #[test]
    fn the_next_wizard_opens_without_a_preview() {
        let mut h = reviewing(|_| {});
        preview(&mut h);
        click(&mut h, "Cancel");
        open(h.state_mut());
        h.state_mut().dialogs.publication.as_mut().unwrap().step = Step::Review;
        h.run_steps(4);
        assert!(!pictured(&h));
    }
}
