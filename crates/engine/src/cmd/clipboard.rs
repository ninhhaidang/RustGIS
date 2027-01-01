//! Map and Edit › Clipboard: copy, cut and paste features, and copy a layer's data path.
//!
//! Copied features are held by the session (with their schema) and also returned as GeoJSON, which
//! the app puts on the system clipboard; paste takes either.

use rustgis_data::{
    Dataset, Feature, FieldType, Geometry, GeometryType, Value as Attr,
    loss::{LossCode, Note},
};
use rustgis_geom::loop_changes_side;
use serde_json::{Value, json};

use super::edit::{Cut, Cuts};
use super::{need_layer, need_selection, ps};
use crate::{CmdResult, CommandSpec as C, Session};

/// Largest GeoJSON text accepted by paste (64 MiB).
const MAX_TEXT: usize = 64 << 20;

/// Whether `id` pastes what was copied earlier in this session: copied layers or a symbology, or
/// copied features when no `text` comes with it. Neither the crash journal nor a recorded task keeps
/// that, so a replay would fail or paste whatever was copied since.
pub fn pastes_session_clipboard(id: &str, p: &Value) -> bool {
    match id {
        "layer.paste" | "layer.pasteSymbology" => true,
        "edit.paste" | "edit.pasteSpecial" => p.get("text").and_then(Value::as_str).is_none_or(|t| t.trim().is_empty()),
        _ => false,
    }
}

