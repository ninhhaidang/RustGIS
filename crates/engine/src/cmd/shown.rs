//! The extent of the features a definition query shows, on a layer read in place (#4301). Its
//! rows are only those a view read, so the extent is measured by the database where it applies
//! the whole query (one `ST_Extent` request). A file isn't read whole to find them: it is zoomed
//! to whole, with a notice. Zoom to Layer, Full Extent and Zoom Frame measure it before they zoom:
//! on the desktop on the read queue ([`ahead`], which the app chooses by [`measures`]) with
//! Cancel, elsewhere as the command runs ([`measure`]). A layer keeps what was measured for its
//! query until the query, its source's opening or its contents change. One that can't be measured
//! is zoomed to whole, and a notice says why.

use rustgis_data::DataError;
use rustgis_map::source::{Measured, ShownMeasure, SourceLayer};
use serde_json::Value;

use crate::Session;
use crate::notice_text::NoticeText;

/// The commands that measure the layers they zoom to.
pub const COMMANDS: [&str; 3] = ["layer.zoomTo", "map.zoomFull", "layout.frameZoom"];

/// A layer to measure: its map, by the map's identity, which a reordering of maps keeps.
struct Needed {
    map: u64,
    layer: u32,
    measure: ShownMeasure,
}

/// What measuring a [`Needed`] gave.
struct Done {
    needed: Needed,
    measured: rustgis_data::Result<Measured>,
}

/// What a zoom measured ahead, with the layout (its identity) a Zoom Frame was asked for.
struct Ahead {
    layout: Option<u64>,
    /// The map a Zoom Frame's frame showed when it was asked, by its identity: its layer is pinned
    /// by an id, which another map can give another layer.
    frame_map: Option<u64>,
    done: Vec<Done>,
}

/// One key for every zoom: what lands is kept by the layers it was measured for, whatever the
/// selection or the active map became meanwhile.
const KEY: &str = "shown extent";

/// The map (its position) and the layers `command` with `p` zooms to.
fn targets(input: &impl super::InputSource, command: &str, p: &Value) -> Option<(usize, Vec<u32>)> {
    let c = input.input_context();
    let active = || c.project.maps.iter().position(|m| std::ptr::eq(m, c.map())).unwrap_or(0);
    match command {
        "layer.zoomTo" => Some((active(), super::layer::layer_ids(&c, p).ok()?)),
        "map.zoomFull" => {
            let m = c.map();
            Some((active(), m.layers.iter().filter(|l| m.shows(l)).map(|l| l.id).collect()))
        }
        "layout.frameZoom" => super::layout::frame_zoom_layers(&c, p),
        _ => None,
    }
}

/// The layers `command` with `p` zooms to that need measuring, with their map's identity.
fn measured_layers<'a>(c: &super::InputContext<'a>, command: &str, p: &Value) -> Vec<(u64, &'a rustgis_map::Layer)> {
    let Some((map, ids)) = targets(c, command, p) else { return Vec::new() };
    let Some(m) = c.project.maps.get(map) else { return Vec::new() };
    ids.iter().filter_map(|id| m.layer(*id)).filter(|l| l.shown_measure().is_some()).map(|l| (m.instance_id(), l)).collect()
}

/// The sources `command` with `p` asks to measure, for what it reaches before it is authorized
/// (a database is sent a request).
pub(crate) fn sources<'a>(c: &super::InputContext<'a>, command: &str, p: &Value) -> Vec<&'a SourceLayer> {
    measured_layers(c, command, p).into_iter().filter_map(|(_, l)| l.source.as_ref()).collect()
}

/// The measures the layers `command` with `p` zooms to need.
fn needed(s: &Session, command: &str, p: &Value) -> Vec<Needed> {
    let c = super::InputSource::input_context(s);
    measured_layers(&c, command, p)
        .into_iter()
        .filter_map(|(map, l)| Some(Needed { map, layer: l.id, measure: l.shown_measure()? }))
        .collect()
}

