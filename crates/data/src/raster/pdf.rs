//! PDF pages read as rasters (#2336), on the desktop: a page drawn as a picture by `hayro`, placed
//! where its GeoPDF viewport says (ISO 32000-2 § 12.10: a `/VP` entry whose `/Measure` is of
//! subtype `/GEO`), or else a scan with no coordinates, to place with Georeference.
//!
//! The whole page is drawn, its title and legend too, and the map frame's coordinates run across
//! it, as readers of GeoPDFs do.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_syntax::object::{Array, Dict, MaybeRef, Name, ObjectIdentifier, String as PdfString};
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
/// The largest PDF file read: it is held in memory whole while its page is drawn.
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

/// The PDF's layers, in the order a reader lists them (the top first), with their names.
fn groups(pdf: &Pdf) -> (Vec<Group>, usize) {
    let xref = pdf.xref();
    let Some(props) = xref.get::<Dict>(xref.root_id()).and_then(|c| c.get::<Dict>(b"OCProperties".as_slice())) else {
        return (Vec::new(), 0);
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
    let mut listed = Vec::new();
    if let Some(order) = d.as_ref().and_then(|d| d.get::<Array>(b"Order".as_slice())) {
        walk(&order, xref, &member, ("", &[]), (&mut listed, &mut seen), 0);
    }
    listed.extend(all.into_iter().filter(|id| seen.insert(*id)).map(|id| (id, String::new(), Vec::new())));
    // Only the first MAX_LAYERS are named; the others are layers of none, only counted.
    // A name a group shares with one before it is numbered, so each layer opens again as itself.
    // Each name's count goes on from its last number, so a run of one name is numbered in linear time.
    let (mut groups, mut taken, mut next, mut cut) = (Vec::with_capacity(listed.len()), HashSet::new(), HashMap::new(), 0);
    for (i, (id, prefix, ancestors)) in listed.into_iter().enumerate() {
        let mut name = String::new();
        if i < MAX_LAYERS {
            let (first, was_cut) = full_name(xref, &prefix, id);
            cut += usize::from(was_cut);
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
    (groups, cut)
}

/// A group's `/Name`, or "Unnamed" when it has none or an empty one (whose subdataset would be
/// [`OUTSIDE`]'s).
fn group_name(xref: &XRef, id: ObjectIdentifier) -> (String, bool) {
    let name = xref.get::<Dict>(id).and_then(|g| g.get::<PdfString>(b"Name".as_slice())).map(|n| text(n.as_bytes()));
    name.filter(|n| !n.is_empty()).map_or_else(|| ("Unnamed".into(), false), |n| clip(&n))
}

/// A group's name after the labels it is listed under, cut as [`clip`] cuts it.
fn full_name(xref: &XRef, prefix: &str, id: ObjectIdentifier) -> (String, bool) {
    clip(&format!("{prefix}{}", group_name(xref, id).0))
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
/// entry is text is a collection of its own, labelled by it.
fn walk(
    order: &Array,
    xref: &XRef,
    all: &HashSet<ObjectIdentifier>,
    (prefix, ancestors): (&str, &[ObjectIdentifier]),
    (listed, seen): (&mut Vec<Listed>, &mut HashSet<ObjectIdentifier>),
    depth: usize,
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
                            let under = format!("{} / ", full_name(xref, &prefix, *id).0);
                            let nested: Vec<ObjectIdentifier> = ancestors.iter().copied().chain([*id]).collect();
                            let mut children = Vec::new();
                            walk(&a, xref, all, (&under, &nested), (&mut children, &mut *seen), depth + 1);
                            let n = children.len();
                            listed.splice(*at..*at, children);
                            *at += n;
                        }
                        None => walk(&a, xref, all, (&prefix, ancestors), (&mut *listed, &mut *seen), depth + 1),
                    }
                } else if let Some(label) = o.into_string().filter(|_| i == 0) {
                    prefix = format!("{} / ", clip(&format!("{prefix}{}", clip(&text(label.as_bytes())).0)).0);
                }
            }
        }
    }
}

