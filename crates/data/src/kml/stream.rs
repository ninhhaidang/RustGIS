//! A KML document, or a KMZ's, too large to hold as text read from its file a placemark at a time
//! ([`read_file`]): the same reader as [`super::read`], fed one placemark at a time. A first pass
//! collects what a placemark may name from anywhere in the document (styles, schemas, the folders'
//! names) and the ground overlays; a second reads each placemark, counting what its layer's columns
//! need (their types, the kinds of geometry, the styles drawn with) without keeping it; a third reads
//! them again into the layers' columns. What is held is limited by the whole-read budget
//! ([`crate::source::read_budget`]) instead of the file's size, counted as it grows: the layers'
//! columns, what the first pass collected (styles, style maps, schemas, folder names), what the
//! second counted, a KMZ's pictures, and the one placemark being read.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use quick_xml::events::{BytesStart, Event};
use roxmltree::{Node, ParsingOptions};

use super::{Columns, FIXED, GroundOverlay, KINDS, Layer, MAX_OVERLAYS, Overlays, Reader, Row};
use crate::columns::ReadBuilder;
use crate::io::TextColumn;
use crate::{DataError, Dataset, FieldType, ReadReport, Result, Value};

/// Bytes read ahead from the file.
const BUFFER: usize = 1 << 20;

/// Bytes read between looks at Cancel, each counted for the progress.
const PACE: usize = 1 << 16;

/// How many times its text one element read alone may take while it is read: its text, the parsed
/// document's nodes, and the coordinates and values read from it.
const ELEMENT_WORK: usize = 8;

/// Whether the KML or KMZ at `path` is read from its file ([`read_file`]): past the size every
/// computer reads whole, or a KMZ whose documents, which the whole read expands together within
/// that size, expand past it. Their sizes are the archive's claims, read from its list of members:
/// a claim past the truth costs only the read from the file, which holds the real bytes to the
/// budget, and one short of it is refused by the whole read, saying to open the document itself.
pub fn reads_from_file(path: &Path) -> bool {
    let above = TEST_ABOVE.with(std::cell::Cell::get).unwrap_or(crate::io::BYTES_FLOOR);
    // Checked against the open guard before touching the path; a path the grant refuses is
    // the read's to refuse, saying why. Stat before opening so a FIFO doesn't block here.
    if crate::open_guard::check(path).is_err() {
        return false;
    }
    let Ok(meta) = std::fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    if meta.len() > above {
        return true;
    }
    let Ok(mut file) = crate::provenance::open(path) else { return false };
    let Ok(meta) = file.metadata() else { return false };
    if !meta.is_file() {
        return false;
    }
    if meta.len() > above {
        return true;
    }
    let mut head = [0u8; 4];
    let kmz = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("kmz"))
        || file.read(&mut head).is_ok_and(|n| head.get(..n).is_some_and(|h| h.starts_with(b"PK\x03\x04")));
    if !kmz {
        return false;
    }
    // A list that can't be read is the whole read's to refuse, saying why.
    let mut total = 0u64;
    crate::zip::visit_entries(
        &mut file,
        |n| n.to_ascii_lowercase().ends_with(".kml"),
        |e, _| {
            total = total.saturating_add(e.size);
            Ok(())
        },
    )
    .is_ok_and(|_| total > above)
}

thread_local! {
    /// A smaller size past which [`reads_from_file`] holds, for the tests on this thread.
    static TEST_ABOVE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Runs `f` with [`reads_from_file`] true past `len` bytes on the calling thread only, restored
/// even if `f` panics. For tests, here and in the crates above.
#[doc(hidden)]
pub fn with_reads_from_file_above<T>(len: u64, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<u64>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_ABOVE.with(|c| c.set(self.0));
        }
    }
    let _restore = Restore(TEST_ABOVE.with(|c| c.replace(Some(len))));
    f()
}

/// A document read from its file: its layers, and its ground overlays, or why they couldn't be read
/// (the layers are read all the same).
pub struct FileRead {
    pub layers: Vec<Layer>,
    pub overlays: std::result::Result<Overlays, String>,
    /// Links left unread when no vector layer can report them. The caller reports these
    /// beside a drawn overlay or includes them in the refusal if nothing can be drawn.
    pub unread_links: Option<String>,
    /// Model placemarks left unread when there is no layer to carry their loss notice.
    pub unread_models: Option<String>,
    /// The file's version as it was read.
    pub stamp: Stamp,
    /// The bytes the whole-read budget leaves beside the layers and a KMZ's pictures, for the
    /// pictures to be drawn within ([`FileRead::room`]).
    room: usize,
    /// The budget, held while the pictures are drawn.
    _reserved: crate::source::read_budget::Reserved,
}

/// A file's version as it was read ([`FileRead::stamp`]), to tell later whether it changed.
#[derive(PartialEq, Eq)]
pub struct Stamp(crate::provenance::FileVersion);

impl Stamp {
    /// The file at `path` as it is now, if it can be looked at.
    pub fn of(path: &Path) -> Option<Stamp> {
        std::fs::metadata(path).ok().map(|meta| Stamp(crate::provenance::FileVersion::of(&meta)))
    }
}

impl FileRead {
    /// What the whole-read budget leaves for the ground overlays' pictures to be drawn in: a plain
    /// KML's pictures read from beside it, and every picture decoded. Held until this is dropped.
    pub fn room(&self) -> usize {
        self.room
    }
}

/// Reads the KML or KMZ at `path` from its file ([`FileRead`]), as [`super::read`] reads it whole,
/// with what it holds limited by the whole-read budget. A KMZ's pictures are copied within what the
/// layers leave of it, and within the size every computer reads, as [`super::ground_overlays`]
/// copies them.
pub fn read_file(path: &Path) -> Result<FileRead> {
    read_file_with(path, true)
}

/// [`read_file`] for its layers only: a KMZ's pictures aren't copied, and no overlay is given.
pub fn read_layers(path: &Path) -> Result<Vec<Layer>> {
    read_file_with(path, false).map(|read| read.layers)
}

