//! Sketch a new text or edit a single element's outline. Only the gesture
//! lives here. The normal text form and commands own the entire paragraph.
use super::*;
use rustgis_engine::map::layout::{Element, FlowPolygon, MIN_ELEMENT_MM};
use std::borrow::Cow;
type Point = (f64, f64);

pub(super) struct Draft {
    page: u64,
    target: Option<(u32, Boundary)>,
    points: Vec<Point>,
    dragging: Option<usize>,
    current: usize,
}

fn copied(e: &Element) -> Option<Vec<Point>> {
    let points = match &e.kind {
        ElementKind::MapFrame { shape: FrameShape::Polygon(p), .. } if p.len() <= FlowPolygon::MAX + 1 => {
            FlowPolygon::new(p.clone()).ok()?
        }
        _ => e.kind.flow_polygon()?.clone(),
    };
    Some(points.points().iter().map(|&(u, v)| (e.x + u * e.w, e.y + v * e.h)).collect())
}

#[derive(Clone)]
struct Boundary {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    ring: FlowPolygon,
}

impl Boundary {
    fn original(e: &Element) -> Option<Self> {
        Some(Self { x: e.x, y: e.y, w: e.w, h: e.h, ring: e.kind.flow_polygon()?.clone() })
    }

    fn unchanged(&self, e: &Element) -> bool {
        (self.x, self.y, self.w, self.h) == (e.x, e.y, e.w, e.h) && e.kind.flow_polygon() == Some(&self.ring)
    }
}

impl Draft {
    fn edit(&mut self, e: &Element) {
        self.target = Boundary::original(e).map(|b| (e.id, b));
        self.points = copied(e).unwrap_or_default();
    }

    fn target_id(&self) -> Option<u32> {
        self.target.as_ref().map(|(id, _)| *id)
    }

    pub(super) fn new(page: u64) -> Self {
        Self { page, target: None, points: Vec::new(), dragging: None, current: 0 }
    }
    fn boundary(&self) -> Option<Boundary> {
        let &(mut x, mut y) = self.points.first()?;
        let (mut right, mut bottom) = (x, y);
        for &(u, v) in &self.points {
            x = x.min(u);
            y = y.min(v);
            right = right.max(u);
            bottom = bottom.max(v);
        }
        // A command-supplied ring can be inset. Keep the saved box (and
        // rotation centre) until a vertex actually leaves it.
        let (w, h) = if let Some((_, old)) = &self.target
            && x >= old.x
            && y >= old.y
            && right <= old.x + old.w
            && bottom <= old.y + old.h
        {
            let original = old.ring.points().iter().map(|&(u, v)| (old.x + u * old.w, old.y + v * old.h));
            if original.eq(self.points.iter().copied()) {
                return Some(old.clone());
            }
            (x, y) = (old.x, old.y);
            (old.w, old.h)
        } else {
            (right - x, bottom - y)
        };
        if w < MIN_ELEMENT_MM || h < MIN_ELEMENT_MM {
            return None;
        }
        // Subtracting the origin can put an edge a fraction past 1.
        let ring = FlowPolygon::new(self.points.iter().map(|&(u, v)| (((u - x) / w).clamp(0., 1.), ((v - y) / h).clamp(0., 1.))).collect())
            .ok()?;
        Some(Boundary { x, y, w, h, ring })
    }
}

