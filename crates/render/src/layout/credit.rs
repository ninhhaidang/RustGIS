//! The map frames whose tile credits don't fit in them (#3474).

use super::*;

/// A map frame a page drew whose tile credits don't fit in it ([`cut_credits`]): its element's id
/// and name, and the name of the layout it is in (a report or a presentation draws several, whose
/// elements number from 1 each).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CutCredit {
    pub id: u32,
    pub name: String,
    /// Its layout's name.
    pub layout: Option<String>,
}

thread_local! {
    /// While [`cut_credits`] runs on this thread: the frames drawn whose credits were cut, each
    /// once.
    static CUT: std::cell::RefCell<Option<Vec<CutCredit>>> = const { std::cell::RefCell::new(None) };
}

/// Ends the list [`cut_credits`] opened when dropped, even by a panic.
struct CutList(bool);

impl Drop for CutList {
    fn drop(&mut self) {
        if self.0 {
            CUT.set(None);
        }
    }
}

/// `f`, and the map frames the pages it drew on this thread drew with their tile credits cut off
/// (the credit is wider than the frame, or than every row of its shape), each once, in the order
/// first drawn: what an export says of them. The credits are known only as the frame is drawn, so
/// this costs nothing besides the drawing. A call inside another lists nothing and leaves its
/// frames to the outer one.
pub fn cut_credits<T>(f: impl FnOnce() -> T) -> (T, Vec<CutCredit>) {
    let opened = CUT.with_borrow_mut(|c| {
        let none = c.is_none();
        if none {
            *c = Some(Vec::new());
        }
        none
    });
    let _list = CutList(opened);
    let out = f();
    let listed = if opened { CUT.with_borrow_mut(Option::take).unwrap_or_default() } else { Vec::new() };
    (out, listed)
}

/// Lists the frame `id` named `name` of the layout `layout` as drawn with its credits cut, while
/// [`cut_credits`] runs: once for each element of each layout.
pub(super) fn credit_cut(id: u32, name: &str, layout: &str) {
    CUT.with_borrow_mut(|c| {
        if let Some(listed) = c
            && !listed.iter().any(|l| l.id == id && l.layout.as_deref() == Some(layout))
        {
            listed.push(CutCredit { id, name: name.to_string(), layout: Some(layout.to_string()) });
        }
    });
}

/// A frame as a notice names it: by name and id, and by its layout when `with_layout`.
fn named(c: &CutCredit, with_layout: bool) -> String {
    let layout = c.layout.as_ref().filter(|_| with_layout).map(|l| format!(" in \"{}\"", notice_cut(l))).unwrap_or_default();
    format!("\"{}\" ({}){layout}", notice_cut(&c.name), c.id)
}

/// What to say of the frames [`cut_credits`] found: one notice, each frame by name and id (the
/// first ten, and how many more), with its layout when `with_layouts`, as a report or a
/// presentation says them: their layouts' elements number alike. `None` when there are none.
pub fn credit_notice(found: &[CutCredit], with_layouts: bool) -> Option<String> {
    match found {
        [] => None,
        [c] => Some(format!(
            "Map frame {}: its tile credits don't fit in it, so their ends are cut off; make it larger, or show fewer tile layers in it",
            named(c, with_layouts)
        )),
        _ => {
            let mut each = found.iter().take(10).map(|c| named(c, with_layouts)).collect::<Vec<_>>().join("; ");
            if found.len() > 10 {
                each.push_str(&format!("; and {} more", found.len() - 10));
            }
            Some(format!(
                "{} map frames don't hold their tile credits, so their ends are cut off: {each}; make them larger, or show fewer tile layers in them",
                found.len()
            ))
        }
    }
}
