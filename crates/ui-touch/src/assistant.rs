//! The AI Assistant's sheet: the conversation, drawn here, with a typing bar that opens the
//! system's text field where there is one (a phone's, with its paste, suggestions and dictation),
//! Send and Stop, approvals as finger-sized cards, and the provider's settings. It is driven by
//! [`rustgis_ui_egui::assistant`], as the desktop's pane is.
//!
//! It stands full (reading and typing) or half (the map and the conversation); lowered while the
//! Assistant works, a strip over the bar says what it is doing and has Stop. Nothing of it shows
//! until a provider is set up (a row in More sets one up), nor at all with the extension off.

use egui::{Align, Layout, RichText, Sense, Stroke, Ui, Vec2};
use rustgis_ui_egui::rustgis_assistant::{Asking, AssistantAccess, Entry, PRESETS, provider};
use rustgis_ui_egui::rustgis_engine::platform::{TextEntry, TextKind, Typed};
use rustgis_ui_egui::theme::Tokens;
use rustgis_ui_egui::{RustGisApp, assistant, assistantmentions, i18n, tl, tl_raw};

use super::{Sheet, Swipe, TARGET, action, entry_box, heading_row, icon_button, set_sheet, sheet, toggle_chip};

/// How tall the sheet stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Height {
    /// Most of the window: for reading and typing.
    Full,
    /// About half: the map and the conversation together.
    #[default]
    Half,
}

impl Height {
    /// The share of the window the sheet takes.
    pub(crate) fn share(self) -> f32 {
        match self {
            Height::Full => super::TYPING_SHARE,
            Height::Half => super::SHEET_SHARE,
        }
    }
}

/// A field of the sheet's that is typed into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Message,
    Model,
    Address,
    Key,
}

/// An opening replaced by a newer one: kept so a late text's notice names why it wasn't kept and
/// says it at most once per opening (#4569).
#[derive(Clone, Debug)]
struct Older {
    id: String,
    again: bool,
    said: bool,
}

/// What the sheet holds between frames, kept in egui's memory.
#[derive(Clone, Debug, Default)]
pub(crate) struct Chat {
    pub(crate) height: Height,
    /// The provider's settings are shown in place of the conversation.
    settings: bool,
    reply_history: Option<usize>,
    /// The system's text field open for one of the sheet's fields: its id, the field, and the
    /// provider it was opened for (a provider's settings never take what was typed for another's).
    entering: Option<(String, Field, String)>,
    /// The openings [`Chat::entering`] replaced, the last [`crate::MAX_OLDER`] of them: each id with
    /// whether the opening that replaced it was for the same field and whether its late text was
    /// already reported, so a late text's notice says why it isn't kept once per opening (#4569).
    older: Vec<Older>,
    /// The last opening not in [`Chat::older`] whose late text was reported ([`take_typed`]):
    /// suppresses consecutive repeats.
    late_said: String,
    /// What the system's text field open for the message last held, and how many messages had gone
    /// then ([`assistant::AssistantState::sent`]).
    entered: String,
    entered_sent: u64,
    /// How many times the system's text field was opened: each opening's id is its own.
    entries: u64,
    /// The system's text field that was open as the extension was turned off: what it still sends
    /// is not taken, and said once.
    retired: Option<String>,
    /// The approval "Don't ask again for exactly this action" is ticked for.
    always: Option<Asking>,
    /// The approval card in sight, and when it came: its buttons take taps only after
    /// [`SETTLE`], so a tap meant for what was there before lands on nothing.
    card: Option<(Asking, f64)>,
}

/// How long, in seconds, an approval card is in sight before its buttons take a tap.
const SETTLE: f64 = 0.3;
/// The approval card's rows besides its details: its title, the "for this conversation" chip and
/// its buttons, counted a finger tall each.
const CARD_ROWS: f32 = 3.0;

fn chat(ctx: &egui::Context) -> Chat {
    ctx.data(|d| d.get_temp(egui::Id::unique("touch_assistant"))).unwrap_or_default()
}

fn set_chat(ctx: &egui::Context, chat: Chat) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("touch_assistant"), chat));
}

/// Raises the sheet at `height`.
pub(crate) fn raise(ctx: &egui::Context, height: Height) {
    let mut state = chat(ctx);
    state.height = height;
    state.reply_history = None;
    set_chat(ctx, state);
    set_sheet(ctx, Sheet::Assistant);
}

/// The sheet's height while it is up.
pub(crate) fn height(ctx: &egui::Context) -> Height {
    chat(ctx).height
}

/// How far the Assistant is from being usable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Setup {
    /// Its extension is off: nothing of it shows.
    Off,
    /// Its provider or key is still being read.
    Reading,
    /// No provider is set up: More offers to set one up.
    Missing,
    /// Set up: the bar has its button.
    Ready,
}

/// Whether the AI Assistant's extension is on.
pub(crate) fn on(app: &RustGisApp) -> bool {
    app.session.extensions().is_on(rustgis_ui_egui::rustgis_engine::extensions::ASSISTANT.id)
}

/// How far the Assistant is from being usable.
pub(crate) fn setup(app: &RustGisApp) -> Setup {
    if !on(app) {
        return Setup::Off;
    }
    match app.assistant.config() {
        None => Setup::Reading,
        Some(_) if assistant::key_loading(app) => Setup::Reading,
        Some(c) if c.missing().is_some() => Setup::Missing,
        Some(_) => Setup::Ready,
    }
}

/// Each frame: with the extension on, the chosen provider is loaded the first time (its key
/// read off the frame), so the bar knows whether the Assistant is set up; with it off, its sheet
/// is lowered.
pub(crate) fn prepare(app: &mut RustGisApp, ctx: &egui::Context) {
    if on(app) {
        assistant::open(app, ctx);
        return;
    }
    if sheet(ctx) == Sheet::Assistant {
        set_sheet(ctx, Sheet::None);
    }
    let mut state = chat(ctx);
    if let Some((id, ..)) = state.entering.take() {
        state.retired = Some(id);
        set_chat(ctx, state);
    }
}

/// Shows activity or the Full access warning while the Assistant's sheet is closed.
pub(crate) fn strip_shown(app: &RustGisApp, ctx: &egui::Context) -> bool {
    on(app) && sheet(ctx) != Sheet::Assistant && (working(app) || assistant::access(app) == AssistantAccess::Full)
}

fn working(app: &RustGisApp) -> bool {
    app.assistant.busy() || app.assistant.waiting_to_send()
}

/// The message `input` with the system's text field's part of it, `was`, now `text`. The field
/// sends all it holds and knows nothing of what was put in the box above it since (a message that
/// couldn't be sent), which is kept.
fn with_entered(input: &str, was: &str, text: &str) -> String {
    let above = input.strip_suffix(was).filter(|above| above.is_empty() || above.ends_with('\n')).unwrap_or(input);
    let line = if above.is_empty() || above.ends_with('\n') { "" } else { "\n" };
    format!("{above}{line}{text}")
}

/// Takes what the system's text field sent back for the sheet's fields, and gives back the rest.
pub(crate) fn take_typed(app: &mut RustGisApp, ctx: &egui::Context, typed: Vec<Typed>) -> Vec<Typed> {
    let mut state = chat(ctx);
    let mut rest = Vec::new();
    for typed in typed {
        let id = match &typed {
            Typed::Text { id, .. } | Typed::Closed { id, .. } => id,
        };
        if !id.starts_with("assistant:") {
            rest.push(typed);
            continue;
        }
        // Open as the extension was turned off: nothing it sends is taken, which is said once,
        // whether it comes while the extension is off or after it is on again.
        if state.retired.as_deref() == Some(id.as_str()) {
            match typed {
                Typed::Text { id, text } if !text.is_empty() => {
                    state.retired = None;
                    state.late_said = id;
                    app.session.notify(tl!("What was typed wasn't kept: the AI Assistant was turned off while it was typed."), true);
                }
                Typed::Text { .. } => {}
                Typed::Closed { .. } => state.retired = None,
            }
            continue;
        }
        if let Some((_, field, provider)) = state.entering.clone().filter(|(open, ..)| open == id) {
            match typed {
                Typed::Text { id, text } => {
                    if field == Field::Message {
                        // What it held was sent. The same again isn't new; a blank field held none of it.
                        if state.entered_sent != app.assistant.sent() && !state.entered.trim().is_empty() {
                            if text != state.entered {
                                state.entering = None;
                                state.late_said = id;
                                app.session.notify(tl!("What was typed wasn't kept: the message was sent while it was typed."), true);
                            }
                            continue;
                        }
                        app.assistant.input = with_entered(&app.assistant.input, &state.entered, &text);
                        (state.entered, state.entered_sent) = (text, app.assistant.sent());
                        continue;
                    }
                    let Some(mut cfg) = app.assistant.config().cloned().filter(|c| c.provider == provider) else {
                        state.entering = None;
                        state.late_said = id;
                        app.session.notify(tl!("What was typed wasn't kept: the Assistant's provider changed while it was typed."), true);
                        continue;
                    };
                    let before = (cfg.clone(), app.assistant.remember_key());
                    match field {
                        Field::Model => cfg.model = text.trim().to_string(),
                        Field::Address => cfg.base_url = text.trim().to_string(),
                        Field::Key => cfg.key = text.trim().to_string(),
                        Field::Message => {}
                    }
                    assistant::apply_settings(app, cfg, before, ctx);
                }
                Typed::Closed { .. } => {
                    state.entering = None;
                    if field == Field::Message {
                        // The composer can grow a row for the layer picker once the editor closes.
                        ctx.request_repaint();
                    }
                }
            }
            continue;
        }
        // A field closes or sends non-empty late text after the next one was opened in its place
        // (whether another field is still open or not).
        if let Typed::Text { id, text } = typed
            && !text.is_empty()
        {
            say_late(app, &mut state, id);
        }
    }
    set_chat(ctx, state);
    rest
}

/// The strip over the bar when the sheet is closed: activity with Stop, or the idle warning.
pub(crate) fn strip(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if !working(app) {
        full_access(app, ui, t);
        return;
    }
    ui.horizontal_centered(|ui| {
        ui.spinner();
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if action(ui, t, tl!("Stop"), 88.0, false, true) {
                assistant::stop(app);
            }
            let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), TARGET), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tl!("Show the Assistant")));
            let (doing, ink) = match assistant::access(app) {
                AssistantAccess::Full => (i18n::fmt("Full access · {step}", &[("step", &doing(app))]), t.red),
                AssistantAccess::Ask | AssistantAccess::ProjectFolder => (doing(app), t.text),
            };
            let mut job = egui::text::LayoutJob::simple_singleline(doing, egui::FontId::proportional(14.0), ink);
            job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width().max(0.0));
            let galley = ui.painter().layout_job(job);
            ui.painter().galley(egui::pos2(rect.min.x, rect.center().y - galley.size().y / 2.0), galley, t.text);
            if response.on_hover_text(tl!("Show the Assistant")).clicked() {
                raise(ui.ctx(), Height::Half);
            }
        });
    });
}

