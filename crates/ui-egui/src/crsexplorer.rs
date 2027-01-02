//! The coordinate systems explorer: one window, opened from the globe beside a coordinate system
//! box, to search and filter the systems RustGIS can use and read a system's card. A system taken
//! there goes back to the box that asked, as if it had been typed.
//!
//! The area shown on a card is the bounding box of the system's area of use as the registry gives
//! it, in longitude and latitude, not the outline of a country or region.
//!
//! The window's state lives in the interface (like the list of a box), not in a command: it holds
//! which box asked, a notion that means nothing without a screen.

mod globe;

use crate::crspicker::{Offer, map_usable};
use crate::theme::Tokens;
use egui::{Color32, Id, Pos2, Sense, Shape, Stroke, Ui, pos2, vec2};
use rustgis_engine::data::raster::crs_search::{self, Found, Kind};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// The preference that keeps the starred systems: one code per line, in the order they were starred.
pub(crate) const FAVORITES_PREF: &str = "favorite_crs";

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum KindFilter {
    #[default]
    All,
    Geographic,
    Projected,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Authority {
    #[default]
    All,
    Epsg,
    Esri,
}

/// How the systems are laid out: one list, or grouped to browse.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum View {
    #[default]
    List,
    ByType,
    ByPlace,
}

/// A row of a grouped view: a group's header, or a system inside the groups above it.
#[derive(Clone, PartialEq, Debug)]
enum Row {
    Group {
        id: String,
        label: String,
        count: usize,
        depth: u8,
        open: bool,
    },
    /// A system, how deep, and the id of the group it is in: a system may be in several.
    System(&'static Found, u8, Arc<str>),
}

/// `list` as the rows of `view` (not [`View::List`]): each group followed by its systems when it is
/// in `open`, or always with `all_open`. A system whose area names several places is under each of
/// them, so a group's count is what it holds, and the counts of the places add up to more than the list.
fn tree_rows(list: &[&'static Found], view: View, open: &HashSet<String>, all_open: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    // The id of the group when it is open, to name the systems in it.
    let group = |rows: &mut Vec<Row>, id: String, label: String, depth: u8, members: &[&'static Found]| -> Option<Arc<str>> {
        let shown = all_open || open.contains(&id);
        let shared: Arc<str> = Arc::from(id.as_str());
        rows.push(Row::Group { id, label, count: members.len(), depth, open: shown });
        shown.then_some(shared)
    };
    match view {
        View::List => {}
        View::ByType => {
            for (kind, label, id) in
                [(Kind::Geographic, tl_raw!("Geographic"), "type:geographic"), (Kind::Projected, tl_raw!("Projected"), "type:projected")]
            {
                let members: Vec<_> = list.iter().copied().filter(|f| f.kind == kind).collect();
                if members.is_empty() {
                    continue;
                }
                let Some(gid) = group(&mut rows, id.into(), label.into(), 0, &members) else {
                    continue;
                };
                if kind == Kind::Geographic {
                    rows.extend(members.iter().map(|f| Row::System(f, 1, gid.clone())));
                    continue;
                }
                let mut methods: BTreeMap<&str, Vec<&'static Found>> = BTreeMap::new();
                for f in &members {
                    methods.entry(f.method.as_deref().unwrap_or_default()).or_default().push(f);
                }
                // The ones with no method last, under «Other».
                let none = methods.remove("");
                for (method, held) in methods.into_iter().map(|(m, h)| (Some(m), h)).chain(none.map(|h| (None, h))) {
                    let label = method.map_or_else(|| tl_raw!("Other").to_string(), str::to_string);
                    if let Some(gid) = group(&mut rows, format!("{id}/{}", method.unwrap_or_default()), label, 1, &held) {
                        rows.extend(held.iter().map(|f| Row::System(f, 2, gid.clone())));
                    }
                }
            }
        }
        View::ByPlace => {
            // By the place in lower case, so `USA` and `Usa` are one; its smallest spelling is shown.
            let mut places: BTreeMap<String, (String, Vec<&'static Found>)> = BTreeMap::new();
            let mut none = Vec::new();
            for f in list {
                let named = crs_search::area_places(f.area.as_deref().unwrap_or_default());
                if named.is_empty() {
                    none.push(*f);
                }
                // An area naming a place twice lists the system once under it.
                let mut seen = HashSet::new();
                for place in named.into_iter().filter(|p| seen.insert(p.to_lowercase())) {
                    let held = places.entry(place.to_lowercase()).or_insert_with(|| (place.clone(), Vec::new()));
                    // The same spelling whatever the order of the list: `USA` before `Usa`.
                    if place < held.0 {
                        held.0 = place;
                    }
                    held.1.push(f);
                }
            }
            for (key, (label, held)) in places {
                if let Some(gid) = group(&mut rows, format!("place:{key}"), label, 0, &held) {
                    rows.extend(held.iter().map(|f| Row::System(f, 1, gid.clone())));
                }
            }
            if none.is_empty() {
                return rows;
            }
            if let Some(gid) = group(&mut rows, "place:".into(), tl_raw!("Other areas").into(), 0, &none) {
                rows.extend(none.iter().map(|f| Row::System(f, 1, gid.clone())));
            }
        }
    }
    rows
}

/// The rows of a grouped view, with what they were made for: the list (by identity), the view, whether a
/// search kept every group open, and the count of changes to the open groups.
#[derive(Clone)]
struct TreeCache {
    list: Arc<Vec<&'static Found>>,
    view: View,
    all_open: bool,
    stamp: u64,
    rows: Arc<Vec<Row>>,
}

/// What the list was last made for, so it is made again only when that changes.
#[derive(Clone, PartialEq)]
struct Key {
    query: String,
    kind: KindFilter,
    authority: Authority,
    projected_only: bool,
    /// The place the systems must cover: the map's center, as the bits of its `(lon, lat)`.
    covers: Option<(u64, u64)>,
    favorites_only: bool,
    /// The starred systems, as far as they filter (**Favorites only**); empty otherwise, so a star
    /// doesn't make the list again.
    keep: Vec<String>,
    /// The starred and the recently used systems that come first in the list, as they were when the
    /// search or a filter last changed what is listed.
    rank_favorites: Vec<String>,
    rank_recent: Vec<String>,
}

impl Key {
    /// What the list holds, as opposed to how it is ranked or where the map's center is: when it
    /// changes the list starts again from its top, ranked anew. Every field that filters is here but
    /// `keep`: with **Favourites only** on, taking a star off drops its row where it is, without
    /// scrolling the list back to its top.
    fn narrowing(&self) -> (&str, KindFilter, Authority, bool, bool, bool) {
        (&self.query, self.kind, self.authority, self.projected_only, self.covers.is_some(), self.favorites_only)
    }
}

/// What the map has, for the window that chooses its system: the one in use, and the project's and the
/// first layer's, each as the code the map would be drawn in and the name of the system it comes from
/// (a hover text), or why it can't be.
#[derive(Clone, Default)]
struct MapInput {
    current: String,
    project: Option<Result<(String, String), String>>,
    first: Option<Result<(String, String), String>>,
}

#[derive(Clone, Default)]
struct Explorer {
    open: bool,
    /// The box that asked for a system (its salt) and what it may take.
    target: Option<(String, Offer)>,
    query: String,
    kind: KindFilter,
    authority: Authority,
    /// Only the systems whose area of use holds the map's center.
    covers_center: bool,
    /// Only the starred systems.
    favorites_only: bool,
    view: View,
    /// The groups of a grouped view that are open, by id, and a count of changes to them.
    open_groups: HashSet<String>,
    open_stamp: u64,
    /// The rows of the grouped view: made for this list, view, searching or not, and these groups.
    tree: Option<TreeCache>,
    /// The starred and the recently used systems, copied from the app each pass.
    favorites: Vec<String>,
    recent: Vec<String>,
    /// The window chooses the map's own coordinate system (Home › Coordinate System): its button is
    /// **Apply**, not **Use**, and the map's own projections are listed.
    map_mode: bool,
    /// What the map has, copied from the app each pass while the window is open.
    map: Option<MapInput>,
    /// **Apply** was pressed, or Enter on a code typed in full: the code, which [`show`] hands back.
    apply: Option<String>,
    /// **Cancel** was pressed.
    cancel: bool,
    /// A star was clicked: the code to star or unstar, which [`show`] hands back.
    toggled: Option<String>,
    /// «Clear recent» was pressed: [`show`] hands it back.
    clear_recent: bool,
    /// The starred and recently used systems the list is ranked by: those of the last time the search
    /// or a filter changed what it lists. A star doesn't move its row, which would leave the
    /// pointer over another system; the next search or filter ranks it first.
    ranking: (Vec<String>, Vec<String>),
    /// The list starts again from its top: what it lists changed under a view scrolled down it.
    scroll_top: bool,
    selected: Option<String>,
    /// Where the picture of the area looks, whether it is the flat map, and the system it was last
    /// fitted to: a system chosen turns the globe to its area, and the pointer moves it from there.
    globe: globe::Globe,
    flat: bool,
    globe_for: Option<String>,
    /// A system taken for a box: its salt and the code, until the box collects it.
    picked: Option<(String, String)>,
    /// The pass the system was taken in: a box that no longer draws never collects it, so it expires.
    picked_at: u64,
    found: Option<(Key, Arc<Vec<&'static Found>>)>,
    /// The list before the center filter, kept while the search and the filters are the same: a
    /// pan of the map only runs the center filter over it.
    base: Option<(BaseKey, Arc<Vec<&'static Found>>)>,
    /// How many times `base` was made (a test counts them).
    #[cfg(test)]
    base_builds: u32,
    focus_search: bool,
    /// Which opening of a dialog the box belongs to ([`crate::dialogs::Dialogs::opened`]), known
    /// once the window is first drawn; a different one is another dialog.
    dialog: Option<u64>,
}

fn state_id() -> Id {
    Id::unique("crs_explorer_state")
}

fn load(ctx: &egui::Context) -> Explorer {
    ctx.data(|d| d.get_temp::<Explorer>(state_id())).unwrap_or_default()
}

fn store(ctx: &egui::Context, state: Explorer) {
    ctx.data_mut(|d| d.insert_temp(state_id(), state));
}

/// Opens the explorer for the coordinate system box `salt`, which holds `current` and accepts
/// what `offer` says.
pub(crate) fn open_for(ctx: &egui::Context, salt: &str, offer: Offer, current: &str) {
    begin(ctx, Some((salt.to_string(), offer)), current);
}

/// Opens the window to choose the map's own coordinate system, with `current` selected.
fn start_map(ctx: &egui::Context, current: &str) {
    begin(ctx, None, current);
    let mut state = load(ctx);
    state.map_mode = true;
    // One of the map's own projections, or a definition, is no catalog system but is still the one in use.
    state.selected.get_or_insert_with(|| current.trim().to_string());
    store(ctx, state);
}

/// A new window for `target` (none for the map's own system), listing every system again.
fn begin(ctx: &egui::Context, target: Option<(String, Offer)>, current: &str) {
    let mut state = load(ctx);
    state.open = true;
    state.map_mode = false;
    state.apply = None;
    state.cancel = false;
    state.focus_search = true;
    state.target = target;
    state.query.clear();
    // A new window starts with every system listed, not narrowed by what an earlier box chose.
    state.kind = KindFilter::default();
    state.authority = Authority::default();
    state.covers_center = false;
    state.favorites_only = false;
    state.view = View::default();
    state.open_groups.clear();
    state.open_stamp += 1;
    state.globe = globe::Globe::default();
    state.flat = false;
    state.globe_for = None;
    // Made again, ranked by the lists as they are now.
    state.found = None;
    state.toggled = None;
    state.clear_recent = false;
    state.scroll_top = true;
    state.picked = None;
    state.dialog = None;
    let pass = ctx.cumulative_pass_nr();
    state.picked_at = pass;
    if let Some((salt, _)) = &state.target {
        ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
    }
    state.selected = crs_search::lookup(current.trim()).map(|f| f.code.clone());
    store(ctx, state);
}

/// `codes` as the catalog spells them (`EPSG 2056` is `EPSG:2056`), each system once; a code the
/// catalog doesn't list (a newer RustGIS's) is kept as it was.
fn canonical(codes: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    // Linear in the codes, however many a preference holds: the window asks for this every frame.
    let mut seen = std::collections::HashSet::new();
    for code in codes {
        let code = crs_search::lookup(code).map_or(code.as_str(), |f| f.code.as_str());
        if seen.insert(code.to_ascii_lowercase()) {
            out.push(code.to_string());
        }
    }
    out
}

/// Stars `code` unless it is starred, in whatever spelling.
pub(crate) fn star(favorites: &mut Vec<String>, code: &str) {
    if !canonical(favorites).iter().any(|c| c.eq_ignore_ascii_case(code)) {
        favorites.push(code.to_string());
    }
}

/// Stars `code`, or takes its star off; whether it is starred after. A system saved in another
/// spelling is the same system, so it is taken off together with the catalog's.
pub(crate) fn toggle(favorites: &mut Vec<String>, code: &str) -> bool {
    *favorites = canonical(favorites);
    let code = crs_search::lookup(code).map_or(code, |f| f.code.as_str());
    match favorites.iter().position(|c| c.eq_ignore_ascii_case(code)) {
        Some(at) => {
            favorites.remove(at);
            false
        }
        None => {
            favorites.push(code.to_string());
            true
        }
    }
}

fn is_listed(codes: &[String], code: &str) -> bool {
    codes.iter().any(|c| c.eq_ignore_ascii_case(code))
}

/// What the window asks the app to do, which it cannot do itself (the lists are the app's).
#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Actions {
    /// A system to star or unstar.
    pub(crate) toggle: Option<String>,
    /// Forget the recently used systems.
    pub(crate) clear_recent: bool,
    /// The system to draw the map in, from the window's **Apply**.
    pub(crate) apply: Option<String>,
    /// A system taken for a box in a menu (its salt and the code), for `show_for` to set as that menu's own button would.
    pub(crate) menu_pick: Option<(String, String)>,
}

/// Where a box says it is drawn this pass, so the window knows when the box it serves is gone.
fn seen_id(salt: &str) -> Id {
    Id::unique("crs_explorer_seen").with(salt)
}

/// The system the explorer took for box `salt`, once. Called in every pass the box is drawn, which
/// also tells the window the box is still there.
pub(crate) fn take_pick(ctx: &egui::Context, salt: &str) -> Option<String> {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
    let mut state = load(ctx);
    let code = match &state.picked {
        Some((to, code)) if to == salt => Some(code.clone()),
        _ => None,
    };
    if code.is_some() {
        state.picked = None;
        store(ctx, state);
    }
    code
}

#[cfg(test)]
pub(crate) fn is_open(ctx: &egui::Context) -> bool {
    load(ctx).open
}

/// How many passes a system taken waits for its box; past them the box is gone (its dialog closed).
const PICK_PASSES: u64 = 3;

fn pick_is_stale(picked_at: u64, pass: u64) -> bool {
    pass > picked_at + PICK_PASSES
}

/// The passes a box may go undrawn before the window serving it closes: the window is drawn ahead of
/// its dialog, so one is how long a closed dialog is still seen.
const SEEN_PASSES: u64 = 1;

/// Whether the box `salt` is drawn in a dialog, so another dialog opening ends its window: the
/// analysis environment's box is in a pane, and the grid's and the start-up system's in menus of
/// the ribbon, which another dialog opening leaves be.
fn box_is_in_a_dialog(salt: &str) -> bool {
    salt != "environment" && !box_is_in_a_menu(salt)
}

/// Whether the box `salt` is in a menu, which closes when the window opens: nothing draws the box
/// then, so the window applies the system chosen itself (see [`apply_from_menu`]).
pub(crate) fn box_is_in_a_menu(salt: &str) -> bool {
    menu_box_use(salt).is_some()
}

/// The menu boxes, each with what sets the system its menu's own **Use** sets.
fn menu_box_use(salt: &str) -> Option<fn(&mut crate::RustGisApp, &str) -> bool> {
    match salt {
        "graticule" => Some(crate::ribbon::use_graticule_system),
        "startProjection" => Some(crate::ribbon::use_start_projection),
        _ => None,
    }
}

/// Whether the box the window serves stopped being drawn (its dialog closed or changed): nothing
/// would collect a system taken, so the window closes instead of offering a **Use** that does nothing.
fn target_is_gone(ctx: &egui::Context, target: Option<&(String, Offer)>) -> bool {
    let Some((salt, _)) = target else { return false };
    if box_is_in_a_menu(salt) {
        return false;
    }
    let seen = ctx.data(|d| d.get_temp::<u64>(seen_id(salt))).unwrap_or(0);
    box_is_gone(seen, ctx.cumulative_pass_nr())
}

/// Whether a box last drawn in pass `seen` is gone by `pass`.
fn box_is_gone(seen: u64, pass: u64) -> bool {
    pass > seen + SEEN_PASSES
}

/// What the list before the center filter was last made for.
#[derive(Clone, PartialEq)]
struct BaseKey {
    query: String,
    kind: KindFilter,
    authority: Authority,
    projected_only: bool,
}

/// The systems of `list` whose area of use holds `covers`, `(lon, lat)`; all of them when it is none.
fn covering(list: &[&'static Found], covers: Option<(f64, f64)>) -> Vec<&'static Found> {
    list.iter().copied().filter(|f| covers.is_none_or(|(lon, lat)| f.bounds.is_some_and(|b| holds(b, lon, lat)))).collect()
}

/// `list` as the window shows it: only the systems of `keep` when there is one, then the starred
/// first and the recently used after them, each group in the order the search gave.
fn ranked(list: Vec<&'static Found>, keep: Option<&[String]>, favorites: &[String], recent: &[String]) -> Vec<&'static Found> {
    let mut out: Vec<&'static Found> = list.into_iter().filter(|f| keep.is_none_or(|keep| is_listed(keep, &f.code))).collect();
    out.sort_by_cached_key(|f| match (is_listed(favorites, &f.code), is_listed(recent, &f.code)) {
        (true, _) => 0,
        (false, true) => 1,
        (false, false) => 2,
    });
    out
}

/// The search and the type, registry and projected filters, before the center filter: the costly
/// part, which a pan of the map doesn't change.
fn base_matching(key: &BaseKey) -> Vec<&'static Found> {
    let BaseKey { query, kind, authority, projected_only } = key;
    let (kind, authority, projected_only) = (*kind, *authority, *projected_only);
    let query = query.trim();
    let base: Vec<&'static Found> = if query.is_empty() {
        crs_search::catalog().collect()
    } else {
        crs_search::search(query, false, 20_000).iter().filter_map(|f| crs_search::lookup(&f.code)).collect()
    };
    base.into_iter()
        .filter(|f| match kind {
            KindFilter::All => true,
            KindFilter::Geographic => f.kind == Kind::Geographic,
            KindFilter::Projected => f.kind == Kind::Projected,
        })
        .filter(|f| match authority {
            Authority::All => true,
            Authority::Epsg => f.code.starts_with("EPSG:"),
            Authority::Esri => f.code.starts_with("ESRI:"),
        })
        .filter(|f| !projected_only || f.kind == Kind::Projected)
        .collect()
}

/// Whether the box `bounds` (west, south, east, north; west past east across the antimeridian)
/// holds the place `lon`, `lat`.
fn holds(bounds: [f64; 4], lon: f64, lat: f64) -> bool {
    let (w, s, e, n) = run(bounds);
    let lon = wrap(lon);
    // 180° and -180° are one meridian: a run that starts at one holds the other.
    (s..=n).contains(&lat) && [lon, lon + 360.0, lon - 360.0].iter().any(|l| (w..=e).contains(l))
}

/// The west, south, east and north of a box as a longitude run `west..=east` that may pass 180.
fn run(bounds: [f64; 4]) -> (f64, f64, f64, f64) {
    let [w, s, e, n] = bounds;
    let e = if w > e { e + 360.0 } else { e };
    (w, s, e, n)
}

fn wrap(lon: f64) -> f64 {
    let l = (lon + 180.0).rem_euclid(360.0) - 180.0;
    if l == -180.0 && lon > 0.0 { 180.0 } else { l }
}

/// `value` in degrees with its side: east or west, north or south.
fn degrees(value: f64, positive: &str, negative: &str) -> String {
    // Rounded first, so a hair below zero reads as 0.00° on the positive side, not 0.00° W.
    let value = (value * 100.0).round() / 100.0;
    let degrees = format!("{:.2}", value.abs());
    // In logical order: the card's line is put in display form once, as a whole.
    crate::i18n::fmt_raw("{degrees}° {side}", &[("degrees", &degrees), ("side", if value >= 0.0 { positive } else { negative })])
}

/// Whether a box that offers `offer` takes `found`.
fn can_take(offer: Offer, found: &Found) -> bool {
    let usable = offer != Offer::Map || map_usable(&found.code);
    usable && (offer == Offer::All || found.kind == Kind::Projected)
}

/// Whether only projected systems can be taken: a box that offers projected systems (a measured
/// grid, an analysis's cells) or what a map can be drawn in.
fn projected_only(target: Option<&(String, Offer)>) -> bool {
    matches!(target, Some((_, Offer::Projected | Offer::Map)))
}

/// What the window chooses the system of, for its title: a name that tells the user which setting
/// a pick will change.
fn window_title(target: Option<&(String, Offer)>, map_mode: bool) -> String {
    let what = match target.map(|(salt, _)| salt.as_str()) {
        _ if map_mode => tl_raw!("the map").to_string(),
        Some("addShapefile") => tl_raw!("the Shapefile being added").to_string(),
        Some("defineProjection") => tl_raw!("the layer being defined").to_string(),
        Some("projectProperties") => tl_raw!("the project").to_string(),
        Some("dxf") => tl_raw!("the DXF being imported").to_string(),
        Some("csv") => tl_raw!("the CSV being imported").to_string(),
        Some("environment") => tl_raw!("the geoprocessing environment").to_string(),
        Some("graticule") => tl_raw!("the measured grid").to_string(),
        Some("startProjection") => tl_raw!("the start-up projection").to_string(),
        _ => return tl!("Coordinate Systems").to_string(),
    };
    crate::i18n::fmt("Coordinate system of {what}", &[("what", &what)])
}

/// The window: search, filters and the list on the left, the system's card on the right. Draws
/// nothing while closed. `center` is the map's center, `(lon, lat)`, for the filter on what covers
/// it; none when the map has no such center to give (another body, or a view with no lon/lat).
///
/// `favorites` and `recent` are the app's lists; what the window asks to change in them comes back
/// as [`Actions`].
fn show(
    ctx: &egui::Context,
    dialogs_opened: u64,
    center: Option<(f64, f64)>,
    favorites: &[String],
    recent: &[String],
    map: Option<MapInput>,
) -> Actions {
    let center = center.filter(|(lon, lat)| lon.is_finite() && lat.is_finite());
    let mut st = load(ctx);
    if st.picked.is_some() && pick_is_stale(st.picked_at, ctx.cumulative_pass_nr()) {
        st.picked = None;
    }
    // Another dialog opened since the window did: its box is not the one that asked, though it may
    // share the name and keep drawing without a pass between.
    // The map's own window stood where the Coordinate System dialog did: another dialog replaces it.
    let in_a_dialog = st.map_mode || st.target.as_ref().is_some_and(|(salt, _)| box_is_in_a_dialog(salt));
    if st.open && in_a_dialog && *st.dialog.get_or_insert(dialogs_opened) != dialogs_opened {
        st.open = false;
    }
    if st.open && target_is_gone(ctx, st.target.as_ref()) {
        st.open = false;
    }
    if !st.open {
        // Closed without Apply or Cancel (another dialog opened): it no longer reads the map each frame either.
        st.map_mode = false;
        st.map = None;
        store(ctx, st);
        return Actions::default();
    }
    // Only while the window is open: the catalog isn't read before it is wanted.
    st.favorites = canonical(favorites);
    st.recent = canonical(recent);
    st.map = map;
    // Nothing else draws a frame when the dialog behind closes, so look again shortly.
    ctx.request_repaint_after(std::time::Duration::from_millis(200));
    let t = Tokens::get(ctx);
    let only_projected = st.map_mode || projected_only(st.target.as_ref());
    // A projected-only box has no geographic filter: one left from another box would list nothing.
    // ESRI's systems are all projected, so degrees are no choice under that registry either.
    let no_degrees = only_projected || st.authority == Authority::Esri;
    if no_degrees && st.kind == KindFilter::Geographic {
        st.kind = KindFilter::All;
    }
    let mut key = Key {
        query: st.query.clone(),
        kind: st.kind,
        authority: st.authority,
        projected_only: only_projected,
        covers: center.filter(|_| st.covers_center).map(|(lon, lat)| (lon.to_bits(), lat.to_bits())),
        favorites_only: st.favorites_only,
        keep: if st.favorites_only { st.favorites.clone() } else { Vec::new() },
        rank_favorites: st.ranking.0.clone(),
        rank_recent: st.ranking.1.clone(),
    };
    // What the list holds changed (the search, a filter, the center filter being turned on or off,
    // a new window), not just the map's center moving under the filter or a star: it starts again
    // from its top, ranked by the starred and recent systems as they are now.
    let narrowed = st.found.as_ref().is_none_or(|(k, _)| k.narrowing() != key.narrowing());
    if narrowed {
        st.ranking = (st.favorites.clone(), st.recent.clone());
        key.rank_favorites = st.ranking.0.clone();
        key.rank_recent = st.ranking.1.clone();
    }
    // Systems forgotten since (Clear recent, here or in a dialog) stop ranking as recent.
    key.rank_recent.retain(|c| is_listed(&st.recent, c));
    if st.found.as_ref().is_none_or(|(k, _)| *k != key) {
        if narrowed && st.found.is_some() {
            st.scroll_top = true;
        }
        let base_key = BaseKey { query: key.query.clone(), kind: key.kind, authority: key.authority, projected_only: key.projected_only };
        if st.base.as_ref().is_none_or(|(k, _)| *k != base_key) {
            #[cfg(test)]
            {
                st.base_builds += 1;
            }
            st.base = Some((base_key.clone(), Arc::new(base_matching(&base_key))));
        }
        let base = st.base.as_ref().map(|b| b.1.clone()).unwrap_or_default();
        let covers = key.covers.map(|(lon, lat)| (f64::from_bits(lon), f64::from_bits(lat)));
        let rows =
            ranked(covering(&base, covers), key.favorites_only.then_some(key.keep.as_slice()), &key.rank_favorites, &key.rank_recent);
        st.found = Some((key, Arc::new(rows)));
    }
    let list = st.found.as_ref().map(|f| f.1.clone()).unwrap_or_default();
    // While searching, every group is open: what matched is in view, not behind a header.
    let all_open = !st.query.trim().is_empty();
    let rows = if st.view == View::List {
        None
    } else {
        let fresh = |t: &TreeCache| Arc::ptr_eq(&t.list, &list) && t.view == st.view && t.all_open == all_open && t.stamp == st.open_stamp;
        if !st.tree.as_ref().is_some_and(fresh) {
            let rows = Arc::new(tree_rows(&list, st.view, &st.open_groups, all_open));
            st.tree = Some(TreeCache { list: list.clone(), view: st.view, all_open, stamp: st.open_stamp, rows });
        }
        st.tree.as_ref().map(|t| t.rows.clone())
    };
    let mut open = true;
    let mut taken: Option<String> = None;
    let title = window_title(st.target.as_ref(), st.map_mode);
    // Within the screen, so its buttons are never past the edge of a short one.
    let room = ctx.content_rect().size() - vec2(24.0, 64.0);
    egui::Window::new(title)
        .id(Id::unique("crs_explorer_window"))
        .open(&mut open)
        .default_pos(ctx.content_rect().center() - vec2(470.0, 320.0))
        .default_size([940.0_f32.min(room.x), 600.0_f32.min(room.y)])
        .min_size([760.0_f32.min(room.x), 380.0_f32.min(room.y)])
        .max_size(room)
        .resizable(true)
        .show(ctx, |ui| {
            let height = ui.available_height().max(240.0);
            // Both halves shrink with a narrow screen, so the card and Use are never past its edge.
            let left_width = (ui.available_width() * 0.42).clamp(150.0, 350.0);
            let right_width = (ui.available_width() - left_width - 24.0).max(120.0);
            ui.horizontal_top(|ui| {
                let down = egui::Layout::top_down(egui::Align::Min);
                ui.allocate_ui_with_layout(vec2(left_width, height), down, |ui| {
                    ui.set_width(left_width);
                    left(ui, &mut st, &list, rows.as_ref().map(|r| (r, all_open)), no_degrees, center.is_some(), &t);
                });
                ui.separator();
                ui.allocate_ui_with_layout(vec2(right_width, height), down, |ui| {
                    ui.set_width(right_width);
                    // Scrolls when the window is short, so Use stays reachable.
                    egui::ScrollArea::vertical().id_salt("crs_right").auto_shrink([false, false]).show(ui, |ui| {
                        right(ui, &mut st, &t, &mut taken);
                    });
                });
            });
        });
    let mut menu_pick = None;
    if let Some(code) = taken {
        match st.target.clone() {
            // Left open, like Apply: the app closes it once the system is set, so a refusal leaves the choice to change.
            Some((salt, _)) if box_is_in_a_menu(&salt) => menu_pick = Some((salt, code)),
            Some((salt, _)) => {
                st.picked = Some((salt, code));
                st.picked_at = ctx.cumulative_pass_nr();
                open = false;
            }
            None => open = false,
        }
    }
    // Apply leaves the window open: the app closes it once the map is drawn in the system, so a refusal
    // leaves the choice to change, as the dialog did.
    let apply = st.apply.take();
    if std::mem::take(&mut st.cancel) {
        open = false;
    }
    // Closed (Apply, Cancel or the window's own X), it no longer reads the map each frame.
    if !open {
        st.map_mode = false;
        st.map = None;
    }
    st.open = open;
    let actions = Actions { toggle: st.toggled.take(), clear_recent: std::mem::take(&mut st.clear_recent), apply, menu_pick };
    store(ctx, st);
    actions
}

/// [`show`] for the app: its lists in, what the window asked for done.
pub(crate) fn show_for(app: &mut crate::RustGisApp, ctx: &egui::Context, center: Option<(f64, f64)>) {
    // Home › Coordinate System: the window takes the dialog's place, on the map's own system.
    if app.dialogs.open == Some("coordinateSystem") {
        app.dialogs.open = None;
        start_map(ctx, &app.session.map().projection.code());
    }
    let map = load(ctx).map_mode.then(|| map_input(app));
    let actions = show(ctx, app.dialogs.opened, center, &app.ui.favorite_crs, &app.ui.recent_crs, map);
    if let Some(code) = actions.apply {
        match app.run("map.projection", serde_json::json!({"type": code})) {
            Ok(_) => {
                app.remember_crs_if_listed(&code);
                let _ = app.run("map.zoomFull", serde_json::Value::Null);
                close(ctx);
            }
            Err(e) => app.session.notify(e, true),
        }
    }
    if let Some((salt, code)) = actions.menu_pick
        && apply_from_menu(app, &salt, &code)
    {
        close(ctx);
    }
    if let Some(code) = actions.toggle {
        app.toggle_favorite_crs(&code);
    }
    if actions.clear_recent {
        app.clear_recent_crs();
    }
}

/// Sets the system `code` for the menu box `salt`, as the menu's own **Use** does; whether it did
/// (a refusal is told to the user and leaves the window open).
fn apply_from_menu(app: &mut crate::RustGisApp, salt: &str, code: &str) -> bool {
    menu_box_use(salt).is_some_and(|use_it| use_it(app, code))
}

/// Closes the window, which stops reading the map each frame.
fn close(ctx: &egui::Context) {
    let mut state = load(ctx);
    state.open = false;
    state.map_mode = false;
    state.map = None;
    store(ctx, state);
}

/// What the map has: its system, and the project's and the first layer's where they have one.
fn map_input(app: &crate::RustGisApp) -> MapInput {
    use rustgis_engine::cmd::navigate::map_projection_for;
    let drawn = |crs: rustgis_engine::data::raster::Crs| map_projection_for(crs).map(|p| (p.code(), crs.label()));
    let map = app.session.map();
    MapInput {
        current: map.projection.code(),
        project: app.session.project.coordinate_system.map(drawn),
        first: map.layers.iter().find_map(rustgis_engine::cmd::project::layer_system).map(drawn),
    }
}

/// The longest list drawn whole: past it only the rows in view are, so a long list stays fast.
const WHOLE_LIST: usize = 400;

/// The height of a row of the list, which a long list needs to know to draw only the rows in view.
const ROW_HEIGHT: f32 = 24.0;

/// The rows drawn past each edge of a long list's view, as `show_rows` doesn't: a row just out of
/// view is still there to be reached (by a screen reader, or by scrolling to a control) while the
/// list moves under it.
const ROWS_AROUND: usize = 12;

fn left(
    ui: &mut Ui,
    st: &mut Explorer,
    list: &Arc<Vec<&'static Found>>,
    tree: Option<(&Arc<Vec<Row>>, bool)>,
    no_degrees: bool,
    has_center: bool,
    t: &Tokens,
) {
    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
    let name = ui.label(egui::RichText::new(tl!("Search")).size(11.0).color(t.text_dim));
    let search = ui
        .add(egui::TextEdit::singleline(&mut st.query).hint_text(tl!("Search by name, code, method or place")).desired_width(f32::INFINITY))
        .labelled_by(name.id);
    if std::mem::take(&mut st.focus_search) {
        search.request_focus();
    }
    // The list was made before this edit: draw again at once so it follows the text.
    if search.changed() {
        ui.ctx().request_repaint();
    }
    // The text field is in use while it has the focus, and the pass Escape takes it away: the keys are its own,
    // not shortcuts (the tool), as for a coordinate system box. A box in a menu is no longer drawn to say so.
    if search.has_focus() || search.lost_focus() {
        crate::crspicker::mark_open(ui.ctx());
    }
    if st.map_mode {
        match typed_check(&st.query) {
            // A code or a definition a map can't be drawn in says why, under the search box, as the dialog did.
            Some(Err(why)) => {
                ui.label(egui::RichText::new(why).size(11.0).color(t.red));
                // The card left from before is not what is typed: nothing is chosen until a system is picked.
                if search.changed() {
                    st.selected = None;
                }
            }
            // One typed in full is the system chosen, the one the card shows and Apply draws.
            Some(Ok((code, _))) if search.changed() => st.selected = Some(code),
            _ => {}
        }
        // Enter on a code typed in full applies it, but only while the card shows that code: a system picked
        // since is Apply's, and Enter draws what Apply would.
        if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            st.apply = enter_code(&st.query, st.map.as_ref()).filter(|code| st.selected.as_deref() == Some(code.as_str()));
        }
    }
    let view = st.view;
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("View")).size(11.0).color(t.text_dim));
        ui.selectable_value(&mut st.view, View::List, tl!("List"));
        ui.selectable_value(&mut st.view, View::ByType, tl!("By type"));
        ui.selectable_value(&mut st.view, View::ByPlace, tl!("By place"));
    });
    // A new layout starts from its top with no motion left over (a fling still coasting would carry on
    // into it, and an offset of zero leaves that speed), so the list's scroll state is made anew.
    if st.view != view {
        egui::scroll_area::State::default().store(ui.ctx(), ui.make_persistent_id("crs_list"));
        // The list of this pass was made for the old view.
        ui.ctx().request_repaint();
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Type")).size(11.0).color(t.text_dim));
        ui.selectable_value(&mut st.kind, KindFilter::All, tl!("All"));
        // Degrees are no choice where only projected systems can be taken: listing them would only
        // offer an option that shows nothing.
        if !no_degrees {
            ui.selectable_value(&mut st.kind, KindFilter::Geographic, tl!("Geographic"));
        }
        ui.selectable_value(&mut st.kind, KindFilter::Projected, tl!("Projected"));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(egui::RichText::new(tl!("Registry")).size(11.0).color(t.text_dim));
        ui.selectable_value(&mut st.authority, Authority::All, tl!("Any"));
        ui.selectable_value(&mut st.authority, Authority::Epsg, "EPSG");
        // No ESRI system is in degrees: the two choices together would only show nothing.
        if st.kind != KindFilter::Geographic {
            ui.selectable_value(&mut st.authority, Authority::Esri, "ESRI");
        }
    });
    // Off, and unticked, while the map has no center to test, so it never filters on a place nobody
    // chose; the choice itself is kept for when the map has a center again.
    let mut ticked = st.covers_center && has_center;
    let covers = ui.add_enabled(has_center, egui::Checkbox::new(&mut ticked, tl!("Cover the center of the map")));
    if has_center {
        st.covers_center = ticked;
    }
    if !has_center {
        covers.on_disabled_hover_text(tl!("The map has no center in longitude and latitude."));
    }
    ui.checkbox(&mut st.favorites_only, tl!("Favourites only"));
    // The presets are no EPSG or ESRI system, nor a favourite, nor cover a place; a definition typed is offered anyway.
    if st.map_mode {
        let presets = st.authority == Authority::All && !st.favorites_only && !(st.covers_center && has_center);
        map_projections(ui, st, presets);
    }
    let count = list.len().to_string();
    let counted = if list.len() == 1 { tl!("1 system").to_string() } else { crate::i18n::fmt("{count} systems", &[("count", &count)]) };
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(counted).size(11.0).color(t.text_dim));
        // Shown while anything is remembered, also systems this list doesn't hold, so they can be forgotten.
        if !st.recent.is_empty()
            && ui
                .small_button(tl!("Clear recent"))
                .on_hover_text(tl!("Forget the recently used coordinate systems, in every coordinate system box"))
                .clicked()
        {
            st.clear_recent = true;
        }
    });
    if list.is_empty() && st.favorites_only {
        // Nothing starred yet, none this catalog lists (a newer RustGIS's), or the search and the other
        // filters leave none of them.
        let note = if st.favorites.is_empty() {
            tl!("No favourites yet. Star a system to keep it here.")
        } else if st.favorites.iter().all(|c| crs_search::lookup(c).is_none()) {
            tl!("Your favourites aren't in this version's catalog.")
        } else {
            tl!("No favourite matches.")
        };
        ui.label(egui::RichText::new(note).size(11.0).color(t.text_dim));
    }
    // A short list is drawn whole, so every row is a control that stays; a long one only the rows in view.
    let area = egui::ScrollArea::vertical().id_salt("crs_list").auto_shrink([false, false]);
    // What the list holds changed: it starts again from its top, not from where the old one was.
    let area = if std::mem::take(&mut st.scroll_top) { area.vertical_scroll_offset(0.0) } else { area };
    let row = row_height(ui);
    let total = tree.map_or(list.len(), |(r, _)| r.len());
    let draw = |ui: &mut Ui, st: &mut Explorer, i: usize| match tree {
        Some((rows, all_open)) => draw_tree_row(ui, st, t, &rows[i], row, all_open),
        None => draw_row(ui, st, t, list[i], row, &list[i].code),
    };
    if total <= WHOLE_LIST {
        area.show(ui, |ui| {
            for i in 0..total {
                draw(ui, st, i);
            }
        });
    } else {
        let gap = ui.spacing().item_spacing.y;
        area.show_viewport(ui, |ui, viewport| {
            ui.set_height(((row + gap) * total as f32 - gap).max(0.0));
            let (first, last) = rows_in_view(viewport.min.y, viewport.max.y, row + gap, total);
            let top = ui.max_rect().top() + first as f32 * (row + gap);
            let rect = egui::Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=top + (last - first) as f32 * (row + gap));
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.skip_ahead_auto_ids(first);
                for i in first..last {
                    draw(ui, st, i);
                }
            });
        });
    }
}

