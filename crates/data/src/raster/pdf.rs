//! PDF pages read as rasters (#2336), on the desktop: a page drawn as a picture by `hayro`, placed
//! where its GeoPDF viewport says (ISO 32000-2 § 12.10: a `/VP` entry whose `/Measure` is of
//! subtype `/GEO`), or else a scan with no coordinates, to place with Georeference.
//!
//! The whole page is drawn, its title and legend too, and the map frame's coordinates run across
//! it, as readers of GeoPDFs do.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hayro::hayro_interpret::font::FontQuery;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning};
use hayro::hayro_syntax::content::TypedIter;
use hayro::hayro_syntax::content::ops::TypedInstruction;
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjectIdentifier, Rect, Stream, String as PdfString};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::xref::XRef;
use hayro::hayro_syntax::{Pdf, PdfData};
use hayro::kurbo::{Affine, Point};
use hayro::vello_cpu::Pixmap;
use hayro::vello_cpu::color::palette::css::{TRANSPARENT, WHITE};
use hayro::vello_cpu::color::{AlphaColor, Srgb};
use hayro::{PixmapSettings, RenderCache, RenderSettings};
use rustgis_geom::Coord;

use super::{ColorHint, Crs, Raster, crs, grid, max_samples, unreferenced, wkt, world};
use crate::{DataError, Result};

/// The resolution a page is drawn at, in dots an inch, unless that wouldn't fit in memory.
pub const DPI: f64 = 150.0;
/// The longest side a page is drawn at, in pixels (the renderer's limit).
const MAX_SIDE: f64 = 65_535.0;
/// The largest PDF file read: it is held in memory whole while its page is drawn. The file's size
/// doesn't bound the memory drawing it takes: a small compressed stream or image can decode to far
/// more ([`read_bytes`]).
pub const MAX_BYTES: u64 = 1 << 30;
/// The most other pages a notice names.
const NAMED_PAGES: usize = 20;
/// The most PDF layers a page is read as: the others are drawn with what is in none.
const MAX_LAYERS: usize = 64;
/// The longest a PDF layer's name is, in characters, with the names it is nested in.
const MAX_NAME: usize = 200;

/// Reads page `page` of the PDF at `path` (its number, from 1; the first when `None`), placed by
/// its coordinates when `place` (else a scan, as `"as": "scan"` opens it).
pub fn read_file(path: &Path, page: Option<&str>, place: bool) -> Result<Raster> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    let mut r = read_bytes(name, file_bytes(path)?, page, place)?;
    r.source = Some(path.display().to_string());
    Ok(r)
}

/// Page `page` of the PDF at `path` as its PDF layers ([`read_layers`]), placed by its coordinates.
pub fn read_layers_file(path: &Path, page: Option<&str>) -> Result<PdfLayers> {
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    let mut all = read_layers(name, file_bytes(path)?.into(), page, true)?;
    for r in all.layers.iter_mut().map(|l| &mut l.raster).chain(all.picture.as_mut()) {
        r.source = Some(path.display().to_string());
    }
    Ok(all)
}

/// The PDF at `path`, read whole: a regular file no larger than [`MAX_BYTES`].
fn file_bytes(path: &Path) -> Result<Vec<u8>> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(DataError::Format(format!("{} is not a regular file", path.display())));
    }
    if meta.len() > MAX_BYTES {
        return Err(DataError::Format(format!("the PDF is larger than {} MB, too large to open", MAX_BYTES >> 20)));
    }
    Ok(crate::provenance::read(path)?)
}

/// Reads page `page` (its number, from 1; the first when `None`) of a PDF's contents, named
/// `name`. When `place`, a page with a GeoPDF viewport is placed by it; otherwise, or without
/// one, it is a scan. Other pages, other viewports, and a page drawn at less than [`DPI`] are said
/// in `lost`.
///
/// Reading the file and drawing the page are each one step that can't be stopped: Cancel is looked
/// at before, between and after them where the run asks for it ([`crate::progress`], as the read
/// queue's does). A download's page the app draws on a thread of its own is given up by the app
/// instead, before its turn, or dropped once drawn.
///
/// The memory and time drawing takes aren't bounded by the file's size, and can't be stopped: a
/// compressed stream can inflate to many times its size, an image can say it is far larger than
/// its data, and forms drawn within forms multiply the work. `hayro` gives no way to bound or stop
/// any of them (#2482: decoded-size and work limits need hayro support).
pub fn read_bytes(name: &str, bytes: Vec<u8>, page: Option<&str>, place: bool) -> Result<Raster> {
    read_limited(name, bytes.into(), page, place, max_samples())
}

/// Reads a PDF while sharing its original bytes with an embedded layer or download.
/// The decoder retains the same allocation for the duration of rendering, then releases it.
pub fn read_shared(name: &str, bytes: std::sync::Arc<Vec<u8>>, page: Option<&str>, place: bool) -> Result<Raster> {
    read_limited(name, bytes.into(), page, place, max_samples())
}

/// [`read_bytes`], drawing the page in at most `max` samples (the tests' small limit exercises the
/// reduction).
fn read_limited(name: &str, bytes: PdfData, page: Option<&str>, place: bool, max: usize) -> Result<Raster> {
    // A layer of the page, saved as "<page>#<its PDF layer>".
    if let Some((page, layer)) = page.and_then(|p| p.split_once(LAYER_MARK)) {
        let mut all = layers_limited(name, bytes, Some(page), place, max, Some(layer))?;
        let mut one = all.layers.pop().ok_or_else(|| DataError::Format(format!("no PDF layer '{layer}' on page {page}")))?;
        one.raster.lost = all.lost;
        return Ok(one.raster);
    }
    let (pdf, number, count) = open(bytes, page)?;
    picture(&pdf, name, (number, count), place, max)
}

/// Page `number` of the `count` of `pdf` drawn as one picture named `name` (with its number when
/// there are others), placed by its coordinates when `place`.
fn picture(pdf: &Pdf, name: &str, (number, count): (usize, usize), place: bool, max: usize) -> Result<Raster> {
    let page = pdf.pages().get(number - 1).ok_or_else(|| DataError::Format(format!("no page {number}")))?;
    let title = if count > 1 { format!("{name} page {number}") } else { name.to_string() };
    crate::progress::check()?;
    let (mut r, scale) = draw(page, &title, max)?;
    crate::progress::check()?;
    r.lost.extend(more_pages(number, count));
    Ok(if place { place_by_viewport(r, page, scale, max) } else { r })
}

/// That a PDF of `count` pages has others than page `number`, when it has.
fn more_pages(number: usize, count: usize) -> Option<String> {
    // Only the pages named are written out, however many the file has.
    let others = count.checked_sub(1).filter(|o| *o > 0)?;
    let shown: Vec<String> = (1..=count).filter(|n| *n != number).take(NAMED_PAGES).map(|n| n.to_string()).collect();
    let more = others.saturating_sub(NAMED_PAGES);
    let tail = if more > 0 { format!(", and {more} more") } else { String::new() };
    Some(format!("it has {others} more pages ({}{tail}): add one with \"layer\"", shown.join(", ")))
}

/// The PDF in `bytes`, the number of its page `page` (from 1; the first when `None`), and how
/// many pages it has.
fn open(bytes: PdfData, page: Option<&str>) -> Result<(Pdf, usize, usize)> {
    if bytes.as_ref().len() as u64 > MAX_BYTES {
        return Err(DataError::Format(format!("the PDF is larger than {} MB, too large to open", MAX_BYTES >> 20)));
    }
    crate::progress::check()?;
    let pdf = Pdf::new(bytes).map_err(|e| {
        DataError::Format(match e {
            hayro::hayro_syntax::LoadPdfError::Decryption(_) => "the PDF is encrypted, and isn't read".to_string(),
            hayro::hayro_syntax::LoadPdfError::Invalid => "not a PDF RustGIS can read".to_string(),
        })
    })?;
    let count = pdf.pages().len();
    if count == 0 {
        return Err(DataError::Format("the PDF has no pages".into()));
    }
    let number = match page.map(str::trim).filter(|p| !p.is_empty()) {
        None => 1,
        Some(p) => p
            .strip_prefix("page ")
            .unwrap_or(p)
            .trim()
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=count).contains(n))
            .ok_or_else(|| DataError::Format(format!("no page '{p}': give a number from 1 to {count}")))?,
    };
    Ok((pdf, number, count))
}

pub use super::{PDF_LAYER_MARK as LAYER_MARK, PDF_OUTSIDE as OUTSIDE, PdfLayer, PdfLayers};

/// Page `page` of a PDF as one layer for each of its PDF layers, and one for what is in none
/// ([`OUTSIDE`], left out when empty): none when it has no PDF layers, to read as a picture.
/// They share the memory one page is drawn in.
/// When it has none, or none can be drawn, the page comes as one picture named `name`, drawn
/// from the same read of the file ([`PdfLayers::picture`]).
pub fn read_layers(name: &str, bytes: std::sync::Arc<Vec<u8>>, page: Option<&str>, place: bool) -> Result<PdfLayers> {
    read_layers_limited(name, bytes.into(), page, place, max_samples())
}

/// [`read_layers`] in at most `max` samples.
fn read_layers_limited(name: &str, bytes: PdfData, page: Option<&str>, place: bool, max: usize) -> Result<PdfLayers> {
    layers_limited(name, bytes, page, place, max, None)
}

/// A PDF layer: its group, its name, and whether it is on when the PDF opens.
struct Group {
    id: ObjectIdentifier,
    name: String,
    on: bool,
    /// The groups it is nested in, in `/Order`, the outermost first: drawn on with it, as content
    /// nested in theirs shows only when they are on.
    ancestors: Vec<ObjectIdentifier>,
    /// Those of `ancestors` on as the PDF opens.
    on_ancestors: Vec<ObjectIdentifier>,
}

/// A group listed in [`groups`]: its id, the labels it is listed under ("Mapa / "), and its
/// ancestors. Only the first [`MAX_LAYERS`] are named (a parent's name is read for its
/// children's, wherever it is).
type Listed = (ObjectIdentifier, String, Vec<ObjectIdentifier>);

/// The PDF's layers, in the order a reader lists them (the top first), with their names (empty
/// past the first [`MAX_LAYERS`], which are never named); how many of the names are cut; and how
/// many characters of their names and labels couldn't be read.
fn groups(pdf: &Pdf) -> (Vec<Group>, usize, usize) {
    groups_named(pdf, text_string)
}

/// A PDF text string as text, and how many characters of it couldn't be read.
type Decode = fn(&[u8]) -> (String, usize);

/// [`groups`], their names and labels read by `decode`.
fn groups_named(pdf: &Pdf, decode: Decode) -> (Vec<Group>, usize, usize) {
    let xref = pdf.xref();
    let Some(props) = xref.get::<Dict>(xref.root_id()).and_then(|c| c.get::<Dict>(b"OCProperties".as_slice())) else {
        return (Vec::new(), 0, 0);
    };
    let refs = |d: &Dict, key: &[u8]| -> Vec<ObjectIdentifier> {
        d.get::<Array>(key).map(|a| a.raw_iter().filter_map(|i| i.as_obj_ref()).map(Into::into).collect()).unwrap_or_default()
    };
    let all = refs(&props, b"OCGs");
    let d = props.get::<Dict>(b"D");
    // As hayro draws them: all on, or all off with /BaseState /OFF, then /ON and /OFF.
    let base = d.as_ref().and_then(|d| d.get::<Name>(b"BaseState".as_slice())).is_none_or(|n| n.as_str() != "OFF");
    let set = |d: &Dict, key: &[u8]| -> HashSet<ObjectIdentifier> { refs(d, key).into_iter().collect() };
    let (on, off) = d.as_ref().map(|d| (set(d, b"ON"), set(d, b"OFF"))).unwrap_or_default();
    let (member, mut seen): (HashSet<_>, HashSet<_>) = (all.iter().copied().collect(), HashSet::new());
    // The characters that couldn't be read of the labels `walk` meets, and of the names given
    // (each group's once, and only the first MAX_LAYERS are named, with their ancestors' names).
    let (mut unreadable, mut counted) = (0usize, HashSet::new());
    let mut listed = Vec::new();
    if let Some(order) = d.as_ref().and_then(|d| d.get::<Array>(b"Order".as_slice())) {
        walk(&order, xref, &member, ("", &[]), (&mut listed, &mut seen, &mut unreadable), (decode, 0));
    }
    listed.extend(all.into_iter().filter(|id| seen.insert(*id)).map(|id| (id, String::new(), Vec::new())));
    // Only the first MAX_LAYERS are named; the others are layers of none, only counted.
    // A name a group shares with one before it is numbered, so each layer opens again as itself.
    // Each name's count goes on from its last number, so a run of one name is numbered in linear time.
    let (mut groups, mut taken, mut next, mut cut) = (Vec::with_capacity(listed.len()), HashSet::new(), HashMap::new(), 0);
    for (i, (id, prefix, ancestors)) in listed.into_iter().enumerate() {
        let mut name = String::new();
        if i < MAX_LAYERS {
            let (first, was_cut, bad) = full_name(xref, &prefix, id, decode);
            cut += usize::from(was_cut);
            // An ancestor's name is part of this one, even when the ancestor is past the cap.
            for a in ancestors.iter().copied().filter(|a| counted.insert(*a)) {
                unreadable = unreadable.saturating_add(group_name(xref, a, decode).2);
            }
            if counted.insert(id) {
                unreadable = unreadable.saturating_add(bad);
            }
            let mut n = next.get(&first).copied().unwrap_or(1);
            name.clone_from(&first);
            while !taken.insert(name.clone()) {
                n += 1;
                name = format!("{first} ({n})");
            }
            next.insert(first, n);
        }
        groups.push(Group { id, name, on: false, ancestors, on_ancestors: Vec::new() });
    }
    let own = |id: &ObjectIdentifier| !off.contains(id) && (base || on.contains(id));
    for g in &mut groups {
        (g.on, g.on_ancestors) = (own(&g.id), g.ancestors.iter().copied().filter(own).collect());
    }
    (groups, cut, unreadable)
}

/// A group's `/Name`, or "Unnamed" when it has none or an empty one (whose subdataset would be
/// [`OUTSIDE`]'s), and how many characters of it couldn't be read.
fn group_name(xref: &XRef, id: ObjectIdentifier, decode: Decode) -> (String, bool, usize) {
    let name = xref.get::<Dict>(id).and_then(|g| g.get::<PdfString>(b"Name".as_slice())).map(|n| decode(n.as_bytes()));
    let bad = name.as_ref().map_or(0, |(_, bad)| *bad);
    let (name, cut) = name.map(|(n, _)| n).filter(|n| !n.is_empty()).map_or_else(|| ("Unnamed".into(), false), |n| clip(&n));
    (name, cut, bad)
}

/// A group's name after the labels it is listed under, cut as [`clip`] cuts it, and how many
/// characters of its own name couldn't be read.
fn full_name(xref: &XRef, prefix: &str, id: ObjectIdentifier, decode: Decode) -> (String, bool, usize) {
    let (name, _, bad) = group_name(xref, id, decode);
    let (name, cut) = clip(&format!("{prefix}{name}"));
    (name, cut, bad)
}

/// `name` cut to [`MAX_NAME`] characters, with "…" where it is cut, so names nested under long
/// labels stay short however deep they are.
/// Whether it was cut is given too: a cut label or name always makes the full name it is in too
/// long, so the full name's cut tells it.
fn clip(name: &str) -> (String, bool) {
    match name.char_indices().nth(MAX_NAME) {
        Some((at, _)) => (format!("{}\u{2026}", name.get(..at).unwrap_or_default()), true),
        None => (name.to_string(), false),
    }
}

/// The groups of `all` an `/Order` array lists, after `prefix` ("Mapa / ") and nested in
/// `ancestors`: a group followed by an array has its children there, listed before it (they lie
/// over it, as content nested in its own is drawn after it begins), and an array whose first
/// entry is text is a collection of its own, labelled by it. The characters of those labels that
/// couldn't be read are added to `unreadable` (the groups' own names are counted by [`groups`]).
fn walk(
    order: &Array,
    xref: &XRef,
    all: &HashSet<ObjectIdentifier>,
    (prefix, ancestors): (&str, &[ObjectIdentifier]),
    (listed, seen, unreadable): (&mut Vec<Listed>, &mut HashSet<ObjectIdentifier>, &mut usize),
    (decode, depth): (Decode, usize),
) {
    if depth > 32 {
        return;
    }
    // The last group listed: its id, and where it is in `listed`.
    let (mut prefix, mut parent): (String, Option<(ObjectIdentifier, usize)>) = (prefix.to_string(), None);
    for (i, item) in order.raw_iter().enumerate() {
        match item {
            MaybeRef::Ref(r) => {
                let id = r.into();
                if all.contains(&id) && seen.insert(id) {
                    parent = Some((id, listed.len()));
                    listed.push((id, prefix.clone(), ancestors.to_vec()));
                }
            }
            MaybeRef::NotRef(o) => {
                if let Some(a) = o.clone().into_array() {
                    let labelled =
                        a.raw_iter().next().is_some_and(|i| matches!(i, MaybeRef::NotRef(o) if o.clone().into_string().is_some()));
                    match parent.as_mut().filter(|_| !labelled) {
                        Some((id, at)) => {
                            let under = format!("{} / ", full_name(xref, &prefix, *id, decode).0);
                            let nested: Vec<ObjectIdentifier> = ancestors.iter().copied().chain([*id]).collect();
                            let mut children = Vec::new();
                            walk(&a, xref, all, (&under, &nested), (&mut children, &mut *seen, &mut *unreadable), (decode, depth + 1));
                            let n = children.len();
                            listed.splice(*at..*at, children);
                            *at += n;
                        }
                        None => {
                            walk(&a, xref, all, (&prefix, ancestors), (&mut *listed, &mut *seen, &mut *unreadable), (decode, depth + 1))
                        }
                    }
                } else if let Some(label) = o.into_string().filter(|_| i == 0) {
                    let (label, bad) = decode(label.as_bytes());
                    *unreadable = unreadable.saturating_add(bad);
                    prefix = format!("{} / ", clip(&format!("{prefix}{}", clip(&label).0)).0);
                }
            }
        }
    }
}

/// A PDF text string as RustGIS 0.9.0 read a layer's name, so that the layers it saved open
/// again: UTF-16 (big-endian) or UTF-8 after its byte order mark, else PDFDocEncoding, where 0x9F
/// is U+FFFD and the other bytes it defines no character for are read as Latin-1. Nothing is
/// counted.
fn text_as_in_0_9(b: &[u8]) -> (String, usize) {
    if let Some(utf16) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units = utf16.chunks(2).map(|c| u16::from_be_bytes([c.first().copied().unwrap_or(0), c.get(1).copied().unwrap_or(0)]));
        return (char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect(), 0);
    }
    if let Some(utf8) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return (String::from_utf8_lossy(utf8).into_owned(), 0);
    }
    (
        b.iter()
            .map(|&c| {
                if (0x18..=0x1F).contains(&c) || (0x80..=0xA0).contains(&c) {
                    pdf_doc_char(c).unwrap_or(char::REPLACEMENT_CHARACTER)
                } else {
                    char::from(c)
                }
            })
            .collect(),
        0,
    )
}