fn read_file_with(path: &Path, pictures: bool) -> Result<FileRead> {
    let file_name = path.to_string_lossy().into_owned();
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("layer").to_string();
    // Held until the rows are returned, so a read starting meanwhile plans for what is left.
    let reserved = crate::source::read_budget::reserve();
    let budget = usize::try_from(reserved.bytes()).unwrap_or(usize::MAX);
    let refusal = || DataError::Format(crate::source::whole_read_refusal_of(&file_name, reserved.bytes(), reserved.cap()));
    let mut doc = Doc::open(path, &file_name)?;
    // Each pass parses the same elements, so each may take the document's namespace work.
    let mut namespaces = crate::xml::namespace_budget(usize::try_from(doc.size).unwrap_or(usize::MAX)).saturating_mul(3);
    let mut opts = Options { file_name: &file_name, budget, namespaces: &mut namespaces, refusal: &refusal };

    // What the read holds, counted as it grows, each element read refused past the budget: a
    // KMZ's list of its documents first.
    if doc.held > budget {
        return Err(refusal());
    }
    let kept = std::cell::Cell::new(doc.held);
    let keep = |bytes: usize| {
        if bytes > budget {
            return Err(refusal());
        }
        kept.set(bytes);
        Ok(())
    };

    // What a placemark may name from anywhere in the document, and the ground overlays.
    let mut scan = Scan::default();
    let mut reader = Reader::new();
    let listed = doc.held;
    let no_names = HashMap::new();
    walk(&mut doc, opts.again(), Pass::Scan, &no_names, &|| kept.get(), |found, node, _| {
        scan.collect(&mut reader, node);
        if let Found::FolderName(at) = found {
            scan.folder_name(at, super::text_of(&node.first_element_child().unwrap_or(node)));
        }
        keep(listed.saturating_add(scan.held).saturating_add(reader.held))
    })?;
    let strings: HashSet<(&str, &str)> = scan.strings.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();

    // Each placemark read and counted, not kept.
    let mut tally = Tally::default();
    doc.rewind()?;
    walk(&mut doc, opts.again(), Pass::Tally, &scan.folders, &|| kept.get(), |found, node, folders| {
        let Some(element) = node.first_element_child() else { return Ok(()) };
        match found {
            Found::Placemark => {
                reader.placemark(&element, &strings, folders);
                for row in reader.rows.drain(..) {
                    tally.add(&row);
                }
            }
            Found::NetworkLink if super::names_a_file(&element) => reader.network_links += 1,
            _ => {}
        }
        keep(listed.saturating_add(scan.held).saturating_add(reader.held).saturating_add(tally.held))
    })?;
    doc.finish()?;
    reader.add_declared(scan.fields.iter().map(String::as_str));
    keep(listed.saturating_add(scan.held).saturating_add(reader.held).saturating_add(tally.held))?;

    // The columns, each typed by its values in its layer, as the whole read types them.
    let has_ids = tally.has_ids;
    let Columns { fields, fixed_fields, keys, renamed } = reader.columns(has_ids, |_, k| tally.repeat.get(k).copied().unwrap_or(true));
    let column_of: HashMap<&str, usize> = keys.iter().enumerate().map(|(i, (k, _))| (k.as_str(), i)).collect();
    let present: Vec<usize> = (0..KINDS.len()).filter(|&k| tally.rows.get(k).is_some_and(|&n| n > 0)).collect();
    let typed: Vec<Vec<FieldType>> = (0..KINDS.len())
        .map(|k| {
            let (Some(strings), Some(types)) = (reader.string_keys.get(k), tally.types.get(k)) else { return Vec::new() };
            fields
                .iter()
                .enumerate()
                .map(|(c, _)| match c.checked_sub(fixed_fields).and_then(|i| keys.get(i)) {
                    Some((key, _)) if !strings.contains(key) => types.get(key).map_or(FieldType::Text, |t| t.ty()),
                    _ => FieldType::Text,
                })
                .collect()
        })
        .collect();

    // Each placemark read again into its layer's columns, by a reader of its own (what the first
    // counted isn't counted twice) that takes the first's styles, style maps, keys and inline
    // styles, not copies, and gives them back.
    let mut builders: Vec<Option<ReadBuilder>> =
        (0..KINDS.len()).map(|k| present.contains(&k).then(|| ReadBuilder::new(&fields))).collect();
    let mut again = Reader::new();
    lend(&mut reader, &mut again);
    // What is held besides the columns.
    let besides = |again: &Reader| listed.saturating_add(scan.held).saturating_add(again.held).saturating_add(tally.held);
    let built = std::cell::Cell::new(ReadBuilder::empty_bytes().saturating_mul(KINDS.len()));
    keep(besides(&again).saturating_add(built.get()))?;
    doc.rewind()?;
    walk(&mut doc, opts.again(), Pass::Build, &scan.folders, &|| kept.get(), |found, node, folders| {
        let (Found::Placemark, Some(element)) = (found, node.first_element_child()) else { return Ok(()) };
        again.placemark(&element, &strings, folders);
        crate::progress::check()?;
        let held = besides(&again);
        for row in again.rows.drain(..) {
            let Some(k) = KINDS.iter().position(|(t, _)| *t == row.geometry.kind()) else { continue };
            let Some(types) = typed.get(k) else { continue };
            let others: usize =
                builders.iter().enumerate().filter(|(j, _)| *j != k).filter_map(|(_, b)| b.as_ref()).map(ReadBuilder::held_bytes).sum();
            let left = budget.saturating_sub(held).saturating_sub(others);
            let attrs = row_values(row.clone_fixed(has_ids), &row.data, &column_of, fixed_fields, types);
            let Some(Some(builder)) = builders.get_mut(k) else { continue };
            let shape = match row.heights {
                Some(heights) => heights.shape(row.geometry)?,
                None => crate::Shape::flat(row.geometry),
            };
            builder.push_next_shape(Some(shape), attrs, left, refusal)?;
        }
        built.set(builders.iter().flatten().map(ReadBuilder::held_bytes).sum());
        keep(held.saturating_add(built.get()))
    })?;
    lend(&mut again, &mut reader);
    doc.version.check(&doc.file, &file_name)?;
    // A KMZ's pictures, within what the layers leave of the budget.
    let mut room = budget.saturating_sub(kept.get());

    let mut layers = Vec::new();
    let mut given = Vec::new();
    let mut heights = Vec::new();
    for &k in &present {
        let (Some((kind, label)), Some(Some(builder)), Some(types)) = (KINDS.get(k), builders.get_mut(k).map(Option::take), typed.get(k))
        else {
            continue;
        };
        let title = if present.len() == 1 { name.clone() } else { format!("{name} {label}") };
        let mut fields = fields.clone();
        for (field, ty) in fields.iter_mut().zip(types) {
            field.ty = *ty;
        }
        let mut dataset = Dataset::new(title, *kind, fields);
        dataset.features = builder.finish();
        heights.push(tally.zm.get(k).copied().unwrap_or_default().record(&mut dataset));
        let styles = tally.used.get(k).into_iter().flatten().filter_map(|id| reader.styles.get(id).map(|s| (id.clone(), *s))).collect();
        layers.push(Layer { dataset, report: ReadReport::default(), styles });
        given.extend(super::BITS.get(k));
    }
    reader.say(&name, &renamed, has_ids, &given, &mut layers, heights);
    let overlays = if pictures { doc.pictures(scan.overlays, scan.all_overlays, &mut room)? } else { Ok((Vec::new(), 0, 0)) };
    // With no layer to say them with: refused here for layers only, else left to the caller, which
    // knows once the overlays are drawn whether anything is.
    let mut unread_links = None;
    let mut unread_models = None;
    if layers.is_empty() && (reader.network_links > 0 || reader.skipped_models > 0) {
        if !pictures {
            let said = super::nothing_to_draw_said(reader.skipped_models, reader.network_links);
            return Err(DataError::Format(format!("{file_name}: nothing to draw: {said}")));
        }
        unread_links = (reader.network_links > 0).then(|| super::links_said(reader.network_links));
        unread_models = (reader.skipped_models > 0).then(|| super::models_said(reader.skipped_models));
    }
    doc.version.check(&doc.file, &file_name)?;
    Ok(FileRead { layers, overlays, unread_links, unread_models, room, _reserved: reserved, stamp: Stamp(doc.version) })
}

/// Moves what the passes share (styles, style maps, extended data keys, inline styles, and the
/// count of what they hold) from one reader to the other.
fn lend(from: &mut Reader, to: &mut Reader) {
    to.styles = std::mem::take(&mut from.styles);
    to.maps = std::mem::take(&mut from.maps);
    to.keys = std::mem::take(&mut from.keys);
    to.inline = std::mem::take(&mut from.inline);
    to.held = std::mem::take(&mut from.held);
}

impl Row {
    /// Its fixed columns' values ([`FIXED`]; the id only when the layers have one).
    fn clone_fixed(&self, has_ids: bool) -> Vec<Value> {
        let text = |t: &Option<String>| t.clone().map(Value::Text).unwrap_or_default();
        let mut values = vec![
            text(&self.name),
            text(&self.description),
            if self.folder.is_empty() { Value::Null } else { Value::Text(self.folder.clone()) },
            text(&self.style),
        ];
        if has_ids {
            values.push(text(&self.id));
        }
        values
    }
}

/// A row's values: its fixed columns', then each extended data key's in its column's type, as the
/// whole read types them (`type_text_columns_keeping`): text kept as it is in a Text column, and in
/// another type, empty text as no value and the rest parsed.
fn row_values(
    mut values: Vec<Value>,
    data: &[(String, String)],
    column_of: &HashMap<&str, usize>,
    fixed_fields: usize,
    types: &[FieldType],
) -> Vec<Value> {
    values.resize(types.len(), Value::Null);
    for (key, text) in data {
        let Some(c) = column_of.get(key.as_str()).map(|i| fixed_fields + i) else { continue };
        let (Some(slot), Some(&ty)) = (values.get_mut(c), types.get(c)) else { continue };
        *slot = match ty {
            FieldType::Text => Value::Text(text.clone()),
            _ if text.trim().is_empty() => Value::Null,
            ty => Value::parse_source(text, ty),
        };
    }
    values
}

/// What the first pass collects from anywhere in the document.
#[derive(Default)]
struct Scan {
    /// The names of the folders that have one, by the order the folders open in.
    folders: HashMap<usize, String>,
    /// The (schema id, field name) pairs the schemas declare `string`.
    strings: HashSet<(String, String)>,
    /// The fields the schemas declare, in order.
    fields: Vec<String>,
    /// The first ground overlays, each laid out or not (`None`), and how many there are.
    overlays: Vec<Option<GroundOverlay>>,
    all_overlays: usize,
    /// About the bytes it holds, counted as it grows.
    held: usize,
}

impl Scan {
    /// Collects what an element read alone holds: styles (into `reader`), schemas and overlays.
    fn collect(&mut self, reader: &mut Reader, root: Node) {
        reader.collect_styles(root);
        for (a, b) in super::schema_strings(root) {
            if self.strings.insert((a.to_string(), b.to_string())) {
                self.held = self.held.saturating_add(super::kept_bytes(a)).saturating_add(super::kept_bytes(b));
            }
        }
        for field in super::schema_fields(root) {
            self.held = self.held.saturating_add(super::kept_bytes(field));
            self.fields.push(field.to_string());
        }
        for g in root.descendants().filter(|n| n.is_element() && super::local(n) == "GroundOverlay") {
            self.all_overlays += 1;
            if self.overlays.len() < MAX_OVERLAYS {
                let overlay = super::overlay_of(&g);
                let text = overlay.as_ref().map_or(0, |o| o.name.len().saturating_add(o.href.len()));
                self.held = self.held.saturating_add(size_of::<Option<GroundOverlay>>()).saturating_add(text);
                self.overlays.push(overlay);
            }
        }
    }

    /// Keeps the name of the folder opened `at`th. Counted twice: the later passes hold a copy of
    /// it while the folder is open.
    fn folder_name(&mut self, at: usize, name: String) {
        let held = |name: &str| super::kept_bytes(name).saturating_mul(2).saturating_add(size_of::<usize>());
        self.held = self.held.saturating_add(held(&name));
        if let Some(old) = self.folders.insert(at, name) {
            self.held = self.held.saturating_sub(held(&old));
        }
    }
}