/// A PDF text string: UTF-16 or UTF-8 after its byte order mark, else PDFDocEncoding.
fn text(b: &[u8]) -> String {
    if let Some(utf16) = b.strip_prefix(&[0xFE, 0xFF]) {
        let units = utf16.chunks(2).map(|c| u16::from_be_bytes([c.first().copied().unwrap_or(0), c.get(1).copied().unwrap_or(0)]));
        return char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
    }
    if let Some(utf8) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(utf8).into_owned();
    }
    b.iter().map(|&c| pdf_doc(c)).collect()
}

/// A byte of PDFDocEncoding (ISO 32000-2 Annex D): Latin-1, but for 0x18-0x1F and 0x80-0xA0.
fn pdf_doc(c: u8) -> char {
    const LOW: [u16; 8] = [0x02D8, 0x02C7, 0x02C6, 0x02D9, 0x02DD, 0x02DB, 0x02DA, 0x02DC];
    const HIGH: [u16; 33] = [
        0x2022, 0x2020, 0x2021, 0x2026, 0x2014, 0x2013, 0x0192, 0x2044, 0x2039, 0x203A, 0x2212, 0x2030, 0x201E, 0x201C, 0x201D, 0x2018,
        0x2019, 0x201A, 0x2122, 0xFB01, 0xFB02, 0x0141, 0x0152, 0x0160, 0x0178, 0x017D, 0x0131, 0x0142, 0x0153, 0x0161, 0x017E, 0xFFFD,
        0x20AC,
    ];
    let mapped = match c {
        0x18..=0x1F => LOW.get(usize::from(c - 0x18)),
        0x80..=0xA0 => HIGH.get(usize::from(c - 0x80)),
        _ => None,
    };
    mapped.and_then(|&u| char::from_u32(u32::from(u))).unwrap_or(char::from(c))
}