/// [`read_layers`], or with `only` the layer of that name alone ("" for [`OUTSIDE`]), drawn as
/// when all are, and kept when empty.
fn layers_limited(name: &str, bytes: PdfData, page: Option<&str>, place: bool, max: usize, only: Option<&str>) -> Result<PdfLayers> {
    let (pdf, number, count) = open(bytes, page)?;
    let (mut groups, cut, unreadable) = groups(&pdf);
    let mut out = PdfLayers::default();
    // No layers to read: the page as one picture, from this read of the file.
    if groups.is_empty() && only.is_none() {
        out.picture = Some(picture(&pdf, name, (number, count), place, max)?);
        return Ok(out);
    }
    out.lost.extend(more_pages(number, count));
    // Opening the content in no layer uses no layer's name.
    match (unreadable, only) {
        (0, _) | (_, Some("")) => {}
        (n, _) => out.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedEncoding,
            format!("{} of its PDF layer names couldn't be read: replaced or left out", characters(n)),
        )),
    }
    if cut > 0 {
        out.lost.push(format!("{cut} PDF layer names are cut to {MAX_NAME} characters"));
    }
    // Past the first MAX_LAYERS, groups are left to the content in none, as the PDF opens them.
    let ids: Vec<ObjectIdentifier> = groups.iter().map(|g| g.id).collect();
    let rest: Vec<ObjectIdentifier> = groups.iter().skip(MAX_LAYERS).filter(|g| g.on).map(|g| g.id).collect();
    if groups.len() > MAX_LAYERS {
        let other = groups.len() - MAX_LAYERS;
        out.lost.push(format!(
            "it has {} PDF layers: the first {MAX_LAYERS} are layers of their own, the other {other} are left to '{OUTSIDE}' (where the PDF shows them)",
            groups.len()
        ));
        groups.truncate(MAX_LAYERS);
    }
    if groups.is_empty() && only.is_none_or(|o| !o.is_empty()) {
        return match only {
            Some(o) => Err(DataError::Format(format!("no PDF layer '{o}' on page {number}"))),
            None => Ok(out),
        };
    }
    let picked: Vec<&Group> = match only {
        Some("") => Vec::new(),
        Some(o) => {
            // A layer saved by RustGIS 0.9.0, which read some names otherwise, by the name it gave:
            // the name as read now first, the name as 0.9.0 read it only when no layer has it now.
            // When 0.9.0 gave it to another layer, which one a project saved by 0.9.0 meant can't
            // be told: it opens as named now, and the other is said.
            let now = groups.iter().find(|g| g.name == o);
            let (old, _, _) = groups_named(&pdf, text_as_in_0_9);
            let then = old.into_iter().find(|g| g.name == o).and_then(|g| groups.iter().find(|n| n.id == g.id));
            if let (Some(a), Some(b)) = (now, then)
                && a.id != b.id
            {
                out.lost.push(format!(
                    "PDF layer '{}' is opened as its name reads now; '{}', which RustGIS 0.9.0 read as '{}', may be the one a project saved by 0.9.0 meant",
                    crate::loss::shown(&a.name),
                    crate::loss::shown(&b.name),
                    crate::loss::shown(o)
                ));
            }
            vec![now.or(then).ok_or_else(|| DataError::Format(format!("no PDF layer '{o}' on page {number}")))?]
        }
        None => groups.iter().collect(),
    };
    let Some(page) = pdf.pages().get(number - 1) else { return Err(DataError::Format(format!("no page {number}"))) };
    // Every layer's four bands, and the content in none's, share what one page is drawn in, and
    // each is turned north up (a map turned on the page) within its share.
    let (scale, note) = scale_for(page, max, 4.0 * (groups.len() + 1) as f64)?;
    let share = max / (groups.len() + 1);
    out.lost.extend(note);
    let catalog = pdf.xref().get::<Dict>(pdf.xref().root_id());
    let pages = catalog.and_then(|c| c.get_ref(b"Pages".as_slice())).ok_or_else(|| DataError::Format("the PDF has no page tree".into()))?;
    // The page drawn with only `on` of its layers on, from a copy of the file whose catalog an
    // update at its end rewrites (hayro draws by the catalog's default configuration). The one copy
    // is ours again once the drawing before is dropped; copied again only if it isn't.
    let mut copy = Arc::new(Vec::new());
    let mut draw_with = |on: &[ObjectIdentifier], warned: &Warned| -> Result<Pixmap> {
        crate::progress::check()?;
        let on: Vec<ObjectIdentifier> = on.iter().chain(&rest).copied().collect();
        with_only(std::sync::Arc::make_mut(&mut copy), pdf.data().as_ref(), pdf.xref().root_id(), pages.into(), &ids, &on)
            .map_err(DataError::Format)?;
        let read = Pdf::new(PdfData::from(copy.clone())).ok();
        let drawn =
            read.as_ref().filter(|c| only_on(c)).and_then(|c| c.pages().get(number - 1).map(|p| render(p, scale, TRANSPARENT, warned)));
        drawn.ok_or_else(|| DataError::Format("its PDF layers can't be drawn one by one".into()))
    };
    // A layer kept when it has something, or when asked for by name; else its name kept in `empty`.
    let mut empty = Vec::new();
    let mut add = |out: &mut PdfLayers, key: &str, visible: bool, (r, any): (Raster, bool)| {
        if any || only.is_some() {
            let (name, raster) = (r.name.clone(), if place { place_by_viewport(r, page, scale, share) } else { r });
            out.layers.push(PdfLayer { name, visible, subdataset: format!("{number}{LAYER_MARK}{key}"), raster });
        } else if !key.is_empty() {
            empty.push(format!("'{}'", crate::loss::shown(key)));
        }
    };
    // What `hayro` warns of: each layer's drawing has what the drawing under it has too (that of
    // no group on, or of the groups it is nested in), so only what it warns of beyond that one's
    // is its own.
    let none_warned = Warned::default();
    let none = draw_with(&[], &none_warned)?;
    let (none_counts, mut asked) = (none_warned.counts(), none_warned.asked());
    let mut counts = none_counts;
    // A nested group is drawn with the groups it is in on, and kept where it changes their drawing.
    // Theirs is kept while the next group (a sibling, listed next to it) is in the same ones: one
    // drawing of them at a time, drawn once for each run of siblings; and so is the drawing of
    // those of them on as the PDF opens, for the check below. With the one of no group on and the
    // group's, and the page as the PDF opens it (for the check below, when all are read), at most
    // five drawings of the page are held at once.
    let mut under: Option<(Vec<ObjectIdentifier>, Pixmap, [usize; 4])> = None;
    let mut on_under: Option<(Vec<ObjectIdentifier>, Pixmap)> = None;
    // The layers shown, stacked over the content in none, against the page as the PDF opens it:
    // content shown only when several groups are on (an OCMD's `/AllOn`) is in no layer, and a
    // layer drawn with a group it is in on can show content of it the PDF hides (one flag a layer).
    // Where a layer shown changes the page, and each one's pixels the page as it opens hides.
    let opened = only.is_none().then(|| render(page, scale, TRANSPARENT, &Warned::default()));
    let (opened_px, none_px) =
        (opened.as_ref().map(|o| o.data_as_u8_slice().as_chunks::<4>().0), none.data_as_u8_slice().as_chunks::<4>().0);
    let hides = |i: usize| opened_px.is_some_and(|o| o.get(i) == none_px.get(i));
    let (mut shown, mut showing): (Vec<bool>, Vec<String>) = (Vec::new(), Vec::new());
    // Each layer drawn is counted, for the progress, and Cancel is looked at after each.
    if !picked.is_empty() {
        crate::progress::begin(picked.len());
    }
    for g in picked {
        if !g.ancestors.is_empty() && under.as_ref().is_none_or(|(chain, _, _)| *chain != g.ancestors) {
            let warned = Warned::default();
            let drawn = draw_with(&g.ancestors, &warned)?;
            under = Some((g.ancestors.clone(), drawn, warned.counts()));
        }
        let (base, below) = under
            .as_ref()
            .filter(|(chain, _, _)| !g.ancestors.is_empty() && *chain == g.ancestors)
            .map_or((&none, none_counts), |(_, b, c)| (b, *c));
        let on: Vec<ObjectIdentifier> = g.ancestors.iter().copied().chain([g.id]).collect();
        let warned = Warned::default();
        let layer = rgba(&draw_with(&on, &warned)?, Some(base), &g.name)?;
        for ((total, n), b) in counts.iter_mut().zip(warned.counts()).zip(below) {
            *total = total.saturating_add(n.saturating_sub(b));
        }
        asked |= warned.asked();
        // Shown as a reader shows it: when on, and the groups it is listed under are too, or it
        // changes the page drawn with those of them that are on (`/Order` only lists; what hides
        // content is the group whose content it is drawn in).
        let visible = g.on
            && (g.on_ancestors.len() == g.ancestors.len() || {
                if !g.on_ancestors.is_empty() && on_under.as_ref().is_none_or(|(chain, _)| *chain != g.on_ancestors) {
                    on_under = Some((g.on_ancestors.clone(), draw_with(&g.on_ancestors, &Warned::default())?));
                }
                let without =
                    on_under.as_ref().filter(|(chain, _)| !g.on_ancestors.is_empty() && *chain == g.on_ancestors).map_or(&none, |(_, b)| b);
                let with: Vec<ObjectIdentifier> = g.on_ancestors.iter().copied().chain([g.id]).collect();
                draw_with(&with, &Warned::default())?.data_as_u8_slice() != without.data_as_u8_slice()
            });
        if visible && opened.is_some() {
            let alpha = layer.0.bands.get(3).map(|b| b.data.as_slice()).unwrap_or_default();
            shown.resize(alpha.len(), false);
            let mut hidden = false;
            for (i, (s, _)) in shown.iter_mut().zip(alpha).enumerate().filter(|(_, (_, a))| **a > 0.0) {
                *s = true;
                hidden |= hides(i);
            }
            if hidden {
                showing.push(format!("'{}'", g.name));
            }
        }
        add(&mut out, &g.name, visible, layer);
        crate::progress::step(1)?;
    }
    // Cancel while the last was drawn: nothing is given back.
    crate::progress::check()?;
    drop((draw_with, under, on_under));
    drop(copy);
    if let Some(opened) = opened_px {
        // Pixels in no layer shown, and pixels a layer shown has that the page hides.
        let (mut missing, mut hidden) = (0, 0);
        for (i, (o, n)) in opened.iter().zip(none_px).enumerate() {
            let layered = shown.get(i).copied().unwrap_or(false);
            missing += usize::from(o != n && !layered);
            hidden += usize::from(o == n && layered);
        }
        let pct = |n: usize| match 100.0 * n as f64 / opened.len().max(1) as f64 {
            p if p < 0.1 => "less than 0.1%".to_string(),
            p => format!("{p:.1}%"),
        };
        if missing > 0 {
            let missing_pct = pct(missing);
            out.lost.push(format!(
                "{missing_pct} of the page as the PDF opens is in none of its PDF layers shown (such as content shown only when several are on)"
            ));
        }
        let on = pct(hidden);
        let why = "(for example, in a group that is off, where the layer has content outside it too)";
        if let [one] = showing.as_slice() {
            out.lost.push(format!("its PDF layer {one} shows content the PDF hides as it opens, on {on} of the page {why}"));
        } else if showing.len() > 1 {
            let more = showing.len().saturating_sub(NAMED_PAGES);
            let tail = if more > 0 { format!(", and {more} more") } else { String::new() };
            let named = showing.iter().take(NAMED_PAGES).cloned().collect::<Vec<_>>().join(", ");
            out.lost.push(format!(
                "{} of its PDF layers show content the PDF hides as it opens: {named}{tail}, on {on} of the page {why}",
                showing.len()
            ));
        }
    }
    if only.is_none_or(str::is_empty) {
        add(&mut out, "", true, rgba(&none, None, OUTSIDE)?);
    }
    // Nothing drawn at all (a copy that can't be decrypted, or a blank page): the page as one
    // picture, which says its other pages itself; what was said of its layers is kept.
    if out.layers.is_empty() && only.is_none() {
        if let Some(pages) = more_pages(number, count) {
            out.lost.retain(|n| n.as_str() != pages);
        }
        out.lost.push("its PDF layers couldn't be drawn, or draw nothing on this page; the page is read as one picture");
        out.picture = Some(picture(&pdf, name, (number, count), place, max)?);
    } else if let [one] = empty.as_slice() {
        out.lost.push(format!("its PDF layer {one} has nothing on this page: left out"));
    } else if empty.len() > 1 {
        let more = empty.len().saturating_sub(NAMED_PAGES);
        let tail = if more > 0 { format!(", and {more} more") } else { String::new() };
        let shown = empty.iter().take(NAMED_PAGES).cloned().collect::<Vec<_>>().join(", ");
        out.lost.push(format!("{} of its PDF layers have nothing on this page, left out: {shown}{tail}", empty.len()));
    }
    // A page read as one picture says these itself.
    if !out.layers.is_empty() || only.is_some() {
        say_unread(page, counts, asked, &mut out.lost)?;
    }
    // Where the page is placed is said once, for all its layers: each was placed alike, so the
    // first's notes are kept and the others' cleared.
    let mut said = None;
    for l in &mut out.layers {
        let notes = std::mem::take(&mut l.raster.lost);
        said.get_or_insert(notes);
    }
    out.lost.extend(said.into_iter().flatten());
    Ok(out)
}

/// `out` made `bytes`, a PDF whose catalog is `root`, with an update at its end giving it a
/// catalog of only its page tree `pages` and its PDF layers `all`, all off but those `on`; why not
/// when what follows its last `startxref` isn't a number (the update's `/Prev` is only ever one),
/// or a copy doesn't fit in memory. `out` is empty, or such a copy of `bytes` made before: then
/// only its update is written again, the file not copied again for each drawing.
fn with_only(
    out: &mut Vec<u8>,
    bytes: &[u8],
    root: ObjectIdentifier,
    pages: ObjectIdentifier,
    all: &[ObjectIdentifier],
    on: &[ObjectIdentifier],
) -> std::result::Result<(), String> {
    let r = |id: &ObjectIdentifier| format!("{} {} R", id.obj_number, id.gen_number);
    let cant = || "its PDF layers can't be drawn one by one".to_string();
    let prev = match bytes.windows(9).rposition(|w| w == b"startxref") {
        Some(at) => {
            let tail = String::from_utf8_lossy(bytes.get(at + 9..bytes.len().min(at + 40)).unwrap_or_default()).into_owned();
            Some(tail.split_whitespace().next().ok_or_else(cant)?.parse::<u64>().map_err(|_| cant())?)
        }
        None => None,
    };
    if out.is_empty() {
        // Room for the longest update too (every layer named twice), so the copy stays where it is.
        out.try_reserve_exact(bytes.len() + 256 + 48 * all.len()).map_err(|_| {
            format!("its PDF layers can't be drawn one by one: a copy of its {} MB doesn't fit in memory", bytes.len() >> 20)
        })?;
        out.extend_from_slice(bytes);
    } else {
        out.truncate(bytes.len());
    }
    out.push(b'\n');
    let at = out.len();
    let all: Vec<String> = all.iter().map(r).collect();
    out.extend(
        format!(
            "{} {} obj\n<< /Type /Catalog /Pages {} /OCProperties << /OCGs [{}] /D << /BaseState /OFF /ON [{}] /RustGISOnly true >> >> >>\nendobj\n",
            root.obj_number,
            root.gen_number,
            r(&pages),
            all.join(" "),
            on.iter().map(r).collect::<Vec<_>>().join(" ")
        )
        .bytes(),
    );
    let xref = out.len();
    let entry = format!("{at:010} {:05} n \n", root.gen_number);
    let prev = prev.map(|p| format!(" /Prev {p}")).unwrap_or_default();
    let size = root.obj_number + 1;
    out.extend(
        format!("xref\n{} 1\n{entry}trailer\n<< /Size {size} /Root {}{prev} >>\nstartxref\n{xref}\n%%EOF\n", root.obj_number, r(&root))
            .bytes(),
    );
    Ok(())
}

/// Whether hayro reads the catalog [`with_only`] wrote (not one a broken file's repair found).
fn only_on(pdf: &Pdf) -> bool {
    let xref = pdf.xref();
    let d = xref
        .get::<Dict>(xref.root_id())
        .and_then(|c| c.get::<Dict>(b"OCProperties".as_slice()))
        .and_then(|p| p.get::<Dict>(b"D".as_slice()));
    d.is_some_and(|d| d.contains_key(b"RustGISOnly".as_slice()))
}

/// A drawing on a transparent background as red, green, blue and alpha bands, named `name`,
/// transparent where it is as `under` (drawn with no layer on) is, and whether anything is left.
fn rgba(drawn: &Pixmap, under: Option<&Pixmap>, name: &str) -> Result<(Raster, bool)> {
    let (w, h) = (u32::from(drawn.width()), u32::from(drawn.height()));
    let mut bands: Vec<Vec<f32>> = (0..4).map(|_| grid(w as usize, h as usize)).collect::<Result<_>>()?;
    let under = under.map(|u| u.data_as_u8_slice().as_chunks::<4>().0);
    let mut any = false;
    for (i, px) in drawn.data_as_u8_slice().as_chunks::<4>().0.iter().take(w as usize * h as usize).enumerate() {
        let keep = px[3] > 0 && under.is_none_or(|u| u.get(i) != Some(px));
        any |= keep;
        // Premultiplied colours, divided by their alpha.
        let a = u32::from(px[3]);
        let colour = |c: u8| ((u32::from(c) * 255 + a / 2) / a.max(1)).min(255) as f32;
        let v = if keep { [colour(px[0]), colour(px[1]), colour(px[2]), f32::from(px[3])] } else { [0.0; 4] };
        for (band, v) in bands.iter_mut().zip(v) {
            band.push(v);
        }
    }
    let mut r = Raster::new(name, w, h, bands, unreferenced(w, h), Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "UInt8")?;
    r.georeferenced = false;
    Ok((r, any))
}

/// The page drawn on white, as red, green and blue bands, and the pixels a point spans
/// ([`scale_for`]'s, three samples a pixel).
fn draw(page: &Page<'_>, name: &str, max: usize) -> Result<(Raster, f64)> {
    let (scale, note) = scale_for(page, max, 3.0)?;
    let warned = Warned::default();
    let pixmap = render(page, scale, WHITE, &warned);
    let (pw, ph) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
    // On an opaque background every pixel is opaque, so its premultiplied colour is its colour:
    // red, green and blue, the alpha left out.
    let n = pw as usize * ph as usize;
    let mut bands: Vec<Vec<f32>> = (0..3).map(|_| grid(pw as usize, ph as usize)).collect::<Result<_>>()?;
    for px in pixmap.data_as_u8_slice().as_chunks::<4>().0.iter().take(n) {
        for (band, v) in bands.iter_mut().zip(px) {
            band.push(f32::from(*v));
        }
    }
    drop(pixmap);
    let mut r = Raster::new(name, pw, ph, bands, unreferenced(pw, ph), Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8")?;
    r.georeferenced = false;
    r.lost.extend(note);
    say_unread(page, warned.counts(), warned.asked(), &mut r.lost)?;
    Ok((r, scale))
}

/// Says in `lost` what `hayro` warned of while drawing `page`, `counts` times of each kind
/// ([`Warned`]), and, when it `asked` for a font it carries, which fonts are drawn in a stand-in.
fn say_unread(page: &Page<'_>, counts: [usize; 4], asked: bool, lost: &mut crate::loss::Notes) -> Result<()> {
    // `hayro` warns each time it meets one, not which one it is: an image (or its soft mask, which
    // it can't be told from) each time it is drawn, a font each time it is chosen (`Tf`), whether
    // or not text is then shown in it. The counts are of times, not of images or fonts. The last
    // is for a kind of warning a later `hayro` may add.
    use crate::loss::{LossCode, Note};
    let warnings = [
        (LossCode::DroppedPdfAppearance, "an image or its mask can't be decoded: the image is left blank, or drawn without its mask"),
        (LossCode::ApproximatedPdfFont, "a font that can't be read is chosen: its text may be drawn in a stand-in font, or not drawn"),
        (LossCode::DroppedPdfAppearance, "an annotation whose appearance can't be found is left out"),
        (LossCode::DroppedPdfAppearance, "something on the page can't be drawn and is left out"),
    ];
    for (count, (code, what)) in counts.into_iter().zip(warnings) {
        match count {
            0 => {}
            1 => lost.push(Note::loss(code, format!("{what} (once)"))),
            n => lost.push(Note::loss(code, format!("{what} ({n} times)"))),
        }
    }
    // Only when `hayro` asked for a font it carries is the page looked through for which fonts are
    // stand-ins. A search that stopped before naming one, or that met a Type 3 font whose glyphs it
    // doesn't read, says one may be; one that looked at everything else and named none found only
    // standard fonts.
    if asked {
        let found = substituted_fonts(page, FONT_SEARCH_BYTES, FONT_SEARCH_WORK)?;
        let shown: Vec<&str> = found.names.iter().take(MISSING_FONTS_NAMED).map(String::as_str).collect();
        let left = found.keys.len().saturating_sub(shown.len());
        let tail = match (found.stopped, left) {
            (false, 0) => String::new(),
            (false, n) => format!(", and {n} more"),
            (true, 0) => ", and perhaps others".to_string(),
            (true, n) => format!(", and {n} more (perhaps others)"),
        };
        // Fonts chosen within a Type 3 font's glyphs aren't looked through.
        let tail = if found.type3 && !found.stopped { format!("{tail} (perhaps others, inside Type 3 fonts)") } else { tail };
        if !shown.is_empty() {
            lost.push(Note::loss(
                LossCode::ApproximatedPdfFont,
                format!("fonts not in the file are drawn in a stand-in font: {}{tail}", shown.join(", ")),
            ));
        } else if found.stopped {
            lost.push("fonts not in the file may be drawn in a stand-in font (the search for them stopped early)");
        } else if found.type3 {
            lost.push("fonts not in the file may be drawn in a stand-in font (inside Type 3 fonts, whose glyphs aren't looked through)");
        }
    }
    Ok(())
}

/// The most names of fonts not in the file kept, the most named in a notice, and the most told
/// apart.
const MISSING_FONTS_KEPT: usize = 100;
const MISSING_FONTS_NAMED: usize = 10;
const MISSING_FONTS_COUNTED: usize = 10_000;
/// The most forms within forms, and content streams, looked through for the fonts chosen; the
/// most bytes their content decodes to in all; and the most fonts chosen and annotations looked at.
const FONT_SEARCH_DEPTH: usize = 32;
const FONT_SEARCH_STREAMS: usize = 1_000;
const FONT_SEARCH_BYTES: usize = 32 << 20;
const FONT_SEARCH_WORK: usize = 1_000_000;
/// How many of a content stream's operators the font search reads between looks at Cancel.
const OPS_BETWEEN_CHECKS: usize = 4096;
/// The most font programs in the file loaded to see whether `hayro` can read them.
const FONT_SEARCH_PROGRAMS: usize = 256;

/// The standard 14 fonts (ISO 32000-2 § 9.6.2.2), drawn in `hayro`'s own when not in the file, as
/// every reader draws them in its own: not a stand-in for something else.
const STANDARD_FONTS: [&str; 14] = [
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-Oblique",
    "Helvetica-BoldOblique",
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
    "Times-Roman",
    "Times-Bold",
    "Times-Italic",
    "Times-BoldItalic",
    "Symbol",
    "ZapfDingbats",
];

/// The resources a content stream's names are looked up in.
#[derive(Clone, Default)]
struct Res<'a> {
    fonts: Dict<'a>,
    xobjects: Dict<'a>,
    states: Dict<'a>,
    patterns: Dict<'a>,
}

impl<'a> Res<'a> {
    fn of(d: &Dict<'a>) -> Self {
        let get = |k: &[u8]| d.get::<Dict<'a>>(k).unwrap_or_default();
        Res { fonts: get(b"Font"), xobjects: get(b"XObject"), states: get(b"ExtGState"), patterns: get(b"Pattern") }
    }

    /// Stream `s`'s own resources, else these, which it is then drawn with.
    fn within(&self, s: &Stream<'a>) -> Self {
        s.dict().get::<Dict<'a>>(b"Resources".as_slice()).map_or_else(|| self.clone(), |d| Res::of(&d))
    }

    /// Which resources these are, by where their dictionaries lie ([`span`]).
    fn key(&self) -> [(usize, usize); 4] {
        [span(&self.fonts), span(&self.xobjects), span(&self.states), span(&self.patterns)]
    }

    /// Stream `s`'s own resources, else none: a tiling pattern is drawn with its own only, as
    /// `hayro` draws it.
    fn own(s: &Stream<'a>) -> Self {
        s.dict().get::<Dict<'a>>(b"Resources".as_slice()).map(|d| Res::of(&d)).unwrap_or_default()
    }
}

/// Whether `hayro` draws form `s` at all: it needs a box (four numbers) to fit it in.
fn drawn_form(s: &Stream<'_>) -> bool {
    s.dict().get::<[f32; 4]>(b"BBox".as_slice()).is_some()
}

/// Whether `hayro` draws soft mask `mask`'s group `group`: a form it draws, and a mask of
/// luminosity (whose group gives a color space `hayro` knows) or of alpha.
fn drawn_soft_mask(mask: &Dict<'_>, group: &Stream<'_>) -> bool {
    drawn_form(group)
        && match mask.get::<Name<'_>>(b"S".as_slice()).as_deref() {
            Some(b"Luminosity") => group.dict().get::<Dict<'_>>(b"Group".as_slice()).is_some_and(|g| known_color_space(&g)),
            Some(b"Alpha") => true,
            _ => false,
        }
}

/// Whether transparency group `group`'s `/CS` names a color space `hayro` knows: one of the
/// names it reads alone, or an array that starts with a family it reads. `/CalGray` is read only
/// with its dictionary after it, as `hayro` requires. Other junk after a known family still
/// passes, so the search may name a font from it.
fn known_color_space(group: &Dict<'_>) -> bool {
    const ALONE: [&[u8]; 8] = [b"DeviceRGB", b"RGB", b"DeviceGray", b"G", b"DeviceCMYK", b"CMYK", b"CalCMYK", b"Pattern"];
    const FAMILIES: [&[u8]; 8] = [b"ICCBased", b"CalGray", b"CalRGB", b"Lab", b"Indexed", b"I", b"Separation", b"DeviceN"];
    if let Some(n) = group.get::<Name<'_>>(b"CS".as_slice()) {
        return ALONE.contains(&n.as_ref());
    }
    let Some(array) = group.get::<Array<'_>>(b"CS".as_slice()) else { return false };
    let Some(family) = array.iter::<Name<'_>>().next() else { return false };
    let family: &[u8] = family.as_ref();
    // The dictionary is the item after the name: `iter` would read the name itself as one.
    let mut items = array.flex_iter();
    let calgray_read = family != b"CalGray" || (items.next::<Name<'_>>().is_some() && items.next::<Dict<'_>>().is_some());
    (ALONE.contains(&family) || FAMILIES.contains(&family)) && calgray_read
}

/// Whether `hayro` draws tiling pattern `s`: a box with an area, steps across and up that
/// aren't nearly zero (more than 1/256 of a unit, as `hayro` takes them), and how it is painted.
fn drawn_tiling(s: &Stream<'_>) -> bool {
    let d = s.dict();
    let area = d.get::<[f32; 4]>(b"BBox".as_slice()).is_some_and(|[x0, y0, x1, y1]| (x1 - x0) * (y1 - y0) != 0.0);
    let step = |k: &[u8]| d.get::<f32>(k).is_some_and(|v| v.abs() > 1.0 / 256.0);
    area && step(b"XStep".as_slice()) && step(b"YStep".as_slice()) && d.get::<u8>(b"PaintType".as_slice()).is_some()
}

/// A content stream queued for the font search: where it lies ([`span`]), and the resources it is
/// drawn with when they aren't its own ([`Res::key`]).
type Seen = ((usize, usize), Option<[(usize, usize); 4]>);

/// Where an object's dictionary lies in the bytes it was read from: one key for an object
/// however it is reached, with an object number or without (a dictionary written in place).
fn span(d: &Dict<'_>) -> (usize, usize) {
    let bytes = d.data();
    (bytes.as_ptr() as usize, bytes.len())
}

/// The fonts not in the file that the page chooses, found by [`substituted_fonts`]: their names
/// (at most [`MISSING_FONTS_KEPT`]), the fonts told apart (at most [`MISSING_FONTS_COUNTED`]), and
/// whether the search stopped before it had looked at everything; and what it has left to spend.
#[derive(Default)]
struct FontSearch<'a> {
    names: Vec<String>,
    keys: HashSet<String>,
    stopped: bool,
    /// Whether the page chooses a Type 3 font, whose glyphs (which may choose fonts) aren't read.
    type3: bool,
    /// The streams queued, and the fonts looked at, by [`span`].
    seen: HashSet<Seen>,
    fonts: HashSet<(usize, usize)>,
    /// What loading a font's programs told: whether `hayro` rejects them, by what of the font
    /// decides how they are loaded ([`font_inputs`]), so fonts that share all of it reuse it.
    programs: HashMap<String, bool>,
    /// What each font program decodes to, by [`span`] (its stored size when it can't be decoded),
    /// found the first time a font loads it and spent again on each later load.
    program_sizes: HashMap<(usize, usize), usize>,
    /// Cancel, met while loading a font program, which the search then gives back.
    canceled: Option<DataError>,
    streams: usize,
    /// The bytes content may still decode to, and the fonts chosen and annotations that may
    /// still be looked at.
    bytes_left: usize,
    work_left: usize,
    /// The bytes decoded so far.
    decoded: usize,
    todo: Vec<(Stream<'a>, Res<'a>, usize)>,
}