/// The height of a row: [`ROW_HEIGHT`], or more where the theme's buttons are taller (a button is
/// never shorter than its text and padding, nor than the theme's row height). Every row takes
/// exactly this, which a long list needs to put the row at an offset where the scroll area expects it.
fn row_height(ui: &Ui) -> f32 {
    let s = ui.spacing();
    ROW_HEIGHT.max(s.interact_size.y).max(ui.text_style_height(&egui::TextStyle::Body) + 2.0 * s.button_padding.y)
}

/// The rows of a list of `total` to draw for a view from `min_y` to `max_y` when each takes `stride`
/// (its height and the space after it): those in view and [`ROWS_AROUND`] past each edge, as
/// `first..last`.
fn rows_in_view(min_y: f32, max_y: f32, stride: f32, total: usize) -> (usize, usize) {
    let first = ((min_y / stride).floor().max(0.0) as usize).saturating_sub(ROWS_AROUND).min(total);
    // `as usize` saturates for an infinite bound: the sum must not overflow past it.
    let last = ((max_y / stride).ceil().max(0.0) as usize).saturating_add(1 + ROWS_AROUND).min(total);
    (first, last.max(first))
}

/// A row of a grouped view: a header that opens and closes its group (or just names it while a
/// search keeps every group open), or a system indented under the headers above it.
fn draw_tree_row(ui: &mut Ui, st: &mut Explorer, t: &Tokens, row: &Row, height: f32, all_open: bool) {
    ui.horizontal_top(|ui| {
        let depth = match row {
            Row::System(_, depth, _) | Row::Group { depth, .. } => *depth,
        };
        ui.add_space(14.0 * f32::from(depth));
        let Row::Group { id, label, count, open, .. } = row else {
            // A system may be under several groups: its group and it name the row, so it is the same
            // control, with its focus, wherever the rows move.
            if let Row::System(found, _, group) = row {
                draw_row(ui, st, t, found, height, (&**group, &found.code));
            }
            return;
        };
        let width = ui.available_width();
        ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
            let mark = if *open { "▾" } else { "▸" };
            let count = count.to_string();
            let text = egui::RichText::new(crate::i18n::fmt("{mark} {label}", &[("mark", mark), ("label", label)])).strong();
            // The count has its own place at the right, so a long name truncates alone and never hides it.
            let shown = egui::Button::new(text).right_text(format!("({count})")).frame(false).truncate();
            // Its id is its group's, whatever the rows around it: opening a group can turn the list from drawn
            // whole to drawn by the rows in view, and the focus must stay on the header through that.
            let scope = egui::UiBuilder::new().scope_id(egui::Id::unique(("crs_group", id)));
            let header = ui.scope_builder(scope, |ui| ui.add(shown.min_size(vec2(ui.available_width(), height)))).inner;
            // A screen reader hears the name and the count, not the glyph, and whether the group is open.
            let name = crate::i18n::fmt("{label}  ({count})", &[("label", label), ("count", &count)]);
            ui.ctx().accesskit_node_builder(header.id, |node| {
                node.set_label(name);
                node.set_expanded(*open);
            });
            // While searching every group is open: a click changes nothing.
            if all_open {
                header.on_hover_text(tl!("Every group stays open while you search"));
            } else if header.clicked() {
                if !st.open_groups.remove(id) {
                    st.open_groups.insert(id.clone());
                }
                st.open_stamp += 1;
                // The rows of this pass were made before the click: draw them again.
                ui.ctx().request_repaint();
            }
        });
    });
}

