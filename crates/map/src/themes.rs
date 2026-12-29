//! Map themes (#4887): named records of which of a map's layers, web tile layers and groups are
//! visible, to switch a map between them.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::layout::{ElementKind, Layout, numbered_within};
use crate::{Map, TileLayer};

/// Most themes a map keeps (files are hostile).
pub const MAX_THEMES: usize = 200;

/// Most layers, groups or web tile layers one theme records, each.
pub const MAX_THEME_ENTRIES: usize = 10_000;

/// The longest theme name.
pub const MAX_THEME_NAME: usize = 120;

/// The longest tile layer name, as `TileLayer::repair` keeps it.
const MAX_TILE_NAME: usize = 120;

/// Which layers of its map were visible when the theme was recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MapTheme {
    pub name: String,
    /// The map's layers, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<ThemeItem>,
    /// Its layer groups, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<ThemeItem>,
    /// Its web tile layers, which have no saved id: by name, so one is only told apart where
    /// [`Map::theme_state`] says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiles: Vec<ThemeTile>,
}

/// A layer or group a theme records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeItem {
    pub id: u32,
    pub visible: bool,
}

/// A web tile layer a theme records.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeTile {
    pub name: String,
    pub visible: bool,
}

/// What applying a theme to its map does, counting layers, web tile layers and groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThemeApplied {
    /// Shown or hidden by it.
    pub changed: usize,
    /// In the map but not in the theme: left as they are.
    pub uncovered: usize,
    /// Web tile layers left as they are, as their name doesn't say which record is theirs.
    pub shared: usize,
    /// In the theme but no longer in the map.
    pub missing: usize,
}

/// What a theme records of its map, one entry for each layer, group and web tile layer the map
/// has, in the map's order: None for one the theme doesn't record.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemeState {
    pub layers: Vec<Option<bool>>,
    pub groups: Vec<Option<bool>>,
    pub tiles: Vec<Option<bool>>,
    /// Recorded but no longer in the map.
    pub missing: usize,
    /// How many of `tiles` are None because their recorded name doesn't say which is which.
    pub shared: usize,
}

/// What [`Map::repair_themes`] changed in a file's themes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThemeRepairs {
    pub themes_removed: usize,
    pub entries_removed: usize,
    /// Web tile layer records past [`crate::tiles::MAX_TILE_LAYERS`] removed.
    pub tile_entries_removed: usize,
    /// Names cut, filled in or numbered.
    pub renamed: usize,
    /// Web tile layer names in theme records cut.
    pub tile_names_cut: usize,
}

impl Map {
    /// The theme named `name`, ignoring case.
    pub fn theme_index(&self, name: &str) -> Option<usize> {
        let name = name.to_lowercase();
        self.themes.iter().position(|t| t.name.to_lowercase() == name)
    }

    /// The visibility of the map's layers, web tile layers and groups now, as a theme. Refused
    /// past [`MAX_THEME_ENTRIES`], never recorded in part.
    pub fn record_theme(&self, name: String) -> Result<MapTheme, String> {
        if self.layers.len() > MAX_THEME_ENTRIES || self.groups.len() > MAX_THEME_ENTRIES || self.tiles.len() > MAX_THEME_ENTRIES {
            return Err(format!("a map theme records at most {MAX_THEME_ENTRIES} layers"));
        }
        Ok(MapTheme {
            name,
            layers: self.layers.iter().map(|l| ThemeItem { id: l.id, visible: l.visible }).collect(),
            groups: self.groups.iter().map(|g| ThemeItem { id: g.id, visible: g.visible }).collect(),
            tiles: self.tiles.iter().map(|t| ThemeTile { name: t.name.clone(), visible: t.visible }).collect(),
        })
    }