/// What the second pass counts of the rows, which the third needs before it reads them again.
#[derive(Default)]
struct Tally {
    /// Rows and altitude counts, by kind ([`KINDS`]).
    rows: [usize; 3],
    zm: [super::HeightCounts; 3],
    has_ids: bool,
    /// Each kind's extended data values, typed as they come, by key.
    types: [HashMap<String, TextColumn>; 3],
    /// The keys named like a fixed column, and whether every row's value only repeats it.
    repeat: HashMap<String, bool>,
    /// The styles each kind's rows draw with, in the order first drawn.
    used: [Vec<String>; 3],
    seen: [HashSet<String>; 3],
    /// About the bytes it holds, counted as it grows.
    held: usize,
}

impl Tally {
    fn add(&mut self, row: &Row) {
        let Some(k) = KINDS.iter().position(|(t, _)| *t == row.geometry.kind()) else { return };
        let (Some(rows), Some(zm), Some(types), Some(used), Some(seen)) =
            (self.rows.get_mut(k), self.zm.get_mut(k), self.types.get_mut(k), self.used.get_mut(k), self.seen.get_mut(k))
        else {
            return;
        };
        *rows += 1;
        if let Some(heights) = &row.heights {
            zm.add_feature(heights.counts);
        }
        self.has_ids |= row.id.is_some();
        for (key, text) in &row.data {
            match types.get_mut(key) {
                Some(column) => column.add(text),
                None => {
                    self.held = self.held.saturating_add(super::kept_bytes(key)).saturating_add(size_of::<TextColumn>());
                    types.entry(key.clone()).or_default().add(text);
                }
            }
            if let Some(i) = FIXED.iter().position(|f| f.eq_ignore_ascii_case(key)) {
                let repeats = super::repeats(row, i, key);
                let all = self.repeat.entry(key.clone()).or_insert_with(|| {
                    self.held = self.held.saturating_add(super::kept_bytes(key));
                    true
                });
                *all &= repeats;
            }
        }
        if let Some(style) = &row.style
            && !seen.contains(style)
        {
            self.held = self.held.saturating_add(super::kept_bytes(style).saturating_mul(2));
            seen.insert(style.clone());
            used.push(style.clone());
        }
    }
}

/// The document read: a KML file, or a KMZ archive's document read from the archive as a stream.
struct Doc {
    file: File,
    version: crate::provenance::FileVersion,
    /// A KMZ's document, and its folder in the archive.
    member: Option<(crate::zip::Member<File>, String)>,
    /// About the bytes the archive's list of its documents took while one was chosen.
    held: usize,
    /// What the document holds, inflated.
    size: u64,
}

impl Doc {
    fn open(path: &Path, file_name: &str) -> Result<Doc> {
        let mut file = crate::provenance::open(path)?;
        let version = crate::provenance::FileVersion::of(&file.metadata()?);
        let mut head = [0u8; 4];
        let read = file.read(&mut head)?;
        file.seek(SeekFrom::Start(0))?;
        let kmz = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("kmz"))
            || head.get(..read).is_some_and(|h| h.starts_with(b"PK\x03\x04"));
        if !kmz {
            let size = version.len();
            return Ok(Doc { file, version, member: None, held: 0, size });
        }
        let format = |e: String| DataError::Format(format!("{file_name}: {e}"));
        // Only the documents, as the whole read takes only them: the pictures are found when
        // they are copied, and another member, damaged or encrypted, doesn't stop the layers.
        // Pick the winning document on the fly so an archive with thousands of .kml entries
        // never retains every name at once: doc.kml by convention, else the shallowest .kml.
        fn rank(name: &str) -> (bool, usize, &str) {
            (!name.eq_ignore_ascii_case("doc.kml"), name.matches('/').count(), name)
        }
        let mut best: Option<(crate::zip::Entry, u64)> = None;
        let len = crate::zip::visit_entries(
            &mut file,
            |n| n.to_ascii_lowercase().ends_with(".kml"),
            |entry, local| {
                if best.as_ref().is_none_or(|(b, _)| rank(&entry.name) < rank(&b.name)) {
                    best = Some((entry, local));
                }
                Ok(())
            },
        )
        .map_err(format)?;
        let (entry, local) = best.ok_or_else(|| format("no .kml document in the archive".into()))?;
        let entry = crate::zip::resolve_entry(&mut file, len, entry, local).map_err(format)?;
        let held = super::kept_bytes(&entry.name).saturating_add(size_of::<crate::zip::Entry>());
        let dir = entry.name.rsplit_once('/').map(|(d, _)| format!("{d}/")).unwrap_or_default();
        let size = entry.size;
        // Read a window at a time, never held whole: each pass reads it again from its start.
        let member = crate::zip::Member::new(file.try_clone()?, entry).map_err(format)?.held_whole_up_to(0);
        Ok(Doc { file, version, member: Some((member, dir)), held, size })
    }

    /// Reads it again from its start.
    fn rewind(&mut self) -> Result<()> {
        match &mut self.member {
            Some((member, _)) => member.start_again(),
            None => {
                self.file.seek(SeekFrom::Start(0))?;
            }
        }
        Ok(())
    }

    /// Checks a KMZ's document was whole (its size and checksum), once read to its end.
    fn finish(&mut self) -> Result<()> {
        if let Some((member, _)) = &mut self.member {
            member.finish().map_err(DataError::Format)?;
        }
        Ok(())
    }

    /// The ground overlays laid out, with a KMZ's pictures copied within `room` bytes and within
    /// the size every computer reads ([`Overlays`]); another document names its pictures by `href`
    /// only. Cancel is looked at between pictures.
    fn pictures(
        &self,
        overlays: Vec<Option<GroundOverlay>>,
        all: usize,
        room: &mut usize,
    ) -> Result<std::result::Result<Overlays, String>> {
        let mut out = Vec::new();
        let mut undrawn = all.saturating_sub(MAX_OVERLAYS);
        let mut over_budget = 0usize;
        let floor = usize::try_from(crate::io::BYTES_FLOOR).unwrap_or(usize::MAX);
        let mut left = floor.min(*room);
        // A KMZ's members the overlays name, by their paths relative to the document, listed
        // (only them) when the first is needed: a damaged or encrypted one is said for the
        // overlays, and the layers are read all the same.
        let named = |dir: &str, href: &str| [format!("{dir}{href}").to_ascii_lowercase(), href.to_ascii_lowercase()];
        // What the lookup holds while the pictures are copied (the names wanted, the names seen and
        // the entries kept), held back from what the pictures may take. Past `left`, the pictures
        // not yet found are refused for room, not looked for elsewhere.
        let mut lookup = 0usize;
        let mut short = false;
        let entries = match &self.member {
            Some((_, dir)) => {
                let wanted: HashSet<String> = overlays.iter().flatten().flat_map(|o| named(dir, o.href.trim_start_matches("./"))).collect();
                lookup = wanted.iter().map(|n| super::kept_bytes(n)).sum();
                if wanted.is_empty() {
                    Vec::new()
                } else if lookup > left {
                    short = true;
                    Vec::new()
                } else {
                    let mut file = &self.file;
                    // The first entry of each wanted name is the one meant (a later one never
                    // replaces it), kept while it fits: every matching record is still checked
                    // (encryption, for one).
                    let mut seen: HashSet<String> = HashSet::new();
                    let mut kept: Vec<(crate::zip::Entry, u64)> = Vec::new();
                    let len = match crate::zip::visit_entries(
                        &mut file,
                        |n| wanted.contains(&n.to_ascii_lowercase()),
                        |entry, local| {
                            if short || seen.contains(&entry.name.to_ascii_lowercase()) {
                                return Ok(());
                            }
                            let cost = super::kept_bytes(&entry.name).saturating_mul(2).saturating_add(size_of::<crate::zip::Entry>());
                            if lookup.saturating_add(cost) > left {
                                short = true;
                                return Ok(());
                            }
                            lookup = lookup.saturating_add(cost);
                            seen.insert(entry.name.to_ascii_lowercase());
                            kept.push((entry, local));
                            Ok(())
                        },
                    ) {
                        Ok(len) => len,
                        Err(e) => return Ok(Err(e)),
                    };
                    let mut resolved = Vec::with_capacity(kept.len());
                    for (entry, local) in kept {
                        match crate::zip::resolve_entry(&mut file, len, entry, local) {
                            Ok(e) => resolved.push(e),
                            Err(e) => return Ok(Err(e)),
                        }
                    }
                    resolved
                }
            }
            None => Vec::new(),
        };
        // The pictures take what the lookup leaves, and only what they take is kept charged.
        let cap = left.saturating_sub(lookup);
        left = cap;
        for overlay in overlays {
            crate::progress::check()?;
            let Some(overlay) = overlay else {
                undrawn += 1;
                continue;
            };
            let Some((_, dir)) = &self.member else {
                out.push((overlay, None));
                continue;
            };
            let href = overlay.href.trim_start_matches("./");
            let want = format!("{dir}{href}");
            let found = entries.iter().find(|e| e.name.eq_ignore_ascii_case(&want) || e.name.eq_ignore_ascii_case(href));
            let picture = match found {
                Some(entry) if usize::try_from(entry.size).map_or(true, |size| size > left) => {
                    over_budget += 1;
                    continue;
                }
                Some(entry) => match crate::zip::inflate(&self.file, entry, &mut left) {
                    Ok(picture) => Some(picture),
                    Err(e) => return Ok(Err(e)),
                },
                // Perhaps in the archive but not looked up for room: refused, not looked for beside it.
                None if short => {
                    over_budget += 1;
                    continue;
                }
                None => None,
            };
            out.push((overlay, picture));
        }
        // What the pictures took is held with them.
        *room = room.saturating_sub(cap.saturating_sub(left));
        Ok(Ok((out, undrawn, over_budget)))
    }
}

