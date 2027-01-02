//! View tab (Link Views, Thumbnail, Animation, Profile Viewing, Workflow Manager), Home and Data
//! (Infographics, Offline, Feature Cache) and Help (Diagnostic Monitor) commands.

use base64::Engine;
use rustgis_data::{Geometry, GeometryType};
use rustgis_geom::{Coord, Extent};
use rustgis_map::view::Keyframe;
use serde_json::{Value, json};

use super::{b, f, ps};
use crate::project::{AreaConflict, ConflictKind, Job, OfflineArea, Project};
use crate::{CmdResult, CommandSpec as C, Session};

/// Removes every Shapefile index not in use and says what it freed, what stayed and why, and which
/// cache folder it couldn't empty.
fn empty_indexes(s: &mut Session, _p: &Value) -> CmdResult {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let e = rustgis_data::source::shp::empty_index_cache();
        if e.folders == 0 && !e.failed.is_empty() {
            return Err(format!("couldn't empty the Shapefile index cache: {}", e.failed.join("; ")));
        }
        for (text, error) in empty_notices(&e) {
            s.notify(text, error);
        }
        Ok(json!({
            "removed": e.removed, "freedBytes": e.removed_bytes, "inUse": e.in_use, "inUseBytes": e.in_use_bytes,
            "keptBytes": e.kept_bytes, "failed": e.failed,
        }))
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = s;
        Err("the browser keeps no Shapefile index cache".to_string())
    }
}

/// What emptying the Shapefile index cache has to tell the user beyond its counts, each with
/// whether it is an error: nothing when all went.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn empty_notices(e: &rustgis_data::source::shp::Emptied) -> Vec<(String, bool)> {
    let size = |bytes: u64| {
        if bytes < 1024 * 1024 { format!("{:.1} KB", bytes as f64 / 1024.0) } else { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
    };
    let mut notices: Vec<(String, bool)> = e.failed.iter().map(|f| (format!("Shapefile index cache: couldn't empty {f}"), true)).collect();
    if e.in_use > 0 {
        let what = if e.in_use == 1 { "1 index".to_string() } else { format!("{} indexes", e.in_use) };
        notices.push((
            format!("Shapefile index cache: {what} in use by open layers or another RustGIS window kept ({})", size(e.in_use_bytes)),
            false,
        ));
    }
    if e.kept_bytes > 0 {
        notices.push((
            format!("Shapefile index cache: {} of files not removed (no readable lease, or refused by the system)", size(e.kept_bytes)),
            false,
        ));
    }
    notices
}