/// What the Assistant is doing, in a few words.
fn doing(app: &RustGisApp) -> String {
    if app.assistant.waiting_to_send() {
        return tl!("Waiting to send: the key or a picture is still being read…").to_string();
    }
    if assistant::pending(app).is_some() {
        return tl!("Waiting for your approval: tap to see it.").to_string();
    }
    if app.assistant.preview().is_some() {
        return tl!("Writing its reply…").to_string();
    }
    let messages = app.assistant.messages();
    let last = messages.iter().rev().take_while(|e| !matches!(e, Entry::User(_))).find(|e| matches!(e, Entry::Tool { .. }));
    match last {
        Some(Entry::Tool { name, summary, error, .. }) if app.assistant.waiting() => {
            let step = format!("{} {}", if *error { "✗" } else { "✓" }, assistant::plain_call(app, name, summary));
            i18n::fmt("{step} · thinking…", &[("step", &step)])
        }
        _ if app.assistant.waiting() => tl!("Thinking…").to_string(),
        // Waiting to try again, say: the note says why and when.
        _ => match messages.last() {
            Some(Entry::Note(n)) => i18n::note(n),
            _ => tl!("Working…").to_string(),
        },
    }
}

/// The sheet: its heading, then the provider's settings until one is set up (or while they are
/// asked for), else the conversation with its typing bar.
pub(crate) fn show(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    let ctx = ui.ctx().clone();
    let mut state = chat(&ctx);
    let set_up = setup(app);
    // Shown to set the Assistant up, the settings stay until Start: a field filled in doesn't
    // take them away while the rest is still typed.
    if set_up == Setup::Missing {
        state.settings = true;
    }
    let settings = state.settings;
    heading(app, ui, t, &mut state, set_up, settings);
    match set_up {
        Setup::Off => {}
        Setup::Reading => {
            ui.horizontal(|ui| {
                ui.set_min_height(TARGET);
                ui.spinner();
                ui.label(RichText::new(tl!("Reading the Assistant's settings…")).size(15.0).color(t.text_dim));
            });
        }
        _ if settings => {
            if assistant::access(app) == AssistantAccess::Full {
                full_access(app, ui, t);
            }
            settings_form(app, ui, t, &mut state);
        }
        _ => conversation(app, ui, t, &mut state),
    }
    if set_up == Setup::Ready
        && !settings
        && let Some(index) = state.reply_history
    {
        if reply_history_sheet(app, &ctx, t, index) {
            state.reply_history = None;
        }
    } else {
        state.reply_history = None;
    }
    set_chat(&ctx, state);
}

fn reply_history_sheet(app: &mut RustGisApp, ctx: &egui::Context, t: &Tokens, index: usize) -> bool {
    let Some(details) = assistant::reply_history_details(app, index) else { return true };
    let id = egui::Id::unique("touch_assistant_reply_history");
    let area = egui::Modal::default_area(id).anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -8.0));
    let response = egui::Modal::new(id).area(area).show(ctx, |ui| {
        let width = (ctx.content_rect().width() - 40.0).clamp(TARGET, 360.0);
        ui.set_width(width);
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
        ui.heading(details.label);
        egui::ScrollArea::vertical().max_height((ctx.content_rect().height() - 160.0).max(TARGET)).show(ui, |ui| {
            if !details.changes.is_empty() {
                ui.label(&details.changes);
            }
            if let Some(note) = details.files_note {
                ui.label(note);
            }
            if let Some(reason) = details.unavailable {
                ui.label(reason);
            }
        });
        let label = if details.redo { tl!("Redo") } else { tl!("Undo") };
        let apply = action(ui, t, label, width, true, details.unavailable.is_none());
        let close = action(ui, t, tl!("Close"), width, false, true);
        (apply, close)
    });
    let (apply, close) = response.inner;
    if apply {
        assistant::apply_reply_history(app, index, ctx);
    }
    apply || close || response.should_close()
}

/// The sheet's heading: the button that makes it taller or shorter, the settings, a new
/// conversation, and ×. A swipe down lowers it a step (full to half, half away), a swipe up
/// raises it.
fn heading(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, state: &mut Chat, set_up: Setup, settings: bool) {
    let has_chat = !app.assistant.messages().is_empty();
    let swipe = heading_row(ui, t, tl!("Assistant"), |ui| {
        let (icon, hint, to) = match state.height {
            Height::Half => ("up", tl!("Make the sheet taller"), Height::Full),
            Height::Full => ("down", tl!("Make the sheet shorter"), Height::Half),
        };
        if icon_button(ui, t, icon, hint) {
            state.height = to;
        }
        if set_up == Setup::Ready {
            let hint = if settings { tl!("Back to the conversation") } else { tl!("Assistant settings") };
            if icon_button(ui, t, "settings", hint) {
                state.settings = !settings;
            }
        }
        if has_chat && !settings && icon_button(ui, t, "new", tl!("New conversation")) {
            assistant::new_conversation(app);
        }
    });
    match (swipe, state.height) {
        (Some(Swipe::Down), Height::Full) => state.height = Height::Half,
        (Some(Swipe::Down), Height::Half) => set_sheet(ui.ctx(), Sheet::None),
        (Some(Swipe::Up), _) => state.height = Height::Full,
        (None, _) => {}
    }
}

/// While the assistant has full access: saying so, with the way back.
fn full_access(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if action(ui, t, tl!("Back to Ask"), 120.0, false, true) {
                assistant::set_access(app, AssistantAccess::Ask);
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let said = RichText::new(tl!("Full access: the assistant acts without asking.")).size(13.0).color(t.red);
                ui.add(egui::Label::new(said).wrap());
            });
        });
    });
}

/// What the assistant runs without asking, as chips over the message box, with why the chosen
/// level asks when it has to.
fn access_chips(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens) {
    if let Some((note, color)) = assistant::access_note(app, t) {
        ui.add(egui::Label::new(RichText::new(note).size(13.0).color(color)).wrap());
    }
    let held = assistant::access(app);
    let choices = assistant::access_choices();
    ui.horizontal(|ui| {
        let gaps = ui.spacing().item_spacing.x * (choices.len() - 1) as f32;
        let width = (ui.available_width() - gaps) / choices.len() as f32;
        for (level, name) in choices {
            let on = held == level;
            let text = RichText::new(name).size(13.0).color(if on { t.accent_text } else { t.text });
            // Wrapped in its share of the row, so a long name never pushes the sheet wider.
            let chip = egui::Button::new(text).fill(if on { t.checked } else { t.input }).wrap();
            // A tap saves even the level shown: Ask stands in for a value this version doesn't know.
            if ui.add_sized(Vec2::new(width, TARGET), chip).clicked() {
                assistant::set_access(app, level);
            }
        }
    });
}

const COMPOSER_MARGIN: egui::Margin = egui::Margin::symmetric(0, 4);

fn composer_height(spacing: f32) -> f32 {
    2.0 * TARGET + spacing + COMPOSER_MARGIN.sum().y
}

/// Leaves room for the heading, a scrollable conversation row and both composer rows.
pub(crate) fn minimum_sheet_height(spacing: f32) -> f32 {
    2.0 * (TARGET + spacing) + composer_height(spacing) + 2.0 * super::SHEET_MARGIN
}

/// The conversation, with the approval waiting or the typing bar under it.
fn conversation(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, state: &mut Chat) {
    let approval = assistant::pending(app);
    let fresh = approval.as_ref().map(|a| &a.asked) != state.card.as_ref().map(|(asked, _)| asked);
    if fresh {
        state.card = approval.as_ref().map(|a| (a.asked.clone(), ui.input(|i| i.time)));
    }
    // What the sheet's body has: the card's details take what its heading and buttons leave.
    let room = ui.available_height();
    // A card that doesn't fit half up (a phone held sideways) stands the sheet full as it comes;
    // lowered again by hand, it stays lowered, and scrolls.
    if fresh && approval.is_some() && state.height == Height::Half && room < CARD_ROWS * (TARGET + ui.spacing().item_spacing.y) + TARGET {
        state.height = Height::Full;
        ui.ctx().request_repaint();
    }
    // The foot first, so the messages take what is left above it.
    // Its first frame is already as tall as the typing bar with the access chips over it, so
    // Send is in sight at once.
    let foot = egui::Panel::bottom("touch_assistant_foot").frame(egui::Frame::NONE.inner_margin(COMPOSER_MARGIN));
    foot.default_size(composer_height(ui.spacing().item_spacing.y)).show(ui, |ui| match &approval {
        Some(approval) => card(app, ui, t, state, approval, room),
        None => typing(app, ui, t, state),
    });
    // Keep the warning in view when there is room. In a short sheet it scrolls with the
    // conversation, leaving both rows of the composer reachable.
    let full = assistant::access(app) == AssistantAccess::Full;
    let show_warning_here = full && ui.available_height() >= 2.0 * TARGET;
    if show_warning_here {
        full_access(app, ui, t);
    }
    egui::ScrollArea::vertical()
        .id_salt("touch_assistant_messages")
        .min_scrolled_height(0.0)
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
            if let Some(index) = messages(app, ui, t) {
                state.reply_history = Some(index);
            }
            if assistant::can_continue(app) {
                let ctx = ui.ctx().clone();
                if action(ui, t, tl!("Continue"), ui.available_width(), true, true) {
                    assistant::resume(app, false, &ctx);
                }
                let limited = app.assistant.config().is_some_and(|c| c.pause_after().is_some());
                if limited && action(ui, t, tl!("Continue and don't pause again"), ui.available_width(), false, true) {
                    assistant::resume(app, true, &ctx);
                }
            }
            if full && !show_warning_here {
                full_access(app, ui, t);
            }
        });
}