    /// What theme `index` records of the map's layers, groups and web tile layers. None when
    /// there is no such theme.
    ///
    /// Web tile layers have no saved id, so a name says which only when the theme's records of it
    /// agree and the map holds no more tile layers of it than that. No order is guessed.
    pub fn theme_state(&self, index: usize) -> Option<ThemeState> {
        let theme = self.themes.get(index)?;
        let mut layers = HashMap::new();
        for e in &theme.layers {
            layers.entry(e.id).or_insert(e.visible);
        }
        let mut groups = HashMap::new();
        for e in &theme.groups {
            groups.entry(e.id).or_insert(e.visible);
        }
        // By name: how many records, the first one's visibility and whether all agree.
        let mut records: HashMap<&str, (usize, bool, bool)> = HashMap::new();
        for t in &theme.tiles {
            let of = records.entry(t.name.as_str()).or_insert((0, t.visible, true));
            of.0 += 1;
            of.2 &= of.1 == t.visible;
        }
        let mut here: HashMap<&str, usize> = HashMap::new();
        for t in &self.tiles {
            *here.entry(t.name.as_str()).or_default() += 1;
        }
        let recorded = layers.len() + groups.len();
        let layers: Vec<_> = self.layers.iter().map(|l| layers.get(&l.id).copied()).collect();
        let groups: Vec<_> = self.groups.iter().map(|g| groups.get(&g.id).copied()).collect();
        let mut shared = 0;
        let tiles = (self.tiles.iter())
            .map(|t| {
                let &(times, visible, agree) = records.get(t.name.as_str())?;
                let told = agree && here.get(t.name.as_str()).is_some_and(|n| *n <= times);
                shared += usize::from(!told);
                told.then_some(visible)
            })
            .collect();
        let found = layers.iter().chain(&groups).filter(|v| v.is_some()).count();
        let gone: usize = records.iter().map(|(name, of)| of.0.saturating_sub(here.get(name).copied().unwrap_or(0))).sum();
        Some(ThemeState { layers, groups, tiles, missing: recorded.saturating_sub(found) + gone, shared })
    }

    /// Shows and hides what theme `index` records; what it doesn't record stays as it is. None
    /// when there is no such theme.
    pub fn apply_theme(&mut self, index: usize) -> Option<ThemeApplied> {
        let state = self.theme_state(index)?;
        let mut done = ThemeApplied { missing: state.missing, shared: state.shared, ..ThemeApplied::default() };
        let mut set = |visible: &mut bool, want: Option<bool>| match want {
            Some(want) => {
                done.changed += usize::from(*visible != want);
                *visible = want;
            }
            None => done.uncovered += 1,
        };
        self.layers.iter_mut().zip(state.layers).for_each(|(l, want)| set(&mut l.visible, want));
        self.groups.iter_mut().zip(state.groups).for_each(|(g, want)| set(&mut g.visible, want));
        self.tiles.iter_mut().zip(state.tiles).for_each(|(t, want)| set(&mut t.visible, want));
        // Counted apart from those the theme doesn't record.
        done.uncovered = done.uncovered.saturating_sub(done.shared);
        Some(done)
    }

    /// A copy to draw a page on, sharing this map's rows and pixels. Its streamed layers keep the
    /// window they hold and read for themselves from then on ([`Map::detach_reads`]); what they
    /// had still to say stays with this map.
    pub fn page_copy(&self) -> Map {
        let mut copy = self.clone();
        copy.detach_reads();
        for source in copy.layers.iter_mut().filter_map(|l| l.source.as_mut()) {
            source.leave_unsaid();
        }
        copy
    }

    /// [`Map::page_copy`] showing what its theme `name` records. None when it has no such theme.
    fn as_theme(&self, name: &str) -> Option<Map> {
        let index = self.theme_index(name)?;
        let mut copy = self.page_copy();
        copy.apply_theme(index)?;
        Some(copy)
    }

    /// Whether a layout's frame that names the map `name` shows this one: a map of the project by
    /// its name, ignoring case, and a copy showing a theme by what [`Layout::with_themes`] calls it.
    pub fn is_called(&self, name: &str) -> bool {
        self.drawn_as.as_deref().unwrap_or(&self.name).eq_ignore_ascii_case(name)
    }

    /// Keeps each theme's record of tile layer `index`, just renamed from `old`, where no other
    /// tile layer has either name: a shared one doesn't say whose a record is, so none moves.
    pub fn follow_tile_rename(&mut self, index: usize, old: &str) {
        let Some(new) = self.tiles.get(index).map(|t| t.name.clone()) else { return };
        if self.tiles.iter().enumerate().any(|(i, t)| i != index && (t.name == old || t.name == new)) {
            return;
        }
        for theme in &mut self.themes {
            let mut records: Vec<&mut ThemeTile> = theme.tiles.iter_mut().filter(|t| t.name == old).collect();
            let Some(visible) = records.first().map(|t| t.visible) else { continue };
            if records.iter().all(|t| t.visible == visible) {
                for t in &mut records {
                    t.name.clone_from(&new);
                }
            }
        }
    }

