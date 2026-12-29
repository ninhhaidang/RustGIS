//! The sheet `layout.publication` would make, drawn without touching the project (#3475).

use rustgis_render::layout::PagePending;
use serde_json::Value;

use crate::Session;
use crate::undo_memory::ReadRows;

/// The resolution a preview is drawn at.
pub const PREVIEW_DPI: f64 = 36.0;

/// A publication sheet as it would be made.
pub struct PublicationPreview {
    pub pixmap: tiny_skia::Pixmap,
    /// What was still on its way when it was drawn.
    pub pending: PagePending,
    /// What `layout.publication` warns of and says, and what an export of the page would say it
    /// leaves out.
    pub warnings: Vec<String>,
}

/// Makes a copy of `s` to run `layout.publication` on, or draw a report's preview from
/// ([`crate::cmd::report::preview_work`]), there or on another thread: what they read of the
/// session, with the logins already open (it opens none). Its streamed layers are read anew
/// ([`rustgis_map::Map::detach_reads`]).
pub(crate) fn copy_of(s: &Session) -> impl FnOnce() -> (ReadRows, Session) + Send + 'static {
    let mut project = s.project.clone();
    for m in &mut project.maps {
        m.detach_reads();
        for source in m.layers.iter_mut().filter_map(|l| l.source.as_mut()) {
            source.leave_unsaid();
        }
    }
    copy_with(s, project)
}

/// Makes a copy of `s` to make an export's file from, on another thread: [`copy_of`], with what
/// else an item's writer reads (the folder a project is saved in, session-only constructions, the
/// open presentation and report, the reliefs to say of once they land). Its layers say again what their reads lose, as each output
/// reports its own losses ([`rustgis_map::Map::detach_output`]).
pub(crate) fn output_copy(s: &Session) -> impl FnOnce() -> (ReadRows, Session) + Send + 'static {
    let mut project = s.project.clone();
    for m in &mut project.maps {
        m.detach_output();
    }
    let (path, constructions) = (s.path.clone(), s.constructions.clone());
    let (presentation, report) = (s.active_presentation, s.active_report);
    let landing = s.reliefs_landing.clone();
    let copy = copy_with(s, project);
    move || {
        let (rows, mut copy) = copy();
        copy.reliefs_landing = landing;
        (copy.path, copy.constructions) = (path, constructions);
        (copy.active_presentation, copy.active_report) = (presentation, report);
        (rows, copy)
    }
}

/// A copy of `s` holding `project`, a copy of its project with the reads left to `s`.
fn copy_with(s: &Session, project: crate::project::Project) -> impl FnOnce() -> (ReadRows, Session) + Send + 'static {
    let (extensions, connections, web_logins) = (s.extensions().clone(), s.connections.clone(), s.web_logins.borrowing_open());
    let selections: Vec<(String, String)> =
        s.database_logins.web_selections().into_iter().map(|(origin, id)| (origin.to_string(), id.to_string())).collect();
    let requests = s.diagnostics.capture();
    let (view_size, active_layer, opened) = (s.view_size, s.active_layer, s.opened);
    let (in_place_wait, raster_defaults, grids, auto_cache) =
        (s.in_place_wait, s.raster_defaults.clone(), s.offers_grid_downloads, s.auto_cache);
    let (favourite, arrangements) = (s.layout_favourite.clone(), s.layout_arrangements.clone());
    let readers = s.undo_memory.readers();
    // Rows the copy shares stay counted while it holds them, should this session let them go.
    let retained = readers.retain(crate::undo_memory::allocations(&project));
    move || {
        let mut copy = Session::new(project);
        copy.set_extensions(extensions);
        copy.connections = connections;
        copy.web_logins = web_logins;
        for (origin, id) in &selections {
            copy.database_logins.select(crate::connections::WEB, origin, id);
        }
        copy.requests_into = Some(requests);
        (copy.view_size, copy.active_layer, copy.opened) = (view_size, active_layer, opened);
        (copy.in_place_wait, copy.raster_defaults, copy.offers_grid_downloads, copy.auto_cache) =
            (in_place_wait, raster_defaults, grids, auto_cache);
        (copy.layout_favourite, copy.layout_arrangements) = (favourite, arrangements);
        // The copy shares this session's rows, which this session already counts (#2431).
        copy.undo_memory.memory = None;
        copy.undo_memory.use_readers(readers);
        copy.sync_policy_generation();
        (retained, copy)
    }
}

/// [`copy_of`], made here.
#[cfg(test)]
pub(crate) fn preview_copy(s: &Session) -> Session {
    copy_of(s)().1
}

/// What draws the sheet `layout.publication` with `params` would make, at [`PREVIEW_DPI`] without
/// waiting for what is still on its way, here or on a thread of its own; `s` doesn't change. Its
/// refusal is the error, and so is a bug caught in the drawing, with its incident (natively: the
/// browser stops at a panic). The command reads streamed layers as it does when run on `s`, and
/// what the whole drawing asks of servers goes in `s`'s Diagnostics.
pub fn publication_preview_work(s: &Session, params: Value) -> impl FnOnce() -> Result<PublicationPreview, String> + Send + 'static {
    let (copy, requests) = (copy_of(s), s.diagnostics.capture());
    move || {
        let _requests = requests.enter();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || draw(copy, &params)))
            .unwrap_or_else(|payload| Err(rustgis_data::incident::bug("The preview", payload.as_ref())))
    }
}

/// Runs `layout.publication` with `params` on the copy `copy` makes and draws the sheet.
fn draw(copy: impl FnOnce() -> (ReadRows, Session), params: &Value) -> Result<PublicationPreview, String> {
    // Bound first, so it is dropped after the copy.
    let (_retained, mut copy) = copy();
    let made = copy.run("layout.publication", params)?;
    let li = copy.project.layouts.len().checked_sub(1).ok_or("no layout")?;
    // The page as an export draws it, but without waiting, and what it leaves out said alike.
    let mut pending = PagePending::default();
    let pixmap = super::export::layout_page(&mut copy, li, PREVIEW_DPI, None, |layout, maps, info| {
        let (pixmap, short) = rustgis_render::layout::render_preview(layout, maps, PREVIEW_DPI, info)?;
        pending = short;
        Ok(pixmap)
    })?;
    // What Create answers, then what it and the drawing say as notices.
    let mut warnings: Vec<String> =
        made["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(String::from)).collect();
    warnings.extend(copy.take_said(crate::notice_text::NoticeText::term("The preview")).into_iter().map(|n| n.text));
    Ok(PublicationPreview { pixmap, pending, warnings })
}

/// [`publication_preview_work`], done here.
pub fn publication_preview(s: &Session, params: &Value) -> Result<PublicationPreview, String> {
    publication_preview_work(s, params.clone())()
}