/// The conversation's messages, oldest first; the reply arriving, as it streams in.
fn messages(app: &RustGisApp, ui: &mut Ui, t: &Tokens) -> Option<usize> {
    if app.assistant.messages().is_empty() && !app.assistant.waiting() {
        let hint = tl!(
            "Ask about the map, or tell the Assistant what to do with it. It runs RustGIS's commands for you. Changes to the project can be undone; files it writes can't."
        );
        ui.label(RichText::new(hint).size(15.0).color(t.text_dim));
        return None;
    }
    let mut undo = None;
    for line in assistant::lines(app) {
        let index = match line {
            assistant::Line::Entry(i, Entry::Assistant(text)) => {
                let clicked = assistant::complete_reply(app, ui, text, t, i, true);
                ui.add_space(4.0);
                if clicked {
                    undo = Some(i);
                }
                None
            }
            assistant::Line::Entry(i, e) => {
                entry(app, ui, t, i, e);
                Some(i)
            }
            assistant::Line::Steps(steps) => {
                shared_steps(app, ui, t, &steps);
                steps.calls.last().map(|(i, _)| *i)
            }
        };
        if let Some(index) = index
            && assistant::reply_history_icon(app, ui, index, true)
        {
            undo = Some(index);
        }
    }
    if !app.assistant.busy()
        && let Some(line) = app.assistant.usage_line()
    {
        ui.label(RichText::new(line).size(13.0).color(t.text_dim));
    }
    if app.assistant.waiting() {
        match app.assistant.preview() {
            Some(text) => {
                assistant::reply(ui, text, t, app.assistant.messages().len(), true);
                ui.spinner();
            }
            None => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new(tl!("Thinking…")).size(14.0).color(t.text_dim));
                });
            }
        }
    }
    undo
}

/// One entry of the conversation, `i` its place in it.
fn entry(app: &RustGisApp, ui: &mut Ui, t: &Tokens, i: usize, e: &Entry) {
    match e {
        // A message of pictures alone: its notes say them.
        Entry::User(text) if text.is_empty() => {}
        Entry::User(text) => {
            ui.add_space(6.0);
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                egui::Frame::NONE.fill(t.selection).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                    ui.set_max_width(ui.available_width() * 0.85);
                    ui.add(egui::Label::new(RichText::new(text).size(15.0).color(t.text)).halign(Align::LEFT));
                });
            });
            ui.add_space(4.0);
        }
        Entry::Assistant(_) => {}
        Entry::Tool { name, summary, result, error } => {
            let (mark, ink) = if *error { ("✗", t.red) } else { ("✓", t.green) };
            let call = assistant::plain_call(app, name, summary);
            let head = RichText::new(i18n::display(&format!("{mark} {call}"))).size(14.0).color(ink);
            egui::CollapsingHeader::new(head).id_salt(("touch_assistant_tool", i)).show(ui, |ui| {
                assistant::tool_details(ui, t, &call, summary, result);
            });
        }
        Entry::Error(e) => assistant::error(ui, e, t),
        Entry::Note(n) => {
            ui.label(RichText::new(i18n::note(n)).size(13.0).italics().color(t.text_dim));
        }
    }
}

/// The line calls share, which opens to a line for each.
fn shared_steps(app: &RustGisApp, ui: &mut Ui, t: &Tokens, steps: &assistant::Steps<'_>) {
    // Wrapped, so the counts are never cut off.
    let room = (ui.available_width() - ui.spacing().indent - ui.spacing().button_padding.x).max(0.0);
    let head = egui::WidgetText::from(RichText::new(assistant::steps_line(app, steps)).size(14.0).color(t.text_dim)).into_galley(
        ui,
        Some(egui::TextWrapMode::Wrap),
        room,
        egui::TextStyle::Button,
    );
    // By the first call's place, which stays as more join.
    let first = steps.calls.first().map(|(i, _)| *i);
    egui::CollapsingHeader::new(head).id_salt(("touch_assistant_steps", first)).show(ui, |ui| {
        for (i, e) in &steps.calls {
            entry(app, ui, t, *i, e);
        }
    });
}

/// The approval waiting, as a card: what would run, Stop, Decline and Allow a finger's height,
/// and "Don't ask again for exactly this action" where the action may be. `room` is the sheet's
/// body: the details scroll in what the card's other rows leave of it.
///
/// Its widgets are its approval's own, and take taps only once it has been in sight a moment: a
/// tap begun on the card before, or meant for it, never answers this one.
fn card(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, state: &mut Chat, approval: &assistant::Approval, room: f32) {
    let ctx = ui.ctx().clone();
    let now = ui.input(|i| i.time);
    let since = state.card.as_ref().filter(|(asked, _)| *asked == approval.asked).map_or(now, |(_, at)| *at);
    let settled = now - since >= SETTLE;
    if !settled {
        ctx.request_repaint_after(web_time::Duration::from_secs_f64(SETTLE));
    }
    let frame = egui::Frame::NONE.fill(t.amber.gamma_multiply(0.15)).corner_radius(8).inner_margin(10).stroke(Stroke::new(1.0, t.amber));
    // The title, the "for this conversation" chip, the buttons and the card's margins.
    let others = CARD_ROWS * (TARGET + ui.spacing().item_spacing.y) + 24.0;
    // Too short for its details to have rows of their own beside the rest (a phone held
    // sideways, with a track's strip): the whole card scrolls, its details before its buttons.
    let cramped = room - others < 2.0 * TARGET;
    ui.push_id(("touch_assistant_card", &approval.asked), |ui| {
        let mut body = |ui: &mut Ui| {
            frame.show(ui, |ui| {
                ui.label(RichText::new(tl!("Allow this action?")).size(16.0).strong().color(t.text));
                if cramped {
                    assistant::approval_details(ui, app, approval);
                } else {
                    egui::ScrollArea::vertical().id_salt("touch_assistant_approval").max_height(room - others).show(ui, |ui| {
                        assistant::approval_details(ui, app, approval);
                    });
                }
                let width = ui.available_width();
                let mut always = approval.can_always && state.always.as_ref() == Some(&approval.asked);
                if approval.can_always && toggle_chip(ui, t, tl!("Don't ask again for exactly this action"), width, always) && settled {
                    always = !always;
                    state.always = always.then(|| approval.asked.clone());
                }
                ui.horizontal(|ui| {
                    let third = (width - 2.0 * ui.spacing().item_spacing.x) / 3.0;
                    if action(ui, t, tl!("Stop"), third, false, settled) {
                        state.always = None;
                        assistant::stop(app);
                        return;
                    }
                    let decline = action(ui, t, tl!("Decline"), third, false, settled);
                    let allow = action(ui, t, tl!("Allow"), third, true, settled);
                    if allow || decline {
                        state.always = None;
                        assistant::decide(app, &approval.asked, allow, always, &ctx);
                    }
                });
            });
        };
        if cramped {
            egui::ScrollArea::vertical().id_salt("touch_assistant_card_scroll").max_height(room.max(TARGET)).show(ui, body);
        } else {
            body(ui);
        }
    });
}

/// The typing bar: the message being written, which opens the system's text field when tapped
/// (or is typed into here where there is none), and Send, or Stop while the Assistant works.
fn typing(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, state: &mut Chat) {
    let ctx = ui.ctx().clone();
    let busy = app.assistant.busy();
    let waiting = app.assistant.waiting_to_send();
    // The box's own message: one a command asked for waits apart.
    if app.assistant.sending_when_ready() {
        ui.label(RichText::new(tl!("It is sent once the key and any picture are read.")).size(13.0).color(t.text_dim));
    }
    access_chips(app, ui, t);
    let id = egui::Id::unique("touch_assistant_input");
    let mut send = false;
    let mut edit = None;
    let focused = ui.memory(|m| m.has_focus(id));
    ui.horizontal(|ui| {
        let gap = ui.spacing().item_spacing.x;
        let button = 88.0;
        let size = Vec2::new((ui.available_width() - button - gap).max(TARGET), TARGET);
        let hint = tl!("Ask, or say what to do…");
        if let Some(enter) = &app.services.enter_text {
            let open = state.entering.as_ref().is_some_and(|(_, f, _)| *f == Field::Message);
            if entry_box(ui, t, size, &app.assistant.input, hint, open).clicked() {
                let entry_id = format!("assistant:message:{}", state.entries);
                state.entries += 1;
                let entry = TextEntry {
                    id: entry_id.clone(),
                    value: app.assistant.input.clone(),
                    label: tl!("Message to the Assistant").to_string(),
                    kind: TextKind::Lines,
                    done: tl!("Done").to_string(),
                };
                match enter(&entry) {
                    Ok(()) => {
                        opened(state, entry_id, Field::Message, String::new());
                        (state.entered, state.entered_sent) = (app.assistant.input.clone(), app.assistant.sent());
                        // Typing wants room: the conversation above, the keyboard below.
                        state.height = Height::Full;
                    }
                    Err(e) => app.session.notify(e, true),
                }
            }
        } else {
            // Enter sends; Shift+Enter starts a new line. Taken before the box sees it.
            if !busy && ui.memory(|m| m.has_focus(id)) && ui.input_mut(rustgis_ui_egui::take_send_key) {
                send = true;
            }
            let input = egui::TextEdit::multiline(&mut app.assistant.input)
                .id(id)
                .desired_rows(1)
                .hint_text(hint)
                .font(egui::FontId::proportional(15.0))
                .margin(egui::Margin::symmetric(8, 10));
            // Keep add_sized's layout while retaining the cursor from TextEdit::show.
            let layout = Layout::centered_and_justified(ui.layout().main_dir());
            let typed = ui.allocate_ui_with_layout(size, layout, |ui| input.show(ui)).inner;
            if typed.response.response.gained_focus() {
                state.height = Height::Full;
            }
            edit = Some(typed);
        }
        if busy || waiting {
            if action(ui, t, tl!("Stop"), button, false, true) {
                assistant::stop(app);
            }
        } else if action(ui, t, tl!("Send"), button, true, !app.assistant.input.trim().is_empty()) {
            send = true;
        }
    });
    if !busy && !waiting && !send && setup(app) == Setup::Ready {
        if let Some(edit) = edit.filter(|edit| focused || edit.response.response.has_focus()) {
            assistantmentions::for_edit(ui, &app.session, &mut app.assistant.input, &edit, TARGET);
        } else if app.services.enter_text.is_some()
            && state.entering.is_none()
            && state.entered_sent == app.assistant.sent()
            && !state.entered.is_empty()
            && app.assistant.input.ends_with(&state.entered)
        {
            // Native text entry sends the text without a cursor. After Done, the picker can
            // complete its final token while the draft is still in the composer.
            let end = app.assistant.input.len();
            if assistantmentions::pick(ui, &app.session, &mut app.assistant.input, end, TARGET).is_some() {
                state.entered.clear();
            }
        }
    }
    if send && !busy {
        // What the system's field still sends is of the message sent, not of the next:
        // `take_typed` tells by how many have gone.
        let text = app.assistant.input.clone();
        assistant::send(app, text, &ctx);
    }
}