    /// What each theme records for every tile layer in `self.tiles`, taken together before any
    /// tile layer turns into a raster layer (see [`Map::follow_tile_to_layer`]), so removing one
    /// tile layer cannot make an initially shared name unambiguous for another.
    pub fn all_theme_tile_records(&self) -> Vec<Vec<Option<bool>>> {
        let mut per_tile = vec![vec![None; self.themes.len()]; self.tiles.len()];
        for ti in 0..self.themes.len() {
            if let Some(state) = self.theme_state(ti) {
                for (tile_idx, rec) in state.tiles.into_iter().enumerate() {
                    if let Some(slot) = per_tile.get_mut(tile_idx).and_then(|v| v.get_mut(ti)) {
                        *slot = rec;
                    }
                }
            }
        }
        per_tile
    }

    /// Moves each theme's record of the tile layer `name`, now raster layer `id`, to its layers.
    /// Returns how many records could not be added because the theme already held
    /// [`MAX_THEME_ENTRIES`] layer records.
    pub fn follow_tile_to_layer(&mut self, name: &str, records: &[Option<bool>], id: u32) -> usize {
        let mut dropped = 0usize;
        // Another tile of the same name still in `self.tiles` keeps its own record; when none
        // remains, every agreeing record of `name` belonged to this tile and is cleared together.
        let any_left = self.tiles.iter().any(|t| t.name == name);
        for (theme, visible) in self.themes.iter_mut().zip(records) {
            let Some(visible) = *visible else { continue };
            let had = if any_left {
                theme
                    .tiles
                    .iter()
                    .position(|t| t.name == name)
                    .map(|at| {
                        theme.tiles.remove(at);
                    })
                    .is_some()
            } else {
                let before = theme.tiles.len();
                theme.tiles.retain(|t| t.name != name);
                theme.tiles.len() < before
            };
            if had {
                if theme.layers.len() < MAX_THEME_ENTRIES {
                    theme.layers.push(ThemeItem { id, visible });
                } else {
                    dropped += 1;
                }
            }
        }
        dropped
    }

    /// Bounds a file's themes and gives each a name of its own.
    pub fn repair_themes(&mut self) -> ThemeRepairs {
        let mut done = ThemeRepairs { themes_removed: self.themes.len().saturating_sub(MAX_THEMES), ..ThemeRepairs::default() };
        self.themes.truncate(MAX_THEMES);
        let mut taken: HashSet<String> = HashSet::new();
        for theme in &mut self.themes {
            for items in [&mut theme.layers, &mut theme.groups] {
                done.entries_removed += items.len().saturating_sub(MAX_THEME_ENTRIES);
                items.truncate(MAX_THEME_ENTRIES);
            }
            // A map holds at most `MAX_TILE_LAYERS` web tile layers, so a theme keeps no more.
            done.tile_entries_removed += theme.tiles.len().saturating_sub(crate::tiles::MAX_TILE_LAYERS);
            theme.tiles.truncate(crate::tiles::MAX_TILE_LAYERS);
            // Trimmed and cut as the tile layer's own name is, so the two still match.
            for t in &mut theme.tiles {
                done.tile_names_cut += usize::from(t.name.trim().chars().nth(MAX_TILE_NAME).is_some());
                t.name = t.name.trim().chars().take(MAX_TILE_NAME).collect();
            }
            let cut: String = theme.name.trim().chars().take(MAX_THEME_NAME).collect();
            let cut = cut.trim_end();
            let base = if cut.is_empty() { "Theme".to_string() } else { cut.to_string() };
            let name = numbered_within(&base, MAX_THEME_NAME, |n| taken.contains(&n.to_lowercase()));
            taken.insert(name.to_lowercase());
            done.renamed += usize::from(name != theme.name);
            theme.name = name;
        }
        done
    }
}