impl Read for Doc {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match &mut self.member {
            Some((member, _)) => member.read(buf),
            None => self.file.read(buf),
        }
    }
}

/// How a pass reads the document: its name in messages, the budget, and the namespace work left
/// for the elements it parses ([`crate::xml::parse_within`]).
struct Options<'a> {
    file_name: &'a str,
    budget: usize,
    namespaces: &'a mut u64,
    /// The refusal past the budget.
    refusal: &'a dyn Fn() -> DataError,
}

impl Options<'_> {
    /// The options for another pass, which takes namespace work from the same budget.
    fn again(&mut self) -> Options<'_> {
        Options { file_name: self.file_name, budget: self.budget, namespaces: self.namespaces, refusal: self.refusal }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pass {
    /// Styles, style maps, schemas and ground overlays anywhere, and each folder's name.
    Scan,
    /// The placemarks, and the links to other files.
    Tally,
    /// The placemarks.
    Build,
}

/// An element read alone.
#[derive(Clone, Copy)]
enum Found {
    /// One holding styles, schemas or overlays.
    Collect,
    /// The name of the folder opened `n`th.
    FolderName(usize),
    Placemark,
    NetworkLink,
}

/// An open element, as [`super::Reader::walk`] would visit it.
struct Frame {
    /// Whether the walk visits this container's children.
    walk: bool,
    /// The namespace declarations it makes, and the bytes they hold.
    declared: usize,
    declared_bytes: usize,
    /// A folder the walk visits: the order it opened in, and whether its first `name` was met.
    folder: Option<(usize, bool)>,
}

/// Reads the document from its start, handing each element `pass` reads alone to `found`, parsed
/// on its own with the namespaces declared around it: the folders' names open around it are given
/// too, in the passes after the first (`folder_names`, by the order the folders open in). `held` is
/// what the read holds besides: one element may take what is left of the budget, divided by
/// [`ELEMENT_WORK`].
fn walk(
    doc: &mut Doc,
    mut opts: Options<'_>,
    pass: Pass,
    folder_names: &HashMap<usize, String>,
    held: &dyn Fn() -> usize,
    mut found: impl FnMut(Found, Node<'_, '_>, &[String]) -> Result<()>,
) -> Result<()> {
    let file_name = opts.file_name;
    crate::progress::begin(usize::try_from(doc.size).unwrap_or(usize::MAX));
    let mut tee = Tee::new(BufReader::with_capacity(BUFFER, &mut *doc));
    // A byte-order mark isn't the document's.
    if tee.fill_buf().is_ok_and(|b| b.starts_with(b"\xEF\xBB\xBF")) {
        tee.consume(3);
    }
    let mut xml = quick_xml::Reader::from_reader(tee);
    let mut buf = Vec::new();
    let mut frames: Vec<Frame> = Vec::new();
    // The namespace declarations of the open elements, as (attribute name, value as written).
    let mut namespaces: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    // The bytes they hold, within the budget with what the read holds besides.
    let mut namespace_bytes = 0usize;
    let mut folders: Vec<String> = Vec::new();
    let mut opened = 0usize;
    // An element being read alone: what it is, and the depth it opened at.
    let mut capture: Option<(Found, usize)> = None;
    let mut elements = false;
    // Whether the root element has closed: XML has one.
    let mut ended = false;
    loop {
        let room = opts.budget.saturating_sub(held().saturating_add(namespace_bytes)) / ELEMENT_WORK;
        xml.get_mut().start_event(room);
        buf.clear();
        let event = match xml.read_event_into(&mut buf) {
            Ok(event) => event,
            Err(e) => return Err(xml.get_ref().failure(file_name, &e.to_string())),
        };
        let tee = xml.get_mut();
        if tee.unstepped >= PACE {
            crate::progress::step(std::mem::take(&mut tee.unstepped))?;
        }
        let (start, empty) = match &event {
            Event::Start(e) => (Some(e), false),
            Event::Empty(e) => (Some(e), true),
            Event::End(_) => (None, false),
            Event::DocType(_) => return Err(DataError::Format(format!("{file_name}: a document with a DTD isn't read"))),
            // One inside an element read alone is parsed with it; one outside is checked here, as
            // the whole read checks every one.
            Event::GeneralRef(r) if capture.is_none() => {
                check_reference(r, file_name)?;
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        let Some(e) = start else {
            // An element closes.
            let Some(frame) = frames.pop() else { continue };
            ended = frames.is_empty();
            namespaces.truncate(namespaces.len().saturating_sub(frame.declared));
            namespace_bytes = namespace_bytes.saturating_sub(frame.declared_bytes);
            if frame.folder.is_some() && pass != Pass::Scan {
                folders.pop();
            }
            if let Some((what, depth)) = capture
                && depth == frames.len()
            {
                capture = None;
                let text = xml.get_mut().taken(file_name, room)?;
                parse_alone(text, &mut opts, |node| found(what, node, &folders))?;
            }
            continue;
        };
        if ended {
            return Err(DataError::Format(format!("{file_name}: the document has a second root element")));
        }
        elements = true;
        let depth = frames.len() + 1;
        if depth > crate::xml::MAX_DEPTH {
            return Err(DataError::Format(format!("{file_name}: {} {} deep", crate::xml::TOO_DEEP, crate::xml::MAX_DEPTH)));
        }
        let local = e.local_name();
        let local: &str = local.as_ref();
        // Visited by the walk: a child of the document or of a container it visits.
        let visited = frames.last().is_none_or(|parent| parent.walk);
        let mut frame = Frame { walk: false, declared: 0, declared_bytes: 0, folder: None };
        if capture.is_none() {
            if visited {
                frame.walk = matches!(local, "Folder" | "Document" | "kml");
                if local == "Folder" {
                    frame.folder = Some((opened, false));
                    if pass != Pass::Scan {
                        folders.push(folder_names.get(&opened).cloned().unwrap_or_default());
                    }
                    opened += 1;
                }
            }
            let what = match pass {
                Pass::Scan => {
                    let folder_name = match frames.last_mut().and_then(|f| f.folder.as_mut()) {
                        Some((at, seen)) if local == "name" && !*seen => {
                            *seen = true;
                            Some(*at)
                        }
                        _ => None,
                    };
                    match folder_name {
                        Some(at) => Some(Found::FolderName(at)),
                        None if local == "Schema" || local == "GroundOverlay" => Some(Found::Collect),
                        None if matches!(local, "Style" | "StyleMap") && has_id(e) => Some(Found::Collect),
                        None => None,
                    }
                }
                _ if !visited => None,
                _ if local == "Placemark" => Some(Found::Placemark),
                Pass::Tally if local == "NetworkLink" => Some(Found::NetworkLink),
                _ => None,
            };
            if let Some(what) = what {
                if namespace_bytes.saturating_add(e.len()) > room {
                    return Err(xml.get_ref().too_large_error(file_name, room));
                }
                let mut head = wrapper(&namespaces);
                head.push(b'<');
                head.extend_from_slice(e.as_bytes());
                if empty {
                    head.extend_from_slice(b"/>");
                    let text = close_wrapper(head, file_name)?;
                    parse_alone(text, &mut opts, |node| found(what, node, &folders))?;
                } else {
                    head.push(b'>');
                    capture = Some((what, frames.len()));
                    xml.get_mut().capture = Some(head);
                }
            }
        }
        // Its own declarations are in scope for its children.
        if capture.is_none() && !empty {
            for attribute in e.attributes().with_checks(false).flatten() {
                let key = attribute.key.as_ref();
                if key == "xmlns" || key.starts_with("xmlns:") {
                    let bytes = key.len().saturating_add(attribute.value.len()).saturating_add(size_of::<(Vec<u8>, Vec<u8>)>());
                    if held().saturating_add(namespace_bytes).saturating_add(bytes) > opts.budget {
                        return Err((opts.refusal)());
                    }
                    namespaces.push((key.as_bytes().to_vec(), attribute.value.as_bytes().to_vec()));
                    namespace_bytes = namespace_bytes.saturating_add(bytes);
                    frame.declared += 1;
                    frame.declared_bytes = frame.declared_bytes.saturating_add(bytes);
                }
            }
        }
        if empty {
            if frame.folder.is_some() && pass != Pass::Scan {
                folders.pop();
            }
            ended = frames.is_empty();
        } else {
            frames.push(frame);
        }
    }
    let tee = xml.into_inner();
    if !tee.carry.is_empty() {
        return Err(DataError::Format(format!("{file_name} is not UTF-8 text")));
    }
    if !frames.is_empty() {
        return Err(DataError::Format(format!("{file_name}: the document ends before its elements close")));
    }
    if !elements {
        return Err(DataError::Format(format!("{file_name}: the document holds no elements")));
    }
    crate::progress::step(tee.unstepped)?;
    Ok(())
}

/// Refuses a reference the whole read refuses: an entity not predefined (a document has no DTD to
/// define one), or a character XML doesn't allow.
fn check_reference(r: &quick_xml::events::BytesRef, file_name: &str) -> Result<()> {
    let name: &str = r;
    let known = if r.is_char_ref() {
        matches!(r.resolve_char_ref(), Ok(Some(c)) if matches!(c, '\t' | '\n' | '\r' | ' '..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..))
    } else {
        matches!(name, "lt" | "gt" | "amp" | "apos" | "quot")
    };
    if known { Ok(()) } else { Err(DataError::Format(format!("{file_name}: an unknown or invalid reference &{name};"))) }
}

/// Whether an element has an `id` attribute.
fn has_id(e: &BytesStart) -> bool {
    e.attributes().with_checks(false).flatten().any(|a| a.key.as_ref() == "id")
}

/// The start of the element an element read alone is put in: it declares the namespaces in scope
/// where the element is, the innermost of each prefix.
fn wrapper(namespaces: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut head = b"<rustgis-element".to_vec();
    let mut seen: HashSet<&[u8]> = HashSet::new();
    for (key, value) in namespaces.iter().rev() {
        if !seen.insert(key) {
            continue;
        }
        // Quoted again with a quote its value doesn't hold, as written.
        let quote = if value.contains(&b'"') { b'\'' } else { b'"' };
        head.push(b' ');
        head.extend_from_slice(key);
        head.push(b'=');
        head.push(quote);
        head.extend_from_slice(value);
        head.push(quote);
    }
    head.push(b'>');
    head
}

/// An element read alone, in its [`wrapper`], closed, as text.
fn close_wrapper(mut text: Vec<u8>, file_name: &str) -> Result<String> {
    text.extend_from_slice(b"</rustgis-element>");
    String::from_utf8(text).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))
}