/// Measures each in turn, stopping at Cancel: looked at before each layer and after it, as a
/// database's one request doesn't stop for it.
fn run(needed: Vec<Needed>) -> Vec<Done> {
    let mut done = Vec::new();
    for needed in needed {
        let measured =
            rustgis_data::progress::check().and_then(|()| needed.measure.run()).and_then(|r| rustgis_data::progress::check().map(|()| r));
        let cancelled = matches!(measured, Err(DataError::Cancelled));
        done.push(Done { needed, measured });
        if cancelled {
            break;
        }
    }
    done
}

/// Whether `command` (Zoom To Layer, Full Extent, Zoom Frame) with `p` measures a layer read in
/// place before it zooms: the desktop then runs it on the read queue.
pub fn measures(s: &Session, command: &str, p: &Value) -> bool {
    COMMANDS.contains(&command) && !needed(s, command, p).is_empty()
}

/// The layer a Zoom Frame with `p` zooms to (`"to": "layer"`), in its frame's map, which need not
/// be the active one: that map's identity and the layer's id. The desktop pins a queued zoom's
/// layer by them, and records its step by that layer's name in that map when it lands.
pub fn frame_zoom_layer(s: &Session, p: &Value) -> Option<(u64, u32)> {
    if super::ps(p, "to") != Some("layer") {
        return None;
    }
    let (map, ids) = super::layout::frame_zoom_layers(s, p)?;
    Some((s.project.maps.get(map)?.instance_id(), *ids.first()?))
}

/// The read made ahead for `command` with `p`: `None` when none of its layers needs measuring.
pub(crate) fn ahead(s: &Session, command: &str, p: &Value) -> Option<super::reads::ReadWork> {
    let needed = needed(s, command, p);
    if needed.is_empty() {
        return None;
    }
    // A Zoom Frame lands on the layout it was asked for, by its identity, which neither a new name
    // nor another layout's removal changes.
    let layout = (command == "layout.frameZoom")
        .then(|| super::layout::frame_zoom_target(s, p).ok().and_then(|(i, _)| s.project.layouts.get(i)).map(|l| l.instance_id()))
        .flatten();
    let frame_map = (command == "layout.frameZoom").then(|| super::layout::frame_zoom_map(s, p)).flatten();
    Some(super::reads::ahead("Measuring the shown features", KEY.into(), move || Ahead { layout, frame_map, done: run(needed) }))
}