/// The fonts the page chooses (`Tf`) whose programs aren't in the file and which aren't one of the
/// [`STANDARD_FONTS`] ([`missing_font`]): `hayro` draws their text in a stand-in. The page's
/// content is followed as `hayro` draws it, into the forms it draws, soft-mask groups, tiling
/// patterns and its annotations' appearances, to [`FONT_SEARCH_DEPTH`] deep and
/// [`FONT_SEARCH_STREAMS`] streams. Annotations are passed over as `hayro` passes them over (hidden,
/// or not for the screen), and of an appearance with states only the one `/AS` names (else `Off`)
/// is followed. Forms' content is decoded again for it (`hayro` doesn't keep it), at most `bytes`
/// in all: a stream whose stored length is more than is left isn't decoded, and one that decodes
/// to more stops the search once it is decoded (`hayro` can't decode to a limit, so one decode
/// isn't bounded by `bytes`). It looks at most `work` chosen fonts and annotations, and Cancel
/// between streams ([`crate::progress::check`]). A Type 3 font's glyphs aren't decoded: a font
/// chosen inside one isn't named. Optional content isn't looked at: a font chosen only in content
/// turned off is named, though `hayro` (which asks for its stand-in all the same) draws none of its
/// text. Done only once `hayro` has asked for a font it carries.
fn substituted_fonts<'a>(page: &Page<'a>, bytes: usize, work: usize) -> Result<FontSearch<'a>> {
    crate::progress::check()?;
    let mut search = FontSearch { bytes_left: bytes, work_left: work, ..FontSearch::default() };
    let res = page.resources();
    let page_res =
        Res { fonts: res.fonts.clone(), xobjects: res.x_objects.clone(), states: res.ext_g_states.clone(), patterns: res.patterns.clone() };
    search.ops(page.typed_operations(), &page_res, 0);
    if let Some(e) = search.canceled.take() {
        return Err(e);
    }
    if let Some(annots) = page.raw().get::<Array<'a>>(b"Annots".as_slice()) {
        for annot in annots.iter::<Dict<'a>>() {
            crate::progress::check()?;
            if !search.spend() {
                break;
            }
            // Hidden (bit 2) or not for the screen (NoView, bit 6): not drawn (ISO 32000-2 § 12.5.3).
            if annot.get::<u32>(b"F".as_slice()).unwrap_or(0) & (1 << 1 | 1 << 5) != 0 {
                continue;
            }
            // Without a rectangle (four numbers) to draw it in, `hayro` draws none.
            if annot.get::<Rect>(b"Rect".as_slice()).is_none() {
                continue;
            }
            // The normal appearance is the one drawn; with states, the one `/AS` names, else `Off`.
            let Some(ap) = annot.get::<Dict<'a>>(b"AP".as_slice()) else { continue };
            let drawn = ap.get::<Stream<'a>>(b"N".as_slice()).or_else(|| {
                let states = ap.get::<Dict<'a>>(b"N".as_slice())?;
                annot
                    .get::<Name<'_>>(b"AS".as_slice())
                    .and_then(|s| states.get::<Stream<'a>>(s))
                    .or_else(|| states.get::<Stream<'a>>(b"Off".as_slice()))
            });
            // `hayro` draws an appearance only with a box (four numbers) to fit it in.
            if let Some(s) = drawn.filter(drawn_form) {
                search.queue(page_res.within(&s), s, 1);
            }
        }
    }
    while let Some((stream, res, depth)) = search.todo.pop() {
        crate::progress::check()?;
        // No fonts left to look at: what is left can't name one.
        if search.work_left == 0 {
            search.stopped = true;
            break;
        }
        // Its stored size first, as it decodes to at least about that.
        let stored = stream.raw_data().len();
        if search.streams >= FONT_SEARCH_STREAMS || stored > search.bytes_left {
            search.stopped = true;
            break;
        }
        search.streams += 1;
        let Ok(data) = stream.decoded_data() else { continue };
        if data.len() > search.bytes_left {
            search.stopped = true;
            break;
        }
        search.bytes_left -= data.len();
        search.decoded += data.len();
        search.ops(TypedIter::new(&data), &res, depth);
        if let Some(e) = search.canceled.take() {
            return Err(e);
        }
    }
    crate::progress::check()?;
    Ok(search)
}

impl<'a> FontSearch<'a> {
    /// Spends one of the fonts chosen and annotations that may be looked at: false, and the
    /// search stopped, when none are left.
    fn spend(&mut self) -> bool {
        if self.work_left == 0 {
            self.stopped = true;
            return false;
        }
        self.work_left -= 1;
        true
    }

    /// Queues content stream `s`, drawn with `res`, `depth` forms deep: once, and not past
    /// [`FONT_SEARCH_DEPTH`].
    fn queue(&mut self, res: Res<'a>, s: Stream<'a>, depth: usize) {
        // A stream without resources of its own is drawn with its drawer's, which may name other
        // fonts: it is looked at once for each set it is drawn with.
        let inherited = s.dict().get::<Dict<'a>>(b"Resources".as_slice()).is_none().then(|| res.key());
        let key = (span(s.dict()), inherited);
        if depth > FONT_SEARCH_DEPTH || (self.seen.len() >= FONT_SEARCH_STREAMS && !self.seen.contains(&key)) {
            // Past the streams looked at in all, none more are kept to look at.
            self.stopped = true;
        } else if self.seen.insert(key) {
            self.todo.push((s, res, depth));
        }
    }

    /// Follows a content stream drawn with `res`: the fonts it chooses, and the forms, soft-mask
    /// groups and tiling patterns it draws.
    fn ops(&mut self, mut ops: TypedIter<'_>, res: &Res<'a>, depth: usize) {
        let mut read = 0usize;
        while let Some(op) = ops.next() {
            // Cancel, looked at every so many operators of a long stream.
            read += 1;
            if read.is_multiple_of(OPS_BETWEEN_CHECKS)
                && let Err(e) = crate::progress::check()
            {
                self.canceled = Some(e);
                self.stopped = true;
                return;
            }
            // A form or soft-mask group is drawn with its own resources, else these; a pattern
            // with its own only.
            let inherits = |s: Stream<'a>| (res.within(&s), s);
            let pattern = |s: Stream<'a>| (Res::own(&s), s);
            let drawn = match op {
                TypedInstruction::TextFont(t) => {
                    if !self.spend() {
                        return;
                    }
                    self.font(t.0, res);
                    None
                }
                TypedInstruction::XObject(x) => res
                    .xobjects
                    .get::<Stream<'a>>(x.0)
                    .filter(|s| s.dict().get::<Name<'_>>(b"Subtype".as_slice()).is_some_and(|n| n.as_str() == "Form") && drawn_form(s))
                    .map(inherits),
                TypedInstruction::SetGraphicsState(g) => {
                    let state = res.states.get::<Dict<'a>>(g.0);
                    // A graphics state may choose the font itself (`/Font [font size]`), as `Tf` does.
                    if let Some(font) = state.as_ref().and_then(|s| s.get::<Array<'a>>(b"Font".as_slice())).and_then(|a| {
                        // The font, then its size: `hayro` takes neither without a number for the size.
                        let mut entries = a.flex_iter();
                        let font = entries.next::<Dict<'a>>()?;
                        entries.next::<f64>().map(|_| font)
                    }) {
                        if !self.spend() {
                            return;
                        }
                        self.font_dict(&font);
                    }
                    state
                        .and_then(|s| s.get::<Dict<'a>>(b"SMask".as_slice()))
                        .and_then(|m| m.get::<Stream<'a>>(b"G".as_slice()).filter(|g| drawn_soft_mask(&m, g)))
                        .map(inherits)
                }
                TypedInstruction::NonStrokeColorNamed(c) => {
                    c.1.and_then(|p| res.patterns.get::<Stream<'a>>(p)).filter(drawn_tiling).map(pattern)
                }
                TypedInstruction::StrokeColorNamed(c) => {
                    c.1.and_then(|p| res.patterns.get::<Stream<'a>>(p)).filter(drawn_tiling).map(pattern)
                }
                _ => None,
            };
            if let Some((r, s)) = drawn {
                self.queue(r, s, depth + 1);
            }
        }
    }

    /// A font chosen by name in `res`: named when not in the file. Each font is looked at once,
    /// however often it is chosen; a Type 3 font is passed over ([`missing_font`]).
    fn font(&mut self, name: &Name<'_>, res: &Res<'a>) {
        match res.fonts.get::<Dict<'a>>(name) {
            Some(font) => self.font_dict(&font),
            // `hayro` draws its text in Helvetica.
            None => self.named(format!("/{} (not in its resources)", name_text(name.as_ref()))),
        }
    }

    /// A font chosen, by `Tf` or a graphics state: named when not in the file, once.
    fn font_dict(&mut self, font: &Dict<'a>) {
        if !self.fonts.insert(span(font)) {
            return;
        }
        if font.get::<Name<'_>>(b"Subtype".as_slice()).is_some_and(|n| n.as_str() == "Type3") {
            self.type3 = true;
        }
        match missing_font(font) {
            Some((name, None)) => self.named(name),
            Some((name, Some(programs))) if self.rejected(font, &programs) => {
                self.named(format!("{name} (its program in the file can't be read)"));
            }
            _ => {}
        }
    }

    /// Whether `hayro` rejects `font`'s program, one of `programs` ([`program_rejected`]), and
    /// Cancel looked at first. A load is reused by fonts that share the programs and all else
    /// that decides how `hayro` loads them ([`font_inputs`]: a TrueType font can't use a Type 1
    /// program another font loads, nor a font whose widths or encoding `hayro` refuses). Each load
    /// spends from the bytes left what every program the descriptor gives decodes to (which of
    /// them `hayro` loads isn't known here), as `hayro` decodes it again on each load: a program
    /// is decoded here the first time to learn that, once its stored size is within what is
    /// left, and its size kept for later loads ([`FontSearch::program_sizes`]), so many fonts
    /// sharing one program each spend it, and the first decode spends it once more. At most
    /// [`FONT_SEARCH_PROGRAMS`] loads. Past those, or the bytes left, the search stops and the
    /// font isn't loaded. The budget is checked after each decode, not before: a program whose
    /// stored size is within it can still decode to more, unbounded as the content streams are
    /// (#2482).
    fn rejected(&mut self, font: &Dict<'a>, programs: &[Stream<'a>]) -> bool {
        let key = font_inputs(font, programs);
        if let Some(rejected) = self.programs.get(&key) {
            return *rejected;
        }
        if let Err(e) = crate::progress::check() {
            self.canceled = Some(e);
            self.stopped = true;
            return false;
        }
        if self.programs.len() >= FONT_SEARCH_PROGRAMS {
            self.stopped = true;
            return false;
        }
        let cmap_streams = [b"ToUnicode".as_slice(), b"Encoding"].into_iter().filter_map(|key| font.get::<Stream<'a>>(key));
        let cid_map = font
            .get::<Array<'a>>(b"DescendantFonts".as_slice())
            .and_then(|fonts| fonts.iter::<Dict<'a>>().next())
            .and_then(|descendant| descendant.get::<Stream<'a>>(b"CIDToGIDMap".as_slice()));
        let mut cost = 0usize;
        for program in programs.iter().cloned().chain(cmap_streams).chain(cid_map) {
            let size = match self.program_sizes.get(&span(program.dict())) {
                Some(size) => *size,
                None => {
                    // Its stored size first, as it decodes to at least about that.
                    let stored = program.raw_data().len();
                    if stored > self.bytes_left.saturating_sub(cost) {
                        self.stopped = true;
                        self.work_left = 0;
                        return false;
                    }
                    let size = program.decoded_data().map_or(stored, |data| data.len());
                    self.program_sizes.insert(span(program.dict()), size);
                    // This decode spends too, besides the load's own below.
                    cost = cost.saturating_add(size);
                    size
                }
            };
            cost = cost.saturating_add(size);
            if cost > self.bytes_left {
                self.stopped = true;
                self.work_left = 0;
                return false;
            }
        }
        self.bytes_left -= cost;
        let rejected = program_rejected(font);
        self.programs.insert(key, rejected);
        rejected
    }

    /// Keeps `name`, of a font drawn in a stand-in: once for each spelling of it ([`font_key`]),
    /// and past [`MISSING_FONTS_COUNTED`] fonts told apart, the search stopped.
    fn named(&mut self, name: String) {
        let key = font_key(&name);
        if self.keys.contains(&key) {
            return;
        }
        if self.keys.len() >= MISSING_FONTS_COUNTED {
            self.stopped = true;
        } else {
            self.keys.insert(key);
            if self.names.len() < MISSING_FONTS_KEPT {
                self.names.push(name);
            }
        }
    }
}

/// A font's name as a key that two spellings of one font share: its letters and digits in lower
/// case, without an `MT` or `PS` maker's suffix, or both ("Arial,Bold" and "Arial-BoldMT" alike,
/// "TimesNewRoman" and "TimesNewRomanPSMT"). Names in other scripts, or not text, stay apart.
fn font_key(name: &str) -> String {
    // `MT`, then `PS`, in capitals as makers write them (TimesNewRomanPSMT is TimesNewRoman; a
    // name ending in a lower-case "mt" keeps it).
    let name = name.strip_suffix("MT").filter(|n| !n.is_empty()).unwrap_or(name);
    let name = name.strip_suffix("PS").filter(|n| !n.is_empty()).unwrap_or(name);
    // Letters and digits in any script, and the `#` of a byte that isn't text ([`name_text`]).
    name.chars().filter(|c| c.is_alphanumeric() || *c == '#').flat_map(char::to_lowercase).collect()
}

/// A font's name when `hayro` may draw it in a stand-in, with its program when that is in the
/// file: a font whose program isn't in the file (no `/FontFile`, `/FontFile2` or `/FontFile3`
/// stream in its descriptor, or its descendant's for a composite font) and isn't one of the
/// [`STANDARD_FONTS`] is drawn in one; one whose program is there is when `hayro` can't load it
/// ([`program_rejected`]). One without a `/BaseFont` is "a font without a name". A Type 3 font
/// draws its glyphs itself; one without a `/Subtype`, of a kind `hayro` can't read, or a
/// composite font without a descendant `hayro` doesn't draw with at all, which its warnings say
/// as a font that can't be read.
fn missing_font<'a>(font: &Dict<'a>) -> Option<(String, Option<Vec<Stream<'a>>>)> {
    let subtype = font.get::<Name<'_>>(b"Subtype".as_slice())?;
    if !matches!(subtype.as_str(), "Type1" | "MMType1" | "TrueType" | "OpenType" | "Type0") {
        return None;
    }
    let described = if subtype.as_str() == "Type0" {
        font.get::<Array<'a>>(b"DescendantFonts".as_slice()).and_then(|a| a.iter::<Dict<'a>>().next())?
    } else {
        font.clone()
    };
    let programs: Vec<Stream<'a>> = described
        .get::<Dict<'a>>(b"FontDescriptor".as_slice())
        .map(|d| {
            [b"FontFile".as_slice(), b"FontFile2".as_slice(), b"FontFile3".as_slice()]
                .iter()
                .filter_map(|k| d.get::<Stream<'a>>(*k))
                .collect()
        })
        .unwrap_or_default();
    let program = (!programs.is_empty()).then_some(programs);
    // A composite font's own name is its descendant's joined to its CMap's: named as its
    // descendant, when that has one.
    let base = described.get::<Name<'_>>(b"BaseFont".as_slice()).or_else(|| font.get::<Name<'_>>(b"BaseFont".as_slice()));
    let text = base.as_deref().map(name_text);
    // A subset's name starts with six capitals and a plus (ISO 32000-2 § 9.6.4).
    let name = text.as_deref().map(|n| match n.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()) => rest,
        _ => n,
    });
    let named = name.unwrap_or("a font without a name").to_string();
    if program.is_some() {
        return Some((named, program));
    }
    (!name.is_some_and(|n| STANDARD_FONTS.contains(&n))).then_some((named, None))
}

/// What of `font` decides how `hayro` loads its program, as a key: its `/Subtype`, `/FirstChar`,
/// `/LastChar`, how many `/Widths` and its `/Encoding`; a composite font's descendant's
/// `/Subtype`, `/W` and `/CIDToGIDMap`; which program each descriptor key holds; and `programs`,
/// the ones loaded. A dictionary or stream among them is told by where it lies ([`span`]), so only
/// fonts that share all of it share a load.
/// `/BaseFont` and the descriptor's `/Flags` (and its `/FontName`, `/FontFamily`, `/FontWeight`,
/// `/FontStretch`) are left out: `hayro-font` 0.5 reads them only to choose the stand-in for a
/// program it can't load (its standard-font match and fallback query), for the PostScript name,
/// and for how codes map to glyphs. The font resolver it is given (the default, with the
/// `embed-fonts` feature) answers every stand-in query, so they never decide whether a load fails
/// or asks for a stand-in, which is all [`program_rejected`] tells. Each font's own
/// name is read for itself ([`missing_font`]), not from the shared load.
fn font_inputs(font: &Dict<'_>, programs: &[Stream<'_>]) -> String {
    // Each value marked with its type, so a missing key and one of another type stay apart.
    let value = |d: &Dict<'_>, key: &[u8]| -> String {
        if !d.contains_key(key) {
            "-".to_string()
        } else if let Some(n) = d.get::<Name<'_>>(key) {
            format!("n/{}", name_text(n.as_ref()))
        } else if let Some(n) = d.get::<usize>(key) {
            format!("u{n}")
        } else if let Some(n) = d.get::<f64>(key) {
            format!("f{n}")
        } else if let Some(a) = d.get::<Array<'_>>(key) {
            format!("a{}", a.raw_iter().count())
        } else if let Some(s) = d.get::<Stream<'_>>(key) {
            format!("s{:?}", span(s.dict()))
        } else if let Some(s) = d.get::<Dict<'_>>(key) {
            format!("d{:?}", span(&s))
        } else {
            "?".to_string()
        }
    };
    // A descendant only for a composite font, as [`missing_font`] takes it.
    let composite = font.get::<Name<'_>>(b"Subtype".as_slice()).is_some_and(|n| n.as_str() == "Type0");
    let descendant =
        composite.then(|| font.get::<Array<'_>>(b"DescendantFonts".as_slice()).and_then(|a| a.iter::<Dict<'_>>().next())).flatten();
    let described = descendant.clone().unwrap_or_else(|| font.clone());
    let descriptor = described.get::<Dict<'_>>(b"FontDescriptor".as_slice()).unwrap_or_default();
    let mut key: Vec<String> =
        [b"Subtype".as_slice(), b"FirstChar", b"LastChar", b"Widths", b"Encoding", b"ToUnicode"].iter().map(|k| value(font, k)).collect();
    if let Some(d) = &descendant {
        key.extend([b"Subtype".as_slice(), b"W", b"CIDToGIDMap"].iter().map(|k| value(d, k)));
    }
    key.extend([b"FontFile".as_slice(), b"FontFile2", b"FontFile3"].iter().map(|k| value(&descriptor, k)));
    // And the programs themselves.
    let mut spans: Vec<(usize, usize)> = programs.iter().map(|p| span(p.dict())).collect();
    spans.sort_unstable();
    key.push(format!("{spans:?}"));
    key.join("|")
}

/// A name's text, safe to show: its characters as they read in UTF-8 ("Café" stays "Café"), but
/// each byte of a `#`, of a control character (C0, DEL and C1, which a terminal may take as a
/// command: a name can hold an escape as `#1B`) and of what isn't UTF-8 written as `#` and two hex
/// digits, as a PDF name writes it. As a `#` is always written so, names that differ stay apart.
fn name_text(bytes: &[u8]) -> String {
    let hex = |b: &[u8]| b.iter().map(|b| format!("#{b:02X}")).collect::<String>();
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if c == '#' || c.is_control() {
                text.push_str(&hex(c.encode_utf8(&mut [0; 4]).as_bytes()));
            } else {
                text.push(c);
            }
        }
        text.push_str(&hex(chunk.invalid()));
    }
    text
}

/// Whether `hayro` loads `font`, whose program is in the file, in a stand-in: it can't read the
/// program, and asks for a font it carries instead. Loaded as `hayro` loads it, again (the
/// search runs only when `hayro` asked for a font it carries; [`FontSearch::rejected`] bounds
/// how often); a font it can't load at all is left to its warnings.
fn program_rejected(font: &Dict<'_>) -> bool {
    let defaults = InterpreterSettings::default();
    let asked = Arc::new(AtomicBool::new(false));
    let (flag, resolve) = (Arc::clone(&asked), Arc::clone(&defaults.font_resolver));
    let resolver: hayro_font::FontResolverFn = Arc::new(move |query: &FontQuery| {
        flag.store(true, Ordering::Relaxed);
        resolve(query)
    });
    let loaded = hayro_font::FontCache::new().font(font, &resolver, &defaults.cmap_resolver);
    loaded.is_some() && asked.load(Ordering::Relaxed)
}

/// The pixels a point spans when the page is drawn: at [`DPI`], or less where `per_pixel`
/// samples a pixel wouldn't fit in `max` or within the renderer's limit, and then why. `max`
/// bounds the samples a read keeps; the drawings held only while the layers are made (a few bytes
/// a pixel each, dropped before the read returns) aren't counted in it.
fn scale_for(page: &Page<'_>, max: usize, per_pixel: f64) -> Result<(f64, Option<String>)> {
    let (w, h) = page.render_dimensions();
    let (w, h) = (f64::from(w), f64::from(h));
    if !(w >= 1.0 && h >= 1.0 && w.is_finite() && h.is_finite()) {
        return Err(DataError::Format("the page has no area".into()));
    }
    let wanted = DPI / 72.0;
    // The drawing's four bytes a pixel are a fraction of what the samples take as `f32`.
    let fits = (max as f64 / per_pixel / (w * h)).sqrt();
    let largest = MAX_SIDE / w.max(h);
    let scale = wanted.min(largest).min(fits);
    if w * scale < 1.0 || h * scale < 1.0 {
        return Err(DataError::Format("the page is too large to draw".into()));
    }
    let why = if fits <= largest { "to fit in memory" } else { "the largest size it can be drawn at" };
    let note = (scale < wanted * 0.999).then(|| format!("its page is drawn at {:.0} dots an inch, not {DPI:.0}, {why}", scale * 72.0));
    Ok((scale, note))
}

/// The page drawn at `scale` pixels a point on `background`, what `hayro` warns of counted in
/// `warned`.
fn render(page: &Page<'_>, scale: f64, background: AlphaColor<Srgb>, warned: &Warned) -> Pixmap {
    let settings = PixmapSettings { x_scale: scale as f32, y_scale: scale as f32, bg_color: background };
    hayro::render(page, &RenderCache::new(), &warned.settings(), &RenderSettings::default(), &settings)
}

/// What `hayro` warns of while it draws, counted by kind: images, fonts, annotations, and anything
/// else; and whether it asked for a font program it carries: a standard font not in the file, or
/// a stand-in for another font not in the file.
#[derive(Default)]
struct Warned {
    kinds: Arc<[AtomicUsize; 4]>,
    asked: Arc<AtomicBool>,
}

impl Warned {
    /// Settings that count into these.
    fn settings(&self) -> InterpreterSettings {
        let defaults = InterpreterSettings::default();
        let resolve = Arc::clone(&defaults.font_resolver);
        let (sink, asked_by) = (Arc::clone(&self.kinds), Arc::clone(&self.asked));
        InterpreterSettings {
            warning_sink: Arc::new(move |w| {
                let kind = match w {
                    InterpreterWarning::ImageDecodeFailure => 0,
                    InterpreterWarning::UnsupportedFont => 1,
                    InterpreterWarning::UnresolvedAnnotationAppearance => 2,
                    _ => 3,
                };
                if let Some(n) = sink.get(kind) {
                    n.fetch_add(1, Ordering::Relaxed);
                }
            }),
            font_resolver: Arc::new(move |query: &FontQuery| {
                // Every query, a standard one too: `hayro` asks for a simple font not in the file
                // (an Arial) as the standard font it picks for it, so the query alone can't tell
                // a stand-in from one of the standard 14 drawn in its own.
                asked_by.store(true, Ordering::Relaxed);
                resolve(query)
            }),
            ..defaults
        }
    }

    /// The times of each kind warned of.
    fn counts(&self) -> [usize; 4] {
        std::array::from_fn(|k| self.kinds.get(k).map_or(0, |n| n.load(Ordering::Relaxed)))
    }

    /// Whether `hayro` asked for a font program it carries.
    fn asked(&self) -> bool {
        self.asked.load(Ordering::Relaxed)
    }
}

/// A GeoPDF viewport: its rectangle on the page, its control points (latitude, longitude) and
/// where they lie in that rectangle (fractions of it), and its coordinate system with the PROJ
/// definition whose datum the points are given on.
struct Viewport {
    bbox: [f64; 4],
    gpts: Vec<(f64, f64)>,
    lpts: Vec<(f64, f64)>,
    crs: Crs,
    def: Option<String>,
    note: Vec<crate::loss::Note>,
}

impl Viewport {
    fn area(&self) -> f64 {
        ((self.bbox[2] - self.bbox[0]) * (self.bbox[3] - self.bbox[1])).abs()
    }
}

/// The page's GeoPDF viewports, and why any that would place it can't be read.
fn viewports(page: &Page<'_>) -> (Vec<Viewport>, Unread, usize) {
    let (mut found, mut unread) = (Vec::new(), Unread::default());
    let Some(vps) = page.raw().get::<Array>(b"VP".as_slice()) else { return (found, unread, 0) };
    // An entry that isn't a viewport's dictionary is counted, not passed over.
    let dicts: Vec<Dict> = vps.iter::<Dict>().collect();
    let strays = vps.raw_iter().count().saturating_sub(dicts.len());
    if strays > 0 {
        unread.add("an entry of its viewports isn't one".into(), strays);
    }
    let mut bad_wkt = 0usize;
    for vp in dicts {
        let Some(measure) = vp.get::<Dict>(b"Measure".as_slice()) else { continue };
        // A measure in plain units (a drawing's scale) says nothing of the ground.
        if measure.get::<Name>(b"Subtype".as_slice()).is_none_or(|n| n.as_str() != "GEO") {
            continue;
        }
        let gcs = measure.get::<Dict>(b"GCS".as_slice());
        let (text, bad) = gcs
            .as_ref()
            .and_then(|c| c.get::<PdfString>(b"WKT".as_slice()))
            .map(|w| text_string(w.as_bytes()))
            .map_or((None, 0), |(t, n)| (Some(t), n));
        bad_wkt = bad_wkt.saturating_add(bad);
        match viewport(&vp, &measure, gcs.as_ref(), text.as_deref()) {
            Ok(v) => found.push(v),
            Err(why) => unread.add(why, 1),
        }
    }
    (found, unread, bad_wkt)
}