/// Parses an element read alone, as [`super::read`] parses the document, and hands its document's
/// root (the wrapper, whose child the element is) to `with`.
fn parse_alone(text: String, opts: &mut Options<'_>, with: impl FnOnce(Node<'_, '_>) -> Result<()>) -> Result<()> {
    let parse = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse_within(&text, parse, opts.namespaces).map_err(|e| DataError::Format(format!("{}: {e}", opts.file_name)))?;
    with(doc.root_element())
}

/// The document's bytes as the XML reader takes them: each checked to be UTF-8 and counted for the
/// progress, those of an element read alone kept, and one event refused past the room it has.
struct Tee<R> {
    inner: R,
    /// The text of the element read alone, while it is.
    capture: Option<Vec<u8>>,
    /// The bytes the event being read has taken, and the most it may.
    event: usize,
    room: usize,
    too_large: bool,
    not_utf8: bool,
    /// The start of a character cut by the end of what was read.
    carry: Vec<u8>,
    unstepped: usize,
}

impl<R: BufRead> Tee<R> {
    fn new(inner: R) -> Self {
        Tee { inner, capture: None, event: 0, room: usize::MAX, too_large: false, not_utf8: false, carry: Vec::new(), unstepped: 0 }
    }

    /// Starts an event, which may take `room` bytes, with the element being read alone.
    fn start_event(&mut self, room: usize) {
        (self.event, self.room) = (0, room);
    }

    /// The element read alone, closed in its wrapper.
    fn taken(&mut self, file_name: &str, room: usize) -> Result<String> {
        let text = self.capture.take().unwrap_or_default();
        if text.len() > room {
            return Err(self.too_large_error(file_name, room));
        }
        close_wrapper(text, file_name)
    }

    fn too_large_error(&self, file_name: &str, room: usize) -> DataError {
        DataError::Format(format!(
            "{file_name}: one element, or one run of text, is larger than the {} the whole-read budget leaves for it; split the document or raise the budget",
            crate::io::size_said(room as u64, false)
        ))
    }

    /// The error for a failed read: the room an event had, text that isn't UTF-8, or the XML's.
    fn failure(&self, file_name: &str, error: &str) -> DataError {
        if self.too_large {
            self.too_large_error(file_name, self.room)
        } else if self.not_utf8 {
            DataError::Format(format!("{file_name} is not UTF-8 text"))
        } else {
            DataError::Format(format!("{file_name}: {error}"))
        }
    }
}

/// Checks `bytes`, after the start of a character cut off before them (`carry`), are UTF-8, keeping
/// the start of a character cut off at their end in `carry`.
fn utf8_step(carry: &mut Vec<u8>, mut bytes: &[u8]) -> bool {
    if let Some(&lead) = carry.first() {
        let width = match lead {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return false,
        };
        let need = width - carry.len();
        if bytes.len() < need {
            carry.extend_from_slice(bytes);
            return true;
        }
        let (rest, after) = bytes.split_at(need);
        carry.extend_from_slice(rest);
        if std::str::from_utf8(carry).is_err() {
            return false;
        }
        carry.clear();
        bytes = after;
    }
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(e) if e.error_len().is_none() => {
            carry.extend_from_slice(bytes.get(e.valid_up_to()..).unwrap_or_default());
            true
        }
        Err(_) => false,
    }
}

impl<R: BufRead> Read for Tee<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(out.len());
        if let (Some(to), Some(from)) = (out.get_mut(..n), available.get(..n)) {
            to.copy_from_slice(from);
        }
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Tee<R> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        if self.event > self.room || self.capture.as_ref().is_some_and(|c| c.len() > self.room) {
            self.too_large = true;
            return Err(std::io::Error::other("one element is too large"));
        }
        if self.not_utf8 {
            return Err(std::io::Error::other("not UTF-8 text"));
        }
        self.inner.fill_buf()
    }

    fn consume(&mut self, n: usize) {
        let Tee { inner, capture, carry, not_utf8, .. } = self;
        // What is consumed is what was filled: no read happens here.
        if let Ok(bytes) = inner.fill_buf() {
            let bytes = bytes.get(..n.min(bytes.len())).unwrap_or_default();
            if !utf8_step(carry, bytes) {
                *not_utf8 = true;
            }
            if let Some(capture) = capture {
                capture.extend_from_slice(bytes);
            }
        }
        self.event = self.event.saturating_add(n);
        self.unstepped = self.unstepped.saturating_add(n);
        self.inner.consume(n);
    }
}

#[cfg(test)]
mod tests {
    use super::super::MAX_DEPTH;
    use super::*;

    /// `text` written to a file of its own, read from it.
    fn from_file(file_name: &str, text: &[u8]) -> Result<FileRead> {
        read_fixture(file_name, text, true)
    }

    fn layers_from_file(file_name: &str, text: &[u8]) -> Result<Vec<Layer>> {
        read_fixture(file_name, text, false).map(|file| file.layers)
    }

