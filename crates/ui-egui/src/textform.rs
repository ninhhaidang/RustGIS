//! The text form shared by a text graphic (Add Text) and a layout's text (the Format pane, #516):
//! its text, dynamic text, size, colour, boldness, italic, alignment and letter spacing (#535),
//! laid out and limited the same in both, so the same text can look the same on the map and on
//! the page; a layout's text also has its font family (#517), and where its block of lines sits
//! down its box, its line spacing and its case. It edits the values it is lent and says what was
//! settled; each caller runs its own command.

use crate::points::Unit;
use egui::{Ui, vec2};
use rustgis_engine::map::Rgba;
use rustgis_engine::map::layout::{
    FontFamily, MAX_LETTER_SPACING, MAX_LINE_SPACING, MIN_LETTER_SPACING, MIN_LINE_SPACING, TextAlign, TextCase, TextHalo, TextVAlign,
};
use rustgis_engine::map::symbology::{HALO_WIDTH, auto_halo};
use rustgis_engine::render::families;
use serde_json::json;

use crate::widgets::{Dragged, FilterOf};

/// The most installed families the Font list shows at once, as the Labeling pane's; the rest are
/// found by typing part of a name.
const MAX_FONTS_SHOWN: usize = 200;

/// A layer a layout text can show a figure of (#3036): its name and its numeric fields, which the
/// Dynamic Text menu offers as tokens (`{count:Name}`, `{sum:Name:field}`…).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatLayer {
    pub name: String,
    pub fields: Vec<String>,
}

impl StatLayer {
    /// The layers a text of `layout` can show figures of: those [`Self::of_map`] lists for the map
    /// its first frame shows (as the page reads them).
    pub fn of(layout: &rustgis_engine::map::layout::Layout, maps: &[rustgis_engine::map::Map]) -> Vec<StatLayer> {
        use rustgis_engine::map::layout::ElementKind;
        let Some(ElementKind::MapFrame { map, .. }) = layout.first_frame().and_then(|f| layout.element(f)).map(|e| &e.kind) else {
            return Vec::new();
        };
        maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)).map_or_else(Vec::new, Self::of_map)
    }

    /// The layers of `map` a text can show figures of, without a raster's or a graphics layer's,
    /// each with its numeric fields. A name a token can't hold (`{`, `}`, or a field's `:`) is left
    /// out, and so is a layer under another of its name, and a field after another of its name (case
    /// aside), which no token reads.
    pub fn of_map(map: &rustgis_engine::map::Map) -> Vec<StatLayer> {
        Self::readable(map)
            .map(|l| StatLayer {
                name: l.name.clone(),
                fields: l
                    .dataset
                    .fields
                    .iter()
                    .enumerate()
                    .filter(|(i, f)| f.ty.is_numeric() && holds(&f.name, true) && l.dataset.field_index(&f.name) == Some(*i))
                    .map(|(_, f)| f.name.clone())
                    .collect(),
            })
            .collect()
    }

    /// Whether [`Self::of_map`] lists any layer, without reading their fields.
    pub fn any(map: &rustgis_engine::map::Map) -> bool {
        Self::readable(map).next().is_some()
    }

    fn readable(map: &rustgis_engine::map::Map) -> impl Iterator<Item = &rustgis_engine::map::Layer> {
        map.layers
            .iter()
            .filter(|l| !l.graphics && l.raster.is_none() && holds(&l.name, false))
            .filter(|l| map.layer_by_name(&l.name).is_some_and(|first| first.id == l.id))
    }
}

/// Whether a statistic token can hold `name` (a field's takes no `:` either).
fn holds(name: &str, colon: bool) -> bool {
    !name.is_empty() && !name.contains(['{', '}']) && !(colon && name.contains(':'))
}

/// The "Layer statistic" section of a Dynamic Text menu (#3036), the Format pane's and the
/// ribbon's: [`stat_layers`] under that name. `pick` takes the token chosen; with no layers there
/// is no section.
pub fn stat_menu(ui: &mut Ui, layers: &[StatLayer], mut pick: impl FnMut(String)) {
    if layers.is_empty() {
        return;
    }
    ui.separator();
    crate::widgets::submenu(ui, tl!("Layer statistic"), |ui| stat_layers(ui, layers, &mut pick));
}

/// A submenu per layer: a count and, for each numeric field, its sum, mean, least and greatest.
pub fn stat_layers(ui: &mut Ui, layers: &[StatLayer], pick: &mut impl FnMut(String)) {
    for layer in layers {
        let label = crate::i18n::shaped(&layer.name);
        crate::widgets::filter_submenu(ui, &label, FilterOf::Fields, layer.fields.len(), |ui, list| {
            let mut add = |ui: &mut Ui, what: &str, token: String| {
                if ui.button(crate::i18n::shaped(&format!("{what}  {token}"))).clicked() {
                    pick(token);
                    ui.close();
                }
            };
            add(ui, tl_raw!("Count"), format!("{{count:{}}}", layer.name));
            for field in layer.fields.iter().filter(|f| list.keeps(f)) {
                crate::widgets::submenu(ui, &crate::i18n::shaped(field), |ui| {
                    for (code, what) in
                        [("sum", tl_raw!("Sum")), ("mean", tl_raw!("Mean")), ("min", tl_raw!("Least")), ("max", tl_raw!("Greatest"))]
                    {
                        add(ui, what, format!("{{{code}:{}:{field}}}", layer.name));
                    }
                });
            }
        });
    }
}

