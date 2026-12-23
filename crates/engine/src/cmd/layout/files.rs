//! Importing layout files.

use super::*;

pub(crate) fn import(s: &mut Session, text: &str) -> CmdResult {
    if text.len() as u64 > MAX_LAYOUT {
        return Err("the layout file is too large".into());
    }
    // A newer format, or a capability this release doesn't know, is refused by name rather than
    // read without what it adds (#2277). A file without a header is a legacy layout.
    crate::project::check_format(text, "layout")?;
    let mut l: Layout = serde_json::from_str(text).map_err(|e| format!("not a RustGIS layout: {e}"))?;
    // Refused before anything is said of it.
    if s.project.layouts.len() >= crate::project::MAX_LAYOUTS {
        return Err(format!("a project holds at most {} layouts; remove one first", crate::project::MAX_LAYOUTS));
    }
    let repairs = l.clamp();
    if !repairs.is_empty() {
        for (code, notice) in crate::project::layout_notices(&l.name, "while importing the layout file", 0, &[(l.name.clone(), repairs)]) {
            s.notify_loss(code, notice);
        }
    }
    s.say_styles_unread(repairs.styles_unread);
    s.say_halos_unread(&[(l.name.clone(), repairs.halos_unread)]);
    s.say_turns_dropped(&[(l.name.clone(), repairs.turns_dropped)]);
    s.say_class_texts_undrawn(l.elements.iter().filter(|e| e.kind.legend_has_class_texts()).count());
    let (name, cut) = unique_name(s, "Import Layout", "the layout file's name", &l.name);
    l.name = name;
    if let Some(cut) = cut {
        s.notify_loss(rustgis_data::loss::LossCode::ChangedCut, cut.into());
    }
    // Frames showing maps this project lacks show the active map instead.
    let fallback = s.map().name.clone();
    let names: Vec<String> = s.project.maps.iter().map(|m| m.name.to_ascii_lowercase()).collect();
    let mut swapped = 0usize;
    for e in &mut l.elements {
        if let ElementKind::MapFrame { map, .. } = &mut e.kind
            && !names.contains(&map.to_ascii_lowercase())
        {
            *map = fallback.clone();
            swapped = swapped.saturating_add(1);
        }
    }
    if swapped > 0 {
        s.notify_loss(
            rustgis_data::loss::LossCode::ChangedRepaired,
            crate::notice_text::NoticeText::format(
                "{name}: {n} map frame(s) showing a map this project lacks show \"{map}\" instead",
                [
                    ("name", crate::project::short_name(&l.name).into()),
                    ("n", swapped.to_string().into()),
                    ("map", crate::project::short_name(&fallback).into()),
                ],
            ),
        );
    }
    // A frame centred where its map can't place the point (a pole on Web Mercator) is said (#2684).
    // One notice for them all, counted.
    let unplaced: Vec<(Option<String>, String, Option<f64>)> =
        l.elements.iter().filter_map(|e| unplaced_center(&s.project.maps, &l, e.id)).map(|(name, lat)| (None, name, lat)).collect();
    if let Some(said) = unplaced_notice(std::slice::from_ref(&l.name), &unplaced) {
        s.notify(said, false);
    }
    let name = l.name.clone();
    s.project.layouts.push(l);
    let i = s.project.layouts.len() - 1;
    s.active_layout = Some(i);
    say_layout_text_statistics(s, i);
    Ok(json!({"layout": i, "name": name}))
}

