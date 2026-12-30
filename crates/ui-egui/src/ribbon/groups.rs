//! The ribbon's groups by name, so one can be hidden from its tab (#5462).

use egui::Ui;

use crate::RustGisApp;

/// The groups of each of RustGIS's tabs that can hide them, in the order the ribbon draws them,
/// for whichever layer is selected: Style and Data list their vector and raster groups. A group's
/// id is its English title, so it is the same in every interface language.
const GROUPS: [(&str, &[&str]); 10] = [
    ("Home", &["Project", "Navigate", "Add", "Selection", "Inspect"]),
    (
        "Data",
        &[
            "Layer Templates",
            "Data Source",
            "Definition Query",
            "Table",
            "Selection",
            "Data Design",
            "Archiving",
            "Relationship",
            "Information",
            "Export",
            "Offline",
            "Feature Cache",
        ],
    ),
    (
        "Style",
        &[
            "Visibility Range",
            "Effects",
            "Drawing",
            "Drawing Effects",
            "Extrusion",
            "Faces",
            "Light and Shadow",
            "Compare",
            "Raster Effects",
            "Rendering",
            "Enhancement",
            "Layer",
            "Styles",
        ],
    ),
    ("Labeling", &["Labels", "Label Class", "Text Symbol", "Label Placement", "Label Range", "Map Labeling"]),
    ("Edit", &["Manage Edits", "Snapping", "Features", "Tools", "Elevation", "Corrections", "Graphics", "Graphics and Text", "Clipboard"]),
    ("Analyze", &["Annotate", "Geoprocessing", "Tasks", "AI", "Portal", "Workflows", "Raster", "Tools", "Selection", "Notebook"]),
    ("View", &["Display", "View", "Effects", "Scene", "Windows", "Navigation", "Link", "Workspace", "Animation", "Time", "Profile"]),
    (
        "Publish",
        &[
            "Page",
            "Map Frames",
            "Map Surrounds",
            "Shapes",
            "Text",
            "Export",
            "New",
            "Report",
            "Presentation",
            "Output",
            "Package",
            "Share As",
            "Layout",
            "Save As",
            "Thumbnail",
        ],
    ),
    ("Plugins", &["Plugins", "Extensions"]),
    (
        "extension:imagery",
        &[
            "Ortho Mapping",
            "Reality Mapping",
            "Alignment",
            "Image Analysis",
            "Image Classification",
            "Imagery Sharing",
            "Mensuration",
            "Imagery Tools",
        ],
    ),
];

/// The groups of `tab` that can be hidden: (group id, caption in the interface language). None for
/// the tabs that always show, and for a tab that isn't there.
pub(crate) fn of_tab(app: &RustGisApp, tab: &str) -> Vec<(String, String)> {
    let lang = app.lang().code();
    let mut out: Vec<(String, String)> = Vec::new();
    if let Some(plugin) = tab.strip_prefix("plugin:") {
        let Some(p) = rustgis_engine::plugins::get(plugin).filter(|p| p.enabled) else { return out };
        for g in p.manifest.tab.iter().flat_map(|t| &t.groups) {
            // Groups of one name are hidden and shown together.
            if !out.iter().any(|(id, _)| *id == g.label) {
                out.push((g.label.clone(), p.manifest.translate(lang, &g.label).to_string()));
            }
        }
        return out;
    }
    if !super::tab_exists(app, tab) {
        return out;
    }
    if let Some((_, groups)) = GROUPS.iter().find(|(t, _)| *t == tab) {
        // The AI Assistant extension's group is there only while it is on.
        let off = |g: &str| tab == "Analyze" && g == "AI" && crate::extensionsui::hidden(app, "ui.pane.assistant");
        out.extend(groups.iter().filter(|g| !off(g)).map(|g| (g.to_string(), tl!(*g).to_string())));
    }
    if tab == "Plugins" {
        out.extend(
            super::plugins_on_shared_tab()
                .map(|p| (super::plugin_tab_id(&p.manifest.id), p.manifest.translate(lang, &p.manifest.name).to_string())),
        );
    }
    out
}

/// Saved hidden groups, (tab, group id), under the current tab names. One on a tab or a group that
/// isn't there is kept, and saved again with the next change: its plugin may be back later, or a
/// newer version may have written it.
pub fn current_hidden_groups(saved: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    // A set beside the list, so a long saved list isn't searched once per entry.
    let mut seen = std::collections::HashSet::new();
    for (tab, group) in saved {
        let entry = (super::hideable_tab(&tab).unwrap_or(&tab).to_string(), group);
        if seen.insert(entry.clone()) {
            out.push(entry);
        }
    }
    out
}

