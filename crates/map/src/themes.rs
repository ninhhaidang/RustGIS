//! Map themes (#4887): named records of which of a map's layers, web tile layers and groups are
//! visible, to switch a map between them.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::Map;
use crate::layout::numbered_within;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LayerGroup, TileKind, TileLayer};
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