/// A page's map frames that can't be used: how many, and why the first can't.
#[derive(Default)]
struct Unread {
    count: usize,
    first: Option<String>,
}

impl Unread {
    /// Counts `n` more frames that can't be used for `why`.
    fn add(&mut self, why: String, n: usize) {
        self.count = self.count.saturating_add(n);
        self.first.get_or_insert(why);
    }
}

/// Pairs of numbers from an array, or why it isn't one: an entry that isn't a number, or an odd
/// count, would pair every later point with the wrong partner.
fn pairs(a: &Array, what: &str) -> std::result::Result<Vec<(f64, f64)>, String> {
    let n: Vec<f64> = a.iter::<f64>().collect();
    let (paired, rest) = n.as_chunks::<2>();
    if n.len() != a.raw_iter().count() || !rest.is_empty() {
        return Err(format!("its {what} aren't pairs of numbers"));
    }
    Ok(paired.iter().map(|&[x, y]| (x, y)).collect())
}

/// One GeoPDF viewport, or why it can't be used.
fn viewport(vp: &Dict<'_>, measure: &Dict<'_>, gcs: Option<&Dict<'_>>, text: Option<&str>) -> std::result::Result<Viewport, String> {
    // Every entry a number, so one that isn't can't shift the corners.
    let bbox = vp.get::<Array>(b"BBox".as_slice());
    let numbers: Vec<f64> = bbox.as_ref().map(|a| a.iter::<f64>().collect()).unwrap_or_default();
    let entries = bbox.as_ref().map_or(0, |a| a.raw_iter().count());
    let bbox: [f64; 4] = numbers.try_into().ok().filter(|_| entries == 4).ok_or_else(|| "its rectangle isn't four numbers".to_string())?;
    let gpts = measure.get::<Array>(b"GPTS".as_slice()).map(|a| pairs(&a, "control points (/GPTS)")).transpose()?.unwrap_or_default();
    // Where the points lie in the rectangle.
    let lpts = measure
        .get::<Array>(b"LPTS".as_slice())
        .ok_or_else(|| "it doesn't say where its control points lie in it (/LPTS)".to_string())
        .and_then(|a| pairs(&a, "control points' places (/LPTS)"))?;
    if gpts.len() < 3 || gpts.len() != lpts.len() {
        return Err("its control points are missing or don't pair up".into());
    }
    let all = bbox.iter().chain(gpts.iter().flat_map(|(a, b)| [a, b])).chain(lpts.iter().flat_map(|(a, b)| [a, b]));
    if !all.into_iter().all(|v| v.is_finite()) {
        return Err("a number in it isn't one".into());
    }
    let gcs = gcs.ok_or("it doesn't say its coordinate system")?;
    let epsg = gcs.get::<i64>(b"EPSG".as_slice()).and_then(|c| u32::try_from(c).ok());
    // As a `.prj` and a code are read together elsewhere (a GeoPackage's): the code, unless the
    // text gives another shift or body; the text alone when the code isn't one RustGIS knows.
    let unknown = |code: u32| format!("its coordinate system, EPSG:{code}, isn't one RustGIS knows");
    let unreadable = |e: String| format!("its coordinate system can't be read ({e})");
    let (crs, note) = match (text, epsg) {
        (Some(t), Some(code)) => match (wkt::read_wkt_over_code(t, code), Crs::from_epsg(code)) {
            // A vertical system after the text's own is said apart, whichever system is used.
            (Some(read), _) => {
                let (crs, note) = read.map_err(unreadable)?;
                (crs, note.into_iter().chain(wkt::vertical_note(t)).collect())
            }
            (None, Some(crs)) => (crs, wkt::vertical_note(t).into_iter().collect()),
            (None, None) => wkt::read_wkt_noted(t).map_err(|_| unknown(code))?,
        },
        (Some(t), None) => wkt::read_wkt_noted(t).map_err(unreadable)?,
        (None, Some(code)) => (Crs::from_epsg(code).ok_or_else(|| unknown(code))?, Vec::new()),
        (None, None) => return Err("it doesn't say its coordinate system".into()),
    };
    let def = match crs {
        Crs::Epsg(c) => crs::epsg_proj4(c).map(str::to_string),
        Crs::Custom(_) => crs.custom_def().map(|d| d.proj4.clone()),
        _ => None,
    };
    Ok(Viewport { bbox, gpts, lpts, crs, def, note })
}

/// PDFDocEncoding's characters for bytes 18–1F and 80–A0, where they differ from Latin-1's;
/// `None` where it defines none (ISO 32000-1:2008, Annex D, Table D.2).
const PDF_DOC_18: [char; 8] = ['\u{02D8}', '\u{02C7}', '\u{02C6}', '\u{02D9}', '\u{02DD}', '\u{02DB}', '\u{02DA}', '\u{02DC}'];
const PDF_DOC_80: [Option<char>; 33] = [
    Some('\u{2022}'),
    Some('\u{2020}'),
    Some('\u{2021}'),
    Some('\u{2026}'),
    Some('\u{2014}'),
    Some('\u{2013}'),
    Some('\u{0192}'),
    Some('\u{2044}'),
    Some('\u{2039}'),
    Some('\u{203A}'),
    Some('\u{2212}'),
    Some('\u{2030}'),
    Some('\u{201E}'),
    Some('\u{201C}'),
    Some('\u{201D}'),
    Some('\u{2018}'),
    Some('\u{2019}'),
    Some('\u{201A}'),
    Some('\u{2122}'),
    Some('\u{FB01}'),
    Some('\u{FB02}'),
    Some('\u{0141}'),
    Some('\u{0152}'),
    Some('\u{0160}'),
    Some('\u{0178}'),
    Some('\u{017D}'),
    Some('\u{0131}'),
    Some('\u{0142}'),
    Some('\u{0153}'),
    Some('\u{0161}'),
    Some('\u{017E}'),
    None,
    Some('\u{20AC}'),
];

/// A byte's character in PDFDocEncoding (ISO 32000-1:2008, Annex D, Table D.2), or `None` where
/// it defines none: 00–08, 0B, 0C, 0E–17, 7F, 9F and AD. Elsewhere it is Latin-1's but for
/// 18–1F and 80–A0.
fn pdf_doc_char(c: u8) -> Option<char> {
    match c {
        0x00..=0x08 | 0x0B | 0x0C | 0x0E..=0x17 | 0x7F | 0xAD => None,
        0x18..=0x1F => PDF_DOC_18.get(usize::from(c - 0x18)).copied(),
        0x80..=0xA0 => PDF_DOC_80.get(usize::from(c - 0x80)).copied().flatten(),
        _ => Some(char::from(c)),
    }
}

/// "1 character" or "`n` characters".
fn characters(n: usize) -> String {
    if n == 1 { "1 character".to_string() } else { format!("{n} characters") }
}

/// A PDF text string's text (ISO 32000-2 § 7.9.2.2), and how many characters couldn't be read
/// (each the replacement character, U+FFFD, or left out). UTF-16 big-endian after its byte-order
/// mark (FE FF), UTF-8 after its own (EF BB BF), either with its language escapes taken out
/// ([`without_language_escapes`]); the standard defines no other mark, so FF FE is PDFDocEncoding's
/// ÿþ. Without a mark, UTF-8 where the bytes are that (as some writers use, though the standard
/// says PDFDocEncoding), its characters below U+0080 read as PDFDocEncoding; else PDFDocEncoding
/// ([`pdf_doc_char`]). Either way a byte PDFDocEncoding defines no character for is replaced. NULs at its end, as some writers end a
/// string the way C does, aren't text: they are left out, and not counted.
fn text_string(b: &[u8]) -> (String, usize) {
    let marked = [&[0xFE, 0xFF][..], &[0xEF, 0xBB, 0xBF]].iter().any(|m| b.starts_with(m));
    let b = if marked { b } else { b.get(..b.iter().rposition(|&c| c != 0).map_or(0, |at| at + 1)).unwrap_or_default() };
    let (text, bad) = if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        crate::io::utf16_text(rest, true)
    } else if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let (mut text, mut bad) = (String::new(), 0);
        for chunk in rest.utf8_chunks() {
            text.push_str(chunk.valid());
            if !chunk.invalid().is_empty() {
                text.push(char::REPLACEMENT_CHARACTER);
                bad += 1;
            }
        }
        (text, bad)
    } else if let Ok(s) = std::str::from_utf8(b) {
        // A character below U+0080 is its one byte in UTF-8, which PDFDocEncoding reads its own
        // way there: 18–1F are accents, and 00–08, 0B, 0C, 0E–17 and 7F are no character.
        let mut bad = 0;
        let text = s
            .chars()
            .map(|c| match u8::try_from(c) {
                Ok(byte) if byte < 0x80 => pdf_doc_char(byte).unwrap_or_else(|| {
                    bad += 1;
                    char::REPLACEMENT_CHARACTER
                }),
                _ => c,
            })
            .collect();
        return (text, bad);
    } else {
        let chars: Vec<Option<char>> = b.iter().map(|&c| pdf_doc_char(c)).collect();
        let bad = chars.iter().filter(|c| c.is_none()).count();
        return (chars.into_iter().map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect(), bad);
    };
    let (text, stray) = without_language_escapes(text.trim_end_matches('\0'));
    (text, bad + stray)
}

/// `text` without its language escapes (ISO 32000-2 § 7.9.2.2): U+001B, a two-letter language
/// code, an optional two-letter country code, and U+001B. An escape mark that doesn't begin one
/// is taken out and counted, and the text after it kept.
fn without_language_escapes(text: &str) -> (String, usize) {
    let chars: Vec<char> = text.chars().collect();
    let (mut kept, mut stray, mut i) = (String::with_capacity(text.len()), 0, 0);
    while let Some(&c) = chars.get(i) {
        if c != '\u{1B}' {
            kept.push(c);
            i += 1;
            continue;
        }
        let letters = |from: usize, n: usize| chars.get(from..from + n).is_some_and(|s| s.iter().all(char::is_ascii_alphabetic));
        let closes = |at: usize| chars.get(at) == Some(&'\u{1B}');
        if letters(i + 1, 2) && closes(i + 3) {
            i += 4;
        } else if letters(i + 1, 4) && closes(i + 5) {
            i += 6;
        } else {
            stray += 1;
            i += 1;
        }
    }
    (kept, stray)
}

/// `r`, the drawn page at `scale` pixels a point, placed by the largest of its GeoPDF viewports:
/// left a scan when it has none, or none that can be used (said in `lost`). Turned north up, it
/// holds at most `max` samples.
fn place_by_viewport(mut r: Raster, page: &Page<'_>, scale: f64, max: usize) -> Raster {
    let (mut found, unread, bad_wkt) = viewports(page);
    if bad_wkt > 0 {
        r.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::ChangedEncoding,
            format!("{} of its coordinate system's text (/WKT) couldn't be read: replaced or left out", characters(bad_wkt)),
        ));
    }
    let unplaced = "it opens without coordinates";
    // The OGC's GeoPDF encoding, older than ISO 32000's viewports, isn't read: said whenever the
    // page is left without coordinates. Its map frames are an entry of the page object only
    // (OGC 08-139r3, PDF Geo-registration Encoding Best Practice 2.2, § 6, Table 1), not of the
    // document catalog.
    // A dictionary, or an array of them; anything else (`null`, say) gives no map frames.
    let raw = page.raw();
    let frames = raw.get::<Dict>(b"LGIDict".as_slice()).is_some()
        || raw.get::<Array>(b"LGIDict".as_slice()).is_some_and(|a| a.iter::<Dict>().next().is_some());
    let lgidict = frames.then(|| {
        crate::loss::Note::loss(
            crate::loss::LossCode::DroppedPlacement,
            format!("its coordinates are in a form RustGIS doesn't read (OGC /LGIDict): {unplaced}"),
        )
    });
    if found.is_empty() {
        if let Some(why) = &unread.first {
            r.lost.push(format!("{} ({why}, the first): {unplaced}", unusable_frames(unread.count)));
        }
        r.lost.extend(lgidict);
        return r;
    }
    // The largest first; one that can't be fitted or placed gives way to the next.
    found.sort_by(|a, b| b.area().total_cmp(&a.area()));
    let (count, mut failed) = (found.len(), Vec::new());
    let to_pixels = Affine::scale(scale) * page.initial_transform(true).to_kurbo();
    for v in found {
        let (wf, off) = match fit(&v, to_pixels, r.width, r.height) {
            Ok(fitted) => fitted,
            Err(why) => {
                failed.push(why);
                continue;
            }
        };
        r = match r.placed_by_world_file_within(&wf, v.crs, max) {
            Ok(mut placed) => {
                let others = count - 1;
                if others > 0 {
                    let by = if failed.is_empty() { "the largest" } else { "the largest that can be used" };
                    placed.lost.push(format!("it has {others} more map frames with coordinates (insets, say): it is placed by {by}"));
                }
                let unusable = failed.len() + unread.count;
                if let Some(why) = failed.first().or(unread.first.as_ref()) {
                    placed.lost.push(format!("{unusable} of its map frames have coordinates that can't be used ({why}, the first)"));
                }
                placed.lost.extend(v.note);
                // Its OGC frames may place an inset the viewports don't: said, not read.
                if frames {
                    placed.lost.push(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedPlacement,
                        "its map frames in a form RustGIS doesn't read (OGC /LGIDict) are left out: it is placed by its ISO viewport",
                    ));
                }
                if off > 1.0 {
                    placed.lost.push(format!("its map frame's corners don't lie on one flat grid: placed to within {off:.0} pixels"));
                }
                return placed;
            }
            Err((back, why)) => {
                failed.push(why);
                *back
            }
        };
    }
    if let Some(why) = failed.first().or(unread.first.as_ref()) {
        r.lost.push(format!("{} ({why}, the first): {unplaced}", unusable_frames(failed.len() + unread.count)));
    }
    r.lost.extend(lgidict);
    r
}

/// That `n` of a page's map frames have coordinates that can't be used, said with the count.
fn unusable_frames(n: usize) -> String {
    if n == 1 {
        "1 map frame has coordinates that can't be used".into()
    } else {
        format!("{n} map frames have coordinates that can't be used")
    }
}

/// The world file placing a `w` × `h` drawing of the page by viewport `v` (`to_pixels` takes a
/// point on the page to the drawing's pixels): the least-squares affine through its control
/// points in its coordinate system, and how far, in pixels, the farthest lies from it.
fn fit(v: &Viewport, to_pixels: Affine, w: u32, h: u32) -> std::result::Result<(world::WorldFile, f64), String> {
    let t = v.crs.transformer()?;
    let [x0, y0, x1, y1] = v.bbox;
    // Each control point's pixel and its WGS 84 longitude/latitude.
    let mut at = Vec::with_capacity(v.gpts.len());
    for (&(lat, lon), &(lx, ly)) in v.gpts.iter().zip(&v.lpts) {
        let on = Coord::new(lon, lat);
        let wgs84 = match &v.def {
            Some(def) => crs::lonlat_from_datum_of(def, on).ok_or("a control point is off the Earth")?,
            None => on,
        };
        let p = to_pixels * Point::new(x0 + lx * (x1 - x0), y0 + ly * (y1 - y0));
        at.push(((p.x, p.y), wgs84));
    }
    // The frame's longitudes made continuous across it, taking the points left to right on the
    // page, whatever order the file gives them in: across 180°, 179° and -179° are 2° apart, not
    // 358°, and a frame with points at -170°, 0° and 170° stays 340° wide.
    at.sort_by(|a, b| a.0.0.total_cmp(&b.0.0).then(a.0.1.total_cmp(&b.0.1)));
    let mut previous: Option<f64> = None;
    for (_, c) in &mut at {
        if let Some(reference) = previous {
            c.x = reference + (c.x - reference + 180.0).rem_euclid(360.0) - 180.0;
        }
        previous = Some(c.x);
    }
    let mut points = Vec::with_capacity(at.len());
    for (p, wgs84) in at {
        let ground = t.from_lonlat(wgs84).ok_or("a control point is outside its coordinate system")?;
        points.push((p, (ground.x, ground.y)));
    }
    let [a, b, c] = solve(&points, |g| g.0).ok_or("its control points lie in a line")?;
    let [d, e, f] = solve(&points, |g| g.1).ok_or("its control points lie in a line")?;
    let size = (a * e - b * d).abs().sqrt();
    if !(size.is_normal() && [a, b, c, d, e, f].iter().all(|v| v.is_finite())) {
        return Err("its control points place the page nowhere".into());
    }
    let off =
        points.iter().map(|&((px, py), (gx, gy))| (a * px + b * py + c - gx).hypot(d * px + e * py + f - gy) / size).fold(0.0, f64::max);
    // A turn of less than a thousandth of a pixel across the whole drawing is none: the picture is
    // then placed north up as drawn, not resampled.
    let (w, h) = (f64::from(w), f64::from(h));
    let (b, d) = if (b * h).abs() < 1e-3 * a.abs() && (d * w).abs() < 1e-3 * e.abs() { (0.0, 0.0) } else { (b, d) };
    // The world file gives the centre of the top-left pixel.
    Ok((world::WorldFile { a, d, b, e, c: c + (a + b) / 2.0, f: f + (d + e) / 2.0 }, off))
}