/// One system of the list, with its star: its code and its name. `id` names the row: what it is,
/// so it is the same control wherever the list is scrolled.
fn draw_row(ui: &mut Ui, st: &mut Explorer, t: &Tokens, found: &'static Found, height: f32, id: impl std::hash::Hash + std::fmt::Debug) {
    ui.push_id(id, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let starred = is_listed(&st.favorites, &found.code);
            let label = if starred { tl!("Remove from Favourites") } else { tl!("Add to Favourites") };
            // Named with the system, so a screen reader tells one star from another, and reporting
            // whether it is on, as a toggle does elsewhere.
            let name = crate::i18n::fmt("{action}: {code}", &[("action", crate::tl_raw!("Favourite")), ("code", &found.code)]);
            if star_button(ui, starred, t, label, &name, height) {
                st.toggled = Some(found.code.clone());
            }
            // Its text starts at the left, as it does in a column of rows; in this row it would be centered.
            let width = ui.available_width();
            ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                draw_system(ui, st, t, found, height);
            });
        });
    });
}

fn draw_system(ui: &mut Ui, st: &mut Explorer, t: &Tokens, found: &'static Found, height: f32) {
    let mut job = egui::text::LayoutJob::default();
    job.append(&found.code, 0.0, egui::TextFormat { font_id: egui::FontId::monospace(11.5), color: t.text_dim, ..Default::default() });
    job.append(
        &found.name,
        8.0,
        egui::TextFormat { font_id: egui::FontId::proportional(13.0), color: ui.visuals().text_color(), ..Default::default() },
    );
    let chosen = st.selected.as_deref() == Some(found.code.as_str());
    // As tall as the list assumes ([`row_height`]): a shorter row drifts from where the scroll area
    // puts it, and a row scrolled to is no longer the one drawn there.
    let row = egui::Button::selectable(chosen, job).truncate().min_size(vec2(ui.available_width(), height));
    if ui.add(row).clicked() {
        st.selected = Some(found.code.clone());
    }
}