/// What the form edits. A style is left out where the text doesn't have it.
pub struct Fields<'a> {
    pub text: &'a mut String,
    pub size: &'a mut f64,
    /// The un-premultiplied colour, so its RGB survives while its alpha is zero.
    pub color: Option<&'a mut Rgba>,
    pub bold: Option<&'a mut bool>,
    pub italic: Option<&'a mut bool>,
    /// How the lines line up: within a layout text's box, or in a text graphic's block.
    pub align: Option<&'a mut TextAlign>,
    /// Justified (#5198), a layout text's: offered as a fourth alignment, picked it sets this and
    /// the alignment to left, and another alignment clears it.
    pub justify: Option<&'a mut bool>,
    /// A polygon paragraph wraps to its boundary and uses a scrolling editor.
    pub polygon: bool,
    /// Broken into lines to fit its box's width (#2346): a layout text's.
    pub wrap: Option<&'a mut bool>,
    /// Its marked parts drawn in their own looks (#5198): a layout text's.
    pub markup: Option<&'a mut bool>,
    /// Its dynamic text drawn as typed (#5303): a layout text's, offered as a check box that is
    /// on while it is filled in.
    pub literal: Option<&'a mut bool>,
    /// What is lost of a layout text, said under its wrap row in the warning colour: its lines
    /// that don't fit its box (#2346).
    pub warning: Option<String>,
    /// Where a layout text's lines sit down its box: top, middle or bottom.
    pub valign: Option<&'a mut TextVAlign>,
    /// The distance between a layout text's lines, a multiple of the usual, from 0.5 to 3.
    pub line_spacing: Option<&'a mut f64>,
    /// A layout text drawn in upper or lower case, or as typed.
    pub case: Option<&'a mut TextCase>,
    /// Points between letters, from −5 (tighter) to 50.
    pub letter_spacing: Option<&'a mut f64>,
    /// Sans-serif or serif: a layout text's (a text graphic is drawn in the map's sans); with
    /// `font_name`, the family drawn where that one isn't installed.
    pub font: Option<&'a mut FontFamily>,
    /// An installed family by name (#762), a layout text's: listed after the generic ones when
    /// `named_fonts`.
    pub font_name: Option<&'a mut Option<String>>,
    pub named_fonts: bool,
    /// The text is focused and selected whole, so typing replaces it (a text just placed).
    pub select: bool,
}

/// What the user settled this frame.
#[derive(Debug, Default)]
pub struct Settled {
    /// The text is being typed: the caller keeps it as a draft, not saved yet.
    pub typing: bool,
    /// The text is done: its field lost focus, Enter was pressed, or a dynamic text was added.
    pub text: bool,
    /// The size changed and was let go (a drag ended, a value typed in).
    pub size: bool,
    /// The colour changed: its button, for the caller to make the pick one undo step
    /// ([`crate::widgets::one_step_per_press`]).
    pub color: Option<egui::Response>,
    pub bold: bool,
    pub italic: bool,
    pub align: bool,
    pub wrap: bool,
    pub markup: bool,
    pub literal: bool,
    /// Another vertical alignment was picked.
    pub valign: bool,
    /// The line spacing changed and was let go, as the size.
    pub line_spacing: bool,
    /// Another case was picked.
    pub case: bool,
    /// The letter spacing changed and was let go, as the size.
    pub letter_spacing: bool,
    /// Another family was picked.
    pub font: bool,
}

/// A section of the Format pane ("Element", "Text"), folding as its other sections do (a frame's
/// Grid, a legend's Layers): open unless the user folded it, which holds for every element.
pub fn section<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    ui.add_space(4.0);
    egui::CollapsingHeader::new(tl!(title)).id_salt(("format_section", title)).default_open(true).show(ui, add).body_returned
}

/// The width the labels of a properties form take, so the controls of its grids line up in one
/// column (a longer label, in some languages, widens its own grid only).
pub const LABEL_W: f32 = 96.0;