/// [`read_layers`], or with `only` the layer of that name alone ("" for [`OUTSIDE`]), drawn as
/// when all are, and kept when empty.
fn layers_limited(name: &str, bytes: PdfData, page: Option<&str>, place: bool, max: usize, only: Option<&str>) -> Result<PdfLayers> {
    let (pdf, number, count) = open(bytes, page)?;
    let (mut groups, cut) = groups(&pdf);
    let mut out = PdfLayers::default();
    // No layers to read: the page as one picture, from this read of the file.
    if groups.is_empty() && only.is_none() {
        out.picture = Some(picture(&pdf, name, (number, count), place, max)?);
        return Ok(out);
    }
    out.lost.extend(more_pages(number, count));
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
            vec![groups.iter().find(|g| g.name == o).ok_or_else(|| DataError::Format(format!("no PDF layer '{o}' on page {number}")))?]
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
    let mut copy = std::sync::Arc::new(Vec::new());
    let mut draw_with = |on: &[ObjectIdentifier]| -> Result<Pixmap> {
        crate::progress::check()?;
        let on: Vec<ObjectIdentifier> = on.iter().chain(&rest).copied().collect();
        with_only(std::sync::Arc::make_mut(&mut copy), pdf.data().as_ref(), pdf.xref().root_id(), pages.into(), &ids, &on)
            .map_err(DataError::Format)?;
        let read = Pdf::new(PdfData::from(copy.clone())).ok();
        let drawn = read.as_ref().filter(|c| only_on(c)).and_then(|c| c.pages().get(number - 1).map(|p| render(p, scale, TRANSPARENT)));
        drawn.ok_or_else(|| DataError::Format("its PDF layers can't be drawn one by one".into()))
    };
    // A layer kept when it has something, or when asked for by name; else its name kept in `empty`.
    let mut empty = Vec::new();
    let mut add = |out: &mut PdfLayers, key: &str, visible: bool, (r, any): (Raster, bool)| {
        if any || only.is_some() {
            let (name, raster) = (r.name.clone(), if place { place_by_viewport(r, page, scale, share) } else { r });
            out.layers.push(PdfLayer { name, visible, subdataset: format!("{number}{LAYER_MARK}{key}"), raster });
        } else if !key.is_empty() {
            empty.push(format!("'{key}'"));
        }
    };
    let none = draw_with(&[])?;
    // A nested group is drawn with the groups it is in on, and kept where it changes their drawing.
    // Theirs is kept while the next group (a sibling, listed next to it) is in the same ones: one
    // drawing of them at a time, drawn once for each run of siblings; and so is the drawing of
    // those of them on as the PDF opens, for the check below. With the one of no group on and the
    // group's, and the page as the PDF opens it (for the check below, when all are read), at most
    // five drawings of the page are held at once.
    let mut under: Option<(Vec<ObjectIdentifier>, Pixmap)> = None;
    let mut on_under: Option<(Vec<ObjectIdentifier>, Pixmap)> = None;
    // The layers shown, stacked over the content in none, against the page as the PDF opens it:
    // content shown only when several groups are on (an OCMD's `/AllOn`) is in no layer, and a
    // layer drawn with a group it is in on can show content of it the PDF hides (one flag a layer).
    // Where a layer shown changes the page, and each one's pixels the page as it opens hides.
    let opened = only.is_none().then(|| render(page, scale, TRANSPARENT));
    let (opened_px, none_px) =
        (opened.as_ref().map(|o| o.data_as_u8_slice().as_chunks::<4>().0), none.data_as_u8_slice().as_chunks::<4>().0);
    let hides = |i: usize| opened_px.is_some_and(|o| o.get(i) == none_px.get(i));
    let (mut shown, mut showing): (Vec<bool>, Vec<String>) = (Vec::new(), Vec::new());
    // Each layer drawn is counted, for the progress, and Cancel is looked at after each.
    if !picked.is_empty() {
        crate::progress::begin(picked.len());
    }
    for g in picked {
        if !g.ancestors.is_empty() && under.as_ref().is_none_or(|(chain, _)| *chain != g.ancestors) {
            under = Some((g.ancestors.clone(), draw_with(&g.ancestors)?));
        }
        let base = under.as_ref().filter(|(chain, _)| !g.ancestors.is_empty() && *chain == g.ancestors).map_or(&none, |(_, b)| b);
        let on: Vec<ObjectIdentifier> = g.ancestors.iter().copied().chain([g.id]).collect();
        let layer = rgba(&draw_with(&on)?, Some(base), &g.name)?;
        // Shown as a reader shows it: when on, and the groups it is listed under are too, or it
        // changes the page drawn with those of them that are on (`/Order` only lists; what hides
        // content is the group whose content it is drawn in).
        let visible = g.on
            && (g.on_ancestors.len() == g.ancestors.len() || {
                if !g.on_ancestors.is_empty() && on_under.as_ref().is_none_or(|(chain, _)| *chain != g.on_ancestors) {
                    on_under = Some((g.on_ancestors.clone(), draw_with(&g.on_ancestors)?));
                }
                let without =
                    on_under.as_ref().filter(|(chain, _)| !g.on_ancestors.is_empty() && *chain == g.on_ancestors).map_or(&none, |(_, b)| b);
                let with: Vec<ObjectIdentifier> = g.on_ancestors.iter().copied().chain([g.id]).collect();
                draw_with(&with)?.data_as_u8_slice() != without.data_as_u8_slice()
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
        let share = |n: usize| match 100.0 * n as f64 / opened.len().max(1) as f64 {
            p if p < 0.1 => "less than 0.1%".to_string(),
            p => format!("{p:.1}%"),
        };
        if missing > 0 {
            let missing = share(missing);
            out.lost.push(format!(
                "{missing} of the page as the PDF opens is in none of its PDF layers shown (such as content shown only when several are on)"
            ));
        }
        let on = share(hidden);
        let why = "(in a group that is off, where the layer has content outside it too)";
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
    let pixmap = render(page, scale, WHITE);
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
    Ok((r, scale))
}

/// The pixels a point spans when the page is drawn: at [`DPI`], or less where `per_pixel`
/// samples a pixel wouldn't fit in `max` or within the renderer's limit, and then why.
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

/// The page drawn at `scale` pixels a point on `background`.
fn render(page: &Page<'_>, scale: f64, background: AlphaColor<Srgb>) -> Pixmap {
    let settings = PixmapSettings { x_scale: scale as f32, y_scale: scale as f32, bg_color: background };
    hayro::render(page, &RenderCache::new(), &InterpreterSettings::default(), &RenderSettings::default(), &settings)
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
    note: Option<crate::loss::Note>,
}

impl Viewport {
    fn area(&self) -> f64 {
        ((self.bbox[2] - self.bbox[0]) * (self.bbox[3] - self.bbox[1])).abs()
    }
}

/// The page's GeoPDF viewports, and why any that would place it can't be read.
fn viewports(page: &Page<'_>) -> (Vec<Viewport>, Unread) {
    let (mut found, mut unread) = (Vec::new(), Unread::default());
    let Some(vps) = page.raw().get::<Array>(b"VP".as_slice()) else { return (found, unread) };
    // An entry that isn't a viewport's dictionary is counted, not passed over.
    let dicts: Vec<Dict> = vps.iter::<Dict>().collect();
    let strays = vps.raw_iter().count().saturating_sub(dicts.len());
    if strays > 0 {
        unread.add("an entry of its viewports isn't one".into(), strays);
    }
    for vp in dicts {
        let Some(measure) = vp.get::<Dict>(b"Measure".as_slice()) else { continue };
        // A measure in plain units (a drawing's scale) says nothing of the ground.
        if measure.get::<Name>(b"Subtype".as_slice()).is_none_or(|n| n.as_str() != "GEO") {
            continue;
        }
        match viewport(&vp, &measure) {
            Ok(v) => found.push(v),
            Err(why) => unread.add(why, 1),
        }
    }
    (found, unread)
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
fn viewport(vp: &Dict<'_>, measure: &Dict<'_>) -> std::result::Result<Viewport, String> {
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
    let gcs = measure.get::<Dict>(b"GCS".as_slice()).ok_or("it doesn't say its coordinate system")?;
    let epsg = gcs.get::<i64>(b"EPSG".as_slice()).and_then(|c| u32::try_from(c).ok());
    let text = gcs.get::<PdfString>(b"WKT".as_slice()).map(|w| String::from_utf8_lossy(w.as_bytes()).into_owned());
    // As a `.prj` and a code are read together elsewhere (a GeoPackage's): the code, unless the
    // text gives another shift or body; the text alone when the code isn't one RustGIS knows.
    let unknown = |code: u32| format!("its coordinate system, EPSG:{code}, isn't one RustGIS knows");
    let unreadable = |e: String| format!("its coordinate system can't be read ({e})");
    let (crs, note) = match (text.as_deref(), epsg) {
        (Some(t), Some(code)) => match (wkt::read_wkt_over_code(t, code), Crs::from_epsg(code)) {
            (Some(read), _) => read.map_err(unreadable)?,
            (None, Some(crs)) => (crs, None),
            (None, None) => wkt::read_wkt(t).map_err(|_| unknown(code))?,
        },
        (Some(t), None) => wkt::read_wkt(t).map_err(unreadable)?,
        (None, Some(code)) => (Crs::from_epsg(code).ok_or_else(|| unknown(code))?, None),
        (None, None) => return Err("it doesn't say its coordinate system".into()),
    };
    let def = match crs {
        Crs::Epsg(c) => crs::epsg_proj4(c).map(str::to_string),
        Crs::Custom(_) => crs.custom_def().map(|d| d.proj4.clone()),
        _ => None,
    };
    Ok(Viewport { bbox, gpts, lpts, crs, def, note })
}

/// `r`, the drawn page at `scale` pixels a point, placed by the largest of its GeoPDF viewports:
/// left a scan when it has none, or none that can be used (said in `lost`). Turned north up, it
/// holds at most `max` samples.
fn place_by_viewport(mut r: Raster, page: &Page<'_>, scale: f64, max: usize) -> Raster {
    let (mut found, unread) = viewports(page);
    let unplaced = "it opens without coordinates";
    if found.is_empty() {
        if let Some(why) = &unread.first {
            r.lost.push(format!("{} ({why}, the first): {unplaced}", unusable_frames(unread.count)));
        }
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
        let content = "0 0 1 rg 0 0 10 10 re f";
        build(&[
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!("<< /Type /Page /Parent 2 0 R /MediaBox [{media}] /Contents 4 0 R {extra} >>"),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ])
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
        let (groups, cut) = groups(&pdf);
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
        let (groups, cut) = groups(&pdf);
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
        let hidden = " of the page (in a group that is off, where the layer has content outside it too)";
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