fn now() -> f64 {
    web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// The most lines `profile.alongSelected` profiles.
const MAX_PROFILED_LINES: usize = 50;

/// Separates in-memory cache controls from commands that read or remove files on disk.
pub fn commands() -> Vec<C> {
    vec![
        C::new("view.linkViews", "Link Views", "View › Link", |s, p| {
            s.project.link_views = b(p, "on").unwrap_or(!s.project.link_views);
            if s.project.link_views {
                s.sync_linked_views();
            }
            Ok(json!({"linked": s.project.link_views}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"on"?: bool}"#),
        C::new("project.thumbnail", "Create Thumbnail", "Publish › Thumbnail", |s, p| {
            let t = thumbnail(s, p)?;
            s.project.thumbnail = t;
            Ok(json!({"thumbnail": s.project.thumbnail.is_some()}))
        }).inputs(thumbnail_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"create"?: bool (from the map view), "image"?: base64 PNG/JPEG, "path"?: image file, "clear"?: bool}"#),
        C::new("map.thumbnail", "Map Thumbnail", "Publish › Thumbnail", |s, p| {
            let t = thumbnail(s, p)?;
            s.map_mut().thumbnail = t;
            Ok(json!({"thumbnail": s.map().thumbnail.is_some()}))
        }).inputs(thumbnail_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .params(r#"{"create"?: bool, "image"?: base64 PNG/JPEG, "path"?: image file, "clear"?: bool}"#),
        // Workflow Manager.
        C::new("job.new", "Workflow Manager", "View › Windows", |s, p| {
            let name = ps(p, "name").map(str::trim).filter(|n| !n.is_empty()).ok_or("name is required")?.chars().take(200).collect();
            if s.project.jobs.len() >= 1000 {
                return Err("a project keeps at most 1000 jobs; remove finished ones first".into());
            }
            let id = s.project.jobs.iter().map(|j| j.id).max().unwrap_or(0).saturating_add(1);
            let extent = if b(p, "viewExtent").unwrap_or(false) { Some(view_extent(s)) } else { None };
            let t = now();
            s.project.jobs.push(Job {
                id,
                name,
                description: ps(p, "description").unwrap_or("").chars().take(4000).collect(),
                status: "new".into(),
                assigned: ps(p, "assigned").unwrap_or("").chars().take(200).collect(),
                extent,
                created: t,
                updated: t,
            });
            Ok(json!({"job": id}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": string, "description"?, "assigned"?, "viewExtent"?: bool (the job covers the map view)}"#),
        C::new("job.update", "Update Job", "View › Windows", |s, p| {
            let id = p.get("job").and_then(Value::as_u64).ok_or("job is required")?;
            let status = ps(p, "status").map(str::to_string);
            if status.as_deref().is_some_and(|st| !matches!(st, "new" | "in progress" | "on hold" | "done")) {
                return Err("status is new, in progress, on hold or done".into());
            }
            let j = s.project.jobs.iter_mut().find(|j| u64::from(j.id) == id).ok_or_else(|| format!("no job {id}"))?;
            if let Some(st) = status {
                j.status = st;
            }
            if let Some(a) = ps(p, "assigned") {
                j.assigned = a.chars().take(200).collect();
            }
            if let Some(d) = ps(p, "description") {
                j.description = d.chars().take(4000).collect();
            }
            j.updated = now();
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"job": id, "status"?: "new"|"in progress"|"on hold"|"done", "assigned"?, "description"?}"#),
        C::new("job.remove", "Delete Job", "View › Windows", |s, p| {
            let id = p.get("job").and_then(Value::as_u64).ok_or("job is required")?;
            let before = s.project.jobs.len();
            s.project.jobs.retain(|j| u64::from(j.id) != id);
            if s.project.jobs.len() == before { Err(format!("no job {id}")) } else { Ok(Value::Null) }
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"job": id}"#),
        // Animation.
        C::new("animation.add", "Add Keyframe", "View › Animation", |s, p| {
            let c = s.map().center_lonlat();
            // The view's bearing and pitch too, which the animation turns and tilts between (#4497).
            let cam = s.map().camera;
            let k = Keyframe {
                center: c,
                scale: s.scale(),
                seconds: f(p, "seconds").unwrap_or(2.0).clamp(0.1, 600.0),
                bearing: Some(cam.bearing),
                pitch: Some(cam.pitch),
            };
            let m = s.map_mut();
            if m.animation.len() >= 500 {
                return Err("an animation has at most 500 keyframes".into());
            }
            m.animation.push(k);
            Ok(json!({"keyframes": m.animation.len()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"seconds"?: time from the previous keyframe}"#),
        C::new("animation.remove", "Remove Keyframe", "View › Animation", |s, p| {
            let m = s.map_mut();
            match p.get("index").and_then(Value::as_u64) {
                Some(i) if (i as usize) < m.animation.len() => {
                    m.animation.remove(i as usize);
                }
                Some(i) => return Err(format!("no keyframe {i}")),
                None if b(p, "all").unwrap_or(false) => m.animation.clear(),
                None => {
                    m.animation.pop().ok_or("the map has no keyframes")?;
                }
            }
            Ok(json!({"keyframes": m.animation.len()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"index"?: number (the last one when omitted), "all"?: bool}"#),
        C::new("animation.export", "Export Animation", "View › Animation", |s, p| super::exports::write_here(s, p, "animation.export"))
        .inputs(map_render_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
        .export("Export Animation", animation_work)
        .view()
        .params(r#"{"path": "*.zip", "fps"?: 1..30, "width"?: px (64 to 1920, 640 by default), "height"?: px (64 to 1080, 400 by default)} (a value outside its range is refused; the map view at its current size, at each keyframe's centre, scale, bearing and pitch, is fitted into each frame, as share.exportMap does)"#),
        // Profiles.
        C::new("profile.create", "Create Profile", "View › Profile Viewing", |s, p| {
            let pts = create_profile_points(p)?;
            profile(s, p, &pts, "Create Profile")
        }).read_ahead("Create Profile", true, |s, p, _| Ok(profile_ahead(s, "profile.create", p).into()))
        .roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"layer": elevation raster name|id, "points": [[lon, lat], …] (at most 10000 points), "samples"?: whole number 2 to 10000 (default 200; above 10000 is capped at 10000, with a notice)}"#),
        C::new("profile.autoComplete", "Auto-complete Profile", "View › Profile Viewing", |s, p| {
            let path = auto_complete_path(s, p)?;
            profile(s, p, &path, "Auto-complete Profile")
        }).read_ahead("Auto-complete Profile", true, |s, p, _| Ok(profile_ahead(s, "profile.autoComplete", p).into()))
        .roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"layer": elevation raster name|id, "samples"?: whole number 2 to 10000 (default 200; above 10000 is capped at 10000, with a notice), "points": [[lon, lat], [lon, lat]] (a start and a direction)}"#),
        C::new("profile.crossSection", "Cross Section", "View › Profile Viewing", |s, p| {
            let path = cross_section_path(p)?;
            profile(s, p, &path, "Cross Section")
        }).read_ahead("Cross Section", true, |s, p, _| Ok(profile_ahead(s, "profile.crossSection", p).into()))
        .roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(
            r#"{"layer": elevation raster name|id, "samples"?: whole number 2 to 10000 (default 200; above 10000 is capped at 10000, with a notice), "points": [[lon, lat], [lon, lat]] (the line crossed), "at"?: 0..1 along it, "width"?: metres}"#,
        ),
        C::new("profile.alongLine", "Profile Along a Line", "View › Profile Viewing", |s, p| {
            let SelectedLines { lines, .. } = resolve_profile_lines(s, p, false)?;
            let first = lines.into_iter().next().ok_or("no line")?;
            profile(s, p, &first, "Profile Along a Line")
        }).read_ahead("Profile Along a Line", true, |s, p, _| Ok(profile_ahead(s, "profile.alongLine", p).into()))
        .inputs(profile_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"layer": elevation raster name|id, "samples"?: whole number 2 to 10000 (default 200; above 10000 is capped at 10000, with a notice), "lines": line layer, "row"?: number (the first selected when omitted)}"#),
        C::new("profile.alongSelected", "Profile Along Selected Lines", "View › Profile Viewing", |s, p| {
            let (samples, clamped_samples) = profile_samples(p)?;
            let SelectedLines { lines, total_usable, unplaced, .. } = resolve_profile_lines(s, p, true)?;
            let profiled: Vec<&[Coord]> = lines.iter().take(MAX_PROFILED_LINES).map(Vec::as_slice).collect();
            // The ground under all of them read once, and said once.
            let r = ground(s, p, &profiled, "Profile Along Selected Lines")?;
            let read: Vec<(Value, (usize, usize))> = profiled.iter().map(|l| profile_on(&r, samples, l)).collect::<Result<_, _>>()?;
            // The lines past the first 50 get no profile, and that is said (#1896).
            if total_usable > MAX_PROFILED_LINES {
                s.notify_loss(
                    rustgis_data::loss::LossCode::DroppedOverLimit,
                    format!("Profile Along Selected Lines: the first {MAX_PROFILED_LINES} of the {total_usable} lines are profiled").into(),
                );
            }
            say_profile_samples(s, "Profile Along Selected Lines", clamped_samples);
            let of_all = read.iter().fold((0, 0), |(none, of), (_, n)| (none + n.0, of + n.1));
            let along = if read.len() == 1 { "the line" } else { "the lines" };
            let out = read.into_iter().map(|(out, _)| out).collect();
            // What has no elevation, points and whole lines, in one notice.
            let unplaced = (unplaced > 0)
                .then(|| format!("{unplaced} line(s) have a place that can't be given in longitude/latitude, so they get no profile"));
            let said: Vec<String> = no_elevation(s, p, along, of_all, SUMMARY_LEAVES_OUT).into_iter().chain(unplaced).collect();
            say_missing(s, "Profile Along Selected Lines", &said);
            Ok(Value::Array(out))
        }).read_ahead("Profile Along Selected Lines", true, |s, p, _| Ok(profile_ahead(s, "profile.alongSelected", p).into()))
        .inputs(profile_inputs).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"layer": elevation raster name|id, "samples"?: whole number 2 to 10000 (default 200; above 10000 is capped at 10000, with a notice), "lines": line layer}"#),
        // Infographics and diagnostics.
        C::new("info.infographic", "Infographics", "Home › Inspect", infographic).roles(&[]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"layer"?: name|id (every visible feature layer when omitted)}"#),
        C::new("info.chart", "Chart a Layer", "Home › Inspect", super::info_chart::run)
            .scoped_read(crate::ScopedRead::Native)
            .read_ahead("Chart a Layer", false, |s, p, _| Ok(super::info_chart::chart_ahead(s, p).into()))
            .roles(&[]).effects(crate::policy::Effects::NONE)
            .view()
            .params(r#"{"layer"?: name|id (default: the active layer), "form"?: "bar" (default) | "scatter" (requires numeric x and y, no group, statistic, field or bars), "x"?: horizontal field, "y"?: vertical field, "group"?: required for bars, the field with a bar per value (refused, with the way out, when it has more distinct values than this computer can tally), "statistic"?: "count"|"sum"|"mean"|"min"|"max" (default: count), "field"?: the numeric field the statistic is of (needed unless it counts; of fields of one name, the first, as "group"), "scope"?: "layer" (the whole layer, the default) | "view" (only the features in view), "bars"?: the most bars, 1 to 100 (default 20)} → scatter: {layer, layerId, form, x, y, scope, extent, features, points: up to 4096 finite [x,y] pairs, skipped: rows without a finite pair}, bars: {layer, layerId, group, field (null for a count), statistic, scope, extent ([minLon, minLat, maxLon, maxLat] of the view read, null for the whole layer), features (those read: the ones the layer's definition query keeps, in the scope; every one in the scope when the query doesn't read, said in a notice), bars: [{label, value}] (the largest first; with more values than "bars", the first "bars" - 1 and then an "Other" bar for the rest, last even when it is larger; "(blank)" for no value), noNumber (features with no number in the field, left out and said in a notice), outOfRange (bars whose statistic is past a number's range, left out and said in a notice)}"#),
        C::new("info.diagnostics", "Diagnostic Monitor", "Help › Performance", |s, _| Ok(diagnostics(s))).roles(&[]).effects(crate::policy::Effects::NONE).view(),
        // Offline areas.
        C::new("offline.download", "Download Map", "Data › Offline", offline_download).roles(&[]).effects(crate::policy::Effects::NONE)
            .params(r#"{"name"?: string, "extent"?: [minLon, minLat, maxLon, maxLat] (the map view when omitted)}"#),
        {
            let command = C::new("offline.package", "Package for the Field", "Data › Offline", |s, p| {
                let written = s.notice_mark();
                let path = super::ps(p, "path").ok_or("path is required")?.to_string();
                // Refused before the package, and its offline area, are made.
                if s.downloads_files() {
                    return Err(format!(
                        "{path}: the web app can't write a field package to a path, from a script or the Assistant either; use Package for the Field on the ribbon, which downloads it"
                    ));
                }
                super::field::not_the_project(s, std::path::Path::new(&path))?;
                let had = s.project.offline_areas.len();
                let (area, bytes, notes) = super::field::package_output(s, p)?;
                if let Err(e) = rustgis_data::io::write_atomic(std::path::Path::new(&path), &bytes) {
                    super::field::forget_new_areas(s, had);
                    return Err(super::exports::io_error(&e, &path));
                }
                for note in notes { s.say(note); }
                // A return written spends its package (only a field project's own identity).
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let spent = super::field::spent_package(s);
                    super::field::spend(s, spent);
                }
                s.retain_written_notices(written);
                Ok(super::field::packaged(&path, &area, bytes.len()))
            })
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files));
            #[cfg(not(target_arch = "wasm32"))]
            let command = command.export("Package for the Field", super::field::export_work);
            command.params(r#"{"path": "*.rgisfield", "name"?: offline area name, "extent"?: [minLon, minLat, maxLon, maxLat], "legacyReturn"?: "native User only: send an old ID-less field project saved as a plain project; its return requires explicit legacyArea confirmation at home"}"#)
        },
        C::new("offline.bringBack", "Bring Back Edits", "Data › Offline", super::field::bring_back)
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .params(r#"{"path"?: "*.rgisfield", "data"?: base64 of one, "legacyArea"?: "native User only: explicitly verified home offline area for an entirely ID-less legacy return; cannot override any present or incomplete identity"}"#)
            // Writes layer by layer, so one refused at a later layer has written those before.
            .atomic(),
        C::new("offline.keepRows", "Keep Field Package Rows", "Data › Offline", super::field_changes::keep_rows)
            .read_ahead("Keep Field Package Rows", false, |s, _, _| Ok(super::field_changes::keep_ahead(s).into()))
            .roles(&[])
            .effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .view(),
        C::new("offline.sync", "Sync", "Data › Offline", offline_sync).roles(&[]).effects(crate::policy::Effects::NONE).params(r#"{"name": offline area}"#).atomic(),
        C::new("offline.remove", "Remove", "Data › Offline", |s, p| {
            let n = ps(p, "name").ok_or("name is required")?;
            let ai = s.project.offline_areas.iter().position(|a| a.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no offline area '{n}'"))?;
            let named = super::layout::maps_layouts_name(&s.project);
            let area = s.project.offline_areas.remove(ai);
            let kept = offline_map_index(&s.project, &area);
            // A copy kept as the only map is no longer the area's: neither its saved association
            // nor its title may still claim the area that is gone.
            for m in &mut s.project.maps {
                if !area.id.is_empty() && m.offline_area_id.as_deref() == Some(area.id.as_str()) {
                    m.offline_area_id = None;
                }
            }
            let mut gone = None;
            if let Some(i) = kept
                && s.project.maps.len() > 1
            {
                gone = Some(s.project.maps.remove(i).name);
                // The active map stays the same map; if it was the removed one, a neighbour.
                let a = s.project.active_map;
                s.project.active_map = if a > i { a - 1 } else { a.min(s.project.maps.len().saturating_sub(1)) };
                if a == i {
                    s.active_layer = s.map().layers.first().map(|l| l.id);
                }
            } else if let Some(m) = kept.and_then(|i| s.project.maps.get_mut(i))
                && m.name.eq_ignore_ascii_case(&offline_map_name(&area.name))
            {
                let old = std::mem::replace(&mut m.name, format!("{} (kept)", area.name));
                let kept = m.name.clone();
                // Layouts, presentations and other areas made from it follow, as on a rename.
                super::navigate::follow_renamed_map(s, &old, &kept);
                s.notify(format!("The offline area's map was the only one, so it was kept as '{kept}'"), false);
            }
            super::layout::say_map_texts(s, &named);
            if let Some(gone) = gone {
                super::navigate::detach_published(s, &gone);
                super::presentation::say_pages_without_their_map(s, super::presentation::PagesOf::Map(&gone));
            }
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": offline area}"#),
        C::new("offline.conflicts", "Conflicts", "Data › Offline", |s, p| {
            let ai = area_index(s, p)?;
            let a = s.project.offline_areas.get(ai).ok_or("no such area")?;
            let listed = json!({"area": a.name, "map": a.map, "state": s.state(), "conflicts": a.conflicts.iter().enumerate().map(|(i, c)| conflict_json(i, c)).collect::<Vec<_>>()});
            // JSON has no NaN or infinity: such a kept value, or a shape with such a coordinate, is
            // listed as null, and said.
            let nulled = a.conflicts.iter().flat_map(|c| &c.values).filter(|(_, v)| v.is_non_finite()).count()
                + a.conflicts.iter().filter(|c| c.geometry.as_ref().is_some_and(|g| !g.is_finite())).count();
            if nulled > 0 {
                let area = crate::project::short_name(&a.name);
                s.notify_text(
                    crate::notice_text::NoticeText::format(
                        "Offline area '{area}': {count} kept value(s) or shape(s) hold a number that isn't finite (NaN or infinity), so they are listed as null",
                        [("area", area.into()), ("count", nulled.to_string().into())],
                    ),
                    false,
                );
            }
            Ok(listed)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view()
        .params(r#"{"name": offline area}"#),
        C::new("offline.dismissConflicts", "Dismiss Conflicts", "Data › Offline", |s, p| {
            let ai = area_index(s, p)?;
            let picked: Option<std::collections::HashSet<u64>> = match p.get("conflicts") {
                None | Some(Value::Null) => None,
                Some(Value::Array(a)) => Some(a.iter().map(|v| v.as_u64().ok_or("conflicts must be a list of conflict indexes")).collect::<Result<_, _>>()?),
                Some(_) => return Err("conflicts must be a list of conflict indexes".into()),
            };
            // Indexes name the list as it was read: a request sent again after the project changed
            // (one whose reply was lost) would dismiss another conflict, so it is refused.
            let read = p.get("state").filter(|v| !v.is_null());
            if picked.is_some() || read.is_some() {
                let read = read.ok_or("state is required with conflicts: pass the state offline.conflicts returned")?;
                if read.as_u64() != Some(s.state()) {
                    return Err("the project has changed since its conflicts were listed, so nothing was dismissed: list them again with offline.conflicts".into());
                }
            }
            let a = s.project.offline_areas.get_mut(ai).ok_or("no such area")?;
            let held = a.conflicts.len();
            if let Some(unknown) = picked.as_ref().and_then(|p| p.iter().copied().filter(|i| usize::try_from(*i).map_or(true, |i| i >= held)).min()) {
                return Err(format!("offline area '{}' has no conflict {unknown}: it has {held}", a.name));
            }
            match &picked {
                None => a.conflicts = Vec::new(),
                Some(picked) => {
                    let mut i = 0u64;
                    a.conflicts.retain(|_| {
                        let keep = !picked.contains(&i);
                        i += 1;
                        keep
                    });
                }
            }
            Ok(json!({"dismissed": held - a.conflicts.len(), "left": a.conflicts.len()}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": offline area, "conflicts"?: [number] (indexes from offline.conflicts; every one when omitted), "state"?: number (the state offline.conflicts returned; required with conflicts, and refused once the project has changed)}"#),
        C::new("offline.open", "Open Offline Map", "Data › Offline", |s, p| {
            let n = ps(p, "name").ok_or("name is required")?;
            let ai = s.project.offline_areas.iter().position(|a| a.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no offline area '{n}'"))?;
            let a = s.project.offline_areas.get_mut(ai).ok_or("no such area")?;
            crate::project::ensure_map_imports_complete(&a.data)?;
            let id = ensure_area_id(a)?;
            let a = s.project.offline_areas.get(ai).ok_or("no such area")?;
            let extent = a.extent;
            if let Some(i) = offline_map_index(&s.project, a) {
                if let Some(m) = s.project.maps.get_mut(i) {
                    // Upgrade a legacy name match while the association is still known.
                    m.offline_area_id = Some(id);
                    let unbound = unbind_map_table_edits(m);
                    let copy = format!("the offline map '{}'", m.name);
                    note_unbound(s, unbound, &copy);
                }
                s.project.active_map = i;
            } else {
                let mut m = a.data.clone();
                let map_name = offline_map_name(&a.name);
                let taken = |n: &str| s.project.maps.iter().any(|m| m.name.eq_ignore_ascii_case(n));
                m.name = if taken(&map_name) { super::numbered(&map_name, taken) } else { map_name.clone() };
                super::say_name_cut(s, "Open Offline Map", "the offline map's name", &map_name, &m.name);
                m.offline_area_id = Some(id);
                m.renew_instance_id();
                // An area saved before offline copies were unlinked from their tables.
                let unbound = unbind_map_table_edits(&mut m);
                note_unbound(s, unbound, &format!("the offline map '{}'", m.name));
                // Reading a project checks only maps' layers, not offline snapshots', so their
                // selections are put right here.
                let mut read_as = Vec::new();
                for l in &mut m.layers {
                    read_as.push((l.name.clone(), l.instance_id(), l.id));
                    l.renew_instance_id();
                    l.normalize_selection();
                }
                // Each join reads the copy of the layer it read (#4161), whatever else has that name.
                super::join::follow_copies(&mut m, &read_as);
                // As a project's maps say when opened (#1596).
                for (_, text) in crate::project::label_losses::hidden(m.layers.iter()) {
                    s.notify(text, false);
                }
                for (code, text) in crate::project::label_losses::effect_notices(m.layers.iter()) {
                    s.notify_loss(code, text);
                }
                if let Some((code, text)) = crate::project::label_losses::unmasked_tones(std::iter::once(&m)) {
                    s.notify_loss(code, text);
                }
                for notice in m.tiles.iter().filter_map(super::tiles::ignored_tms) {
                    s.notify(notice, false);
                }
                s.project.maps.push(m);
                s.project.active_map = s.project.maps.len() - 1;
                // Nor their generalisations out of range (#3145), which are set and said here.
                let opened = s.project.active_map;
                super::raster::say_relief_out_of_range(s, opened..opened + 1, |_| true);
            }
            s.active_layer = s.map().layers.first().map(|l| l.id);
            s.zoom_to(&extent);
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .params(r#"{"name": offline area}"#),
        // Feature cache.
        C::new("cache.fill", "Fill Cache", "Data › Feature Cache", |s, _| {
            let n = land_fill(s)?;
            Ok(json!({"cached": n}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .read_ahead(FILLING, false, |s, _, _| Ok(fill_ahead(s).into()))
        .view(),
        C::new("cache.empty", "Empty Cache", "Data › Feature Cache", |s, _| {
            let mut n = 0;
            for m in &mut s.project.maps {
                for l in &mut m.layers {
                    l.clear_cache();
                    n += 1;
                }
            }
            Ok(json!({"emptied": n}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        // The Shapefile index cache on disk, shared by every project (#1259). Command search,
        // scripts and the CLI run it; it has no ribbon button.
        C::new("cache.emptyIndexes", "Empty Index Cache", "Data › Shapefile Index Cache", empty_indexes).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view(),
        // Stops the automatic fills that follow projection changes; a fill under way has a Cancel of
        // its own in the status bar.
        C::new("cache.cancel", "Cancel Caching", "Data › Feature Cache", |s, _| {
            s.auto_cache = false;
            s.auto_cache_offs += 1;
            Ok(Value::Null)
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .view(),
        C::new("cache.auto", "Auto Cache", "Data › Feature Cache", |s, p| {
            let on = b(p, "on").unwrap_or(!s.auto_cache);
            if on {
                land_fill(s)?;
            } else {
                s.auto_cache_offs += 1;
            }
            s.auto_cache = on;
            Ok(json!({"autoCache": s.auto_cache}))
        }).roles(&[]).effects(crate::policy::Effects::NONE)
        .read_ahead(FILLING, false, |s, p, _| {
            let on = b(p, "on").unwrap_or(!s.auto_cache);
            Ok(on.then(|| fill_ahead(s)).flatten().into())
        })
        .view()
        .params(r#"{"on"?: bool}"#),
    ]
}

/// What a fill is called while it runs.
const FILLING: &str = "Fill Cache";

/// The layers [`fill_ahead`] projected: copies of the session's, which share their rows. A layer
/// with the same geometry takes the copy one of them holds, so they are kept until the fill lands.
pub(crate) struct Filled {
    pub(crate) layers: Vec<rustgis_map::Layer>,
    /// Counts the rows the copies read as held, for Undo's memory.
    _retained: crate::undo_memory::ReadRows,
}

/// Projects the layers a fill would, on the thread that runs the read: `None` when every layer is
/// ready. It looks at Cancel between layers, each projected in one go, as drawing it does.
#[cfg(not(target_arch = "wasm32"))]
fn fill_ahead(s: &Session) -> Option<super::reads::ReadWork> {
    let mut maps = Vec::new();
    let mut pieces = Vec::new();
    for m in &s.project.maps {
        let key = m.projection.code();
        let layers: Vec<_> = m.layers.iter().filter(|l| !l.is_raster() && !l.is_cached(&key)).cloned().collect();
        pieces.extend(layers.iter().flat_map(|l| l.dataset.features.pieces()));
        if !layers.is_empty() {
            maps.push((m.flat(), key, layers));
        }
    }
    if maps.is_empty() {
        return None;
    }
    let retained = s.undo_memory.readers().retain(pieces);
    Some(super::reads::ahead(FILLING, FILLING.into(), move || {
        rustgis_data::progress::begin(maps.iter().map(|(.., layers)| layers.len()).sum());
        let mut filled = Filled { layers: Vec::new(), _retained: retained };
        for (flat, key, layers) in maps {
            for mut layer in layers {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                layer.projected_in(&flat, &key);
                filled.layers.push(layer);
                rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            }
        }
        Ok::<_, String>(filled)
    }))
}

/// The browser has no thread for it: the command fills.
#[cfg(target_arch = "wasm32")]
fn fill_ahead(_: &Session) -> Option<super::reads::ReadWork> {
    None
}

/// [`fill_cache`], with what [`fill_ahead`] projected when the app ran it first. A layer whose
/// geometry or projection changed meanwhile is projected here, on this thread and without Cancel,
/// as drawing the next frame would; its old copy goes first, so the two are never held together. A
/// datum grid that arrived meanwhile makes held layers' copies again the same way, and is the one
/// case where both copies are held until the fill is done.
fn land_fill(s: &mut Session) -> Result<usize, String> {
    let mut filled = super::reads::take::<Result<Filled, String>>(s, FILLING).transpose()?;
    let mut n = 0;
    if let Some(filled) = &mut filled {
        filled.layers.retain(|copy| {
            s.project.maps.iter().any(|m| {
                copy.is_cached(&m.projection.code())
                    && m.layers.iter().any(|l| {
                        !l.is_raster()
                            && l.dataset.coord_crs() == copy.dataset.coord_crs()
                            && l.dataset.features.shares_geometry(&copy.dataset.features)
                    })
            })
        });
        for m in &mut s.project.maps {
            let key = m.projection.code();
            for l in m.layers.iter_mut().filter(|l| !l.is_raster()) {
                n += usize::from(filled.layers.iter().any(|copy| l.take_own_extents(copy, &key)));
            }
        }
    }
    n += fill_cache(s);
    // Held until the layers have taken its copies.
    drop(filled);
    Ok(n)
}

/// Fills every layer's projected geometry cache. After a change of projection it runs with the
/// command: drawing the next frame projects the same layers on the same thread.
pub(crate) fn fill_cache(s: &mut Session) -> usize {
    let mut n = 0;
    for m in &mut s.project.maps {
        let (flat, key) = (m.flat(), m.projection.code());
        for l in &mut m.layers {
            // Counts the layers this fill actually projected.
            if !l.is_raster() && !l.is_cached(&key) {
                l.projected_in(&flat, &key);
                n += 1;
            }
        }
    }
    n
}

/// The longitude/latitude extent the flat map's view shows.
pub fn view_extent(s: &Session) -> Extent {
    view_extent_of(s.map(), s.view_size)
}

/// The longitude/latitude extent a `size` view of map `m` shows.
pub fn view_extent_of(m: &rustgis_map::Map, size: (f64, f64)) -> Extent {
    camera_extent(m, &m.camera, size)
}

/// The longitude/latitude extent a `size` view through `camera` of map `m` shows: the places on a
/// grid of 9 × 9 points over it (enough for its footprint on a flat or a curved map), those with no
/// place on the Earth left out.
pub(crate) fn camera_extent(m: &rustgis_map::Map, camera: &rustgis_map::Camera, (w, h): (f64, f64)) -> Extent {
    let mut ll = Extent::EMPTY;
    for c in places_in(m, camera.extent(w, h), 8) {
        ll.expand(c);
    }
    ll
}

/// The longitude/latitude of the points of a grid `steps` cells a side over `e`, a rectangle in map
/// `m`'s coordinates; those with no place on the Earth are left out.
pub(crate) fn places_in(m: &rustgis_map::Map, e: Extent, steps: u32) -> impl Iterator<Item = Coord> + '_ {
    let at = move |min: f64, side: f64, i: u32| min + side * f64::from(i) / f64::from(steps);
    (0..=steps)
        .flat_map(move |i| (0..=steps).map(move |j| Coord::new(at(e.min_x, e.width(), i), at(e.min_y, e.height(), j))))
        .filter_map(move |c| m.to_lonlat_unnoted(c))
}

/// Connects active-map rendering to the common layer and raw tile route bindings.
fn map_render_inputs(input: &super::InputContext<'_>, _: &Value) -> Result<super::Inputs, String> {
    Ok(super::tiles::render_inputs(input.map()))
}

/// Clearing wins; otherwise only an explicit create request asks the map renderer.
fn creates_thumbnail(p: &Value) -> bool {
    !b(p, "clear").unwrap_or(false) && b(p, "create").unwrap_or(false)
}

/// Adds renderer bindings only on the branch that creates a thumbnail from the map.
fn thumbnail_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    if creates_thumbnail(p) { map_render_inputs(input, p) } else { Ok(super::Inputs::layers(std::iter::empty())) }
}

/// Clears, renders, or accepts a supplied picture in the same precedence as its selector.
fn thumbnail(s: &mut Session, p: &Value) -> Result<Option<String>, String> {
    if b(p, "clear").unwrap_or(false) {
        return Ok(None);
    }
    if creates_thumbnail(p) {
        let png = super::share::map_png(s, Some(240.0), Some(160.0), Some(96.0))?;
        return Ok(Some(base64::engine::general_purpose::STANDARD.encode(png)));
    }
    let b64 = super::graphics::picture(p)?;
    Ok(Some(b64))
}

/// The points `profile.create` accepts and the point entries the two-point profile parsers read.
const MAX_PROFILE_POINTS: usize = 10_000;

fn points(p: &Value) -> Result<Vec<Coord>, String> {
    let given = p.get("points").and_then(Value::as_array).ok_or("points is required")?;
    profile_points(given.iter().take(MAX_PROFILE_POINTS))
}

/// The points `profile.create` takes, refusing an incomplete path where it once stopped at the cap.
fn create_profile_points(p: &Value) -> Result<Vec<Coord>, String> {
    let given = p.get("points").and_then(Value::as_array).ok_or("points is required")?;
    if given.len() > MAX_PROFILE_POINTS {
        return Err(format!("points has {} entries: a profile takes at most {MAX_PROFILE_POINTS}", given.len()));
    }
    profile_points(given.iter())
}

fn profile_points<'a>(given: impl Iterator<Item = &'a Value>) -> Result<Vec<Coord>, String> {
    let pts: Vec<Coord> =
        given.filter_map(|v| Some(Coord::new(v.get(0)?.as_f64()?, v.get(1)?.as_f64()?))).filter(|c| c.is_finite()).collect();
    if pts.len() < 2 { Err("a profile needs two or more points".into()) } else { Ok(pts) }
}

fn dem(s: &Session, p: &Value) -> Result<std::sync::Arc<rustgis_data::raster::Raster>, String> {
    let l = super::given_layer(s.map(), p, "layer").ok_or("layer (an elevation raster) is required")??;
    super::raster::pixels_of(l.raster.as_ref(), &l.name, "profile sampling reads full source cells or reports the overview", || {
        format!("no raster layer '{}'", l.name)
    })
}

/// Whether two longitude/latitude places are one, ±180° being the same meridian.
pub(crate) fn same_place(a: &Coord, b: &Coord) -> bool {
    rustgis_geom::fold_lon(b.x - a.x).abs() <= 1e-9 && (b.y - a.y).abs() <= 1e-9
}

/// The vertices of line `geometry` of layer `name`, in longitude/latitude by `to`, as the run a
/// path section holds (#5194). `Err` says, of `what`, why it can't hold them.
pub(crate) fn section_run(
    to: &rustgis_data::raster::Reprojection,
    geometry: &rustgis_data::Geometry,
    name: &str,
    what: &str,
) -> Result<Vec<Coord>, String> {
    let most = rustgis_map::layout::MAX_SECTION_VERTICES;
    let not_a_line = || format!("{what} isn't a line");
    // (Counted before the vertices are converted and copied.)
    let Geometry::Line(parts) = geometry else { return Err(not_a_line()) };
    let vertices: usize = parts.iter().map(Vec::len).sum();
    if vertices > most {
        return Err(too_many_vertices(what, vertices));
    }
    let lonlat =
        rustgis_data::Dataset::converted_to_lonlat(to, geometry).ok_or_else(|| format!("{what} can't be given in longitude/latitude"))?;
    let Geometry::Line(parts) = &*lonlat else { return Err(not_a_line()) };
    // (Before parts are joined, which leaves out a vertex given twice.)
    if parts.iter().flatten().any(|c| !c.is_finite() || c.x.abs() > 540.0 || c.y.abs() > 90.0) {
        return Err(format!("{what}'s vertices aren't all longitude/latitude: check the coordinate system of {name}"));
    }
    joined_parts(parts).ok_or_else(|| format!("{what}'s parts don't join end to end in order, so it isn't one line: split it first"))
}

fn too_many_vertices(what: &str, n: usize) -> String {
    let most = rustgis_map::layout::MAX_SECTION_VERTICES;
    format!("{what} has {n} vertices, more than the {most} a path section holds: simplify it first (tool simplify)")
}

/// A line's parts as one run of vertices, each part starting where the last ended (±180° being one
/// meridian); `None` when one doesn't.
fn joined_parts(parts: &[Vec<Coord>]) -> Option<Vec<Coord>> {
    let mut path: Vec<Coord> = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for part in parts.iter().filter(|part| !part.is_empty()) {
        let skip = match (path.last(), part.first()) {
            (Some(a), Some(b)) if !same_place(a, b) => return None,
            (Some(_), Some(_)) => 1,
            _ => 0,
        };
        path.extend(part.iter().skip(skip).copied());
    }
    Some(path)
}

/// The vertices, in longitude/latitude, of the line profile `command` reads with `p` (#5194), for a
/// path section to take: the points given, the line made of them, or the feature `row` of the line
/// layer `lines`. `Err` says why a path section can't hold it.
pub fn profiled_path(s: &Session, command: &str, p: &Value) -> Result<Vec<Coord>, String> {
    let most = rustgis_map::layout::MAX_SECTION_VERTICES;
    let path = match command {
        "profile.create" => create_profile_points(p)?,
        "profile.autoComplete" => auto_complete_path(s, p)?.to_vec(),
        "profile.crossSection" => cross_section_path(p)?.to_vec(),
        "profile.alongLine" | "profile.alongSelected" => {
            let name = profile_lines(p)?;
            let l = s
                .map()
                .layer_by_name(name)
                .filter(|l| l.geometry_type() == GeometryType::Polyline)
                .ok_or_else(|| format!("no line layer '{name}'"))?;
            let row = p.get("row").and_then(Value::as_u64).and_then(|r| usize::try_from(r).ok()).ok_or("no line was noted")?;
            let feature = l.dataset.features.row(row);
            let geometry = feature.as_ref().and_then(|f| f.geometry()).ok_or("the line profiled is gone")?;
            let to = l.dataset.lonlat_conversion().map_err(|e| format!("{name}: {e}"))?;
            section_run(&to, &geometry, name, "that line")?
        }
        _ => return Err(format!("{command} has no line to put on a layout")),
    };
    if path.len() > most {
        return Err(too_many_vertices("that line", path.len()));
    }
    Ok(path)
}

/// `profile.autoComplete`'s line: from its first point through its second on to the raster's edge.
fn auto_complete_path(s: &Session, p: &Value) -> Result<[Coord; 2], String> {
    let pts = points(p)?;
    let (a, b2) = (pts.first().copied().ok_or("give two points")?, pts.get(1).copied().ok_or("give two points")?);
    let e = dem(s, p)?.extent();
    let (dx, dy) = (b2.x - a.x, b2.y - a.y);
    if dx == 0.0 && dy == 0.0 {
        return Err("the two points are the same".into());
    }
    let mut t = 1.0;
    while t < 1e4 && e.contains(Coord::new(a.x + dx * t * 1.1, a.y + dy * t * 1.1)) {
        t *= 1.1;
    }
    Ok([a, Coord::new(a.x + dx * t, a.y + dy * t)])
}

/// `profile.crossSection`'s line: across its two points' line at `at`, perpendicular, `width`
/// metres long.
fn cross_section_path(p: &Value) -> Result<[Coord; 2], String> {
    let pts = points(p)?;
    let (a, b2) = (pts.first().copied().ok_or("give the line's two points")?, pts.get(1).copied().ok_or("give the line's two points")?);
    let t = f(p, "at").unwrap_or(0.5).clamp(0.0, 1.0);
    let mid = Coord::new(a.x + (b2.x - a.x) * t, a.y + (b2.y - a.y) * t);
    let k = mid.y.to_radians().cos().max(0.01);
    let (dx, dy) = ((b2.x - a.x) * k, b2.y - a.y);
    let len = (dx * dx + dy * dy).sqrt().max(1e-12);
    let half_deg = f(p, "width").unwrap_or(2000.0).clamp(1.0, 1e6) / 2.0 / 111_320.0;
    let (nx, ny) = (-dy / len * half_deg / k, dx / len * half_deg);
    Ok([Coord::new(mid.x - nx, mid.y - ny), Coord::new(mid.x + nx, mid.y + ny)])
}

/// The read a profile `command` makes with `p` before it runs on the app's window thread, which
/// doesn't wait for a file (#4740): for a layer read in place from a file, the part of its file
/// under the line or lines the command profiles ([`super::workflows::ground_ahead`]), so that
/// [`ground`] takes it. `None` for any other layer, for lines it can't make (the command says why
/// as it runs), and in the browser.
fn profile_ahead(s: &Session, command: &str, p: &Value) -> Option<super::reads::ReadWork> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        profile_ahead_inner(s, command, p, true)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (s, command, p);
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn profile_ahead_inner(s: &Session, command: &str, p: &Value, pin_lines: bool) -> Option<super::reads::ReadWork> {
    let layer = super::given_layer(s.map(), p, "layer")?.ok()?;
    let input = super::workflows::Input::of_layer(layer).ok()?;
    input.file()?;
    // Each line as the command itself reads it, named as it says what it read.
    let (name, paths): (&'static str, Vec<Vec<Coord>>) = match command {
        "profile.create" => ("Create Profile", vec![create_profile_points(p).ok()?]),
        "profile.autoComplete" => ("Auto-complete Profile", vec![auto_complete_path(s, p).ok()?.to_vec()]),
        "profile.crossSection" => ("Cross Section", vec![cross_section_path(p).ok()?.to_vec()]),
        "profile.alongLine" | "profile.alongSelected" => {
            let all = command == "profile.alongSelected";
            let name = if all { "Profile Along Selected Lines" } else { "Profile Along a Line" };
            let cap = if all { MAX_PROFILED_LINES } else { 1 };
            if pin_lines {
                let _ = rustgis_data::raster::crs::take_approximated();
            }
            let picked = selected_lines(s, p, all, cap, true).ok()?;
            let converted = if pin_lines { rustgis_data::raster::crs::take_approximated() } else { Vec::new() };
            let paths: Vec<&[Coord]> = picked.lines.iter().map(Vec::as_slice).collect();
            if paths.is_empty() || paths.iter().any(|path| path.iter().any(|c| !c.is_finite())) {
                return None;
            }
            let work = super::workflows::ground_ahead(input, super::workflows::Along::of(&paths), name)?;
            if !pin_lines {
                return Some(work);
            }
            if all
                && let Some(n) = profile_lines(p).ok()
                && let Some(l) = s.map().layer_by_name(n).filter(|l| l.geometry_type() == GeometryType::Polyline)
                && let Some(remaining) = l.selection.get(picked.next_index..)
                && !remaining.is_empty()
            {
                let mut tail = Vec::new();
                tail.try_reserve_exact(remaining.len()).ok()?;
                tail.extend_from_slice(remaining);
                let features = l.dataset.features.clone();
                let to = l.dataset.lonlat_conversion().ok()?;
                return Some(work.with_beside(move || {
                    count_remaining_lines(picked.lines, picked.total_usable, picked.unplaced, converted, &features, &to, &tail)
                }));
            }
            return Some(work.with_beside(move || {
                Ok::<_, String>(PinnedLines {
                    lines: picked.lines,
                    total_usable: picked.total_usable,
                    unplaced: picked.unplaced,
                    converted,
                })
            }));
        }
        _ => return None,
    };
    let paths: Vec<&[Coord]> = paths.iter().map(Vec::as_slice).collect();
    if paths.is_empty() || paths.iter().any(|path| path.iter().any(|c| !c.is_finite())) {
        return None;
    }
    super::workflows::ground_ahead(input, super::workflows::Along::of(&paths), name)
}

/// Whether the desktop app reads a file before profile `command` runs with `p` ([`profile_ahead`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn profile_reads_ahead(s: &Session, command: &str, p: &Value) -> bool {
    profile_ahead_inner(s, command, p, false).is_some()
}

/// The elevation raster `layer` names under `paths`, as [`super::workflows::ground_along`] reads it
/// for `command`: for a layer read in place from a file, the part of its file under them (#4597).
pub(super) fn ground(s: &mut Session, p: &Value, paths: &[&[Coord]], command: &str) -> Result<super::workflows::Read, String> {
    let input = ground_input(s, p, paths)?;
    super::workflows::ground_along(s, &input, &super::workflows::Along::of(paths), command)
}

/// The elevation raster [`ground`] reads.
pub(super) fn ground_input(s: &Session, p: &Value, paths: &[&[Coord]]) -> Result<super::workflows::Input, String> {
    if paths.iter().any(|path| path.iter().any(|c| !c.is_finite())) {
        return Err("a coordinate is not a number".into());
    }
    let layer = super::given_layer(s.map(), p, "layer").ok_or("layer (an elevation raster) is required")??;
    super::workflows::Input::of_layer(layer)
}

/// Sample count for `profile.*`: a whole number from 2 to `MAX_PROFILE_SAMPLES` (default 200);
/// above the cap it returns the cap and the asked count so the caller says so once the profile succeeds.
fn profile_samples(p: &Value) -> Result<(usize, Option<u64>), String> {
    let max = rustgis_analysis::rasterops::MAX_PROFILE_SAMPLES;
    match p.get("samples").filter(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty())) {
        None => Ok((200, None)),
        Some(v) => {
            let asked = super::whole_u64(v).filter(|&n| n >= 2).ok_or_else(|| format!("samples must be a whole number from 2 to {max}"))?;
            if asked > max as u64 { Ok((max, Some(asked))) } else { Ok((asked as usize, None)) }
        }
    }
}

/// Emits one notice when `profile.*` capped `samples` to `MAX_PROFILE_SAMPLES`.
fn say_profile_samples(s: &mut Session, command: &str, asked: Option<u64>) {
    if let Some(asked) = asked {
        let max = rustgis_analysis::rasterops::MAX_PROFILE_SAMPLES;
        s.notify_text(
            crate::notice_text::NoticeText::format(
                "{command}: samples {asked} is above the most it takes (2 to {max}): using {max}",
                [("command", command.to_string().into()), ("asked", asked.to_string().into()), ("max", max.to_string().into())],
            ),
            false,
        );
    }
}

/// An elevation profile along `path`, read for `command` ([`ground`]).
fn profile(s: &mut Session, p: &Value, path: &[Coord], command: &str) -> CmdResult {
    let (samples, clamped_samples) = profile_samples(p)?;
    let r = ground(s, p, &[path], command)?;
    let (out, read) = profile_on(&r, samples, path)?;
    say_profile_samples(s, command, clamped_samples);
    let said = no_elevation(s, p, "the line", read, SUMMARY_LEAVES_OUT);
    say_missing(s, command, said.as_slice());
    Ok(out)
}

/// What a profile's summary does with points that have no elevation ([`no_elevation`]).
const SUMMARY_LEAVES_OUT: &str = "the minimum, maximum, gain and loss leave them out";

/// How many points read along the line or lines (`along`) of a command run with `p` (a profile, or
/// a distance over the surface) have no elevation (#4593), when any has none: `read` is how many
/// have none, and how many there are ([`profile_on`]); `then` is what the command does with them.
pub(super) fn no_elevation(s: &Session, p: &Value, along: &str, (none, of): (usize, usize), then: &str) -> Option<String> {
    if none == 0 {
        return None;
    }
    let layer = super::given_layer(s.map(), p, "layer").and_then(Result::ok).map_or_else(String::new, |l| format!(" {}", l.name));
    Some(format!(
        "{none} of {of} points along {along} are off the elevation raster{layer} or on no-data, so they have no elevation, and {then}"
    ))
}

/// Says in one notice what `command` has no elevation for, if anything.
pub(super) fn say_missing(s: &mut Session, command: &str, said: &[String]) {
    if !said.is_empty() {
        s.notify_loss(rustgis_data::loss::LossCode::DroppedCalculationResult, format!("{command}: {}", said.join("; ")).into());
    }
}

/// An elevation profile of `r` along `path`, with its summary, and how many of its points have no
/// elevation, of how many ([`no_elevation`]).
fn profile_on(r: &rustgis_data::raster::Raster, samples: usize, path: &[Coord]) -> Result<(Value, (usize, usize)), String> {
    if path.iter().any(|c| !c.is_finite()) {
        return Err("a coordinate is not a number".into());
    }
    let prof = rustgis_analysis::rasterops::profile(r, 0, path, samples);
    let zs: Vec<f64> = prof.iter().filter_map(|x| x.2).collect();
    if zs.is_empty() {
        return Err("the line doesn't cross the raster".into());
    }
    let (lo, hi) = zs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), z| (a.min(*z), b.max(*z)));
    let (mut gain, mut loss) = (0.0, 0.0);
    for w in zs.windows(2) {
        if let [a, b2] = w {
            if b2 > a { gain += b2 - a } else { loss += a - b2 }
        }
    }
    let rows: Vec<Value> = prof.iter().map(|(d, c, z)| json!({"distance": d, "lon": c.x, "lat": c.y, "elevation": z})).collect();
    let out = json!({"length": prof.last().map_or(0.0, |x| x.0), "min": lo, "max": hi, "gain": gain, "loss": loss, "samples": rows});
    Ok((out, (prof.len() - zs.len(), prof.len())))
}

struct SelectedLines {
    lines: Vec<Vec<Coord>>,
    total_usable: usize,
    unplaced: usize,
    #[cfg(not(target_arch = "wasm32"))]
    next_index: usize,
}

#[cfg(not(target_arch = "wasm32"))]
struct PinnedLines {
    lines: Vec<Vec<Coord>>,
    total_usable: usize,
    unplaced: usize,
    converted: Vec<(String, String)>,
}

fn resolve_profile_lines(s: &mut Session, p: &Value, all: bool) -> Result<SelectedLines, String> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(pinned) = super::reads::take_beside::<Result<PinnedLines, String>>(s) {
        let PinnedLines { lines, total_usable, unplaced, converted } = pinned?;
        s.crs_converted_elsewhere.extend(converted);
        return Ok(SelectedLines { lines, total_usable, unplaced, next_index: 0 });
    }
    selected_lines(s, p, all, if all { MAX_PROFILED_LINES } else { 1 }, !all)
}

#[cfg(not(target_arch = "wasm32"))]
fn count_remaining_lines(
    lines: Vec<Vec<Coord>>,
    mut total_usable: usize,
    mut unplaced: usize,
    mut converted: Vec<(String, String)>,
    features: &rustgis_data::Features,
    to: &rustgis_data::raster::Reprojection,
    tail: &[usize],
) -> Result<PinnedLines, String> {
    let _ = rustgis_data::raster::crs::take_approximated();
    let res = rustgis_data::raster::crs::on_worker(|| {
        for (i, r) in tail.iter().enumerate() {
            if i % 1024 == 0 {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
            }
            let Some(f) = features.row(*r) else { continue };
            let Some(g) = f.geometry().filter(|g| matches!(**g, Geometry::Line(_))) else { continue };
            let Some(g) = rustgis_data::Dataset::converted_to_lonlat(to, &g) else {
                unplaced += 1;
                continue;
            };
            if let Geometry::Line(parts) = &*g
                && parts.iter().flatten().take(2).count() >= 2
            {
                total_usable += 1;
            }
        }
        Ok::<_, String>(())
    });
    converted.extend(rustgis_data::raster::crs::take_approximated());
    res?;
    Ok(PinnedLines { lines, total_usable, unplaced, converted })
}

/// The chosen lines of the line layer `lines` names, in longitude/latitude, and how many of them
/// were left out as a place of theirs can't be given there. Refused when none is left. Collects at
/// most `cap` line geometries; when `stop_at_cap` is true, stops once `cap` usable lines have been
/// collected (leaving the tail for [`count_remaining_lines`] during read-ahead).
fn selected_lines(s: &Session, p: &Value, all: bool, cap: usize, stop_at_cap: bool) -> Result<SelectedLines, String> {
    let n = profile_lines(p)?;
    let l =
        s.map().layer_by_name(n).filter(|l| l.geometry_type() == GeometryType::Polyline).ok_or_else(|| format!("no line layer '{n}'"))?;
    let one_row;
    let rows: &[usize] = match p.get("row").and_then(Value::as_u64) {
        Some(r) if !all => match usize::try_from(r) {
            Ok(idx) => {
                one_row = [idx];
                &one_row
            }
            Err(_) => &[],
        },
        _ if l.selection.is_empty() => return Err(format!("select lines in {n} first")),
        _ if all => &l.selection,
        _ => l.selection.first().map(std::slice::from_ref).unwrap_or(&[]),
    };
    // Sampled in longitude/latitude, whatever system the layer holds its coordinates in.
    let mut out: Vec<Vec<Coord>> = Vec::new();
    let mut total_usable = 0usize;
    let mut unplaced = 0usize;
    #[cfg(not(target_arch = "wasm32"))]
    let mut next_index = 0usize;
    let to = l.dataset.lonlat_conversion().map_err(|e| format!("{n}: {e}"))?;
    for (idx, r) in rows.iter().enumerate() {
        if stop_at_cap && out.len() >= cap {
            break;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            next_index = idx + 1;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = idx;
        let Some(f) = l.dataset.features.row(*r) else { continue };
        let Some(g) = f.geometry().filter(|g| matches!(**g, Geometry::Line(_))) else { continue };
        let Some(g) = rustgis_data::Dataset::converted_to_lonlat(&to, &g) else {
            unplaced += 1;
            continue;
        };
        if let Geometry::Line(parts) = &*g {
            if out.len() < cap {
                let v: Vec<Coord> = parts.iter().flatten().copied().collect();
                if v.len() >= 2 {
                    out.push(v);
                    total_usable += 1;
                }
            } else if parts.iter().flatten().take(2).count() >= 2 {
                total_usable += 1;
            }
        }
    }
    match (out.is_empty(), unplaced) {
        (true, 0) => Err("no usable lines".into()),
        (true, u) => Err(format!("no usable lines: {u} have a place that can't be given in longitude/latitude")),
        (false, _) => Ok(SelectedLines {
            lines: out,
            total_usable,
            unplaced,
            #[cfg(not(target_arch = "wasm32"))]
            next_index,
        }),
    }
}

/// Draws every keyframe-to-keyframe move as PNG frames in a zip. The frames are drawn from a copy
/// of the map, as an orbit's are ([`super::view::orbit_work`]), so the view never moves: the app
/// draws them on a thread of its own, with a frame a step of progress and Cancel between frames
/// (#4600), and a script where it is called ([`super::exports::write_here`]).
fn animation_work(s: &Session, p: &Value) -> Result<super::exports::Work, String> {
    // As the Export Animation button says: its frames are drawn on the one thread the browser has.
    if s.downloads_files() {
        return Err("exporting animations needs the desktop app".into());
    }
    let path = ps(p, "path").ok_or("path is required (a .zip of PNG frames)")?.to_string();
    if !path.to_ascii_lowercase().ends_with(".zip") {
        return Err("path must end in .zip (PNG frames); video and GIF aren't written by animation.export".into());
    }
    let keys = &s.map().animation;
    if keys.len() < 2 {
        return Err("add at least two keyframes".into());
    }
    let number = |key, default, range, unit| super::time::in_range(p, "Export Animation", key, default, range, unit);
    let fps = number("fps", 10.0, (1.0, 30.0), "frames a second")?;
    let w = number("width", 640.0, (64.0, 1920.0), "pixels")?;
    let h = number("height", 400.0, (64.0, 1080.0), "pixels")?;
    // The frames as they will be made (each move rounded, plus the last), within a count and a
    // pixel budget (every PNG is held until the zip is written).
    let count: usize = keys.windows(2).map(|w| w.get(1).map_or(1, |k| (k.seconds * fps).round().max(1.0) as usize)).sum::<usize>() + 1;
    if count > 3000 || count as f64 * w * h > 1.5e9 {
        return Err(format!("the animation would have {count} frames at {w:.0} × {h:.0}; lower the fps, the durations or the size"));
    }
    let (mut map, view_size) = (s.map().detached(), s.view_size);
    // What the layers read in place had still to say stays with the session; what the frames' reads
    // note goes back to it as the export lands.
    map.layers.iter_mut().filter_map(|l| l.source.as_mut()).for_each(rustgis_map::source::SourceLayer::leave_unsaid);
    let cameras = animation_cameras(&mut map, fps)?;
    // The least of the view's width and height a frame holds ([`super::share::view_held`]), said
    // once.
    let least = cameras.iter().fold((1.0f64, 1.0f64), |(wide, high), camera| {
        let held = super::share::view_held(*camera, view_size, Some(w), Some(h));
        (wide.min(held.0), high.min(held.1))
    });
    let into = format!("{w:.0} × {h:.0} frames at every keyframe");
    let middle = super::share::middle_only("The animation", &into, "some frames show", least, true);
    Ok(Box::new(move || {
        let mut shadows = Vec::new();
        let written = (|| {
            let mut frames = cameras.iter();
            let (made, said) = rustgis_render::shadows_said(|| {
                super::time::animate(cameras.len(), None, |_| {
                    map.camera = *frames.next().ok_or("the animation has no more frames")?;
                    // The map view at its current size fitted into the frame, as an exported map is,
                    // not the middle of the view at the keyframe's scale (#4225).
                    super::share::png_of(&mut map, view_size, Some(w), Some(h), Some(96.0), &rustgis_data::capped::Limit::none())
                })
            });
            let bytes = made?;
            // What the frames said of their cast shadows and credits, once for the export.
            shadows = super::share::shadow_warnings("The animation", said);
            shadows.extend(middle);
            rustgis_data::io::write_atomic(std::path::Path::new(&path), &bytes).map_err(|e| super::exports::io_error(&e, &path))?;
            Ok(json!({"path": path, "bytes": bytes.len()}))
        })();
        let mut wrote = super::exports::drawn_with_notes(std::slice::from_ref(&map), Vec::new(), shadows, written, path)?;
        map.layers.retain(|l| l.source.is_some());
        if let Some(then) = wrote.then.take() {
            wrote.then = Some(Box::new(move |s: &mut Session, answer: &mut Value| {
                s.take_noted(map.layers.iter_mut());
                then(s, answer)
            }));
        }
        Ok(wrote)
    }))
}

/// The camera of each frame of `map`'s animation at `fps`, at the keyframes' centre, scale, bearing
/// and pitch and between them, found on `map`, a copy to draw. A centre the map's projection can't
/// place is refused, naming the keyframes (#4600): drawn at the last centre placed, the frame would
/// be off their path.
fn animation_cameras(map: &mut rustgis_map::Map, fps: f64) -> Result<Vec<rustgis_map::camera::Camera>, String> {
    let keys = map.animation.clone();
    let saved = map.camera;
    let mut cameras = Vec::new();
    let mut place = |c: Coord, scale: f64, (bearing, pitch): (f64, f64), at: &dyn Fn() -> String| {
        map.camera.center = map.to_map(c).ok_or_else(|| {
            format!(
                "the map's projection can't place the centre of a frame {} ({:.4}, {:.4}): set the keyframes where the projection holds the path between them, or show the map in a world projection",
                at(), c.x, c.y
            )
        })?;
        map.set_scale(scale);
        map.camera.set_bearing(bearing);
        map.camera.set_pitch(pitch);
        cameras.push(map.camera);
        Ok::<_, String>(())
    };
    // A keyframe counted from 1, with the index `animation.remove` takes, from 0.
    let at_keyframe = |k: usize| format!("at keyframe {} of {} (animation.remove's index {k})", k + 1, keys.len());
    for (k, pair) in keys.windows(2).enumerate() {
        let [a, b2] = pair else { continue };
        let steps = (b2.seconds * fps).round().max(1.0) as usize;
        for i in 0..steps {
            let t = i as f64 / steps as f64;
            // Smooth in and out; scale changes geometrically.
            let e = t * t * (3.0 - 2.0 * t);
            let c = Coord::new(a.center.x + (b2.center.x - a.center.x) * e, a.center.y + (b2.center.y - a.center.y) * e);
            let sc = rustgis_map::camera::scale_between(a.scale, b2.scale, e);
            // Bearing and pitch eased as the centre is; a keyframe saved without them keeps the
            // camera's (#4497).
            let turn = Keyframe::turn_between(a, b2, e, (saved.bearing, saved.pitch));
            place(c, sc, turn, &|| {
                if i == 0 {
                    return at_keyframe(k);
                }
                let (from, to, of) = (k + 1, k + 2, keys.len());
                format!("between keyframes {from} and {to} of {of} (animation.remove's indexes {k} and {from})")
            })?;
        }
    }
    if let Some(last) = keys.last() {
        let turn = Keyframe::turn_between(last, last, 1.0, (saved.bearing, saved.pitch));
        place(last.center, last.scale, turn, &|| at_keyframe(keys.len() - 1))?;
    }
    Ok(cameras)
}

/// The project's size and the session's state (Diagnostic Monitor). Read-only, so the monitor can
/// show it without running a command.
pub fn diagnostics(s: &Session) -> Value {
    let mut features = 0usize;
    let mut vertices = 0usize;
    let mut pixels = 0usize;
    let mut cached = 0usize;
    let mut layers = 0usize;
    for m in &s.project.maps {
        let key = m.projection.code();
        for l in &m.layers {
            layers += 1;
            features += l.dataset.features.len();
            vertices = vertices.saturating_add(l.dataset.features.rows().map(rustgis_data::RowRef::coord_count).sum::<usize>());
            pixels = pixels.saturating_add(
                l.raster
                    .as_ref()
                    .and_then(|r| r.preview_ok("listing raster band metadata"))
                    .map_or(0, |d| (d.width as usize).saturating_mul(d.height as usize).saturating_mul(d.band_count())),
            );
            cached += usize::from(l.is_cached(&key));
        }
    }
    json!({
        "maps": s.project.maps.len(), "layers": layers, "features": features, "vertices": vertices, "rasterPixels": pixels,
        "cachedLayers": cached, "estimatedMemoryMB": ((vertices as f64 * 16.0 + features as f64 * 64.0 + pixels as f64 * 4.0) / 1_048_576.0 * 10.0).round() / 10.0,
        "commands": s.registry.commands.len(), "revision": s.revision, "undo": s.undo_depth(), "notices": s.notices.len(),
        "layouts": s.project.layouts.len(), "geoprocessingRuns": s.project.gp_history.len(),
    })
}

fn infographic(s: &mut Session, p: &Value) -> CmdResult {
    // A layer's id, or its id as text, reads as its name (#3509); a name the map lacks still
    // gives no cards, but an id it lacks is refused.
    let only = match (super::given_layer(s.map(), p, "layer"), ps(p, "layer")) {
        (Some(Err(_)), Some(name)) if name.parse::<u32>().is_ok() => {
            return Err(rustgis_data::error::ErrorCode::LayerNotFound.message(format!("no layer with id {name}")));
        }
        (Some(Err(_)), Some(name)) => Some(name.to_string()),
        (found, _) => found.transpose()?.map(|l| l.name.clone()),
    };
    Ok(infographic_of(s, only.as_deref()))
}

/// Cards summarising the features in view, for every visible feature layer or just `only`.
pub fn infographic_of(s: &Session, only: Option<&str>) -> Value {
    let e = view_extent(s);
    let only = only.map(str::to_ascii_lowercase);
    let mut cards = Vec::new();
    for l in s.map().layers.iter().filter(|l| s.map().shows(l) && !l.is_raster() && !l.graphics) {
        if only.as_ref().is_some_and(|o| *o != l.name.to_ascii_lowercase()) {
            continue;
        }
        // The view in the layer's own coordinates, as its features' boxes are.
        let own = l.dataset.extent_from_lonlat(&e);
        let rows: Vec<usize> = l
            .visible_rows()
            .iter()
            .enumerate()
            .filter(|(r, v)| **v && l.dataset.features.row(*r).is_some_and(|f| f.extent().intersects(&own)))
            .map(|(r, _)| r)
            .collect();
        let numbers: Vec<Value> = l
            .dataset
            .fields
            .iter()
            .enumerate()
            .filter(|(_, fd)| fd.ty.is_numeric())
            .take(4)
            .map(|(fi, fd)| {
                let v: Vec<f64> = rows.iter().filter_map(|r| l.dataset.value(*r, fi).as_f64()).filter(|x| x.is_finite()).collect();
                let sum: f64 = v.iter().sum();
                json!({"field": fd.name, "sum": sum, "mean": if v.is_empty() { None } else { Some(sum / v.len() as f64) }, "max": v.iter().copied().fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))})
            })
            .collect();
        let category = l.dataset.fields.iter().enumerate().find(|(_, fd)| !fd.ty.is_numeric() && !fd.name.eq_ignore_ascii_case("name"));
        let top: Vec<Value> = category
            .map(|(fi, _)| {
                let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
                for r in &rows {
                    *counts.entry(l.dataset.value(*r, fi).to_string()).or_insert(0) += 1;
                }
                let mut v: Vec<(String, usize)> = counts.into_iter().collect();
                v.sort_by(|a, b2| b2.1.cmp(&a.1).then_with(|| a.0.cmp(&b2.0)));
                v.into_iter().take(5).map(|(k, n)| json!({"value": k, "count": n})).collect()
            })
            .unwrap_or_default();
        cards.push(json!({"layer": l.name, "layerId": l.id, "count": rows.len(), "numbers": numbers, "category": category.map(|(_, f)| f.name.clone()), "top": top}));
    }
    json!({"extent": [e.min_x, e.min_y, e.max_x, e.max_y], "layers": cards})
}

/// The map's feature layers clipped to an extent (rasters stay behind: they're files already).
fn snapshot(m: &mut rustgis_map::Map, e: &Extent) -> Result<rustgis_map::Map, String> {
    // The layers (the bulk) are set aside while the rest of the map is copied, then each
    // feature layer is copied without its features, and only the features in the extent added.
    let layers = std::mem::take(&mut m.layers);
    let mut out = m.clone();
    out.offline_area_id = None;
    m.layers = layers;
    for l in m.layers.iter_mut().filter(|l| !l.is_raster()) {
        let features = std::mem::take(&mut l.dataset.features);
        let mut c = l.clone();
        l.dataset.features = features;
        // The extent in the layer's own coordinates, as its features' boxes are.
        let own = l.dataset.extent_from_lonlat(e);
        // The rows in the extent as columns, sharing the parts the extent takes whole (#4678).
        let mut inside = Vec::new();
        for (r, f) in l.dataset.features.rows().enumerate() {
            if f.has_geometry() && f.extent().intersects(&own) {
                inside.try_reserve(1).map_err(|e| area_no_memory(&l.name, e))?;
                inside.push(r);
            }
        }
        c.dataset.features =
            l.dataset.features.subset_keeping_ids(&inside, |_| Ok::<(), std::convert::Infallible>(())).map_err(|e| match e {
                rustgis_data::CopyStop::Step(never) => match never {},
                rustgis_data::CopyStop::Memory(e) => area_no_memory(&l.name, e),
            })?;
        // New features in the copy are given ids above every id the layer has or keeps, so none takes
        // the id of one left out, or deleted since a package of the area was made.
        c.dataset.features.keep_ids_above(l.dataset.features.highest_id());
        c.selection.clear();
        // Nor what its joins last matched: the home layer's whole key and joined columns, which
        // would be kept as long as the area (#4161).
        for join in &mut c.joins {
            join.applied.seen = Default::default();
            join.applied.text = 0;
        }
        // Only part of the rows read: no longer the layer its file's record describes.
        c.synced = None;
        // Nor the rows a GeoPackage or PostGIS table was loaded with: saved to the table, the rows
        // left outside the extent would be deleted from it. Its edits go back by Sync or Bring Back.
        unbind_table_edits(&mut c);
        c.touch_geometry();
        out.layers.push(c);
    }
    Ok(out)
}

/// The offline copy's error when the computer refuses memory for layer `name`'s rows in the area.
fn area_no_memory(name: &str, e: std::collections::TryReserveError) -> String {
    rustgis_data::error::ErrorCode::OutOfMemory.message(format!("{name}: not enough memory to copy its features in the offline area: {e}"))
}

/// Takes away a layer's link to the GeoPackage or PostGIS table it was loaded from for editing
/// (`gpkg.saveEdits`, `pg.saveEdits`), for a copy that holds only some of its rows: an offline
/// area's or a field package's. Saving such a copy to the table would delete every row the copy
/// lacks. Returns whether it had one.
pub(crate) fn unbind_table_edits(l: &mut rustgis_map::Layer) -> bool {
    let had = l.gpkg.is_some() || l.postgis.is_some();
    l.gpkg = None;
    l.postgis = None;
    had
}

/// [`unbind_table_edits`] for each layer of `m`, as the number of layers that had a link.
pub(crate) fn unbind_map_table_edits(m: &mut rustgis_map::Map) -> usize {
    m.layers.iter_mut().map(unbind_table_edits).filter(|had| *had).count()
}

fn offline_map_name(area: &str) -> String {
    format!("{area}{}", super::field::OFFLINE)
}

/// Legacy areas were saved without IDs. Give one an ID before binding a map to it.
fn ensure_area_id(area: &mut OfflineArea) -> Result<String, String> {
    if area.id.is_empty() {
        area.id = crate::project::field_id()?;
    }
    Ok(area.id.clone())
}

/// Finds the open copy by identity before trying the original title of an unmarked map.
fn offline_map_index(project: &Project, area: &OfflineArea) -> Option<usize> {
    let maps = &project.maps;
    let by_id = maps.iter().position(|m| m.offline_area_id.as_deref().is_some_and(|id| id == area.id));
    by_id.or_else(|| {
        let name = offline_map_name(&area.name);
        maps.iter()
            .position(|m| m.offline_area_id.is_none() && m.name.eq_ignore_ascii_case(&name) && !m.name.eq_ignore_ascii_case(&area.map))
    })
}

/// Resolves the reverse association using the same precedence as opening the area.
pub(crate) fn map_area_index(project: &Project, map: usize) -> Option<usize> {
    project.offline_areas.iter().position(|area| offline_map_index(project, area) == Some(map))
}

/// Before a rename takes away a legacy copy's only link to its area, record the area ID.
pub(crate) fn bind_offline_map_before_rename(project: &mut Project, map: usize) -> Result<(), String> {
    if project.maps.get(map).is_some_and(|m| m.offline_area_id.is_none())
        && let Some(area) = map_area_index(project, map).and_then(|i| project.offline_areas.get_mut(i))
    {
        let id = ensure_area_id(area)?;
        if let Some(m) = project.maps.get_mut(map) {
            m.offline_area_id = Some(id);
        }
    }
    Ok(())
}

/// Unlinks table edits on marked offline copies and on legacy copies matched to an area.
pub(crate) fn unbind_offline_maps(project: &mut Project) -> usize {
    let offline: Vec<usize> = project.offline_areas.iter().filter_map(|a| offline_map_index(project, a)).collect();
    project
        .maps
        .iter_mut()
        .enumerate()
        .filter(|(i, m)| m.offline_area_id.is_some() || offline.contains(i))
        .map(|(_, m)| unbind_map_table_edits(m))
        .sum()
}

/// Says that `n` layers of an offline copy no longer save to their tables, when `n` isn't 0.
pub(crate) fn note_unbound(s: &mut Session, n: usize, copy: &str) {
    if n > 0 {
        s.notify(
            format!(
                "{n} layer(s) of {copy} were loaded for editing from a GeoPackage or PostGIS table: the copy holds only some of their rows, so it doesn't save to the table. Bring its edits back with Sync or Bring Back, then save the table from the map they come back to"
            ),
            false,
        );
    }
}

/// Most offline areas a project keeps (each holds a copy of its features).
const MAX_AREAS: usize = 20;

/// Makes an offline area of the active map: a snapshot of its feature layers' features in `extent`
/// (the view's, unless one is given), which a later sync, or a field package's return without a
/// list of its changes, is compared against. It gets its identities and its home project's here;
/// its return check waits until a field package is first made of it.
pub(crate) fn offline_download(s: &mut Session, p: &Value) -> CmdResult {
    crate::project::ensure_map_imports_complete(s.map())?;
    let e = match p.get("extent").and_then(Value::as_array) {
        Some(a) => {
            let n: Vec<f64> = a.iter().filter_map(Value::as_f64).collect();
            match n.as_slice() {
                [x0, y0, x1, y1] if x0 < x1 && y0 < y1 => Extent::new(*x0, *y0, *x1, *y1),
                _ => return Err("extent is [minLon, minLat, maxLon, maxLat]".into()),
            }
        }
        None => view_extent(s),
    };
    if e.is_empty() {
        return Err("the extent is empty".into());
    }
    let base = ps(p, "name")
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .map(|n| n.chars().take(200).collect())
        .unwrap_or_else(|| format!("{} offline", s.map().name));
    let mut name = base.clone();
    let mut i = 1;
    // Unique among areas, and its offline map's name ("<area> (offline)") unused by other maps.
    let taken = |s: &Session, n: &str| {
        s.project.offline_areas.iter().any(|a| a.name.eq_ignore_ascii_case(n))
            || s.project.maps.iter().any(|m| m.name.eq_ignore_ascii_case(&offline_map_name(n)))
    };
    while taken(s, &name) {
        i += 1;
        name = format!("{base} {i}");
    }
    if s.project.offline_areas.len() >= MAX_AREAS {
        return Err(format!("a project keeps at most {MAX_AREAS} offline areas; remove one first"));
    }
    let id = crate::project::field_id()?;
    let origin_id = if s.project.origin_id.is_empty() { crate::project::field_id()? } else { s.project.origin_id.clone() };
    let bound = s.map().layers.iter().filter(|l| !l.is_raster() && (l.gpkg.is_some() || l.postgis.is_some())).count();
    let data = snapshot(s.map_mut(), &e)?;
    let features: usize = data.layers.iter().map(|l| l.dataset.features.len()).sum();
    let t = now();
    s.project.origin_id = origin_id;
    s.project.offline_areas.push(OfflineArea {
        id,
        name: name.clone(),
        map: s.map().name.clone(),
        extent: e,
        created: t,
        synced: t,
        generation: String::new(),
        returned: Vec::new(),
        ids: Default::default(),
        conflicts: Default::default(),
        data,
    });
    note_unbound(s, bound, &format!("the offline area '{name}'"));
    Ok(json!({"name": name, "features": features}))
}

/// Where each of `from`'s fields is in `to`, by name (field lookup ignores case; aliases are display
/// metadata): `None` for one `to` hasn't.
fn by_name(from: &[rustgis_data::Field], to: &[rustgis_data::Field]) -> Vec<Option<usize>> {
    from.iter().map(|f| to.iter().position(|t| t.name.eq_ignore_ascii_case(&f.name))).collect()
}

/// Whether rows `a` and `b` hold the same place, the same heights and measures, and the same value in each of `a`'s fields, `map[i]`
/// being `a`'s field `i` in `b`. A field of `a` that `b` hasn't is passed over, or, when `strict`,
/// the same only while Null.
fn same_on(a: rustgis_data::RowRef<'_>, b: rustgis_data::RowRef<'_>, map: &[Option<usize>], strict: bool) -> bool {
    same_shape(a, b)
        && a.values().enumerate().all(|(i, v)| match map.get(i).copied().flatten() {
            Some(j) => b.value(j) == v,
            None => !strict || v == rustgis_data::Value::Null,
        })
}

/// Whether rows `a` and `b` hold the same place with the same heights and measures.
fn same_shape(a: rustgis_data::RowRef<'_>, b: rustgis_data::RowRef<'_>) -> bool {
    a.geometry() == b.geometry() && a.zm() == b.zm()
}

/// Copies edits made to an offline area (in its offline map, if open) back to its source map by
/// feature id: the values and shapes changed there and new features update the source, deleted ones
/// are removed from it. A value or shape changed in the source too since the last sync takes the
/// area's version (or its deletion), and is reported with a warning, as is an offline edit to a
/// feature since deleted from the source.
/// Then the area is refreshed from the source.
fn offline_sync(s: &mut Session, p: &Value) -> CmdResult {
    let n = ps(p, "name").ok_or("name is required")?;
    let ai = s.project.offline_areas.iter().position(|a| a.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no offline area '{n}'"))?;
    let area = s.project.offline_areas.get(ai).cloned().ok_or("no such area")?;
    let edited = offline_map_index(&s.project, &area).and_then(|i| s.project.maps.get(i)).cloned().unwrap_or_else(|| area.data.clone());
    sync_area(s, ai, &edited, "")
}

/// A layer's conversion error in a sync, named by the layer; a cancel stays a cancel, as the
/// command's other cancels read.
pub(crate) fn sync_error(layer: &str, e: String) -> String {
    if e == rustgis_data::DataError::Cancelled.to_string() { e } else { format!("cannot sync layer '{layer}': {e}") }
}

/// Copies the edits `edited` holds of offline area `ai` (its offline map, here or from a field
/// package) back to the area's source map, as [`offline_sync`] describes, and refreshes the area.
///
/// A feature added offline keeps its id when it is above every id the source layer had or keeps new
/// ones above, and no row uses it ([`super::field_changes::id_at_home`]), so the next sync of the
/// same copy (a field package's phone keeps its ids) finds it again as the same feature. Otherwise
/// it takes the next free one above them, counted in `renumbered` (a field package's Bring Back
/// says it; an offline map here is renewed from the source after the sync, so it has the new id): a
/// later sync of a copy that kept the old id finds it under it, so the source's copy is deleted and
/// the area's added again (no feature twice, but a new id, and a change made to it here meanwhile is
/// said as a conflict).
///
/// Each conflict's losing version is kept on the area ([`keep_conflicts`]), named by `package`, the
/// field package that brought `edited` (empty for a sync).
pub(crate) fn sync_area(s: &mut Session, ai: usize, edited: &rustgis_map::Map, package: &str) -> CmdResult {
    // The features that lost their heights and measures to a shape from the area without any, and
    // the versions that lost. A sync that fails is undone whole, so it has none to say or keep.
    let mut drops = rustgis_data::ZmDrops::default();
    let mut lost = Vec::new();
    let name = s.project.offline_areas.get(ai).map(|a| a.name.clone()).unwrap_or_default();
    let done = sync_area_counting(s, ai, edited, package, &mut drops, &mut lost)?;
    keep_conflicts(s, ai, lost);
    if let Some(said) = drops.note(&format!("Offline area '{name}'")) {
        s.say(said);
    }
    Ok(done)
}

/// [`sync_area`], counting into `drops` the features whose heights and measures it dropped, and
/// adding to `lost` the versions it replaced or left out.
fn sync_area_counting(
    s: &mut Session,
    ai: usize,
    edited: &rustgis_map::Map,
    package: &str,
    drops: &mut rustgis_data::ZmDrops,
    lost: &mut Vec<AreaConflict>,
) -> CmdResult {
    let area = s.project.offline_areas.get(ai).cloned().ok_or("no such area")?;
    let offline_map = offline_map_index(&s.project, &area);
    let si = s
        .project
        .maps
        .iter()
        .position(|m| m.name.eq_ignore_ascii_case(&area.map))
        .ok_or_else(|| format!("the source map '{}' is gone", area.map))?;
    crate::project::ensure_map_imports_complete(s.project.maps.get(si).ok_or("the source map is gone")?)?;
    // The area's packages are of the state it has now; after this sync it is another: a package
    // made before it (one a phone still holds) would no longer be of the area as it is. An area no
    // package was made of has none to tell apart.
    let next_generation = if area.generation.is_empty() { None } else { Some(crate::project::field_id()?) };
    let (mut updated, mut added, mut deleted, mut skipped) = (0, 0, 0, 0);
    // Added offline, given a fresh id: theirs was taken.
    let mut renumbered = 0usize;
    // Features changed in the source since the last sync whose changes the area's version (or its
    // deletion) replaced, and features changed offline whose edits a deletion in the source
    // dropped, as "layer #id".
    let (mut conflicts, mut dropped) = (Vec::new(), Vec::new());
    // Features deleted whose GeoPackage may hold more of them ([`warn_deleted_stored`]).
    let mut deleted_stored = Vec::new();
    let tag = |layer: &str, id: u64| format!("{layer} #{id}");
    if let Some(src) = s.project.maps.get_mut(si) {
        for ol in &edited.layers {
            // Layers are matched by id (the snapshot keeps them), so same-named layers don't mix.
            // Layers removed from either side since the download are left alone.
            let Some(sl) = src.layers.iter_mut().find(|l| l.id == ol.id && !l.is_raster()) else { continue };
            let (lname, sl_id) = (sl.name.clone(), sl.id);
            let lost_before = lost.len();
            // Without joined fields (#4161): they are no part of what either side edits.
            sl.detach_joins();
            let mut ol = ol.clone();
            ol.detach_joins();
            // Compared and merged in longitude/latitude, as a package returns its features, whatever
            // system the source, its last synced copy or the package hold them in; the source is
            // written back in its own, its unchanged places as stored (`results_from_lonlat`).
            let ol_ds = ol.dataset.in_lonlat().map_err(|e| sync_error(&ol.name, e))?;
            let synced_own = area.data.layers.iter().find(|l| l.id == ol.id).map(rustgis_map::Layer::own_dataset);
            let last_synced = synced_own.as_deref();
            let baseline = last_synced.map(|d| d.in_lonlat()).transpose().map_err(|e| sync_error(&ol.name, e))?;
            // Fields are matched by name, not by position: a field added to the source meanwhile, or
            // the fields put in another order, changes no feature's values. `to_source[i]` is the
            // area's field `i` in the source.
            let to_source = by_name(&ol_ds.fields, &sl.dataset.fields);
            let same_as_last = match (last_synced, &baseline) {
                (Some(b), Some(_)) if b.coord_crs() == ol.dataset.coord_crs() => b.features == ol.dataset.features,
                (_, Some(b)) => b.features == ol_ds.features,
                _ => false,
            };
            // An area field the source hasn't (removed there, or added offline), or has with another
            // type, has no place for the area's values; a field removed offline that the source
            // still has would come back with the refresh. Either is refused unless nothing changed
            // offline, its fields included.
            let mut misfits: Vec<&str> = ol_ds
                .fields
                .iter()
                .zip(&to_source)
                .filter(|(f, j)| j.and_then(|j| sl.dataset.fields.get(j)).is_none_or(|s| s.ty != f.ty))
                .map(|(f, _)| f.name.as_str())
                .collect();
            if let Some(b) = &baseline {
                misfits.extend(
                    b.fields
                        .iter()
                        .filter(|f| ol_ds.field_index(&f.name).is_none() && sl.dataset.field_index(&f.name).is_some())
                        .map(|f| f.name.as_str()),
                );
            }
            let fields_as_last = baseline.as_ref().is_some_and(|b| {
                b.fields.len() == ol_ds.fields.len()
                    && b.fields.iter().zip(&ol_ds.fields).all(|(x, y)| x.name.eq_ignore_ascii_case(&y.name) && x.ty == y.ty)
            });
            if !misfits.is_empty() && !(same_as_last && fields_as_last) {
                return Err(format!(
                    "cannot sync layer '{}': source and offline fields differ ({} not in both the area and the map '{}', or of another type in one); align the fields before syncing",
                    ol.name,
                    misfits.join(", "),
                    area.map
                ));
            }
            // Whether a feature was edited offline: the returned copy against the last synced one,
            // as they are when both are held in the same system (as an offline map in the project
            // and its area are), so a conversion that changed meanwhile (a datum grid downloaded)
            // can't make an unedited feature look edited; else both in longitude/latitude.
            type ById<'a> = std::collections::HashMap<u64, rustgis_data::RowRef<'a>>;
            fn by_id(d: &rustgis_data::Dataset) -> ById<'_> {
                d.features.rows().map(|r| (r.id(), r)).collect()
            }
            let raw: Option<(ById<'_>, ById<'_>, Vec<Option<usize>>)> = last_synced
                .filter(|b| b.coord_crs() == ol.dataset.coord_crs())
                .map(|b| (by_id(b), by_id(&ol.dataset), by_name(&ol.dataset.fields, &b.fields)));
            // The area's copies as last synced, in longitude/latitude: only features changed offline
            // since then go back, so edits made to the source meanwhile aren't overwritten by stale
            // copies.
            let base: ById<'_> = baseline.as_deref().map(by_id).unwrap_or_default();
            let to_base = baseline.as_ref().map(|b| by_name(&ol_ds.fields, &b.fields)).unwrap_or_default();

            let unchanged_offline = |fid: u64, now: rustgis_data::RowRef<'_>| match &raw {
                Some((raw_base, raw_now, map)) => {
                    raw_base.get(&fid).is_some_and(|b| raw_now.get(&fid).is_some_and(|n| same_on(*n, *b, map, true)))
                }
                None => base.get(&fid).is_some_and(|b| same_on(now, *b, &to_base, true)),
            };
            // Changed in the source since the last sync, in the fields it shares with the area: a
            // field the last synced copy lacks (added on both sides since) counts as Null there. Its
            // shape, heights and measures included, is asked for apart: the area's version doesn't
            // always replace it.
            let values_changed_at_home = |x: rustgis_data::RowRef<'_>| {
                base.get(&x.id()).is_some_and(|b| {
                    to_source.iter().enumerate().any(|(i, j)| {
                        j.is_some_and(|j| {
                            to_base.get(i).copied().flatten().map_or(rustgis_data::ValueRef::Null, |k| b.value(k)) != x.value(j)
                        })
                    })
                })
            };
            let shape_changed_at_home = |x: rustgis_data::RowRef<'_>| base.get(&x.id()).is_some_and(|b| !same_shape(*b, x));
            // The source's fields the area hasn't (added there since): a deletion offline loses their
            // values too.
            let source_only: Vec<usize> = (0..sl.dataset.fields.len()).filter(|j| !to_source.contains(&Some(*j))).collect();
            // The ids the area held when it was last synced.
            let had: std::collections::HashSet<u64> = base.keys().copied().collect();
            let now_ids: std::collections::HashSet<u64> = ol_ds.features.rows().map(|r| r.id()).collect();
            let held = (sl.dataset.coord_crs() != rustgis_data::raster::Crs::LonLat).then(|| sl.dataset.clone());
            if let Some(own) = &held {
                // A source feature with a place that can't be given in longitude/latitude is read
                // without its geometry: one outside the area is left as stored (`merged_from_lonlat`
                // takes it as the source holds it); one the area holds can't be compared, and
                // refuses the sync, naming it.
                let (lonlat, unplaced) = own.in_lonlat_leaving_out().map_err(|e| sync_error(&ol.name, e))?;
                if unplaced > 0
                    && let Some(fid) = own
                        .features
                        .rows()
                        .zip(lonlat.features.rows())
                        .find(|(o, l)| o.has_geometry() && !l.has_geometry() && (had.contains(&o.id()) || now_ids.contains(&o.id())))
                        .map(|(o, _)| o.id())
                {
                    return Err(sync_error(
                        &ol.name,
                        format!(
                            "{}: feature {fid} has a place in {} that can't be given in longitude/latitude, so it can't be compared with the area's",
                            own.name,
                            own.coord_crs().label()
                        ),
                    ));
                }
                sl.dataset = lonlat.into_owned();
            }
            // The features this sync writes, by their ids in the source: only these are converted
            // back to a held source's system.
            let mut written = std::collections::HashSet::new();
            // Every id the source had, or kept new ones above, before this sync: a feature added
            // offline keeps its own id only above it.
            let home_top = sl.dataset.features.highest_id();
            // Deletions first, so a fresh id given to a new feature below can't be swept away.
            let before = sl.dataset.features.len();
            let home_fields = &sl.dataset.fields;
            sl.dataset.features.retain_rows(|x| {
                let keep = !had.contains(&x.id()) || now_ids.contains(&x.id());
                // Deleted offline but changed in the source meanwhile, a value in a field only the
                // source has included.
                if !keep
                    && (values_changed_at_home(x)
                        || shape_changed_at_home(x)
                        || source_only.iter().any(|&j| x.value(j) != rustgis_data::Value::Null))
                {
                    conflicts.push(tag(&lname, x.id()));
                    // The map's feature lost: every value it held, and its shape.
                    let values =
                        home_fields.iter().zip(x.values()).filter(|(_, v)| !v.is_null()).map(|(f, v)| (f.name.clone(), v.to_value()));
                    lost.push(conflict(package, sl_id, &lname, x.id(), ConflictKind::Deleted, values.collect(), Some(x.shape())));
                }
                if !keep && sl.gpkg.as_ref().is_some_and(|edit| edit.may_hold_more(x.id())) {
                    deleted_stored.push(tag(&lname, x.id()));
                }
                keep
            });
            deleted += before - sl.dataset.features.len();
            // Where each id is in the source, and the id a feature added offline takes when its own
            // is taken: one above any the source, the area and the returning copy have, so it never
            // takes the free id of a feature added after it.
            let mut at: std::collections::HashMap<u64, usize> = sl.dataset.features.rows().enumerate().map(|(i, r)| (r.id(), i)).collect();
            let mut top = at
                .keys()
                .chain(had.iter())
                .copied()
                .chain(ol_ds.features.rows().map(|r| r.id()))
                .max()
                .unwrap_or(0)
                .max(sl.dataset.features.highest_id());
            // The rows whose shape the area's replaces, and where in the area's copy that is: written
            // together (`set_shapes`), in row order, so the map's vertices after each aren't moved
            // along for every one. Nothing below reads a shape written but its own row's, which is
            // written before it is looked at again.
            let mut shapes_written: Vec<(usize, usize)> = Vec::new();
            let mut pending = std::collections::HashSet::new();
            let write_shapes =
                |features: &mut rustgis_data::Features, rows: &mut Vec<(usize, usize)>, drops: &mut rustgis_data::ZmDrops| {
                    rows.sort_by_key(|&(r, _)| r);
                    features.set_shapes(rows.drain(..).map(|(r, at_area)| (r, ol_ds.features.row(at_area).and_then(|f| f.shape()))), drops);
                };
            for (at_area, f) in ol_ds.features.rows().enumerate() {
                let fid = f.id();
                if had.contains(&fid) {
                    let changed_offline = !unchanged_offline(fid, f);
                    let row = at.get(&fid).copied();
                    if row.is_some_and(|r| pending.contains(&r)) {
                        write_shapes(&mut sl.dataset.features, &mut shapes_written, drops);
                        pending.clear();
                    }
                    let differs = row.and_then(|r| sl.dataset.features.row(r)).map(|x| !same_on(f, x, &to_source, false));
                    match (row, differs) {
                        (Some(r), Some(true)) if changed_offline => {
                            // Only a shape that differs is written, and not one the area left as it
                            // was given it: where the feature is, and its heights, are then the
                            // map's own, changed there since.
                            let writes_shape = base.get(&fid).is_none_or(|b| !same_shape(*b, f))
                                && sl.dataset.features.row(r).is_some_and(|x| !same_shape(x, f));
                            // Likewise for values: only those changed offline are written, each with
                            // whether the map changed it too (which makes it a conflict).
                            let given = base.get(&fid);
                            let writes: Vec<(usize, usize, bool)> = to_source
                                .iter()
                                .enumerate()
                                .filter_map(|(i, j)| {
                                    let (j, x) = ((*j)?, sl.dataset.features.row(r)?);
                                    let was = given
                                        .and_then(|b| to_base.get(i).copied().flatten().map(|k| b.value(k)))
                                        .unwrap_or(rustgis_data::ValueRef::Null);
                                    (f.value(i) != was && x.value(j) != f.value(i)).then(|| (i, j, x.value(j) != was))
                                })
                                .collect();
                            if let Some(x) = sl.dataset.features.row(r) {
                                // The map's own changes the area's version replaces. A value or shape
                                // the map left as it was synced isn't lost: the area changed it.
                                let values: Vec<_> = writes
                                    .iter()
                                    .filter(|(.., at_home)| *at_home)
                                    .filter_map(|(_, j, _)| sl.dataset.fields.get(*j).map(|h| (h.name.clone(), x.value(*j).to_value())))
                                    .collect();
                                let shape = (writes_shape && shape_changed_at_home(x)).then(|| x.shape());
                                if !values.is_empty() || shape.is_some() {
                                    conflicts.push(tag(&lname, fid));
                                    lost.push(conflict(package, sl_id, &lname, fid, ConflictKind::Replaced, values, shape));
                                }
                            }
                            if writes_shape {
                                shapes_written.push((r, at_area));
                                pending.insert(r);
                            }
                            for &(i, j, _) in &writes {
                                sl.dataset.features.set_value(r, j, f.value(i).to_value());
                            }
                            // Counted only when the sync changes the map: a value or shape it already
                            // has isn't written.
                            if writes_shape || !writes.is_empty() {
                                written.insert(fid);
                                updated += 1;
                            }
                        }
                        // Changed offline but deleted from the source meanwhile: left deleted, and
                        // reported.
                        (None, _) if changed_offline => {
                            skipped += 1;
                            dropped.push(tag(&lname, fid));
                            // The area's edits lost: the values and shape it changed since the last
                            // sync, compared in longitude/latitude.
                            let was = base.get(&fid);
                            let values = ol_ds
                                .fields
                                .iter()
                                .zip(f.values())
                                .enumerate()
                                .filter(|(i, (_, v))| {
                                    let old = was.and_then(|b| to_base.get(*i).copied().flatten().map(|k| b.value(k)));
                                    old.unwrap_or(rustgis_data::ValueRef::Null) != *v
                                })
                                .map(|(_, (h, v))| (h.name.clone(), v.to_value()))
                                .collect();
                            let shape = was.is_none_or(|b| !same_shape(*b, f)).then(|| f.shape());
                            lost.push(conflict(package, sl_id, &lname, fid, ConflictKind::Dropped, values, shape));
                        }
                        _ => {}
                    }
                } else {
                    // Added offline: its own id when the source and the area haven't used it, else
                    // a fresh one above any they have (its id clashed with one outside the area).
                    let (id, renewed) =
                        super::field_changes::id_at_home(fid, home_top, at.contains_key(&fid) || had.contains(&fid), top, &lname)?;
                    renumbered += usize::from(renewed);
                    top = top.max(id);
                    let mut attrs = vec![rustgis_data::Value::Null; sl.dataset.fields.len()];
                    for (i, j) in to_source.iter().enumerate() {
                        if let Some(cell) = j.and_then(|j| attrs.get_mut(j)) {
                            *cell = f.value(i).to_value();
                        }
                    }
                    at.insert(id, sl.dataset.features.len());
                    sl.dataset.features.push_row(rustgis_data::Feature::with_shape(id, f.shape(), attrs));
                    written.insert(id);
                    added += 1;
                }
            }
            write_shapes(&mut sl.dataset.features, &mut shapes_written, drops);
            if let Some(own) = held {
                // Its own coordinates back while the merge is converted (and kept, should that fail):
                // the features it left as they were stay as stored, only those it wrote are converted.
                let merged = std::mem::replace(&mut sl.dataset, own);
                sl.dataset = sl.dataset.merged_from_lonlat(merged, &written).map_err(|e| {
                    // The layer is as it was, so nothing in it lost.
                    lost.truncate(lost_before);
                    sync_error(&ol.name, e)
                })?;
            }
            sl.selection.clear();
            sl.touch_geometry();
        }
    }
    renew_area(s, ai, si, offline_map, next_generation)?;
    // Never silent: say which features lost an edit, so they can be checked (Undo puts the
    // source's versions back, and Data › Offline › Conflicts shows the versions that lost).
    let listed = |ids: &[String]| {
        let mut said: Vec<String> = ids.iter().take(20).cloned().collect();
        if ids.len() > 20 {
            said.push(format!("{} more", ids.len() - 20));
        }
        said.join(", ")
    };
    if !conflicts.is_empty() {
        s.notify(
            format!(
                "Offline area '{}': {} feature(s) were changed in the map '{}' since the last sync and also edited or deleted in the area, so the area's version replaced the map's changes: {}. Undo restores the map's versions, and Data › Offline › Conflicts keeps the versions that lost",
                area.name,
                conflicts.len(),
                area.map,
                listed(&conflicts)
            ),
            false,
        );
    }
    if !dropped.is_empty() {
        s.notify(
            format!(
                "Offline area '{}': {} feature(s) edited in the area were deleted from the map '{}' meanwhile, so those edits were dropped: {}. Data › Offline › Conflicts keeps the versions that lost",
                area.name,
                dropped.len(),
                area.map,
                listed(&dropped)
            ),
            false,
        );
    }
    warn_deleted_stored(s, &area.name, &area.map, &deleted_stored, listed);
    Ok(
        json!({"updated": updated, "added": added, "deleted": deleted, "skipped": skipped, "conflicts": conflicts.len(), "renumbered": renumbered}),
    )
}

/// Warns of `features`, which a sync or a Bring Back deleted from `map` while their GeoPackage may hold more
/// of them than the layer did. A merge or cut in the area comes back as a deletion like any other, so it
/// can't be refused as it is in the map.
pub(crate) fn warn_deleted_stored(s: &mut Session, area: &str, map: &str, features: &[String], listed: impl Fn(&[String]) -> String) {
    if !features.is_empty() {
        s.warn(format!(
            "Offline area '{area}': the GeoPackage may hold curves, or parts that weren't loaded, of {} feature(s) deleted from the map '{map}': {}. Saving the table deletes the only copy of them; Undo puts the features back",
            features.len(),
            listed(features)
        ));
    }
}

/// The offline area `p` names (`name`).
fn area_index(s: &Session, p: &Value) -> Result<usize, String> {
    let n = ps(p, "name").ok_or("name is required")?;
    s.project.offline_areas.iter().position(|a| a.name.eq_ignore_ascii_case(n)).ok_or_else(|| format!("no offline area '{n}'"))
}

/// Conflict `c`, the `i`th of its area, as `offline.conflicts` lists it: its values as JSON, and
/// the shape that lost as GeoJSON with its heights (null for none, or for one with a coordinate that
/// isn't a number) when the shape lost, its vertices' measures beside it as `m`.
fn conflict_json(i: usize, c: &AreaConflict) -> Value {
    let values: serde_json::Map<String, Value> = c.values.iter().map(|(n, v)| (n.clone(), v.to_json())).collect();
    let mut out = json!({
        "index": i,
        "at": c.at,
        "package": c.package,
        "layer": c.layer,
        "layerName": c.layer_name,
        "feature": c.feature,
        "kind": c.kind,
        "values": values,
    });
    if c.shape
        && let Some(o) = out.as_object_mut()
    {
        // A shape with a coordinate that isn't a number has no GeoJSON: null, counted by the caller.
        let lost = c.lost_shape().ok().flatten().filter(|s| s.geometry().is_finite());
        let shape = lost.as_ref().map_or(Value::Null, |s| rustgis_data::io::geometry_to_geojson_with(s.geometry(), s.zm()));
        o.insert("geometry".into(), shape);
        // GeoJSON has no place for measures: a list beside it, `null` for a vertex without one.
        if let Some(m) = &c.m {
            o.insert("m".into(), json!(m));
        }
    }
    out
}

/// A conflict found now in layer `layer` (`layer_name`) of an offline area's map, for feature
/// `feature`, keeping `values` and, when given, `shape` (in longitude/latitude) as the version that
/// lost.
pub(crate) fn conflict(
    package: &str,
    layer: u32,
    layer_name: &str,
    feature: u64,
    kind: ConflictKind,
    values: Vec<(String, rustgis_data::Value)>,
    shape: Option<Option<rustgis_data::Shape>>,
) -> AreaConflict {
    let lost = shape.is_some();
    let (geometry, zm) = shape.flatten().map_or((None, None), |shape| {
        let (geometry, zm) = shape.into_parts();
        (Some(geometry), zm)
    });
    let (z, m) = rustgis_data::PerVertex::lists(zm.as_ref());
    AreaConflict {
        at: now(),
        package: package.to_string(),
        layer,
        layer_name: layer_name.to_string(),
        feature,
        kind,
        values,
        shape: lost,
        geometry,
        z: z.map(rustgis_data::PerVertex::into_owned),
        m: m.map(rustgis_data::PerVertex::into_owned),
    }
}

/// Keeps `found`, the versions a sync or a Bring Back of offline area `ai` replaced or left out,
/// on the area after those kept before, so they can be looked at after the notice has gone (the
/// command's Undo takes them away again, with its changes).
pub(crate) fn keep_conflicts(s: &mut Session, ai: usize, found: Vec<AreaConflict>) {
    if let Some(a) = s.project.offline_areas.get_mut(ai) {
        a.conflicts.extend(found.into_iter().map(std::sync::Arc::new));
    }
}

/// Renews offline area `ai` from its source map `si` once edits have come back to it: its snapshot,
/// its offline map `offline_map` (when open) and its sync time, so a package made of it next holds
/// what came home. `next_generation` is its new return check, for an area a package was made of: a
/// package made before, with no list of its changes, was compared with the snapshot replaced here.
pub(crate) fn renew_area(
    s: &mut Session,
    ai: usize,
    si: usize,
    offline_map: Option<usize>,
    next_generation: Option<String>,
) -> Result<(), String> {
    // The edits home may have turned lines round: their labels are put right before they are copied.
    s.keep_slid_labels();
    let (extent, id) = s.project.offline_areas.get(ai).map(|a| (a.extent, a.id.clone())).ok_or("no such area")?;
    let fresh = s.project.maps.get_mut(si).map(|m| snapshot(m, &extent)).ok_or("the source map is gone")??;
    if let Some(m) = offline_map.and_then(|i| s.project.maps.get_mut(i)) {
        let name = m.name.clone();
        *m = fresh.clone();
        m.name = name;
        m.offline_area_id = (!id.is_empty()).then(|| id.clone());
        // A copy of the source map: a map, and layers, of its own.
        m.renew_instance_id();
        let mut read_as = Vec::new();
        for l in &mut m.layers {
            read_as.push((l.name.clone(), l.instance_id(), l.id));
            l.renew_instance_id();
        }
        super::join::follow_copies(m, &read_as);
    }
    if let Some(a) = s.project.offline_areas.get_mut(ai) {
        a.data = fresh;
        a.synced = now();
        if let Some(id) = next_generation {
            a.generation = id;
        }
    }
    Ok(())
}

/// Whether offline area `ai`'s offline map is open with edits not synced to its map yet: a feature
/// layer whose rows or fields differ from the area's snapshot, or one added or removed. What is
/// still shared with the snapshot is the same without being compared.
pub(crate) fn area_unsynced(project: &Project, ai: usize) -> bool {
    let (Some(area), Some(open)) = (project.offline_areas.get(ai), area_map_index(project, ai).and_then(|i| project.maps.get(i))) else {
        return false;
    };
    let layers = |m: &rustgis_map::Map| m.layers.iter().filter(|l| !l.is_raster()).map(|l| l.id).collect::<std::collections::BTreeSet<_>>();
    layers(open) != layers(&area.data)
        || open.layers.iter().filter(|l| !l.is_raster()).any(|l| {
            area.data.layers.iter().find(|b| b.id == l.id).is_none_or(|b| {
                // Neither side's joined columns (#4161): they are not synced.
                let (ours, theirs) = (l.own_dataset(), b.own_dataset());
                // Coordinates read in another system (Define Projection) are an edit though the rows
                // are the same.
                ours.coord_crs() != theirs.coord_crs()
                    || ours.crs != theirs.crs
                    || ours.fields != theirs.fields
                    || (!super::join::own_unchanged(l, &theirs) && ours.features != theirs.features)
            })
        })
}

/// Where offline area `ai`'s open offline map is, if it is open.
pub(crate) fn area_map_index(project: &Project, ai: usize) -> Option<usize> {
    project.offline_areas.get(ai).and_then(|area| offline_map_index(project, area))
}

/// Binds the elevation raster and literal selected-line source.
fn profile_inputs(input: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let s = input;
    let mut inputs = super::Inputs::given(s.map(), p, "layer")?.ok_or("layer is required")?;
    inputs.extend(super::Inputs::named(s.map(), [profile_lines(p)?])?);
    Ok(inputs)
}

/// Parses the same required line-layer name used by profile extraction.
fn profile_lines(p: &Value) -> Result<&str, String> {
    ps(p, "lines").ok_or("lines (a line layer) is required".into())
}
