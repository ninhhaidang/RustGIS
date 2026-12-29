//! The key of a layer drawn by two variables at once (#5197): what `layout.addElement` and
//! `layout.update` read for one, and what they say of it.

use rustgis_map::layout::{
    BIVARIATE_CLASSES, BIVARIATE_SHOWS, BivariateKey, MAX_BIVARIATE_TEXT, bivariate_grid, bivariate_layer, bivariate_order_said,
    bivariate_said,
};

use super::*;

/// Keys read by `layout.addElement` for a bivariate key.
pub(in crate::cmd::layout) const ADD_BIVARIATE_KEYS: &[&str] = &[
    "layout",
    "kind",
    "frame",
    "x",
    "y",
    "w",
    "h",
    "background",
    "rotation",
    "layer",
    "xTitle",
    "yTitle",
    "xClasses",
    "yClasses",
    "shares",
    "color",
    "textSize",
];
/// The keys only a bivariate key reads.
pub(crate) const BIVARIATE_ONLY_KEYS: &[&str] = &["xTitle", "yTitle", "xClasses", "yClasses", "shares"];
const ONLY_BIVARIATE: &str = "only bivariate keys take xTitle, yTitle, xClasses, yClasses and shares";
/// What `layout.update` reads for one besides [`ADD_BIVARIATE_KEYS`]; `shadow`, which is refused
/// with the elements that cast none.
const UPDATE_BIVARIATE_KEYS: &[&str] = &["element", "name", "visible", "locked", "anchor", "shadow"];

/// The layer a bivariate key shows, by its name in `map`: the one `p` names, or else the top layer
/// the map shows that a key can show. Whether it fits is read with the axes' orders.
pub(in crate::cmd::layout) fn added_bivariate_layer(map: &Map, p: &Value) -> Result<String, String> {
    match given_layer_in(map, p, "a layer's name")?.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => map.layer_by_name(n).map(|l| l.name.clone()).ok_or_else(|| format!("no layer '{n}' in {}: {BIVARIATE_SHOWS}", map.name)),
        None => bivariate_layer(map).map(|l| l.name.clone()).ok_or_else(|| format!("no layer {} shows fits: {BIVARIATE_SHOWS}", map.name)),
    }
}

/// The order of an axis' classes `p` gives as `k`: a list of texts or numbers, low to high; empty
/// or null, the order they are found in.
fn axis_classes(p: &Value, k: &str) -> Result<Option<Vec<String>>, String> {
    let bad = || format!("{k} is a list of an axis' classes, low to high, {} at most", BIVARIATE_CLASSES.end());
    let list = match p.get(k) {
        None => return Ok(None),
        Some(Value::Null) => return Ok(Some(Vec::new())),
        Some(v) => v.as_array().filter(|list| list.len() <= *BIVARIATE_CLASSES.end()).ok_or_else(bad)?,
    };
    let text = |v: &Value| match v {
        Value::String(s) => crate::cmd::within(k, "an axis' class", s.trim(), MAX_BIVARIATE_TEXT),
        // 2.0 names the class "2".
        Value::Number(n) => Ok(n.as_i64().map(|i| i.to_string()).or_else(|| n.as_f64().map(|v| v.to_string())).unwrap_or_default()),
        _ => Err(bad()),
    };
    list.iter().map(text).collect::<Result<_, _>>().map(Some)
}

/// `key` with what `p` gives of its own options, checked against the frame's map where they name
/// its layer or classes, and what to say of what the change drops.
fn bivariate_params(
    s: &Session,
    l: &Layout,
    p: &Value,
    mut key: BivariateKey,
    new: bool,
) -> Result<(BivariateKey, Option<String>), String> {
    for k in ["x", "y"] {
        if p.get(k).is_some_and(Value::is_string) {
            return Err(format!("{k} is a place on the page, in mm: an axis' title goes in \"{k}Title\""));
        }
    }
    for (k, title) in [("xTitle", &mut key.x_title), ("yTitle", &mut key.y_title)] {
        if let Some(t) = given_name(p, k, "text")? {
            *title = crate::cmd::within(k, "an axis' title", t.trim(), MAX_BIVARIATE_TEXT)?;
        }
    }
    match p.get("shares").filter(|v| !v.is_null()) {
        Some(Value::Bool(v)) => key.shares = *v,
        Some(_) => return Err("shares is true or false".into()),
        None => {}
    }
    if p.get("color").is_some() {
        key.color = given_color(p, "color")?;
    }
    if let Some(v) = text_size_param(p, "textSize", COLORBAR_TEXT_PT)? {
        key.text_size = v;
    }
    let (x_classes, y_classes) = (axis_classes(p, "xClasses")?, axis_classes(p, "yClasses")?);
    let mut dropped = None;
    // The frame's map is read only for a layer or an order given: a key whose layer or map is gone
    // still takes its other changes.
    if new || gives(p, "layer") || x_classes.is_some() || y_classes.is_some() {
        let map = frame_map(s, l, key.frame)?;
        let moved = gives(p, "layer");
        if new || moved {
            key.layer = added_bivariate_layer(&*frame_shown(s, l, key.frame)?, p)?;
        }
        let layer = map.layer_by_name(&key.layer).ok_or_else(|| format!("no layer '{}' in {}: {BIVARIATE_SHOWS}", key.layer, map.name))?;
        bivariate_grid(layer, &[], &[])?;
        // Another layer's classes can be others: an order that doesn't name them goes with the layer
        // it was given for.
        let mut lost = Vec::new();
        if moved && x_classes.is_none() && bivariate_grid(layer, &key.x_classes, &[]).is_err() {
            key.x_classes.clear();
            lost.push("xClasses");
        }
        if moved && y_classes.is_none() && bivariate_grid(layer, &[], &key.y_classes).is_err() {
            key.y_classes.clear();
            lost.push("yClasses");
        }
        if !lost.is_empty() {
            let lost = lost.join(" and ");
            dropped = Some(format!("the bivariate key drops its {lost}, which don't name the classes of '{}'", layer.name));
        }
        key.x_classes = x_classes.unwrap_or(key.x_classes);
        key.y_classes = y_classes.unwrap_or(key.y_classes);
        bivariate_grid(layer, &key.x_classes, &key.y_classes)?;
    }
    Ok((key, dropped))
}