/// The form, its fields told apart by `id` (an element, a dialog). `tokens` are the dynamic text
/// lists the text expands where it is shown, each a section of the Dynamic Text menu; `layers`
/// gives the layers whose figures it can show, a section of their own (none for a text graphic),
/// and is asked only while the menu is open.
pub fn show(
    ui: &mut Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    tokens: &[&[(&str, &str)]],
    layers: impl FnOnce() -> Vec<StatLayer>,
    f: Fields<'_>,
) -> Settled {
    let id = egui::Id::unique(id);
    let mut out = Settled::default();
    let hint = tl!("Shift+Enter starts a new line.");
    // A polygon wraps automatically. Keep long paragraphs scrollable
    // without moving their formatting controls out of a narrow pane.
    let polygon = f.polygon;
    let edit = crate::dialogs::text_box(f.text)
        .id_salt(id.with("text"))
        .hint_text(hint)
        .desired_rows(if polygon { 5 } else { 3 })
        .desired_width(f32::INFINITY);
    let mut edit = if polygon {
        egui::ScrollArea::vertical()
            .id_salt(id.with("paragraph"))
            .max_height(132.)
            .auto_shrink([false, true])
            .show(ui, |ui| edit.show(ui))
            .inner
    } else {
        edit.show(ui)
    };
    if polygon {
        edit.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tl!("Paragraph text")));
    }
    if f.select {
        edit.response.request_focus();
        let end = f.text.chars().count();
        edit.state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end))));
        edit.state.store(ui.ctx(), edit.response.id);
    }
    let r = edit.response;
    // Enter is done typing, as in the dialogs; Shift+Enter starts a line.
    if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift) {
        r.surrender_focus();
        out.text = true;
    }
    out.text |= r.lost_focus();
    // The values the text can show, as the ribbon's Dynamic Text menu lists them: one line here,
    // and what each is said in words.
    ui.menu_button(tl!("Insert Dynamic Text"), |ui| {
        for (i, list) in tokens.iter().enumerate() {
            if i > 0 {
                ui.separator();
            }
            for &(token, what) in *list {
                if ui.button(format!("{}  {token}", tl!(what))).clicked() {
                    f.text.push_str(token);
                    out.text = true;
                    ui.close();
                }
            }
        }
        stat_menu(ui, &layers(), |token| {
            f.text.push_str(&token);
            out.text = true;
        });
    });
    out.typing = r.has_focus() && !out.text;
    egui::Grid::new(id.with("style")).num_columns(2).min_col_width(LABEL_W).spacing(vec2(8.0, 6.0)).show(ui, |ui| {
        let input_label = ui.label(tl!("Size"));
        let saved = *f.size;
        let drag = Dragged::lend(ui, id.with("size"), f.size);
        let r = ui
            .add(
                egui::DragValue::new(f.size)
                    .update_while_editing(false)
                    .range(rustgis_engine::map::graphics::FONT_SIZE)
                    .speed(0.2)
                    .suffix(Unit::TextPt.suffix()),
            )
            .labelled_by(input_label.id);
        // Named for assistive technology, as its label sits in the other column.
        let size = *f.size;
        r.widget_info(|| egui::WidgetInfo { label: Some(tl!("Size").to_string()), ..egui::WidgetInfo::drag_value(true, size) });
        out.size = drag.settled(ui, &r, f.size) && (*f.size - saved).abs() > 1e-6;
        ui.end_row();
        if let Some(c) = f.color {
            ui.label(tl!("Color"));
            let (response, picked) = crate::widgets::rgba_button(ui, *c);
            if let Some(picked) = picked {
                *c = picked;
                out.color = Some(response);
            }
            ui.end_row();
        }
        if let Some(m) = f.markup {
            let input_label = ui.label(tl!("Read marks"));
            // Named for assistive technology, as its label sits in the other column.
            let r = ui.checkbox(m, "").labelled_by(input_label.id).on_hover_text(tl!(
                "Draw the parts marked **bold**, *italic*, {color=#A8431F}color{/color} and {size=8}size in points{/size} in that look, without the marks"
            ));
            let on = *m;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tl!("Read marks")));
            out.markup = r.changed();
            ui.end_row();
        }
        if let Some(l) = f.literal {
            let input_label = ui.label(tl!("Fill in dynamic text"));
            let mut on = !*l;
            let r = ui
                .checkbox(&mut on, "")
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Show the date, the map's name and the like in place of {date}, {map}… Off, they are drawn as typed"));
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tl!("Fill in dynamic text")));
            *l = !on;
            out.literal = r.changed();
            ui.end_row();
        }
        if let Some(b) = f.bold {
            let input_label = ui.label(tl!("Bold"));
            let r = ui.checkbox(b, "").labelled_by(input_label.id);
            let on = *b;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tl!("Bold")));
            out.bold = r.changed();
            ui.end_row();
        }
        if let Some(it) = f.italic {
            let input_label = ui.label(tl!("Italic"));
            // Named for assistive technology, as its label sits in the other column.
            let r = ui.checkbox(it, "").labelled_by(input_label.id);
            let on = *it;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tl!("Italic")));
            out.italic = r.changed();
            ui.end_row();
        }
        if let Some(a) = f.align {
            let input_label = ui.label(tl!("Alignment"));
            let mut justify = f.justify;
            let justified = justify.as_deref().is_some_and(|j| *j);
            let shown = if justified { tl!("Justify") } else { tl!(a.label()) };
            egui::ComboBox::from_id_salt(id.with("align"))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    for v in TextAlign::ALL {
                        let on = *a == v && !justified;
                        if ui.selectable_label(on, tl!(v.label())).clicked() && !on {
                            *a = v;
                            if let Some(j) = justify.as_deref_mut() {
                                *j = false;
                            }
                            out.align = true;
                        }
                    }
                    if let Some(j) = justify
                        && ui.selectable_label(justified, tl!("Justify")).clicked()
                        && !justified
                    {
                        (*a, *j) = (TextAlign::Left, true);
                        out.align = true;
                    }
                })
                .response
                .labelled_by(input_label.id);
            ui.end_row();
        }
        if let Some(w) = f.wrap {
            let input_label = ui.label(tl!("Wrap to the box"));
            // Named for assistive technology, as its label sits in the other column.
            let r = ui
                .checkbox(w, "")
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Break the text into lines at spaces to fit the width of its box"));
            let on = *w;
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, tl!("Wrap to the box")));
            out.wrap = r.changed();
            ui.end_row();
        }
        if let Some(w) = f.warning {
            ui.label("");
            ui.colored_label(ui.visuals().warn_fg_color, w);
            ui.end_row();
        }
        if let Some(a) = f.valign {
            let input_label = ui.label(tl!("Vertical alignment"));
            egui::ComboBox::from_id_salt(id.with("valign"))
                .selected_text(tl!(a.label()))
                .show_ui(ui, |ui| {
                    for v in TextVAlign::ALL {
                        if ui.selectable_label(*a == v, tl!(v.label())).clicked() && *a != v {
                            *a = v;
                            out.valign = true;
                        }
                    }
                })
                .response
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Where the lines sit down the box; a text taller than its box starts at its top"));
            ui.end_row();
        }
        if let Some(ls) = f.line_spacing {
            let input_label = ui.label(tl!("Line spacing"));
            let saved = *ls;
            let drag = Dragged::lend(ui, id.with("line_spacing"), ls);
            let r = ui
                .add(
                    egui::DragValue::new(ls)
                        .update_while_editing(false)
                        .range(MIN_LINE_SPACING..=MAX_LINE_SPACING)
                        .speed(0.01)
                        .max_decimals(2)
                        .suffix("×"),
                )
                .labelled_by(input_label.id)
                .on_hover_text(tl!("The distance between lines, as a multiple of the usual"));
            let now = *ls;
            r.widget_info(|| egui::WidgetInfo { label: Some(tl!("Line spacing").to_string()), ..egui::WidgetInfo::drag_value(true, now) });
            out.line_spacing = drag.settled(ui, &r, ls) && (*ls - saved).abs() > 1e-6;
            ui.end_row();
        }
        if let Some(c) = f.case {
            let input_label = ui.label(tl!("Case"));
            egui::ComboBox::from_id_salt(id.with("case"))
                .selected_text(tl!(c.label()))
                .show_ui(ui, |ui| {
                    for v in TextCase::ALL {
                        if ui.selectable_label(*c == v, tl!(v.label())).clicked() && *c != v {
                            *c = v;
                            out.case = true;
                        }
                    }
                })
                .response
                .labelled_by(input_label.id)
                .on_hover_text(tl!("Drawn in upper or lower case once its dynamic text is filled in; the text is kept as typed"));
            ui.end_row();
        }
        if let Some(ls) = f.letter_spacing {
            let input_label = ui.label(tl!("Letter spacing"));
            let saved = *ls;
            let drag = Dragged::lend(ui, id.with("letter_spacing"), ls);
            let r = ui
                .add(
                    egui::DragValue::new(ls)
                        .update_while_editing(false)
                        .range(MIN_LETTER_SPACING..=MAX_LETTER_SPACING)
                        .speed(0.1)
                        .max_decimals(1)
                        .suffix(Unit::TextPt.suffix()),
                )
                .labelled_by(input_label.id);
            let now = *ls;
            r.widget_info(|| egui::WidgetInfo {
                label: Some(tl!("Letter spacing").to_string()),
                ..egui::WidgetInfo::drag_value(true, now)
            });
            out.letter_spacing = drag.settled(ui, &r, ls) && (*ls - saved).abs() > 1e-6;
            ui.end_row();
        }
        if let Some(fam) = f.font {
            let mut no_name = None;
            out.font = font_rows(ui, id, fam, f.font_name.unwrap_or(&mut no_name), f.named_fonts);
        }
    });
    out
}

