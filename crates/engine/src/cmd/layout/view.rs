//! The Layout view's page: drawn, with what is said of it worked out alongside, so whoever draws
//! it only has to show it and say it (#3253).

use std::borrow::Cow;

use rustgis_map::Map;
use rustgis_map::layout::Layout;
use rustgis_render::ShadowsSaid;
use rustgis_render::layout::{PageInfo, TextLoss};

use crate::Session;
use crate::undo_memory::ReadRows;

/// A copy of the project's maps, for a page drawn away from them. What drawing it notes in its
/// layers goes back to the session with [`Session::land_noted`].
pub struct PageMaps {
    maps: Vec<Map>,
    /// The project and revision copied ([`Session::opened`] and [`Session::revision`]): every
    /// command, undo and redo moves them, and a copy made before gives nothing back.
    made: (u64, u64),
    /// Rows the copy shares stay counted while it holds them, should the session let them go.
    _retained: ReadRows,
}

impl PageMaps {
    /// The maps of `copy`, a copy of the session made when it was at `made`
    /// ([`Session::opened`] and [`Session::revision`]), whose shared rows `retained` counts.
    pub(crate) fn of_copy(mut copy: Session, made: (u64, u64), retained: ReadRows) -> PageMaps {
        PageMaps { maps: std::mem::take(&mut copy.project.maps), made, _retained: retained }
    }

    /// The copy's maps, for the page to draw on. What the reads on them note goes back with
    /// [`Session::land_noted`].
    pub fn maps_mut(&mut self) -> &mut [Map] {
        &mut self.maps
    }

    /// `layout` as its page is drawn, and the copy's maps to draw it on: a frame that follows a map
    /// theme shows what the theme records ([`Layout::with_themes`]).
    pub fn for_page<'l>(&mut self, layout: &'l Layout) -> (Cow<'l, Layout>, &mut [Map]) {
        let page = layout.with_themes(&mut self.maps).map_or(Cow::Borrowed(layout), Cow::Owned);
        (page, &mut self.maps)
    }

    /// Whether a layer's rows are read in place (a streamed vector source): drawing the copy
    /// reads a window of rows of its own, which keeping the copy would hold besides the live
    /// layer's. A raster read in place holds only an overview, which the copy shares through the
    /// slot its read lands in. A hidden layer isn't read (and showing it moves the revision, which
    /// retires a kept copy).
    pub fn reads_in_place(&self) -> bool {
        self.maps.iter().flat_map(|m| &m.layers).any(|l| l.visible && l.source.is_some())
    }
}

impl Session {
    /// A copy of the maps to draw a page on. Its streamed layers keep the window they hold and
    /// read for themselves from then on ([`Map::detach_reads`]); what they had still to say
    /// stays with the session.
    pub fn page_maps(&self) -> PageMaps {
        let retained = self.undo_memory.readers().retain(crate::undo_memory::allocations(&self.project));
        let maps = self.project.maps.iter().map(Map::page_copy).collect();
        PageMaps { maps, made: (self.opened, self.revision), _retained: retained }
    }

    /// Whether `copy` was made of the project as it is now: it can be drawn on again, and what
    /// it notes still lands.
    pub fn page_maps_current(&self, copy: &PageMaps) -> bool {
        copy.made == (self.opened, self.revision)
    }

    /// Takes what drawing `copy` noted in its layers' sources to the live layers, and says it,
    /// with the places it couldn't give; the geometry it projected is kept for the live layers.
    /// What was noted leaves the copy, so landing it again after another drawing says nothing
    /// twice; a layer removed or opened anew since keeps its own. Nothing is taken from a copy
    /// made before the project changed: a new copy reads again. Raster reads that have landed,
    /// which a copy shares, are installed here whatever its age.
    pub fn land_noted(&mut self, copy: &mut PageMaps) {
        self.project.maps.iter_mut().for_each(Map::take_landed_rasters);
        // What the layers still had to say comes first: what the copy noted may replace it.
        self.notice_landed_pixels();
        if copy.made != (self.opened, self.revision) {
            return;
        }
        self.take_drawn(&mut copy.maps);
        // Then what the copy's reads noted, now the layers hold it.
        self.notice_landed_pixels();
        // And the places its drawing couldn't give.
        self.say_unplaced();
    }