/// The provider's settings: the provider, its model, its address and its key, and whether the key
/// is remembered on this device. A ChatGPT sign-in is set up in the desktop interface.
fn settings_form(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, state: &mut Chat) {
    let ctx = ui.ctx().clone();
    let Some(mut cfg) = app.assistant.config().cloned() else { return };
    let before = (cfg.clone(), app.assistant.remember_key());
    // Start the first time; Done once there is a conversation to go back to.
    let started = !app.assistant.messages().is_empty();
    egui::ScrollArea::vertical().id_salt("touch_assistant_settings").auto_shrink([false, true]).show(ui, |ui| {
        let intro = tl!("The Assistant sends your messages, and what it needs to know of the map, to the AI provider you choose.");
        ui.label(RichText::new(intro).size(14.0).color(t.text_dim));
        label(ui, t, tl!("Provider"));
        // Wrapped, so the provider chosen is in sight whichever it is.
        ui.horizontal_wrapped(|ui| {
            let chosen = cfg.provider.clone();
            for p in PRESETS.iter().filter(|p| !p.login || p.id == chosen) {
                let on = p.id == chosen;
                let text = RichText::new(tl!(p.label)).size(15.0).color(if on { t.accent_text } else { t.text });
                let chip = egui::Button::new(text).fill(if on { t.checked } else { t.input }).min_size(Vec2::new(TARGET, TARGET - 8.0));
                if ui.add(chip).clicked() && !on {
                    assistant::choose_provider(app, &mut cfg, p.id, &ctx);
                }
            }
        });
        let preset = provider::preset(&cfg.provider);
        // What the provider does with what it is sent, as the desktop's settings say it.
        if let Some(p) = preset {
            let description = if p.login || matches!(p.id, "custom" | "ollama") {
                tl!(p.description).to_owned()
            } else {
                i18n::fmt("At the default address: {description}", &[("description", tl_raw!(p.description))])
            };
            ui.label(RichText::new(description).size(13.0).color(t.text_dim));
        }
        if cfg.login() {
            ui.label(
                RichText::new(tl!("Signing in with ChatGPT is set up in the desktop interface: More › Use the Desktop Interface."))
                    .size(14.0)
                    .color(t.text),
            );
        } else {
            label(ui, t, tl!("Model"));
            field(app, ui, t, state, Field::Model, &mut cfg.model, tl!("the model's name"));
            let models: Vec<(String, String)> = app.assistant.models().iter().map(|m| (m.clone(), m.clone())).collect();
            if !models.is_empty() {
                super::chips(ui, t, "touch_assistant_models", &models, &mut cfg.model);
            }
            label(ui, t, tl!("Address"));
            field(app, ui, t, state, Field::Address, &mut cfg.base_url, tl!("the provider's address"));
            {
                // A provider that works without a key may still take one (a server of the user's own).
                label(ui, t, if preset.is_some_and(|p| p.keyless) { tl!("API key, if it needs one") } else { tl!("API key") });
                field(app, ui, t, state, Field::Key, &mut cfg.key, tl!("paste the provider's key here"));
                if let Some(url) = preset.map(|p| p.key_url).filter(|u| !u.is_empty()) {
                    ui.label(RichText::new(i18n::fmt("A key comes from {url}", &[("url", url)])).size(13.0).color(t.text_dim));
                }
                let mut remember = app.assistant.remember_key();
                if toggle_chip(ui, t, tl!("Remember the key on this device"), ui.available_width(), remember) {
                    remember = !remember;
                    app.assistant.set_remember_key(remember);
                }
            }
            if cfg.provider == "openrouter" {
                ui.label(
                    RichText::new(tl!("Ask OpenRouter to exclude endpoints that collect request data. Turning this off permits more endpoints, subject to your OpenRouter account settings."))
                        .size(13.0)
                        .color(t.text_dim),
                );
                if toggle_chip(ui, t, tl!("Private routing"), ui.available_width(), cfg.openrouter_private) {
                    cfg.openrouter_private = !cfg.openrouter_private;
                }
            }
        }
        let tokens = assistant::showing_tokens(app);
        if toggle_chip(ui, t, tl!("Show the tokens each message uses"), ui.available_width(), tokens) {
            assistant::show_tokens(app, !tokens);
        }
        let every = assistant::showing_every_step(app);
        if toggle_chip(ui, t, tl!("Show every step"), ui.available_width(), every) {
            assistant::show_every_step(app, !every);
        }
        label(ui, t, tl!("Pause long runs after this many steps"));
        let after = cfg.pause_after();
        // A number set elsewhere is offered among the usual ones.
        let mut steps = vec![10, provider::METERED_STEPS, 200, 1000];
        steps.extend(after);
        steps.sort_unstable();
        steps.dedup();
        let mut list = vec![("off".to_string(), tl!("Never").to_string())];
        list.extend(steps.iter().map(|n| (n.to_string(), n.to_string())));
        let shown = after.map_or("off".to_string(), |n| n.to_string());
        let mut chosen = shown.clone();
        super::chips(ui, t, "touch_assistant_pause", &list, &mut chosen);
        // A tap on the one chosen gives an empty value: the default, which follows the
        // provider's billing.
        if chosen.is_empty() {
            cfg.pause = provider::Pause::ByBilling;
        } else if chosen != shown {
            assistant::pause_choice(&mut cfg, chosen.parse().ok());
        }
        if let Some(why) = cfg.missing() {
            ui.label(RichText::new(tl!(why)).size(14.0).color(t.amber));
        } else if action(ui, t, if started { tl!("Done") } else { tl!("Start") }, ui.available_width(), true, true) {
            state.settings = false;
        }
    });
    assistant::apply_settings(app, cfg, before, &ctx);
}

/// Says once that the text of `id`, an opening no longer open, wasn't kept, and why when it is one
/// of the openings kept ([`Chat::older`]).
fn say_late(app: &mut RustGisApp, state: &mut Chat, id: String) {
    if let Some(old) = state.older.iter_mut().find(|o| o.id == id) {
        if old.said {
            return;
        }
        old.said = true;
        state.late_said = id;
        let said = if old.again {
            tl!("What was typed wasn't kept: the field was opened again while it was typed.")
        } else {
            tl!("What was typed wasn't kept: another field was opened while it was typed.")
        };
        app.session.notify(said, true);
        return;
    }
    if state.late_said == id {
        return;
    }
    // Further back than the openings kept: no cause is named.
    app.session.notify(tl!("What was typed wasn't kept: the field was opened again, or another field was, while it was typed."), true);
    state.late_said = id;
}

/// The system's text field was opened for `field`: an opening it replaces is kept, with whether
/// it was for the same field, among the last [`crate::MAX_OLDER`].
fn opened(state: &mut Chat, id: String, field: Field, provider: String) {
    if let Some((old, was, _)) = state.entering.replace((id, field, provider)) {
        if state.older.len() == crate::MAX_OLDER {
            state.older.remove(0);
        }
        state.older.push(Older { id: old, again: was == field, said: false });
    }
}

/// A label over a field of the settings.
fn label(ui: &mut Ui, t: &Tokens, text: &str) {
    ui.add_space(4.0);
    ui.label(RichText::new(text).size(13.0).color(t.text_dim));
}