/// A star of `radius` at `center`, filled or outlined.
fn paint_star(painter: &egui::Painter, center: Pos2, radius: f32, on: bool, color: Color32) {
    let points: Vec<Pos2> = (0..10)
        .map(|i| {
            let angle = std::f32::consts::PI * (i as f32 / 5.0) - std::f32::consts::FRAC_PI_2;
            let r = if i % 2 == 0 { radius } else { radius * 0.45 };
            pos2(center.x + r * angle.cos(), center.y + r * angle.sin())
        })
        .collect();
    if on {
        let mut mesh = egui::Mesh::default();
        mesh.vertices.push(egui::epaint::Vertex { pos: center, uv: egui::epaint::WHITE_UV, color });
        mesh.vertices.extend(points.iter().map(|&pos| egui::epaint::Vertex { pos, uv: egui::epaint::WHITE_UV, color }));
        for i in 0..10u32 {
            mesh.indices.extend([0, 1 + i, 1 + (i + 1) % 10]);
        }
        painter.add(Shape::mesh(mesh));
    } else {
        painter.add(Shape::closed_line(points, Stroke::new(1.2, color)));
    }
}

/// A star button `height` tall, `hover` on hover and named `name` for screen readers, which also
/// hear whether it is on; whether it was clicked.
fn star_button(ui: &mut Ui, on: bool, t: &Tokens, hover: &str, name: &str, height: f32) -> bool {
    let (rect, r) = ui.allocate_exact_size(vec2(20.0, height), Sense::click());
    let color = if on { t.amber } else { t.text_dim };
    if r.hovered() || r.has_focus() {
        ui.painter().rect_filled(rect, 4.0, t.hover);
    }
    paint_star(ui.painter(), rect.center(), 7.5, on, color);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
    r.on_hover_text(hover).clicked()
}

fn right(ui: &mut Ui, st: &mut Explorer, t: &Tokens, taken: &mut Option<String>) {
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    let Some(found) = st.selected.as_deref().and_then(crs_search::lookup) else {
        // One of the map's own projections, or a definition typed: its parameters, then what it is.
        if let (true, Some(chosen)) = (st.map_mode, st.selected.clone()) {
            let mut text = chosen.clone();
            crate::dialogs::preset_fields(ui, &mut text);
            if text != chosen {
                st.selected = Some(text.clone());
            }
            crate::dialogs::crs_details(ui, &text, st.map.as_ref().map_or("", |m| &m.current), t);
            map_buttons(ui, st, &text);
            return;
        }
        ui.add_space(40.0);
        ui.label(egui::RichText::new(tl!("Pick a system to see its card.")).color(t.text_dim));
        if st.map_mode {
            map_buttons(ui, st, "");
        }
        return;
    };
    card(ui, found, t);
    if st.map_mode && st.map.as_ref().is_some_and(|m| is_in_use(&m.current, &found.code)) {
        ui.label(egui::RichText::new(tl!("In use")).size(11.0).color(t.accent_text));
    }
    let starred = is_listed(&st.favorites, &found.code);
    if ui.button(if starred { tl!("Remove from Favourites") } else { tl!("Add to Favourites") }).clicked() {
        st.toggled = Some(found.code.clone());
    }
    if let Some((_, offer)) = &st.target {
        let allowed = can_take(*offer, found);
        let button = ui.add_enabled(allowed, egui::Button::new(crate::i18n::fmt("Use {code}", &[("code", &found.code)])));
        if !allowed {
            button.on_disabled_hover_text(tl!("This box can't take this system."));
        } else if button.clicked() {
            *taken = Some(found.code.clone());
        }
    }
    if st.map_mode {
        map_buttons(ui, st, &found.code);
    }
    picture(ui, st, found.bounds, t);
}

/// The map's own projections whose id or name has every word of `query`: Web Mercator, the globe, and
/// the presets (Robinson, VN-2000…), as the id the map takes and the name shown.
fn presets(query: &str) -> Vec<(&'static str, &'static str)> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
    [("mercator", "Web Mercator"), ("globe", "Globe")]
        .into_iter()
        .chain(rustgis_engine::map::projection::PRESETS.iter().map(|(id, label, _)| (*id, *label)))
        .filter(|(id, label)| {
            let hay = format!("{} {} {}", id.to_lowercase(), label.to_lowercase(), crate::i18n::t(label).to_lowercase());
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

/// Whether the map, drawn in `current` (its own code: `mercator`, `EPSG:2056`), is drawn in the catalog's
/// `code`: the same spelling, or the same projection under another (Web Mercator is `mercator` and EPSG:3857).
fn is_in_use(current: &str, code: &str) -> bool {
    current.eq_ignore_ascii_case(code) || rustgis_engine::map::Projection::from_code(code).is_ok_and(|p| p.code() == current)
}

/// Whether `query` is written as a definition rather than words to search: PROJ parameters
/// (`albers +lat_1=30 +lat_2=40`) or a Vietnamese province alias (`vn2000:hanoi`, `VN2000/Đà Nẵng`).
fn is_a_definition(query: &str) -> bool {
    // A `+` or an `=` alone is a word in a name (`C++`, `A + B`); a PROJ definition has a `+key=value` word
    // (`+proj=merc`, `albers +lat_1=30`).
    query.split_whitespace().any(|w| w.starts_with('+') && w.contains('='))
        || rustgis_engine::map::projection::resolve_vn2000_alias(query).is_some()
}

/// Whether `query` is written as a code or a definition, to be taken as typed, not words to search.
fn is_a_code(query: &str) -> bool {
    !query.is_empty()
        && (query.bytes().all(|b| b.is_ascii_digit())
            // `EPSG:3035`, `vn2000:hanoi`: an authority and a number or name, no spaces; words with a colon only search.
            || (query.contains(':') && !query.contains(char::is_whitespace))
            // `local:7.45, 46.95`: the local view's numbers may be spaced.
            || query.starts_with("local:")
            || is_a_definition(query)
            // `EPSG 3035`: the catalog reads an authority and a number with a space too.
            || rustgis_engine::data::raster::crs_search::lookup(query).is_some())
}

/// What was typed, if it is a code or a definition (see [`is_a_code`]; words alone are searched, not taken
/// for one): the code the map takes and the code it is then drawn in (`vn2000:hanoi` is drawn in
/// `vn2000tm3`), or why a map can't be drawn in it. The one place the list and Enter read it from.
fn typed_check(query: &str) -> Option<Result<(String, String), String>> {
    let query = query.trim();
    is_a_code(query).then(|| {
        let code = crate::dialogs::typed_crs(query);
        rustgis_engine::map::Projection::from_code(&code).map(|p| (code, p.code()))
    })
}

/// The code Enter in the search box applies to the map: one typed in full (a number, `EPSG:3035`, a
/// definition) that the map can be drawn in and isn't drawn in already; not words, which only search.
fn enter_code(query: &str, map: Option<&MapInput>) -> Option<String> {
    let (code, drawn) = typed_check(query)?.ok()?;
    map.is_none_or(|m| m.current != drawn).then_some(code)
}

/// The map's own projections, and a definition typed, above the list: one is chosen as a row is.
fn map_projections(ui: &mut Ui, st: &mut Explorer, with_presets: bool) {
    let own = if with_presets { presets(&st.query) } else { Vec::new() };
    // Only a definition is offered as a row: a code typed in full is a row of the catalog already.
    let as_typed = typed_check(&st.query).and_then(Result::ok).filter(|_| is_a_definition(st.query.trim())).map(|(code, _)| code);
    if as_typed.is_none() && own.is_empty() {
        return;
    }
    egui::CollapsingHeader::new(tl!("Map projections")).id_salt("crs_map_projections").default_open(true).show(ui, |ui| {
        // A third of what is left at most, so a short window keeps room for the list under it.
        let room = (ui.available_height() * 0.35).clamp(48.0, 120.0);
        egui::ScrollArea::vertical().id_salt("crs_presets").max_height(room).auto_shrink([false, true]).show(ui, |ui| {
            ui.with_layout(egui::Layout::top_down_justified(egui::Align::LEFT), |ui| {
                if let Some(code) = as_typed {
                    let chosen = st.selected.as_deref() == Some(code.as_str());
                    if ui.selectable_label(chosen, crate::i18n::fmt("Use as typed: {code}", &[("code", &code)])).clicked() {
                        st.selected = Some(code);
                    }
                }
                for (id, label) in own {
                    // Still the one chosen once its parameters are changed (`robinson +lon_0=150`).
                    let chosen = st.selected.as_deref().is_some_and(|c| {
                        c.eq_ignore_ascii_case(id)
                            || rustgis_engine::map::projection::parse_preset(c).ok().flatten().is_some_and(|(p, _)| p == id)
                    });
                    if ui.selectable_label(chosen, tl!(label)).clicked() {
                        st.selected = Some(id.to_string());
                    }
                }
            });
        });
    });
}

/// Under the card, when the window chooses the map's system: the project's and the first layer's
/// systems as the dialog offered them, **Apply** (off, with why, where the map can't be drawn in
/// `chosen`) and **Cancel**.
fn map_buttons(ui: &mut Ui, st: &mut Explorer, chosen: &str) {
    ui.horizontal_wrapped(|ui| {
        for (label, offer, none) in [
            (
                tl!("Use the project's"),
                st.map.as_ref().and_then(|m| m.project.clone()),
                tl!("The project has no coordinate system (Project Properties)"),
            ),
            (
                tl!("Use the first layer's"),
                st.map.as_ref().and_then(|m| m.first.clone()),
                tl!("No layer of the map has a coordinate system of its own"),
            ),
        ] {
            let offer = offer.unwrap_or_else(|| Err(none.to_string()));
            let button = ui.add_enabled(offer.is_ok(), egui::Button::new(label));
            match offer {
                Ok((code, name)) => {
                    if button.on_hover_text(name).clicked() {
                        st.selected = Some(code);
                    }
                }
                Err(why) => {
                    button.on_disabled_hover_text(why);
                }
            }
        }
    });
    let check = rustgis_engine::map::Projection::from_code(chosen);
    let same = st.map.as_ref().is_some_and(|m| check.as_ref().is_ok_and(|p| p.code() == m.current));
    ui.horizontal(|ui| {
        let apply = ui.add_enabled(check.is_ok() && !same, egui::Button::new(tl!("Apply")));
        match &check {
            Err(why) if !chosen.is_empty() => {
                apply.on_disabled_hover_text(why.as_str());
            }
            Ok(_) if same => {
                apply.on_disabled_hover_text(tl!("The map is drawn in this system already"));
            }
            _ if apply.clicked() => st.apply = Some(chosen.to_string()),
            _ => {}
        }
        if ui.button(tl!("Cancel")).clicked() {
            st.cancel = true;
        }
    });
}

/// The area of use on a globe or a flat map, under the card.
fn picture(ui: &mut Ui, st: &mut Explorer, bounds: Option<[f64; 4]>, t: &Tokens) {
    // A system chosen turns the globe to its area; the same one drawn again keeps where it was turned.
    if st.globe_for != st.selected {
        st.globe = globe::fitted(bounds);
        st.globe_for = st.selected.clone();
    }
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut st.flat, false, tl!("Globe"));
        ui.selectable_value(&mut st.flat, true, tl!("Flat"));
        if ui.add_enabled(!st.flat, egui::Button::new(tl!("Center on the area"))).clicked() {
            st.globe = globe::fitted(bounds);
        }
    });
    let size = vec2(ui.available_width(), (ui.available_width() * 0.6).clamp(160.0, 420.0));
    // Only the globe is dragged; the flat map is a picture, and a drag over it scrolls the pane.
    let (rect, response) = ui.allocate_exact_size(size, if st.flat { Sense::hover() } else { Sense::drag() });
    let name = if st.flat { tl!("Area of use on a flat map") } else { tl!("Area of use on a globe") };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name));
    if st.flat {
        globe::paint_flat(ui.painter(), rect, bounds, t);
        return;
    }
    if response.dragged() {
        st.globe = globe::dragged(st.globe, response.drag_delta(), globe::radius_in(rect, st.globe.zoom));
    }
    if response.hovered() {
        // Ctrl with the wheel, or a pinch, zooms the globe; the wheel alone is left to scroll the pane,
        // which a short window would otherwise lose under the globe.
        let factor = ui.input(|i| i.zoom_delta());
        if factor != 1.0 {
            st.globe = globe::zoomed(st.globe, factor);
        }
    }
    globe::paint_globe(ui.painter(), rect, &st.globe, bounds, t);
}

