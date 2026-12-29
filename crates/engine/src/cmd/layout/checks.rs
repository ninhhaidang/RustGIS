//! What adding or changing a layout element says of it after reading its frame's layers: a legend's
//! fit, a frame's shape, a profile's gaps. Said by the command itself, except where the layout
//! view draws the page on a thread of its own: there they wait for that drawing, which reads the
//! same layers on its copy of the maps and can be stopped (#6128).

use rustgis_data::loss::{LossCode, Note};
use rustgis_map::Map;
use rustgis_map::layout::Layout;

use crate::Session;

/// Something said of one element once its layers are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementCheck {
    /// What a legend loses in its box, and what its headings name that it doesn't show.
    LegendFit,
    /// The latter alone.
    LegendHeadings,
    /// Why a frame isn't shaped by a layer's polygons, or what thinning their outline left out.
    FrameShape,
    /// Why a profile isn't drawn, or is read at fewer samples than its raster's cells.
    Profile,
}

/// The checks a command left to the drawing of the page. One whose page is hidden before its
/// drawing starts waits until that layout is shown again, as what the page itself says does.
#[derive(Default)]
pub(crate) struct ElementChecks {
    /// The layout ([`Layout::instance_id`]) whose page is drawn off the interface's thread.
    drawn_off_frame: Option<u64>,
    /// The layout, the element and what to say of it, in the order asked for.
    waiting: Vec<(u64, u32, ElementCheck)>,
}

/// What a check says, for the session it is of to say.
#[derive(Default)]
pub struct Said {
    notes: Vec<(Option<LossCode>, String)>,
}

impl Said {
    pub(in crate::cmd::layout) fn warn(&mut self, text: impl Into<String>) {
        self.notes.push((None, text.into()));
    }

    pub(in crate::cmd::layout) fn loss(&mut self, code: LossCode, text: String) {
        self.notes.push((Some(code), text));
    }

    /// A reader's or renderer's note, with the loss code it has, if any.
    pub(in crate::cmd::layout) fn note(&mut self, note: Note) {
        self.notes.push((note.loss, note.text));
    }
}

/// Reads the layers each check needs in `maps` and gives what to say. An element that is gone says
/// nothing.
pub fn check_elements(layout: &Layout, maps: &mut [Map], checks: &[(u32, ElementCheck)]) -> Said {
    let mut said = Said::default();
    // The profiles are said together: one notice of a kind with its count, not one each.
    let mut profiles = Vec::new();
    for &(id, check) in checks {
        match check {
            ElementCheck::LegendFit => super::legend::check_legend(layout, maps, id, true, &mut said),
            ElementCheck::LegendHeadings => super::legend::check_legend(layout, maps, id, false, &mut said),
            ElementCheck::FrameShape => super::frame::check_frame_shape(layout, maps, id, &mut said),
            ElementCheck::Profile => profiles.push(id),
        }
    }
    super::profile::check_profiles(layout, maps, &profiles, &mut said);
    said
}

/// Says `check` of element `id` of layout `li`: now, or with the page's next drawing when that is
/// off the interface's thread ([`Session::check_elements_with_page`]).
pub(in crate::cmd::layout) fn say(s: &mut Session, li: usize, id: u32, check: ElementCheck) {
    say_each(s, li, &[id], check);
}

/// [`say`] for each element of `ids`, their notices gathered.
pub(in crate::cmd::layout) fn say_each(s: &mut Session, li: usize, ids: &[u32], check: ElementCheck) {
    let Some(layout) = s.project.layouts.get(li) else { return };
    let of = layout.instance_id();
    if s.element_checks.drawn_off_frame == Some(of) && s.policy_caller_is_user() {
        s.element_checks.waiting.extend(ids.iter().map(|&id| (of, id, check)));
        s.element_checks.once_each();
        return;
    }
    // On this thread, which is the interface's for a command of the desktop's while it draws no
    // page off it: the notices are this command's answer, and no drawing is coming to give them.
    let checks: Vec<_> = ids.iter().map(|&id| (id, check)).collect();
    let layout = layout.clone();
    let said = s.on_page(&layout, |layout, maps| check_elements(layout, maps, &checks));
    s.say_element_checks(said);
}

impl ElementChecks {
    /// Keeps each check once, where it was last asked for; the whole of a legend covers its headings.
    fn once_each(&mut self) {
        let all = std::mem::take(&mut self.waiting);
        for (i, w) in all.iter().enumerate() {
            let covered = w.2 == ElementCheck::LegendHeadings && all.contains(&(w.0, w.1, ElementCheck::LegendFit));
            if !covered && !all.iter().skip(i + 1).any(|later| later == w) {
                self.waiting.push(*w);
            }
        }
    }
}

impl Session {
    /// From here on, what a command would say of an element of `layout` ([`Layout::instance_id`])
    /// after reading its layers waits for [`Session::take_element_checks`], which its page's
    /// drawing off the interface's thread calls; none, and each command says it itself. Gives what
    /// was set, to put back after a command. Only the user's own commands wait: one an Assistant, a
    /// plugin or another caller with a policy scope runs answers with its notices.
    pub fn check_elements_with_page(&mut self, layout: Option<u64>) -> Option<u64> {
        std::mem::replace(&mut self.element_checks.drawn_off_frame, layout)
    }

    /// The checks waiting for the drawing of `layout`, which are then its to say, or to give back
    /// ([`Session::keep_element_checks`]). Those of a layout no longer there are let go.
    pub fn take_element_checks(&mut self, layout: u64) -> Vec<(u32, ElementCheck)> {
        let layouts = &self.project.layouts;
        self.element_checks.waiting.retain(|(of, ..)| layouts.iter().any(|l| l.instance_id() == *of));
        let mut taken = Vec::new();
        self.element_checks.waiting.retain(|&(of, id, check)| {
            if of == layout {
                taken.push((id, check));
            }
            of != layout
        });
        taken
    }

    /// Puts back the checks of a drawing that was stopped, or was of an earlier revision, for the
    /// next one; before those asked for since.
    pub fn keep_element_checks(&mut self, layout: u64, checks: Vec<(u32, ElementCheck)>) {
        self.element_checks.waiting.splice(0..0, checks.into_iter().map(|(id, check)| (layout, id, check)));
        self.element_checks.once_each();
    }

    /// Says what checks found.
    pub fn say_element_checks(&mut self, said: Said) {
        for (code, text) in said.notes {
            match code {
                Some(code) => self.notify_loss(code, text.into()),
                None => self.warn(text),
            }
        }
    }
}