impl Layout {
    /// This layout as its page is drawn, where frames follow a map theme (#4887): each such frame
    /// shows a copy of its map with the theme applied, added to `maps` once for each different map
    /// and theme (one a drawing before added is used again), and sharing the map's rows and pixels.
    /// So whatever works on this layout and `maps` sees the layers each frame shows, and neither
    /// the project's maps nor two frames of one map mix. None when no frame follows a theme.
    ///
    /// A theme its map doesn't have leaves the frame without a map, never with other layers.
    pub fn with_themes(&self, maps: &mut Vec<Map>) -> Option<Layout> {
        self.elements.iter().find(|e| e.kind.theme().is_some())?;
        let mut page = self.clone();
        for e in &mut page.elements {
            if let ElementKind::MapFrame { map, theme, .. } = &mut e.kind
                && let Some(theme) = theme.take()
            {
                *map = themed_copy(maps, map, &theme);
            }
        }
        Some(page)
    }

    /// The map frame `frame` shows, its layers shown and hidden as the frame shows them: a copy
    /// when it follows a theme ([`Layout::with_themes`]). None for another element, or a frame
    /// whose map or theme isn't there.
    pub fn frame_shows<'m>(&self, maps: &'m [Map], frame: u32) -> Option<Cow<'m, Map>> {
        let ElementKind::MapFrame { map, theme, .. } = &self.element(frame)?.kind else { return None };
        let map = maps.iter().find(|m| m.is_called(map))?;
        match theme {
            None => Some(Cow::Borrowed(map)),
            Some(theme) => map.as_theme(theme).map(Cow::Owned),
        }
    }

    /// The map of frame `frame` and its web tile layers, each with whether the frame shows it, as
    /// in [`Layout::frame_shows`] but copying nothing: the window asks on each repaint while a
    /// legend's pictures are on their way.
    pub fn frame_tiles<'m>(&self, maps: &'m [Map], frame: u32) -> Option<(&'m Map, Vec<(&'m TileLayer, bool)>)> {
        let ElementKind::MapFrame { map, theme, .. } = &self.element(frame)?.kind else { return None };
        let map = maps.iter().find(|m| m.is_called(map))?;
        let recorded = match theme {
            None => Vec::new(),
            Some(theme) => map.theme_state(map.theme_index(theme)?)?.tiles,
        };
        let recorded = recorded.into_iter().chain(std::iter::repeat(None));
        Some((map, map.tiles.iter().zip(recorded).map(|(t, shown)| (t, shown.unwrap_or(t.visible))).collect()))
    }
}