/// An element's halo rows (#3633): whether it has one and, with one, its colour (automatic: white
/// or dark, whichever stands out from text of `ink`) and its width, each change given to `update`
/// as `layout.update`'s keys.
pub(crate) fn halo_rows(
    app: &mut crate::RustGisApp,
    ui: &mut Ui,
    id: egui::Id,
    halo: &TextHalo,
    ink: rustgis_engine::map::Rgba,
    update: &dyn Fn(&mut crate::RustGisApp, serde_json::Value),
) {
    let input_label = ui.label(tl!("Halo"));
    let mut on = halo.on;
    if ui.checkbox(&mut on, "").labelled_by(input_label.id).changed() {
        update(app, json!({"halo": on}));
    }
    ui.end_row();
    if !halo.on {
        return;
    }
    let shown = halo.color.unwrap_or_else(|| auto_halo(ink));
    ui.label(tl!("Halo color"));
    ui.horizontal(|ui| {
        let mut auto = halo.color.is_none();
        if ui.checkbox(&mut auto, tl!("Automatic")).on_hover_text(tl!("White behind dark text, dark behind light.")).changed() {
            update(app, json!({"haloColor": if auto { String::new() } else { shown.hex() }}));
        }
        if !auto {
            let (r, picked) = crate::widgets::rgba_button(ui, shown);
            if let Some(picked) = picked {
                crate::widgets::one_step_per_press(app, &r);
                update(app, json!({"haloColor": picked.hex()}));
            }
        }
    });
    ui.end_row();
    let input_label = ui.label(tl!("Halo width"));
    let mut width = halo.width;
    let drag = crate::widgets::Dragged::lend(ui, id.with("halo_width"), &mut width);
    let r = ui
        .add(egui::DragValue::new(&mut width).update_while_editing(false).range(HALO_WIDTH).speed(0.05).suffix(Unit::TextPt.suffix()))
        .labelled_by(input_label.id);
    if drag.settled(ui, &r, &mut width) && (width - halo.width).abs() > 1e-6 {
        update(app, json!({"haloWidth": width}));
    }
    ui.end_row();
}