/// Features on the clipboard, with the schema of the layer they came from.
#[derive(Clone, Debug)]
pub struct Clipboard {
    pub data: Dataset,
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("edit.copy", "Copy", "Edit › Clipboard", |s, _| copy(s))
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .view()
            .key("Mod+C")
            .when(need_selection),
        C::new("edit.cut", "Cut", "Edit › Clipboard", cut)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .key("Mod+X")
            .when(super::design::need_editable_selection),
        C::new("edit.paste", "Paste", "Edit › Clipboard", paste)
            .scoped_read(crate::ScopedRead::Surface)
            .read_ahead("Read Surface Elevation", true, super::reads::surface_ahead)
            .inputs(paste_inputs)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .key("Mod+V")
            .when(super::design::need_editable)
            .params(r#"{"layer"?, "text"?: GeoJSON text (the copied features when omitted)}"#),
        C::new("edit.pasteSpecial", "Paste Special", "Edit › Clipboard", paste_special)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .params(r#"{"name"?: string, "text"?: GeoJSON text (the copied features when omitted)}"#),
        C::new("layer.copyPath", "Copy Path", "Edit › Clipboard", copy_path)
            .roles(&[])
            .effects(crate::policy::Effects::NONE)
            .view()
            .when(need_layer)
            .params(r#"{"layer"?}"#),
    ]
}

/// The layer whose selection is copied: the active layer if it has one, else the first layer
/// with selected features.
fn source(s: &Session) -> Option<u32> {
    source_from(s, s.active_layer)
}

/// The layer a copy or cut takes from with `active` as the active layer.
pub(crate) fn source_from(s: &Session, active: Option<u32>) -> Option<u32> {
    let m = s.map();
    active
        .and_then(|id| m.layer(id))
        .filter(|l| !l.selection.is_empty())
        .or_else(|| m.layers.iter().find(|l| !l.selection.is_empty()))
        .map(|l| l.id)
}

/// The rings of `g` (longitude/latitude) that loop around a pole and enclose another side where the
/// layer says its polygons lie on the left of their rings than where nothing says which side.
fn side_changing_rings(g: &Geometry) -> usize {
    let Geometry::Polygon(polys) = g else { return 0 };
    polys.iter().flat_map(|rings| rings.iter().enumerate()).filter(|(i, ring)| loop_changes_side(ring, *i > 0)).count()
}

/// A mark of copied text that knows it again without a second copy of it. The spaces around the text
/// don't count, as paste trims them.
fn text_mark(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    text.trim().hash(&mut h);
    h.finish()
}

/// Whether polygons pasted as `text` lie on the left of their rings: as the source of the copied
/// features says when it is the text the last Copy gave, which a keyboard paste sends. Other GeoJSON
/// declares no side, so it is read as the layer it goes in reads its own (`on_left`). For Paste's
/// notice only: what a paste makes comes from its text alone, as a replay in another session has only
/// that, so a layer Paste Special makes from text says nothing of the side.
pub(super) fn text_on_left(s: &Session, text: &str, on_left: bool) -> bool {
    s.copied_text.filter(|(mark, _)| *mark == text_mark(text)).map_or(on_left, |(_, copied)| copied)
}

/// The GeoJSON text of copied features, how many are in it without their geometry, and how many of
/// its rings read back as another side.
fn copied_text(data: &Dataset) -> Result<(String, usize, usize), String> {
    // A feature with a place that can't be given in longitude/latitude is in the text without its
    // geometry, and said; the clipboard keeps it whole, as the layer holds it. A local engineering
    // drawing's text is in its own metres, named ENGINEERING, as pasting reads it back (#1971).
    if data.coord_crs() == rustgis_data::raster::Crs::Engineering {
        return Ok((rustgis_data::io::to_geojson_text(data).map_err(|e| e.to_string())?, 0, 0));
    }
    let (lonlat, unplaced) = data.in_lonlat_leaving_out()?;
    let changing = if data.polygon_on_left {
        (0..lonlat.features.len()).filter_map(|i| lonlat.features.geometry(i)).map(|g| side_changing_rings(&g)).sum()
    } else {
        0
    };
    // Its properties in the layer's order, which a `Json` made of it would sort (#4196).
    Ok((rustgis_data::io::to_geojson_text(&lonlat).map_err(|e| e.to_string())?, unplaced, changing))
}

/// Runs on the UI thread, without a look at Cancel: the text it returns goes on the system clipboard
/// as the keys are pressed. It copies, converts and writes the selected features, and goes over
/// their rings once more where the layer says its polygons lie on the left of them.
fn copy(s: &mut Session) -> CmdResult {
    let id = source(s).ok_or_else(|| rustgis_data::error::ErrorCode::NothingSelected.message(super::NOTHING_SELECTED))?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let mut data = Dataset::new(l.name.clone(), l.geometry_type(), l.dataset.fields.clone());
    // The clipboard holds them as the layer does, in its system; its GeoJSON is in
    // longitude/latitude, converted exactly through WGS 84, whatever map they were copied from.
    data.held_in = l.dataset.coord_crs();
    data.crs = l.dataset.crs;
    // What the import lost, Define Projection can't recover in a layer pasted from it either.
    data.crs_incomplete = l.dataset.crs_incomplete;
    data.zm_dropped = l.dataset.zm_dropped;
    // And the vertical system of its heights.
    data.crs_block = l.dataset.crs_block.clone();
    data.polygon_on_left = l.dataset.polygon_on_left;
    data.features =
        l.selection.iter().filter_map(|r| l.dataset.features.row(*r).map(rustgis_data::RowRef::to_feature)).collect::<Vec<_>>().into();
    let n = data.features.len();
    let (text, unplaced, changing) = copied_text(&data)?;
    let renamed = rustgis_data::io::geojson_names_note(&data, "Copied text");
    // The clipboard keeps the measures its text has no place for.
    let without_zm = rustgis_data::zm_left_out_note([&data], "Copied text", rustgis_data::ZmHeld::Heights);
    let without_zones = rustgis_data::zones_left_out_note([&data], "Copied text");
    let layer = l.name.clone();
    s.copied_text = Some((text_mark(&text), data.polygon_on_left));
    s.clipboard = Some(Clipboard { data });
    s.notify(format!("Copied {n} features from {layer}"), false);
    if let Some(note) = renamed {
        s.say(note);
    }
    for note in without_zm.into_iter().chain(without_zones) {
        s.say(note);
    }
    if let Some(note) = rustgis_data::unplaced_note("Copied text", &layer, unplaced) {
        s.say(note);
    }
    if changing > 0 {
        s.say(Note::loss(
            LossCode::DroppedRingSide,
            format!("Copied text: the source of {layer} says its polygons lie on the left of their rings, which the text doesn't keep: {changing} ring(s) going around a pole will read back as their smaller side"),
        ));
    }
    Ok(json!({"copied": n, "layer": layer, "text": text}))
}

fn cut(s: &mut Session, _: &Value) -> CmdResult {
    let id = source(s).ok_or_else(|| rustgis_data::error::ErrorCode::NothingSelected.message(super::NOTHING_SELECTED))?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    super::design::refuse_losing_stored(l, l.selection.iter().copied(), "cutting")?;
    let out = copy(s)?;
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    let copied = std::mem::take(&mut l.selection);
    let mut sel = copied.clone();
    sel.sort_unstable();
    sel.dedup();
    // In one pass over the layer, each removed feature by its row.
    sel.retain(|&r| r < l.dataset.features.len());
    let gone: std::collections::HashMap<usize, Feature> = sel.iter().copied().zip(l.dataset.features.remove_rows(&sel)).collect();
    l.touch_geometry();
    // The archive gets the removed features in the order they were copied, as stored, in the
    // layer's own coordinates, as the clipboard holds them.
    let removed: Vec<super::design::Change> =
        copied.iter().filter_map(|r| gone.get(r)).map(|f| super::design::Change { before: Some(f.clone()), row: None }).collect();
    super::design::apply(s, id, removed)?;
    Ok(out)
}

/// The features to paste: GeoJSON text when given, with what its reader says it left out, else
/// the clipboard.
fn clip(s: &Session, p: &Value) -> Result<(Dataset, rustgis_data::loss::Notes), String> {
    match ps(p, "text").map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if t.len() > MAX_TEXT => Err("the pasted text is too large".into()),
        Some(t) => {
            // Held as the text gives them: in the system a legacy `crs` member names, else in
            // longitude/latitude.
            let (ds, report) = rustgis_data::io::read_geojson_with_limit(t, "Pasted", super::clipboard_source::preparation_budget())
                .map_err(|e| format!("the pasted text isn't GeoJSON features: {e}"))?;
            let said = report.messages.prefixed("Pasted text");
            if ds.features.is_empty() { Err("the pasted text has no features".into()) } else { Ok((ds, said)) }
        }
        None => s.clipboard.as_ref().map(|c| (c.data.clone(), Default::default())).ok_or_else(|| "nothing has been copied".to_string()),
    }
}

/// A pasted value in a field of type `ty`, and what that took from it, as `edit.setValue` and
/// Calculate Field convert: a fraction or a number past the range of a whole-number field, a
/// date-time's time in a date field.
fn coerce(v: &Attr, ty: FieldType) -> (Attr, Cut) {
    match v {
        // Text into a text field is kept as it is, `<null>` and empty text too: it was a value.
        Attr::Text(t) if ty == FieldType::Text => (Attr::Text(t.clone()), Cut::None),
        v => super::edit::coerce_cut(v.clone(), ty),
    }
}

/// A map-layer paste consumes its target and optional elevation surface, never a table selector.
fn paste_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::Inputs::primary(input, p)?;
    super::design::include_new_feature_surface(input, &mut inputs);
    Ok(inputs)
}