/// Measures the shown extent of the layers `command` with `p` zooms to that need it, taking what
/// was measured ahead, and keeps it. A layer still zoomed to whole is said, with why, in one
/// notice. An error for Cancel, and for a Zoom Frame measured ahead whose layout is gone. For
/// that Zoom Frame, the layout (its place now) it was asked for.
pub(crate) fn measure(s: &mut Session, command: &str, p: &Value) -> Result<Option<usize>, String> {
    let ahead = super::reads::take::<Ahead>(s, KEY);
    let landed = ahead.is_some();
    let layout = match ahead.as_ref().and_then(|a| a.layout) {
        Some(id) => Some(
            s.project
                .layouts
                .iter()
                .position(|l| l.instance_id() == id)
                .ok_or("the layout this zoom was asked for was removed before its layers were measured")?,
        ),
        None => None,
    };
    let mut pinned = p.clone();
    if let (Some(i), Some(o)) = (layout, pinned.as_object_mut()) {
        o.insert("layout".into(), serde_json::json!(i));
    }
    let p = &pinned;
    // Its frame pointed at another map meanwhile: the layer it was asked for isn't there.
    if let Some(asked) = ahead.as_ref().and_then(|a| a.frame_map)
        && super::layout::frame_zoom_map(s, p) != Some(asked)
    {
        return Err("the map frame this zoom was asked for was set to show another map before its layers were measured".into());
    }
    // Not measured here on the desktop's window thread, which that would hold (a task or script
    // running the command there).
    #[cfg(not(target_arch = "wasm32"))]
    let held = !landed && s.statistics_window_thread == Some(std::thread::current().id());
    #[cfg(target_arch = "wasm32")]
    let held = false;
    let done = match ahead {
        Some(ahead) => ahead.done,
        // What was measured before is forgotten, as the database may have changed since: zoomed
        // to whole, and said.
        None if held => {
            for Needed { map, layer, measure } in needed(s, command, p) {
                if let Some(l) = s.project.maps.iter_mut().find(|m| m.instance_id() == map).and_then(|m| m.layer_mut(layer)) {
                    l.forget_shown(&measure);
                }
            }
            Vec::new()
        }
        None => run(needed(s, command, p)),
    };
    // Cancel keeps nothing measured.
    if done.iter().any(|d| matches!(d.measured, Err(DataError::Cancelled))) {
        return Err(DataError::Cancelled.to_string());
    }
    let attempted: Vec<(u64, u32)> = done.iter().map(|d| (d.needed.map, d.needed.layer)).collect();
    let (mut failed, mut kept) = (Vec::new(), Vec::new());
    for Done { needed: Needed { map, layer, measure }, measured } in done {
        let Some(l) = s.project.maps.iter_mut().find(|m| m.instance_id() == map).and_then(|m| m.layer_mut(layer)) else { continue };
        match measured {
            // Kept only while the layer's query and source are those measured.
            Ok(measured) => {
                if l.keep_shown(&measure, measured) {
                    kept.push((map, layer));
                }
            }
            // Not kept, and the last measure forgotten: a server too slow this time may answer
            // the next, and its rows may have changed since. A failed measure of a query the
            // layer no longer has leaves what it has.
            Err(e) => {
                if l.forget_shown(&measure) {
                    failed.push(((map, layer), e.to_string()));
                }
            }
        }
    }
    let Some((map, ids)) = targets(&*s, command, p) else { return Ok(layout) };
    let Some(m) = s.project.maps.get(map) else { return Ok(layout) };
    let map = m.instance_id();
    let mut said = Vec::new();
    for id in &ids {
        let Some(l) = m.layer(*id) else { continue };
        // Said only for a layer zoomed to whole: one with a measure of its query is zoomed to that.
        let Some(unmeasured) = l.shown_unmeasured() else { continue };
        let why: NoticeText = match failed.iter().find(|(at, _)| *at == (map, *id)) {
            Some((_, e)) => e.clone().into(),
            None if kept.contains(&(map, *id)) => unmeasured.into(),
            None if attempted.contains(&(map, *id)) && landed => NoticeText::term("its query or source changed while it was measured"),
            None if l.shown_measure().is_some() && held => NoticeText::term("measuring it here would hold the window"),
            None => unmeasured.into(),
        };
        said.push((l.name.clone(), why));
    }
    let notice = match said.len() {
        0 => return Ok(layout),
        1 => {
            let Some((name, why)) = said.pop() else { return Ok(layout) };
            whole(name, why)
        }
        n => NoticeText::format(
            "{count} layers zoomed to whole, not only the features their definition queries show, which couldn't be measured: {layers}",
            [
                ("count", n.to_string().into()),
                (
                    "layers",
                    crate::listed_text(
                        said.into_iter()
                            .map(|(name, why)| NoticeText::format("{name} ({why})", [("name", name.into()), ("why", why)]))
                            .collect(),
                    ),
                ),
            ],
        ),
    };
    s.notify_text(notice, false);
    Ok(layout)
}

/// Says that layer `name` was zoomed to whole, and `why`.
fn whole(name: String, why: NoticeText) -> NoticeText {
    NoticeText::format(
        "{name}: zoomed to the whole layer, not only the features its definition query shows, which couldn't be measured: {why}",
        [("name", name.into()), ("why", why)],
    )
}

/// Says, for a zoom to layer `id` that doesn't measure (Command Search's layer hit), when it was
/// zoomed to whole rather than to a measured extent, and why.
pub(crate) fn say_whole(s: &mut Session, id: u32) {
    let Some(l) = s.map().layer(id) else { return };
    let Some(why) = l.shown_unmeasured() else { return };
    let notice = whole(l.name.clone(), why.into());
    s.notify_text(notice, false);
}