/// A grid's Font row, its Fallback row for a named family, and the note when the family isn't drawn
/// as asked. Whether the choice changed.
pub(crate) fn font_rows(ui: &mut Ui, id: egui::Id, fam: &mut FontFamily, name: &mut Option<String>, named_fonts: bool) -> bool {
    let mut changed = false;
    // The installed families (#762) once indexed, on a thread of their own; until then the
    // two generic ones.
    let installed = if named_fonts { families::installed_now() } else { None };
    if named_fonts && installed.is_none() {
        families::warm_up();
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
    }
    let missing = name.as_deref().is_some_and(|n| installed.is_some() && families::find_ready(n).is_none());
    let shown = match name.as_deref() {
        Some(n) if missing => crate::i18n::fmt("{name} (not installed)", &[("name", n)]),
        Some(n) => n.to_string(),
        None => tl!(fam.label()).to_string(),
    };
    let input_label = ui.label(tl!("Font"));
    let search_id = id.with("font_search");
    let list = egui::ComboBox::from_id_salt(id.with("font"))
        .selected_text(shown)
        // A long family's name is cut with an ellipsis rather than widen a narrow pane.
        .truncate()
        .height(320.0)
        .close_behavior(crate::labelpane::SEARCHED_LIST_CLOSES)
        .show_ui(ui, |ui| {
            // Sans-serif and Serif first, then the installed families, found by typing.
            let search =
                if installed.is_some() { crate::labelpane::list_search(ui, search_id, tl!("Search fonts")) } else { String::new() };
            for v in FontFamily::ALL {
                if ui.selectable_label(name.is_none() && *fam == v, tl!(v.label())).clicked() {
                    if name.is_some() || *fam != v {
                        (*fam, *name) = (v, None);
                        changed = true;
                    }
                    crate::labelpane::end_search(ui, search_id);
                }
            }
            let Some(installed) = installed else { return };
            ui.separator();
            // A family named as a generic one ("Serif") is the generic one: not listed again.
            let mut matching = installed.iter().filter(|f| {
                f.listed && FontFamily::from_name(&f.name).is_none() && (search.is_empty() || f.name.to_lowercase().contains(&search))
            });
            for v in matching.by_ref().take(MAX_FONTS_SHOWN) {
                let on = name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(&v.name));
                if ui.selectable_label(on, &v.name).clicked() {
                    if !on {
                        // Its fallback, from its class, as `layout.update` gives it.
                        (*fam, *name) = (if v.serif { FontFamily::Serif } else { FontFamily::Sans }, Some(v.name.clone()));
                        changed = true;
                    }
                    crate::labelpane::end_search(ui, search_id);
                }
            }
            let more = matching.count();
            if more > 0 {
                ui.weak(crate::i18n::fmt("{count} more: type part of a name", &[("count", &more.to_string())]));
            }
        })
        .response
        .labelled_by(input_label.id);
    // Named for assistive technology, as its label sits in the other column.
    list.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, tl!("Font")));
    ui.end_row();
    // A named family is drawn in its fallback where it isn't installed (a project from
    // another computer): which one, chosen here.
    if name.is_some() {
        let input_label = ui.label(tl!("Fallback"));
        let list = egui::ComboBox::from_id_salt(id.with("fallback"))
            .selected_text(tl!(fam.label()))
            .show_ui(ui, |ui| {
                for v in FontFamily::ALL {
                    if ui.selectable_label(*fam == v, tl!(v.label())).clicked() && *fam != v {
                        *fam = v;
                        changed = true;
                    }
                }
            })
            .response
            .labelled_by(input_label.id)
            .on_hover_text(tl!("Where the font isn't installed, the text is drawn in this family"));
        list.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, tl!("Fallback")));
        ui.end_row();
    }
    // A text not drawn as asked says so here, so the page never differs from what was
    // asked unsaid: a family this computer hasn't, or a serif where none is installed.
    let serif_drawn = *fam == FontFamily::Serif && rustgis_engine::render::fonts::serif_available();
    let note = if missing {
        Some(if serif_drawn {
            tl!("This font isn't installed here, so the text is drawn in the serif")
        } else {
            tl!("This font isn't installed here, so the text is drawn in the sans-serif")
        })
    } else if name.is_none() && *fam == FontFamily::Serif && !serif_drawn {
        Some(tl!("No serif font is installed, so this text is drawn in the sans-serif"))
    } else {
        None
    };
    if let Some(note) = note {
        ui.label("");
        ui.add(egui::Label::new(egui::RichText::new(note).weak().small()).wrap());
        ui.end_row();
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    #[derive(Default)]
    struct Form {
        text: String,
        size: f64,
        color: [u8; 4],
        bold: bool,
        italic: bool,
        align: TextAlign,
        justify: bool,
        letter_spacing: f64,
        /// Whether the style (colour, boldness, italic, alignment, letter spacing) is offered.
        styled: bool,
        wrap: bool,
        /// Whether wrapping is offered, as a layout text's form offers it.
        wraps: bool,
        markup: bool,
        literal: bool,
        valign: TextVAlign,
        line_spacing: f64,
        case: TextCase,
        /// Whether the vertical alignment, line spacing and case are offered, as a layout text's
        /// form offers them.
        blocks: bool,
        /// The layers whose figures the text can show.
        layers: Vec<StatLayer>,
        settled: Vec<&'static str>,
    }

    fn harness(form: Form) -> egui_kittest::Harness<'static, Form> {
        egui_kittest::Harness::builder().build_ui_state(
            |ui, f: &mut Form| {
                // The numbers are lent saved and kept only once settled, as the pane's callers do.
                let (mut size, mut spacing, mut lines) = (f.size, f.letter_spacing, f.line_spacing);
                let mut color = Rgba(f.color);
                let s = show(
                    ui,
                    "form",
                    &[rustgis_engine::map::graphics::TOKENS, rustgis_engine::map::layout::PAGE_TOKENS],
                    || f.layers.clone(),
                    Fields {
                        text: &mut f.text,
                        size: &mut size,
                        color: f.styled.then_some(&mut color),
                        bold: f.styled.then_some(&mut f.bold),
                        italic: f.styled.then_some(&mut f.italic),
                        align: f.styled.then_some(&mut f.align),
                        polygon: false,
                        justify: f.wraps.then_some(&mut f.justify),
                        wrap: f.wraps.then_some(&mut f.wrap),
                        markup: f.wraps.then_some(&mut f.markup),
                        literal: f.wraps.then_some(&mut f.literal),
                        warning: None,
                        valign: f.blocks.then_some(&mut f.valign),
                        line_spacing: f.blocks.then_some(&mut lines),
                        case: f.blocks.then_some(&mut f.case),
                        letter_spacing: f.styled.then_some(&mut spacing),
                        font: None,
                        font_name: None,
                        named_fonts: false,
                        select: false,
                    },
                );
                for (on, what) in [
                    (s.text, "text"),
                    (s.size, "size"),
                    (s.color.is_some(), "color"),
                    (s.bold, "bold"),
                    (s.markup, "markup"),
                    (s.literal, "literal"),
                    (s.italic, "italic"),
                    (s.align, "align"),
                    (s.wrap, "wrap"),
                    (s.valign, "valign"),
                    (s.line_spacing, "lineSpacing"),
                    (s.case, "case"),
                    (s.letter_spacing, "letterSpacing"),
                ] {
                    if on {
                        f.settled.push(what);
                    }
                }
                if s.size {
                    f.size = size;
                }
                if s.letter_spacing {
                    f.letter_spacing = spacing;
                }
                if s.line_spacing {
                    f.line_spacing = lines;
                }
                f.color = color.0;
            },
            form,
        )
    }

    /// Every token listed is in the Dynamic Text menu, said in words; picking one adds it to the
    /// text, which is then settled.
    #[test]
    fn dynamic_text_is_added_from_every_list() {
        let mut h = harness(Form { text: "Page ".into(), size: 12.0, ..Form::default() });
        h.run();
        for (item, text) in [
            ("Page number  {page}", "Page {page}"),
            ("Map scale  {scale}", "Page {page}{scale}"),
            ("Time window start  {timeStart}", "Page {page}{scale}{timeStart}"),
            ("Time window end  {timeEnd}", "Page {page}{scale}{timeStart}{timeEnd}"),
            ("Time window extent  {timeExtent}", "Page {page}{scale}{timeStart}{timeEnd}{timeExtent}"),
        ] {
            h.get_by_label("Insert Dynamic Text").click();
            h.run();
            h.get_by_label(item).click();
            h.run();
            assert_eq!(h.state().text, text);
        }
        assert_eq!(h.state().settled, ["text", "text", "text", "text", "text"]);
        assert!(h.query_by_label("Page number  {page}").is_none(), "the menu closes");
    }

    /// The layers offered are those of the first frame's map, with their numeric fields; a raster
    /// layer, a graphics layer and a name a token can't hold are left out (#3036).
    #[test]
    fn the_layers_offered_are_the_first_frames_with_their_numeric_fields() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType};
        use rustgis_engine::map::{
            Map,
            layout::{ElementKind, Layout},
        };
        let layer = |name: &str, fields: Vec<(&str, FieldType)>| {
            Dataset::new(name, GeometryType::None, fields.into_iter().map(|(n, t)| Field::new(n, t)).collect())
        };
        let mut map = Map::new("Main");
        // A token reads the first layer of a name, case aside, so one under it is not offered
        // (a layer is added above the others).
        map.add_dataset(layer("Under", vec![("other", FieldType::Double)]));
        map.add_dataset(layer(
            "Cities",
            vec![
                ("pop", FieldType::Double),
                ("name", FieldType::Text),
                ("a:b", FieldType::Double),
                // A token reads the first field of a name, case aside: neither of these is offered.
                ("Pop", FieldType::Double),
                ("Name", FieldType::Double),
            ],
        ));
        map.add_dataset(layer("Bad {name}", vec![("x", FieldType::Double)]));
        map.layers.iter_mut().find(|l| l.name == "Under").unwrap_or_else(|| panic!("a layer")).name = "cities".into();
        let mut other = Map::new("Other");
        other.add_dataset(layer("Rivers", vec![("km", FieldType::Double)]));
        let mut layout = Layout::new("L", 100.0, 100.0);
        assert_eq!(StatLayer::of(&layout, &[map.clone(), other.clone()]), Vec::new(), "no frame, no layers");
        let frame = |m: &str| -> ElementKind {
            serde_json::from_value(serde_json::json!({"MapFrame": {"map": m, "center": {"x": 0, "y": 0}, "scale": 1000000}}))
                .unwrap_or_else(|e| panic!("{e}"))
        };
        layout.add("Frame", (0.0, 0.0, 50.0, 50.0), frame("main"));
        assert_eq!(
            StatLayer::of(&layout, &[map.clone(), other.clone()]),
            [StatLayer { name: "Cities".into(), fields: vec!["pop".into()] }]
        );
        assert_eq!(StatLayer::of_map(&map), StatLayer::of(&layout, std::slice::from_ref(&map)), "a map's own");
        let mut second = Layout::new("L2", 100.0, 100.0);
        second.add("Frame", (0.0, 0.0, 50.0, 50.0), frame("Other"));
        assert_eq!(StatLayer::of(&second, &[map, other]), [StatLayer { name: "Rivers".into(), fields: vec!["km".into()] }]);
    }

    /// A layer statistic is added from a submenu per layer, a count and the four figures of each
    /// numeric field (#3036); a text with no layers to read has no such section.
    #[test]
    fn a_layer_statistic_is_added_from_its_layers_submenu() {
        let cities = StatLayer { name: "Cities".into(), fields: vec!["pop".into(), "area".into()] };
        let mut h = harness(Form { text: "".into(), size: 12.0, layers: vec![cities], ..Form::default() });
        h.run();
        for (path, text) in [
            (&["Cities", "Count  {count:Cities}"][..], "{count:Cities}"),
            (&["Cities", "pop", "Sum  {sum:Cities:pop}"][..], "{count:Cities}{sum:Cities:pop}"),
            (&["Cities", "area", "Greatest  {max:Cities:area}"][..], "{count:Cities}{sum:Cities:pop}{max:Cities:area}"),
        ] {
            h.get_by_label("Insert Dynamic Text").click();
            h.run();
            h.get_by_label("Layer statistic").click();
            h.run();
            for step in path {
                h.get_by_label(step).click();
                h.run();
            }
            assert_eq!(h.state().text, text);
        }
        assert_eq!(h.state().settled, ["text", "text", "text"]);
        assert!(h.query_by_label("Layer statistic").is_none(), "the menu closes");
        let mut none = harness(Form { text: "T".into(), size: 12.0, ..Form::default() });
        none.run();
        none.get_by_label("Insert Dynamic Text").click();
        none.run();
        assert!(none.query_by_label("Layer statistic").is_none(), "no layers, no section");
    }

    /// Colour and boldness show only where the text has them; the size stays in the one range
    /// text is drawn at.
    #[test]
    fn colour_and_bold_show_only_when_lent() {
        let mut h = harness(Form { text: "T".into(), size: 12.0, ..Form::default() });
        h.run();
        assert!(h.query_by_label("Color").is_none() && h.query_by_label("Bold").is_none());
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, ..Form::default() });
        h.run();
        h.get_by_role_and_label(Role::CheckBox, "Bold").click();
        h.run();
        assert!(h.state().bold);
        assert_eq!(h.state().settled, ["bold"]);
    }

    /// "Wrap to the box" shows only where the text can wrap (a layout's, #2346), not on a text
    /// graphic; ticking it is settled at once.
    #[test]
    fn wrap_shows_only_when_lent_and_is_settled() {
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, ..Form::default() });
        h.run();
        assert!(h.query_by_label("Wrap to the box").is_none(), "a text graphic doesn't wrap");
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, wraps: true, ..Form::default() });
        h.run();
        h.get_by_role_and_label(Role::CheckBox, "Wrap to the box").click();
        h.run();
        assert!(h.state().wrap);
        assert_eq!(h.state().settled, ["wrap"]);
        h.get_by_role_and_label(Role::CheckBox, "Wrap to the box").click();
        h.run();
        assert!(!h.state().wrap);
        assert_eq!(h.state().settled, ["wrap", "wrap"]);
    }

    /// Italic, alignment and letter spacing show only where the text has them, under the same
    /// names for a layout's text and a text graphic (#535); a change is settled.
    #[test]
    fn italic_alignment_and_spacing_show_only_when_lent() {
        let mut h = harness(Form { text: "T".into(), size: 12.0, ..Form::default() });
        h.run();
        for name in ["Italic", "Alignment", "Letter spacing"] {
            assert!(h.query_by_label(name).is_none(), "{name} offered unlent");
        }
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, ..Form::default() });
        h.run();
        assert!(h.query_by_label("Alignment").is_some());
        assert!(h.query_by_role_and_label(Role::SpinButton, "Letter spacing").is_some());
        h.get_by_role_and_label(Role::CheckBox, "Italic").click();
        h.run();
        assert!(h.state().italic);
        assert_eq!(h.state().settled, ["italic"]);
    }

    /// A layout text's Vertical alignment, Line spacing and Case show only where they are lent (not
    /// on a text graphic); picking another item settles it, picking the current one doesn't.
    #[test]
    fn block_rows_show_only_when_lent_and_are_settled() {
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, line_spacing: 1.0, ..Form::default() });
        h.run();
        for name in ["Vertical alignment", "Line spacing", "Case"] {
            assert!(h.query_by_label(name).is_none(), "{name} offered unlent");
        }
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, blocks: true, line_spacing: 1.0, ..Form::default() });
        h.run();
        h.get_by_role_and_label(Role::ComboBox, "Vertical alignment").click();
        h.run();
        h.get_by_label("Top").click();
        h.run();
        assert!(h.state().settled.is_empty(), "the current item settles nothing");
        h.get_by_role_and_label(Role::ComboBox, "Vertical alignment").click();
        h.run();
        h.get_by_label("Bottom").click();
        h.run();
        h.get_by_role_and_label(Role::ComboBox, "Case").click();
        h.run();
        h.get_by_label("Upper case").click();
        h.run();
        assert_eq!((h.state().valign, h.state().case), (TextVAlign::Bottom, TextCase::Upper));
        assert_eq!(h.state().settled, ["valign", "case"]);
        assert!(h.query_by_role_and_label(Role::SpinButton, "Line spacing").is_some());
    }

    /// A layout text's Alignment offers Justify (#5198), which a text graphic's doesn't: picked, it
    /// sets the text justified and aligned left and settles the alignment; another alignment
    /// picked then clears it.
    #[test]
    fn justify_is_offered_where_lent_and_cleared_by_another_alignment() {
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, line_spacing: 1.0, ..Form::default() });
        h.run();
        h.get_by_role_and_label(Role::ComboBox, "Alignment").click();
        h.run();
        assert!(h.query_by_label("Justify").is_none(), "a text graphic isn't justified");
        let mut h = harness(Form {
            text: "T".into(),
            size: 12.0,
            styled: true,
            wraps: true,
            align: TextAlign::Center,
            line_spacing: 1.0,
            ..Form::default()
        });
        h.run();
        h.get_by_role_and_label(Role::ComboBox, "Alignment").click();
        h.run();
        h.get_by_label("Justify").click();
        h.run();
        assert_eq!((h.state().align, h.state().justify), (TextAlign::Left, true));
        assert_eq!(h.state().settled, ["align"]);
        h.get_by_role_and_label(Role::ComboBox, "Alignment").click();
        h.run();
        h.get_by_label("Left").click();
        h.run();
        assert_eq!((h.state().align, h.state().justify), (TextAlign::Left, false));
        assert_eq!(h.state().settled, ["align", "align"]);
    }

    #[test]
    fn marks_are_offered_to_a_layout_text() {
        let form = |wraps| Form { text: "**T**".into(), size: 12.0, styled: true, wraps, line_spacing: 1.0, ..Form::default() };
        let mut h = harness(form(false));
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, "Read marks").is_none(), "a text graphic has none");
        let mut h = harness(form(true));
        h.run();
        h.get_by_role_and_label(Role::CheckBox, "Read marks").click();
        h.run();
        assert!(h.state().markup);
        assert_eq!(h.state().settled, ["markup"]);
    }

    #[test]
    fn dynamic_text_is_filled_in_unless_turned_off() {
        let form = |wraps| Form { text: "{date}".into(), size: 12.0, styled: true, wraps, line_spacing: 1.0, ..Form::default() };
        let mut h = harness(form(false));
        h.run();
        assert!(h.query_by_role_and_label(Role::CheckBox, "Fill in dynamic text").is_none(), "a text graphic has none");
        let mut h = harness(form(true));
        h.run();
        for literal in [true, false] {
            h.get_by_role_and_label(Role::CheckBox, "Fill in dynamic text").click();
            h.run();
            assert_eq!(h.state().literal, literal);
        }
        assert_eq!(h.state().settled, ["literal", "literal"]);
    }

    /// A number dragged and let go keeps the dragged value, though the caller lends the saved one
    /// each frame and egui forgets the dragged one on release (it used to end where it started).
    #[test]
    fn a_dragged_number_is_kept_when_let_go() {
        let mut h = harness(Form { text: "T".into(), size: 12.0, styled: true, blocks: true, line_spacing: 1.0, ..Form::default() });
        h.run();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for (name, what) in [("Letter spacing", "letterSpacing"), ("Line spacing", "lineSpacing"), ("Size", "size")] {
            let at = h.get_by_role_and_label(Role::SpinButton, name).rect().center();
            h.event(egui::Event::PointerMoved(at));
            h.step();
            h.event(button(at, true));
            h.step();
            // Dragged right over several frames, then let go without moving.
            for i in 1..=4 {
                h.event(egui::Event::PointerMoved(at + vec2(10.0 * i as f32, 0.0)));
                h.step();
            }
            h.event(button(at + vec2(40.0, 0.0), false));
            h.step();
            h.run();
            assert_eq!(h.state().settled.iter().filter(|s| **s == what).count(), 1, "{name}: settled {:?}", h.state().settled);
        }
        let (spacing, lines, size) = (h.state().letter_spacing, h.state().line_spacing, h.state().size);
        assert!(spacing > 1.0 && lines > 1.1 && size > 14.0, "kept: spacing {spacing}, line spacing {lines}, size {size}");
    }
}