fn held_source(s: &Session, p: &Value) -> Result<(u32, Dataset, rustgis_data::loss::Notes, usize), String> {
    let (mut src, said) = clip(s, p)?;
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    if l.is_raster() {
        return Err("features can't be pasted into a raster layer".into());
    }
    if let Some(text) = ps(p, "text").filter(|t| !t.trim().is_empty()) {
        src.polygon_on_left = text_on_left(s, text, l.dataset.polygon_on_left);
    }
    let want = l.geometry_type();
    // The shapes the layer takes, written in its own coordinates from the system the clipboard
    // holds them in: as they are in a layer of that system (pasted where they were copied from,
    // nothing moves), else converted by the operation between the two, which doesn't depend on
    // the map. All converted before anything changes; one with a place the layer's system can't
    // hold is left out, counted and said, rather than the paste refused.
    let (from, own) = (src.coord_crs(), l.dataset.coord_crs());
    // Into Web Mercator by way of longitude/latitude, where the latitudes it can't hold are found;
    // refused across the line between a local engineering drawing and the globe (#1971).
    let steps = super::clipboard_source::operations(from, own)?;
    let heights = src.placed_in(own, super::clipboard_source::ellipsoidal(&l.dataset));
    let mut placed = Vec::with_capacity(src.features.len());
    // Converted vertex for vertex, so a copied feature keeps its heights and measures; one that
    // didn't would be counted and said.
    let mut drops = rustgis_data::ZmDrops::default();
    if !steps.is_empty() {
        // A piece of storage's rows at a time, written back together (`set_shapes`), so the
        // vertices after each converted row aren't moved along for every row. A row left out
        // below is removed with its shape as it was.
        let mut row = 0;
        while row < src.features.len() {
            let end = src.features.rows_stored_with(row).end.max(row + 1);
            let mut converted = Vec::new();
            for r in row..end {
                let fits = |f: &rustgis_data::RowRef<'_>| f.kind().is_some_and(|k| want == GeometryType::None || k == want);
                let Some(shape) = src.features.row(r).filter(fits).and_then(|f| f.shape()) else {
                    placed.push(true);
                    continue;
                };
                match super::clipboard_source::placed(shape, &steps, &heights, &mut drops) {
                    Ok(shape) => {
                        converted.push((r, Some(shape)));
                        placed.push(true);
                    }
                    Err(_) => placed.push(false),
                }
            }
            // What the conversion dropped it counted above; the write itself counts nothing, as
            // the row's own shape is the one converted.
            src.features.set_shapes(converted, &mut rustgis_data::ZmDrops::default());
            row = end;
        }
    }
    let unplaced = placed.iter().filter(|p| !**p).count();
    if unplaced > 0 {
        let mut keep = placed.into_iter();
        src.features.retain_rows(|_| keep.next().unwrap_or(true));
        if src.features.is_empty() {
            return Err(format!("Paste: the copied feature(s) have a place that layer {} ({}) can't hold", l.name, own.label()));
        }
    }
    let mut said = said;
    said.extend(drops.note("Paste"));
    Ok((id, src, said, unplaced))
}