    /// Takes what drawing `copies` of the project's maps noted in their layers' sources, and the
    /// geometry it projected, to the live layers.
    fn take_drawn(&mut self, copies: &mut [Map]) {
        self.take_noted(copies.iter_mut().flat_map(|m| &mut m.layers));
        for layer in copies.iter().flat_map(|m| &m.layers) {
            let instance = layer.instance_id();
            let live = self.project.maps.iter_mut().flat_map(|m| &mut m.layers).find(|l| l.instance_id() == instance);
            if let Some(live) = live {
                live.adopt_cache(layer);
            }
        }
    }

    /// Runs `draw` on `layout` as its page is drawn and on the project's maps, with those its
    /// frames' map themes show among them ([`Layout::with_themes`]): for a page drawn, or checked,
    /// here rather than on a copy ([`PageMaps::for_page`]). The project's maps are its own again
    /// after it, whatever became of it.
    pub fn on_page<R>(&mut self, layout: &Layout, draw: impl FnOnce(&Layout, &mut [Map]) -> R) -> R {
        let themed = Themed { own: self.project.maps.len(), layouts: Vec::new(), s: self };
        let page = layout.with_themes(&mut themed.s.project.maps);
        draw(page.as_ref().unwrap_or(layout), &mut themed.s.project.maps)
    }

    /// [`Session::on_page`] for what draws the project's layouts `drawn` from the session: while
    /// `draw` runs, those are as their pages are drawn. Any change `draw` makes to them goes.
    pub fn on_pages<R>(&mut self, drawn: &[usize], draw: impl FnOnce(&mut Session) -> R) -> R {
        let mut themed = Themed { own: self.project.maps.len(), layouts: Vec::new(), s: self };
        for &li in drawn {
            let project = &mut themed.s.project;
            if let Some(layout) = project.layouts.get_mut(li)
                && let Some(page) = layout.with_themes(&mut project.maps)
            {
                themed.layouts.push((li, std::mem::replace(layout, page)));
            }
        }
        draw(themed.s)
    }

    /// Takes what the reads of `layers`, drawn on a copy of their map, noted in their sources to the
    /// live layers, for [`Session::notice_landed_pixels`] to say, and says their ambiguous areas. A
    /// layer removed or opened anew since the copy was made keeps its own.
    pub(crate) fn take_noted<'a>(&mut self, layers: impl Iterator<Item = &'a mut rustgis_map::Layer>) {
        let mut shown = Vec::new();
        for layer in layers {
            let instance = layer.instance_id();
            let areas = layer.source.is_some() && crate::cmd::design::has_area_display(layer);
            let live = self.project.maps.iter_mut().flat_map(|m| &mut m.layers).find(|l| l.instance_id() == instance);
            let Some(live) = live else { continue };
            if let Some(own) = &mut live.source
                && let Some(source) = &mut layer.source
                && own.take_noted(source, areas)
            {
                shown.push(&*layer);
            }
        }
        if let Some(message) = crate::cmd::design::display_area_messages(shown.into_iter()) {
            self.notify(message, false);
        }
    }
}

/// A session whose maps end with copies showing map themes, for a page being drawn. Dropped, by a
/// bug in the drawing too, it takes them away and puts the project's layouts back.
struct Themed<'s> {
    s: &'s mut Session,
    /// How many maps are the project's own.
    own: usize,
    /// The layouts replaced, as they were.
    layouts: Vec<(usize, Layout)>,
}

impl Drop for Themed<'_> {
    fn drop(&mut self) {
        let project = &mut self.s.project;
        for (li, layout) in self.layouts.drain(..) {
            if let Some(page) = project.layouts.get_mut(li) {
                *page = layout;
            }
        }
        let mut copies = project.maps.split_off(self.own.min(project.maps.len()));
        self.s.take_drawn(&mut copies);
    }
}