    fn read_fixture(file_name: &str, text: &[u8], pictures: bool) -> Result<FileRead> {
        let dir = std::env::temp_dir().join(format!("rustgis-kml-stream-{}-{}", std::process::id(), file_name.replace('.', "-")));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file_name);
        std::fs::write(&path, text).unwrap();
        let read = read_file_with(&path, pictures);
        let _ = std::fs::remove_dir_all(&dir);
        read
    }

    fn same(file_name: &str, text: &[u8]) {
        let whole = super::super::read(file_name, text);
        let streamed = from_file(file_name, text).map(|r| r.layers);
        match (whole, streamed) {
            (Ok(whole), Ok(streamed)) => {
                assert_eq!(whole.len(), streamed.len(), "{file_name}: layers");
                for (a, b) in whole.iter().zip(&streamed) {
                    assert_eq!(a.dataset.name, b.dataset.name);
                    assert_eq!(a.dataset.geometry_type, b.dataset.geometry_type);
                    assert_eq!(a.dataset.fields, b.dataset.fields, "{}", a.dataset.name);
                    assert_eq!(a.dataset.features, b.dataset.features, "{}", a.dataset.name);
                    assert_eq!(a.dataset.zm_dropped, b.dataset.zm_dropped);
                    assert_eq!(a.dataset.crs_block, b.dataset.crs_block);
                    for (a, b) in a.dataset.features.rows().zip(b.dataset.features.rows()) {
                        assert_eq!(a.zm(), b.zm());
                    }
                    assert_eq!(a.report.messages, b.report.messages, "{}", a.dataset.name);
                    assert_eq!(a.report.skipped, b.report.skipped);
                    let alone = |l: &Layer| l.report.alone.as_deref().map(|r| (r.messages.clone(), r.skipped));
                    assert_eq!(alone(a), alone(b), "{}", a.dataset.name);
                    assert_eq!(a.styles, b.styles, "{}", a.dataset.name);
                }
            }
            (whole, streamed) => panic!("{file_name}: {:?} vs {:?}", whole.err(), streamed.err()),
        }
    }

    const NS: &str = r#"xmlns="http://www.opengis.net/kml/2.2" xmlns:gx="http://www.google.com/kml/ext/2.2" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xs="http://www.w3.org/2001/XMLSchema""#;

    #[test]
    fn a_kept_placemark_reports_its_models_once_without_losing_the_feature() {
        use crate::loss::LossCode;
        let point = "<Point><coordinates>1,2</coordinates></Point>";
        for (extra, count) in [("", 0), ("<Model/>", 1), ("<MultiGeometry><Model/><Model/></MultiGeometry>", 1)] {
            let text = format!("<kml><Placemark><MultiGeometry>{point}{extra}</MultiGeometry></Placemark></kml>");
            let kmz = crate::zip::write(&[("doc.kml".into(), text.as_bytes().to_vec())]).unwrap();
            for (name, bytes) in [("kept-model.kml", text.as_bytes()), ("kept-model.kmz", kmz.as_slice())] {
                same(name, bytes);
                let layers = super::super::read(name, bytes).unwrap();
                assert_eq!(layers.len(), 1);
                let layer = &layers[0];
                assert_eq!(layer.dataset.features.len(), 1);
                assert_eq!(layer.report.skipped, 0);
                assert_eq!(layer.report.messages.len(), count, "{name}: {extra}");
                if count == 1 {
                    let note = &layer.report.messages[0];
                    assert_eq!(note.loss, Some(LossCode::DroppedElement));
                    assert!(note.text.ends_with("3D model on 1 placemark"), "{}", note.text);
                }
            }
        }
    }

    #[test]
    fn models_beyond_the_geometry_depth_limit_are_still_reported() {
        let point = "<Point><coordinates>1,2</coordinates></Point>";
        for depth in [MAX_DEPTH, MAX_DEPTH + 1, MAX_DEPTH + 4] {
            for (kept, nested) in [(point, "<Model/>"), ("", "<Model/>"), (point, "<ExtendedData><Model/></ExtendedData>")] {
                let text = format!(
                    "<kml><Placemark>{kept}{}{nested}{}</Placemark></kml>",
                    "<MultiGeometry>".repeat(depth),
                    "</MultiGeometry>".repeat(depth)
                );
                let kmz = crate::zip::write(&[("doc.kml".into(), text.as_bytes().to_vec())]).unwrap();
                for (name, bytes) in [("deep-model.kml", text.as_bytes()), ("deep-model.kmz", kmz.as_slice())] {
                    for read in [super::super::read(name, bytes), layers_from_file(name, bytes)] {
                        if kept.is_empty() {
                            let error = read.err().unwrap().to_string();
                            assert!(error.contains("1 placemark is a 3D model"), "{name} at depth {depth}: {error}");
                        } else {
                            let layers = read.unwrap();
                            assert_eq!(layers.len(), 1);
                            let layer = &layers[0];
                            assert_eq!(layer.dataset.features.len(), 1);
                            assert_eq!(layer.report.skipped, 0);
                            let notes = &layer.report.messages;
                            if nested == "<Model/>" {
                                assert_eq!(notes.len(), 1, "{name} at depth {depth}");
                                assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedElement));
                                assert!(notes[0].text.ends_with("3D model on 1 placemark"));
                            } else {
                                assert!(notes.is_empty(), "a Model in metadata is not a geometry");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn deeply_nested_folders_still_report_model_placemarks() {
        let point = "<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>";
        let model = "<Placemark><MultiGeometry><Model/><Model/></MultiGeometry></Placemark>";
        let metadata = "<ExtendedData><Placemark><Model/></Placemark></ExtendedData>";
        // The old folder walk stopped after 63 folders under the kml root.
        for folders in [63, 64, 67] {
            for (kept, nested) in [("", model), (point, model), (point, metadata)] {
                let text = format!("<kml>{kept}{}{nested}{}</kml>", "<Folder>".repeat(folders), "</Folder>".repeat(folders));
                let kmz = crate::zip::write(&[("doc.kml".into(), text.as_bytes().to_vec())]).unwrap();
                for (name, bytes) in [("folders.kml", text.as_bytes()), ("folders.kmz", kmz.as_slice())] {
                    for read in [super::super::read(name, bytes), layers_from_file(name, bytes)] {
                        if kept.is_empty() {
                            let error = read.err().unwrap().to_string();
                            assert!(error.contains("1 placemark is a 3D model"), "{name}, {folders} folders: {error}");
                            continue;
                        }
                        let layers = read.unwrap();
                        assert_eq!(layers.len(), 1);
                        assert_eq!(layers[0].dataset.features.len(), 1);
                        let report = &layers[0].report;
                        let count = usize::from(nested == model);
                        assert_eq!(report.skipped, count);
                        assert_eq!(report.messages.len(), count);
                        if let Some(note) = report.messages.first() {
                            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedFeature));
                            assert!(note.text.contains("1 placemark is a 3D model"), "{}", note.text);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn deeply_nested_points_survive_with_and_without_a_model() {
        for model in ["", "<Model/>"] {
            let text = format!(
                "<kml><Folder><name>Outer</name>{}<Folder><name>Inner</name>\
                 <Placemark><MultiGeometry><Point><coordinates>1,2</coordinates></Point>{model}</MultiGeometry></Placemark>\
                 </Folder>{}</Folder><Placemark><Point><coordinates>3,4</coordinates></Point></Placemark></kml>",
                "<Folder>".repeat(64),
                "</Folder>".repeat(64)
            );
            let kmz = crate::zip::write(&[("doc.kml".into(), text.as_bytes().to_vec())]).unwrap();
            for (name, bytes) in [("nested.kml", text.as_bytes()), ("nested.kmz", kmz.as_slice())] {
                for read in [super::super::read(name, bytes), layers_from_file(name, bytes)] {
                    let layers = read.unwrap();
                    assert_eq!(layers.len(), 1);
                    let layer = &layers[0];
                    let ds = &layer.dataset;
                    assert_eq!(ds.features.len(), 2, "{name}");
                    assert_eq!(ds.features[0].geometry, Some(crate::Geometry::Point(crate::Coord::new(1.0, 2.0))));
                    assert_eq!(ds.features[1].geometry, Some(crate::Geometry::Point(crate::Coord::new(3.0, 4.0))));
                    let folder = ds.field_index("folder").unwrap();
                    assert_eq!(ds.value(0, folder), &crate::Value::Text("Outer / Inner".into()));
                    assert_eq!(ds.value(1, folder), &crate::Value::Null);
                    assert_eq!(layer.report.skipped, 0);
                    let notes = &layer.report.messages;
                    if model.is_empty() {
                        assert!(notes.is_empty(), "{notes:?}");
                    } else {
                        assert_eq!(notes.len(), 1);
                        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedElement));
                        assert!(notes[0].text.ends_with("3D model on 1 placemark"), "{}", notes[0].text);
                    }
                }
            }
        }
    }

    #[test]
    fn model_only_streamed_documents_explain_why_nothing_can_be_drawn() {
        let one = b"<kml><Placemark><Model/></Placemark></kml>";
        let two = b"<kml><Placemark><Model/></Placemark><Placemark><Model/></Placemark></kml>";
        let kmz = crate::zip::write(&[("doc.kml".into(), two.to_vec())]).unwrap();
        let one_error = layers_from_file("model-only.kml", one).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(one_error.ends_with("nothing to draw: 1 placemark is a 3D model, which RustGIS doesn't read"), "{one_error}");
        let two_error = layers_from_file("models-only.kmz", &kmz).err().map(|e| e.to_string()).unwrap_or_default();
        assert!(two_error.ends_with("nothing to draw: 2 placemarks are 3D models, which RustGIS doesn't read"), "{two_error}");
        let full = from_file("models-only-full.kml", one).unwrap();
        assert_eq!(full.unread_models.as_deref(), Some("1 placemark is a 3D model, which RustGIS doesn't read"));

        let mixed =
            b"<kml><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><Placemark><Model/></Placemark><Placemark/></kml>";
        let mixed_kmz = crate::zip::write(&[("doc.kml".into(), mixed.to_vec())]).unwrap();
        for (file_name, bytes) in [("mixed-stream.kml", mixed.as_slice()), ("mixed-stream.kmz", mixed_kmz.as_slice())] {
            let file = from_file(file_name, bytes).unwrap();
            assert_eq!(file.layers.len(), 1, "{file_name}");
            assert_eq!(file.layers[0].report.skipped, 2, "{file_name}");
            assert_eq!(
                file.layers[0].report.messages.iter().map(|m| (m.as_str(), m.loss)).collect::<Vec<_>>(),
                [(
                    "mixed-stream: 2 placemarks without a geometry RustGIS draws were skipped; 1 of them is a 3D model, which RustGIS doesn't read",
                    Some(crate::loss::LossCode::DroppedFeature)
                )],
                "{file_name}"
            );
        }
    }

    /// A document read a placemark at a time gives the layers it gives read whole: folders named
    /// after their placemarks, styles and maps defined after the placemarks naming them, schemas
    /// declared late, duplicate and renamed keys, typed and explicitly text values, altitudes,
    /// mixed geometries, tracks, links and details left out.
    #[test]
    fn a_document_read_a_placemark_at_a_time_reads_as_it_does_whole() {
        let doc = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<kml {NS}><Document><name>Doc</name>
<Folder>
  <Placemark id="p1"><name>A &amp; B</name><styleUrl>#map</styleUrl><description><![CDATA[<b>x</b>]]></description>
    <TimeStamp><when>2020</when></TimeStamp>
    <ExtendedData><Data name="pop"><value>12</value></Data><Data name="code"><value>007</value></Data>
      <Data name="Name"><value>A &amp; B</value></Data><Data name="pop"><value>13</value></Data>
      <Data name="zip"><value xsi:type="xs:string">123</value></Data>
      <SchemaData schemaUrl="#s"><SimpleData name="label">  padded  </SimpleData><SimpleData name="n">1.5</SimpleData></SchemaData></ExtendedData>
    <Point><coordinates>8.5,47.4,10</coordinates></Point></Placemark>
  <Placemark><name>L</name><Style><LineStyle><color>ff0000ff</color><width>3</width></LineStyle></Style>
    <ExtendedData><Data name="pop"><value>x</value></Data><Data name="empty"/></ExtendedData>
    <MultiGeometry><Point><coordinates>1,2</coordinates></Point><LineString><coordinates>0,0 1,1 bad</coordinates></LineString></MultiGeometry></Placemark>
  <name>Late folder name</name>
  <Folder><name> Inner </name>
    <Placemark id="p3"><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 1,0 1,1 0,0</coordinates></LinearRing></outerBoundaryIs>
      <innerBoundaryIs><LinearRing><coordinates>0,0 1,1</coordinates></LinearRing></innerBoundaryIs></Polygon>
      <ExtendedData><Data name="pop"><value>3</value></Data></ExtendedData></Placemark>
    <Placemark><name>none</name></Placemark>
    <Placemark><gx:Track><gx:coord>1 2 3</gx:coord><gx:coord>2 3 4</gx:coord><when>2020</when></gx:Track></Placemark>
  </Folder>
</Folder>
<NetworkLink><Link><href>other.kml</href></Link></NetworkLink>
<NetworkLink><Link><href> </href></Link></NetworkLink>
<Placemark><name>Root</name><styleUrl>#late</styleUrl><Point><coordinates>3,4</coordinates></Point></Placemark>
<Placemark><name>Out of range</name><Point><coordinates>300,4</coordinates></Point></Placemark>
<Placemark/>
<Style id="late"><IconStyle><color>ff00ff00</color><scale>2</scale></IconStyle></Style>
<StyleMap id="map"><Pair><key>normal</key><styleUrl>#late</styleUrl></Pair></StyleMap>
<Schema id="s"><SimpleField name="label" type="string"/><SimpleField name="n" type="double"/><SimpleField name="declared" type="int"/></Schema>
<GroundOverlay><name>G</name><Icon><href>g.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>
<Update><Placemark><name>not walked</name><Point><coordinates>5,5</coordinates></Point></Placemark></Update>
</Document></kml>"##
        );
        same("doc.kml", doc.as_bytes());
        // With a byte-order mark, in a KMZ, and one placemark (a single layer, named as the file).
        same("bom.kml", format!("\u{feff}{doc}").as_bytes());
        let kmz = crate::zip::write(&[("files/x.png".into(), b"png".to_vec()), ("doc.kml".into(), doc.clone().into_bytes())]).unwrap();
        same("doc.kmz", &kmz);
        same(
            "one.kml",
            format!(r#"<kml {NS}><Placemark id="7"><name>x</name><Point><coordinates>1,2</coordinates></Point></Placemark></kml>"#)
                .as_bytes(),
        );
        // An exported layer read back.
        let mut ds = Dataset::new(
            "t",
            crate::GeometryType::Point,
            vec![crate::Field::new("name", FieldType::Text), crate::Field::new("v", FieldType::Integer)],
        );
        ds.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Value::Text("a".into()), Value::Int(5)]);
        ds.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(3.0, 4.0))), vec![Value::Null, Value::Int(-2)]);
        same("exported.kml", crate::interop::to_kml(&ds, Some(0)).unwrap().as_bytes());
    }

    /// The ground overlays read from the file are those read whole, a KMZ's pictures copied.
    #[test]
    fn ground_overlays_read_from_the_file_are_those_read_whole() {
        let overlay = |name: &str, href: &str| {
            format!(
                "<GroundOverlay><name>{name}</name><Icon><href>{href}</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay>"
            )
        };
        let doc = format!(
            r#"<kml {NS}><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>{}{}<GroundOverlay><name>No box</name><Icon><href>a.png</href></Icon></GroundOverlay></Document></kml>"#,
            overlay("A", "pics/a.png"),
            overlay("B", "./b.png")
        );
        for (file_name, bytes) in [
            ("o.kml", doc.clone().into_bytes()),
            (
                "o.kmz",
                crate::zip::write(&[
                    ("kml/doc.kml".into(), doc.clone().into_bytes()),
                    ("kml/pics/a.png".into(), b"aaa".to_vec()),
                    ("b.png".into(), b"bb".to_vec()),
                ])
                .unwrap(),
            ),
        ] {
            let whole = super::super::ground_overlays(file_name, &bytes).unwrap();
            let streamed = from_file(file_name, &bytes).unwrap().overlays.unwrap();
            assert_eq!(whole, streamed, "{file_name}");
        }
    }

    /// What can't be read is refused, saying why: a document that never closes, one nested too
    /// deep, text that isn't UTF-8, a DTD, and one placemark, or one string, past what the budget
    /// leaves for it.
    #[test]
    fn what_cant_be_read_is_refused() {
        let open = format!(r#"<kml {NS}><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>"#);
        let e = from_file("open.kml", open.as_bytes()).err().unwrap().to_string();
        assert!(e.ends_with("the document ends before its elements close"), "{e}");
        let deep = format!("<kml {NS}>{}{}</kml>", "<Folder>".repeat(300), "</Folder>".repeat(300));
        let e = from_file("deep.kml", deep.as_bytes()).err().unwrap().to_string();
        assert!(e.contains(crate::xml::TOO_DEEP), "{e}");
        // Folders nested past the walk's depth are read as whole: their placemarks left out.
        let nested = format!(
            "<kml {NS}>{}<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>{}<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark></kml>",
            "<Folder>".repeat(70),
            "</Folder>".repeat(70)
        );
        same("nested.kml", nested.as_bytes());
        let latin1 =
            format!("<kml {NS}><Placemark><name>Z\u{fc}rich</name><Point><coordinates>1,2</coordinates></Point></Placemark></kml>")
                .replace('\u{fc}', "\u{1}")
                .into_bytes()
                .into_iter()
                .map(|b| if b == 1 { 0xFC } else { b })
                .collect::<Vec<u8>>();
        let e = from_file("latin1.kml", &latin1).err().unwrap().to_string();
        assert!(e.ends_with("is not UTF-8 text"), "{e}");
        let dtd = format!("<!DOCTYPE kml [<!ENTITY a \"b\">]><kml {NS}></kml>");
        let e = from_file("dtd.kml", dtd.as_bytes()).err().unwrap().to_string();
        assert!(e.contains("DTD"), "{e}");
        let big = |inside: &str| {
            format!("<kml {NS}><Document><Placemark>{inside}<Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>")
        };
        let string = big(&format!("<description>{}</description>", "x".repeat(1 << 20)));
        let feature = big(&"<name>x</name>".repeat(100_000));
        let names = format!("<kml {NS}><Document><name>{}</name></Document></kml>", "x".repeat(1 << 20));
        for (file_name, text) in [("string.kml", &string), ("feature.kml", &feature), ("names.kml", &names)] {
            let e = crate::source::read_budget::with_bytes_for_test(1 << 20, || from_file(file_name, text.as_bytes()))
                .err()
                .unwrap()
                .to_string();
            assert!(
                e.contains("one element, or one run of text, is larger than the")
                    && e.contains("bytes the whole-read budget leaves for it"),
                "{file_name}: {e}"
            );
        }
        assert!(from_file("string.kml", string.as_bytes()).is_ok());
        // A reference outside the placemarks is refused as the whole read refuses it, or read as
        // that one reads it.
        let point = "<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark>";
        for (file_name, text) in
            [("entity.kml", format!("<kml {NS}>&missing;{point}</kml>")), ("char.kml", format!("<kml {NS}>&#0;{point}</kml>"))]
        {
            assert!(super::super::read(file_name, text.as_bytes()).is_err(), "{file_name}");
            let e = from_file(file_name, text.as_bytes()).err().unwrap().to_string();
            assert!(e.contains("an unknown or invalid reference"), "{file_name}: {e}");
        }
        same("known.kml", format!("<kml {NS}><Document>&amp;&#65;&#x42;{point}</Document></kml>").as_bytes());
    }

    /// The rows are held to the whole-read budget: past it, the read is refused saying the budget.
    #[test]
    fn the_rows_are_held_to_the_budget() {
        let placemarks: String = (0..5000)
            .map(|i| format!("<Placemark><name>place {i}</name><Point><coordinates>{},1</coordinates></Point></Placemark>", i % 90))
            .collect();
        let text = format!("<kml {NS}><Document>{placemarks}</Document></kml>");
        let e =
            crate::source::read_budget::with_bytes_for_test(64 << 10, || from_file("rows.kml", text.as_bytes())).err().unwrap().to_string();
        assert!(e.contains("the whole-read budget is 65536 bytes."), "{e}");
        same("rows.kml", text.as_bytes());
        // So is what is kept besides them: styles, inline styles and folder names, each small. (Near
        // the budget, the element read next may be what is refused, for the little it leaves.)
        let point = "<Point><coordinates>1,1</coordinates></Point>";
        let styles: String = (0..5000).map(|i| format!("<Style id=\"s{i}\"><LineStyle><width>{i}</width></LineStyle></Style>")).collect();
        let inline: String =
            (0..5000).map(|i| format!("<Placemark><Style><LineStyle><width>{i}</width></LineStyle></Style>{point}</Placemark>")).collect();
        let folders: String = (0..5000).map(|i| format!("<Folder><name>folder {i}</name></Folder>")).collect();
        for (file_name, inside) in [
            ("styles.kml", format!("{styles}<Placemark>{point}</Placemark>")),
            ("inline.kml", inline),
            ("folders.kml", format!("{folders}<Placemark>{point}</Placemark>")),
        ] {
            let text = format!("<kml {NS}><Document>{inside}</Document></kml>");
            let e = crate::source::read_budget::with_bytes_for_test(64 << 10, || from_file(file_name, text.as_bytes()))
                .err()
                .unwrap()
                .to_string();
            assert!(e.contains("the whole-read budget"), "{file_name}: {e}");
            same(file_name, text.as_bytes());
        }
    }

    /// A KMZ is read from its file past the size every computer reads whole, by the archive's
    /// size or by what its documents expand to, as the archive lists them.
    #[test]
    fn a_kmz_is_read_from_its_file_by_what_its_documents_expand_to() {
        let dir = std::env::temp_dir().join(format!("rustgis-kml-route-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let doc = format!(
            "<kml {NS}><Document>{}</Document></kml>",
            "<Placemark><Point><coordinates>1,1</coordinates></Point></Placemark>".repeat(200)
        );
        let path = dir.join("big.kmz");
        std::fs::write(&path, crate::zip::write(&[("doc.kml".into(), doc.clone().into_bytes())]).unwrap()).unwrap();
        let archive = std::fs::metadata(&path).unwrap().len();
        let expands = doc.len() as u64;
        assert!(archive < expands);
        assert!(!with_reads_from_file_above(expands, || reads_from_file(&path)));
        // Under the size by its length, past it by its document.
        let between = archive.max(expands / 2);
        assert!(between >= archive && between < expands);
        assert!(with_reads_from_file_above(between, || reads_from_file(&path)));
        let plain = dir.join("small.kml");
        std::fs::write(&plain, &doc).unwrap();
        assert!(!with_reads_from_file_above(expands, || reads_from_file(&plain)));
        assert!(with_reads_from_file_above(expands - 1, || reads_from_file(&plain)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A member of a KMZ that isn't its document, encrypted, doesn't stop its layers: only a
    /// picture an overlay names is looked for, and one that can't be read is said for the overlays.
    #[test]
    fn an_encrypted_member_doesnt_stop_the_layers() {
        let doc = format!(
            r#"<kml {NS}><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark><GroundOverlay><name>G</name><Icon><href>secret.png</href></Icon><LatLonBox><north>1</north><south>0</south><east>1</east><west>0</west></LatLonBox></GroundOverlay></Document></kml>"#
        );
        let mut kmz = crate::zip::write(&[("doc.kml".into(), doc.into_bytes()), ("secret.png".into(), b"png".to_vec())]).unwrap();
        // The second central directory entry marked encrypted (general purpose flag bit 0).
        let central: Vec<usize> = kmz.windows(4).enumerate().filter(|(_, w)| *w == b"PK\x01\x02").map(|(i, _)| i).collect();
        let second = *central.get(1).unwrap();
        kmz[second + 8] |= 1;
        let read = from_file("locked.kmz", &kmz).unwrap();
        assert_eq!(read.layers.len(), 1);
        let e = read.overlays.err().unwrap();
        assert!(e.contains("encrypted"), "{e}");
    }

    /// The namespaces declared around what is read count in the budget while they are in scope.
    #[test]
    fn declared_namespaces_are_held_to_the_budget() {
        let value = "u".repeat(4 << 10);
        let open: String = (0..40).map(|i| format!(r#"<x:e{i} xmlns:n{i}="{value}" xmlns:x="x">"#)).collect();
        let close: String = (0..40).rev().map(|i| format!("</x:e{i}>")).collect();
        let text = format!(
            "<kml {NS}><Document>{open}{close}<Placemark><Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"
        );
        let e =
            crate::source::read_budget::with_bytes_for_test(64 << 10, || from_file("ns.kml", text.as_bytes())).err().unwrap().to_string();
        assert!(e.contains("the whole-read budget"), "{e}");
        same("ns.kml", text.as_bytes());
    }

    /// A style map of an id seen before replaces it, and what the reader counts follows it.
    #[test]
    fn a_style_map_replaced_counts_the_one_kept() {
        let held = |maps: &[&str]| {
            let maps: String = maps
                .iter()
                .map(|url| format!(r#"<StyleMap id="m"><Pair><key>normal</key><styleUrl>#{url}</styleUrl></Pair></StyleMap>"#))
                .collect();
            let text = format!("<kml {NS}><Document>{maps}</Document></kml>");
            let doc = roxmltree::Document::parse(&text).unwrap();
            let mut reader = Reader::new();
            reader.collect_styles(doc.root_element());
            reader.held
        };
        let long = "l".repeat(1000);
        assert_eq!(held(&["s", &long]), held(&[&long]));
        assert_eq!(held(&[&long, "s"]), held(&["s"]));
    }

    /// A KMZ's pictures are looked up within the room: with little or none left, or once the entry
    /// meant doesn't fit (a later one of the same name never replaces it), they are refused for
    /// room, never given as missing (which would send the drawing beside the archive), and only
    /// what the pictures copied stays charged.
    #[test]
    fn kmz_pictures_are_looked_up_within_the_room() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("o.kmz");
        let doc = format!("<kml {NS}><Document/></kml>");
        let kmz =
            crate::zip::write(&[("doc.kml".into(), doc.into_bytes()), ("a.png".into(), b"aaa".to_vec()), ("A.PNG".into(), b"b".to_vec())])
                .unwrap();
        std::fs::write(&path, kmz).unwrap();
        // A picture the overlay needs, also beside the archive.
        std::fs::write(dir.path().join("a.png"), b"beside").unwrap();
        let doc = Doc::open(&path, "o.kmz").unwrap();
        let overlay = || vec![Some(GroundOverlay { name: "G".into(), href: "a.png".into(), bbox: [0.0, 0.0, 1.0, 1.0], rotation: 0.0 })];
        let wanted = super::super::kept_bytes("a.png");
        let entry = 2 * super::super::kept_bytes("a.png") + size_of::<crate::zip::Entry>();
        for start in [0, wanted, wanted + entry - 1] {
            let mut room = start;
            let (out, undrawn, over_budget) = doc.pictures(overlay(), 1, &mut room).unwrap().unwrap();
            assert!(out.is_empty() && undrawn == 0 && over_budget == 1, "{start}");
            assert_eq!(room, start, "{start}: nothing copied, nothing kept charged");
        }
        let mut room = wanted + entry + 3;
        let (out, _, over_budget) = doc.pictures(overlay(), 1, &mut room).unwrap().unwrap();
        assert_eq!((out.len(), over_budget), (1, 0));
        assert_eq!(out[0].1.as_deref(), Some(&b"aaa"[..]), "the first entry of the name");
        assert_eq!(room, wanted + entry, "only the picture stays charged");
    }

    /// A second root element is refused, as the whole read refuses it, not read for its placemarks.
    #[test]
    fn a_second_root_element_is_refused() {
        for text in [
            format!(
                "<kml {NS}><Document/></kml><kml {NS}><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"
            ),
            format!("<kml {NS}/><kml {NS}><Document><Placemark><Point><coordinates>1,2</coordinates></Point></Placemark></Document></kml>"),
        ] {
            assert!(super::super::read("two.kml", text.as_bytes()).is_err(), "{text}");
            let e = from_file("two.kml", text.as_bytes()).err().unwrap().to_string();
            assert!(e.ends_with("the document has a second root element"), "{text}: {e}");
        }
    }

    /// Cancel is looked at between pieces of the document.
    #[test]
    fn cancel_stops_the_read() {
        let placemarks: String = (0..20_000).map(|_| "<Placemark><Point><coordinates>1,1</coordinates></Point></Placemark>").collect();
        let text = format!("<kml {NS}><Document>{placemarks}</Document></kml>");
        let probe = crate::progress::tests::Counted::cancelling_after(1);
        let _installed = crate::progress::install(Some(probe));
        let e = from_file("cancel.kml", text.as_bytes()).err();
        assert!(matches!(e, Some(DataError::Cancelled)), "{e:?}");
    }
}