/// Map frame `id` in `l` when its centre lies where its map's projection can't place it (a pole
/// on Web Mercator, whose poles are at infinity): its name and the latitude it's drawn centred
/// at instead, as [`rustgis_map::layout::frame_camera`] draws it (85° for a Mercator pole;
/// `None` when that can't be read back) (#2684). `None` when it's drawn where it's centred, or
/// `id` isn't a frame of one of `maps`.
pub(crate) fn unplaced_center(maps: &[rustgis_map::Map], l: &Layout, id: u32) -> Option<(String, Option<f64>)> {
    let e = l.element(id)?;
    let ElementKind::MapFrame { map, center, scale, .. } = &e.kind else { return None };
    let m = maps.iter().find(|m| m.name.eq_ignore_ascii_case(map))?;
    if rustgis_map::layout::frame_center_placed(m, *center) {
        return None;
    }
    let cam = rustgis_map::layout::frame_camera(m, *center, *scale, 0.0, 0.0);
    let drawn = m.to_lonlat_unnoted(cam.center).map(|c| (c.y * 100.0).round() / 100.0).filter(|y| y.is_finite());
    Some((e.name.clone(), drawn))
}

/// One notice for the map frames of `layouts` centred where their maps' projections can't show
/// them, with where each is drawn instead ([`unplaced_center`]): counted, the first five frames
/// and the first five layouts named. `None` for none (#2684).
///
/// Each frame is `(its layout, when named with it, its name, latitude)`: frames of several layouts
/// say which layout each is in.
pub(crate) fn unplaced_notice(layouts: &[String], frames: &[(Option<String>, String, Option<f64>)]) -> Option<String> {
    if frames.is_empty() {
        return None;
    }
    let at = |lat: &Option<f64>| match lat {
        Some(y) => format!("latitude {}", rustgis_map::symbology::fmt_num(*y)),
        None => "the map's view centre".to_string(),
    };
    let mut named = frames
        .iter()
        .take(5)
        .map(|(layout, name, lat)| match layout {
            Some(l) => format!("'{}' in '{}' at {}", crate::project::short_name(name), crate::project::short_name(l), at(lat)),
            None => format!("'{}' at {}", crate::project::short_name(name), at(lat)),
        })
        .collect::<Vec<_>>()
        .join(", ");
    if frames.len() > 5 {
        named.push_str(&format!(" and {} more", frames.len() - 5));
    }
    let mut owners = layouts.iter().take(5).map(|l| crate::project::short_name(l)).collect::<Vec<_>>().join(", ");
    if layouts.len() > 5 {
        owners.push_str(&format!(" and {} more", layouts.len() - 5));
    }
    Some(format!(
        "{owners}: {} map frame(s) are centred where their map's projection can't show the centre, and are drawn centred elsewhere: {named}",
        frames.len()
    ))
}

/// Says the frames on the active map now centred where its projection can't show the centre,
/// after a command changed that projection (`map.projection`, `map.navigation`, `map.viewMode`):
/// one counted notice for them all (#2711).
pub(crate) fn say_unplaced_on_active_map(s: &mut Session) {
    let name = s.map().name.clone();
    if let Some(said) = unplaced_in_layouts(&s.project.layouts, &s.project.maps, Some(&name)) {
        s.notify(said, false);
    }
}

/// The map frames of every layout centred where their map's projection can't show the centre,
/// those on the map named `only` alone when given, as one notice ([`unplaced_notice`]): what
/// opening a project and `map.projection` say (#2711).
pub(crate) fn unplaced_in_layouts(layouts: &[Layout], maps: &[rustgis_map::Map], only: Option<&str>) -> Option<String> {
    let (mut owners, mut frames): (Vec<String>, Vec<(Option<String>, String, Option<f64>)>) = (Vec::new(), Vec::new());
    for l in layouts {
        let on_map = |e: &&rustgis_map::layout::Element| match (&e.kind, only) {
            (ElementKind::MapFrame { map, .. }, Some(only)) => map.eq_ignore_ascii_case(only),
            _ => true,
        };
        let here: Vec<(String, Option<f64>)> = l.elements.iter().filter(on_map).filter_map(|e| unplaced_center(maps, l, e.id)).collect();
        if !here.is_empty() {
            owners.push(l.name.clone());
            frames.extend(here.into_iter().map(|(name, lat)| (Some(l.name.clone()), name, lat)));
        }
    }
    // One layout's frames need no layout beside each.
    if owners.len() == 1 {
        frames.iter_mut().for_each(|f| f.0 = None);
    }
    unplaced_notice(&owners, &frames)
}