fn card(ui: &mut Ui, found: &'static Found, t: &Tokens) {
    ui.label(egui::RichText::new(&found.name).strong().size(16.0));
    ui.label(egui::RichText::new(&found.code).monospace().color(t.text_dim));
    egui::Grid::new("crs_card").num_columns(2).spacing(vec2(12.0, 4.0)).show(ui, |ui| {
        let kind = match found.kind {
            Kind::Geographic => tl!("Geographic, in degrees"),
            Kind::Projected => tl!("Projected, on a map projection"),
        };
        ui.label(egui::RichText::new(tl!("Type")).color(t.text_dim));
        ui.label(kind);
        ui.end_row();
        if let Some(method) = &found.method {
            ui.label(egui::RichText::new(tl!("Projection")).color(t.text_dim));
            ui.label(method);
            ui.end_row();
        }
        if let Some(area) = &found.area {
            ui.label(egui::RichText::new(tl!("Area of use")).color(t.text_dim));
            egui::ScrollArea::vertical().id_salt("crs_area_text").max_height(84.0).show(ui, |ui| {
                ui.add(egui::Label::new(area).wrap());
            });
            ui.end_row();
        }
        if let Some(b) = found.bounds {
            let (w, s, e, n) = run(b);
            ui.label(egui::RichText::new(tl!("Box", context = "area of use")).color(t.text_dim));
            let (east, west) = (tl_raw!("E", context = "compass"), tl_raw!("W", context = "compass"));
            let (north, south) = (tl_raw!("N", context = "compass"), tl_raw!("S", context = "compass"));
            ui.label(crate::i18n::fmt(
                "{west} – {east}, {south} – {north}",
                &[
                    ("west", &degrees(wrap(w), east, west)),
                    ("east", &degrees(wrap(e), east, west)),
                    ("south", &degrees(s, north, south)),
                    ("north", &degrees(n, north, south)),
                ],
            ));
            ui.end_row();
        }
    });
    ui.label(
        egui::RichText::new(tl!(
            "The area is where the system is meant to be used, as its registry gives it, not the border of a country or region."
        ))
        .size(11.0)
        .color(t.text_dim),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(query: &str, kind: KindFilter, authority: Authority, projected_only: bool, covers: Option<(f64, f64)>) -> Vec<&'static Found> {
        let key = BaseKey { query: query.to_string(), kind, authority, projected_only };
        covering(&base_matching(&key), covers)
    }

    #[test]
    fn the_filters_narrow_the_list_and_combine() {
        let geographic = all("", KindFilter::Geographic, Authority::All, false, None);
        assert!(!geographic.is_empty() && geographic.iter().all(|f| f.kind == Kind::Geographic));
        let esri = all("", KindFilter::Projected, Authority::Esri, false, None);
        assert!(!esri.is_empty() && esri.iter().all(|f| f.kind == Kind::Projected && f.code.starts_with("ESRI:")));
        let epsg = all("wgs 84", KindFilter::All, Authority::Epsg, false, None);
        assert!(epsg.iter().all(|f| f.code.starts_with("EPSG:")) && epsg.iter().any(|f| f.code == "EPSG:4326"));
        // Where only projected systems fit, degrees are left out whatever the filter says.
        assert!(all("", KindFilter::All, Authority::All, true, None).iter().all(|f| f.kind == Kind::Projected));
        assert!(all("", KindFilter::Geographic, Authority::All, true, None).is_empty());
    }

    fn open_all(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn groups(rows: &[Row]) -> Vec<(&str, usize, u8, bool)> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Group { label, count, depth, open, .. } => Some((label.as_str(), *count, *depth, *open)),
                Row::System(..) => None,
            })
            .collect()
    }

    #[test]
    fn a_closed_group_holds_no_system_rows_and_an_open_one_holds_its_own() {
        let list = all("", KindFilter::All, Authority::All, false, None);
        let closed = tree_rows(&list, View::ByType, &HashSet::new(), false);
        assert!(closed.iter().all(|r| matches!(r, Row::Group { open: false, .. })));
        let g = groups(&closed);
        assert_eq!((g[0].0, g[1].0), ("Geographic", "Projected"));
        assert_eq!(g[0].1 + g[1].1, list.len());
        let open = tree_rows(&list, View::ByType, &open_all(&["type:geographic"]), false);
        let held = open.iter().filter(|r| matches!(r, Row::System(f, 1, _) if f.kind == Kind::Geographic)).count();
        assert_eq!(held, g[0].1);
        assert_eq!(open.len(), 2 + held);
    }

    #[test]
    fn projected_systems_group_by_method_with_the_ones_without_last() {
        let list = all("", KindFilter::Projected, Authority::All, false, None);
        let rows = tree_rows(&list, View::ByType, &open_all(&["type:projected"]), false);
        let g = groups(&rows);
        assert_eq!(g[0], ("Projected", list.len(), 0, true));
        let methods: Vec<_> = g[1..].iter().map(|g| g.0).collect();
        assert!(g[1..].iter().all(|g| g.2 == 1));
        assert!(methods.contains(&"Transverse Mercator"), "{methods:?}");
        assert!(g[1..].iter().map(|g| g.1).sum::<usize>() == list.len());
        let plain: Vec<_> = methods.iter().filter(|m| **m != "Other").collect();
        assert!(plain.is_sorted(), "{methods:?}");
        if let Some(at) = methods.iter().position(|m| *m == "Other") {
            assert_eq!(at, methods.len() - 1, "the ones with no method come last");
        }
    }

    #[test]
    fn an_area_with_several_places_is_under_each_of_them() {
        let list = all("", KindFilter::All, Authority::All, false, None);
        let open = open_all(&["place:liechtenstein", "place:switzerland"]);
        let rows = tree_rows(&list, View::ByPlace, &open, false);
        let under = |place: &str| -> Vec<&str> {
            let mut inside = false;
            let mut codes = Vec::new();
            for r in &rows {
                match r {
                    Row::Group { label, .. } => inside = label == place,
                    Row::System(f, _, _) if inside => codes.push(f.code.as_str()),
                    Row::System(..) => {}
                }
            }
            codes
        };
        assert!(under("Switzerland").contains(&"EPSG:2056"));
        assert!(under("Liechtenstein").contains(&"EPSG:2056"));
        // The places in order, then «Other areas» last.
        let g = groups(&rows);
        let places: Vec<_> = g.iter().filter(|g| g.0 != "Other areas").collect();
        assert!(places.windows(2).all(|w| w[0].0.to_lowercase() <= w[1].0.to_lowercase()), "the places in order");
        assert!(g.iter().position(|g| g.0 == "Other areas").is_none_or(|at| at == g.len() - 1), "and «Other areas» only last");
    }

    fn made(code: &str, area: Option<&str>) -> &'static Found {
        Box::leak(Box::new(Found {
            code: code.into(),
            name: code.into(),
            kind: Kind::Projected,
            area: area.map(str::to_string),
            method: None,
            bounds: None,
        }))
    }

    #[test]
    fn places_merge_by_case_list_a_system_once_and_the_ones_with_none_go_last() {
        let list =
            [made("T:1", Some("Spain; Spain.")), made("T:2", Some("USA; Spain.")), made("T:3", Some("usa - Texas")), made("T:4", None)];
        let rows = tree_rows(&list, View::ByPlace, &HashSet::new(), true);
        let g: Vec<_> = groups(&rows).iter().map(|g| (g.0.to_string(), g.1)).collect();
        // One header for `USA` and `usa`, with the first spelling; a place named twice counts once.
        assert_eq!(g, [("Spain".to_string(), 2), ("USA".to_string(), 2), ("Other areas".to_string(), 1)]);
        // The spelling shown doesn't depend on the order of the list.
        let reversed: Vec<_> = list.iter().rev().copied().collect();
        let again: Vec<_> =
            groups(&tree_rows(&reversed, View::ByPlace, &HashSet::new(), false)).iter().map(|g| (g.0.to_string(), g.1)).collect();
        assert_eq!(g, again);
    }

    #[test]
    fn a_system_under_two_places_has_a_star_in_each_row() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_over("projectProperties", Offer::All, "", vec2(1400.0, 900.0), std::rc::Rc::new(std::cell::Cell::new(None)));
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").type_text("lv95");
        h.run_steps(3);
        h.get_by_label("By place").click();
        h.run_steps(4);
        // Liechtenstein and Switzerland, with CH1903+ / LV95 under each, its star in each row.
        assert_eq!(h.query_all_by_label("Favourite: EPSG:2056").count(), 2);
    }

    #[test]
    fn a_header_keeps_its_widget_when_opening_its_group_makes_the_list_drawn_by_rows() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window_over("projectProperties", Offer::All, "", vec2(1400.0, 900.0), std::rc::Rc::new(std::cell::Cell::new(None)));
        h.run_steps(4);
        h.get_by_label("By type").click();
        h.run_steps(4);
        let before = h.get_by_label_contains("Geographic  (").accesskit_node().id();
        h.get_by_label_contains("Geographic  (").click();
        h.run_steps(4);
        assert!(load(&h.ctx).open_groups.contains("type:geographic"));
        // Geographic holds hundreds of systems: the list is now drawn by its rows in view.
        assert_eq!(h.get_by_label_contains("Geographic  (").accesskit_node().id(), before);
    }

    #[test]
    fn a_header_opens_and_closes_its_group_and_does_nothing_while_searching() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_over("projectProperties", Offer::All, "", vec2(1400.0, 900.0), std::rc::Rc::new(std::cell::Cell::new(None)));
        h.run_steps(4);
        h.get_by_label("By type").click();
        h.run_steps(4);
        h.get_by_label_contains("Projected  (").click();
        h.run_steps(4);
        assert!(load(&h.ctx).open_groups.contains("type:projected"));
        h.get_by_label_contains("Projected  (").click();
        h.run_steps(4);
        assert!(load(&h.ctx).open_groups.is_empty());
        // While searching every group is open and a click changes nothing.
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").click();
        h.run_steps(2);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").type_text("lv95");
        h.run_steps(3);
        h.get_by_label_contains("Projected  (").click();
        h.run_steps(3);
        assert!(load(&h.ctx).open_groups.is_empty());
    }

    #[test]
    fn a_search_opens_every_group_and_a_filter_leaves_only_what_it_keeps() {
        let list = all("lambert 93", KindFilter::All, Authority::All, false, None);
        let rows = tree_rows(&list, View::ByType, &HashSet::new(), true);
        assert!(groups(&rows).iter().all(|g| g.3), "every group open");
        let shown = rows.iter().filter(|r| matches!(r, Row::System(..))).count();
        assert_eq!(shown, list.len());
        let none = tree_rows(&[], View::ByPlace, &HashSet::new(), true);
        assert!(none.is_empty(), "no group for nothing");
    }

    #[test]
    fn a_box_reads_its_area_in_degrees_with_the_side() {
        assert_eq!(degrees(7.456, "E", "W"), "7.46° E");
        assert_eq!(degrees(-178.15, "E", "W"), "178.15° W");
        assert_eq!(degrees(-12.48, "N", "S"), "12.48° S");
    }

    #[test]
    fn a_geographic_filter_left_from_another_box_is_dropped_where_degrees_do_not_fit() {
        use egui_kittest::kittest::Queryable;
        let mut h = window("environment", Offer::Projected, vec2(1400.0, 900.0));
        let mut st = load(&h.ctx);
        st.kind = KindFilter::Geographic;
        store(&h.ctx, st);
        h.run_steps(4);
        assert_eq!(load(&h.ctx).kind, KindFilter::All);
        assert!(h.query_by_label("0 systems").is_none(), "the list isn't left empty by a filter that can't be seen");
        // ESRI has no system in degrees: choosing it takes the geographic filter away, and the other way round.
        let mut any = window("projectProperties", Offer::All, vec2(1400.0, 900.0));
        let mut state = load(&any.ctx);
        state.authority = Authority::Esri;
        state.kind = KindFilter::Geographic;
        store(&any.ctx, state);
        any.run_steps(4);
        assert_eq!((load(&any.ctx).authority, load(&any.ctx).kind), (Authority::Esri, KindFilter::All));
        assert!(any.query_by_label("Geographic").is_none());
        let mut geo = window("projectProperties", Offer::All, vec2(1400.0, 900.0));
        let mut state = load(&geo.ctx);
        state.kind = KindFilter::Geographic;
        store(&geo.ctx, state);
        geo.run_steps(4);
        assert!(geo.query_by_label("ESRI").is_none(), "no ESRI choice beside degrees");
    }

    #[test]
    fn a_system_covers_the_center_of_the_map_when_its_box_holds_it() {
        let bern = Some((7.45, 46.95));
        let here = all("", KindFilter::Projected, Authority::Epsg, false, bern);
        assert!(here.iter().any(|f| f.code == "EPSG:2056"), "LV95 covers Bern");
        assert!(here.len() < all("", KindFilter::Projected, Authority::Epsg, false, None).len());
        assert!(here.iter().all(|f| f.bounds.is_some_and(|b| holds(b, 7.45, 46.95))));
        // Across the antimeridian (Fiji's grid, west past east), on either side of 180°.
        assert!(holds([176.81, -20.67, -178.15, -12.48], 179.5, -17.0));
        assert!(holds([176.81, -20.67, -178.15, -12.48], -179.5, -17.0));
        assert!(!holds([176.81, -20.67, -178.15, -12.48], 170.0, -17.0));
        assert!(!holds([5.9, 45.8, 10.5, 47.8], 7.0, 50.0), "north of the box");
    }

    #[test]
    fn the_center_filter_lists_what_covers_the_map_center_and_is_off_without_one() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let search = |h: &mut egui_kittest::Harness<'static, crate::RustGisApp>| {
            h.get_by_role_and_label(Role::TextInput, "Search").click();
            h.run_steps(2);
            h.get_by_role_and_label(Role::TextInput, "Search").type_text("lv95");
            h.run_steps(3);
        };
        let mut bern = window_at("projectProperties", Offer::All, "", vec2(1400.0, 900.0), Some((7.45, 46.95)));
        bern.run_steps(4);
        search(&mut bern);
        bern.get_by_label("Cover the center of the map").click();
        bern.run_steps(3);
        assert!(bern.query_by_label_contains("CH1903+ / LV95").is_some(), "LV95 covers Bern");
        let mut sydney = window_at("projectProperties", Offer::All, "", vec2(1400.0, 900.0), Some((151.2, -33.9)));
        sydney.run_steps(4);
        search(&mut sydney);
        sydney.get_by_label("Cover the center of the map").click();
        sydney.run_steps(3);
        assert!(sydney.query_by_label_contains("CH1903+ / LV95").is_none(), "LV95 doesn't cover Sydney");
        let mut none = window_at("projectProperties", Offer::All, "", vec2(1400.0, 900.0), None);
        none.run_steps(4);
        assert!(none.get_by_label("Cover the center of the map").accesskit_node().is_disabled(), "no center to test");
        // A box left ticked for a map that then has no center doesn't stay ticked while listing everything.
        let mut ticked = window_at("projectProperties", Offer::All, "", vec2(1400.0, 900.0), None);
        let mut state = load(&ticked.ctx);
        state.covers_center = true;
        store(&ticked.ctx, state);
        ticked.run_steps(4);
        let state = load(&ticked.ctx);
        assert!(state.covers_center, "the choice is kept");
        assert!(state.found.as_ref().is_some_and(|(k, _)| k.covers.is_none()), "but it filters on nothing without a center");
    }

    #[test]
    fn filters_and_the_list_start_again_with_each_window() {
        let ctx = egui::Context::default();
        let mut state = load(&ctx);
        state.kind = KindFilter::Projected;
        state.authority = Authority::Esri;
        state.covers_center = true;
        state.view = View::ByPlace;
        state.open_groups.insert("place:spain".into());
        store(&ctx, state);
        open_for(&ctx, "dxf", Offer::All, "");
        let state = load(&ctx);
        assert_eq!((state.kind, state.authority, state.covers_center), (KindFilter::All, Authority::All, false));
        assert_eq!((state.view, state.open_groups.len()), (View::List, 0));
    }

    #[test]
    fn the_card_shows_the_method_the_area_and_its_box() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(1400.0, 900.0));
        h.run_steps(4);
        let lv95 = crs_search::lookup("EPSG:2056").unwrap();
        assert!(h.query_by_label("Projection").is_some() && h.query_by_label("Area of use").is_some());
        assert!(h.query_by_label(lv95.method.as_deref().unwrap()).is_some(), "its method");
        assert!(h.query_by_label_contains("Switzerland").is_some(), "its area");
        assert!(h.query_by_label_contains("° E").is_some() && h.query_by_label_contains("° N").is_some(), "its box in degrees");
    }

    #[test]
    fn the_globe_turns_to_the_area_of_a_system_chosen_and_keeps_where_it_was_turned_for_the_same_one() {
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(1400.0, 900.0));
        h.run_steps(4);
        let area = |code: &str| crs_search::lookup(code).and_then(|f| f.bounds);
        assert_eq!(load(&h.ctx).globe, globe::fitted(area("EPSG:2056")));
        // Turned by hand, it stays turned while the same system is on the card.
        let mut st = load(&h.ctx);
        st.globe.lon = 100.0;
        store(&h.ctx, st);
        h.run_steps(3);
        assert_eq!(load(&h.ctx).globe.lon, 100.0);
        // Another system turns it to its own area.
        let mut st = load(&h.ctx);
        st.selected = Some("EPSG:4326".to_string());
        store(&h.ctx, st);
        h.run_steps(3);
        assert_eq!(load(&h.ctx).globe, globe::fitted(area("EPSG:4326")));
    }

    #[test]
    fn the_picture_switches_to_the_flat_map_and_back_and_a_new_window_starts_on_the_globe() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(!load(&h.ctx).flat);
        h.get_by_label("Flat").click();
        h.run_steps(3);
        assert!(load(&h.ctx).flat);
        assert!(h.get_by_label("Center on the area").accesskit_node().is_disabled(), "nothing to center on a flat map");
        h.get_by_label("Globe").click();
        h.run_steps(3);
        assert!(!load(&h.ctx).flat);
        h.get_by_label("Flat").click();
        h.run_steps(3);
        open_for(&h.ctx, "projectProperties", Offer::All, "EPSG:2056");
        assert!(!load(&h.ctx).flat && load(&h.ctx).globe_for.is_none());
    }

    #[test]
    fn center_on_the_area_brings_a_turned_globe_back_to_it() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(1400.0, 900.0));
        h.run_steps(4);
        let fitted = globe::fitted(crs_search::lookup("EPSG:2056").and_then(|f| f.bounds));
        assert_eq!(load(&h.ctx).globe, fitted);
        let mut st = load(&h.ctx);
        st.globe = globe::Globe { lon: -120.0, lat: -40.0, zoom: 7.0 };
        store(&h.ctx, st);
        h.run_steps(3);
        assert_ne!(load(&h.ctx).globe, fitted);
        h.get_by_label("Center on the area").click();
        h.run_steps(3);
        assert_eq!(load(&h.ctx).globe, fitted);
    }

    #[test]
    fn the_picture_has_a_name_on_each_view_and_is_turned_to_an_area_across_the_antimeridian() {
        use egui_kittest::kittest::Queryable;
        let across = crs_search::catalog().find(|f| f.bounds.is_some_and(|b| b[0] > b[2])).expect("a system across the antimeridian");
        let mut h = window_on("projectProperties", Offer::All, across.code.as_str(), vec2(1400.0, 900.0));
        h.run_steps(4);
        assert_eq!(load(&h.ctx).globe, globe::fitted(across.bounds));
        assert!(h.query_by_label("Area of use on a globe").is_some());
        h.get_by_label("Flat").click();
        h.run_steps(3);
        assert!(h.query_by_label("Area of use on a flat map").is_some() && h.query_by_label("Area of use on a globe").is_none());
        h.get_by_label("Globe").click();
        h.run_steps(3);
        assert!(h.query_by_label("Area of use on a globe").is_some());
    }

    #[test]
    fn a_long_list_draws_the_rows_in_view_and_some_past_each_edge() {
        // 30 px a row: a view of rows 100 to 110 of 6,000.
        const { assert!(ROWS_AROUND > 0, "a row just out of view stays drawn") };
        let (first, last) = rows_in_view(3000.0, 3300.0, 30.0, 6000);
        assert_eq!((first, last), (100 - ROWS_AROUND, 110 + 1 + ROWS_AROUND));
        assert_eq!(rows_in_view(0.0, 300.0, 30.0, 6000).0, 0, "no row before the first");
        // Scrolled to the end, the last row is drawn; a list that shrank under the view draws nothing past it.
        assert_eq!(rows_in_view(179_700.0, 180_000.0, 30.0, 6000).1, 6000);
        assert_eq!(rows_in_view(179_700.0, 180_000.0, 30.0, 500), (500, 500));
        assert_eq!(rows_in_view(-50.0, 100.0, 30.0, 10).0, 0, "a bounce above the top");
    }

    #[test]
    fn a_row_is_as_tall_as_the_theme_makes_a_button() {
        let mut heights = (0.0, 0.0);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(400.0, 300.0)).build_ui(|ui| {
            let plain = row_height(ui);
            ui.spacing_mut().interact_size.y = 40.0;
            heights = (plain, row_height(ui));
        });
        h.run();
        drop(h);
        assert_eq!(heights.0, ROW_HEIGHT, "the row the list is made for, in the default theme");
        assert_eq!(heights.1, 40.0, "a theme with taller rows");
    }

    #[test]
    fn a_pan_of_the_map_runs_only_the_center_filter_over_the_list_already_made() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let center = std::rc::Rc::new(std::cell::Cell::new(Some((7.45, 46.95))));
        let mut h = window_over("projectProperties", Offer::All, "", vec2(1400.0, 900.0), center.clone());
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Search").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::TextInput, "Search").type_text("zone");
        h.run_steps(3);
        h.get_by_label("Cover the center of the map").click();
        h.run_steps(3);
        let made = load(&h.ctx).base_builds;
        let bern = load(&h.ctx).found.map(|f| f.1.len()).unwrap_or(0);
        // A pan across the map: the search and its filters are not made again, the list follows the center.
        for (lon, lat) in [(10.0, 47.0), (-100.0, 40.0), (151.2, -33.9), (7.45, 46.95)] {
            center.set(Some((lon, lat)));
            h.run_steps(2);
        }
        assert_eq!(load(&h.ctx).base_builds, made, "a pan doesn't search the catalog again");
        assert_eq!(load(&h.ctx).found.map(|f| f.1.len()).unwrap_or(0), bern, "back at Bern, the list of Bern");
        // The search changing does.
        h.get_by_role_and_label(Role::TextInput, "Search").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::TextInput, "Search").type_text(" 32");
        h.run_steps(3);
        assert_eq!(load(&h.ctx).base_builds, made + 1);
    }

    #[test]
    fn a_tick_kept_without_a_center_filters_again_when_the_map_has_one() {
        let center = std::rc::Rc::new(std::cell::Cell::new(None));
        let mut h = window_over("projectProperties", Offer::All, "", vec2(1400.0, 900.0), center.clone());
        let mut state = load(&h.ctx);
        state.covers_center = true;
        store(&h.ctx, state);
        h.run_steps(4);
        assert!(load(&h.ctx).found.is_some_and(|(k, _)| k.covers.is_none()), "no center, nothing to test");
        center.set(Some((7.45, 46.95)));
        h.run_steps(3);
        assert!(load(&h.ctx).found.is_some_and(|(k, _)| k.covers.is_some()), "the choice was kept");
    }

    #[test]
    fn a_view_with_no_finite_extent_draws_no_more_than_the_list_has() {
        assert_eq!(rows_in_view(0.0, f32::INFINITY, 30.0, 6000), (0, 6000));
        assert_eq!(rows_in_view(f32::INFINITY, f32::INFINITY, 30.0, 6000), (6000, 6000));
        assert_eq!(rows_in_view(f32::NAN, f32::NAN, 30.0, 6000).0, 0);
    }

    #[test]
    fn the_antimeridian_and_the_sides_of_a_box_read_right() {
        // UTM zone 1 starts at -180°: a center at +180° is on its edge.
        assert!(holds([-180.0, 0.0, -174.0, 84.0], 180.0, 10.0));
        assert!(holds([174.0, 0.0, 180.0, 84.0], -180.0, 10.0));
        assert!(!holds([-180.0, 0.0, -174.0, 84.0], 0.0, 10.0));
        assert_eq!(wrap(190.0), -170.0);
        assert_eq!(wrap(-180.0), -180.0);
        assert_eq!(wrap(180.0), 180.0);
        assert_eq!(degrees(-0.004, "E", "W"), "0.00° E", "a hair below zero is not west");
    }

    #[test]
    fn the_window_searches_as_a_box_does_and_blank_lists_the_whole_catalog() {
        let blank = all("", KindFilter::All, Authority::All, false, None);
        assert_eq!(blank.len(), crs_search::catalog().count());
        let lv95 = all("lv95", KindFilter::All, Authority::All, false, None);
        let boxes: Vec<String> = crs_search::search("lv95", false, 20_000).into_iter().map(|f| f.code).collect();
        assert_eq!(lv95.iter().map(|f| f.code.clone()).collect::<Vec<_>>(), boxes, "the box's results, in its order");
        assert_eq!(lv95[0].code, "EPSG:2056");
    }

    #[test]
    fn degrees_are_left_out_where_only_projected_systems_fit() {
        assert!(all("", KindFilter::All, Authority::All, true, None).iter().all(|f| f.kind == Kind::Projected));
        assert!(all("", KindFilter::All, Authority::All, false, None).iter().any(|f| f.kind == Kind::Geographic));
        assert!(all("wgs 84", KindFilter::All, Authority::All, true, None).iter().all(|f| f.code != "EPSG:4326"));
    }

    #[test]
    fn a_box_takes_what_it_offers() {
        let lv95 = crs_search::lookup("EPSG:2056").unwrap();
        let wgs84 = crs_search::lookup("EPSG:4326").unwrap();
        assert!(can_take(Offer::All, lv95) && can_take(Offer::All, wgs84));
        assert!(can_take(Offer::Projected, lv95) && !can_take(Offer::Projected, wgs84));
        assert!(!can_take(Offer::Map, wgs84), "a map can't be drawn in degrees");
        assert!(can_take(Offer::Map, lv95));
    }

    #[test]
    fn use_is_shown_off_for_a_system_a_map_cannot_be_drawn_in() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window_on("startProjection", Offer::Map, "EPSG:4326", vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(h.get_by_label("Use EPSG:4326").accesskit_node().is_disabled(), "degrees can't be taken by the map");
    }

    #[test]
    fn the_window_closes_when_the_box_it_serves_is_no_longer_drawn() {
        use egui_kittest::kittest::Queryable;
        let mut h = window("environment", Offer::Projected, vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(is_open(&h.ctx), "open while its box is drawn");
        // The box's dialog closes: nobody draws it, so nothing would collect a pick.
        let mut opened = false;
        let mut gone = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).build_ui_state(
            move |ui, _app: &mut crate::RustGisApp| {
                let ctx = ui.ctx().clone();
                if !opened {
                    opened = true;
                    open_for(&ctx, "environment", Offer::Projected, "");
                    return;
                }
                show(&ctx, 0, None, &[], &[], None);
            },
            crate::RustGisApp::with_sample(),
        );
        gone.run_steps(12);
        assert!(!is_open(&gone.ctx), "closed once its box stopped being drawn");
        assert!(gone.query_by_label("Coordinate system of the geoprocessing environment").is_none());
    }

    #[test]
    fn the_window_closes_when_another_dialog_opens_under_the_same_name() {
        // The drawings of a drop, one after the other: the next dialog opens as one closes, its box
        // drawn without a pass between, so the box never looks gone.
        let mut h = window("dxf", Offer::All, vec2(1400.0, 900.0));
        h.run_steps(4);
        assert!(is_open(&h.ctx), "open for the first dialog");
        h.state_mut().dialogs.opened += 1;
        h.run_steps(2);
        assert!(!is_open(&h.ctx), "the next dialog's Use is not for the one that asked");
    }

    #[test]
    fn a_pane_boxs_window_stays_when_a_dialog_opens() {
        let mut h = window("environment", Offer::Projected, vec2(1400.0, 900.0));
        h.run_steps(4);
        h.state_mut().dialogs.opened += 1;
        h.run_steps(3);
        assert!(is_open(&h.ctx), "the box is still drawn: its search and choice are kept");
        assert!(box_is_in_a_dialog("dxf") && box_is_in_a_dialog("projectProperties") && !box_is_in_a_dialog("environment"));
        assert!(!box_is_in_a_dialog("graticule") && !box_is_in_a_dialog("startProjection"), "a menu's box is no dialog's");
    }

    #[test]
    fn the_window_closes_within_a_pass_or_two_of_its_dialog_closing() {
        // The window is drawn ahead of its dialog: the pass after the last draw is still the dialog's.
        assert!(!box_is_gone(10, 10) && !box_is_gone(10, 11), "drawn this pass or the one before");
        assert!(box_is_gone(10, 12), "a pass with no draw in between: gone");
    }

    #[test]
    fn the_card_and_use_fit_a_narrow_screen() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(400.0, 700.0));
        h.run_steps(4);
        let use_button = h.get_by_label("Use EPSG:2056");
        assert!(h.ctx.content_rect().contains_rect(use_button.rect()), "Use is past the screen's edge");
    }

    /// A harness that draws only the window, opened for the box `salt` as `offer` says.
    fn window(salt: &'static str, offer: Offer, size: egui::Vec2) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        window_on(salt, offer, "", size)
    }

    /// Like [`window`], the box holding `current`; the box is drawn each pass, as its dialog does.
    fn window_on(
        salt: &'static str,
        offer: Offer,
        current: &'static str,
        size: egui::Vec2,
    ) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        window_at(salt, offer, current, size, Some((7.45, 46.95)))
    }

    /// Like [`window_on`], the map centered at `center`.
    fn window_at(
        salt: &'static str,
        offer: Offer,
        current: &'static str,
        size: egui::Vec2,
        center: Option<(f64, f64)>,
    ) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        window_over(salt, offer, current, size, std::rc::Rc::new(std::cell::Cell::new(center)))
    }

    /// Like [`window_at`], the map's center read from `center` each pass, so a test can move it.
    fn window_over(
        salt: &'static str,
        offer: Offer,
        current: &'static str,
        size: egui::Vec2,
        center: std::rc::Rc<std::cell::Cell<Option<(f64, f64)>>>,
    ) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        let mut opened = false;
        egui_kittest::Harness::builder().with_size(size).with_max_steps(64).build_ui_state(
            move |ui, app: &mut crate::RustGisApp| {
                let ctx = ui.ctx().clone();
                if !opened {
                    crate::theme::install_fonts(&ctx, &[], None);
                    open_for(&ctx, salt, offer, current);
                    opened = true;
                    return;
                }
                let pass = ctx.cumulative_pass_nr();
                ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
                show_for(app, &ctx, center.get());
            },
            crate::RustGisApp::with_sample(),
        )
    }

    #[test]
    fn a_box_that_takes_only_projected_systems_is_not_offered_degrees() {
        use egui_kittest::kittest::Queryable;
        let mut projected = window("environment", Offer::Projected, vec2(1400.0, 900.0));
        projected.run_steps(4);
        assert!(projected.query_by_label("Projected").is_some());
        assert!(projected.query_by_label("Geographic").is_none(), "no filter that always shows nothing");
        let mut any = window("projectProperties", Offer::All, vec2(1400.0, 900.0));
        any.run_steps(4);
        assert!(any.query_by_label("Geographic").is_some());
    }

    #[test]
    fn a_box_that_takes_only_projected_systems_lists_no_degrees() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        for (salt, offer, listed) in [("environment", Offer::Projected, false), ("projectProperties", Offer::All, true)] {
            let mut h = window(salt, offer, vec2(1400.0, 900.0));
            h.run_steps(4);
            h.get_by_role_and_label(Role::TextInput, "Search").click();
            h.run_steps(2);
            h.get_by_role_and_label(Role::TextInput, "Search").type_text("wgs 84");
            h.run_steps(3);
            // Its row and its star both carry the code.
            assert_eq!(h.query_all_by_label_contains("EPSG:4326").next().is_some(), listed, "{salt}");
        }
    }

    #[test]
    fn use_is_off_for_a_system_the_box_cannot_take_and_reachable_in_a_short_window() {
        use egui::accesskit::{Action, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window("environment", Offer::Projected, vec2(1000.0, 360.0));
        h.run_steps(4);
        h.get_by_role_and_label(Role::TextInput, "Search").click();
        h.run_steps(2);
        h.get_by_role_and_label(Role::TextInput, "Search").type_text("lv95");
        h.run_steps(3);
        h.get_by_label_contains("CH1903+ / LV95").click();
        h.run_steps(3);
        // Use sits below the card: scrolling brings it into view, whatever the window's height.
        let (node, tree) = h.get_by_label("Use EPSG:2056").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::ScrollIntoView,
            target_tree: tree,
            target_node: node,
            data: None,
        }));
        h.run_steps(3);
        let use_button = h.get_by_label("Use EPSG:2056");
        assert!(h.ctx.content_rect().contains_rect(use_button.rect()), "Use is outside the viewport");
        use_button.click();
        h.run_steps(3);
        assert!(!is_open(&h.ctx), "taken and closed");
        assert_eq!(take_pick(&h.ctx, "environment").as_deref(), Some("EPSG:2056"));
        assert_eq!(take_pick(&h.ctx, "environment"), None, "once");
    }

    #[test]
    fn a_menu_boxs_system_is_set_by_the_window_and_the_window_closes() {
        use egui_kittest::kittest::Queryable;
        // The menu is closed, so no box is drawn to collect the system: the window sets it.
        let mut grid = window_on("graticule", Offer::Projected, "EPSG:2056", vec2(1400.0, 900.0));
        grid.run_steps(6);
        assert!(is_open(&grid.ctx), "open although no box is drawn");
        grid.get_by_label("Use EPSG:2056").click();
        grid.run_steps(3);
        assert!(!is_open(&grid.ctx));
        assert_eq!(grid.state().session.map().graticule_crs.as_deref(), Some("EPSG:2056"));
        let mut start = window_on("startProjection", Offer::Map, "EPSG:2056", vec2(1400.0, 900.0));
        start.run_steps(6);
        start.get_by_label("Use EPSG:2056").click();
        start.run_steps(3);
        assert!(!is_open(&start.ctx));
        assert_eq!(start.state().ui.start_projection, "EPSG:2056");
    }

    #[test]
    fn a_menu_boxs_window_sets_nothing_on_escape() {
        let mut h = window_on("graticule", Offer::Projected, "EPSG:2056", vec2(1400.0, 900.0));
        h.run_steps(6);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().session.map().graticule_crs, None, "Escape sets no system for the grid");
    }

    #[test]
    fn a_menu_boxs_window_stays_open_with_no_box_drawn() {
        // The menu is closed: nothing draws its box, so nothing marks it seen (the other tests' harness does).
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            {
                let mut opened = false;
                move |ui, app: &mut crate::RustGisApp| {
                    let ctx = ui.ctx().clone();
                    if !opened {
                        crate::theme::install_fonts(&ctx, &[], None);
                        open_for(&ctx, "graticule", Offer::Projected, "");
                        opened = true;
                        return;
                    }
                    show_for(app, &ctx, None);
                }
            },
            crate::RustGisApp::with_sample(),
        );
        h.run_steps(12);
        assert!(is_open(&h.ctx), "a menu's box is never drawn again: the window must not take that for a closed dialog");
    }

    #[test]
    fn escape_in_a_boxs_window_does_not_switch_the_maps_tool() {
        use egui_kittest::kittest::Queryable;
        for salt in ["graticule", "dxf"] {
            let mut app = crate::RustGisApp::with_sample();
            app.run("tool.set", serde_json::json!({"tool": "zoomIn"})).unwrap();
            let mut opened = false;
            let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
                move |ui, app: &mut crate::RustGisApp| {
                    let ctx = ui.ctx().clone();
                    if !opened {
                        open_for(&ctx, salt, Offer::Projected, "");
                        opened = true;
                    }
                    // A dialog's box is drawn each pass, as its dialog does.
                    let pass = ctx.cumulative_pass_nr();
                    ctx.data_mut(|d| d.insert_temp(seen_id(salt), pass));
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").click();
            h.run_steps(2);
            h.key_press(egui::Key::Escape);
            h.run_steps(2);
            assert_eq!(
                h.state().session.tool,
                rustgis_engine::Tool::ZoomIn,
                "Escape in the field is the field's, not the Explore shortcut"
            );
        }
    }

    #[test]
    fn a_system_nobody_collects_expires_and_a_new_window_starts_clean() {
        assert!(!pick_is_stale(10, 10) && !pick_is_stale(10, 13));
        assert!(pick_is_stale(10, 14), "the box's dialog closed: it never collects");
        let ctx = egui::Context::default();
        let mut state = load(&ctx);
        state.picked = Some(("dxf".into(), "EPSG:2056".into()));
        store(&ctx, state);
        open_for(&ctx, "csv", Offer::All, "EPSG:4326");
        assert_eq!(take_pick(&ctx, "dxf"), None, "an earlier pick doesn't reach a later window");
        let state = load(&ctx);
        assert_eq!(state.selected.as_deref(), Some("EPSG:4326"), "it opens on what the box holds");
        assert_eq!(state.target.as_ref().map(|t| t.0.as_str()), Some("csv"));
    }

    #[test]
    fn the_title_says_what_the_window_sets_and_degrees_are_not_offered_where_they_cannot_fit() {
        let projected = Some(("environment".to_string(), Offer::Projected));
        let any = Some(("projectProperties".to_string(), Offer::All));
        assert!(projected_only(projected.as_ref()) && !projected_only(any.as_ref()));
        assert!(!projected_only(None));
        assert_eq!(window_title(any.as_ref(), false), "Coordinate system of the project");
        assert_eq!(window_title(projected.as_ref(), false), "Coordinate system of the geoprocessing environment");
        assert_eq!(window_title(None, false), "Coordinate Systems");
        assert_eq!(window_title(None, true), "Coordinate system of the map");
    }

    #[test]
    fn the_list_puts_favorites_first_then_the_recent_and_can_keep_only_favorites() {
        let favorites = vec!["epsg:3857".to_string()];
        let recent = vec!["EPSG:2056".to_string(), "EPSG:3857".to_string()];
        let list = all("", KindFilter::Projected, Authority::Epsg, false, None);
        let ranked_all = ranked(list.clone(), None, &favorites, &recent);
        assert_eq!(ranked_all.len(), list.len(), "nothing is dropped");
        assert_eq!(ranked_all[0].code, "EPSG:3857", "a favorite, whatever the case of its code");
        assert_eq!(ranked_all[1].code, "EPSG:2056", "the recent after the favorites");
        let only = ranked(list, Some(&favorites), &favorites, &recent);
        assert_eq!(only.iter().map(|f| f.code.as_str()).collect::<Vec<_>>(), ["EPSG:3857"]);
    }

    #[test]
    fn favorites_toggle_and_read_back_without_repeats() {
        let mut favorites = crate::crspicker::from_pref("EPSG:2056\n\nepsg:2056\nEPSG:3857\n");
        assert_eq!(favorites, ["EPSG:2056", "EPSG:3857"]);
        assert!(!toggle(&mut favorites, "epsg:2056"));
        assert_eq!(favorites, ["EPSG:3857"]);
        assert!(toggle(&mut favorites, "ESRI:102033"));
        assert_eq!(favorites, ["EPSG:3857", "ESRI:102033"]);
        // A system saved in another spelling is the same one: starring or unstarring it by the
        // catalog's code finds it, and a code the catalog doesn't list stays.
        let mut saved = vec!["EPSG 2056".to_string(), "EPSG:99999999".to_string()];
        assert!(!toggle(&mut saved, "EPSG:2056"), "taken off, not added again");
        assert_eq!(saved, ["EPSG:99999999"]);
        assert_eq!(canonical(&["epsg: 3857".to_string(), "EPSG:3857".to_string()]), ["EPSG:3857"]);
        // The catalog isn't read here, at start-up: a code it doesn't list is kept as it was.
        assert_eq!(crate::crspicker::from_pref("epsg:2056\nEPSG:2056\nEPSG:99999999"), ["epsg:2056", "EPSG:99999999"]);
    }

    #[test]
    fn a_row_star_and_the_cards_button_star_and_unstar_a_system_and_a_star_leaves_the_list_as_it_is() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = window_on("projectProperties", Offer::All, "", vec2(1400.0, 900.0));
        h.run_steps(4);
        let first = rows_first_code(&h);
        // Each star is named with its system, so a screen reader tells them apart.
        let other = load(&h.ctx).found.and_then(|(_, list)| list.get(1).map(|f| f.code.clone())).unwrap();
        assert_ne!(first, other);
        let label = format!("Favourite: {other}");
        let starred = |h: &egui_kittest::Harness<'static, crate::RustGisApp>| {
            h.get_by_label(&label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
        };
        assert!(!starred(&h), "not starred yet");
        h.get_by_label(&label).click();
        h.run_steps(4);
        assert_eq!(h.state().ui.favorite_crs, [other.as_str()]);
        assert!(starred(&h), "the star reports that it is on");
        assert_eq!(rows_first_code(&h), first, "the row stays where it was under the pointer");
        // The next filter ranks it first.
        h.get_by_label(other.split(':').next().unwrap()).click();
        h.run_steps(4);
        let ranked_first = rows_first_code(&h);
        assert_eq!(ranked_first, other, "a starred system comes first once the list is made again");
        h.get_by_label(&label).click();
        h.run_steps(4);
        assert!(h.state().ui.favorite_crs.is_empty(), "the row's star took it off");
        // The card's button, for the chosen system.
        let mut c = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(1400.0, 900.0));
        c.run_steps(4);
        c.get_by_label("Add to Favourites").click();
        c.run_steps(4);
        assert_eq!(c.state().ui.favorite_crs, ["EPSG:2056"]);
        c.get_by_label("Remove from Favourites").click();
        c.run_steps(4);
        assert!(c.state().ui.favorite_crs.is_empty());
    }

    /// The code of the first system of the window's list.
    fn rows_first_code(h: &egui_kittest::Harness<'static, crate::RustGisApp>) -> String {
        load(&h.ctx).found.and_then(|(_, list)| list.first().map(|f| f.code.clone())).unwrap_or_default()
    }

    #[test]
    fn favorites_only_lists_the_starred_and_clear_recent_forgets_the_recent() {
        use egui_kittest::kittest::Queryable;
        let mut h = window("projectProperties", Offer::All, vec2(1400.0, 900.0));
        h.state_mut().ui.favorite_crs = vec!["EPSG:2056".to_string()];
        h.state_mut().ui.recent_crs = vec!["EPSG:3857".to_string()];
        h.run_steps(4);
        h.get_by_label("Favourites only").click();
        h.run_steps(4);
        assert!(h.query_by_label("1 system").is_some());
        assert_eq!(rows_first_code(&h), "EPSG:2056");
        h.get_by_label("Clear recent").click();
        h.run_steps(4);
        assert!(h.state().ui.recent_crs.is_empty());
        assert!(h.query_by_label("Clear recent").is_none(), "nothing left to clear");
        assert_eq!(h.state().ui.favorite_crs, ["EPSG:2056"], "the favorites stay");
        assert!(load(&h.ctx).found.is_some_and(|(k, _)| k.rank_recent.is_empty()), "the forgotten no longer rank as recent");
        // Nothing starred: the list says why it is empty.
        h.state_mut().ui.favorite_crs.clear();
        h.run_steps(4);
        assert!(h.query_by_label("0 systems").is_some());
        assert!(h.query_by_label_contains("Star a system").is_some());
        // A favourite the search leaves out: not told to star one.
        h.state_mut().ui.favorite_crs = vec!["EPSG:2056".to_string()];
        h.run_steps(4);
        assert!(h.query_by_label_contains("Star a system").is_none());
        let mut state = load(&h.ctx);
        state.query = "zzzzzz".to_string();
        store(&h.ctx, state);
        h.run_steps(4);
        assert!(h.query_by_label("No favourite matches.").is_some());
        // Saved by a newer RustGIS and not in this catalog: the note says so, not that a search missed.
        h.state_mut().ui.favorite_crs = vec!["EPSG:99999999".to_string()];
        h.run_steps(4);
        assert!(h.query_by_label("Your favourites aren't in this version's catalog.").is_some());
        assert!(h.query_by_label("No favourite matches.").is_none());
    }

    #[test]
    fn a_favorite_saved_in_another_spelling_shows_as_starred_and_unstars_with_one_click() {
        use egui_kittest::kittest::Queryable;
        let mut h = window_on("projectProperties", Offer::All, "EPSG:2056", vec2(1400.0, 900.0));
        h.state_mut().ui.favorite_crs = vec!["EPSG 2056".to_string()];
        h.run_steps(4);
        // The card of EPSG:2056 knows it is a favourite, and one click takes it off.
        h.get_by_label("Remove from Favourites").click();
        h.run_steps(4);
        assert!(h.state().ui.favorite_crs.is_empty(), "{:?}", h.state().ui.favorite_crs);
    }

    #[test]
    fn a_recent_system_saved_in_another_spelling_ranks_as_recent() {
        let mut h = window("projectProperties", Offer::All, vec2(1400.0, 900.0));
        h.run_steps(4);
        // Saved only in the spelling a hand-edited preference has: the window must still know it.
        h.state_mut().ui.recent_crs = vec!["EPSG 2056".to_string()];
        // The list is ranked anew when a filter changes, by the recent as the window reads them.
        let mut state = load(&h.ctx);
        state.authority = Authority::Epsg;
        store(&h.ctx, state);
        h.run_steps(4);
        assert_eq!(load(&h.ctx).recent, ["EPSG:2056"], "read as the catalog spells it");
        assert_eq!(rows_first_code(&h), "EPSG:2056", "the recent come first, whatever the spelling saved");
        assert_eq!(h.state().ui.recent_crs, ["EPSG 2056"], "the saved list is left as it was");
    }

    #[test]
    fn a_new_window_lists_every_system_again() {
        let ctx = egui::Context::default();
        let mut state = load(&ctx);
        state.favorites_only = true;
        store(&ctx, state);
        open_for(&ctx, "dxf", Offer::All, "");
        assert!(!load(&ctx).favorites_only);
    }

    /// A harness that draws what the app draws for dialogs, with the map's system set to `current`
    /// and Home › Coordinate System run: the window opens in the map's mode.
    fn map_window(current: &str, size: egui::Vec2) -> egui_kittest::Harness<'static, crate::RustGisApp> {
        let mut app = crate::RustGisApp::with_sample();
        app.run("map.projection", serde_json::json!({"type": current})).unwrap();
        app.run("ui.dialog", serde_json::json!({"name": "coordinateSystem"})).unwrap();
        let mut fonts = false;
        let mut h = egui_kittest::Harness::builder().with_size(size).with_max_steps(64).build_ui_state(
            move |ui, app: &mut crate::RustGisApp| {
                if !fonts {
                    crate::theme::install_fonts(ui.ctx(), &[], None);
                    fonts = true;
                    return;
                }
                let ctx = ui.ctx().clone();
                crate::dialogs::show(app, &ctx);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    fn search_map(h: &mut egui_kittest::Harness<'static, crate::RustGisApp>, text: &str) {
        use egui_kittest::kittest::Queryable;
        let role = egui::accesskit::Role::TextInput;
        h.get_by_role_and_label(role, "Search").click();
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.get_by_role_and_label(role, "Search").type_text(text);
        h.run_steps(3);
    }

    #[test]
    fn home_coordinate_system_opens_the_window_on_the_system_the_map_has() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let h = map_window("EPSG:2056", vec2(1400.0, 900.0));
        assert!(load(&h.ctx).open, "the window is open");
        assert_eq!(h.state().dialogs.open, None, "and the old dialog is not");
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("EPSG:2056"));
        assert!(h.query_by_label("In use").is_some(), "the card says it is the one in use");
        assert!(h.query_by_label("Coordinate system of the map").is_some(), "the title says what it sets");
        // The system in use cannot be applied again.
        assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    }

    #[test]
    fn a_projection_of_the_maps_own_is_listed_and_applied() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "robinson");
        h.get_by_label("Robinson").click();
        h.run_steps(3);
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "robinson");
        assert!(!load(&h.ctx).open, "applied and closed");
    }

    #[test]
    fn the_maps_projections_are_not_offered_under_a_registry_or_favourites_filter() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "robinson");
        assert!(h.query_by_label("Robinson").is_some());
        h.get_by_label("EPSG").click();
        h.run_steps(3);
        assert!(h.query_by_label("Robinson").is_none(), "a preset is no EPSG system");
        h.get_by_label("Any").click();
        h.run_steps(3);
        assert!(h.query_by_label("Robinson").is_some(), "back to any registry");
        h.get_by_label("Favourites only").click();
        h.run_steps(3);
        assert!(h.query_by_label("Robinson").is_none(), "a preset is no favourite");
        h.get_by_label("Favourites only").click();
        h.get_by_label("Cover the center of the map").click();
        h.run_steps(3);
        assert!(h.query_by_label("Robinson").is_none(), "a preset has no area to cover a place");
    }

    #[test]
    fn a_preset_takes_its_central_meridian_into_the_code_apply_uses() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = map_window("robinson", vec2(1400.0, 900.0));
        // A world preset takes only its meridian.
        assert!(h.query_by_role_and_label(Role::SpinButton, "First standard parallel").is_none());
        let set = |h: &mut egui_kittest::Harness<'static, crate::RustGisApp>, label: &str, value: f64| {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, label).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
            h.run_steps(3);
        };
        set(&mut h, "Central meridian", 150.000_000_000_03);
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("robinson +lon_0=150"));
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "robinson +lon_0=150");
        // Set back to the preset's own value, the code is the preset alone.
        h.state_mut().run("ui.dialog", serde_json::json!({"name": "coordinateSystem"})).unwrap();
        h.run_steps(4);
        set(&mut h, "Central meridian", 0.0);
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("robinson"));
    }

    #[test]
    fn a_definition_typed_is_offered_when_a_map_can_be_drawn_in_it_and_not_otherwise() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "albers +lat_1=30 +lat_2=40");
        h.get_by_label_contains("Use as typed").click();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::SpinButton, "First standard parallel").is_some());
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert!(h.state().session.map().projection.code().starts_with("albers"), "{}", h.state().session.map().projection.code());
        // Parallels that make no cone: not offered, so nothing to apply.
        h.state_mut().run("ui.dialog", serde_json::json!({"name": "coordinateSystem"})).unwrap();
        h.run_steps(4);
        search_map(&mut h, "albers +lat_1=-30 +lat_2=30");
        assert!(h.query_by_label_contains("Use as typed").is_none());
        assert!(h.query_by_label_contains("cone").is_some(), "the reason is shown, not nothing");
    }

    #[test]
    fn a_province_typed_is_offered_and_applied_and_enter_applies_it() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "VN2000/Đà Nẵng");
        h.get_by_label_contains("Use as typed").click();
        h.run_steps(3);
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "vn2000tm3 +lon_0=107.75");
        h.state_mut().run("ui.dialog", serde_json::json!({"name": "coordinateSystem"})).unwrap();
        h.run_steps(4);
        search_map(&mut h, "vn2000:hanoi");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "vn2000tm3");
    }

    #[test]
    fn parallels_that_make_no_cone_show_why_and_turn_apply_off() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "albers +lat_1=30 +lat_2=40");
        h.get_by_label_contains("Use as typed").click();
        h.run_steps(3);
        for (label, value) in [("First standard parallel", -30.0), ("Second standard parallel", 30.0)] {
            let (node, tree) = h.get_by_role_and_label(Role::SpinButton, label).accesskit_node().locate();
            h.event(egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::SetValue,
                target_tree: tree,
                target_node: node,
                data: Some(ActionData::NumericValue(value)),
            }));
            h.run_steps(3);
        }
        assert!(h.query_by_label_contains("makes no cone").is_some());
        assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    }

    #[test]
    fn a_preset_keeps_its_highlight_when_its_parameters_change() {
        use egui::accesskit::{Action, ActionData, ActionRequest, Role};
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = map_window("robinson", vec2(1400.0, 900.0));
        let (node, tree) = h.get_by_role_and_label(Role::SpinButton, "Central meridian").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::SetValue,
            target_tree: tree,
            target_node: node,
            data: Some(ActionData::NumericValue(150.0)),
        }));
        h.run_steps(3);
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("robinson +lon_0=150"));
        search_map(&mut h, "robinson");
        assert_eq!(h.get_by_label("Robinson").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True), "still the row chosen");
    }

    #[test]
    fn a_code_a_map_cannot_be_drawn_in_says_why_instead_of_listing_nothing() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        let why = rustgis_engine::map::Projection::from_code("EPSG:4326").expect_err("a map isn't drawn in degrees");
        search_map(&mut h, "4326");
        assert!(h.query_by_label(&why).is_some(), "the reason is shown: {why}");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "mercator");
        assert!(load(&h.ctx).open, "the window stays");
    }

    #[test]
    fn the_reason_shows_under_a_filter_that_hides_the_maps_projections() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        let why = rustgis_engine::map::Projection::from_code("EPSG:4326").expect_err("a map isn't drawn in degrees");
        search_map(&mut h, "4326");
        for filter in ["EPSG", "Any"] {
            h.get_by_label(filter).click();
            h.run_steps(3);
            assert!(h.query_by_label(&why).is_some(), "the reason is shown under {filter}: {why}");
        }
        h.get_by_label("Favourites only").click();
        h.run_steps(3);
        assert!(h.query_by_label(&why).is_some(), "the reason is shown under Favourites only: {why}");
        h.get_by_label("Favourites only").click();
        h.get_by_label("Cover the center of the map").click();
        h.run_steps(3);
        assert!(h.query_by_label(&why).is_some(), "the reason is shown under the center filter: {why}");
    }

    #[test]
    fn apply_draws_what_the_search_holds_not_the_card_left_from_before() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "robinson");
        h.get_by_label("Robinson").click();
        h.run_steps(3);
        assert!(!h.get_by_label("Apply").accesskit_node().is_disabled(), "Robinson is chosen");
        // What is typed can't be drawn: Apply says so instead of drawing Robinson.
        search_map(&mut h, "albers +lat_1=-30 +lat_2=30");
        assert!(h.get_by_label("Apply").accesskit_node().is_disabled(), "Apply must not draw Robinson over a reason");
        // A code typed in full is the one chosen, and the one Apply draws.
        search_map(&mut h, "3035");
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("EPSG:3035"));
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:3035");
    }

    #[test]
    fn another_dialog_opening_closes_the_maps_window_as_it_replaced_the_old_dialog() {
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        assert!(load(&h.ctx).open);
        h.state_mut().run("ui.dialog", serde_json::json!({"name": "projectProperties"})).unwrap();
        h.run_steps(3);
        assert!(!load(&h.ctx).open, "the window must not outlive its place");
        assert!(!load(&h.ctx).map_mode);
    }

    #[test]
    fn a_pick_after_typing_a_code_that_cannot_be_drawn_can_be_applied() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        h.state_mut().run("project.coordinateSystem", serde_json::json!({"crs": "EPSG:2056"})).unwrap();
        h.run_steps(3);
        search_map(&mut h, "4326");
        assert!(h.get_by_label("Apply").accesskit_node().is_disabled(), "what is typed can't be drawn");
        h.get_by_label("Use the project's").click();
        h.run_steps(3);
        assert!(!h.get_by_label("Apply").accesskit_node().is_disabled(), "the system picked since is the one Apply draws");
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:2056");
    }

    #[test]
    fn enter_does_nothing_when_a_system_picked_since_is_not_the_code_typed() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        h.state_mut().run("project.coordinateSystem", serde_json::json!({"crs": "EPSG:2056"})).unwrap();
        h.run_steps(3);
        search_map(&mut h, "3035");
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("EPSG:3035"));
        h.get_by_label("Use the project's").click();
        h.run_steps(3);
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("EPSG:2056"));
        // Back in the search box, Enter draws nothing: the text left there is not what the card shows (Apply is).
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").click();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "mercator", "Enter must not draw the typed code over the card");
        assert!(load(&h.ctx).open, "the window stays, with the card on the project's system");
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("EPSG:2056"));
        // Apply is what draws the card's system.
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:2056");
    }

    #[test]
    fn words_with_a_colon_or_an_equals_sign_only_search() {
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        for words in ["utm zone: 33", "name = lambert", "NAD83: Texas", "C++", "A + B", "lambert + conic"] {
            search_map(&mut h, words);
            assert_eq!(load(&h.ctx).selected.as_deref(), Some("mercator"), "{words}: the card stays on the map's system");
            assert!(typed_check(words).is_none(), "{words}: words, not a code");
        }
        // A code with its authority is still one, and a local view may have a space after its comma.
        assert!(typed_check("local:7.45, 46.95").is_some());
        assert!(typed_check("local:7.45,46.95").is_some());
        assert!(typed_check("EPSG:3035").is_some());
        assert!(typed_check("vn2000:hanoi").is_some());
        assert!(typed_check("esri:102033").is_some());
        assert!(typed_check("albers +lat_1=30 +lat_2=40").is_some());
        assert!(typed_check("+proj=merc +lon_0=10").is_some());
        assert!(typed_check("robinson +lon_0=150").is_some());
    }

    #[test]
    fn a_definition_typed_is_offered_under_a_registry_or_favourites_filter() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "albers +lat_1=30 +lat_2=40");
        h.get_by_label("EPSG").click();
        h.run_steps(3);
        assert!(h.query_by_label_contains("Use as typed").is_some(), "under the registry filter");
        h.get_by_label("Any").click();
        h.get_by_label("Favourites only").click();
        h.run_steps(3);
        assert!(h.query_by_label_contains("Use as typed").is_some(), "under Favourites only");
        h.get_by_label_contains("Use as typed").click();
        h.run_steps(3);
        assert!(load(&h.ctx).selected.as_deref().is_some_and(|c| c.starts_with("albers")));
    }

    #[test]
    fn enter_applies_an_authority_and_number_written_with_a_space() {
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "EPSG 3035");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:3035");
    }

    #[test]
    fn escape_in_the_search_box_does_not_switch_the_maps_tool() {
        use egui_kittest::kittest::Queryable;
        let mut app = crate::RustGisApp::with_sample();
        app.run("tool.set", serde_json::json!({"tool": "zoomIn"})).unwrap();
        app.run("ui.dialog", serde_json::json!({"name": "coordinateSystem"})).unwrap();
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            |ui, app: &mut crate::RustGisApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").click();
        h.run_steps(2);
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert_eq!(h.state().session.tool, rustgis_engine::Tool::ZoomIn, "Escape in the field is the field's, not the Explore shortcut");
    }

    #[test]
    fn apply_says_on_hover_that_the_map_is_drawn_in_the_system_already() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("EPSG:2056", vec2(1400.0, 900.0));
        h.get_by_label("Apply").hover();
        h.run_steps(6);
        assert!(h.query_by_label("The map is drawn in this system already").is_some());
    }

    #[test]
    fn a_catalog_system_the_map_is_drawn_in_says_so_under_another_spelling() {
        use egui_kittest::kittest::Queryable;
        // The map's own code for Web Mercator is `mercator`; the catalog's is EPSG:3857.
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        let mut state = load(&h.ctx);
        state.selected = Some("EPSG:3857".to_string());
        store(&h.ctx, state);
        h.run_steps(3);
        assert!(h.query_by_label("In use").is_some());
    }

    #[test]
    fn apply_hands_the_code_back_and_the_window_stays_open_for_the_app_to_close_it() {
        use egui_kittest::kittest::Queryable;
        let got = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        let sink = got.clone();
        let mut started = false;
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1400.0, 900.0)).with_max_steps(64).build_ui_state(
            move |ui, _: &mut crate::RustGisApp| {
                let ctx = ui.ctx().clone();
                if !started {
                    crate::theme::install_fonts(&ctx, &[], None);
                    start_map(&ctx, "mercator");
                    let mut state = load(&ctx);
                    state.selected = Some("robinson".to_string());
                    store(&ctx, state);
                    started = true;
                    return;
                }
                let map = MapInput { current: "mercator".into(), project: None, first: None };
                if let Some(code) = show(&ctx, 0, None, &[], &[], Some(map)).apply {
                    *sink.borrow_mut() = Some(code);
                }
            },
            crate::RustGisApp::with_sample(),
        );
        h.run_steps(4);
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(got.borrow().as_deref(), Some("robinson"));
        assert!(load(&h.ctx).open, "the window stays open until the app has drawn the map in it");
    }

    #[test]
    fn enter_applies_a_code_typed_in_full_and_a_definition_that_cannot_be_drawn_applies_nothing() {
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        let before = h.state().session.map().projection.code();
        search_map(&mut h, "albers +lat_1=-30 +lat_2=30");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), before);
        assert!(load(&h.ctx).open, "the window stays");
        search_map(&mut h, "3035");
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:3035");
        assert!(!load(&h.ctx).open, "applied and closed");
    }

    #[test]
    fn cancel_closes_the_window_and_leaves_the_map_as_it_was() {
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        search_map(&mut h, "robinson");
        h.get_by_label("Robinson").click();
        h.run_steps(3);
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "mercator");
        assert!(!load(&h.ctx).open);
        // Closed, it asks the app for nothing about the map each frame.
        assert!(!load(&h.ctx).map_mode && load(&h.ctx).map.is_none());
    }

    #[test]
    fn the_projects_and_the_first_layers_systems_are_chosen_as_a_row_is_and_off_with_a_reason_without_one() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut h = map_window("mercator", vec2(1400.0, 900.0));
        assert!(h.get_by_label("Use the project's").accesskit_node().is_disabled(), "the project has none");
        // The sample's layers are in degrees (or hold no system of their own): a map can't be drawn in them.
        assert!(h.get_by_label("Use the first layer's").accesskit_node().is_disabled());
        h.state_mut().run("project.coordinateSystem", serde_json::json!({"crs": "EPSG:2056"})).unwrap();
        h.run_steps(3);
        h.get_by_label("Use the project's").click();
        h.run_steps(3);
        assert_eq!(load(&h.ctx).selected.as_deref(), Some("EPSG:2056"));
        h.get_by_label("Apply").click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "EPSG:2056");
    }

    #[test]
    fn apply_and_cancel_stay_reachable_in_a_short_window() {
        use egui_kittest::kittest::NodeT;
        use egui_kittest::kittest::Queryable;
        let mut h = map_window("mercator", vec2(1000.0, 360.0));
        search_map(&mut h, "robinson");
        h.get_by_label("Robinson").click();
        h.run_steps(3);
        // The right pane scrolls: Apply is brought into view as assistive technology would, then it
        // must be inside the window itself (not only the screen) before it is clicked.
        let (node, tree) = h.get_by_label("Apply").accesskit_node().locate();
        h.event(egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::ScrollIntoView,
            target_tree: tree,
            target_node: node,
            data: None,
        }));
        h.run_steps(3);
        let window = h.ctx.memory(|m| m.area_rect(Id::unique("crs_explorer_window"))).expect("the window is drawn");
        let apply = h.get_by_label("Apply");
        assert!(window.contains_rect(apply.rect()), "Apply {:?} is outside the window {window:?}", apply.rect());
        assert!(h.ctx.content_rect().contains_rect(apply.rect()), "Apply is outside the screen");
        apply.click();
        h.run_steps(3);
        assert_eq!(h.state().session.map().projection.code(), "robinson");
    }
}