/// The least-squares `[p, q, r]` with `p·x + q·y + r` nearest `value(ground)` at each `(x, y)`.
fn solve(points: &[((f64, f64), (f64, f64))], value: impl Fn((f64, f64)) -> f64) -> Option<[f64; 3]> {
    // The normal equations, solved by Cramer's rule. Pixel positions are centred first, so the
    // sums stay well conditioned on a large page.
    let n = points.len() as f64;
    let (mx, my) = points.iter().fold((0.0, 0.0), |(sx, sy), ((x, y), _)| (sx + x / n, sy + y / n));
    let (mut sxx, mut sxy, mut syy, mut sxv, mut syv, mut sv) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for &((x, y), g) in points {
        let (x, y, v) = (x - mx, y - my, value(g));
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
        sxv += x * v;
        syv += y * v;
        sv += v;
    }
    let det = sxx * syy - sxy * sxy;
    if det.abs() <= 1e-12 * (sxx * syy).max(f64::MIN_POSITIVE) {
        return None;
    }
    let p = (sxv * syy - syv * sxy) / det;
    let q = (syv * sxx - sxv * sxy) / det;
    let r = sv / n - p * mx - q * my;
    Some([p, q, r])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fit_through_exact_points_is_exact_and_points_in_a_line_have_none() {
        // 2 units a pixel east, 3 south, from (100, 500).
        let at = |x: f64, y: f64| ((x, y), (100.0 + 2.0 * x, 500.0 - 3.0 * y));
        let pts = [at(0.0, 0.0), at(10.0, 0.0), at(10.0, 20.0), at(0.0, 20.0)];
        let [a, b, c] = solve(&pts, |g| g.0).unwrap();
        let [d, e, f] = solve(&pts, |g| g.1).unwrap();
        for (got, want) in [a, b, c, d, e, f].iter().zip([2.0, 0.0, 100.0, 0.0, -3.0, 500.0]) {
            assert!((got - want).abs() < 1e-9, "{got} for {want}");
        }
        assert!(solve(&[at(0.0, 0.0), at(1.0, 1.0), at(2.0, 2.0)], |g| g.0).is_none());
        assert!(super::super::is_pdf_name("/d/Map.PDF") && !super::super::is_pdf_name("map.pdf.tif"));
    }

    /// A one-page PDF of `media` points with a blue square drawn, its page dictionary given
    /// `extra` (a `/VP`, say), with a correct cross-reference table.
    fn tiny_pdf(media: &str, extra: &str) -> Vec<u8> {
        pdf_of(media, extra, b"0 0 1 rg 0 0 10 10 re f", &[])
    }

    /// A one-page PDF of `media` points drawing `content`, its page dictionary given `extra`, and
    /// objects `more` numbered from 5, with a correct cross-reference table.
    fn pdf_of(media: &str, extra: &str, content: &[u8], more: &[Vec<u8>]) -> Vec<u8> {
        let mut objects = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [{media}] /Contents 4 0 R {extra} >>").into_bytes(),
            stream("", content),
        ];
        objects.extend_from_slice(more);
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for a in at {
            out.extend_from_slice(format!("{a:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes());
        out
    }

    /// A PDF of these objects, numbered from 1 (the first its catalog), with a correct
    /// cross-reference table.
    fn build(objects: &[String]) -> Vec<u8> {
        let mut out = String::from("%PDF-1.7\n");
        let mut at = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            at.push(out.len());
            out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let xref = out.len();
        out.push_str(&format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1));
        for a in at {
            out.push_str(&format!("{a:010} 00000 n \n"));
        }
        out.push_str(&format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1));
        out.into_bytes()
    }

    /// A stream object of dictionary entries `dict` holding `data`.
    fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        let mut o = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        o.extend_from_slice(data);
        o.extend_from_slice(b"\nendstream");
        o
    }

    /// A 72 × 36 point page drawing image object 5, of dictionary entries `dict` and `data`, by
    /// `content`.
    fn image_page(dict: &str, data: &[u8], content: &[u8]) -> Vec<u8> {
        let image = stream(&format!("/Type /XObject /Subtype /Image {dict}"), data);
        pdf_of("0 0 72 36", "/Resources << /XObject << /Im0 5 0 R >> >>", content, &[image])
    }

    /// A 72 × 36 point page showing text in font object 5, of dictionary `font`, by `content`.
    fn text_page(font: &str, content: &[u8]) -> Vec<u8> {
        pdf_of("0 0 72 36", "/Resources << /Font << /F1 5 0 R >> >>", content, &[font.as_bytes().to_vec()])
    }

    #[test]
    fn what_cant_be_drawn_is_said_with_how_often() {
        // An image whose JPEG data is junk, drawn once and then twice: left blank, and said with
        // the times it is drawn.
        let junk = "/Width 8 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
        let once = b"q 72 0 0 36 0 0 cm /Im0 Do Q";
        let image = "an image or its mask can't be decoded: the image is left blank, or drawn without its mask";
        let r = read_bytes("x", image_page(junk, b"not a jpeg at all", once), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [format!("{image} (once)")]);
        assert_eq!(r.lost[0].loss, Some(crate::loss::LossCode::DroppedPdfAppearance));
        let twice = b"q 36 0 0 36 0 0 cm /Im0 Do Q q 36 0 0 36 36 0 cm /Im0 Do Q";
        let r = read_bytes("x", image_page(junk, b"not a jpeg at all", twice), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [format!("{image} (2 times)")]);
        // A sound image whose soft mask is junk: drawn without the mask, and said the same way.
        let red = [255u8, 0, 0].repeat(4);
        let masked =
            stream("/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R", &red);
        let mask = stream(
            "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode",
            b"junk",
        );
        let r =
            read_bytes("x", pdf_of("0 0 72 36", "/Resources << /XObject << /Im0 5 0 R >> >>", once, &[masked, mask]), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [format!("{image} (once)")]);
        // A font of a kind that doesn't exist, chosen once and then twice: its text drawn in a
        // stand-in, and said with the times it is chosen, shown or not.
        let nonsense = "<< /Type /Font /Subtype /Nonsense /BaseFont /Bogus >>";
        let font = "a font that can't be read is chosen: its text may be drawn in a stand-in font, or not drawn";
        let r = read_bytes("x", text_page(nonsense, b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET"), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [format!("{font} (once)")]);
        assert_eq!(r.lost[0].loss, Some(crate::loss::LossCode::ApproximatedPdfFont));
        let r = read_bytes("x", text_page(nonsense, b"BT /F1 12 Tf 5 10 Td (Hi) Tj /F1 9 Tf ET"), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [format!("{font} (2 times)")]);
        // A font not in the file (no program, not one of the standard 14): drawn in a stand-in,
        // and named.
        let arial = "<< /Type /Font /Subtype /TrueType /BaseFont /Arial,Bold /Encoding /WinAnsiEncoding >>";
        let r = read_bytes("x", text_page(arial, b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET"), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), ["fonts not in the file are drawn in a stand-in font: Arial,Bold"]);
        // An annotation whose appearance can't be found: left out, and said.
        let annot = "/Annots [<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /AP << /D 9 >> >>]";
        let r = read_bytes("x", tiny_pdf("0 0 72 36", annot), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), ["an annotation whose appearance can't be found is left out (once)"]);
        // The same kinds, drawable: nothing said. Helvetica, one of the standard 14, isn't a
        // stand-in for anything.
        let r =
            read_bytes("x", image_page("/Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8", &red, once), None, true).unwrap();
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        assert_eq!((r.bands[0].data[150 * 37 + 75], r.bands[1].data[150 * 37 + 75]), (255.0, 0.0));
        let helvetica = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
        let r = read_bytes("x", text_page(helvetica, b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET"), None, true).unwrap();
        assert!(r.lost.is_empty(), "{:?}", r.lost);
    }

    #[test]
    fn an_ogc_lgidict_page_says_its_coordinates_arent_read() {
        let lgi = "<< /Type /LGIDict /Version (2.1) /CTM [(0.0277777778) (0) (0) (0.0277777778) (10) (40)] \
                   /Projection << /Type /Projection /ProjectionType (GEOGRAPHIC) /Datum (WGE) >> >>";
        for extra in [format!("/LGIDict [{lgi}]"), format!("/LGIDict {lgi}")] {
            let r = read_bytes("lgi", tiny_pdf("0 0 72 36", &extra), None, true).unwrap();
            assert!(!r.georeferenced, "{extra}");
            assert_eq!(
                r.lost.texts().collect::<Vec<_>>(),
                ["its coordinates are in a form RustGIS doesn't read (OGC /LGIDict): it opens without coordinates"]
            );
            assert_eq!(r.lost[0].loss, Some(crate::loss::LossCode::DroppedPlacement));
            // Opened as a scan, nothing is said.
            let r = read_bytes("lgi", tiny_pdf("0 0 72 36", &extra), None, false).unwrap();
            assert!(r.lost.is_empty(), "{:?}", r.lost);
        }
        // An entry that gives no map frames (`null`, an empty array): nothing said.
        for none in ["/LGIDict null", "/LGIDict []", "/LGIDict [null]"] {
            let r = read_bytes("lgi", tiny_pdf("0 0 72 36", none), None, true).unwrap();
            assert!(!r.georeferenced && r.lost.is_empty(), "{none}: {:?}", r.lost);
        }
        // An ISO viewport beside it places the page; the other's frames, which may place
        // something else, are said as left out.
        let both = format!("/LGIDict {lgi} {}", geo("/Type /GEOGCS /EPSG 4326"));
        let r = read_bytes("lgi", tiny_pdf("0 0 72 36", &both), None, true).unwrap();
        assert!(r.georeferenced, "{:?}", r.lost);
        assert_eq!(
            r.lost.texts().collect::<Vec<_>>(),
            ["its map frames in a form RustGIS doesn't read (OGC /LGIDict) are left out: it is placed by its ISO viewport"]
        );
        assert_eq!(r.lost[0].loss, Some(crate::loss::LossCode::DroppedPlacement));
        // The viewport alone: nothing said.
        let r = read_bytes("lgi", tiny_pdf("0 0 72 36", &geo("/Type /GEOGCS /EPSG 4326")), None, true).unwrap();
        assert!(r.georeferenced && r.lost.is_empty(), "{:?}", r.lost);
        // One that can't be used (it gives no system): both are said.
        let both = format!("/LGIDict {lgi} {}", geo("/Type /GEOGCS"));
        let r = read_bytes("lgi", tiny_pdf("0 0 72 36", &both), None, true).unwrap();
        assert!(!r.georeferenced && r.lost.len() == 2, "{:?}", r.lost);
        assert!(r.lost[0].starts_with("1 map frame has coordinates that can't be used"), "{:?}", r.lost);
        assert!(r.lost[1].contains("(OGC /LGIDict)"), "{:?}", r.lost);
    }

    #[test]
    fn a_utf16_coordinate_system_is_read() {
        let hex16 = |s: &str| format!("<FEFF{}>", s.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>());
        // As RustGIS writes a GeoPDF of a `local:10,45` map: its label has degree signs, so its
        // text is UTF-16, and it has no EPSG code to fall back on.
        let def = "+proj=aeqd +lat_0=45 +lon_0=10 +x_0=0 +y_0=0 +datum=WGS84 +units=m +no_defs";
        let own = wkt::proj4_to_wkt(def, "Local (10.00°, 45.00°)").unwrap();
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&format!("/Type /PROJCS /WKT {}", hex16(&own)))), None, true).unwrap();
        assert!(r.georeferenced, "{:?}", r.lost);
        let e = r.extent();
        assert!(e.min_x < e.max_x && e.min_y < e.max_y, "{e:?}");
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        // The same with an odd last byte: placed, and what couldn't be read said.
        let odd = hex16(&own).replace('>', "00>");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&format!("/Type /PROJCS /WKT {odd}"))), None, true).unwrap();
        assert!(r.georeferenced, "{:?}", r.lost);
        assert_eq!(
            r.lost.texts().collect::<Vec<_>>(),
            ["1 character of its coordinate system's text (/WKT) couldn't be read: replaced or left out"]
        );
        assert_eq!(r.lost.into_vec()[0].loss, Some(crate::loss::LossCode::ChangedEncoding));
        // Ending in a NUL, as C ends a string, in UTF-16 or without a mark: placed, nothing said.
        let ascii = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        let hex = |b: &[u8]| b.iter().map(|c| format!("{c:02X}")).collect::<String>();
        for wkt in [hex16(&own).replace('>', "0000>"), format!("<{}00>", hex(ascii.as_bytes())), format!("<{}0000>", hex(ascii.as_bytes()))]
        {
            let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&format!("/Type /PROJCS /WKT {wkt}"))), None, true).unwrap();
            assert!(r.georeferenced && r.lost.is_empty(), "{wkt}: {:?}", r.lost);
        }
        assert_eq!(text_string(b"GEO\0\0"), ("GEO".into(), 0));
        assert_eq!(text_string(&[0xFE, 0xFF, 0, b'G', 0, 0]), ("G".into(), 0));
        // A NUL inside the text is still not a character of PDFDocEncoding.
        assert_eq!(text_string(b"G\0O"), ("G\u{FFFD}O".into(), 1));
        // Text strings in their other forms, and what each couldn't read.
        let read = |b: &[u8]| text_string(b);
        // ISO 32000-2 § 7.9.2.2 marks UTF-16 only with FE FF: FF FE is PDFDocEncoding's ÿþ.
        assert_eq!(read(&[0xFF, 0xFE, b'G']), ("ÿþG".into(), 0));
        assert_eq!(read(&[0xFE, 0xFF, 0, b'G', 0, 0xB0]), ("G°".into(), 0));
        assert_eq!(read(&[0xEF, 0xBB, 0xBF, b'G', 0xC2, 0xB0]), ("G°".into(), 0));
        assert_eq!(read(&[b'G', 0xC2, 0xB0]), ("G°".into(), 0));
        assert_eq!(read(&[b'G', 0xB0]), ("G°".into(), 0));
        // An odd last byte, a lone surrogate, and bytes that aren't UTF-8 after its mark.
        assert_eq!(read(&[0xFE, 0xFF, 0, b'G', 0]), ("G".into(), 1));
        assert_eq!(read(&[0xFE, 0xFF, 0xD8, 0x00, 0, b'G']), ("\u{FFFD}G".into(), 1));
        assert_eq!(read(&[0xEF, 0xBB, 0xBF, b'G', 0xFF]), ("G\u{FFFD}".into(), 1));
        // Language escapes (a language, or a language and a country) are taken out, and what is
        // in them isn't counted. A mark that begins none is taken out and counted, and the text
        // after it kept.
        let utf16 = |s: &str| -> Vec<u8> { [0xFE, 0xFF].into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect() };
        assert_eq!(read(&utf16("a\u{1B}en\u{1B}b\u{1B}deCH\u{1B}c")), ("abc".into(), 0));
        assert_eq!(read(&utf16("a\u{1B}en")), ("aen".into(), 1));
        assert_eq!(read(&utf16("a\u{1B}e1\u{1B}b")), ("ae1b".into(), 2));
        // Without a mark and not UTF-8: PDFDocEncoding, as ISO 32000-1 Table D.2 gives it (0x80 a
        // bullet, 0xA0 the euro sign, 0x18 a breve), and a byte it defines no character for
        // (0xAD) replaced.
        assert_eq!(read(&[b'G', 0xFF, 0xE9, 0x80, 0xA0, 0x18, 0xAD]), ("Gÿé•€˘\u{FFFD}".into(), 1));
        // Without a mark and UTF-8: the bytes below 0x80 are still PDFDocEncoding's, so 0x18 is a
        // breve and 0x7F, which it defines no character for, is replaced and counted, beside
        // UTF-8's own characters; tab, line feed and carriage return are kept.
        assert_eq!(read(b"G\x18"), ("G\u{02D8}".into(), 0));
        assert_eq!(read(b"G\x7F"), ("G\u{FFFD}".into(), 1));
        assert_eq!(read(&[b'G', 0x18, 0xC2, 0xB0]), ("G\u{02D8}°".into(), 0));
        assert_eq!(read(b"a\tb\nc\r"), ("a\tb\nc\r".into(), 0));
    }

    #[test]
    fn a_coordinate_systems_unreadable_text_is_said_with_what_placed_the_page() {
        let ascii = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        // UTF-16 with an odd last byte.
        let odd = format!("<FEFF{}00>", ascii.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>());
        let note = "1 character of its coordinate system's text (/WKT) couldn't be read: replaced or left out";
        // The text alone places the page: said.
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&format!("/Type /GEOGCS /WKT {odd}"))), None, true).unwrap();
        assert!(r.georeferenced && r.lost.texts().eq([note]), "{:?}", r.lost);
        // A code it gives no other shift or body than places it: the text, read to choose the
        // code, is said with that.
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&format!("/Type /GEOGCS /EPSG 4326 /WKT {odd}"))), None, true).unwrap();
        assert!(r.georeferenced && r.lost.texts().eq([note]), "{:?}", r.lost);
        let invalid = geo("/Type /GEOGCS /WKT <FEFF00>");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &invalid), None, true).unwrap();
        assert!(!r.georeferenced);
        assert!(r.lost.iter().any(|n| n.loss == Some(crate::loss::LossCode::ChangedEncoding)));
        // Clean text, with a code or without: nothing said.
        let clean = format!("<FEFF{}>", ascii.encode_utf16().map(|u| format!("{u:04X}")).collect::<String>());
        for gcs in [format!("/Type /GEOGCS /WKT {clean}"), format!("/Type /GEOGCS /EPSG 4326 /WKT {clean}")] {
            let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&gcs)), None, true).unwrap();
            assert!(r.georeferenced && r.lost.is_empty(), "{:?}", r.lost);
        }
    }

    /// A vertical system after the coordinate system's text (#4785), or a compound system's
    /// (#4859), is said as not kept, whether the text or the code beside it places the page; without
    /// one, nothing is said.
    #[test]
    fn a_vertical_system_after_the_coordinate_system_is_said() {
        let wgs84 = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        let heights =
            r#",VERTCS["EGM96_Geoid",VDATUM["EGM96_Geoid"],PARAMETER["Vertical_Shift",0.0],PARAMETER["Direction",1.0],UNIT["Meter",1.0]]"#;
        for code in ["", "/EPSG 4326 "] {
            let compound =
                format!(r#"COMPD_CS["WGS 84 + EGM96",{wgs84},VERT_CS["EGM96_Geoid",VERT_DATUM["EGM96_Geoid",2005],UNIT["Meter",1.0]]]"#);
            for (text, said) in [(format!("{wgs84}{heights}"), 1), (compound, 1), (wgs84.to_string(), 0)] {
                let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&format!("/Type /GEOGCS {code}/WKT ({text})"))), None, true).unwrap();
                let dropped = r.lost.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).count();
                assert!(r.georeferenced && dropped == said, "{code}{text}: {:?}", r.lost);
            }
        }
    }

    /// The font search looks at Cancel as it starts, so a short page with no streams queued stops
    /// too; without Cancel it runs (#2352).
    #[test]
    fn the_font_search_stops_on_cancel_however_short_the_page() {
        let pdf = text_page("<< /Type /Font /Subtype /TrueType /BaseFont /Arial /Encoding /WinAnsiEncoding >>", b"BT /F1 12 Tf (a) Tj ET");
        let loaded = Pdf::new(pdf).unwrap();
        let pages = loaded.pages();
        let page = pages.first().unwrap();
        assert!(substituted_fonts(page, 1 << 20, 1000).is_ok());
        let stop = Arc::new(AtomicBool::new(true));
        let _stopped = crate::progress::also_stop_when(Arc::clone(&stop));
        assert!(matches!(substituted_fonts(page, 1 << 20, 1000), Err(DataError::Cancelled)));
    }

    /// No more forms are kept to look at than are looked at in all: past that the search stops,
    /// and says so (#2352).
    #[test]
    fn the_font_search_keeps_no_more_forms_than_it_looks_at() {
        let forms = FONT_SEARCH_STREAMS + 5;
        let names: String = (0..forms).map(|i| format!("/X{i} {} 0 R ", i + 5)).collect();
        let draws: String = (0..forms).map(|i| format!("/X{i} Do ")).collect();
        let form = stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1]", b"");
        let pdf = pdf_of("0 0 72 36", &format!("/Resources << /XObject << {names} >> >>"), draws.as_bytes(), &vec![form; forms]);
        let loaded = Pdf::new(pdf).unwrap();
        let pages = loaded.pages();
        let found = substituted_fonts(pages.first().unwrap(), 1 << 24, 1_000_000).unwrap();
        assert!(found.stopped && found.seen.len() <= FONT_SEARCH_STREAMS, "{}", found.seen.len());
        // As many as it looks at: all of them, and not stopped.
        let pdf = pdf_of(
            "0 0 72 36",
            "/Resources << /XObject << /X0 5 0 R >> >>",
            b"/X0 Do",
            &[stream("/Type /XObject /Subtype /Form /BBox [0 0 1 1]", b"")],
        );
        let loaded = Pdf::new(pdf).unwrap();
        let pages = loaded.pages();
        let found = substituted_fonts(pages.first().unwrap(), 1 << 24, 1_000_000).unwrap();
        assert!(!found.stopped && found.seen.len() == 1);
    }

    #[test]
    fn fonts_not_in_the_file_are_named_where_they_are_chosen() {
        let notice = |names: &str| format!("fonts not in the file are drawn in a stand-in font: {names}");
        let arial = "<< /Type /Font /Subtype /TrueType /BaseFont /Arial,Bold /Encoding /WinAnsiEncoding >>";
        let helvetica = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";
        // Text in Helvetica (a standard font) with Arial in the resources but never chosen:
        // nothing said of Arial.
        let unused = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>",
            b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET",
            &[helvetica.as_bytes().to_vec(), arial.as_bytes().to_vec()],
        );
        let r = read_bytes("x", unused, None, true).unwrap();
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        // Two spellings of one font, both chosen: named once.
        let mt = "<< /Type /Font /Subtype /TrueType /BaseFont /ABCDEF+Arial-BoldMT /Encoding /WinAnsiEncoding >>";
        let both = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>",
            b"BT /F1 12 Tf 5 10 Td (Hi) Tj /F2 12 Tf (there) Tj ET",
            &[arial.as_bytes().to_vec(), mt.as_bytes().to_vec()],
        );
        let r = read_bytes("x", both, None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [notice("Arial,Bold")]);
        // Chosen only inside an annotation's appearance, a soft-mask group or a tiling pattern:
        // named.
        let text = b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET";
        let with_font =
            |kind: &str| format!("/Type /XObject /Subtype /Form /BBox [0 0 72 36] /Resources << /Font << /F1 6 0 R >> >> {kind}");
        let font = arial.as_bytes().to_vec();
        let appearance = stream(&with_font(""), text);
        let annotated = pdf_of(
            "0 0 72 36",
            "/Annots [<< /Type /Annot /Subtype /Square /Rect [0 0 72 36] /AP << /N 5 0 R >> >>]",
            b"",
            &[appearance, font.clone()],
        );
        assert_eq!(read_bytes("x", annotated, None, true).unwrap().lost.texts().collect::<Vec<_>>(), [notice("Arial,Bold")]);
        let group = stream(&with_font("/Group << /S /Transparency /CS /DeviceGray >>"), text);
        let masked = pdf_of(
            "0 0 72 36",
            "/Resources << /ExtGState << /G0 << /SMask << /S /Luminosity /G 5 0 R >> >> >> >>",
            b"/G0 gs 0 0 1 rg 0 0 10 10 re f",
            &[group, font.clone()],
        );
        assert_eq!(read_bytes("x", masked, None, true).unwrap().lost.texts().collect::<Vec<_>>(), [notice("Arial,Bold")]);
        let tile = stream(
            "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 72 36] /XStep 72 /YStep 36 \
             /Resources << /Font << /F1 6 0 R >> >>",
            text,
        );
        let patterned =
            pdf_of("0 0 72 36", "/Resources << /Pattern << /P0 5 0 R >> >>", b"/Pattern cs /P0 scn 0 0 72 36 re f", &[tile, font.clone()]);
        assert_eq!(read_bytes("x", patterned, None, true).unwrap().lost.texts().collect::<Vec<_>>(), [notice("Arial,Bold")]);
        let type3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                     /CharProcs << /H 6 0 R >> /Encoding << /Differences [72 /H] >> /FirstChar 72 /LastChar 72 /Widths [1000] \
                     /Resources << /Font << /F1 7 0 R >> >> >>";
        let glyph = stream("", b"1000 0 d0 BT /F1 500 Tf 0 0 Td (x) Tj ET");
        let glyphs = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /T3 5 0 R >> >>",
            b"BT /T3 12 Tf 5 10 Td (H) Tj ET",
            &[type3.as_bytes().to_vec(), glyph, font],
        );
        // Chosen inside a Type 3 font's glyph: not named, as its glyphs aren't decoded for the
        // search (a bound on its work), but said as maybe.
        assert_eq!(
            read_bytes("x", glyphs, None, true).unwrap().lost,
            ["fonts not in the file may be drawn in a stand-in font (inside Type 3 fonts, whose glyphs aren't looked through)"]
        );
        // A stand-in named beside a Type 3 font: named, and said that there may be others.
        let both = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /T3 5 0 R /F2 7 0 R >> >>",
            b"BT /T3 12 Tf 5 10 Td (H) Tj /F2 12 Tf (a) Tj ET",
            &[type3.as_bytes().to_vec(), stream("", b"1000 0 d0"), arial.as_bytes().to_vec()],
        );
        assert_eq!(
            read_bytes("x", both, None, true).unwrap().lost.texts().collect::<Vec<_>>(),
            [notice("Arial,Bold (perhaps others, inside Type 3 fonts)")]
        );
        // The stand-in alone: named, with nothing more.
        let alone =
            pdf_of("0 0 72 36", "/Resources << /Font << /F2 5 0 R >> >>", b"BT /F2 12 Tf 5 10 Td (a) Tj ET", &[arial.as_bytes().to_vec()]);
        assert_eq!(read_bytes("x", alone, None, true).unwrap().lost.texts().collect::<Vec<_>>(), [notice("Arial,Bold")]);
        assert_eq!(font_key("Arial,Bold"), font_key("Arial-BoldMT"));
        assert_eq!(font_key("TimesNewRomanPSMT"), font_key("TimesNewRoman"));
        assert_eq!(font_key("TimesNewRomanPS"), font_key("TimesNewRoman"));
        assert_ne!(font_key("Arial"), font_key("TimesNewRoman"));
    }

    /// A font `hayro` draws in a stand-in is named however it comes to: its program in the file
    /// can't be loaded, it has no name, or `Tf` names one the resources don't have. A program
    /// `hayro` loads, a named standard font, and a Type 3 font without twins say nothing (#2352).
    #[test]
    fn stand_ins_without_a_missing_program_are_named() {
        let stand_in = |names: &str| format!("fonts not in the file are drawn in a stand-in font: {names}");
        let descriptor = |file: &str| {
            format!(
                "<< /Type /FontDescriptor /FontName /Arial /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 \
                 /Descent -200 /CapHeight 700 /StemV 80 {file} >>"
            )
        };
        let text = b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET";
        let page_with = |font: &str, more: &[Vec<u8>]| {
            let mut objects = vec![font.as_bytes().to_vec()];
            objects.extend_from_slice(more);
            pdf_of("0 0 72 36", "/Resources << /Font << /F1 5 0 R >> >>", text, &objects)
        };
        // A TrueType program that is junk: hayro draws a stand-in, said.
        let junk = stream("", b"not a font program at all");
        let font = format!("<< /Type /Font /Subtype /TrueType /BaseFont /Arial /FontDescriptor {} >>", descriptor("/FontFile2 6 0 R"));
        let r = read_bytes("x", page_with(&font, &[junk]), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [stand_in("Arial (its program in the file can't be read)")]);
        // A Type 1 program hayro loads (its own Helvetica's): nothing said.
        let (program, _) = hayro::hayro_interpret::font::StandardFont::Helvetica.get_font_data();
        let program = stream("", (*program).as_ref());
        let font = format!("<< /Type /Font /Subtype /Type1 /BaseFont /Arial /FontDescriptor {} >>", descriptor("/FontFile 6 0 R"));
        let pdf = page_with(&font, &[program]);
        let loaded = Pdf::new(pdf.clone()).unwrap();
        let pages = loaded.pages();
        let dict = pages.first().unwrap().resources().fonts.get::<Dict<'_>>(b"F1".as_slice()).unwrap();
        assert!(!program_rejected(&dict));
        assert!(read_bytes("x", pdf, None, true).unwrap().lost.is_empty());
        // That program shared by a TrueType font, which needs one of its own kind: each font is
        // checked for itself, so the second is named though the first loads it.
        let shared = |second: &str| {
            let first = format!("<< /Type /Font /Subtype /Type1 /BaseFont /Arial /FontDescriptor {} >>", descriptor("/FontFile 7 0 R"));
            let second =
                format!("<< /Type /Font /Subtype {second} /BaseFont /Verdana /FontDescriptor {} >>", descriptor("/FontFile 7 0 R"));
            let program = stream("", (*hayro::hayro_interpret::font::StandardFont::Helvetica.get_font_data().0).as_ref());
            pdf_of(
                "0 0 72 36",
                "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>",
                b"BT /F1 12 Tf 5 10 Td (Hi) Tj /F2 12 Tf (Ho) Tj ET",
                &[first.into_bytes(), second.into_bytes(), program],
            )
        };
        let loaded = Pdf::new(shared("/TrueType")).unwrap();
        let pages = loaded.pages();
        let second = pages.first().unwrap().resources().fonts.get::<Dict<'_>>(b"F2".as_slice()).unwrap();
        assert!(program_rejected(&second));
        assert_eq!(search(shared("/TrueType"), 1 << 20, 1000).0, ["Verdana (its program in the file can't be read)"]);
        assert!(search(shared("/Type1"), 1 << 20, 1000).0.is_empty());
        // A descriptor with two programs: both stored sizes are spent before either is loaded, as
        // which one hayro loads isn't known here; past the bytes left the search stops instead.
        let big = stream("", &[0u8; 4096]);
        let font = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Arial /FontDescriptor {} >>",
            descriptor("/FontFile 6 0 R /FontFile3 7 0 R")
        );
        let two = page_with(&font, &[stream("", b"x"), big]);
        let (names, stopped, ..) = search(two.clone(), 2048, 1000);
        assert!(names.is_empty() && stopped, "{names:?}");
        let (_, stopped, ..) = search(two, 1 << 20, 1000);
        assert!(!stopped);
        // Forty fonts of one kind sharing one program: it is loaded once, for all of them, and
        // its size spent once, so a budget of twice it is enough (all load it: nothing named).
        let program = (*hayro::hayro_interpret::font::StandardFont::Helvetica.get_font_data().0).as_ref().to_vec();
        let many = |shared: bool| {
            let n = 40;
            let names: String = (0..n).map(|i| format!("/F{i} {} 0 R ", i + 5)).collect();
            let text: String = (0..n).map(|i| format!("/F{i} 12 Tf (a) Tj ")).collect();
            let mut objects: Vec<Vec<u8>> = (0..n)
                .map(|i| {
                    let file = if shared { n + 5 } else { n + 5 + i };
                    format!(
                        "<< /Type /Font /Subtype /Type1 /BaseFont /Font{i} /FontDescriptor {} >>",
                        descriptor(&format!("/FontFile {file} 0 R"))
                    )
                    .into_bytes()
                })
                .collect();
            for _ in 0..if shared { 1 } else { n } {
                objects.push(stream("", &program));
            }
            pdf_of("0 0 72 36", &format!("/Resources << /Font << {names} >> >>"), format!("BT {text} ET").as_bytes(), &objects)
        };
        let loads = |pdf: Vec<u8>, bytes: usize| {
            let pdf = Pdf::new(pdf).unwrap();
            let pages = pdf.pages();
            let found = substituted_fonts(pages.first().unwrap(), bytes, 1000).unwrap();
            (found.names.len(), found.stopped, found.programs.len())
        };
        assert_eq!(loads(many(true), 2 * program.len() + 4096), (0, false, 1));
        // Forty fonts each with a copy of it: each is a load of its own, spent from the budget
        // with the decode that learns its size, which stops the search after two.
        let (named, stopped, loaded) = loads(many(false), 4 * program.len() + 4096);
        assert!(named == 0 && stopped && loaded == 2, "{loaded}");
        // Less than the program itself: stopped before loading it.
        assert_eq!(loads(many(true), program.len() / 2), (0, true, 0));
        // A TrueType font without a /BaseFont, not in the file: named as such.
        let r = read_bytes("x", page_with("<< /Type /Font /Subtype /TrueType /Encoding /WinAnsiEncoding >>", &[]), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [stand_in("a font without a name")]);
        // Tf naming a font the resources don't have: drawn in Helvetica, said.
        let missing = pdf_of("0 0 72 36", "/Resources << /Font << >> >>", b"BT /F9 12 Tf 5 10 Td (Hi) Tj ET", &[]);
        assert_eq!(
            read_bytes("x", missing, None, true).unwrap().lost.texts().collect::<Vec<_>>(),
            [stand_in("/F9 (not in its resources)")]
        );
        // One whose name isn't UTF-8 (Shift-JIS): written with `#` and hex, as a PDF name is.
        let missing = pdf_of("0 0 72 36", "/Resources << /Font << >> >>", b"BT /#82#A0 12 Tf 5 10 Td (Hi) Tj ET", &[]);
        assert_eq!(
            read_bytes("x", missing, None, true).unwrap().lost.texts().collect::<Vec<_>>(),
            [stand_in("/#82#A0 (not in its resources)")]
        );
        // An OpenType font not in the file is drawn in a stand-in, as a TrueType one is (`hayro`
        // loads both with its TrueType loader).
        let open_type = "<< /Type /Font /Subtype /OpenType /BaseFont /Arial /Encoding /WinAnsiEncoding >>";
        let r = read_bytes("x", page_with(open_type, &[]), None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [stand_in("Arial")]);
        // Helvetica named: nothing.
        let r = read_bytes("x", page_with("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>", &[]), None, true).unwrap();
        assert!(r.lost.is_empty(), "{:?}", r.lost);
    }

    /// Font programs in the file are each loaded once to see whether `hayro` reads them, at most
    /// [`FONT_SEARCH_PROGRAMS`] and within the bytes left: past those the search stops, and says a
    /// stand-in may be drawn (#2352).
    #[test]
    fn many_font_programs_stop_the_search() {
        let (program, _) = hayro::hayro_interpret::font::StandardFont::Helvetica.get_font_data();
        let program: &[u8] = (*program).as_ref();
        let pdf_with = |fonts: usize| {
            // Font i is object 5 + 2i, its program 6 + 2i; F0 is Helvetica, not in the file, so hayro
            // asks for a font it carries and the search runs.
            let mut objects = Vec::new();
            let mut names = String::from("/F0 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> ");
            let mut content = String::from("BT /F0 12 Tf (a) Tj ");
            for i in 0..fonts {
                let (font, file) = (5 + 2 * i, 6 + 2 * i);
                objects.push(
                    format!(
                        "<< /Type /Font /Subtype /Type1 /BaseFont /Embedded{i} /FontDescriptor << /Type /FontDescriptor \
                         /FontName /Embedded{i} /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 \
                         /CapHeight 700 /StemV 80 /FontFile {file} 0 R >> >>"
                    )
                    .into_bytes(),
                );
                objects.push(stream("", program));
                names.push_str(&format!("/E{i} {font} 0 R "));
                content.push_str(&format!("/E{i} 12 Tf (a) Tj "));
            }
            content.push_str("ET");
            pdf_of("0 0 72 36", &format!("/Resources << /Font << {names}>> >>"), content.as_bytes(), &objects)
        };
        // Within the limit: each loaded, none rejected, nothing said.
        let (names, stopped, ..) = search(pdf_with(3), 1 << 30, 1_000_000);
        assert!(names.is_empty() && !stopped, "{names:?}");
        // Bytes for one program only: the search stops before loading the next.
        let (_, stopped, ..) = search(pdf_with(3), program.len() + 10, 1_000_000);
        assert!(stopped);
        // Past the most programs loaded: stopped, and a stand-in said as maybe.
        let many = pdf_with(FONT_SEARCH_PROGRAMS + 1);
        let (names, stopped, ..) = search(many.clone(), 1 << 30, 1_000_000);
        assert!(names.is_empty() && stopped, "{names:?}");
        assert_eq!(
            read_bytes("x", many, None, true).unwrap().lost,
            ["fonts not in the file may be drawn in a stand-in font (the search for them stopped early)"]
        );
    }

    /// Fonts that differ only in their first character share one program but are each loaded,
    /// and `hayro` decodes the program again on each load: each load spends what the program
    /// decodes to, not its stored size, so a small program that inflates far can't be loaded
    /// over and over within the bytes left.
    #[test]
    fn each_load_of_a_shared_program_spends_what_it_decodes_to() {
        use std::io::Write as _;
        const INFLATED: usize = 4 << 20;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        encoder.write_all(&vec![0u8; INFLATED]).unwrap();
        let deflated = encoder.finish().unwrap();
        assert!(deflated.len() < INFLATED / 100, "{}", deflated.len());
        // The program is object 5, font i object 6 + i, each with its own /FirstChar.
        let fonts = 64;
        let mut objects = vec![stream("/Filter /FlateDecode", &deflated)];
        let (mut names, mut content) = (String::new(), String::from("BT "));
        for i in 0..fonts {
            objects.push(
                format!(
                    "<< /Type /Font /Subtype /Type1 /BaseFont /Shared /FirstChar {i} /LastChar {i} /Widths [500] /FontDescriptor \
                     << /Type /FontDescriptor /FontName /Shared /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 \
                     /Descent -200 /CapHeight 700 /StemV 80 /FontFile 5 0 R >> >>"
                )
                .into_bytes(),
            );
            names.push_str(&format!("/E{i} {} 0 R ", 6 + i));
            content.push_str(&format!("/E{i} 12 Tf (a) Tj "));
        }
        content.push_str("ET");
        let pdf = pdf_of("0 0 72 36", &format!("/Resources << /Font << {names}>> >>"), content.as_bytes(), &objects);
        let pdf = Pdf::new(pdf).unwrap();
        let pages = pdf.pages();
        let budget = 9 * INFLATED;
        let found = substituted_fonts(pages.first().unwrap(), budget, 1_000_000).unwrap();
        // The decode that learns its size and eight loads of 4 MiB spend the 36 MiB; the ninth
        // load stops the search.
        assert_eq!((found.programs.len(), found.bytes_left, found.stopped), (8, 0, true));
        // The program decoded once here, to learn its size.
        assert_eq!(found.program_sizes.values().copied().collect::<Vec<_>>(), [INFLATED]);
    }

    /// A form, soft mask or tiling pattern `hayro` wouldn't draw isn't looked through: a form
    /// without a box, a soft mask of neither luminosity nor alpha (or of luminosity without a
    /// color space for its group), a pattern without steps (#2352).
    #[test]
    fn the_font_search_skips_what_hayro_wont_draw() {
        let arial = b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial /Encoding /WinAnsiEncoding >>".to_vec();
        let text = b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET";
        let names = |pdf: Vec<u8>| search(pdf, 1 << 20, 1000).0.len();
        for (bbox, named) in [("/BBox [0 0 72 36]", 1), ("", 0)] {
            let form = stream(&format!("/Type /XObject /Subtype /Form {bbox} /Resources << /Font << /F1 6 0 R >> >>"), text);
            let pdf = pdf_of("0 0 72 36", "/Resources << /XObject << /X 5 0 R >> >>", b"/X Do", &[form, arial.clone()]);
            assert_eq!(names(pdf), named, "form {bbox}");
        }
        let group = |extra: &str| {
            stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 72 36] /Resources << /Font << /F1 6 0 R >> >> {extra}"), text)
        };
        for (kind, extra, named) in [
            ("/Luminosity", "/Group << /S /Transparency /CS /DeviceGray >>", 1),
            ("/Luminosity", "/Group << /S /Transparency >>", 0),
            ("/Luminosity", "/Group << /S /Transparency /CS /NotAColorSpace >>", 0),
            ("/Luminosity", "/Group << /S /Transparency /CS [/CalGray << /WhitePoint [0.9505 1 1.089] >>] >>", 1),
            ("/Luminosity", "/Group << /S /Transparency /CS [/NotAFamily] >>", 0),
            ("/Luminosity", "/Group << /S /Transparency /CS [/CalGray] >>", 0),
            ("/Alpha", "", 1),
            ("/Other", "", 0),
        ] {
            let pdf = pdf_of(
                "0 0 72 36",
                &format!("/Resources << /ExtGState << /G0 << /SMask << /S {kind} /G 5 0 R >> >> >> >>"),
                b"/G0 gs 0 0 1 rg 0 0 10 10 re f",
                &[group(extra), arial.clone()],
            );
            assert_eq!(names(pdf), named, "soft mask {kind} {extra}");
        }
        for (steps, named) in
            [("/XStep 72 /YStep 36", 1), ("/XStep 0 /YStep 36", 0), ("/XStep 0.001 /YStep 36", 0), ("/XStep 72 /YStep -0.003", 0), ("", 0)]
        {
            let tile = stream(
                &format!(
                    "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 72 36] {steps} /Resources << /Font << /F1 6 0 R >> >>"
                ),
                text,
            );
            let pdf = pdf_of(
                "0 0 72 36",
                "/Resources << /Pattern << /P0 5 0 R >> >>",
                b"/Pattern cs /P0 scn 0 0 72 36 re f",
                &[tile, arial.clone()],
            );
            assert_eq!(names(pdf), named, "pattern {steps}");
        }
    }

    /// A font name holding a control character, as a hostile file can (`#1B` in a PDF name), is
    /// said with that character written as `#` and hex, so the notice can't carry a terminal
    /// escape; a plain name and one in another script read as they are (#2352).
    #[test]
    fn font_names_with_control_characters_are_written_with_hex() {
        let stand_in = |names: &str| format!("fonts not in the file are drawn in a stand-in font: {names}");
        let named = |base: &str| {
            let font = format!("<< /Type /Font /Subtype /TrueType /BaseFont /{base} /Encoding /WinAnsiEncoding >>").into_bytes();
            let pdf = pdf_of("0 0 72 36", "/Resources << /Font << /F1 5 0 R >> >>", b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET", &[font]);
            read_bytes("x", pdf, None, true).unwrap().lost.texts().map(str::to_string).collect::<Vec<_>>()
        };
        // ESC [ 3 1 m (red text), and a C1 control (U+009B, CSI) in UTF-8.
        let escaped = named("Evil#1B#5B31mFont");
        assert_eq!(escaped, [stand_in("Evil#1B[31mFont")]);
        assert!(!escaped.concat().contains('\u{1B}'), "{escaped:?}");
        assert_eq!(named("Evil#C2#9BFont"), [stand_in("Evil#C2#9BFont")]);
        // A name `Tf` gives that the resources don't have, too.
        let missing = pdf_of("0 0 72 36", "/Resources << /Font << >> >>", b"BT /F#1B#5B2J 12 Tf 5 10 Td (Hi) Tj ET", &[]);
        let r = read_bytes("x", missing, None, true).unwrap();
        assert_eq!(r.lost.texts().collect::<Vec<_>>(), [stand_in("/F#1B[2J (not in its resources)")]);
        // Plain, and in another script: as they read.
        assert_eq!(named("Arial"), [stand_in("Arial")]);
        assert_eq!(named("Caf#C3#A9Sans"), [stand_in("CaféSans")]);
        // A `#` of the name itself is written so too, so no two names read alike.
        assert_eq!(name_text(b"A#1B"), "A#231B");
        assert_ne!(name_text(b"A#1B"), name_text(b"A\x1B"));
        assert_eq!(name_text(b"\x82\xA0Gothic"), "#82#A0Gothic");
    }

    /// Names that aren't UTF-8 (Shift-JIS) stay apart, written with `#` and hex as a PDF name
    /// writes them; a composite font is named as its descendant; `MT` comes off only in capitals
    /// (#2352).
    #[test]
    fn font_names_in_other_encodings_and_composites_are_named_apart() {
        let font = |name: &str| format!("<< /Type /Font /Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding >>").into_bytes();
        let pdf = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>",
            b"BT /F1 12 Tf (a) Tj /F2 12 Tf (b) Tj ET",
            &[font("#82#A0Gothic"), font("#82#A2Mincho")],
        );
        assert_eq!(search(pdf, 1 << 20, 1000).0, ["#82#A0Gothic", "#82#A2Mincho"]);
        let composite =
            b"<< /Type /Font /Subtype /Type0 /BaseFont /Arial-Identity-H /Encoding /Identity-H /DescendantFonts [6 0 R] >>".to_vec();
        let descendant = b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Arial /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor << /Type /FontDescriptor /FontName /Arial /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 700 /StemV 80 >> >>".to_vec();
        let pdf = pdf_of("0 0 72 36", "/Resources << /Font << /F1 5 0 R >> >>", b"BT /F1 12 Tf <0001> Tj ET", &[composite, descendant]);
        assert_eq!(search(pdf, 1 << 20, 1000).0, ["Arial"]);
        assert_eq!(font_key("ArialMT"), font_key("Arial"));
        assert_ne!(font_key("FooMt"), font_key("Foo"));
        assert_ne!(font_key("#82#A0Gothic"), font_key("#82#A2Gothic"));
    }

    /// An annotation appearance without a box isn't drawn, so isn't looked at; a font already
    /// counted at the limit of fonts told apart doesn't stop the search (#2352).
    #[test]
    fn the_font_search_skips_boxless_appearances_and_recounts_nothing() {
        let arial = b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial /Encoding /WinAnsiEncoding >>".to_vec();
        let text = b"BT /F1 12 Tf (Hi) Tj ET";
        for (bbox, named) in [("/BBox [0 0 72 36]", 1), ("", 0), ("/BBox [0 0 72]", 0)] {
            let appearance = stream(&format!("/Type /XObject /Subtype /Form {bbox} /Resources << /Font << /F1 6 0 R >> >>"), text);
            let pdf = pdf_of(
                "0 0 72 36",
                "/Annots [<< /Type /Annot /Subtype /Square /Rect [0 0 72 36] /AP << /N 5 0 R >> >>]",
                b"",
                &[appearance, arial.clone()],
            );
            assert_eq!(search(pdf, 1 << 20, 1000).0.len(), named, "{bbox}");
        }
        let mut found = FontSearch::default();
        for i in 0..MISSING_FONTS_COUNTED {
            found.named(format!("Font{i}"));
        }
        found.named("Font0".into());
        assert!(!found.stopped);
        found.named("Another".into());
        assert!(found.stopped);
    }

    /// A font a graphics state chooses (`/Font [font size]`) is named as one `Tf` chooses; a form
    /// without resources of its own is looked at with each drawer's; an annotation without a
    /// rectangle isn't drawn, so isn't looked at (#2352).
    #[test]
    fn the_font_search_follows_graphics_states_inherited_resources_and_rectangles() {
        let notice = "fonts not in the file are drawn in a stand-in font: Arial";
        let arial = b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial /Encoding /WinAnsiEncoding >>".to_vec();
        let helvetica = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec();
        // Chosen by a graphics state: named; the same text by Helvetica's: nothing said.
        let by_state = |font: Vec<u8>| {
            pdf_of("0 0 72 36", "/Resources << /ExtGState << /GS0 << /Font [5 0 R 12] >> >> >>", b"/GS0 gs BT 5 10 Td (Hi) Tj ET", &[font])
        };
        assert_eq!(read_bytes("x", by_state(arial.clone()), None, true).unwrap().lost.texts().collect::<Vec<_>>(), [notice]);
        assert!(read_bytes("x", by_state(helvetica.clone()), None, true).unwrap().lost.is_empty());
        // A size that isn't a number: `hayro` takes no font from it, so none is named.
        let bad_size = pdf_of(
            "0 0 72 36",
            "/Resources << /ExtGState << /GS0 << /Font [5 0 R /Big] >> >> >>",
            b"/GS0 gs BT 5 10 Td (Hi) Tj ET",
            std::slice::from_ref(&arial),
        );
        let lost = read_bytes("x", bad_size, None, true).unwrap().lost;
        assert!(!lost.texts().any(|t| t.contains("Arial")), "{lost:?}");
        // Form X has no resources and chooses F1: the page's F1 is Helvetica, form Y's is Arial.
        let x = stream("/Type /XObject /Subtype /Form /BBox [0 0 72 36]", b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET");
        let y = stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 72 36] /Resources << /Font << /F1 8 0 R >> /XObject << /X 6 0 R >> >>",
            b"/X Do",
        );
        let drawn_by_both = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R >> /XObject << /X 6 0 R /Y 7 0 R >> >>",
            b"/X Do /Y Do",
            &[helvetica.clone(), x.clone(), y, arial.clone()],
        );
        assert_eq!(search(drawn_by_both, 1 << 20, 1000).0, ["Arial"]);
        // Drawn by the page alone: Helvetica only, nothing named.
        let by_page = pdf_of("0 0 72 36", "/Resources << /Font << /F1 5 0 R >> /XObject << /X 6 0 R >> >>", b"/X Do", &[helvetica, x]);
        assert!(search(by_page, 1 << 20, 1000).0.is_empty());
        // An annotation's appearance choosing Arial: looked at with a rectangle, not without one.
        let with_font =
            stream("/Type /XObject /Subtype /Form /BBox [0 0 72 36] /Resources << /Font << /F1 6 0 R >> >>", b"BT /F1 12 Tf (Hi) Tj ET");
        for (rect, named) in [("/Rect [0 0 72 36]", 1), ("", 0), ("/Rect [0 0 72]", 0)] {
            let pdf = pdf_of(
                "0 0 72 36",
                &format!("/Annots [<< /Type /Annot /Subtype /Square {rect} /AP << /N 5 0 R >> >>]"),
                b"",
                &[with_font.clone(), arial.clone()],
            );
            assert_eq!(search(pdf, 1 << 20, 1000).0.len(), named, "{rect}");
        }
    }

    /// The font search follows what `hayro` draws: not a hidden annotation or one not for the
    /// screen, of an appearance with states only the one `/AS` names (else `Off`), and a tiling
    /// pattern without resources of its own with none (#2352).
    #[test]
    fn the_font_search_looks_only_at_what_is_drawn() {
        let arial = b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial,Bold /Encoding /WinAnsiEncoding >>".to_vec();
        let text = b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET";
        let form = |resources: &str| format!("/Type /XObject /Subtype /Form /BBox [0 0 72 36] {resources}");
        let with_font = form("/Resources << /Font << /F1 7 0 R >> >>");
        let names = |pdf: Vec<u8>| search(pdf, 1 << 20, 1000).0;
        // Annotations: shown, hidden (F 2), not for the screen (F 32).
        for (flags, named) in [(0, true), (2, false), (32, false)] {
            let pdf = pdf_of(
                "0 0 72 36",
                &format!("/Annots [<< /Type /Annot /Subtype /Square /F {flags} /Rect [0 0 72 36] /AP << /N 5 0 R >> >>]"),
                b"",
                &[stream(&with_font, text), stream(&with_font, b""), arial.clone()],
            );
            assert_eq!(names(pdf).len(), usize::from(named), "flags {flags}");
        }
        // Appearance states: /On chooses Arial, /Off nothing; the one /AS names is looked at, else Off.
        for (state, named) in [("/AS /On", true), ("/AS /Off", false), ("", false)] {
            let pdf = pdf_of(
                "0 0 72 36",
                &format!("/Annots [<< /Type /Annot /Subtype /Widget /Rect [0 0 72 36] {state} /AP << /N << /On 5 0 R /Off 6 0 R >> >> >>]"),
                b"",
                &[stream(&with_font, text), stream(&with_font, b""), arial.clone()],
            );
            assert_eq!(names(pdf).len(), usize::from(named), "{state}");
        }
        // A tiling pattern choosing F1 without resources of its own doesn't find the page's F1 (Arial):
        // hayro draws it in Helvetica, as a font not in its resources.
        let tile = |resources: &str| {
            stream(
                &format!("/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 72 36] /XStep 72 /YStep 36 {resources}"),
                text,
            )
        };
        for (resources, named) in [("/Resources << /Font << /F1 7 0 R >> >>", "Arial,Bold"), ("", "/F1 (not in its resources)")] {
            let pdf = pdf_of(
                "0 0 72 36",
                "/Resources << /Pattern << /P0 5 0 R >> /Font << /F1 7 0 R >> >>",
                b"/Pattern cs /P0 scn 0 0 72 36 re f",
                &[tile(resources), stream("", b""), arial.clone()],
            );
            assert_eq!(names(pdf), [named], "{resources}");
        }
    }

    /// A stand-in asked for where the search stops before naming it (a font chosen deeper in forms
    /// than it looks) is still said (#2352).
    #[test]
    fn a_stand_in_is_said_when_the_search_stops_before_naming_it() {
        let deep = FONT_SEARCH_DEPTH + 2;
        let font = 5 + deep;
        // Forms 5, 6, … each drawing the next; the last chooses Arial.
        let mut objects: Vec<Vec<u8>> = (0..deep)
            .map(|i| {
                let obj = 5 + i;
                let (resources, content) = if i + 1 == deep {
                    (format!("/Font << /F1 {font} 0 R >>"), b"BT /F1 12 Tf 5 10 Td (Hi) Tj ET".to_vec())
                } else {
                    (format!("/XObject << /X {} 0 R >>", obj + 1), b"/X Do".to_vec())
                };
                stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 72 36] /Resources << {resources} >>"), &content)
            })
            .collect();
        objects.push(b"<< /Type /Font /Subtype /TrueType /BaseFont /Arial,Bold /Encoding /WinAnsiEncoding >>".to_vec());
        let pdf = pdf_of("0 0 72 36", "/Resources << /XObject << /X 5 0 R >> >>", b"/X Do", &objects);
        let (names, stopped, ..) = search(pdf.clone(), 1 << 20, 1000);
        assert!(names.is_empty() && stopped, "{names:?} {stopped}");
        let lost = read_bytes("x", pdf, None, true).unwrap().lost;
        assert_eq!(lost, ["fonts not in the file may be drawn in a stand-in font (the search for them stopped early)"]);
    }

    /// The first page of `pdf`, searched for the fonts not in the file it chooses with `bytes` to
    /// decode and `work` to spend.
    fn search(pdf: Vec<u8>, bytes: usize, work: usize) -> (Vec<String>, bool, usize, usize) {
        let pdf = Pdf::new(pdf).unwrap();
        let pages = pdf.pages();
        let found = substituted_fonts(pages.first().unwrap(), bytes, work).unwrap();
        (found.names, found.stopped, found.decoded, found.streams)
    }

    /// Fonts that share a program but differ in what decides how `hayro` loads it (a composite
    /// font's encoding, a simple font's widths) are each loaded: what one load tells isn't
    /// reused for the other (#2352).
    #[test]
    fn fonts_sharing_a_program_are_each_checked_by_what_decides_their_load() {
        let checked = |pdf: &[u8], key: &[u8]| {
            let pdf = Pdf::new(pdf.to_vec()).unwrap();
            let pages = pdf.pages();
            let font = pages.first().unwrap().resources().fonts.get::<Dict<'_>>(key).unwrap();
            let programs = missing_font(&font).and_then(|(_, p)| p).unwrap_or_default();
            (program_rejected(&font), font_inputs(&font, &programs))
        };
        let descriptor = |file: &str| {
            format!(
                "<< /Type /FontDescriptor /FontName /Arial /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 800 \\
                 /Descent -200 /CapHeight 700 /StemV 80 {file} >>"
            )
        };
        // Two composite fonts sharing a descendant whose TrueType program is junk: one with a CMap
        // hayro can't find, which it gives up on before loading the program, then one with
        // Identity-H, whose junk program it draws in a stand-in.
        let descendant = format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Arial /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) \\
             /Supplement 0 >> /FontDescriptor {} >>",
            descriptor("/FontFile2 7 0 R")
        );
        let type0 =
            |encoding: &str| format!("<< /Type /Font /Subtype /Type0 /BaseFont /Arial-X /Encoding {encoding} /DescendantFonts [6 0 R] >>");
        let composite = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R /F2 8 0 R >> >>",
            b"BT /F1 12 Tf <0001> Tj /F2 12 Tf <0001> Tj ET",
            &[
                type0("/NoSuchCMap").into_bytes(),
                descendant.into_bytes(),
                stream("", b"not a font program"),
                type0("/Identity-H").into_bytes(),
            ],
        );
        let (first, second) = (checked(&composite, b"F1"), checked(&composite, b"F2"));
        assert!(!first.0 && second.0 && first.1 != second.1, "{first:?} {second:?}");
        assert_eq!(search(composite, 1 << 20, 1000).0, ["Arial (its program in the file can't be read)"]);
        // Two Type 1 fonts sharing Helvetica's program, which hayro loads: one with no widths,
        // then one whose last character comes before its first.
        let program = stream("", (*hayro::hayro_interpret::font::StandardFont::Helvetica.get_font_data().0).as_ref());
        let simple = |name: &str, widths: &str| {
            format!("<< /Type /Font /Subtype /Type1 /BaseFont /{name} {widths} /FontDescriptor {} >>", descriptor("/FontFile 7 0 R"))
        };
        let widths = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>",
            b"BT /F1 12 Tf (a) Tj /F2 12 Tf (b) Tj ET",
            &[simple("Arial", "").into_bytes(), simple("Verdana", "/FirstChar 100 /LastChar 50 /Widths []").into_bytes(), program],
        );
        let (first, second) = (checked(&widths, b"F1"), checked(&widths, b"F2"));
        // Each is loaded for itself (their keys differ); this hayro loads both, so nothing is named.
        assert!(!first.0 && !second.0 && first.1 != second.1, "{first:?} {second:?}");
        let pdf = Pdf::new(widths).unwrap();
        let pages = pdf.pages();
        let found = substituted_fonts(pages.first().unwrap(), 1 << 20, 1000).unwrap();
        assert!(found.names.is_empty() && found.programs.len() == 2, "{:?}", found.names);
        // Two simple fonts with a stray /DescendantFonts (only a composite font's counts) and
        // programs of their own, Helvetica's then junk: each is loaded for its own program, so
        // the junk one is named.
        let stray = |name: &str, file: usize| {
            format!(
                "<< /Type /Font /Subtype /Type1 /BaseFont /{name} /DescendantFonts [9 0 R] /FontDescriptor {} >>",
                descriptor(&format!("/FontFile {file} 0 R"))
            )
        };
        let helvetica = stream("", (*hayro::hayro_interpret::font::StandardFont::Helvetica.get_font_data().0).as_ref());
        let strays = pdf_of(
            "0 0 72 36",
            "/Resources << /Font << /F1 5 0 R /F2 6 0 R >> >>",
            b"BT /F1 12 Tf (a) Tj /F2 12 Tf (b) Tj ET",
            &[
                stray("Arial", 7).into_bytes(),
                stray("Verdana", 8).into_bytes(),
                helvetica,
                stream("", b"not a font program"),
                b"<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Other >>".to_vec(),
            ],
        );
        let (first, second) = (checked(&strays, b"F1"), checked(&strays, b"F2"));
        assert!(!first.0 && second.0 && first.1 != second.1, "{first:?} {second:?}");
        assert_eq!(search(strays, 1 << 20, 1000).0, ["Verdana (its program in the file can't be read)"]);
        // A missing key and one of another type stay apart.
        let keyed = |extra: &str| {
            let pdf = pdf_of(
                "0 0 72 36",
                "/Resources << /Font << /F1 5 0 R >> >>",
                b"",
                &[format!("<< /Type /Font /Subtype /Type1 {extra} >>").into_bytes()],
            );
            checked(&pdf, b"F1").1
        };
        assert_ne!(keyed(""), keyed("/FirstChar /Zero"));
        assert_ne!(keyed("/FirstChar 1"), keyed("/FirstChar (1)"));
    }

    #[test]
    fn the_font_search_stops_at_its_bytes_and_its_work() {
        let arial = |name: &str| format!("<< /Type /Font /Subtype /TrueType /BaseFont /{name} /Encoding /WinAnsiEncoding >>").into_bytes();
        // Two forms, each choosing a font not in the file, whose content is 1,000 bytes.
        let form = |font: u32| {
            let mut content = b"BT /A 12 Tf 5 10 Td (x) Tj ET".to_vec();
            content.resize(1000, b' ');
            stream(&format!("/Type /XObject /Subtype /Form /BBox [0 0 72 36] /Resources << /Font << /A {font} 0 R >> >>"), &content)
        };
        let pdf = pdf_of(
            "0 0 72 36",
            "/Resources << /XObject << /F1 5 0 R /F2 6 0 R >> >>",
            b"/F1 Do /F2 Do",
            &[form(7), form(8), arial("Arial"), arial("Verdana")],
        );
        // Room for both: both named.
        let (names, stopped, decoded, _) = search(pdf.clone(), 10_000, 1000);
        assert!(names.len() == 2 && !stopped && decoded == 2000, "{names:?} {stopped} {decoded}");
        // Room for one: one named, the search stopped, and nothing past the bytes decoded.
        let (names, stopped, decoded, _) = search(pdf.clone(), 1500, 1000);
        assert!(names.len() == 1 && stopped && decoded == 1000, "{names:?} {stopped} {decoded}");
        // Work for one font: once it is spent, the other form isn't decoded.
        let (names, stopped, decoded, _) = search(pdf, 10_000, 1);
        assert!(names.len() == 1 && stopped && decoded == 1000, "{names:?} {stopped} {decoded}");
        // A Type 3 font written in place (no object number) chosen 1,000 times: looked at once,
        // its glyphs not decoded; each choice spends from the work.
        let type3 = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                     /CharProcs << /H 5 0 R >> /Encoding << /Differences [72 /H] >> /FirstChar 72 /LastChar 72 /Widths [1000] >>";
        let content = format!("BT {} ET", "/T3 12 Tf (H) Tj ".repeat(1000));
        let pdf =
            pdf_of("0 0 72 36", &format!("/Resources << /Font << /T3 {type3} >> >>"), content.as_bytes(), &[stream("", b"1000 0 d0")]);
        let (names, stopped, decoded, streams) = search(pdf.clone(), 10_000, 2000);
        assert!(names.is_empty() && !stopped && decoded == 0 && streams == 0, "{names:?} {stopped} {decoded} {streams}");
        let (_, stopped, _, _) = search(pdf, 10_000, 10);
        assert!(stopped);
    }

    /// A viewport over `bbox` on the page, its corners at 10–12° E, 40–41° N.
    fn vp(gcs: &str, bbox: &str) -> String {
        format!(
            "<< /Type /Viewport /BBox [{bbox}] /Measure << /Type /Measure /Subtype /GEO \
             /GPTS [41 10 41 12 40 12 40 10] /LPTS [0 1 1 1 1 0 0 0] /GCS << {gcs} >> >> >>"
        )
    }

    /// A viewport over the whole of a 72 × 36 point page.
    fn geo(gcs: &str) -> String {
        format!("/VP [{}]", vp(gcs, "0 0 72 36"))
    }

    #[test]
    fn a_page_without_coordinates_is_a_scan_drawn_at_150_dpi() {
        let r = read_bytes("plain", tiny_pdf("0 0 72 36", ""), None, true).unwrap();
        assert_eq!((r.width, r.height, r.bands.len(), r.georeferenced), (150, 75, 3, false));
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        // The blue square at the bottom left, white elsewhere.
        let at = |band: usize, col: usize, row: usize| r.bands[band].data[row * 150 + col];
        assert_eq!((at(0, 2, 72), at(1, 2, 72), at(2, 2, 72)), (0.0, 0.0, 255.0));
        assert_eq!((at(0, 100, 10), at(2, 100, 10)), (255.0, 255.0));
        let e = read_bytes("plain", tiny_pdf("0 0 72 36", ""), Some("2"), true).unwrap_err().to_string();
        assert!(e.contains("from 1 to 1"), "{e}");
    }

    #[test]
    fn a_geopdf_page_is_placed_by_its_viewport() {
        let wgs84 = r#"/Type /GEOGCS /EPSG 4326 /WKT (GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]])"#;
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(wgs84)), None, true).unwrap();
        assert!(r.georeferenced && r.lost.is_empty(), "{:?}", r.lost);
        let e = r.extent();
        for (got, want) in [(e.min_x, 10.0), (e.max_x, 12.0), (e.min_y, 40.0), (e.max_y, 41.0)] {
            assert!((got - want).abs() < 1e-9, "{e:?}");
        }
        // A code RustGIS doesn't know: its WKT is read instead.
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo(&wgs84.replace("4326", "999999"))), None, true).unwrap();
        assert!(r.georeferenced, "{:?}", r.lost);
        // A second, smaller frame (an inset) is counted, and the larger places the page; read as
        // a scan, nothing is said of either.
        let both = format!("/VP [{} {}]", vp(wgs84, "0 0 72 36"), vp(wgs84, "0 0 10 10"));
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &both), None, true).unwrap();
        assert!(
            r.georeferenced && r.lost == ["it has 1 more map frames with coordinates (insets, say): it is placed by the largest"],
            "{:?}",
            r.lost
        );
        assert!((r.extent().max_x - 12.0).abs() < 1e-9, "placed by the larger");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &both), None, false).unwrap();
        assert!(!r.georeferenced && r.lost.is_empty(), "{:?}", r.lost);
        // A frame across 180°: two degrees wide, not mirrored over the rest of the world.
        let across = geo(wgs84).replace("/GPTS [41 10 41 12 40 12 40 10]", "/GPTS [41 179 41 -179 40 -179 40 179]");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &across), None, true).unwrap();
        let wide = r.transform.pixel_width * f64::from(r.width);
        assert!(r.georeferenced && (wide - 2.0).abs() < 1e-6, "{wide}° wide, {:?}", r.lost);
        // A frame round most of the world, its points stepping across it: 340° wide.
        let wide = geo(wgs84).replace(
            "/GPTS [41 10 41 12 40 12 40 10] /LPTS [0 1 1 1 1 0 0 0]",
            "/GPTS [41 -170 41 0 41 170 40 170 40 0 40 -170] /LPTS [0 1 0.5 1 1 1 1 0 0.5 0 0 0]",
        );
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &wide), None, true).unwrap();
        let span = r.transform.pixel_width * f64::from(r.width);
        assert!(r.georeferenced && (span - 340.0).abs() < 1e-6, "{span}° wide, {:?}", r.lost);
        // The same frame with its pairs in another order: still 340° wide.
        let shuffled = geo(wgs84).replace(
            "/GPTS [41 10 41 12 40 12 40 10] /LPTS [0 1 1 1 1 0 0 0]",
            "/GPTS [41 -170 40 170 41 0 40 0 41 170 40 -170] /LPTS [0 1 1 0 0.5 1 0.5 0 1 1 0 0]",
        );
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &shuffled), None, true).unwrap();
        let span = r.transform.pixel_width * f64::from(r.width);
        assert!(r.georeferenced && (span - 340.0).abs() < 1e-6, "{span}° wide, {:?}", r.lost);
        // A larger frame whose points lie in a line gives way to a smaller one that places it.
        let flat = vp(wgs84, "0 0 72 36").replace("/LPTS [0 1 1 1 1 0 0 0]", "/LPTS [0 0 0.3 0.3 0.6 0.6 1 1]");
        let both = format!("/VP [{flat} {}]", vp(wgs84, "0 0 10 10"));
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &both), None, true).unwrap();
        assert!(r.georeferenced, "{:?}", r.lost);
        assert!(r.lost.iter().any(|t| t.contains("placed by the largest that can be used")), "{:?}", r.lost);
        assert!(r.lost.iter().any(|t| t.starts_with("1 of its map frames have coordinates that can't be used")), "{:?}", r.lost);
        // Without /LPTS, /Bounds (the frame's outline) isn't taken for the points' places: a scan,
        // and said.
        let outline = geo(wgs84).replace("/LPTS [0 1 1 1 1 0 0 0]", "/Bounds [0 1 1 1 1 0 0 0]");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &outline), None, true).unwrap();
        assert!(!r.georeferenced && r.lost[0].contains("(/LPTS)"), "{:?}", r.lost);
        // Two frames, neither usable, and an entry that isn't a frame: all three counted.
        let none = format!("/VP [{} {} 7]", vp("/Type /GEOGCS", "0 0 72 36"), vp("/Type /GEOGCS", "0 0 10 10"));
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &none), None, true).unwrap();
        assert!(!r.georeferenced && r.lost[0].starts_with("3 map frames have coordinates that can't be used ("), "{:?}", r.lost);
        // A rectangle with a fifth entry: not read as four corners, and said.
        let five = geo(wgs84).replace("/BBox [0 0 72 36]", "/BBox [0 0 72 36 /extra]");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &five), None, true).unwrap();
        assert!(!r.georeferenced && r.lost[0].contains("isn't four numbers"), "{:?}", r.lost);
        // A control point that isn't a number: no placing by pairs out of step, and said.
        let bad = geo(wgs84).replace("/GPTS [41 10 41 12", "/GPTS [41 /Ten 41 12");
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &bad), None, true).unwrap();
        assert!(!r.georeferenced && r.lost[0].contains("aren't pairs of numbers"), "{:?}", r.lost);
        // No system at all: a scan, and said.
        let r = read_bytes("geo", tiny_pdf("0 0 72 36", &geo("/Type /GEOGCS")), None, true).unwrap();
        assert!(!r.georeferenced && r.lost[0].contains("doesn't say its coordinate system"), "{:?}", r.lost);
    }

    #[test]
    fn hostile_pdfs_are_refused_or_drawn_small_never_a_panic() {
        // What follows the last `startxref` isn't a number: no copy is made from it, and that is said.
        let good = String::from_utf8(layered_pdf("<< >>")).unwrap();
        let at = good.rfind("startxref\n").unwrap() + "startxref\n".len();
        let bad = format!("{}1>>/Root 9 0 R\n%%EOF\n", &good[..at]);
        let e = read_layers("m", bad.into_bytes().into(), None, true).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(e.contains("can't be drawn one by one"), "{e}");
        assert!(read_bytes("x", b"not a pdf".to_vec(), None, true).unwrap_err().to_string().contains("not a PDF"));
        // Cut short: whatever it reads, it doesn't panic.
        let whole = tiny_pdf("0 0 72 36", "");
        for cut in [10, whole.len() / 2, whole.len() - 8] {
            let _ = read_bytes("cut", whole[..cut].to_vec(), None, true);
        }
        // A page ten million points on a side is drawn within the limit, and says so.
        let r = read_limited("huge", tiny_pdf("0 0 10000000 10000000", "").into(), None, true, 30_000).unwrap();
        assert!(r.width * r.height * 3 <= 30_000 && r.width >= 1, "{} × {}", r.width, r.height);
        assert!(r.lost[0].contains("dots an inch, not 150"), "{:?}", r.lost);
        // A page box of no area: drawn at a size the renderer gives it, or refused, never a panic.
        let _ = read_bytes("flat", tiny_pdf("0 0 72 0", ""), None, true);
    }

    /// A 72 × 36 point page with four squares, 10 points a side, along its foot: red outside every
    /// group, then green in "Relevo", blue in "Água" (its name in UTF-16) and yellow in "Quadro"
    /// (objects 5 to 7), and a group "Vazio" (8) with nothing in it; `d` is the default
    /// configuration's dictionary.
    fn layered_pdf(d: &str) -> Vec<u8> {
        layered(SQUARES, d)
    }

    /// [`layered_pdf`]'s four squares.
    const SQUARES: &str = "1 0 0 rg 0 0 10 10 re f /OC /a BDC 0 1 0 rg 20 0 10 10 re f EMC \
                           /OC /b BDC 0 0 1 rg 40 0 10 10 re f EMC /OC /c BDC 1 1 0 rg 60 0 10 10 re f EMC";

    /// [`layered_pdf`]'s groups with this `content` drawn on the page.
    fn layered(content: &str, d: &str) -> Vec<u8> {
        build(&layered_objects(content, d))
    }

    /// [`layered`]'s objects, for a test to change before [`build`].
    fn layered_objects(content: &str, d: &str) -> Vec<String> {
        vec![
            format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R 6 0 R 7 0 R 8 0 R] /D {d} >> >>"),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 36] /Contents 4 0 R \
             /Resources << /Properties << /a 5 0 R /b 6 0 R /c 7 0 R >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /OCG /Name (Relevo) >>".to_string(),
            "<< /Type /OCG /Name <FEFF00C1006700750061> >>".to_string(),
            "<< /Type /OCG /Name (Quadro) >>".to_string(),
            "<< /Type /OCG /Name (Vazio) >>".to_string(),
        ]
    }

    /// The names of the layers read from these objects.
    fn layer_names(objects: &[String]) -> Vec<String> {
        read_layers("m", build(objects).into(), None, true).unwrap().layers.into_iter().map(|l| l.name).collect()
    }

    #[test]
    fn groups_without_a_name_or_named_in_another_encoding_are_named_and_kept() {
        let mut objects = layered_objects(SQUARES, "<< >>");
        // No /Name, and an empty one: named, so their squares stay in a layer that opens again.
        objects[4] = "<< /Type /OCG >>".into();
        objects[6] = "<< /Type /OCG /Name () >>".into();
        assert_eq!(layer_names(&objects), ["Unnamed", "Água", "Unnamed (2)", OUTSIDE]);
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        let yellow = read_bytes("m", build(&objects), Some(&all.layers[2].subdataset), true).unwrap();
        assert_eq!(square(&yellow, 60.0), [255.0, 255.0, 0.0, 255.0]);
        // PDFDocEncoding (0x8A is a minus sign), and UTF-8 after its byte order mark.
        objects[4] = "<< /Type /OCG /Name <526F616473208A204D616A6F72> >>".into();
        objects[6] = "<< /Type /OCG /Name <EFBBBFC38167756120> >>".into();
        assert_eq!(layer_names(&objects), ["Roads \u{2212} Major", "Água", "Água ", OUTSIDE]);
        // A name longer than MAX_NAME characters is cut, and said once with the count.
        objects[4] = format!("<< /Type /OCG /Name ({}) >>", "A".repeat(300));
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!(all.layers[0].name.chars().count(), MAX_NAME + 1);
        let said = format!("1 PDF layer names are cut to {MAX_NAME} characters");
        assert!(all.lost.says(&said), "{:?}", all.lost);
    }

    /// A layer's name in a notice can't carry a terminal's control characters.
    #[test]
    fn a_layer_name_shown_in_a_notice_escapes_its_controls() {
        assert_eq!(crate::loss::shown("Roads #2 Água"), "Roads #2 Água");
        assert_eq!(crate::loss::shown("A\u{1B}[31mB\u{7}\u{9B}"), "A\\u{1b}[31mB\\u{7}\\u{9b}");
    }

    #[test]
    fn layer_names_that_cant_be_read_are_said_with_a_count() {
        let said = |all: &PdfLayers, n: &str| {
            let text = format!("{n} of its PDF layer names couldn't be read: replaced or left out");
            all.lost.clone().into_vec().into_iter().find(|l| l.as_str() == text).map(|l| l.loss)
        };
        // A lone UTF-16 surrogate in one name, listed twice in /OCGs: replaced, and said once
        // with the count of the name's characters, not of its listings.
        let mut objects = layered_objects(SQUARES, "<< >>");
        objects[0] = objects[0].replace("/OCGs [5 0 R", "/OCGs [5 0 R 5 0 R");
        objects[4] = "<< /Type /OCG /Name <FEFF0041D800> >>".into();
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!(all.layers[0].name, "A\u{FFFD}");
        assert_eq!(said(&all, "1 character"), Some(Some(crate::loss::LossCode::ChangedEncoding)), "{:?}", all.lost);
        // The content in no layer, opened alone, uses no layer's name: nothing said of them.
        let outside = read_bytes("m", build(&objects), Some(&format!("1{LAYER_MARK}")), true).unwrap();
        assert!(!outside.lost.texts().any(|t| t.contains("layer names")), "{:?}", outside.lost);
        // A collection's label in /Order with one: counted with the names.
        let objects = layered_objects(SQUARES, "<< /Order [[<FEFF0042D800> 5 0 R]] >>");
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!(all.layers[0].name, "B\u{FFFD} / Relevo");
        assert!(said(&all, "1 character").is_some(), "{:?}", all.lost);
        let mut objects = objects;
        objects[4] = "<< /Type /OCG /Name <FEFF0041D800> >>".into();
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert!(said(&all, "2 characters").is_some(), "{:?}", all.lost);
        // A parent past the first MAX_LAYERS whose children are not: its name is in theirs, and
        // counted once. Children are listed before their parent, so the parent is the 65th.
        let mut objects = layered_objects("", "<< >>");
        let kids: Vec<String> = (9..9 + MAX_LAYERS).map(|n| format!("{n} 0 R")).collect();
        objects[0] = format!(
            "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R {k}] /D << /Order [5 0 R [{k}]] >> >> >>",
            k = kids.join(" ")
        );
        objects.extend((9..9 + MAX_LAYERS).map(|n| format!("<< /Type /OCG /Name (C{n}) >>")));
        let (named, _, unreadable) = groups(&Pdf::new(build(&objects)).unwrap());
        assert_eq!((named[0].name.as_str(), named[MAX_LAYERS].name.as_str()), ("Relevo / C9", ""));
        assert_eq!(unreadable, 0);
        objects[4] = "<< /Type /OCG /Name <FEFF0041D800> >>".into();
        let (named, _, unreadable) = groups(&Pdf::new(build(&objects)).unwrap());
        assert_eq!(named[0].name, "A\u{FFFD} / C9");
        assert_eq!(unreadable, 1);
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert!(said(&all, "1 character").is_some(), "{:?}", all.lost);
        // Clean names and labels: nothing said of them.
        for d in ["<< >>", "<< /Order [[(Base) 5 0 R]] >>"] {
            let all = read_layers("m", layered_pdf(d).into(), None, true).unwrap();
            assert!(!all.lost.texts().any(|t| t.contains("couldn't be read")), "{:?}", all.lost);
        }
    }

    /// A layer RustGIS 0.9.0 saved by the name it read some other way (UTF-8 bytes without a mark,
    /// read as PDFDocEncoding) opens again by that name; a name no layer had in either reading is
    /// still refused. A name that is one layer's now and was another's in 0.9.0 opens the layer
    /// it names now, and the other is said.
    #[test]
    fn a_layer_saved_by_its_0_9_name_opens_again() {
        let mut objects = layered_objects(SQUARES, "<< >>");
        objects[4] = "<< /Type /OCG /Name <C3816775612056657264> >>".into();
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!(all.layers[0].name, "Água Verd");
        let saved = all.layers[0].subdataset.replace("Água Verd", "Ã\u{2020}gua Verd");
        assert_eq!(text_as_in_0_9(&[0xC3, 0x81]).0, "Ã\u{2020}");
        let again = read_bytes("m", build(&objects), Some(&saved), true).unwrap();
        let first = read_bytes("m", build(&objects), Some(&all.layers[0].subdataset), true).unwrap();
        assert_eq!(again.name, first.name);
        assert_eq!(square(&again, 20.0), square(&first, 20.0));
        // Names that read the same either way: nothing said of 0.9.0.
        assert!(!first.lost.texts().any(|t| t.contains("0.9.0")), "{:?}", first.lost);
        let none = all.layers[0].subdataset.replace("Água Verd", "Nada");
        assert!(read_bytes("m", build(&objects), Some(&none), true).is_err());
        // Two layers: one named "Água" in UTF-8 (0.9.0 read "Ã†gua"), the other in PDFDocEncoding
        // (0.9.0 read "Água" too). "Água" was the second's, and is now the first's: the name as
        // listed now opens the first, its own, and says the second may be what 0.9.0 meant.
        objects[4] = "<< /Type /OCG /Name <C381677561> >>".into();
        objects[5] = "<< /Type /OCG /Name <C1677561> >>".into();
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!([all.layers[0].name.as_str(), all.layers[1].name.as_str()], ["Água", "Água (2)"]);
        let listed = read_bytes("m", build(&objects), Some(&all.layers[0].subdataset), true).unwrap();
        assert_eq!(listed.name, all.layers[0].raster.name);
        assert_eq!(square(&listed, 20.0), square(&all.layers[0].raster, 20.0));
        let said = "PDF layer 'Água' is opened as its name reads now; 'Água (2)', which RustGIS 0.9.0 read as 'Água', \
                    may be the one a project saved by 0.9.0 meant";
        assert!(listed.lost.says(said) && listed.lost.texts().filter(|t| t.contains("0.9.0")).count() == 1, "{:?}", listed.lost);
        // The second's own name now, and the first's name in 0.9.0, each open their layer, and
        // say nothing of 0.9.0.
        let second = read_bytes("m", build(&objects), Some(&all.layers[1].subdataset), true).unwrap();
        assert_eq!(second.name, all.layers[1].raster.name);
        assert!(!second.lost.texts().any(|t| t.contains("0.9.0")), "{:?}", second.lost);
        let first = all.layers[0].subdataset.replace("Água", "Ã\u{2020}gua");
        let first = read_bytes("m", build(&objects), Some(&first), true).unwrap();
        assert_eq!(first.name, all.layers[0].raster.name);
        assert!(!first.lost.texts().any(|t| t.contains("0.9.0")), "{:?}", first.lost);
    }

    #[test]
    fn what_cant_be_drawn_in_layers_is_said_once_for_the_page() {
        // A font of a kind that doesn't exist, chosen outside any layer and in layer /a. Each
        // layer is drawn with what is in none, but the font is said as often as the page chooses it.
        let content = "BT /F1 12 Tf 5 10 Td (Hi) Tj ET /OC /a BDC BT /F1 9 Tf 20 10 Td (Ho) Tj ET EMC";
        let mut objects = layered_objects(content, "<< >>");
        objects[2] = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 36] /Contents 4 0 R \
                      /Resources << /Properties << /a 5 0 R /b 6 0 R /c 7 0 R >> /Font << /F1 9 0 R >> >> >>"
            .into();
        objects.push("<< /Type /Font /Subtype /Nonsense /BaseFont /Bogus >>".into());
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        let font = "a font that can't be read is chosen: its text may be drawn in a stand-in font, or not drawn (2 times)";
        assert!(all.lost.says(font), "{:?}", all.lost);
        // One layer opened again by name: what's outside and in it, the same.
        let one = read_bytes("m", build(&objects), Some(&all.layers[0].subdataset), true).unwrap();
        assert!(one.lost.says(font), "{:?}", one.lost);
        // A page that draws cleanly says nothing of the kind.
        let all = read_layers("m", layered_pdf("<< >>").into(), None, true).unwrap();
        assert!(!all.lost.texts().any(|t| t.contains("can't be") || t.contains("stand-in")), "{:?}", all.lost);
    }

    #[test]
    fn what_cant_be_drawn_in_nested_layers_is_said_once_for_each() {
        // Relevo's content holds Água's (nested in it in /Order). Água is drawn with Relevo on,
        // and only what `hayro` warns of beyond Relevo's drawing is its own, so what each draws is
        // said once for it, never Relevo's again for Água.
        let page = |content: &str, resources: &str, object: String| {
            let mut objects = layered_objects(content, "<< /Order [5 0 R [6 0 R]] >>");
            objects[2] = format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 36] /Contents 4 0 R \
                 /Resources << /Properties << /a 5 0 R /b 6 0 R /c 7 0 R >> {resources} >> >>"
            );
            objects.push(object);
            build(&objects)
        };
        let check = |pdf: Vec<u8>, said: &str, child: &str| {
            let all = read_layers("m", pdf.clone().into(), None, true).unwrap();
            assert_eq!(all.layers[0].name, "Relevo / Água");
            assert!(all.lost.says(said), "{:?}", all.lost);
            // The child opened alone by name says its own, and what is outside every layer.
            let one = read_bytes("m", pdf, Some(&all.layers[0].subdataset), true).unwrap();
            assert!(one.lost.says(child), "{:?}", one.lost);
        };
        // A junk image drawn in each, and then outside every layer too: `hayro` warns each time
        // it draws it, so once for Relevo, once for Água and once outside.
        let junk = "/Width 8 /Height 8 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode";
        let data = "not a jpeg at all";
        let image = || format!("<< /Type /XObject /Subtype /Image {junk} /Length {} >>\nstream\n{data}\nendstream", data.len());
        let what = |n: &str| format!("an image or its mask can't be decoded: the image is left blank, or drawn without its mask ({n})");
        let nested = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f q 10 0 0 10 20 0 cm /Im0 Do Q \
                      /OC /b BDC 0 0 1 rg 40 0 10 10 re f q 10 0 0 10 40 0 cm /Im0 Do Q EMC EMC";
        for (outside, total, child) in [("", "2 times", "once"), ("q 10 0 0 10 0 0 cm /Im0 Do Q ", "3 times", "2 times")] {
            check(page(&format!("{outside}{nested}"), "/XObject << /Im0 9 0 R >>", image()), &what(total), &what(child));
        }
        // A font of a kind that doesn't exist, chosen in each: `hayro` warns each time the page
        // chooses it, shown or hidden, so every drawing has both, and both are said, not three.
        let font = |n: &str| format!("a font that can't be read is chosen: its text may be drawn in a stand-in font, or not drawn ({n})");
        let nested = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f BT /F1 9 Tf 20 10 Td (Ho) Tj ET \
                      /OC /b BDC 0 0 1 rg 40 0 10 10 re f BT /F1 9 Tf 40 10 Td (Hu) Tj ET EMC EMC";
        let nonsense = || "<< /Type /Font /Subtype /Nonsense /BaseFont /Bogus >>".to_string();
        check(page(nested, "/Font << /F1 9 0 R >>", nonsense()), &font("2 times"), &font("2 times"));
    }

    #[test]
    fn a_page_of_many_layers_draws_the_first_and_leaves_the_rest_to_the_page() {
        // 70 groups, the last drawing a magenta square at the top left.
        let mut objects = layered_objects("", "<< >>");
        let groups: Vec<String> = (5..75).map(|n| format!("{n} 0 R")).collect();
        objects[0] = format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{}] /D << >> >> >>", groups.join(" "));
        objects[2] = objects[2].replace("/c 7 0 R", "/c 7 0 R /z 74 0 R");
        let content = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f EMC /OC /z BDC 1 0 1 rg 0 20 10 10 re f EMC";
        objects[3] = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
        objects.extend((9..75).map(|n| format!("<< /Type /OCG /Name (G{n}) >>")));
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!(all.layers.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["Relevo", OUTSIDE]);
        let said = format!(
            "it has 70 PDF layers: the first {MAX_LAYERS} are layers of their own, the other 6 are left to '{OUTSIDE}' (where the PDF shows them)"
        );
        assert!(all.lost.says(&said), "{:?}", all.lost);
        // The 63 empty ones in one notice, the first 20 named.
        let empty: Vec<&str> = all.lost.texts().filter(|t| t.contains("nothing on this page")).collect();
        assert_eq!(empty.len(), 1, "{empty:?}");
        assert!(
            empty[0].starts_with("63 of its PDF layers have nothing on this page, left out: 'Água', 'Quadro', 'Vazio', 'G9', ")
                && empty[0].ends_with("'G25', and 43 more"),
            "{}",
            empty[0]
        );
        let outside = &all.layers[1].raster;
        let at = |b: usize| outside.bands[b].data[20 * outside.width as usize + 10];
        assert_eq!([at(0), at(1), at(2), at(3)], [255.0, 0.0, 255.0, 255.0]);
        // A second page is said, as when the page is read as a picture.
        objects[1] = format!("<< /Type /Pages /Kids [3 0 R {} 0 R] /Count 2 >>", objects.len() + 1);
        objects.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 72 36] >>".into());
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert!(all.lost.iter().any(|t| t.starts_with("it has 1 more pages (2)")), "{:?}", all.lost);
    }

    #[test]
    fn a_group_nested_in_another_is_drawn_with_it_on_and_lies_over_it() {
        // Água's blue square is in Relevo's content, as a map frame holds its map's layers: drawn
        // only with Relevo on, and a layer of its own over Relevo's, which keeps only its green.
        let content = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f /OC /b BDC 0 0 1 rg 40 0 10 10 re f EMC EMC";
        let all = read_layers("m", layered(content, "<< /Order [5 0 R [6 0 R]] >>").into(), None, true).unwrap();
        let names: Vec<&str> = all.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Relevo / Água", "Relevo"]);
        let (none, green, blue) = ([0.0; 4], [0.0, 255.0, 0.0, 255.0], [0.0, 0.0, 255.0, 255.0]);
        assert_eq!([20.0, 40.0].map(|at| square(&all.layers[0].raster, at)), [none, blue]);
        assert_eq!([20.0, 40.0].map(|at| square(&all.layers[1].raster, at)), [green, none]);
        // Opened again alone, as drawn with the others.
        let one = read_bytes("m", layered(content, "<< /Order [5 0 R [6 0 R]] >>"), Some(&all.layers[0].subdataset), true).unwrap();
        assert_eq!([20.0, 40.0].map(|at| square(&one, at)), [none, blue]);
        // With its parent off, a group the PDF has on is hidden too, as a reader hides it.
        let all = read_layers("m", layered(content, "<< /Order [5 0 R [6 0 R]] /OFF [5 0 R] >>").into(), None, true).unwrap();
        let shown: Vec<(&str, bool)> = all.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect();
        assert_eq!(shown, [("Relevo / Água", false), ("Relevo", false)]);
        // Listed under a group that is off, but drawn outside its content: a reader shows it.
        let all = read_layers("m", layered(SQUARES, "<< /Order [5 0 R [6 0 R]] /OFF [5 0 R] >>").into(), None, true).unwrap();
        let shown: Vec<(&str, bool)> = all.layers.iter().take(2).map(|l| (l.name.as_str(), l.visible)).collect();
        assert_eq!(shown, [("Relevo / Água", true), ("Relevo", false)]);
        // Three deep, the outermost off: Quadro's content is in Água's, which is on and drawn outside
        // Relevo's, so a reader shows both.
        let three = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f EMC \
                     /OC /b BDC 0 0 1 rg 40 0 10 10 re f /OC /c BDC 1 1 0 rg 60 0 10 10 re f EMC EMC";
        let all = read_layers("m", layered(three, "<< /Order [5 0 R [6 0 R [7 0 R]]] /OFF [5 0 R] >>").into(), None, true).unwrap();
        let shown: Vec<(&str, bool)> = all.layers.iter().take(3).map(|l| (l.name.as_str(), l.visible)).collect();
        assert_eq!(shown, [("Relevo / Água / Quadro", true), ("Relevo / Água", true), ("Relevo", false)]);
    }

    #[test]
    fn a_layer_over_content_of_its_own_colour_leaves_it_to_the_layer_under_it() {
        // A black frame outside every group, and black text (a square) in "Relevo" lying half on
        // it, half beside it. A layer is what changes when its group is turned on: where the
        // group draws the colour already there, it is left to "Not in a PDF layer", so the
        // layers stacked still give the page, but hiding that layer hides it too (a known limit:
        // hayro always draws what is in no group, so a group can't be drawn alone).
        let content = "0 0 0 rg 0 0 30 20 re f /OC /a BDC 0 0 0 rg 20 0 20 10 re f EMC";
        let all = read_layers("m", layered(content, "<< >>").into(), None, true).unwrap();
        let names: Vec<&str> = all.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Relevo", OUTSIDE]);
        let (black, none) = ([0.0, 0.0, 0.0, 255.0], [0.0; 4]);
        // Its square beside the frame, at 30–40 points, is in the layer; on the frame, it is not.
        assert_eq!([20.0, 30.0].map(|at| square(&all.layers[0].raster, at)), [none, black]);
        assert_eq!([20.0, 30.0].map(|at| square(&all.layers[1].raster, at)), [black, none]);
    }

    /// Red, green, blue and alpha under the middle of the square `at` points from the page's
    /// left edge, in a layer drawn at 150 dpi.
    fn square(r: &Raster, at: f64) -> [f32; 4] {
        let (col, row) = (((at + 5.0) * DPI / 72.0) as usize, 70);
        std::array::from_fn(|b| r.bands[b].data[row * r.width as usize + col])
    }

    #[test]
    fn a_page_with_layers_opens_one_raster_for_each_on_a_transparent_background() {
        let d = "<< /Order [7 0 R [(Mapa) 6 0 R 5 0 R] 8 0 R] /OFF [7 0 R] >>";
        let all = read_layers("m", layered_pdf(d).into(), None, true).unwrap();
        let names: Vec<(&str, bool)> = all.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect();
        assert_eq!(names, [("Quadro", false), ("Mapa / Água", true), ("Mapa / Relevo", true), (OUTSIDE, true)]);
        assert_eq!(all.lost, ["its PDF layer 'Vazio' has nothing on this page: left out"]);
        let none = [0.0; 4];
        let [red, green, blue, yellow] =
            [[255.0, 0.0, 0.0], [0.0, 255.0, 0.0], [0.0, 0.0, 255.0], [255.0, 255.0, 0.0]].map(|[r, g, b]| [r, g, b, 255.0]);
        let wanted = [[none, none, none, yellow], [none, none, blue, none], [none, green, none, none], [red, none, none, none]];
        for (layer, want) in all.layers.iter().zip(wanted) {
            let r = &layer.raster;
            assert_eq!((r.width, r.height, r.bands.len()), (150, 75, 4), "{}", layer.name);
            assert_eq!([0.0, 20.0, 40.0, 60.0].map(|at| square(r, at)), want, "{}", layer.name);
            assert!(r.lost.is_empty(), "{:?}", r.lost);
        }
        // Each layer opens again alone from its subdataset, as drawn with the others.
        for layer in &all.layers {
            let one = read_bytes("m", layered_pdf(d), Some(&layer.subdataset), true).unwrap();
            assert_eq!(one.name, layer.name);
            assert!(one.bands.iter().zip(&layer.raster.bands).all(|(a, b)| a.data == b.data), "{}", layer.name);
        }
        let e = read_bytes("m", layered_pdf(d), Some("1#Lagos"), true).unwrap_err().to_string();
        assert!(e.contains("no PDF layer 'Lagos'"), "{e}");
        // A page without layers has none, and comes as one picture from the same read.
        let plain = read_layers("plain", tiny_pdf("0 0 72 36", "").into(), None, true).unwrap();
        let picture = plain.picture.as_ref().unwrap();
        assert!(plain.layers.is_empty() && plain.lost.is_empty());
        assert_eq!((picture.name.as_str(), picture.width, picture.bands.len()), ("plain", 150, 3));
    }

    #[test]
    fn layers_follow_the_groups_without_an_order_and_share_the_memory() {
        // No /Order: the groups' own order; /BaseState /OFF with Água on.
        let all = read_layers("m", layered_pdf("<< /BaseState /OFF /ON [6 0 R] >>").into(), None, true).unwrap();
        let names: Vec<(&str, bool)> = all.layers.iter().map(|l| (l.name.as_str(), l.visible)).collect();
        assert_eq!(names, [("Relevo", false), ("Água", true), ("Quadro", false), (OUTSIDE, true)]);
        // Groups nested under another keep its name as a prefix, and lie over it.
        let all = read_layers("m", layered_pdf("<< /Order [5 0 R [6 0 R 7 0 R]] >>").into(), None, true).unwrap();
        let names: Vec<&str> = all.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Relevo / Água", "Relevo / Quadro", "Relevo", OUTSIDE]);
        // Two groups of one name are told apart, and each opens again as itself.
        let twice = String::from_utf8(layered_pdf("<< >>")).unwrap().replace("(Quadro)", "(Relevo)");
        let all = read_layers("m", twice.clone().into_bytes().into(), None, true).unwrap();
        let names: Vec<&str> = all.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["Relevo", "Água", "Relevo (2)", OUTSIDE]);
        let yellow = read_bytes("m", twice.into_bytes(), Some(&all.layers[2].subdataset), true).unwrap();
        assert_eq!(square(&yellow, 60.0), [255.0, 255.0, 0.0, 255.0]);
        // Four groups and the content outside them, four bands each, share the samples a page has.
        let all = read_layers_limited("m", layered_pdf("<< >>").into(), None, true, 30_000).unwrap();
        assert!(all.layers.iter().all(|l| l.raster.width * l.raster.height * 4 * 5 <= 30_000), "{}", all.layers[0].raster.width);
        assert_eq!(all.lost.iter().filter(|t| t.contains("dots an inch, not 150")).count(), 1, "{:?}", all.lost);
        // Groups, and nothing drawn (as when a copy can't be decrypted): said, and read as a picture.
        let all = read_layers("m", layered("", "<< >>").into(), None, true).unwrap();
        assert!(all.layers.is_empty());
        let blank = "its PDF layers couldn't be drawn, or draw nothing on this page; the page is read as one picture";
        assert_eq!(all.lost, [blank]);
        // What was said of the layers before is kept: a name cut, here.
        let mut objects = layered_objects("", "<< >>");
        objects[4] = format!("<< /Type /OCG /Name ({}) >>", "A".repeat(300));
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert_eq!(all.lost, [format!("1 PDF layer names are cut to {MAX_NAME} characters").as_str(), blank]);
    }

    #[test]
    fn many_groups_of_one_name_are_numbered_in_linear_time() {
        let n = 30_000;
        let mut objects = layered_objects("", "<< >>");
        objects.truncate(4);
        let refs: Vec<String> = (5..5 + n).map(|i| format!("{i} 0 R")).collect();
        objects[0] = format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{}] /D << >> >> >>", refs.join(" "));
        objects.extend((0..n).map(|_| "<< /Type /OCG /Name (Rio) >>".to_string()));
        let pdf = Pdf::new(build(&objects)).unwrap();
        let start = std::time::Instant::now();
        let names: Vec<String> = groups(&pdf).0.into_iter().map(|g| g.name).collect();
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
        let named = (names[0].as_str(), names[1].as_str(), names[MAX_LAYERS - 1].as_str(), names[n - 1].as_str());
        assert_eq!((names.len(), named), (n, ("Rio", "Rio (2)", "Rio (64)", "")));
    }

    #[test]
    fn long_labels_nested_in_the_order_give_names_of_a_bounded_length() {
        // 30 collections, one in another, each labelled with 16 KiB of text, round 30,000 groups:
        // a name spelled out in full would be 480 KiB long, for each of the groups.
        let n = 30_000;
        let label = "L".repeat(16 << 10);
        let refs: Vec<String> = (5..5 + n).map(|i| format!("{i} 0 R")).collect();
        let order = format!("{}{}{}", format!("[({label}) ").repeat(30), refs.join(" "), "]".repeat(30));
        let mut objects = layered_objects("", "<< >>");
        objects.truncate(4);
        objects[0] = format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{}] /D << /Order {order} >> >> >>", refs.join(" "));
        objects.extend((0..n).map(|_| "<< /Type /OCG /Name (Rio) >>".to_string()));
        let pdf = Pdf::new(build(&objects)).unwrap();
        let start = std::time::Instant::now();
        let (groups, cut, _) = groups(&pdf);
        let names: Vec<String> = groups.into_iter().map(|g| g.name).collect();
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
        assert_eq!((names.len(), cut), (n, MAX_LAYERS));
        let longest = names.iter().map(|name| name.chars().count()).max().unwrap_or(0);
        // The cut text, its "…", and the number a repeated name gets.
        assert!(longest <= MAX_NAME + 1 + " (30000)".len(), "{longest} characters");
        assert!(names[0].starts_with("LLL") && names[0].ends_with('…'), "{}", &names[0][..40]);
    }

    #[test]
    fn groups_past_the_cap_are_counted_not_named() {
        // 70 groups, the last with a name longer than MAX_NAME: past the cap it is never named, so
        // no name of a layer that isn't one is said to be cut.
        let mut objects = layered_objects(SQUARES, "<< >>");
        let refs: Vec<String> = (5..75).map(|n| format!("{n} 0 R")).collect();
        objects[0] = format!("<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [{}] /D << >> >> >>", refs.join(" "));
        objects.extend((9..74).map(|n| format!("<< /Type /OCG /Name (G{n}) >>")));
        objects.push(format!("<< /Type /OCG /Name ({}) >>", "A".repeat(300)));
        let pdf = Pdf::new(build(&objects)).unwrap();
        let (groups, cut, _) = groups(&pdf);
        assert_eq!((groups.len(), cut), (70, 0));
        assert_eq!((groups[MAX_LAYERS - 1].name.as_str(), groups[MAX_LAYERS].name.as_str()), ("G68", ""));
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        assert!(!all.lost.iter().any(|t| t.contains("cut to")), "{:?}", all.lost);
    }

    #[test]
    fn content_the_layers_show_otherwise_than_the_pdf_opens_is_said() {
        // A magenta square shown only when Relevo and Água are both on (`/P /AllOn`): in no layer.
        let mut objects = layered_objects(&format!("{SQUARES} /OC /m BDC 1 0 1 rg 0 20 10 10 re f EMC"), "<< >>");
        objects[2] = objects[2].replace("/c 7 0 R", "/c 7 0 R /m 9 0 R");
        objects.push("<< /Type /OCMD /OCGs [5 0 R 6 0 R] /P /AllOn >>".into());
        let all = read_layers("m", build(&objects).into(), None, true).unwrap();
        // How much of the page, and which layers, are said.
        let said = |all: &PdfLayers, end: &str| all.lost.texts().find(|t| t.ends_with(end)).map(str::to_string);
        let missing = " of the page as the PDF opens is in none of its PDF layers shown (such as content shown only when several are on)";
        let share = said(&all, missing).unwrap_or_else(|| panic!("{:?}", all.lost));
        assert!(share.starts_with(|c: char| c.is_ascii_digit()) && share.contains("% of"), "{share}");
        // Água's square at 40 points is in Relevo's content, its square at 60 outside: with Relevo
        // off, the PDF shows only the one at 60, but Água's layer, shown, has both.
        let content = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f /OC /b BDC 0 0 1 rg 40 0 10 10 re f EMC EMC \
                       /OC /b BDC 0 0 1 rg 60 0 10 10 re f EMC";
        let all = read_layers("m", layered(content, "<< /Order [5 0 R [6 0 R]] /OFF [5 0 R] >>").into(), None, true).unwrap();
        assert_eq!((all.layers[0].name.as_str(), all.layers[0].visible), ("Relevo / Água", true));
        let hidden = " of the page (for example, in a group that is off, where the layer has content outside it too)";
        let layer = said(&all, hidden).unwrap_or_else(|| panic!("{:?}", all.lost));
        assert!(layer.starts_with("its PDF layer 'Relevo / Água' shows content the PDF hides as it opens, on "), "{layer}");
        assert!(said(&all, missing).is_none(), "{:?}", all.lost);
        // Quadro, nested in Relevo too, hides Água's square at 40 points under its own there, and
        // has one at 0 outside Relevo: both layers show content the PDF hides, and both are named.
        let two = "/OC /a BDC 0 1 0 rg 20 0 10 10 re f /OC /b BDC 0 0 1 rg 40 0 10 10 re f EMC \
                   /OC /c BDC 1 1 0 rg 40 0 10 10 re f EMC EMC /OC /b BDC 0 0 1 rg 60 0 10 10 re f EMC \
                   /OC /c BDC 1 1 0 rg 0 0 10 10 re f EMC";
        let all = read_layers("m", layered(two, "<< /Order [5 0 R [7 0 R 6 0 R]] /OFF [5 0 R] >>").into(), None, true).unwrap();
        let layers = said(&all, hidden).unwrap_or_else(|| panic!("{:?}", all.lost));
        let both = "2 of its PDF layers show content the PDF hides as it opens: 'Relevo / Quadro', 'Relevo / Água', on ";
        assert!(layers.starts_with(both), "{layers}");
        // Layers that stack up to the page as it opens say neither.
        let all = read_layers("m", layered(SQUARES, "<< /Order [5 0 R [6 0 R]] /OFF [5 0 R] >>").into(), None, true).unwrap();
        assert!(said(&all, hidden).is_none() && said(&all, missing).is_none(), "{:?}", all.lost);
    }

    /// Each drawing of a layer rewrites the update at the end of one copy of the file: the file
    /// isn't copied again for each, and a copy holds one update, the last.
    #[test]
    fn each_drawing_rewrites_the_update_at_the_end_of_one_copy() {
        let bytes = layered_pdf("<< >>");
        let id = |n| ObjectIdentifier::new(n, 0);
        let all = [id(5), id(6), id(7), id(8)];
        let mut copy = Vec::new();
        with_only(&mut copy, &bytes, id(1), id(2), &all, &all).unwrap();
        let (at, longest) = (copy.as_ptr(), copy.len());
        with_only(&mut copy, &bytes, id(1), id(2), &all, &[id(6)]).unwrap();
        assert!(copy.starts_with(&bytes) && copy.len() < longest, "{} bytes", copy.len());
        assert_eq!(copy.as_ptr(), at, "copied again");
        assert_eq!(String::from_utf8_lossy(&copy).matches("/RustGISOnly").count(), 1);
        let pdf = Pdf::new(copy).unwrap();
        assert!(only_on(&pdf));
    }

    /// A GeoPDF whose map is turned 45° on the page: each layer is turned north up within its
    /// share of the samples a page has, not the whole of them, nor is the page as one picture.
    #[test]
    fn layers_of_a_turned_page_are_turned_within_the_samples_a_page_has() {
        let wgs84 = "/Type /GEOGCS /EPSG 4326";
        let turned = vp(wgs84, "0 0 72 36").replace("/GPTS [41 10 41 12 40 12 40 10]", "/GPTS [41 10 42 11 41.5 11.5 40.5 10.5]");
        let mut objects = layered_objects(SQUARES, "<< >>");
        objects[2] = objects[2].replace("/Contents 4 0 R", &format!("/Contents 4 0 R /VP [{turned}]"));
        let max = 30_000;
        let all = read_layers_limited("m", build(&objects).into(), None, true, max).unwrap();
        assert_eq!(all.layers.len(), 4, "{:?}", all.lost);
        let samples: u32 = all.layers.iter().map(|l| l.raster.width * l.raster.height * l.raster.bands.len() as u32).sum();
        assert!(all.layers.iter().all(|l| l.raster.georeferenced), "{:?}", all.lost);
        assert!(samples as usize <= max, "{samples} samples");
        let one = read_limited("m", build(&objects).into(), None, true, max).unwrap();
        assert!(one.georeferenced && (one.width * one.height * 3) as usize <= max, "{} × {}", one.width, one.height);
    }
}