/// A field of the settings: a box the system's text field opens on, where there is one, else
/// typed into here. The key shows as dots.
fn field(app: &mut RustGisApp, ui: &mut Ui, t: &Tokens, state: &mut Chat, field: Field, value: &mut String, hint: &str) {
    let size = Vec2::new(ui.available_width(), TARGET - 6.0);
    let secret = field == Field::Key;
    let Some(enter) = &app.services.enter_text else {
        // The desktop pane's ids: its settings are saved once none of them is typed in.
        let id = match field {
            Field::Model => "assistant_model",
            Field::Address => "assistant_url",
            _ => "assistant_key",
        };
        let edit = egui::TextEdit::singleline(value)
            .id(egui::Id::unique(id))
            .password(secret)
            .hint_text(hint)
            .font(egui::FontId::proportional(15.0))
            .margin(egui::Margin::symmetric(8, 10));
        ui.add_sized(size, edit);
        return;
    };
    let open = state.entering.as_ref().is_some_and(|(_, f, _)| *f == field);
    let shown = if secret && !value.is_empty() { "•".repeat(12) } else { value.clone() };
    if entry_box(ui, t, size, &shown, hint, open).clicked() {
        let id = format!("assistant:setting:{}", state.entries);
        state.entries += 1;
        let (label, kind) = match field {
            Field::Model => (tl!("The model's name"), TextKind::Verbatim),
            Field::Address => (tl!("The provider's address"), TextKind::Verbatim),
            _ => (tl!("The provider's API key"), TextKind::Secret),
        };
        let provider = app.assistant.config().map(|c| c.provider.clone()).unwrap_or_default();
        let entry = TextEntry { id: id.clone(), value: value.clone(), label: label.to_string(), kind, done: tl!("Done").to_string() };
        match enter(&entry) {
            Ok(()) => opened(state, id, field, provider),
            Err(e) => app.session.notify(e, true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Held;
    use egui::Rect;
    use rustgis_ui_egui::rustgis_assistant::HttpResponse;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    /// The provider's requests answered in turn by `replies`, and once they are used up never
    /// answered; gives how many were sent.
    fn answering(held: &mut Held, replies: Vec<Value>) -> Arc<Mutex<usize>> {
        let sent = Arc::new(Mutex::new(0));
        let count = sent.clone();
        let replies = Mutex::new(VecDeque::from(replies));
        held.app.services.http = Some(Box::new(move |_, slot| {
            *count.lock().unwrap() += 1;
            if let Some(reply) = replies.lock().unwrap().pop_front() {
                *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, body: reply.to_string().into_bytes(), headers: vec![] }));
            }
        }));
        sent
    }

    fn say(text: &str) -> Value {
        json!({"choices": [{"message": {"role": "assistant", "content": text}, "finish_reason": "stop"}]})
    }

    /// A reply calling one command.
    fn command(id: &str, command: &str, params: Value) -> Value {
        let args = json!({"command": command, "params": params}).to_string();
        json!({"choices": [{"message": {"role": "assistant", "content": null,
            "tool_calls": [{"id": id, "type": "function", "function": {"name": "run_command", "arguments": args}}]},
            "finish_reason": "tool_calls"}]})
    }

    /// Chooses `provider` with `model` and no key: an OpenAI-compatible one needs none, so a model
    /// sets it up and none leaves it not set up.
    fn provider(held: &mut Held, provider: &str, model: &str) {
        let ctx = held.ctx.clone();
        assistant::open(&mut held.app, &ctx);
        let mut cfg = held.app.assistant.config().cloned().unwrap();
        let before = (cfg.clone(), held.app.assistant.remember_key());
        assistant::choose_provider(&mut held.app, &mut cfg, provider, &ctx);
        cfg.model = model.into();
        cfg.key.clear();
        assistant::apply_settings(&mut held.app, cfg, before, &ctx);
        held.frame(Vec::new());
        held.frame(Vec::new());
    }

    /// The bar's labels, left to right.
    fn bar(held: &mut Held) -> Vec<String> {
        let foot = held.screen.y - crate::BAR;
        let mut words: Vec<(String, Rect)> = held.frame(Vec::new()).into_iter().filter(|(_, at)| at.min.y >= foot).collect();
        words.sort_by(|a, b| a.1.min.x.total_cmp(&b.1.min.x));
        words.into_iter().map(|(word, _)| word).collect()
    }

    /// Where `word` is on the bar.
    fn on_bar(held: &mut Held, word: &str) -> egui::Pos2 {
        let foot = held.screen.y - crate::BAR;
        held.frame(Vec::new()).into_iter().find(|(w, at)| w == word && at.min.y >= foot).map(|(_, at)| at.center()).unwrap()
    }

    /// The system's text field, as a phone's shell opens it: what was asked for is kept.
    fn native(held: &mut Held) -> Rc<RefCell<Vec<TextEntry>>> {
        let asked: Rc<RefCell<Vec<TextEntry>>> = Rc::default();
        let asking = asked.clone();
        held.app.services.enter_text = Some(Box::new(move |entry| {
            asking.borrow_mut().push(entry.clone());
            Ok(())
        }));
        asked
    }

    fn said(held: &Held, mark: u64) -> Vec<String> {
        held.app.session.notices_since(mark).iter().map(|n| n.text.clone()).collect()
    }

    #[test]
    fn nothing_of_the_assistant_shows_until_it_is_set_up_nor_with_its_extension_off() {
        let mut held = Held::new();
        // Tall enough for the whole of More.
        held.screen = Vec2::new(411.0, 1600.0);
        provider(&mut held, "custom", "");
        assert_eq!(setup(&held.app), Setup::Missing);
        assert_eq!(bar(&mut held), ["Add Data", "Capture", "More"]);
        assert!(!strip_shown(&held.app, &held.ctx));
        // The only trace: a row in More, which opens the settings.
        held.raise(Sheet::More, "More");
        let row = held.find("Set Up the Assistant").expect("the row in More").center();
        held.touch(&[row]);
        assert_eq!(sheet(&held.ctx), Sheet::Assistant);
        assert!(held.find("Choose a model.").is_some(), "the settings say what is missing");
        // Set up: its button on the bar, and no row in More.
        provider(&mut held, "custom", "test");
        assert_eq!(setup(&held.app), Setup::Ready);
        assert_eq!(bar(&mut held), ["Add Data", "Capture", "Assistant", "More"]);
        held.raise(Sheet::More, "More");
        assert!(held.find("Set Up the Assistant").is_none());
        // The extension off: none of it, and its sheet is lowered.
        held.raise(Sheet::Assistant, "Assistant");
        crate::run(&mut held.app, "extension.disable", json!({"id": "assistant"}));
        held.frame(Vec::new());
        assert_eq!(sheet(&held.ctx), Sheet::None);
        assert_eq!(bar(&mut held), ["Add Data", "Capture", "More"]);
        provider(&mut held, "custom", "");
        held.raise(Sheet::More, "More");
        assert!(held.find("Set Up the Assistant").is_none());
    }

    #[test]
    fn layers_is_a_button_on_the_map_and_the_assistant_takes_its_place_on_the_bar() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        // A finger's size at the map's top-right corner: it raises the Layers sheet and lowers it,
        // and the map under it takes neither tap.
        let map = held.app.map.view_rect.unwrap().0;
        let corner = egui::pos2(map.max.x - 8.0 - TARGET / 2.0, map.min.y + 8.0 + TARGET / 2.0);
        let camera = held.app.session.map().camera;
        held.touch(&[corner + Vec2::new(TARGET / 2.0 - 4.0, TARGET / 2.0 - 4.0)]);
        assert_eq!(sheet(&held.ctx), Sheet::Layers);
        held.touch(&[corner]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
        assert_eq!(held.app.session.map().camera, camera);
        // Model Designer in the map's place has its own buttons there: Layers is on the bar then.
        crate::run(&mut held.app, "ui.modelDesigner", json!({}));
        assert_eq!(bar(&mut held), ["Layers", "Add Data", "Capture", "Assistant", "More"]);
        let back = held.find("Back to the map").unwrap().center();
        held.touch(&[back]);
        assert_eq!(bar(&mut held), ["Add Data", "Capture", "Assistant", "More"]);
        // The bar's Assistant raises its sheet and lowers it.
        let button = on_bar(&mut held, "Assistant");
        held.touch(&[button]);
        assert_eq!(sheet(&held.ctx), Sheet::Assistant);
        held.touch(&[button]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
    }

    #[test]
    fn a_message_typed_in_the_systems_text_field_is_sent_and_the_reply_drawn() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let sent = answering(&mut held, vec![say("Tokyo is in view.")]);
        let asked = native(&mut held);
        raise(&held.ctx, Height::Half);
        held.frame(Vec::new());
        let bar = held.find("Ask, or say what to do…").unwrap().center();
        held.touch(&[bar]);
        let entry = asked.borrow().last().cloned().expect("the system's text field");
        assert_eq!((entry.kind, entry.value.as_str()), (TextKind::Lines, ""));
        assert_eq!(height(&held.ctx), Height::Full, "typing raises the sheet");
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "Zoom to Tokyo".into() });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.input, "Zoom to Tokyo");
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        assert_eq!(*sent.lock().unwrap(), 1);
        assert!(held.app.assistant.messages().iter().any(|e| matches!(e, Entry::User(t) if t == "Zoom to Tokyo")));
        assert!(held.find("Tokyo is in view.").is_some(), "the reply is drawn");
        // What the field still sends after the message went is the message's, not the next one's:
        // the same again is nothing new, and more typed is said, once, not to be kept.
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "Zoom to Tokyo".into() });
        held.frame(Vec::new());
        assert!(said(&held, mark).is_empty(), "{:?}", said(&held, mark));
        for text in ["Zoom to Tokyo, then", "Zoom to Tokyo, then Osaka"] {
            held.app.typed.push(Typed::Text { id: entry.id.clone(), text: text.into() });
            held.frame(Vec::new());
            assert_eq!(held.app.assistant.input, "");
        }
        let notices = said(&held, mark);
        assert_eq!(notices.iter().filter(|n| n.contains("wasn't kept")).count(), 1, "{notices:?}");
        held.app.typed.push(Typed::Closed { id: entry.id, failed: None });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.input, "");
    }

    /// Typed in egui's own box with a keyboard, Shift+Enter starts a new line and only Enter sends
    /// (#6158).
    #[test]
    fn shift_enter_starts_a_new_line_and_enter_sends() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let sent = answering(&mut held, vec![say("Done.")]);
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        let bar = held.find("Ask, or say what to do…").unwrap().center();
        held.touch(&[bar]);
        held.app.assistant.input = "one".into();
        held.frame(Vec::new());
        let enter = |modifiers| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers };
        held.frame(vec![enter(egui::Modifiers::SHIFT)]);
        assert_eq!(*sent.lock().unwrap(), 0, "nothing was sent");
        assert!(held.app.assistant.input.contains('\n'), "{:?}", held.app.assistant.input);
        held.frame(vec![enter(egui::Modifiers::NONE)]);
        held.frame(Vec::new());
        assert_eq!(*sent.lock().unwrap(), 1, "Enter sends");
    }

    #[test]
    fn layer_mentions_can_be_picked_after_native_text_entry() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let asked = native(&mut held);
        raise(&held.ctx, Height::Half);
        let bar = held.find("Ask, or say what to do…").unwrap().center();
        held.touch(&[bar]);
        let id = asked.borrow().last().unwrap().id.clone();
        held.app.typed.push(Typed::Text { id: id.clone(), text: "Show @Cit".into() });
        assert!(held.find("Cities").is_none(), "the native editor is still open");
        held.app.typed.push(Typed::Closed { id, failed: None });
        // The bottom panel measures its new height before laying out the picker in view.
        held.frame(Vec::new());
        let choice = held.find("Cities").expect("a layer choice in the composer after Done");
        assert!(!choice.intersects(held.find("Send").unwrap()));
        held.touch(&[choice.center()]);
        assert_eq!(held.app.assistant.input, "Show @Cities ");
        assert!(held.find("Cities").is_none());
    }

    /// Of several messages a command asks for in one frame, the first goes and, the Assistant busy
    /// with it, the rest are put in the box in the order asked, said once, and aren't sent later.
    #[test]
    fn messages_a_command_asks_for_while_one_is_out_go_into_the_box_in_order() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        // Requests whose replies are held back.
        let out = Arc::new(Mutex::new(Vec::new()));
        let asking = out.clone();
        held.app.services.http = Some(Box::new(move |_, slot| asking.lock().unwrap().push(slot)));
        let mark = held.app.session.notice_mark();
        for ask in ["first", "second", "third"] {
            crate::run(&mut held.app, "ui.pane.assistant", json!({"ask": ask}));
        }
        for _ in 0..3 {
            held.frame(Vec::new());
        }
        let asked = |held: &Held| -> Vec<String> {
            held.app.assistant.messages().iter().filter_map(|e| if let Entry::User(t) = e { Some(t.clone()) } else { None }).collect()
        };
        assert_eq!(asked(&held), ["first"]);
        assert_eq!(held.app.assistant.input, "second\nthird");
        assert_eq!(said(&held, mark).iter().filter(|n| n.contains("busy")).count(), 1, "{:?}", said(&held, mark));
        let slot = out.lock().unwrap().remove(0);
        *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, body: say("Done.").to_string().into_bytes(), headers: vec![] }));
        for _ in 0..3 {
            held.frame(Vec::new());
        }
        assert!(out.lock().unwrap().is_empty(), "nothing more is sent by itself");
        assert_eq!(asked(&held), ["first"]);
        assert_eq!(held.app.assistant.input, "second\nthird");
    }

    /// A message put in the box while the system's text field is open on it stays, above what is
    /// typed: the field sends all it holds and doesn't have it.
    #[test]
    fn a_message_put_in_the_box_while_the_systems_text_field_is_open_is_kept() {
        for draft in ["", " ", "a draft"] {
            let mut held = Held::new();
            provider(&mut held, "custom", "test");
            held.app.services.http = Some(Box::new(|_, _| {}));
            let asked = native(&mut held);
            raise(&held.ctx, Height::Half);
            held.frame(Vec::new());
            let bar = held.find("Ask, or say what to do…").unwrap().center();
            held.touch(&[bar]);
            let id = asked.borrow().last().cloned().expect("the system's text field").id;
            held.app.typed.push(Typed::Text { id: id.clone(), text: draft.into() });
            held.frame(Vec::new());
            for ask in ["first", "second"] {
                crate::run(&mut held.app, "ui.pane.assistant", json!({"ask": ask}));
            }
            held.frame(Vec::new());
            held.frame(Vec::new());
            for text in ["a draft, longer", "", "another"] {
                held.app.typed.push(Typed::Text { id: id.clone(), text: text.into() });
                held.frame(Vec::new());
                assert_eq!(held.app.assistant.input, format!("second\n{text}"), "after the draft {draft:?}");
            }
        }
    }

    /// A message sent while the system's text field is open on it doesn't come back with what the
    /// field sends next, which is said once and replaces nothing put in the box since.
    #[test]
    fn a_message_sent_while_the_systems_text_field_is_open_does_not_come_back() {
        for later in ["", "show data", "keep Zoom in", "notes\nZoom in", "Zoom in"] {
            let mut held = Held::new();
            provider(&mut held, "custom", "test");
            held.app.services.http = Some(Box::new(|_, _| {}));
            let asked = native(&mut held);
            raise(&held.ctx, Height::Half);
            held.frame(Vec::new());
            let bar = held.find("Ask, or say what to do…").unwrap().center();
            held.touch(&[bar]);
            let id = asked.borrow().last().cloned().expect("the system's text field").id;
            held.app.typed.push(Typed::Text { id: id.clone(), text: "Zoom in".into() });
            held.frame(Vec::new());
            // As a message waiting for the key goes once it is read, not by the sheet's Send.
            let ctx = held.ctx.clone();
            assistant::send(&mut held.app, "Zoom in".into(), &ctx);
            assert_eq!(held.app.assistant.input, "");
            if !later.is_empty() {
                crate::run(&mut held.app, "ui.pane.assistant", json!({"ask": later}));
                held.frame(Vec::new());
            }
            let mark = held.app.session.notice_mark();
            for text in ["Zoom in", "Zoom in!", "Zoom in!!"] {
                held.app.typed.push(Typed::Text { id: id.clone(), text: text.into() });
                held.frame(Vec::new());
                assert_eq!(held.app.assistant.input, later, "after {text:?}");
            }
            let notices = said(&held, mark);
            assert_eq!(notices.iter().filter(|n| n.contains("wasn't kept")).count(), 1, "{notices:?}");
        }
    }

    /// What a field sends once it was opened again in its place is for neither, and is said.
    #[test]
    fn text_of_a_field_another_was_opened_in_place_of_is_said_not_to_be_kept() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let asked = native(&mut held);
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        for _ in 0..2 {
            let bar = held.find("Ask, or say what to do…").unwrap().center();
            held.touch(&[bar]);
        }
        let ids: Vec<String> = asked.borrow().iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids.len(), 2);
        let mark = held.app.session.notice_mark();
        for text in ["late", "later"] {
            held.app.typed.push(Typed::Text { id: ids[0].clone(), text: text.into() });
        }
        held.app.typed.push(Typed::Closed { id: ids[0].clone(), failed: None });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.input, "");
        let notices = said(&held, mark);
        // The message field was opened again, not another field (#4569).
        let lost: Vec<&String> = notices.iter().filter(|n| n.contains("wasn't kept")).collect();
        assert_eq!(lost, ["What was typed wasn't kept: the field was opened again while it was typed."], "{notices:?}");
        // The one open now still fills the box, and says nothing.
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: ids[1].clone(), text: "Zoom in".into() });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.input, "Zoom in");
        assert!(said(&held, mark).is_empty(), "{:?}", said(&held, mark));
        // Opened twice more and the last closed: with no field open, the one it replaced is still
        // said (#4569). The box is cleared first, so it shows its hint to be found by.
        held.app.typed.push(Typed::Text { id: ids[1].clone(), text: String::new() });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.input, "");
        for _ in 0..2 {
            let bar = held.find("Ask, or say what to do…").unwrap().center();
            held.touch(&[bar]);
        }
        let ids: Vec<String> = asked.borrow().iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids.len(), 4);
        held.app.typed.push(Typed::Closed { id: ids[3].clone(), failed: None });
        held.frame(Vec::new());
        let mark = held.app.session.notice_mark();
        // Blank late text for a replaced opening says nothing.
        held.app.typed.push(Typed::Text { id: ids[2].clone(), text: String::new() });
        held.frame(Vec::new());
        assert!(said(&held, mark).is_empty(), "{:?}", said(&held, mark));
        // Interleaved late text for two retained older openings reports each at most once.
        held.app.typed.push(Typed::Text { id: ids[2].clone(), text: "late".into() });
        held.app.typed.push(Typed::Text { id: ids[1].clone(), text: "earlier".into() });
        held.app.typed.push(Typed::Text { id: ids[2].clone(), text: "late again".into() });
        held.frame(Vec::new());
        let notices = said(&held, mark);
        let lost: Vec<&String> = notices.iter().filter(|n| n.contains("wasn't kept")).collect();
        assert_eq!(
            lost,
            [
                "What was typed wasn't kept: the field was opened again while it was typed.",
                "What was typed wasn't kept: the field was opened again while it was typed.",
            ],
            "{notices:?}"
        );
        // Opening further back than MAX_OLDER still gets the neutral notice with no field open.
        for _ in 0..=crate::MAX_OLDER + 1 {
            let bar = held.find("Ask, or say what to do…").unwrap().center();
            held.touch(&[bar]);
        }
        let all_ids: Vec<String> = asked.borrow().iter().map(|e| e.id.clone()).collect();
        let last = all_ids.last().unwrap().clone();
        held.app.typed.push(Typed::Closed { id: last, failed: None });
        held.frame(Vec::new());
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: all_ids[0].clone(), text: "very late".into() });
        held.app.typed.push(Typed::Text { id: all_ids[0].clone(), text: "very late again".into() });
        held.frame(Vec::new());
        let notices = said(&held, mark);
        let lost: Vec<&String> = notices.iter().filter(|n| n.contains("wasn't kept")).collect();
        assert_eq!(
            lost,
            ["What was typed wasn't kept: the field was opened again, or another field was, while it was typed."],
            "{notices:?}"
        );
    }

    /// In a right-to-left language the words of a tool call stay logical, to be put in display
    /// form with the line they go into; words already in display form come out the same there.
    #[test]
    fn the_words_of_a_tool_call_are_put_in_display_form_once() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let before = i18n::current();
        i18n::set_current(i18n::Lang::from_code("fa").unwrap());
        let logical = tl_raw!("Add PostGIS Layer").to_string();
        let words = assistant::plain_call(&held.app, "run_command", "pg.addLayer {}");
        let line = |step: &str| i18n::fmt("{step} · thinking…", &[("step", step)]);
        let (once, twice) = (line(&format!("✓ {words}")), line(&format!("✓ {}", i18n::display(&words))));
        i18n::set_current(before);
        assert_eq!(words, logical);
        assert!(!words.is_ascii() && words.contains("PostGIS"), "{words}");
        assert_ne!(i18n::display(&words), words, "the words are rewritten for display");
        assert_eq!(once, twice);
    }

    /// The Layers button isn't on a strip of map too short for it, and is back as the sheet lowers.
    #[test]
    fn layers_is_not_on_a_strip_of_map_too_short_for_it() {
        let mut held = Held::new();
        held.screen = Vec2::new(800.0, 360.0);
        provider(&mut held, "custom", "test");
        let layers = egui::pos2(800.0 - 8.0 - TARGET / 2.0, 16.0);
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        held.touch(&[layers]);
        assert_eq!(sheet(&held.ctx), Sheet::None, "a tap on the map above the sheet lowers it");
        held.touch(&[layers]);
        assert_eq!(sheet(&held.ctx), Sheet::Layers);
    }

    #[test]
    fn without_a_system_text_field_the_message_is_typed_here() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        answering(&mut held, vec![say("Done.")]);
        raise(&held.ctx, Height::Half);
        held.frame(Vec::new());
        let bar = held.find("Ask, or say what to do…").unwrap().center();
        held.touch(&[bar]);
        held.frame(vec![egui::Event::Text("Label the cities".into())]);
        assert_eq!(held.app.assistant.input, "Label the cities");
        let enter =
            egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        held.frame(vec![enter]);
        held.frame(Vec::new());
        assert!(held.app.assistant.messages().iter().any(|e| matches!(e, Entry::User(t) if t == "Label the cities")));
        assert_eq!(held.app.assistant.input, "", "Enter sent it, adding no line");
    }

    /// The sheet's calls made in a row share a line, as the desktop's do, until every step is
    /// asked for.
    #[test]
    fn calls_in_a_row_share_a_line_on_the_sheet() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let step = |id| command(id, "map.zoomIn", json!({}));
        answering(&mut held, vec![step("a"), step("b"), say("Done zooming.")]);
        raise(&held.ctx, Height::Full);
        held.app.assistant.input = "Zoom in".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        for _ in 0..3 {
            held.frame(Vec::new());
        }
        assert!(held.find("Done zooming.").is_some());
        assert!(held.find("✓ Fixed Zoom In").is_none());
        let line = held.find("Worked through 2 actions").expect("one line for both").center();
        held.touch(&[line]);
        // Opening it takes a few frames.
        for _ in 0..6 {
            held.frame(Vec::new());
        }
        assert!(held.find("✓ Fixed Zoom In").is_some());
        assistant::show_every_step(&mut held.app, true);
        held.frame(Vec::new());
        assert!(held.find("Worked through 2 actions").is_none());
        assert!(held.find("✓ Fixed Zoom In").is_some());
    }

    #[test]
    fn reply_history_icon_opens_a_phone_confirmation_sheet() {
        use egui_kittest::kittest::{NodeT, Queryable};

        let mut app = RustGisApp::with_sample();
        app.chrome = Some(crate::chrome);
        let replies = std::cell::RefCell::new(std::collections::VecDeque::from([
            command("rename", "layer.rename", json!({"layer": "Cities", "name": "Capital cities"})),
            say("Renamed the Cities layer."),
        ]));
        app.services.http = Some(Box::new(move |request, slot| {
            if request.method == "POST"
                && let Some(reply) = replies.borrow_mut().pop_front()
            {
                *slot.lock().unwrap() = Some(Ok(HttpResponse { status: 200, body: reply.to_string().into_bytes(), headers: vec![] }));
            }
        }));
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(360.0, 760.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        assistant::open(app, &ctx);
        let mut cfg = app.assistant.config().cloned().unwrap();
        let previous = (cfg.clone(), app.assistant.remember_key());
        assistant::choose_provider(app, &mut cfg, "custom", &ctx);
        cfg.model = "test".into();
        cfg.key.clear();
        assistant::pause_choice(&mut cfg, None);
        assistant::apply_settings(app, cfg, previous, &ctx);
        raise(&h.ctx, Height::Full);
        let before = h.state().session.state();
        crate::run(h.state_mut(), "ui.pane.assistant", json!({"ask": "Rename the Cities layer."}));
        h.run_steps(8);
        let after = h.state().session.state();
        assert_ne!(after, before);
        let icon = h.get_by_role_and_label(egui::Role::Button, "Undo this reply");
        assert!(icon.rect().height() >= 44.0 && icon.rect().width() >= 44.0);
        icon.click();
        h.run_steps(4);
        assert_eq!(h.state().session.state(), after);
        h.get_by_label("Rename");
        h.get_by_role_and_label(egui::Role::Button, "Undo").click();
        h.run_steps(6);
        assert_eq!(h.state().session.state(), before);

        h.get_by_role_and_label(egui::Role::Button, "Redo this reply").click();
        h.run_steps(4);
        h.get_by_role_and_label(egui::Role::Button, "Redo").click();
        h.run_steps(6);
        assert_eq!(h.state().session.state(), after);

        h.state_mut().run("layer.rename", json!({"layer": "Capital cities", "name": "User cities"})).unwrap();
        h.set_size(egui::vec2(800.0, 360.0));
        h.run_steps(4);
        h.get_by_role_and_label(egui::Role::Button, "Undo this reply").click();
        h.run_steps(4);
        h.get_by_label("Undo the later changes first.");
        assert!(h.get_by_role_and_label(egui::Role::Button, "Undo").accesskit_node().is_disabled());
    }

    #[test]
    fn a_paused_run_goes_on_from_the_sheet() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let ctx = held.ctx.clone();
        let mut cfg = held.app.assistant.config().cloned().unwrap();
        let before = (cfg.clone(), held.app.assistant.remember_key());
        assistant::pause_choice(&mut cfg, Some(1));
        assistant::apply_settings(&mut held.app, cfg, before, &ctx);
        let step = |id| command(id, "map.zoomIn", json!({}));
        answering(&mut held, vec![step("a"), step("b"), step("c"), say("Done zooming.")]);
        raise(&held.ctx, Height::Full);
        held.app.assistant.input = "Zoom in".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        held.frame(Vec::new());
        assert!(held.find("Paused after 1 steps.").is_some());
        let on = held.find("Continue").unwrap().center();
        held.touch(&[on]);
        held.frame(Vec::new());
        // Paused again, until told not to.
        assert!(assistant::can_continue(&held.app));
        let on = held.find("Continue and don't pause again").unwrap().center();
        held.touch(&[on]);
        for _ in 0..4 {
            held.frame(Vec::new());
        }
        assert_eq!(held.app.assistant.config().unwrap().pause_after(), None);
        assert!(held.app.assistant.messages().iter().any(|e| matches!(e, Entry::Assistant(t) if t == "Done zooming.")));
        assert!(held.find("Continue").is_none());
    }

    #[test]
    fn stop_ends_the_run_from_the_sheet_and_from_the_strip_left_while_it_works() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        // Never answered: the Assistant works until it is stopped.
        answering(&mut held, Vec::new());
        raise(&held.ctx, Height::Half);
        held.app.assistant.input = "Buffer the cities".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        assert!(held.app.assistant.busy());
        let stop = held.find("Stop").unwrap().center();
        held.touch(&[stop]);
        assert!(!held.app.assistant.busy());
        assert!(held.find("Stopped.").is_some());
        // Again, and the sheet lowered: the strip says what it is doing and has Stop.
        held.app.assistant.input = "Buffer the cities again".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        set_sheet(&held.ctx, Sheet::None);
        assert!(held.find("Thinking…").is_some(), "the strip");
        assert!(strip_shown(&held.app, &held.ctx));
        // Its words raise the sheet, half up.
        let words = held.find("Thinking…").unwrap().center();
        held.touch(&[words]);
        assert_eq!((sheet(&held.ctx), height(&held.ctx)), (Sheet::Assistant, Height::Half));
        set_sheet(&held.ctx, Sheet::None);
        let stop = held.find("Stop").unwrap().center();
        held.touch(&[stop]);
        assert!(!held.app.assistant.busy());
        assert!(!strip_shown(&held.app, &held.ctx));
        assert!(held.find("Thinking…").is_none());
    }

    #[test]
    fn an_approval_is_a_card_and_one_no_longer_waiting_answers_nothing() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let path = std::env::temp_dir().join(format!("rustgis-touch-never-written-{}.png", std::process::id()));
        let export = || command("c0", "share.exportMap", json!({"path": path}));
        // The second reply calls the same id again, as some providers' replies do.
        answering(&mut held, vec![export(), export(), say("Nothing exported.")]);
        raise(&held.ctx, Height::Half);
        held.app.assistant.input = "Export the map".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        held.frame(Vec::new());
        let shown = assistant::pending(&held.app).expect("an approval");
        assert!(held.find("Allow this action?").is_some());
        let decline = held.find("Decline").unwrap();
        let mark = held.app.session.notice_mark();
        held.touch(&[decline.center()]);
        // Answered, and the next reply asks again. A second tap there as its card comes (a double
        // tap meant for the first) answers nothing.
        let next = assistant::pending(&held.app).expect("the next approval");
        assert!(next.asked != shown.asked);
        held.touch(&[decline.center()]);
        assert!(assistant::pending(&held.app).is_some_and(|p| p.asked == next.asked), "the second tap answered nothing");
        // Nor does the first card's answer, given late.
        assert!(said(&held, mark).iter().all(|n| !n.contains("no longer waiting")), "{:?}", said(&held, mark));
        let entries = held.app.assistant.messages().len();
        let ctx = held.ctx.clone();
        assistant::decide(&mut held.app, &shown.asked, true, false, &ctx);
        assert_eq!(held.app.assistant.messages().len(), entries);
        assert!(assistant::pending(&held.app).is_some_and(|p| p.asked == next.asked));
        let notices = said(&held, mark);
        assert_eq!(notices.iter().filter(|n| n.contains("no longer waiting")).count(), 1, "{notices:?}");
        // In sight a moment, its Decline answers it.
        let decline = held.find("Decline").unwrap().center();
        held.touch(&[decline]);
        held.frame(Vec::new());
        assert!(assistant::pending(&held.app).is_none());
        assert!(!path.exists());
        assert!(held.find("Nothing exported.").is_some());
    }

    #[test]
    fn the_sheet_stands_full_or_half_by_its_button_or_a_swipe_and_a_swipe_lowers_it() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let title = |held: &mut Held| held.raise(Sheet::Assistant, "Assistant");
        raise(&held.ctx, Height::Half);
        let half = title(&mut held);
        // The button beside × makes it taller, and shorter again.
        let spacing = held.ctx.global_style().spacing.item_spacing.x;
        let button = egui::pos2(held.screen.x - 8.0 - TARGET - spacing - TARGET / 2.0, half.y);
        held.touch(&[button]);
        assert_eq!(height(&held.ctx), Height::Full);
        let full = title(&mut held);
        assert!(full.y < half.y - 100.0, "{full:?} over {half:?}");
        held.touch(&[egui::pos2(button.x, full.y)]);
        assert_eq!(height(&held.ctx), Height::Half);
        // Up a step by a swipe up; down a step by each swipe down, the last lowering it.
        let swipe =
            |held: &mut Held, from: egui::Pos2, dy: f32| held.touch(&[from, from + Vec2::new(0.0, dy / 2.0), from + Vec2::new(0.0, dy)]);
        let from = egui::pos2(160.0, half.y);
        swipe(&mut held, from, -120.0);
        assert_eq!(height(&held.ctx), Height::Full);
        let full = title(&mut held);
        swipe(&mut held, egui::pos2(160.0, full.y), 120.0);
        assert_eq!((sheet(&held.ctx), height(&held.ctx)), (Sheet::Assistant, Height::Half));
        let half = title(&mut held);
        swipe(&mut held, egui::pos2(160.0, half.y), 120.0);
        assert_eq!(sheet(&held.ctx), Sheet::None);
        // Back lowers it as it does every sheet.
        let back = egui::Event::Key {
            key: egui::Key::BrowserBack,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        title(&mut held);
        held.frame(vec![back]);
        assert_eq!(sheet(&held.ctx), Sheet::None);
    }

    #[test]
    fn the_settings_take_a_key_from_the_systems_text_field_for_its_provider_only() {
        let mut held = Held::new();
        // Tall enough for the whole form, which scrolls on a phone.
        held.screen = Vec2::new(411.0, 1600.0);
        let asked = native(&mut held);
        provider(&mut held, "openai", "gpt-test");
        assert_eq!(setup(&held.app), Setup::Missing);
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        assert!(held.find("Enter an API key.").is_some());
        // The model's name and the address are what the provider knows them by: kept as typed.
        for value in ["gpt-test", provider::preset("openai").map(|p| p.base_url).unwrap()] {
            let place = held.find(value).unwrap().center();
            held.touch(&[place]);
            let entry = asked.borrow().last().cloned().expect("the system's text field");
            assert_eq!((entry.kind, entry.value.as_str()), (TextKind::Verbatim, value));
        }
        let key = held.find("paste the provider's key here").unwrap().center();
        held.touch(&[key]);
        let entry = asked.borrow().last().cloned().expect("the system's text field");
        assert_eq!(entry.kind, TextKind::Secret);
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: " synthetic-key ".into() });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.config().map(|c| c.key.as_str()), Some("synthetic-key"));
        assert_eq!(setup(&held.app), Setup::Ready);
        assert!(said(&held, mark).is_empty());
        // Set up, the settings stay until Start, and the key shows as dots.
        assert!(held.find("synthetic-key").is_none());
        let start = held.find("Start").expect("the settings stay up").center();
        held.touch(&[start]);
        assert!(held.find("Ask, or say what to do…").is_some(), "the conversation");
        // Typed for one provider's key while another was chosen: not kept, and said once.
        provider(&mut held, "openai", "gpt-test");
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        let key = held.find("paste the provider's key here").unwrap().center();
        held.touch(&[key]);
        let entry = asked.borrow().last().cloned().unwrap();
        provider(&mut held, "gemini", "gemini-test");
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "for openai".into() });
        held.app.typed.push(Typed::Text { id: entry.id, text: "for openai, longer".into() });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.config().map(|c| c.key.as_str()), Some(""));
        let notices = said(&held, mark);
        assert_eq!(notices.iter().filter(|n| n.contains("wasn't kept")).count(), 1, "{notices:?}");
    }

    /// The settings say what the provider does with what it is sent, and for OpenRouter offer
    /// private routing, as the desktop's do; a tap turns it off.
    #[test]
    fn the_settings_describe_the_provider_and_offer_openrouters_private_routing() {
        let mut held = Held::new();
        // Tall enough for the whole form, which scrolls on a phone.
        held.screen = Vec2::new(411.0, 1600.0);
        provider(&mut held, "openai", "gpt-test");
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        assert!(held.find("Private routing").is_none(), "only for OpenRouter");
        provider(&mut held, "openrouter", "m");
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        let description = provider::preset("openrouter").map(|p| p.description).unwrap();
        assert!(held.find(&format!("At the default address: {description}")).is_some());
        assert_eq!(held.app.assistant.config().map(|c| c.openrouter_private), Some(true));
        let chip = held.find("Private routing").expect("the choice").center();
        held.touch(&[chip]);
        assert_eq!(held.app.assistant.config().map(|c| c.openrouter_private), Some(false));
    }

    /// What the system's text field sends for the settings after the extension is turned off is
    /// not taken, and that is said once; a provider that needs no key still offers its key field.
    #[test]
    fn typing_for_the_settings_after_the_assistant_is_turned_off_is_not_kept() {
        let mut held = Held::new();
        let asked = native(&mut held);
        provider(&mut held, "custom", "");
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        assert!(held.find("API key, if it needs one").is_some());
        let model = held.find("the model's name").unwrap().center();
        held.touch(&[model]);
        let entry = asked.borrow().last().cloned().expect("the system's text field");
        crate::run(&mut held.app, "extension.disable", json!({"id": "assistant"}));
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "test".into() });
        held.app.typed.push(Typed::Text { id: entry.id, text: "test model".into() });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.config().map(|c| c.model.as_str()), Some(""));
        let notices = said(&held, mark);
        assert_eq!(notices.iter().filter(|n| n.contains("turned off while it was typed")).count(), 1, "{notices:?}");
        // Nor what it sends only once the extension is on again.
        crate::run(&mut held.app, "extension.enable", json!({"id": "assistant"}));
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        let model = held.find("the model's name").unwrap().center();
        held.touch(&[model]);
        let entry = asked.borrow().last().cloned().expect("the system's text field");
        crate::run(&mut held.app, "extension.disable", json!({"id": "assistant"}));
        held.frame(Vec::new());
        crate::run(&mut held.app, "extension.enable", json!({"id": "assistant"}));
        let mark = held.app.session.notice_mark();
        held.app.typed.push(Typed::Text { id: entry.id.clone(), text: "late".into() });
        held.app.typed.push(Typed::Closed { id: entry.id, failed: None });
        held.frame(Vec::new());
        assert_eq!(held.app.assistant.config().map(|c| c.model.as_str()), Some(""));
        let notices = said(&held, mark);
        assert_eq!(notices.iter().filter(|n| n.contains("turned off while it was typed")).count(), 1, "{notices:?}");
    }

    /// In a short window (a phone held sideways) the approval card raises the sheet as it comes and
    /// scrolls whole, what would run before its buttons; lowered by hand, the sheet stays lowered.
    #[test]
    fn an_approval_card_in_a_short_window_scrolls_whole_and_its_height_is_the_users() {
        let mut held = Held::new();
        held.screen = Vec2::new(800.0, 360.0);
        provider(&mut held, "custom", "test");
        let path = std::env::temp_dir().join(format!("rustgis-touch-short-never-written-{}.png", std::process::id()));
        answering(&mut held, vec![command("c0", "share.exportMap", json!({"path": path})), say("Not exported.")]);
        raise(&held.ctx, Height::Half);
        held.app.assistant.input = "Export the map".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        held.frame(Vec::new());
        assert!(assistant::pending(&held.app).is_some());
        assert_eq!(height(&held.ctx), Height::Full, "raised as the card came");
        let words = held.frame(Vec::new());
        let title = words.iter().find(|(w, _)| w == "Allow this action?").map(|(_, at)| *at).expect("the card's title in sight");
        let what = words.iter().find(|(w, _)| w == "Export Map").map(|(_, at)| *at).expect("what would run, in sight");
        assert!(title.max.y <= what.min.y);
        // Its buttons are reached by scrolling the card.
        let over = egui::pos2(400.0, what.center().y);
        let mut decline = None;
        for _ in 0..20 {
            let wheel = egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0.0, -60.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            };
            let words = held.frame(vec![egui::Event::PointerMoved(over), wheel]);
            decline = words.into_iter().find(|(w, at)| w == "Decline" && at.max.y <= held.screen.y - crate::BAR).map(|(_, at)| at.center());
            if decline.is_some() {
                break;
            }
        }
        held.touch(&[decline.expect("Decline scrolled into sight")]);
        held.frame(Vec::new());
        assert!(assistant::pending(&held.app).is_none());
        assert!(!path.exists());
        // Lowered by hand while a card is up, it stays lowered.
        held.app.assistant.input = "Export it again".into();
        answering(&mut held, vec![command("c0", "share.exportMap", json!({"path": path}))]);
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        held.frame(Vec::new());
        assert_eq!(height(&held.ctx), Height::Full);
        let full = held.raise(Sheet::Assistant, "Assistant");
        held.touch(&[full, full + Vec2::new(0.0, 60.0), full + Vec2::new(0.0, 120.0)]);
        held.frame(Vec::new());
        assert_eq!((sheet(&held.ctx), height(&held.ctx)), (Sheet::Assistant, Height::Half));
    }

    #[test]
    fn a_short_full_access_sheet_keeps_send_reachable() {
        let mut held = Held::new();
        held.screen = Vec2::new(800.0, 360.0);
        provider(&mut held, "custom", "test");
        let requests = answering(&mut held, vec![say("Sent.")]);
        raise(&held.ctx, Height::Half);
        assistant::set_access(&mut held.app, AssistantAccess::Full);
        held.app.assistant.input = "Describe the map".into();
        let send = held.find("Send").expect("Send in sight").center();
        held.touch(&[send]);
        assert_eq!(*requests.lock().unwrap(), 1);
    }

    #[test]
    fn the_idle_closed_sheet_warns_about_full_access() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        assistant::set_access(&mut held.app, AssistantAccess::Full);
        set_sheet(&held.ctx, Sheet::None);
        const WARNING: &str = "Full access: the assistant acts without asking.";
        assert!(held.find(WARNING).is_some());
        let back = held.find("Back to Ask").expect("the way back").center();
        held.touch(&[back]);
        assert_eq!(assistant::access(&held.app), AssistantAccess::Ask);
        assert!(held.find(WARNING).is_none());
    }

    /// The phone's choice of access: two chips over the message box, and while it is full a line
    /// under the heading with the way back. An export that would ask runs at full access.
    #[test]
    fn full_access_is_chosen_in_the_sheet_said_and_left_there() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        let path = std::env::temp_dir().join(format!("rustgis-touch-full-access-{}.png", std::process::id()));
        let export = command("c0", "share.exportMap", json!({"path": path}));
        answering(&mut held, vec![export, say("Exported.")]);
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        const SAID: &str = "Full access: the assistant acts without asking.";
        assert_eq!(assistant::access(&held.app), AssistantAccess::Ask);
        assert!(held.find(SAID).is_none() && held.find("Back to Ask").is_none());
        let chip = held.find("Full access, for this session").expect("the chip");
        let send = held.find("Send").expect("Send");
        assert!(chip.max.x <= held.screen.x && send.max.x <= held.screen.x, "the chips fit: {chip:?}, {send:?}");
        let full = chip.center();
        held.touch(&[full]);
        held.frame(Vec::new());
        assert_eq!(assistant::access(&held.app), AssistantAccess::Full);
        assert!(held.find(SAID).is_some());
        held.app.assistant.input = "Export the map".into();
        let send = held.find("Send").unwrap().center();
        held.touch(&[send]);
        held.frame(Vec::new());
        assert!(assistant::pending(&held.app).is_none(), "nothing asks");
        // Its file is written on a thread of its own, and the reply goes on once it is there.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while held.find("Exported.").is_none() {
            assert!(std::time::Instant::now() < end, "the export never ended");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: polls the export's worker
            held.frame(Vec::new());
        }
        assert!(path.is_file());
        std::fs::remove_file(&path).unwrap();
        let back = held.find("Back to Ask").expect("the way back").center();
        held.touch(&[back]);
        held.frame(Vec::new());
        assert_eq!(assistant::access(&held.app), AssistantAccess::Ask);
        assert!(held.find(SAID).is_none());
    }

    /// The phone's third chip: Project folder, which says why it asks while the project has no file.
    #[test]
    fn project_folder_access_is_a_chip_that_says_when_it_asks() {
        let mut held = Held::new();
        provider(&mut held, "custom", "test");
        raise(&held.ctx, Height::Full);
        held.frame(Vec::new());
        const UNSAVED: &str = "Asks before opening or writing files until the project is saved.";
        assert!(held.find(UNSAVED).is_none());
        let chip = held.find("Project folder").expect("the chip");
        let send = held.find("Send").expect("Send");
        assert!(chip.max.x <= held.screen.x && send.max.x <= held.screen.x, "the chips fit: {chip:?}, {send:?}");
        held.touch(&[chip.center()]);
        held.frame(Vec::new());
        assert_eq!(assistant::access(&held.app), AssistantAccess::ProjectFolder);
        assert!(held.find(UNSAVED).is_some());
    }
}