/// What the ribbon is drawing: which groups of the tab stay out, and what became of the others.
#[derive(Clone, Default)]
struct Drawing {
    hidden: Vec<String>,
    /// A group was left out.
    skipped: bool,
    /// A group was drawn.
    drawn: bool,
}

fn drawing_id() -> egui::Id {
    egui::Id::unique("ribbon_hidden_groups")
}

/// Draws `tab`'s groups with `add`, without the hidden ones; a line says so when that leaves none.
pub(super) fn draw_tab(app: &mut RustGisApp, ui: &mut Ui, tab: &str, add: impl FnOnce(&mut RustGisApp, &mut Ui)) {
    let hidden: Vec<String> = app.ui.hidden_groups.iter().filter(|(t, _)| t == tab).map(|(_, g)| g.clone()).collect();
    // A tab that always shows keeps its groups, whatever the preferences say.
    if hidden.is_empty() || super::FIXED_TABS.contains(&tab) {
        return add(app, ui);
    }
    let id = drawing_id();
    ui.data_mut(|d| d.insert_temp(id, Drawing { hidden, ..Default::default() }));
    add(app, ui);
    // Taken out, so that nothing drawn after the ribbon reads it.
    let done = ui.data_mut(|d| d.remove_temp::<Drawing>(id)).unwrap_or_default();
    if done.skipped && !done.drawn {
        super::hint(ui, "Hidden Groups", "This tab's groups are hidden. Show them in Settings › Customize › Ribbon.");
    }
}

/// Notes that the tab being drawn shows something, for [`draw_tab`].
pub(crate) fn note_drawn(ui: &Ui) {
    ui.data_mut(|d| {
        if let Some(now) = d.get_temp::<Drawing>(drawing_id()) {
            d.insert_temp(drawing_id(), Drawing { drawn: true, ..now });
        }
    });
}

/// Whether group `id` of the tab being drawn is hidden. Notes a hidden one for [`draw_tab`].
pub(crate) fn skip(ui: &Ui, id: &str) -> bool {
    ui.data_mut(|d| {
        let Some(mut now) = d.get_temp::<Drawing>(drawing_id()) else { return false };
        let skip = now.hidden.iter().any(|h| h == id);
        now.skipped |= skip;
        d.insert_temp(drawing_id(), now);
        skip
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every group the ribbon's code draws by a title of its own is in the list (or on a tab that
    /// always shows), and the list has no group that is gone.
    #[test]
    fn the_list_has_every_group_of_the_ribbon() {
        // Of Settings and Help, which hide none.
        const ALWAYS: [&str; 12] = [
            "Theme",
            "Customize",
            "Setup",
            "Language",
            "Start-up",
            "Zoom",
            "Datum Grids",
            "Map Tiles",
            "Performance",
            "Autosave",
            "Learn",
            "Help",
        ];
        let source = include_str!("../ribbon.rs");
        let code = &source[..source.find("\nmod tests {").unwrap()];
        let drawn: Vec<&str> = code.split(" group(ui, \"").skip(1).map(|s| &s[..s.find('"').unwrap()]).collect();
        let listed: Vec<&str> = GROUPS.iter().flat_map(|(_, g)| g.iter().copied()).collect();
        for title in &drawn {
            assert!(listed.contains(title) || ALWAYS.contains(title), "{title} is not in GROUPS");
        }
        for title in &listed {
            assert!(drawn.contains(title), "no group is called {title}");
        }
    }

    #[test]
    fn saved_hidden_groups_take_the_current_tab_names() {
        let pair = |t: &str, g: &str| (t.to_string(), g.to_string());
        let saved = vec![
            pair("Share", "Output"),
            pair("Publish", "Output"),
            pair("Analysis", "Tasks"),
            pair("Settings", "Theme"),
            pair("Nowhere", "Theme"),
            pair("plugin:gone", "Points, lines"),
        ];
        assert_eq!(
            current_hidden_groups(saved),
            vec![
                pair("Publish", "Output"),
                pair("Analyze", "Tasks"),
                pair("Settings", "Theme"),
                pair("Nowhere", "Theme"),
                pair("plugin:gone", "Points, lines"),
            ]
        );
    }
}