/// What frames call the copy of the map `map` showing its theme `theme`, added to `maps` unless
/// there. A map that isn't there keeps its name, and one without that theme gives a name no map
/// answers to, which says so where it is shown.
fn themed_copy(maps: &mut Vec<Map>, map: &str, theme: &str) -> String {
    let Some(own) = maps.iter().find(|m| m.is_called(map)) else { return map.to_string() };
    let index = own.theme_index(theme);
    // By the map's own number: two maps are told apart by more than their names' letters.
    let mut called = match index {
        Some(index) => format!("\u{1f}{}\u{1f}{index}", own.instance_id()),
        None => format!("{map} (no theme '{theme}')"),
    };
    while let Some(taken) = maps.iter().find(|m| m.is_called(&called)) {
        if taken.drawn_as.is_some() {
            return called;
        }
        // A map of the project has that very name.
        called.insert(0, '\u{1f}');
    }
    if let Some(mut copy) = own.as_theme(theme) {
        copy.drawn_as = Some(called.clone());
        maps.push(copy);
    }
    called
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LayerGroup, TileKind};
    use rustgis_data::{Dataset, GeometryType};

    fn layer(m: &mut Map, name: &str) -> u32 {
        m.add_dataset(Dataset::new(name, GeometryType::Point, vec![]))
    }

    fn tile(m: &mut Map, name: &str, visible: bool) {
        let mut t = TileLayer::new(name, TileKind::Raster, "https://example.com/{z}/{x}/{y}.png");
        t.visible = visible;
        m.tiles.push(t);
    }

    fn shown(m: &Map) -> Vec<bool> {
        m.tiles.iter().map(|t| t.visible).collect()
    }

    fn themed(tiles: &[(&str, bool)]) -> Map {
        let mut m = Map::new("Map");
        for (name, visible) in tiles {
            tile(&mut m, name, *visible);
        }
        let theme = m.record_theme("First".into()).unwrap();
        m.themes.push(theme);
        m
    }

    /// Every tile layer flipped, the theme applied: what it did, and what is shown.
    fn applied(m: &mut Map) -> (ThemeApplied, Vec<bool>) {
        m.tiles.iter_mut().for_each(|t| t.visible = !t.visible);
        let done = m.apply_theme(0).unwrap();
        (done, shown(m))
    }

    fn done(changed: usize, uncovered: usize, shared: usize, missing: usize) -> ThemeApplied {
        ThemeApplied { changed, uncovered, shared, missing }
    }

    #[test]
    fn a_name_two_tile_layers_hold_tells_them_apart_only_when_the_records_agree() {
        // Shown differently: neither is guessed, in either order.
        let mut m = themed(&[("Imagery", true), ("Imagery", false)]);
        assert_eq!(applied(&mut m), (done(0, 0, 2, 0), vec![false, true]));
        m.tiles.reverse();
        assert_eq!(applied(&mut m), (done(0, 0, 2, 0), vec![false, true]));
        // One removed: the other's record can't be told.
        m.tiles.pop();
        assert_eq!(applied(&mut m).0, done(0, 0, 1, 1));

        // Shown alike: there is nothing to tell apart, one removed or not.
        let mut m = themed(&[("Imagery", true), ("Imagery", true)]);
        assert_eq!(applied(&mut m), (done(2, 0, 0, 0), vec![true, true]));
        m.tiles.pop();
        assert_eq!(applied(&mut m), (done(1, 0, 0, 1), vec![true]));

        // One more than recorded: which is new can't be told.
        let mut m = themed(&[("Imagery", false)]);
        tile(&mut m, "Imagery", true);
        assert_eq!(applied(&mut m), (done(0, 0, 2, 0), vec![true, false]));
    }

    #[test]
    fn a_record_follows_a_rename_only_between_names_of_one_tile_layer() {
        let mut m = themed(&[("A", false)]);
        m.tiles[0].name = "C".into();
        m.follow_tile_rename(0, "A");
        assert_eq!(applied(&mut m), (done(1, 0, 0, 0), vec![false]));

        // A tile layer the theme doesn't record, put before A and renamed to it, takes nothing
        // and A's record stays for when the name is its alone again.
        let mut m = themed(&[("A", false)]);
        tile(&mut m, "B", true);
        m.tiles.swap(0, 1);
        m.tiles[0].name = "A".into();
        m.follow_tile_rename(0, "B");
        assert_eq!(applied(&mut m), (done(0, 0, 2, 0), vec![false, true]));
        m.tiles[0].name = "B".into();
        m.follow_tile_rename(0, "A");
        assert_eq!(m.themes[0].tiles, [ThemeTile { name: "A".into(), visible: false }]);
        assert_eq!(applied(&mut m), (done(0, 1, 0, 0), vec![true, false]));

        // Two agreeing records under the old name (one tile removed since): renaming the remaining
        // tile moves every agreeing record so none stay behind under the old name.
        let mut m = themed(&[("A", false), ("A", false)]);
        m.tiles.pop();
        m.tiles[0].name = "C".into();
        m.follow_tile_rename(0, "A");
        assert!(m.themes[0].tiles.iter().all(|t| t.name == "C"), "{:?}", m.themes[0].tiles);
        assert_eq!(applied(&mut m), (done(1, 0, 0, 1), vec![false]));
    }

    #[test]
    fn a_map_past_what_a_theme_records_is_refused_not_recorded_in_part() {
        let mut m = Map::new("Map");
        layer(&mut m, "a");
        let one = m.layers[0].clone();
        m.layers = vec![one; MAX_THEME_ENTRIES + 1];
        assert_eq!(m.record_theme("t".into()).unwrap_err(), "a map theme records at most 10000 layers");
        m.layers.pop();
        assert_eq!(m.record_theme("t".into()).unwrap().layers.len(), MAX_THEME_ENTRIES);

        let mut g = Map::new("Map");
        g.groups = vec![LayerGroup::new("g"); MAX_THEME_ENTRIES + 1];
        assert_eq!(g.record_theme("t".into()).unwrap_err(), "a map theme records at most 10000 layers");
        g.groups.pop();
        assert_eq!(g.record_theme("t".into()).unwrap().groups.len(), MAX_THEME_ENTRIES);
    }

    #[test]
    fn converting_a_tile_keeps_theme_layers_within_the_limit() {
        let mut m = themed(&[("Image", false)]);
        m.themes[0].layers = (1..=MAX_THEME_ENTRIES as u32).map(|id| ThemeItem { id, visible: true }).collect();
        let records = m.all_theme_tile_records();
        m.tiles.clear();
        let dropped = m.follow_tile_to_layer("Image", &records[0], MAX_THEME_ENTRIES as u32 + 1);
        assert_eq!(dropped, 1);
        assert_eq!(m.themes[0].layers.len(), MAX_THEME_ENTRIES);
        assert!(m.themes[0].tiles.is_empty());
    }

    #[test]
    fn converting_the_last_tile_clears_all_agreeing_records_and_two_converting_each_keep_one() {
        // Two agreeing records, one tile already removed: converting the last tile clears both.
        let mut m = themed(&[("Image", false), ("Image", false)]);
        m.tiles.pop();
        let records = m.all_theme_tile_records();
        m.tiles.remove(0);
        let id = layer(&mut m, "Image");
        m.follow_tile_to_layer("Image", &records[0], id);
        assert!(m.themes[0].tiles.is_empty(), "{:?}", m.themes[0].tiles);
        assert_eq!(m.apply_theme(0).unwrap(), done(1, 0, 0, 0));

        // Two agreeing records, both tiles converting: each gets its own layer record.
        let mut m = themed(&[("Image", false), ("Image", false)]);
        let records = m.all_theme_tile_records();
        m.tiles.remove(0);
        let id1 = layer(&mut m, "Image");
        m.follow_tile_to_layer("Image", &records[0], id1);
        m.tiles.remove(0);
        let id2 = layer(&mut m, "Image (2)");
        m.follow_tile_to_layer("Image", &records[1], id2);
        assert!(m.themes[0].tiles.is_empty());
        assert_eq!(m.apply_theme(0).unwrap(), done(2, 0, 0, 0));
    }

    #[test]
    fn truncated_theme_name_trims_trailing_space() {
        let mut m = Map::new("Map");
        let theme = MapTheme { name: format!("{} y", "x".repeat(MAX_THEME_NAME - 1)), layers: vec![], groups: vec![], tiles: vec![] };
        m.themes.push(theme);
        let repaired = m.repair_themes();
        assert_eq!(repaired.renamed, 1);
        let expected = "x".repeat(MAX_THEME_NAME - 1);
        assert_eq!(m.themes[0].name, expected);
        assert_eq!(m.theme_index(&expected), Some(0));
    }

    /// A map frame showing `map`, following `theme`.
    fn frame(id: u32, map: &str, theme: Option<&str>) -> crate::layout::Element {
        let kind = serde_json::json!({"MapFrame": {"map": map, "center": {"x": 0, "y": 0}, "scale": 1e6, "theme": theme}});
        serde_json::from_value(serde_json::json!({"id": id, "name": "F", "x": 0, "y": 0, "w": 9, "h": 9, "kind": kind})).unwrap()
    }

    /// The copies drawn for frames that follow themes are one for each map and theme, whatever a map
    /// of the project is named; a theme or map that isn't there gives a frame no map.
    #[test]
    fn frames_that_follow_themes_are_drawn_on_a_copy_for_each_map_and_theme() {
        let mut m = Map::new("Map");
        let a = layer(&mut m, "a");
        m.themes.push(m.record_theme("On".into()).unwrap());
        m.layer_mut(a).unwrap().visible = false;
        m.themes.push(m.record_theme("Off".into()).unwrap());
        // Project maps named as the first copy would be, and as a theme that isn't there is said.
        let first = format!("\u{1f}{}\u{1f}0", m.instance_id());
        let mut maps = vec![m, Map::new(&first), Map::new("Map (no theme 'Gone')")];
        let mut layout = Layout::new("L", 100.0, 100.0);
        assert!(layout.with_themes(&mut maps).is_none());
        layout.elements = vec![
            frame(1, "Map", Some("On")),
            frame(2, "map", Some("ON")),
            frame(3, "Map", Some("Off")),
            frame(4, "Map", None),
            frame(5, "Map", Some("Gone")),
            frame(6, "Nowhere", Some("On")),
        ];
        for _ in 0..2 {
            let page = layout.with_themes(&mut maps).unwrap();
            assert_eq!(maps.len(), 5, "two copies, used again");
            let shows = |l: &Layout, id| l.frame_shows(&maps, id).map(|m| m.layers.iter().map(|l| l.visible).collect::<Vec<_>>());
            let wanted = [Some(vec![true]), Some(vec![true]), Some(vec![false]), Some(vec![false]), None, None];
            assert_eq!([1, 2, 3, 4, 5, 6].map(|id| shows(&page, id)), wanted);
            assert_eq!([1, 2, 3, 4, 5, 6].map(|id| shows(&layout, id)), wanted, "without the page's copies");
        }
    }

    /// A frame's web tile layers, asked for alone, are those of the copy a page would draw.
    #[test]
    fn a_frame_s_tiles_are_told_without_a_copy_of_its_map() {
        let mut m = Map::new("Map");
        for name in ["On", "Off", "Twice", "Twice"] {
            tile(&mut m, name, name == "On");
        }
        m.themes.push(m.record_theme("T".into()).unwrap());
        for t in &mut m.tiles {
            t.visible = !t.visible;
        }
        // One the theme doesn't record, and one whose record doesn't say which it is.
        tile(&mut m, "New", true);
        tile(&mut m, "Off", true);
        let maps = [m];
        let mut layout = Layout::new("L", 100.0, 100.0);
        layout.elements = [Some("T"), None, Some("Gone")].iter().zip(1..).map(|(theme, id)| frame(id, "map", *theme)).collect();
        let alone = |id: u32| Some(layout.frame_tiles(&maps, id)?.1.into_iter().map(|(_, shown)| shown).collect::<Vec<_>>());
        for id in 1..=4 {
            let copied = layout.frame_shows(&maps, id).map(|m| m.tiles.iter().map(|t| t.visible).collect::<Vec<_>>());
            assert_eq!(alone(id), copied, "{id}");
        }
        assert_eq!(alone(1), Some(vec![true, true, false, false, true, true]));
        assert_eq!((alone(2), alone(3)), (Some(vec![false, true, true, true, true, true]), None));
    }

    /// Maps whose names differ by the case of a letter past ASCII are told apart, and so are the
    /// copies showing their themes.
    #[test]
    fn maps_told_apart_have_copies_of_their_own() {
        let mut maps: Vec<Map> = ["ÁGUA", "água"].map(Map::new).into();
        for (m, name) in maps.iter_mut().zip(["a", "b"]) {
            layer(m, name);
            m.themes.push(m.record_theme("T".into()).unwrap());
        }
        let mut layout = Layout::new("L", 100.0, 100.0);
        layout.elements = [(1, "ÁGUA"), (2, "água")].map(|(id, map)| frame(id, map, Some("T"))).into();
        let page = layout.with_themes(&mut maps).unwrap();
        let shows = [1, 2].map(|id| page.frame_shows(&maps, id).unwrap().layers[0].name.clone());
        assert_eq!(shows, ["a", "b"]);
    }

    #[test]
    fn a_removed_layer_s_id_is_not_given_to_a_new_one() {
        let mut m = Map::new("Map");
        let a = layer(&mut m, "a");
        let group = m.add_group(LayerGroup::new("g"));
        let theme = m.record_theme("t".into()).unwrap();
        m.themes.push(theme);
        m.remove_layers(&[a]);
        m.remove_groups(&[group]);
        // As a file without `next_layer_id` reads.
        m.next_layer_id = 0;
        let new = layer(&mut m, "b");
        assert!(new != a && new != group, "{new}");
        let done = m.apply_theme(0).unwrap();
        assert_eq!(done, ThemeApplied { changed: 0, uncovered: 1, shared: 0, missing: 2 });
    }
}
