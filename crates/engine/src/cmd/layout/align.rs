//! Aligning and distributing elements on the page (#6545).

use std::collections::BTreeSet;

use super::*;

/// `elements`: element ids or names, each counted once.
fn chosen(l: &Layout, p: &Value) -> Result<Vec<u32>, String> {
    let list = p.get("elements").and_then(Value::as_array).ok_or("elements is required: a list of element ids or names")?;
    // Each name costs a look at every element, so a list longer than the layout is hostile, not a selection.
    if list.len() > l.elements.len() {
        return Err(format!("elements lists {} entries, more than the layout's {} elements", list.len(), l.elements.len()));
    }
    if list.is_empty() {
        return Err("elements is empty: give the elements to work on".into());
    }
    let mut ids = BTreeSet::new();
    for v in list {
        let id = match v {
            Value::String(name) => element_named(l, name)?,
            v => v.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or("elements holds ids or names")?,
        };
        if l.element(id).is_none() {
            return Err(format!("no element {id}"));
        }
        ids.insert(id);
    }
    Ok(ids.into_iter().collect())
}

/// Why a command doesn't move an element, and whether it still marks the edge the others line up with.
struct Pin {
    why: &'static str,
    marks: bool,
}

/// Why a command leaves the element where it is, if it does, and whether it still marks the edge
/// the others line up with: only a locked element does. One that goes with its frame or is drawn
/// where its frame's map shows a place isn't where its own box says.
fn pinned(l: &Layout, id: u32) -> Option<Pin> {
    let e = l.element(id)?;
    if matches!(&e.kind, ElementKind::Profile(p) if !l.is_free_profile(p)) {
        Some(Pin { why: "it is placed by its frame and goes with it", marks: false })
    } else if e.anchor.is_some() {
        Some(Pin { why: "it is drawn where its frame's map shows a place", marks: false })
    } else if e.locked {
        Some(Pin { why: "it is locked", marks: true })
    } else {
        None
    }
}

/// A text option: `None` when left out or null, an error when it isn't text.
fn text_option<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(format!("{key} is text")),
    }
}

/// The turned box of an element as (x, y, w, h), or its place along an axis: (start, size).
fn along(l: &Layout, id: u32, vertical: bool) -> (f64, f64) {
    let (x, y, w, h) = l.element(id).map_or((0.0, 0.0, 0.0, 0.0), |e| e.bounds());
    if vertical { (y, h) } else { (x, w) }
}