/// Adds its rows on the UI thread, without a look at Cancel, as one edit of the layer. Only the
/// surface heights are read ahead of it. Where the copied features and the layer disagree on the
/// side of a ring, it converts each pasted polygon to longitude/latitude once, to count its rings.
fn paste(s: &mut Session, p: &Value) -> CmdResult {
    let (id, pasted, prepared, points) = match super::surface::prepared_paste(s, p)? {
        Some((id, pasted, samples)) => (id, pasted, Some(samples), Vec::new()),
        None if super::surface::needs_points(s) && super::surface::can_read_inline(s) => {
            let (id, seed) = super::clipboard_source::Seed::capture(s, p)?;
            let (pasted, points) = seed.read()?;
            (id, pasted, None, points)
        }
        None => {
            let (id, src, said, unplaced) = held_source(s, p)?;
            let want = s.map().layer(id).ok_or("no layer")?.geometry_type();
            (id, super::clipboard_source::Pasted { src, said, unplaced, want }, None, Vec::new())
        }
    };
    let super::clipboard_source::Pasted { src, said, unplaced, .. } = pasted;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let want = l.geometry_type();
    let own = l.dataset.coord_crs();
    // Ids for every feature the layer takes (one of another shape is left out below), above every id
    // it has or keeps new rows above, refused before anything changes when they would run past the
    // largest id.
    let taking = src.features.rows().filter(|r| !r.kind().is_some_and(|k| want != GeometryType::None && k != want)).count();
    let mut next = l
        .dataset
        .features
        .free_ids(taking)
        .ok_or_else(|| format!("{}: no ids are left above the layer's highest for the pasted features", l.name))?
        .saturating_sub(1);
    if want != GeometryType::None && src.geometry_type != GeometryType::None && want != src.geometry_type {
        return Err(format!(
            "{} features can't go in a {} layer; use Paste Special to paste them as a new layer",
            src.geometry_type.label(),
            want.label()
        ));
    }
    // Where the copied features' source and the layer disagree on which side a ring around a pole
    // encloses, rings can change side.
    // Longitude/latitude, which the count needs, from the layer's coordinates; a local engineering
    // drawing has no poles.
    let other_side = (src.polygon_on_left != l.dataset.polygon_on_left && own != rustgis_data::raster::Crs::Engineering)
        .then(|| l.dataset.lonlat_conversion());
    let samples = match prepared {
        Some(samples) => Some(samples),
        None => super::surface::sample(s, id, points)?,
    };
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    // Pasted graphics (rows whose `kind` is a graphic's) keep their style in a graphics layer made
    // before a style field (#583): it gains each field one of them gives a value, as
    // `graphics.add` and `graphics.edit` add one when it is first set. Other features pasted with
    // or without them add none, though they have a `kind` or a field so named of their own.
    if l.graphics {
        use rustgis_map::graphics::{FIELDS, SHAPES, kind};
        let rows: Vec<usize> = (0..src.features.len()).filter(|r| SHAPES.contains(&kind(&src, *r))).collect();
        for (name, ty) in FIELDS {
            if src.field_index(name).is_some_and(|fi| rows.iter().any(|r| !src.value(*r, fi).is_null())) {
                l.dataset.ensure_field(name, *ty);
            }
        }
    }
    // Fields are matched by name; the rest are left empty. A joined field is its join's to fill.
    let joined = super::join::joined_columns(l);
    let fields = l.dataset.fields.iter().enumerate();
    let map: Vec<Option<usize>> = fields.map(|(i, f)| src.field_index(&f.name).filter(|_| !joined.contains(&i))).collect();
    // The copied columns those fields don't take, compared with the join's once it is worked out.
    let theirs = joined.iter().filter_map(|&i| l.dataset.fields.get(i));
    let theirs: Vec<(String, FieldType, usize)> = theirs.filter_map(|f| Some((f.name.clone(), f.ty, src.field_index(&f.name)?))).collect();
    // The copied rows taken, in the order of their new rows. What they hold for joined fields is
    // read from the copy then, not kept a second time until it: that doubles a large paste (#4161).
    let mut taken: Vec<usize> = Vec::new();
    let first = l.dataset.features.len();
    // Per field, what converting the pasted values cut, and the values that aren't null but that
    // the field can't hold.
    let mut unfit = vec![(Cuts::default(), 0usize); l.dataset.fields.len()];
    let mut wrong_shape = 0usize;
    let (mut changing, mut unchecked) = (0usize, 0usize);
    // Each feature's shape whole, with the heights and measures of its vertices (#726).
    for (at_row, row) in src.features.rows().enumerate() {
        let (_, shape, values) = row.to_feature().into_shape_parts();
        if shape.as_ref().is_some_and(|shape| want != GeometryType::None && shape.geometry().kind() != want) {
            wrong_shape += 1;
            continue;
        }
        if let Some(to) = &other_side
            && let Some(g @ Geometry::Polygon(_)) = shape.as_ref().map(|shape| shape.geometry())
        {
            match to.as_ref().ok().and_then(|to| Dataset::geometry_to_lonlat_by(to, g).ok()) {
                Some(g) => changing += side_changing_rings(&g),
                None => unchecked += 1,
            }
        }
        next = next.saturating_add(1);
        if !theirs.is_empty() {
            taken.push(at_row);
        }
        let attrs = l
            .dataset
            .fields
            .iter()
            .zip(&map)
            .zip(unfit.iter_mut())
            .map(|((f, i), (cuts, unfit))| match i.and_then(|i| values.get(i)) {
                Some(v) => {
                    let (out, cut) = coerce(v, f.ty);
                    cuts.add(cut);
                    *unfit += usize::from(out.is_null() && cut == Cut::None && !v.asks_null());
                    out
                }
                None => Attr::Null,
            })
            .collect();
        l.dataset.features.push_row(Feature::with_shape(next, shape, attrs));
    }
    let n = l.dataset.features.len() - first;
    l.touch_geometry();
    l.selection = (first..first + n).collect();
    let name = l.name.clone();
    let features = |n: usize| if n == 1 { "1 feature".to_string() } else { format!("{n} features") };
    let mut notices = Vec::new();
    let dropped = unplaced.saturating_add(wrong_shape);
    if dropped > 0 {
        let what = if wrong_shape == 0 { "a place" } else { "a geometry type or place" };
        let (have, they) = if dropped == 1 { ("has", "it wasn't") } else { ("have", "they weren't") };
        notices.push(Note::loss(
            LossCode::DroppedFeature,
            format!("Paste: {} {have} {what} that layer {name} ({}) can't hold, so {they} pasted", features(dropped), own.label()),
        ));
    }
    for (f, (cuts, n)) in l.dataset.fields.iter().zip(unfit) {
        notices.extend(cuts.classified("Paste", &f.name).into_iter().map(|(code, text)| Note::loss(code, text)));
        // A value that asks for null isn't counted: only values the field couldn't hold.
        if n > 0 {
            notices.push(Note::loss(
                LossCode::DroppedValue,
                format!("Paste: '{}' is null in {}, whose value isn't a {} value", f.name, features(n), f.ty.label()),
            ));
        }
    }
    if changing > 0 {
        let why = if src.polygon_on_left {
            format!(
                "layer {name} doesn't say its polygons lie on the left of their rings as the copied features' source does, so {changing} pasted ring(s) going around a pole are read as their smaller side"
            )
        } else {
            format!(
                "layer {name}'s source says its polygons lie on the left of their rings and the copied features' source doesn't, so {changing} pasted ring(s) going around a pole are read as enclosing the side their winding gives"
            )
        };
        notices.push(Note::loss(LossCode::DroppedRingSide, format!("Paste: {why}")));
    }
    if unchecked > 0 {
        notices.push(Note::plain(format!(
            "Paste: {unchecked} pasted polygon(s) have a place that can't be given in longitude/latitude, so any rings of theirs going around a pole weren't checked, and layer {name} may read them as another side than the copied features' source"
        )));
    }
    super::design::apply_sampled(
        s,
        id,
        (first..first + n).map(|r| super::design::Change { before: None, row: Some(r) }).collect(),
        samples,
    )?;
    s.map_mut().layers.iter_mut().filter(|o| o.id != id).for_each(|o| o.selection.clear());
    s.notify(format!("Pasted {n} features into {name}"), false);
    if !taken.is_empty() {
        let pasted = taken.iter().enumerate().flat_map(|(n, &row)| {
            let copied = &src.features;
            theirs.iter().filter_map(move |(name, ty, at)| {
                let value = copied.value(row, *at).to_value();
                (!value.is_null()).then(|| (first + n, name.as_str(), coerce(&value, *ty).0))
            })
        });
        let lost = super::join::not_given(s, id, pasted);
        if lost > 0 {
            let text = format!("Paste: {lost} pasted value(s) of joined fields differ from what the join gives, and were left to the join");
            notices.push(Note::loss(LossCode::DroppedValue, text));
        }
    }
    for notice in said.into_iter().chain(notices) {
        s.say(notice);
    }
    Ok(json!({"pasted": n, "layer": id}))
}