/// A new bivariate key as `layout.addElement` takes it.
pub(in crate::cmd::layout) fn new_bivariate(s: &Session, l: &Layout, p: &Value) -> Result<BivariateKey, String> {
    bivariate_params(s, l, p, BivariateKey::new(frame_of(l, p)?, String::new()), true).map(|(key, _)| key)
}

/// The bivariate key `id` of layout `li` as `layout.update` changes it, and what to say of it;
/// `None` for another element, which takes none of its options.
pub(in crate::cmd::layout) fn bivariate_update(
    s: &Session,
    p: &Value,
    li: usize,
    id: u32,
) -> Result<Option<(BivariateKey, Option<String>)>, String> {
    let l = s.project.layouts.get(li).ok_or("no layout")?;
    let Some(ElementKind::Bivariate(key)) = l.element(id).map(|e| &e.kind) else {
        return if BIVARIATE_ONLY_KEYS.iter().any(|k| gives(p, k)) { Err(ONLY_BIVARIATE.into()) } else { Ok(None) };
    };
    // Its frame stays the one it was added to, as a colorbar's does.
    let added = ADD_BIVARIATE_KEYS.iter().filter(|k| !matches!(**k, "kind" | "frame"));
    only_reads(p, "a bivariate key", added.chain(UPDATE_BIVARIATE_KEYS))?;
    bivariate_params(s, l, p, key.clone(), false).map(Some)
}

/// Refuses a bivariate key's options for another `kind` of element added.
pub(in crate::cmd::layout) fn only_bivariate(p: &Value, kind: &str) -> Result<(), String> {
    if kind != "bivariate" && BIVARIATE_ONLY_KEYS.iter().any(|k| gives(p, k)) { Err(ONLY_BIVARIATE.into()) } else { Ok(()) }
}

/// Whether `p` changes what a bivariate key draws in its cells, or the room it has for its texts.
pub(in crate::cmd::layout) fn changes_bivariate(p: &Value) -> bool {
    p.get("layer").is_some() || p.get("textSize").is_some() || BIVARIATE_ONLY_KEYS.iter().any(|k| p.get(*k).is_some())
}

/// Says what bivariate key `id` of layout `li`, added or changed by `p`, draws otherwise than asked:
/// its empty cells, the shares it can't write, or the placeholder it is while its layer can't be
/// shown; and, when `p` gives a layer or an order, or adds the key, the order its words are in for
/// want of one.
pub(in crate::cmd::layout) fn say_bivariate(s: &mut Session, li: usize, id: u32, p: &Value) {
    let said = s.project.layouts.get(li).and_then(|l| {
        let e = l.element(id)?;
        let ElementKind::Bivariate(key) = &e.kind else { return None };
        let layer = frame_map(s, l, key.frame).ok().and_then(|m| m.layer_by_name(&key.layer));
        let named = p.get("kind").is_some() || ["layer", "xClasses", "yClasses"].iter().any(|k| p.get(*k).is_some());
        let order = layer.filter(|_| named).and_then(|l| bivariate_order_said(l, key, &e.name));
        Some((bivariate_said(layer, key, &e.name), order))
    });
    let Some((said, order)) = said else { return };
    for note in said {
        s.say_warning(note);
    }
    if let Some(order) = order {
        s.notify(order, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plan of `layout.update` binds the layer the key will read: the default one for `""`.
    #[test]
    fn a_plan_binds_the_layer_an_update_reads() {
        let mut s = Session::new(crate::sample::world_project());
        for layer in ["Countries", "Cities"] {
            let two = "case when length(name) < 7 then '1' else '2' end || '-' || case when name < 'K' then '1' else '2' end";
            s.run("layer.symbology", &json!({"layer": layer, "type": "unique", "expression": two})).unwrap();
        }
        s.run("layout.new", &json!({"name": "L", "template": "map"})).unwrap();
        let default = bivariate_layer(s.map()).unwrap();
        let (default, first) = (default.name.clone(), default.id);
        let other = if default == "Cities" { "Countries" } else { "Cities" };
        let id = s.run("layout.addElement", &json!({"kind": "bivariate", "layer": other})).unwrap()["element"].clone();
        let own = s.map().layer_by_name(other).unwrap().id;
        for (given, bound) in [
            (json!({"layer": "", "xClasses": ["2", "1"]}), first),
            (json!({"layer": other, "xClasses": ["2", "1"]}), own),
            // Its own layer's classes are read to put them back in their usual order.
            (json!({"yClasses": null}), own),
        ] {
            let mut p = given.clone();
            p["element"] = id.clone();
            let inputs = update_inputs(&crate::cmd::InputSource::input_context(&s), &p).unwrap();
            assert_eq!(inputs.layers, [(s.map().instance_id(), bound)], "{given:?}");
        }
        s.run("layout.update", &json!({"element": id, "layer": ""})).unwrap();
        let ElementKind::Bivariate(key) = &s.project.layouts[0].element(id.as_u64().unwrap() as u32).unwrap().kind else { panic!("a key") };
        assert_eq!(key.layer, default);
    }
}