// On the UI thread with no Cancel check: the move grows with the layout's element count (each name costs one scan of
// them; saving and loading keep 500). The texts it moves are then measured as `layout.update` measures the one it
// moves, which reads a layer only for a text that prints a figure of it.
/// Moves each element by its (id, shift) along the axis, puts profiles back beside their frames,
/// and says the elements left out and the ones that now run off the page. Nothing moved is no step
/// to undo.
fn apply(s: &mut Session, li: usize, command: &str, vertical: bool, shifts: &[(u32, f64)], kept: &[(u32, &'static str)]) -> CmdResult {
    let maps = &s.project.maps;
    let l = s.project.layouts.get_mut(li).ok_or("open a layout first")?;
    let before: Vec<(f64, f64, f64, f64)> = l.elements.iter().map(|e| (e.x, e.y, e.w, e.h)).collect();
    let off_before = rustgis_render::layout::elements_off_page_placed(l, maps);
    // A shift that isn't a number is applied too, so the check below refuses it, and one under 1e-9 is nothing.
    let applied = |by: f64| by.is_nan() || by.abs() > 1e-9;
    for &(id, by) in shifts.iter().filter(|(_, by)| applied(*by)) {
        if let Some(e) = l.element_mut(id) {
            if vertical { e.y += by } else { e.x += by }
        }
    }
    // Only after a move: a refit with nothing moved could resize a profile under a "moved nothing" answer.
    if shifts.iter().any(|(_, by)| applied(*by)) {
        l.fit_profiles();
    }
    // The result is checked whole, once, by the rule saving holds a layout to (`Layout::clamp`): every element but a
    // profile beside its frame keeps x and y finite and within ±5000 mm, or it would come back moved on reopening.
    // A profile is laid by its frame, so it may pass. A refused call puts every box back.
    let out = l.elements.iter().zip(&before).find(|(e, at)| {
        (e.x, e.y) != (at.0, at.1)
            && !matches!(&e.kind, ElementKind::Profile(p) if !l.is_free_profile(p))
            && !(e.x.is_finite() && e.y.is_finite() && e.x.abs() <= 5000.0 && e.y.abs() <= 5000.0)
    });
    if let Some((e, _)) = out {
        let msg = format!("{command} would take '{}' outside -5000 to 5000 mm: choose elements that lie closer together", e.name);
        for (e, at) in l.elements.iter_mut().zip(&before) {
            (e.x, e.y, e.w, e.h) = *at;
        }
        return Err(msg);
    }
    // Every element whose stored x or y changed, a profile that went with its frame too. An anchored element is drawn
    // from its frame, so its stored place stays and it is not listed; the off-page notice uses the drawn place.
    let moved: Vec<Value> = l
        .elements
        .iter()
        .zip(&before)
        .filter(|(e, at)| (e.x, e.y) != (at.0, at.1))
        .map(|(e, _)| json!({"element": e.id, "x": e.x, "y": e.y}))
        .collect();
    // The elements now drawn elsewhere: those, but an anchored one only when its frame is among them.
    let went: BTreeSet<u32> = l.elements.iter().zip(&before).filter(|(e, at)| (e.x, e.y) != (at.0, at.1)).map(|(e, _)| e.id).collect();
    let redrawn: Vec<u32> = l.elements.iter().filter(|e| went.contains(&e.anchor.map_or(e.id, |a| a.frame))).map(|e| e.id).collect();
    // What runs off the page now and didn't, or ran off differently, before (#3389, #4013), as `layout.update` says it.
    let off: Vec<_> = rustgis_render::layout::elements_off_page_placed(l, maps)
        .into_iter()
        .filter(|now| !off_before.iter().any(|was| was.id == now.id && same_off_page(now, was)))
        .collect();
    // One notice for every element the command didn't move itself, each with its reason: a locked one stays, one that
    // goes where its frame goes moves with it (a profile is in `moved`), so it is "not moved on their own", not "left".
    if !kept.is_empty() {
        let names: Vec<String> =
            kept.iter().take(5).map(|(id, why)| format!("'{}' ({why})", l.element(*id).map_or("", |e| e.name.as_str()))).collect();
        let more = if kept.len() > 5 { ", …" } else { "" };
        s.warn(format!("{command}: {} element(s) not moved on their own: {}{more}", kept.len(), names.join(", ")));
    }
    say_off_pages(s, &off);
    // A text, a legend or a scale bar is measured by its ink, which can cross the edge where its box doesn't (#2703).
    say_text_fits(s, li, &redrawn, false);
    // Not while a raster waits to give the project its system: the next command that changes the project takes it
    // inside its own step, so this one keeps its step to hold it, as `layout.update` does.
    if moved.is_empty() && s.project.first_layer.pending.is_empty() {
        s.request_only = true;
    }
    Ok(json!({"moved": moved, "kept": kept.iter().map(|(id, why)| json!({"element": id, "why": why})).collect::<Vec<_>>()}))
}

pub(in crate::cmd::layout) fn align(s: &mut Session, p: &Value) -> CmdResult {
    let li = index(s, p)?;
    let (vertical, at) = match ps(p, "to") {
        Some("left") => (false, 0.0),
        Some("centerH") => (false, 0.5),
        Some("right") => (false, 1.0),
        Some("top") => (true, 0.0),
        Some("middle") => (true, 0.5),
        Some("bottom") => (true, 1.0),
        _ => return Err("to is left, centerH, right, top, middle or bottom".into()),
    };
    let l = s.project.layouts.get(li).ok_or("open a layout first")?;
    let ids = chosen(l, p)?;
    let page = match text_option(p, "relativeTo")? {
        None | Some("selection") => false,
        Some("page") => true,
        Some(_) => return Err("relativeTo is selection or page".into()),
    };
    if !page && ids.len() < 2 {
        return Err("give two or more elements, or \"relativeTo\": \"page\"".into());
    }
    // A locked element still marks where the others line up.
    let marks: Vec<u32> = ids.iter().copied().filter(|&id| pinned(l, id).is_none_or(|p| p.marks)).collect();
    let (lo, hi) = if page {
        (0.0, if vertical { l.height } else { l.width })
    } else {
        let spans = marks.iter().map(|&id| along(l, id, vertical));
        (spans.clone().map(|(a, _)| a).fold(f64::INFINITY, f64::min), spans.map(|(a, n)| a + n).fold(f64::NEG_INFINITY, f64::max))
    };
    let line = lo + (hi - lo) * at;
    let (mut shifts, mut kept) = (Vec::new(), Vec::new());
    for id in ids {
        match pinned(l, id) {
            Some(p) => kept.push((id, p.why)),
            None => {
                let (start, size) = along(l, id, vertical);
                shifts.push((id, line - at * size - start));
            }
        }
    }
    apply(s, li, "layout.align", vertical, &shifts, &kept)
}

pub(in crate::cmd::layout) fn distribute(s: &mut Session, p: &Value) -> CmdResult {
    let li = index(s, p)?;
    let vertical = match ps(p, "axis") {
        Some("horizontal") => false,
        Some("vertical") => true,
        _ => return Err("axis is horizontal or vertical".into()),
    };
    let centers = match text_option(p, "by")? {
        None | Some("gaps") => false,
        Some("centers") => true,
        Some(_) => return Err("by is gaps or centers".into()),
    };
    let l = s.project.layouts.get(li).ok_or("open a layout first")?;
    // An element that stays would leave the others unevenly spaced, so it is left out of the row.
    let (mut row, mut kept) = (Vec::new(), Vec::new());
    for id in chosen(l, p)? {
        match pinned(l, id) {
            Some(p) => kept.push((id, p.why)),
            None => row.push((id, along(l, id, vertical))),
        }
    }
    if row.len() < 3 {
        return Err(format!("distributing needs three or more elements that can move; {} can", row.len()));
    }
    // By centre when the centres are spaced, so the row's ends are the boxes whose centres are furthest apart.
    let key = |at: (f64, f64)| if centers { at.0 + at.1 / 2.0 } else { at.0 };
    row.sort_by(|a, b| key(a.1).total_cmp(&key(b.1)).then(a.0.cmp(&b.0)));
    let [(_, (first, first_size)), .., (_, (last, last_size))] = row.as_slice() else {
        return Err("distributing needs three or more elements that can move".into());
    };
    let (first, first_size, last, last_size) = (*first, *first_size, *last, *last_size);
    let steps = (row.len() - 1) as f64;
    let mut shifts = Vec::new();
    if centers {
        let (c0, c1) = (first + first_size / 2.0, last + last_size / 2.0);
        for (i, &(id, (start, size))) in row.iter().enumerate() {
            shifts.push((id, c0 + (c1 - c0) * i as f64 / steps - size / 2.0 - start));
        }
    } else {
        // The row ends at the furthest edge, so a wide box that starts early doesn't end it short.
        let end = row.iter().map(|(_, (start, size))| start + size).fold(f64::NEG_INFINITY, f64::max);
        let gap = (end - first - row.iter().map(|(_, (_, size))| size).sum::<f64>()) / steps;
        // Boxes wider together than the row they span would overlap: that is no distribution.
        if gap < -1e-9 {
            return Err(format!("the {} elements are wider together than the row they span, so no gap fits", row.len()));
        }
        let mut next = first;
        for &(id, (start, size)) in &row {
            shifts.push((id, next - start));
            next += size + gap;
        }
    }
    apply(s, li, "layout.distribute", vertical, &shifts, &kept)
}