/// A page drawn for the Layout view.
pub struct ViewPage {
    pub pixmap: tiny_skia::Pixmap,
    /// A frame was drawn short of tiles or reads still on their way.
    pub frames: bool,
    /// A legend was drawn short of pictures still on their way.
    pub legends: bool,
    /// What its frames said of their cast shadows and of what else they approximated.
    pub shadows: ShadowsSaid,
    /// The texts cut off on it, with their lines left out of their box.
    pub text_losses: Vec<TextLoss>,
    /// What is said of those texts; none when no text is cut off.
    pub text_note: Option<String>,
    /// The section lines its frames don't draw.
    pub section_note: Option<rustgis_data::loss::Note>,
    /// The pictures drawn as a grey box, when asked for.
    pub pictures: Option<Vec<rustgis_data::loss::Note>>,
    /// The profiles it doesn't draw, or draws from fewer samples than cells or with gaps.
    pub profiles: Vec<rustgis_data::loss::Note>,
}

/// A page that couldn't be drawn: why, and its texts, which are looked at all the same.
pub struct ViewFailed {
    pub error: String,
    pub text_losses: Vec<TextLoss>,
    pub text_note: Option<String>,
}

/// Draws `layout`'s current page at `dpi` without waiting for tiles
/// ([`rustgis_render::layout::render_preview`]), and works out what to say of it. With `pictures`,
/// the pictures it draws as a grey box too, which can decode them.
pub fn draw_view_page(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo, pictures: bool) -> Result<ViewPage, ViewFailed> {
    let (drawn, shadows) = rustgis_render::shadows_said(|| rustgis_render::layout::render_preview(layout, maps, dpi, info));
    // A drawing stopped (#3253) has a page nobody wants: its texts' figures aren't counted.
    if rustgis_render::cancel::requested() {
        return Err(ViewFailed { error: rustgis_data::DataError::Cancelled.to_string(), text_losses: Vec::new(), text_note: None });
    }
    // After drawing, which reads what a text's figures count in layers read in place.
    let text_losses = rustgis_render::layout::text_losses(layout, maps, dpi, info);
    let clipped: Vec<_> = text_losses.iter().map(|l| (l.id, l.name.clone())).collect();
    let text_note = rustgis_render::layout::clipped_text_notice(layout, &clipped);
    let (pixmap, pending) = match drawn {
        Ok(drawn) => drawn,
        Err(error) => return Err(ViewFailed { error, text_losses, text_note }),
    };
    let gaps = rustgis_render::layout::sections_not_drawn(layout, maps);
    let section_note = rustgis_render::layout::sections_notice(&gaps.into_iter().map(|g| (g, 1)).collect(), 1);
    let pictures = pictures.then(|| rustgis_render::layout::pictures_notices(&rustgis_render::layout::pictures_not_drawn(layout, maps)));
    // From what the drawing read, not read again.
    let profiles = rustgis_render::layout::profiles_notice(&pending.profiles.into_iter().map(|n| (n, 1)).collect(), 1);
    Ok(ViewPage {
        pixmap,
        frames: pending.frames || shadows.to_come(),
        legends: pending.legends,
        shadows,
        text_losses,
        text_note,
        section_note,
        pictures,
        profiles,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    /// A drawing stopped (#3253) ends as cancelled, counting no texts; the same page not stopped is drawn.
    #[test]
    fn a_stopped_drawing_is_cancelled() {
        let layout = Layout::new("Page", 100.0, 80.0);
        let flag = Arc::new(AtomicBool::new(false));
        let _frames = rustgis_render::cancel::install(flag.clone());
        assert!(draw_view_page(&layout, &mut [], 96.0, &PageInfo::default(), false).is_ok());
        flag.store(true, Ordering::Relaxed);
        let failed = draw_view_page(&layout, &mut [], 96.0, &PageInfo::default(), false).err().expect("stopped");
        assert_eq!(failed.error, rustgis_data::DataError::Cancelled.to_string());
        assert!(failed.text_losses.is_empty() && failed.text_note.is_none());
    }
}