fn paste_special(s: &mut Session, p: &Value) -> CmdResult {
    // The name given, checked before the clipboard is read.
    let name = super::name_given(p, "a layer's name", 200)?;
    let (mut ds, said) = clip(s, p)?;
    ds.name = name.unwrap_or_else(|| format!("{} (pasted)", ds.name));
    ds.source = None;
    let n = ds.features.len();
    let id = super::layer::add_dataset(s, ds);
    for m in said {
        s.say(m);
    }
    Ok(json!({"pasted": n, "layer": id}))
}

fn copy_path(s: &mut Session, p: &Value) -> CmdResult {
    let id = s.layer_id(p)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    // The rows of a box of a GRIB record (#3055) give the address they were read from.
    let rows = l.raster.as_ref().and_then(|r| r.rows.as_ref()).map(|g| g.url.clone());
    let path = l.raster.as_ref().and_then(|r| r.path.clone()).or(rows).or_else(|| l.dataset.source.clone());
    let path = path.ok_or_else(|| format!("{} isn't stored in a file", l.name))?;
    // A service layer's address is its source: copied without keys, tokens or its password, as
    // the details pane shows it and a saved project keeps a web address.
    let text = crate::sources::redact(&path);
    if text != path {
        // Not the layer's name: it may hold an address with a key of its own.
        s.notify("The copied address leaves out part of the layer's address (keys, tokens, a password, a login or a fragment), so it may not work as it is", false);
    }
    Ok(json!({"text": text}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy of a layer whose Z or M values were dropped when it was read keeps that mark, so its
    /// export says so (#2008); a copy of a whole one has none.
    #[test]
    fn a_copy_keeps_the_mark_of_dropped_heights() {
        for lost in [true, false] {
            let mut s = Session::new(crate::sample::world_project());
            let mut ds = Dataset::new("wells", GeometryType::Point, Vec::new());
            ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
            ds.zm_dropped = lost;
            let id = crate::cmd::layer::add_dataset(&mut s, ds);
            s.run("select.rows", &json!({"layer": id, "rows": [0]})).unwrap();
            s.run("edit.copy", &Value::Null).unwrap();
            assert_eq!(s.clipboard.as_ref().map(|c| c.data.zm_dropped), Some(lost));
            s.run("select.layerFromSelection", &json!({"layer": id})).unwrap();
            assert_eq!(s.map().layers.iter().filter(|l| l.dataset.zm_dropped).count(), if lost { 2 } else { 0 });
        }
    }

    /// Copied features' text has their properties in the layer's fields' order, so what reads it
    /// (a paste as a new layer, GDAL) has them in that order (#4196).
    #[test]
    fn copied_text_has_the_layers_field_order() {
        let mut s = Session::new(crate::sample::world_project());
        let names = ["name", "zeta", "Beta", "alpha"];
        let mut ds = Dataset::new("fields", GeometryType::Point, names.map(|n| rustgis_data::Field::new(n, FieldType::Integer)).to_vec());
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), (1..=4).map(Attr::Int).collect());
        let id = crate::cmd::layer::add_dataset(&mut s, ds);
        s.run("select.rows", &json!({"layer": id, "rows": [0]})).unwrap();
        let copied = s.run("edit.copy", &Value::Null).unwrap();
        let text = copied["text"].as_str().unwrap();
        assert!(text.contains(r#""properties":{"name":1,"zeta":2,"Beta":3,"alpha":4}"#), "{text}");
    }

    #[test]
    fn mixed_shape_paste_reports_skipped_rows() {
        use rustgis_geom::Coord;
        for surface in [false, true] {
            for lossy in [false, true] {
                let (mut s, _, _file) = crate::cmd::select::point_fixture().unwrap();
                s.run("layer.template", &json!({"template":"points","name":"Target"})).unwrap();
                let target = s.active_layer.unwrap();
                if surface {
                    s.run("edit.elevation", &json!({"mode":"surface","surface":"image"})).unwrap();
                }
                let mut data = Dataset::new("mixed", GeometryType::None, Vec::new());
                data.push(Some(Geometry::Point(Coord::new(10.015, 45.995))), Vec::new());
                if lossy {
                    data.push(Some(Geometry::Line(vec![vec![Coord::new(10., 46.), Coord::new(10.01, 45.99)]])), Vec::new());
                }
                s.clipboard = Some(Clipboard { data });
                let mark = s.notice_mark();
                let params = json!({"layer":target});
                let out = if surface {
                    let read = super::super::reads::read_ahead(&mut s, "edit.paste", &params)
                        .unwrap()
                        .run(&crate::analysis::control::Control::new())
                        .unwrap();
                    super::super::reads::read_land(&mut s, read).unwrap()
                } else {
                    s.run("edit.paste", &params).unwrap()
                };
                assert_eq!(out["pasted"], 1);
                let losses: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss().is_some()).collect();
                assert_eq!(losses.len(), usize::from(lossy), "{:?}", s.notices_since(mark));
                if lossy {
                    assert_eq!(losses[0].loss(), Some(LossCode::DroppedFeature));
                    assert!(losses[0].text.contains("1 feature") && losses[0].text.contains("Target"));
                }
            }
        }
    }

    #[test]
    fn sparse_geojson_is_bounded_for_ordinary_paste_and_paste_special() {
        let features: Vec<_> = (0..1800)
            .map(|i| json!({"type":"Feature","geometry":{"type":"Point","coordinates":[0,0]},"properties":{format!("f{i}"):i}}))
            .collect();
        let text = json!({"type":"FeatureCollection","features":features}).to_string();
        for command in ["edit.paste", "edit.pasteSpecial"] {
            let mut s = Session::new(crate::Project::default());
            s.run("layer.template", &json!({"template":"points","name":"Target"})).unwrap();
            let target = s.active_layer.unwrap();
            let undo = s.undo_depth();
            let layers = s.map().layers.len();
            let error = s.run(command, &json!({"text":text})).unwrap_err();
            assert!(error.contains("paste fewer features"), "{command}: {error}");
            assert!(s.map().layer(target).unwrap().dataset.features.is_empty());
            assert_eq!(s.map().layers.len(), layers);
            assert_eq!(s.undo_depth(), undo);
            let small = json!({"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]},"properties":{"name":"small"}}).to_string();
            let result = s.run(command, &json!({"text":small})).unwrap();
            assert_eq!(result["pasted"], 1);
        }
    }

    /// A paste that would need ids past the largest there is is refused, with nothing pasted,
    /// rather than giving pasted features one id between them.
    #[test]
    fn a_paste_with_no_ids_left_is_refused() {
        let mut s = Session::new(crate::sample::world_project());
        let id = s.map().layer_by_name("Cities").unwrap().id;
        s.run("select.rows", &json!({"layer": id, "rows": [0, 1]})).unwrap();
        s.run("edit.copy", &Value::Null).unwrap();
        let ds = &mut s.map_mut().layer_mut(id).unwrap().dataset;
        let fields = ds.fields.len();
        // One id left below `i64::MAX`, the largest a GeoPackage or PostGIS feature can have.
        let top = i64::MAX.unsigned_abs() - 2;
        ds.features.push_parts(top, None, vec![Attr::Null; fields]);
        let before = s.map().layer(id).unwrap().dataset.features.len();
        let refused = s.run("edit.paste", &json!({"layer": id})).unwrap_err();
        assert!(refused.contains("no ids are left"), "{refused}");
        assert_eq!(s.map().layer(id).unwrap().dataset.features.len(), before);
        // A polygon and a point pasted into a polygon layer with room for one id: the point is
        // left out, as ever, and the polygon takes the one id left.
        let countries = s.map().layer_by_name("Countries").unwrap().id;
        let ds = &mut s.map_mut().layer_mut(countries).unwrap().dataset;
        let fields = ds.fields.len();
        ds.features.push_parts(top, None, vec![Attr::Null; fields]);
        let mixed = r#"{"type":"FeatureCollection","features":[
            {"type":"Feature","properties":{},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}},
            {"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[0.5,0.5]}}]}"#;
        let pasted = s.run("edit.paste", &json!({"layer": countries, "text": mixed})).unwrap();
        assert_eq!(pasted["pasted"], 1, "{pasted}");
        assert!(s.map().layer(countries).unwrap().dataset.features.iter().any(|f| f.id == top + 1));
        // With room for them, they paste.
        s.map_mut().layer_mut(id).unwrap().dataset.features.retain_rows(|r| r.id() != top);
        s.run("edit.paste", &json!({"layer": id})).unwrap();
    }

    #[test]
    fn a_moment_pasted_into_a_date_field_keeps_its_day() {
        // 00:30 at +02:00 is the evening before in UTC: the day shown is kept.
        let t = rustgis_data::DateTime::parse("2026-03-05T00:30:00+02:00").unwrap();
        assert_eq!(coerce(&Attr::DateTime(t), FieldType::Date), (Attr::Date(t.date()), Cut::Time));
        assert_eq!(t.date().to_string(), "2026-03-05");
        assert_eq!(coerce(&Attr::Text("2026-03-05".into()), FieldType::Date).0.to_string(), "2026-03-05");
        assert!(coerce(&Attr::Text("soon".into()), FieldType::Date).0.is_null());
        assert_eq!(coerce(&Attr::Text("<null>".into()), FieldType::Text), (Attr::Text("<null>".into()), Cut::None));
        // A date is no yes/no or number: null, which paste counts and says.
        for ty in [FieldType::Boolean, FieldType::Integer, FieldType::Double] {
            assert_eq!(coerce(&Attr::DateTime(t), ty), (Attr::Null, Cut::None), "{ty:?}");
        }
    }

    #[test]
    fn a_number_pasted_into_a_whole_number_field_says_what_it_cut() {
        assert_eq!(coerce(&Attr::Text("2".into()), FieldType::Integer), (Attr::Int(2), Cut::None));
        assert_eq!(coerce(&Attr::Text("2.5".into()), FieldType::Integer), (Attr::Int(2), Cut::Fraction));
        assert_eq!(coerce(&Attr::Float(2.5), FieldType::Integer), (Attr::Int(2), Cut::Fraction));
        assert_eq!(coerce(&Attr::Text("1e30".into()), FieldType::Integer), (Attr::Null, Cut::Range));
    }
}