fn commit(app: &mut RustGisApp, li: usize, id: Option<u32>, b: Boundary) {
    // A command can replace the geometry after the frame took its snapshot.
    if id.is_some()
        && (app.layout.flow.as_ref().and_then(Draft::target_id) != id
            || !app.session.project.layouts.get(li).is_some_and(|l| active(&app.layout, l)))
    {
        app.layout.cancel_tool();
        return;
    }
    if let Some(id) = id
        && app.session.project.layouts.get(li).and_then(|l| l.element(id)).is_some_and(|e| b.unchanged(e))
    {
        app.layout.cancel_tool();
        return;
    }
    let mut p = json!({"layout":li,"flowPolygon":b.ring,"x":b.x,"y":b.y,"w":b.w,"h":b.h});
    let result = if let Some(id) = id {
        p["element"] = json!(id);
        app.run("layout.update", p).map(|_| Some(id))
    } else {
        p["kind"] = json!("text");
        p["text"] = json!("");
        p["literal"] = json!(true);
        p["size"] = json!(12);
        app.run("layout.addElement", p).map(|v| v["element"].as_u64().map(|id| id as u32))
    };
    if let Ok(selected) = result {
        app.layout.selected = selected;
        app.layout.cancel_tool();
        app.layout.redraw();
    }
}

fn editable(e: &Element) -> bool {
    !e.locked && e.rotation() == 0. && e.anchor.is_none() && e.kind.flow_polygon().is_some()
}

pub(super) fn active(view: &LayoutView, l: &Layout) -> bool {
    view.flow.as_ref().is_some_and(|d| {
        d.page == l.instance_id()
            && d.target.as_ref().is_none_or(|(id, original)| {
                view.selected == Some(*id) && l.element(*id).is_some_and(|e| editable(e) && original.unchanged(e))
            })
    })
}

/// Only the pending text and boundary cross the desktop worker queue.
/// Apply them to the page used for drawing, leaving command checks on the saved page.
pub(super) struct Preview {
    id: u32,
    text: Option<String>,
    boundary: Option<Boundary>,
}

pub(super) fn preview(view: &LayoutView, li: usize, l: &Layout) -> Option<Box<Preview>> {
    let id = view.selected?;
    let e = l.element(id)?;
    let ElementKind::Text { text, flow_polygon: Some(_), .. } = &e.kind else { return None };
    let text = view
        .typing
        .get(&(li, id, format::Field::Own("text")))
        .filter(|buf| {
            buf.len() <= 4 * rustgis_engine::map::layout::MAX_TEXT_CHARS
                && *buf != text
                && buf.chars().count() <= rustgis_engine::map::layout::MAX_TEXT_CHARS
        })
        .cloned();
    let boundary = view.flow.as_ref().filter(|d| d.target_id() == Some(id) && active(view, l)).and_then(Draft::boundary);
    (text.is_some() || boundary.is_some()).then(|| Box::new(Preview { id, text, boundary }))
}

pub(super) fn apply(page: &mut Cow<'_, Layout>, preview: Option<Box<Preview>>) {
    let Some(edit) = preview else { return };
    let Some(e) = page.to_mut().element_mut(edit.id) else { return };
    if let ElementKind::Text { text, flow_polygon, .. } = &mut e.kind {
        if let Some(buf) = edit.text {
            *text = buf;
        }
        if let Some(b) = edit.boundary {
            (e.x, e.y, e.w, e.h) = (b.x, b.y, b.w, b.h);
            *flow_polygon = Some(b.ring);
        }
    }
}

pub(super) fn controls(app: &mut RustGisApp, ui: &mut Ui, li: usize, l: &Layout) -> bool {
    if !active(&app.layout, l) {
        if app.layout.drawing_text() {
            app.layout.cancel_tool();
        }
        let selected = app.layout.selected.and_then(|id| l.element(id));
        let mut d = Draft::new(l.instance_id());
        if let Some(e) = selected.filter(|e| e.kind.flow_polygon().is_some()) {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(editable(e), egui::Button::new(tl!("Edit vertices")))
                    .on_disabled_hover_text(tl!("Unlock, unanchor and reset rotation to edit corners."))
                    .clicked()
                {
                    d.edit(e);
                }
                if ui
                    .add_enabled(!e.locked, egui::Button::new(tl!("Use rectangle")))
                    .on_hover_text(tl!("Keep the text and remove its polygon boundary"))
                    .clicked()
                {
                    let _ = app.run("layout.update", json!({"layout":li,"element":e.id,"flowPolygon":null}));
                }
            });
            ui.separator();
            if d.target.is_none() {
                return false;
            }
        } else {
            if let Some(e) = selected.filter(|e| matches!(e.kind, ElementKind::MapFrame { shape: FrameShape::Polygon(_), .. })) {
                let points = copied(e);
                if ui
                    .add_enabled(points.is_some(), egui::Button::new(tl!("Copy outline to new text")))
                    .on_hover_text(tl!("Leave the map frame in place"))
                    .on_disabled_hover_text(tl!("Use a simple polygon with up to 128 vertices."))
                    .clicked()
                {
                    d.points = points.unwrap_or_default();
                    if let Some(b) = d.boundary() {
                        commit(app, li, None, b);
                    }
                    return true;
                }
            }
            let draw = ui.button(tl!("Draw polygon text")).on_hover_text(tl!("Click the corners of a new paragraph on the page")).clicked();
            ui.separator();
            if !draw {
                return false;
            }
            let _ = app.run("ui.layoutPolygonText", json!({}));
            return true;
        }
        app.layout.cancel_tool();
        app.layout.flow = Some(d);
    }
    let Some(d) = &mut app.layout.flow else { return false };
    let drawing = d.target.is_none();
    ui.strong(tl!("Paragraph boundary"));
    ui.label(if drawing {
        tl!("Click corners on the page. Double-click or press Enter to finish.")
    } else {
        tl!("Drag a corner or choose a vertex and adjust its position.")
    });
    ui.add_space(5.);
    let mut changed = false;
    if drawing && d.points.len() < FlowPolygon::MAX && ui.button(tl!("Add vertex at page center")).clicked() {
        d.current = d.points.len();
        d.points.push((l.width / 2., l.height / 2.));
    }
    if !drawing
        && d.points.len() < FlowPolygon::MAX
        && ui.button(tl!("Insert next vertex")).clicked()
        && let Some((&a, &b)) = d.points.get(d.current).zip(d.points.get(d.current + 1).or(d.points.first()))
    {
        d.current += 1;
        d.points.insert(d.current, ((a.0 + b.0) / 2., (a.1 + b.1) / 2.));
        changed = true;
    }
    if !d.points.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Previous")).clicked() {
                d.current = d.current.checked_sub(1).unwrap_or(d.points.len() - 1);
            }
            ui.label(crate::i18n::fmt("Vertex {i} of {n}", &[("i", &(d.current + 1).to_string()), ("n", &d.points.len().to_string())]));
            if ui.button(tl!("Next")).clicked() {
                d.current = (d.current + 1) % d.points.len();
            }
        });
        if let Some(p) = d.points.get_mut(d.current) {
            ui.horizontal_wrapped(|ui| {
                for (name, v, max) in [(tl!("X (mm)"), &mut p.0, l.width), (tl!("Y (mm)"), &mut p.1, l.height)] {
                    let label = ui.label(name);
                    let before = *v;
                    let response =
                        ui.add(egui::DragValue::new(v).speed(0.25).range(0.0..=max).clamp_existing_to_range(false)).labelled_by(label.id);
                    if crate::widgets::escaped(&response) {
                        *v = before;
                    } else {
                        changed |= response.changed();
                    }
                }
            });
            if (drawing || d.points.len() > 3) && ui.button(tl!("Remove vertex")).clicked() {
                d.points.remove(d.current);
                d.current = d.current.saturating_sub(1);
                changed = true;
            }
        }
    }
    if d.points.len() == FlowPolygon::MAX {
        ui.label(tl!("128 vertices reached."));
    }
    let b = d.boundary();
    if d.points.len() >= 3 && b.is_none() {
        ui.label(tl!("Separate the corners and avoid crossing edges."));
    }
    if let Some(id) = d.target_id()
        && let Some((page, losses)) = &app.layout.text_losses
        && *page == li
        && let Some(warning) = losses.iter().find(|l| l.id == id).and_then(format::lines_left_out_label)
    {
        ui.add(egui::Label::new(egui::RichText::new(warning).color(ui.visuals().warn_fg_color)).wrap());
    }
    ui.separator();
    let mut finish = false;
    let mut cancel = false;
    ui.horizontal_wrapped(|ui| {
        finish |=
            ui.add_enabled(b.is_some(), egui::Button::new(if drawing { tl!("Finish boundary") } else { tl!("Apply changes") })).clicked();
        cancel |= ui.button(tl!("Cancel")).clicked();
    });
    let target = d.target_id();
    if cancel {
        app.layout.cancel_tool();
    } else if finish && let Some(b) = b {
        commit(app, li, target, b);
    } else if changed {
        app.layout.redraw();
    }
    true
}
pub(super) fn interact_boundary(app: &mut RustGisApp, li: usize, l: &Layout, resp: &egui::Response, page: Rect, s: f32) -> bool {
    let view = &mut app.layout;
    if !active(view, l) {
        return false;
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, tl!("Polygon text boundary")));
    let Some(d) = &mut view.flow else { return false };
    // The page owns these gestures even when Format is closed. A number field
    // may already have given up focus while handling Enter or Escape this pass.
    let ctx = &resp.ctx;
    let keys = !ctx.egui_wants_keyboard_input()
        && crate::widgets::focused_at_pass_start(ctx).is_none()
        && crate::widgets::escaped_this_pass(ctx).is_none();
    if keys && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        view.cancel_tool();
        return true;
    }
    if (d.target.is_none() && resp.double_clicked()) || (keys && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)))
    {
        if let Some(b) = d.boundary() {
            let target = d.target_id();
            commit(app, li, target, b);
        }
        return true;
    }
    let mut changed = false;
    if d.target.is_none() {
        if resp.clicked()
            && d.points.len() < FlowPolygon::MAX
            && let Some(p) = resp.interact_pointer_pos().filter(|p| page.contains(*p))
        {
            d.current = d.points.len();
            d.points.push(to_mm(page, s, p));
            changed = true;
        }
    } else {
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
            && let Some(i) = d.points.iter().position(|&q| to_screen(page, s, q).distance(p) < 10.)
        {
            d.current = i;
        }
        if resp.drag_started()
            && let Some(o) = resp.ctx.input(|i| i.pointer.press_origin())
        {
            d.dragging = d.points.iter().position(|&p| to_screen(page, s, p).distance(o) < 10.);
        }
        if let Some(pt) = d.dragging.and_then(|i| d.points.get_mut(i))
            && let Some(p) = resp.interact_pointer_pos()
        {
            let q = to_mm(page, s, page.clamp(p));
            let q = (q.0.clamp(0., l.width), q.1.clamp(0., l.height));
            if *pt != q {
                *pt = q;
                changed = true;
            }
        }
        if resp.drag_stopped() {
            d.dragging = None;
        }
    }
    if changed {
        if let Some(i) = d.dragging {
            d.current = i;
        }
        view.redraw();
        resp.ctx.request_repaint();
    }
    true
}

pub(super) fn paint(view: &LayoutView, l: &Layout, painter: &egui::Painter, page: Rect, s: f32) {
    if active(view, l)
        && let Some(d) = &view.flow
    {
        let points: Vec<_> = d.points.iter().map(|&p| to_screen(page, s, p)).collect();
        let stroke = Stroke::new(1.5, GUIDE_COLOR);
        for (i, &p) in points.iter().enumerate() {
            painter.circle(p, 5., if i == d.current { GUIDE_COLOR } else { Color32::WHITE }, stroke);
        }
        if points.len() > 1 {
            painter.add(if d.target.is_none() { egui::Shape::line(points, stroke) } else { egui::Shape::closed_line(points, stroke) });
        }
    }
}

#[cfg(test)]
mod tests;
