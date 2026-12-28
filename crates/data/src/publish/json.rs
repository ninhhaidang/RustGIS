//! GeoJSON publishing: prove that the source survives a read/write before replacing it.

use super::{Published, refuse_link, refused, source_lock};
use crate::sync::{FileSync, Synced};
use crate::{DataError, Dataset, Result};
use serde_json::{Value as Json, json};
use std::path::Path;

/// Publishes a whole-read GeoJSON layer. Checks source bytes and the original read's digest,
/// then proves that both the original and the edits survive a round trip without retaining whole
/// `serde_json::Value` trees beside the datasets. Foreign members, duplicate keys and noncanonical
/// number text are refused. A legacy `crs` member is kept, and the layer is written back in the
/// system it declares, which the layer must still be held in. A file with feature ids permits
/// value/geometry edits, but not row changes: the reader doesn't keep those external ids as layer
/// ids. Parsing one feature, JSON equality and serialization finish per feature before Cancel is
/// seen; rendering, source hashing and number-text validation check Cancel between features or
/// blocks. The source lock covers every check through the final atomic rename.
pub fn geojson(ds: &Dataset, path: &Path, synced: &Synced) -> Result<Published> {
    geojson_with(ds, path, synced, None)
}

/// [`geojson`], of the layer `known` holds, given its digests made before ([`crate::sync::Known`]):
/// when the file reads back as the layer is, to the bit, they are the rows read back's too, which
/// aren't hashed again.
pub fn geojson_known(known: &crate::sync::Known<'_>, path: &Path, synced: &Synced) -> Result<Published> {
    geojson_with(known.layer(), path, synced, Some(known))
}

/// Refuses a layer whose features have measures (#726), which GeoJSON has no place for: the
/// comparisons, of what is read back, wouldn't see that the file lacks them.
fn refuse_measures(ds: &Dataset, path: &Path) -> Result<()> {
    let (mut n, mut pace) = (0usize, crate::sync::Pace::default());
    for row in ds.features.rows() {
        pace.row(row)?;
        n += usize::from(row.zm().is_some_and(|zm| crate::ZmHeld::Heights.leaves_out(&zm)));
    }
    if n == 0 {
        return Ok(());
    }
    Err(refused(
        path,
        format!("{n} feature(s) of the layer have M values (measures), which publishing would leave out; export a copy instead"),
    ))
}

/// Counts rows with heights at some vertices and none at others, checking Cancel as it goes.
fn heights_in_part(ds: &Dataset) -> Result<usize> {
    let (mut n, mut pace) = (0usize, crate::sync::Pace::default());
    for row in ds.features.rows() {
        pace.row(row)?;
        n += usize::from(row.zm().is_some_and(|zm| crate::ZmHeld::Heights.is_height_in_part(&zm)));
    }
    Ok(n)
}

/// [`geojson`], with any digests of `ds` made before: `known`, of `ds` itself.
fn geojson_with(ds: &Dataset, path: &Path, synced: &Synced, known: Option<&crate::sync::Known<'_>>) -> Result<Published> {
    refuse_measures(ds, path)?;
    let _lock = source_lock(path)?;
    let unchanged = || -> Result<()> {
        refuse_link(path, path)?;
        let changed = synced.files.changed(path)?;
        if changed.is_empty() { Ok(()) } else { Err(refused(path, format!("{} changed since the layer was read", changed.join(", ")))) }
    };
    unchanged()?;
    let bytes = super::read_part(path, crate::io::file_size_error)?.ok_or_else(|| refused(path, "the source file is missing"))?;
    let text = std::str::from_utf8(&bytes).map_err(|e| refused(path, format!("its text isn't UTF-8: {e}")))?;
    // Validate JSON syntax, serde's depth limit, unique keys and canonical numbers while indexing
    // FeatureCollection feature slices instead of retaining a whole `serde_json::Value` tree.
    let valid = unique_keys(text).and_then(|()| canonical_numbers(text));
    crate::progress::check()?;
    valid.map_err(|e| refused(path, e))?;
    let mut source = SourceDoc::scan(text).map_err(|e| map_publish_err(path, e))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (mut as_read, report) = crate::io::read_geojson(text, &name)?;
    // What the read skipped or said can't be rewritten: refused with what it said, rather than
    // taken for rows the layer added, removed or reordered.
    if report.skipped > 0 || !report.messages.is_empty() {
        let mut said: Vec<&str> = report.messages.texts().collect();
        let skipped = format!("{} features couldn't be read", report.skipped);
        if said.is_empty() {
            said.push(&skipped);
        }
        return Err(refused(path, format!("reading it isn't lossless ({}), so a rewrite wouldn't keep the file", said.join("; "))));
    }
    // Written back in the system the file declares (its legacy `crs` member, else
    // longitude/latitude), so what the kept member says stays true.
    let declared = as_read.coord_crs();
    if ds.coord_crs() != declared {
        // A layer of a project saved before RustGIS kept a file's own coordinates holds them in
        // longitude/latitude.
        return Err(refused(
            path,
            format!(
                "the file's coordinates are in {}, and the layer holds them in {}; add the file again to publish to it, or export a copy",
                declared.label(),
                ds.coord_crs().label()
            ),
        ));
    }
    if ds.crs.unwrap_or(crate::raster::Crs::LonLat) != declared {
        return Err(refused(
            path,
            format!(
                "the file's coordinates are in {}, and the layer's coordinate system was defined as {} since; export a copy instead",
                declared.label(),
                ds.crs.unwrap_or(ds.coord_crs()).label()
            ),
        ));
    }
    as_read.crs = ds.crs;
    if synced.digest_of(&as_read)? != synced.digest()
        && source
            .before_order(&as_read, text)
            .map_err(|e| map_publish_err(path, e))?
            .map(|order| synced.digest_of_in(&as_read, &order))
            .transpose()?
            != Some(synced.digest())
    {
        return Err(refused(path, "it reads otherwise now than when the layer was read; add the file again to compare it"));
    }
    if let Some(at) = source.verify_round_trip(&as_read, text).map_err(|e| map_publish_err(path, e))? {
        return Err(refused(
            path,
            format!(
                "reading and rewriting it would change {at}; its geometry, properties, numbers or foreign members aren't fully retained"
            ),
        ));
    }
    let as_read_fields: Vec<String> = as_read.fields.iter().map(|f| f.name.clone()).collect();
    drop(as_read);
    let (written, written_ranges, written_top_bbox) = source.write_edited(ds, text).map_err(|e| map_publish_err(path, e))?;
    let single_edited = match &source {
        SourceDoc::Collection(_) => None,
        SourceDoc::Single(_) => Some(serde_json::from_slice::<Json>(&written).map_err(|e| refused(path, e))?),
    };
    // Drop the source text and index before parsing the written output back into `read`.
    drop(source);
    drop(bytes);

    let output = std::str::from_utf8(&written).map_err(|e| refused(path, e))?;
    let (mut read, _) = crate::io::read_geojson(output, &name)?;
    read.crs = ds.crs;
    let names: std::collections::HashSet<&str> = read.fields.iter().map(|f| f.name.as_str()).collect();
    if ds.fields.len() != names.len() || ds.fields.iter().any(|f| !names.contains(f.name.as_str())) {
        return Err(refused(path, "the edited file wouldn't retain the layer's fields (an empty collection has no schema)"));
    }
    match single_edited {
        Some(edited) => {
            crate::progress::check()?;
            if document(&read, &edited).map_err(|e| map_publish_err(path, e))? != edited {
                return Err(refused(path, "the file couldn't hold the edited layer's geometry and values"));
            }
        }
        None => {
            if !verify_written_collection(&read, output, &written_ranges, written_top_bbox.as_ref())
                .map_err(|e| map_publish_err(path, e))?
            {
                return Err(refused(path, "the file couldn't hold the edited layer's geometry and values"));
            }
        }
    }
    let removed: Vec<&str> = as_read_fields.iter().map(String::as_str).filter(|n| !names.contains(n)).collect();
    let notes = if removed.is_empty() {
        Vec::new()
    } else {
        vec![format!(
            "{}: {} properties left out after fields were removed or renamed: {}",
            path.display(),
            removed.len(),
            removed.iter().take(5).map(|n| n.chars().take(80).collect::<String>()).collect::<Vec<_>>().join(", ")
        )]
    };
    let mut notes = crate::loss::Notes::from(notes);
    let in_part = heights_in_part(ds)?;
    notes.extend(crate::heights_in_part_of(&ds.name, in_part, &path.display().to_string()));
    let targets = vec![(path.to_path_buf(), written)];
    // The file as it will be, hashed while the rows read back are, unless they are the layer's.
    let same = known.and_then(|k| k.of_same(&read));
    let ((rows, native), files) = crate::sync::digests_and_record(&read, same, || FileSync::of_written(path, &targets))?;
    let staged = crate::io::stage_shapefile(&targets)?;
    let placed = (|| -> Result<()> {
        let (temporary, _) = staged.first().ok_or_else(|| refused(path, "no file was staged"))?;
        if !super::holds(temporary, targets.first().map(|(_, b)| b.as_slice()).unwrap_or_default())? {
            return Err(refused(path, "the staged file didn't read back as written"));
        }
        unchanged()?;
        crate::progress::check()?;
        crate::io::rename_file(temporary, path)?;
        crate::io::sync_folder(path);
        Ok(())
    })();
    crate::io::unstage(&staged);
    placed?;
    Ok(Published { files, read, rows, native, features: ds.features.len(), notes })
}

/// Lightweight index of a `FeatureCollection` source document without holding a whole `Json` tree.
struct CollectionDoc {
    /// Non-`features` top-level members kept (`name`, `bbox`, `crs`) and any foreign key names.
    name: Option<Json>,
    bbox: Option<Json>,
    crs: Option<Json>,
    /// First foreign top-level key (in sorted order, matching `serde_json::Map`).
    foreign_top: Option<String>,
    /// Byte ranges in the original UTF-8 text for each element of `"features"`.
    ranges: Vec<(usize, usize)>,
    has_ids: bool,
    feature_boxes: bool,
    /// Whether a feature has heights, and whether the feature boxes keep four numbers when rows
    /// change: one has four over heights and none has six.
    heights: bool,
    four_number_boxes: bool,
    mixed_prop_shapes: bool,
}

enum SourceDoc {
    Collection(CollectionDoc),
    /// A single `Feature` or bare `Geometry` (at most one feature, so a small `Json` value).
    Single(Json),
}

/// Preserves `DataError::Cancelled` so a user Cancel is never flattened into a publish refusal.
fn map_publish_err(path: &Path, e: DataError) -> DataError {
    match e {
        DataError::Cancelled => DataError::Cancelled,
        other => refused(path, other.to_string()),
    }
}

fn fmt_err(e: impl std::fmt::Display) -> DataError {
    DataError::Format(e.to_string())
}

impl SourceDoc {
    fn scan(text: &str) -> Result<Self> {
        use serde::de::{DeserializeSeed, MapAccess, SeqAccess, Visitor};

        struct RangeList<'a> {
            base: usize,
            ranges: &'a mut Vec<(usize, usize)>,
        }
        impl<'de> DeserializeSeed<'de> for RangeList<'_> {
            type Value = ();
            fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<(), D::Error> {
                struct Seq<'a> {
                    base: usize,
                    ranges: &'a mut Vec<(usize, usize)>,
                }
                impl<'de> Visitor<'de> for Seq<'_> {
                    type Value = ();
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("a features array")
                    }
                    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
                        while let Some(raw) = seq.next_element::<&serde_json::value::RawValue>()? {
                            crate::progress::check().map_err(serde::de::Error::custom)?;
                            let s = raw.get();
                            let start = (s.as_ptr() as usize).saturating_sub(self.base);
                            self.ranges.push((start, start.saturating_add(s.len())));
                        }
                        Ok(())
                    }
                }
                d.deserialize_seq(Seq { base: self.base, ranges: self.ranges })
            }
        }

        struct TopScan {
            base: usize,
        }
        impl<'de> DeserializeSeed<'de> for TopScan {
            type Value = Option<CollectionDoc>;
            fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> std::result::Result<Self::Value, D::Error> {
                struct TopVisitor {
                    base: usize,
                }
                impl<'de> Visitor<'de> for TopVisitor {
                    type Value = Option<CollectionDoc>;
                    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                        f.write_str("a GeoJSON object")
                    }
                    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Self::Value, A::Error> {
                        let mut is_collection = false;
                        let mut saw_features = false;
                        let mut features_is_array = false;
                        let mut name = None;
                        let mut bbox = None;
                        let mut crs = None;
                        let mut foreign_top: Option<String> = None;
                        let mut ranges = Vec::new();
                        while let Some(key) = map.next_key::<String>()? {
                            crate::progress::check().map_err(serde::de::Error::custom)?;
                            match key.as_str() {
                                "type" => {
                                    let val: Json = map.next_value()?;
                                    is_collection = val.as_str() == Some("FeatureCollection");
                                }
                                "features" => {
                                    saw_features = true;
                                    let raw: &serde_json::value::RawValue = map.next_value()?;
                                    if raw.get().trim_start().starts_with('[') {
                                        features_is_array = true;
                                        let mut de = serde_json::Deserializer::from_str(raw.get());
                                        RangeList { base: self.base, ranges: &mut ranges }
                                            .deserialize(&mut de)
                                            .map_err(serde::de::Error::custom)?;
                                    }
                                }
                                "name" => name = Some(map.next_value()?),
                                "bbox" => bbox = Some(map.next_value()?),
                                "crs" => crs = Some(map.next_value()?),
                                _ => {
                                    let _: &serde_json::value::RawValue = map.next_value()?;
                                    if foreign_top.as_ref().is_none_or(|cur| key < *cur) {
                                        foreign_top = Some(key);
                                    }
                                }
                            }
                        }
                        if !is_collection || !saw_features || !features_is_array {
                            return Ok(None);
                        }
                        // `has_ids`, the box fields and `mixed_prop_shapes` are populated during
                        // `verify_round_trip` (which already parses every feature), avoiding an
                        // extra full-file JSON parse pass.
                        Ok(Some(CollectionDoc {
                            name,
                            bbox,
                            crs,
                            foreign_top,
                            ranges,
                            has_ids: false,
                            feature_boxes: false,
                            heights: false,
                            four_number_boxes: false,
                            mixed_prop_shapes: false,
                        }))
                    }
                }
                d.deserialize_map(TopVisitor { base: self.base })
            }
        }

        let mut de = serde_json::Deserializer::from_str(text);
        if text.trim_start().starts_with('{') {
            match (TopScan { base: text.as_ptr() as usize }).deserialize(&mut de) {
                Ok(Some(collection)) => return Ok(Self::Collection(collection)),
                Ok(None) => {}
                Err(e) => {
                    crate::progress::check()?;
                    return Err(fmt_err(e));
                }
            }
        }
        let doc: Json = serde_json::from_str(text).map_err(fmt_err)?;
        Ok(Self::Single(doc))
    }

    fn before_order(&self, as_read: &Dataset, text: &str) -> Result<Option<Vec<usize>>> {
        match self {
            Self::Single(doc) => Ok(as_read_before_order(as_read, doc)),
            Self::Collection(col) => {
                let mut seen = std::collections::HashSet::new();
                let mut order = Vec::with_capacity(as_read.fields.len());
                crate::progress::begin(col.ranges.len());
                for &(start, end) in &col.ranges {
                    crate::progress::step(1)?;
                    let Some(slice) = text.get(start..end) else { return Ok(None) };
                    let Ok(feat) = serde_json::from_str::<Json>(slice) else { return Ok(None) };
                    if let Some(props) = feat.get("properties").and_then(Json::as_object) {
                        for key in props.keys() {
                            if seen.insert(key.clone()) {
                                let Some(pos) = as_read.fields.iter().position(|f| f.name == *key) else {
                                    return Ok(None);
                                };
                                order.push(pos);
                            }
                        }
                    }
                }
                let moved = order.len() == as_read.fields.len() && order.iter().enumerate().any(|(i, &at)| i != at);
                Ok(moved.then_some(order))
            }
        }
    }

    fn verify_round_trip(&mut self, as_read: &Dataset, text: &str) -> Result<Option<String>> {
        match self {
            Self::Single(doc) => {
                crate::progress::check()?;
                let rebuilt = document(as_read, doc)?;
                Ok(difference(doc, &rebuilt))
            }
            Self::Collection(col) => {
                // Report differences in the same sorted top-level key order as `serde_json::Map`:
                // `bbox`, `crs`, `features`, `name`, `type`, and any foreign keys interleaved alphabetically.
                let mut total = None;
                let mut feature_diff: Option<String> = None;
                let mut has_ids = false;
                let mut has_boxes = false;
                let mut heights = false;
                let mut four_number_boxes = false;
                let mut six_number_boxes = false;
                let mut shapes = std::collections::HashSet::new();
                if as_read.features.len() != col.ranges.len() {
                    feature_diff = Some("features, whose length changes".into());
                } else {
                    crate::progress::begin(as_read.features.len());
                    for (i, (f, &(start, end))) in as_read.features.rows().zip(&col.ranges).enumerate() {
                        crate::progress::step(1)?;
                        let slice = text.get(start..end).ok_or_else(|| fmt_err("feature slice out of bounds"))?;
                        let orig: Json = serde_json::from_str(slice).map_err(fmt_err)?;
                        has_ids |= orig.get("id").is_some();
                        let orig_has_box = orig.get("bbox").is_some();
                        has_boxes |= orig_has_box;
                        let tall = has_heights(&orig);
                        heights |= tall;
                        four_number_boxes |= orig.get("bbox").is_some_and(|b| keeps_four(b, tall));
                        six_number_boxes |= has_six(&orig);
                        shapes.insert(orig.get("properties").map(Json::is_null));
                        let mut rebuilt =
                            build_feature(as_read, f, Some(&orig), false, orig_has_box, false, &mut total).map_err(fmt_err)?;
                        keep_numbers(&mut rebuilt, &orig)?;
                        if feature_diff.is_none()
                            && let Some(at) = difference(&orig, &rebuilt)
                        {
                            feature_diff = Some(format!("features.[{i}].{at}"));
                        }
                    }
                }
                col.has_ids = has_ids;
                col.feature_boxes = has_boxes;
                col.heights = heights;
                col.four_number_boxes = four_number_boxes && !six_number_boxes;
                col.mixed_prop_shapes = shapes.len() > 1;
                // Check top-level keys in BTreeMap order (`bbox`, foreign < "features", `features`, foreign > "features").
                // When feature count changed, `total` was never accumulated; skip the bbox error so
                // `feature_diff` ("features, whose length changes") is reported cleanly.
                let bbox_diff = match &col.bbox {
                    Some(orig_bbox) if as_read.features.len() == col.ranges.len() => {
                        let total =
                            total.ok_or_else(|| fmt_err("its bbox can't be kept: no geometry is left to bound; export a copy instead"))?;
                        let mut rebuilt_bbox = total.to_json(keeps_four(orig_bbox, total.z.is_some()));
                        keep_numbers(&mut rebuilt_bbox, orig_bbox)?;
                        difference(orig_bbox, &rebuilt_bbox).map(|at| {
                            if at == "the document" {
                                "bbox".to_string()
                            } else if at.starts_with("the document, ") {
                                format!("bbox{}", at.trim_start_matches("the document"))
                            } else {
                                format!("bbox.{at}")
                            }
                        })
                    }
                    _ => None,
                };
                if let Some(d) = bbox_diff {
                    if col.foreign_top.as_deref().is_some_and(|k| k < "bbox") {
                        return Ok(col.foreign_top.as_deref().map(|k| k.chars().take(80).collect()));
                    }
                    return Ok(Some(d));
                }
                if let Some(k) = col.foreign_top.as_deref().filter(|k| *k < "features") {
                    return Ok(Some(k.chars().take(80).collect()));
                }
                if let Some(d) = feature_diff {
                    return Ok(Some(d));
                }
                if let Some(k) = col.foreign_top.as_deref() {
                    return Ok(Some(k.chars().take(80).collect()));
                }
                Ok(None)
            }
        }
    }

    /// Streams the edited layer directly to UTF-8 JSON bytes without holding an `edited: Json` tree,
    /// preserving the exact sorted top-level key order (`bbox`, `crs`, `features`, `name`, `type`).
    fn write_edited(&self, ds: &Dataset, text: &str) -> Result<(Vec<u8>, Vec<(usize, usize)>, Option<Json>)> {
        match self {
            Self::Single(doc) => {
                crate::progress::check()?;
                let edited = document(ds, doc)?;
                let written = serde_json::to_vec(&InFieldOrder { doc: &edited, fields: &ds.fields }).map_err(fmt_err)?;
                Ok((written, Vec::new(), None))
            }
            Self::Collection(col) => {
                let rows_changed =
                    ds.features.len() != col.ranges.len() || ds.features.rows().enumerate().any(|(i, f)| f.id() != i as u64 + 1);
                if col.has_ids && rows_changed {
                    return Err(fmt_err(
                        "it has feature ids; publishing added, removed or reordered rows couldn't preserve their identities; export a copy instead",
                    ));
                }
                if ds.fields.is_empty() && col.mixed_prop_shapes && rows_changed {
                    return Err(fmt_err(
                        "its features mix absent, null and empty properties; publishing added, removed or reordered rows couldn't keep each one's; export a copy instead",
                    ));
                }
                let mut out = Vec::with_capacity(text.len().min(64 * 1024));
                out.push(b'{');
                let mut need_comma = false;
                let top_bbox = match &col.bbox {
                    Some(orig_bbox) => {
                        let mut pre_total: Option<Bounds> = None;
                        for f in ds.features.rows() {
                            crate::progress::check()?;
                            let Some(g) = f.geometry() else { continue };
                            let e = g.extent();
                            if !e.is_empty() {
                                let zm = f.zm();
                                let heights = zm.as_deref().and_then(crate::Zm::z).unwrap_or_default();
                                let z = heights
                                    .iter()
                                    .copied()
                                    .filter(|z| z.is_finite())
                                    .fold(None, |r, z| Some(r.map_or([z, z], |[low, high]: [f64; 2]| [low.min(z), high.max(z)])));
                                grow(&mut pre_total, Bounds { xy: [e.min_x, e.min_y, e.max_x, e.max_y], z });
                            }
                        }
                        let pre_total = pre_total
                            .ok_or_else(|| fmt_err("its bbox can't be kept: no geometry is left to bound; export a copy instead"))?;
                        let mut bbox = pre_total.to_json(keeps_four(orig_bbox, col.heights));
                        keep_numbers(&mut bbox, orig_bbox)?;
                        out.extend_from_slice(br#""bbox":"#);
                        serde_json::to_writer(&mut out, &bbox).map_err(fmt_err)?;
                        need_comma = true;
                        Some(bbox)
                    }
                    None => None,
                };
                if let Some(crs) = &col.crs {
                    if need_comma {
                        out.push(b',');
                    }
                    out.extend_from_slice(br#""crs":"#);
                    serde_json::to_writer(&mut out, crs).map_err(fmt_err)?;
                    need_comma = true;
                }
                if need_comma {
                    out.push(b',');
                }
                out.extend_from_slice(br#""features":["#);
                let mut total = None;
                let mut written_ranges = Vec::with_capacity(ds.features.len());
                crate::progress::begin(ds.features.len());
                for (i, f) in ds.features.rows().enumerate() {
                    crate::progress::step(1)?;
                    if i > 0 {
                        out.push(b',');
                    }
                    let orig = match col.ranges.get(i) {
                        Some(&(start, end)) => {
                            let slice = text.get(start..end).ok_or_else(|| fmt_err("feature slice out of bounds"))?;
                            Some(serde_json::from_str::<Json>(slice).map_err(fmt_err)?)
                        }
                        None => None,
                    };
                    let mut feat = build_feature(ds, f, orig.as_ref(), rows_changed, col.feature_boxes, col.four_number_boxes, &mut total)
                        .map_err(fmt_err)?;
                    if let Some(orig) = &orig {
                        keep_numbers(&mut feat, orig)?;
                    }
                    let start = out.len();
                    serde_json::to_writer(&mut out, &InFieldOrder { doc: &feat, fields: &ds.fields }).map_err(fmt_err)?;
                    written_ranges.push((start, out.len()));
                }
                out.push(b']');
                if let Some(name) = &col.name {
                    out.extend_from_slice(br#","name":"#);
                    serde_json::to_writer(&mut out, name).map_err(fmt_err)?;
                }
                out.extend_from_slice(br#","type":"FeatureCollection"}"#);
                Ok((out, written_ranges, top_bbox))
            }
        }
    }
}

/// Builds a single GeoJSON Feature object from one dataset row and its optional source template.
fn build_feature(
    ds: &Dataset,
    f: crate::RowRef<'_>,
    template: Option<&Json>,
    rows_changed: bool,
    feature_boxes: bool,
    four_number_boxes: bool,
    total: &mut Option<Bounds>,
) -> std::result::Result<Json, String> {
    let mut properties = serde_json::Map::new();
    if f.values().len() != ds.fields.len() {
        return Err("a row doesn't have one value per field".into());
    }
    for (field, value) in ds.fields.iter().zip(f.values()) {
        if value.is_non_finite() {
            return Err(format!("field '{}' has a number JSON can't hold", field.name));
        }
        if properties.insert(field.name.clone(), value.to_json()).is_some() {
            return Err(format!("field name '{}' occurs more than once", field.name));
        }
    }
    let mut feature = json!({"type": "Feature", "properties": properties, "geometry": f.geometry().map(|g| crate::io::geometry_to_geojson_with(&g, f.zm().as_deref()))});
    if let Some(id) = template.and_then(|f| f.get("id")) {
        feature["id"] = id.clone();
    }
    // Null and absent properties are distinct from an empty object in the source document.
    if ds.fields.is_empty()
        && let Some(template) = template
        && let Some(object) = feature.as_object_mut()
    {
        match template.get("properties") {
            Some(Json::Null) => {
                object.insert("properties".into(), Json::Null);
            }
            None => {
                object.remove("properties");
            }
            _ => {}
        }
    }
    let mut own = None;
    if let Some(geometry) = feature.get("geometry") {
        extent(geometry, &mut own);
    }
    if let Some(own) = own {
        grow(total, own);
        // A row in its place keeps its own choice; after rows change, any box means boxes for all.
        let boxed = match template {
            Some(template) if !rows_changed => template.get("bbox").is_some(),
            _ => feature_boxes,
        };
        if boxed {
            let four = match template.and_then(|t| t.get("bbox").map(|bbox| (t, bbox))) {
                Some((template, bbox)) if !rows_changed => keeps_four(bbox, has_heights(template)),
                _ => four_number_boxes,
            };
            feature["bbox"] = own.to_json(four);
        }
    }
    Ok(feature)
}

/// Proves that `read` (re-read from `output`) rebuilds each written feature identically, one
/// feature at a time without constructing a whole `Json` tree.
fn verify_written_collection(
    read: &Dataset,
    output: &str,
    written_ranges: &[(usize, usize)],
    written_top_bbox: Option<&Json>,
) -> Result<bool> {
    if read.features.len() != written_ranges.len() {
        return Ok(false);
    }
    let mut total = None;
    crate::progress::begin(read.features.len());
    for (f, &(start, end)) in read.features.rows().zip(written_ranges) {
        crate::progress::step(1)?;
        let slice = output.get(start..end).ok_or_else(|| fmt_err("written feature slice out of bounds"))?;
        let expected: Json = serde_json::from_str(slice).map_err(fmt_err)?;
        let mut rebuilt =
            build_feature(read, f, Some(&expected), false, expected.get("bbox").is_some(), false, &mut total).map_err(fmt_err)?;
        keep_numbers(&mut rebuilt, &expected)?;
        if rebuilt != expected {
            return Ok(false);
        }
    }
    if let Some(expected_bbox) = written_top_bbox {
        let Some(total) = total else { return Ok(false) };
        let mut rebuilt_bbox = total.to_json(keeps_four(expected_bbox, total.z.is_some()));
        keep_numbers(&mut rebuilt_bbox, expected_bbox)?;
        if rebuilt_bbox != *expected_bbox {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The order a reader before #4196 gave the file's fields in, as indices of `as_read`'s: each
/// feature's keys sorted, as a parsed [`Json`] object holds them, in the order features first gave
/// them. A layer read then has its sync record in that order. Keys are matched by exact name (two
/// fields may differ only in case). `None` when it is the order the file is read in now.
fn as_read_before_order(as_read: &Dataset, original: &Json) -> Option<Vec<usize>> {
    let features: Vec<&Json> = match original.get("type").and_then(Json::as_str) {
        Some("FeatureCollection") => original.get("features")?.as_array()?.iter().collect(),
        Some("Feature") => vec![original],
        _ => return None,
    };
    let mut seen = std::collections::HashSet::new();
    let mut order = Vec::with_capacity(as_read.fields.len());
    for key in features.iter().filter_map(|f| f.get("properties").and_then(Json::as_object)).flat_map(|p| p.keys()) {
        if seen.insert(key.as_str()) {
            order.push(as_read.fields.iter().position(|f| f.name == *key)?);
        }
    }
    let moved = order.len() == as_read.fields.len() && order.iter().enumerate().any(|(i, &at)| i != at);
    moved.then_some(order)
}

/// A document [`document`] made, written with each feature's properties in the layer's fields'
/// order, where a [`Json`] object holds them sorted (#4196): read back, the layer keeps its
/// order. Every other member is written as the document holds it.
struct InFieldOrder<'a> {
    doc: &'a Json,
    fields: &'a [crate::Field],
}

impl serde::Serialize for InFieldOrder<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let Some(object) = self.doc.as_object() else { return self.doc.serialize(s) };
        let feature = object.get("type").and_then(Json::as_str) == Some("Feature");
        let mut map = s.serialize_map(Some(object.len()))?;
        for (key, value) in object {
            match value {
                Json::Array(features) if !feature && key == "features" => {
                    map.serialize_entry(key, &EachInFieldOrder { features, fields: self.fields })?
                }
                Json::Object(properties) if feature && key == "properties" => {
                    map.serialize_entry(key, &PropertiesInFieldOrder { properties, fields: self.fields })?
                }
                _ => map.serialize_entry(key, value)?,
            }
        }
        map.end()
    }
}

/// A collection's features, each [`InFieldOrder`].
struct EachInFieldOrder<'a> {
    features: &'a [Json],
    fields: &'a [crate::Field],
}

impl serde::Serialize for EachInFieldOrder<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_seq(self.features.iter().map(|doc| InFieldOrder { doc, fields: self.fields }))
    }
}

/// A feature's properties, those the fields name in their order, then any other. The fields'
/// names are unique, as a GeoJSON read gives them and a layer published back to its own file keeps
/// them. Publishing back refuses a schema it can't retain instead of renaming repeated properties
/// as a GeoJSON export does.
struct PropertiesInFieldOrder<'a> {
    properties: &'a serde_json::Map<String, Json>,
    fields: &'a [crate::Field],
}

impl serde::Serialize for PropertiesInFieldOrder<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = s.serialize_map(Some(self.properties.len()))?;
        let mut named = 0;
        for field in self.fields {
            if let Some(value) = self.properties.get(&field.name) {
                map.serialize_entry(&field.name, value)?;
                named += 1;
            }
        }
        if named < self.properties.len() {
            for (key, value) in self.properties.iter().filter(|(key, _)| !self.fields.iter().any(|f| f.name == **key)) {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

/// Builds only the members RustGIS understands. Comparing the original with its rebuild catches
/// anything the reader lost. Keeps a collection's name and a feature's external id; ids require
/// the original one-based row order, since the reader assigns layer ids independently.
fn document(ds: &Dataset, original: &Json) -> Result<Json> {
    let kind = original.get("type").and_then(Json::as_str).ok_or_else(|| fmt_err("its type is missing"))?;
    let originals: Vec<&Json> = match kind {
        "FeatureCollection" => {
            original.get("features").and_then(Json::as_array).ok_or_else(|| fmt_err("its features aren't an array"))?.iter().collect()
        }
        "Feature" => vec![original],
        _ => Vec::new(),
    };
    let has_ids = originals.iter().any(|f| f.get("id").is_some());
    let rows_changed = ds.features.len() != originals.len() || ds.features.rows().enumerate().any(|(i, f)| f.id() != i as u64 + 1);
    if has_ids && rows_changed {
        return Err(fmt_err(
            "it has feature ids; publishing added, removed or reordered rows couldn't preserve their identities; export a copy instead",
        ));
    }
    // Without fields, each row keeps its original's absent, null or object `properties`, found by
    // position; a changed row set would move those onto other rows.
    let shapes: std::collections::HashSet<Option<bool>> = originals.iter().map(|f| f.get("properties").map(Json::is_null)).collect();
    if ds.fields.is_empty() && shapes.len() > 1 && rows_changed {
        return Err(fmt_err(
            "its features mix absent, null and empty properties; publishing added, removed or reordered rows couldn't keep each one's; export a copy instead",
        ));
    }
    // A bbox describes the coordinates, so it is recomputed from what is written; a source box
    // that doesn't match its own coordinates fails the round trip and is refused.
    let feature_boxes = originals.iter().any(|f| f.get("bbox").is_some());
    let heights = originals.iter().any(|f| has_heights(f));
    let four_number_boxes =
        originals.iter().any(|f| f.get("bbox").is_some_and(|b| keeps_four(b, has_heights(f)))) && !originals.iter().any(|f| has_six(f));
    let mut total = None;
    crate::progress::begin(ds.features.len());
    let mut features = Vec::with_capacity(ds.features.len());
    for (i, f) in ds.features.rows().enumerate() {
        crate::progress::step(1)?;
        let mut properties = serde_json::Map::new();
        if f.values().len() != ds.fields.len() {
            return Err(fmt_err("a row doesn't have one value per field"));
        }
        for (field, value) in ds.fields.iter().zip(f.values()) {
            if value.is_non_finite() {
                return Err(fmt_err(format!("field '{}' has a number JSON can't hold", field.name)));
            }
            if properties.insert(field.name.clone(), value.to_json()).is_some() {
                return Err(fmt_err(format!("field name '{}' occurs more than once", field.name)));
            }
        }
        let mut feature = json!({"type": "Feature", "properties": properties, "geometry": f.geometry().map(|g| crate::io::geometry_to_geojson_with(&g, f.zm().as_deref()))});
        if let Some(id) = originals.get(i).and_then(|f| f.get("id")) {
            feature["id"] = id.clone();
        }
        // Null and absent properties are distinct from an empty object in the source document.
        if ds.fields.is_empty()
            && let Some(template) = originals.get(i)
            && let Some(object) = feature.as_object_mut()
        {
            match template.get("properties") {
                Some(Json::Null) => {
                    object.insert("properties".into(), Json::Null);
                }
                None => {
                    object.remove("properties");
                }
                _ => {}
            }
        }
        let mut own = None;
        if let Some(geometry) = feature.get("geometry") {
            extent(geometry, &mut own);
        }
        if let Some(own) = own {
            grow(&mut total, own);
            // A row in its place keeps its own choice; after rows change, any box means boxes for all.
            let boxed = match originals.get(i) {
                Some(template) if !rows_changed => template.get("bbox").is_some(),
                _ => feature_boxes,
            };
            if boxed {
                let four = match originals.get(i).and_then(|t| t.get("bbox").map(|bbox| (t, bbox))) {
                    Some((template, bbox)) if !rows_changed => keeps_four(bbox, has_heights(template)),
                    _ => four_number_boxes,
                };
                feature["bbox"] = own.to_json(four);
            }
        }
        features.push(feature);
    }
    let mut out = match kind {
        "FeatureCollection" => {
            let mut out = json!({"type": "FeatureCollection", "features": features});
            if let Some(name) = original.get("name") {
                out["name"] = name.clone();
            }
            if let Some(bbox) = original.get("bbox") {
                let total = total.ok_or_else(|| fmt_err("its bbox can't be kept: no geometry is left to bound; export a copy instead"))?;
                out["bbox"] = total.to_json(keeps_four(bbox, heights));
            }
            out
        }
        "Feature" if features.len() == 1 => features.pop().ok_or_else(|| fmt_err("the feature is missing"))?,
        "Feature" => return Err(fmt_err("a single Feature can't hold added or removed rows; export a collection instead")),
        _ if ds.fields.is_empty() && features.len() == 1 => {
            features.first().and_then(|f| f.get("geometry")).cloned().ok_or_else(|| fmt_err("the geometry is missing"))?
        }
        _ => return Err(fmt_err("a bare geometry can't hold attributes or a different number of rows; export a collection instead")),
    };
    // A legacy `crs` member says the system the coordinates are in, which they're written in.
    if let (Some(crs), Some(object)) = (original.get("crs"), out.as_object_mut())
        && matches!(kind, "FeatureCollection" | "Feature")
    {
        object.insert("crs".into(), crs.clone());
    }
    keep_numbers(&mut out, original)?;
    Ok(out)
}

/// What a `bbox` bounds: west, south, east and north, and the lowest and highest height.
#[derive(Clone, Copy)]
struct Bounds {
    xy: [f64; 4],
    z: Option<[f64; 2]>,
}

impl Bounds {
    /// Six numbers when there are heights (RFC 7946 §5), unless the box is one that had `four`.
    fn to_json(self, four: bool) -> Json {
        let [w, s, e, n] = self.xy;
        match self.z {
            Some([low, high]) if !four => json!([w, s, low, e, n, high]),
            _ => json!(self.xy),
        }
    }
}

/// Whether a source box stays at four numbers: one of four over coordinates that already had
/// heights (#5861).
fn keeps_four(bbox: &Json, had_heights: bool) -> bool {
    had_heights && bbox.as_array().is_some_and(|a| a.len() == 4)
}

/// Whether a source feature has a box of six numbers.
fn has_six(feature: &Json) -> bool {
    feature.get("bbox").and_then(Json::as_array).is_some_and(|a| a.len() == 6)
}

/// Whether a source feature's geometry has heights.
fn has_heights(feature: &Json) -> bool {
    let mut bounds = None;
    if let Some(geometry) = feature.get("geometry") {
        extent(geometry, &mut bounds);
    }
    bounds.is_some_and(|b: Bounds| b.z.is_some())
}

/// Widens `acc` by the positions of a GeoJSON geometry: its `coordinates`, or the members of a
/// GeometryCollection. A null geometry adds nothing. The geometry was written by RustGIS from a
/// layer, or read into one, so its nesting is bounded.
fn extent(geometry: &Json, acc: &mut Option<Bounds>) {
    match geometry {
        Json::Array(items) if items.first().is_some_and(Json::is_number) => {
            if let (Some(x), Some(y)) = (items.first().and_then(Json::as_f64), items.get(1).and_then(Json::as_f64)) {
                let z = items.get(2).and_then(Json::as_f64).map(|z| [z, z]);
                grow(acc, Bounds { xy: [x, y, x, y], z });
            }
        }
        Json::Array(items) => items.iter().for_each(|item| extent(item, acc)),
        Json::Object(object) => {
            if let Some(coordinates) = object.get("coordinates") {
                extent(coordinates, acc);
            }
            if let Some(Json::Array(members)) = object.get("geometries") {
                members.iter().for_each(|member| extent(member, acc));
            }
        }
        _ => {}
    }
}

/// Widens `acc` to cover `other`.
fn grow(acc: &mut Option<Bounds>, other: Bounds) {
    let Some(bounds) = acc else {
        *acc = Some(other);
        return;
    };
    let ([aw, as_, ae, an], [w, s, e, n]) = (bounds.xy, other.xy);
    bounds.xy = [aw.min(w), as_.min(s), ae.max(e), an.max(n)];
    bounds.z = match (bounds.z, other.z) {
        (Some([a, b]), Some([c, d])) => Some([a.min(c), b.max(d)]),
        (a, b) => a.or(b),
    };
}

/// Keeps the original JSON number type where it says exactly the same decimal value. Geometry
/// coordinates are held as f64, but an untouched source `1` need not become `1.0`. Decimal text
/// is compared as the decimal it says, without rounding through f64, in fixed-point or exponent
/// form alike (`1e16` and `10000000000000000` match).
fn keep_numbers(out: &mut Json, original: &Json) -> Result<()> {
    keep_numbers_looking(out, original, &mut 0)
}

/// The values between two looks at Cancel in a walk over a document's values ([`keep_numbers`],
/// [`unique_keys`]): a look asks whether the run may go on (Cancel, and that the request's logins
/// are still the ones it began with), which costs more than a value, so a look for each value
/// took a sixth of a publish. A few thousand values take well under a millisecond.
const VALUES_PER_LOOK: usize = 4096;

/// Looks at Cancel at the first value and every [`VALUES_PER_LOOK`]th after, `looked` counting
/// them.
fn look_now(looked: &mut usize) -> Result<()> {
    if looked.is_multiple_of(VALUES_PER_LOOK) {
        crate::progress::check()?;
    }
    *looked = looked.wrapping_add(1);
    Ok(())
}

/// [`keep_numbers`], looking at Cancel as [`look_now`] says, `looked` counting the values seen.
fn keep_numbers_looking(out: &mut Json, original: &Json, looked: &mut usize) -> Result<()> {
    look_now(looked)?;
    match (out, original) {
        (Json::Number(a), Json::Number(b)) => {
            if a == b {
                *a = b.clone();
            } else {
                let (a_text, b_text) = (a.to_string(), b.to_string());
                if super::decimal(a_text.as_bytes()).zip(super::decimal(b_text.as_bytes())).is_some_and(|(a, b)| a == b) {
                    *a = b.clone();
                }
            }
        }
        (Json::Object(out), Json::Object(original)) => {
            for (key, value) in out {
                if let Some(old) = original.get(key) {
                    keep_numbers_looking(value, old, looked)?;
                }
            }
        }
        (Json::Array(out), Json::Array(original)) => {
            for (value, old) in out.iter_mut().zip(original) {
                keep_numbers_looking(value, old, looked)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Names the first member or array position a rebuild would change, without printing its
/// value: a member whose JSON type changes says from what to what, an array whose length changes
/// says so. Parsed JSON is depth-limited by serde; each key in this diagnostic is bounded.
fn difference(a: &Json, b: &Json) -> Option<String> {
    let (path, what) = differs(a, b)?;
    let path = if path.is_empty() { "the document".to_string() } else { path.join(".") };
    Some(match what {
        Some(what) => format!("{path}, whose {what}"),
        None => path,
    })
}

/// [`difference`]: the path to the first change, and what changes there beside the value.
fn differs(a: &Json, b: &Json) -> Option<(Vec<String>, Option<String>)> {
    if a == b {
        return None;
    }
    let kind = |v: &Json| match v {
        Json::Null => "null",
        Json::Bool(_) => "true or false",
        Json::Number(_) => "number",
        Json::String(_) => "text",
        Json::Array(_) => "array",
        Json::Object(_) => "object",
    };
    let within = |key: String, rest: Option<(Vec<String>, Option<String>)>| {
        rest.map(|(mut path, what)| {
            path.insert(0, key);
            (path, what)
        })
    };
    match (a, b) {
        (Json::Object(a), Json::Object(b)) => {
            for (key, value) in a {
                let shown: String = key.chars().take(80).collect();
                let Some(other) = b.get(key) else { return Some((vec![shown], None)) };
                if let Some(found) = within(shown, differs(value, other)) {
                    return Some(found);
                }
            }
            b.keys().find(|k| !a.contains_key(*k)).map(|k| (vec![k.chars().take(80).collect()], None))
        }
        (Json::Array(a), Json::Array(b)) if a.len() == b.len() => {
            a.iter().zip(b).enumerate().find_map(|(i, (a, b))| within(format!("[{i}]"), differs(a, b)))
        }
        (Json::Array(_), Json::Array(_)) => Some((Vec::new(), Some("length changes".into()))),
        _ if kind(a) != kind(b) => Some((Vec::new(), Some(format!("type changes ({} to {})", kind(a), kind(b))))),
        _ => Some((Vec::new(), None)),
    }
}

/// Refuses number text that a JSON writer would spell differently (including -0, trailing
/// decimal zeros and noncanonical exponent notation). Quotes and escapes are skipped, so numbers inside a
/// text attribute are untouched. JSON validity is checked separately by the deserializer.
fn canonical_numbers(text: &str) -> std::result::Result<(), String> {
    use std::fmt::Write as _;
    let b = text.as_bytes();
    let (mut i, mut quoted, mut checked) = (0usize, false, 0usize);
    let mut spelled = String::with_capacity(64);
    while let Some(&c) = b.get(i) {
        if i.saturating_sub(checked) >= 65536 {
            crate::progress::check().map_err(|e| e.to_string())?;
            checked = i;
        }
        if quoted {
            if c == b'\\' {
                i += 2;
                continue;
            }
            if c == b'"' {
                quoted = false;
            }
        } else if c == b'"' {
            quoted = true;
        } else if c == b'-' || c.is_ascii_digit() {
            let start = i;
            i += 1;
            while b.get(i).is_some_and(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
                i += 1;
            }
            let raw = text.get(start..i).ok_or("a number's text isn't valid")?;
            let number: serde_json::Number = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            spelled.clear();
            let _ = write!(&mut spelled, "{number}");
            if spelled != raw {
                let clip = |t: &str| if t.len() > 40 { format!("{}…", t.chars().take(40).collect::<String>()) } else { t.to_string() };
                return Err(format!("a number at byte {} ({}) would be spelled {} by a rewrite", start + 1, clip(raw), clip(&spelled)));
            }
            continue;
        }
        i += 1;
    }
    Ok(())
}

/// Rejects duplicate decoded keys and deeply nested containers at every depth without allocating a
/// JSON tree. Containers look at Cancel between members ([`look_now`]) and bound recursion to
/// serde's 128-level limit.
fn unique_keys(text: &str) -> std::result::Result<(), String> {
    unique_keys_depth(text, 0, &std::cell::Cell::new(0))
}

fn unique_keys_depth(text: &str, depth: usize, looked: &std::cell::Cell<usize>) -> std::result::Result<(), String> {
    struct Keys<'a>(usize, &'a std::cell::Cell<usize>);
    impl Keys<'_> {
        fn look<E: serde::de::Error>(&self) -> std::result::Result<(), E> {
            let mut n = self.1.get();
            let looked = look_now(&mut n);
            self.1.set(n);
            looked.map_err(E::custom)
        }
    }
    impl<'de> serde::de::Visitor<'de> for Keys<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a JSON object or array")
        }
        /// Decodes each key once and refuses duplicates before visiting its raw value.
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
            let mut keys = std::collections::HashSet::new();
            while let Some(key) = map.next_key::<String>()? {
                self.look()?;
                if !keys.insert(key.clone()) {
                    return Err(serde::de::Error::custom(format!("duplicate key '{}'", key.chars().take(80).collect::<String>())));
                }
                let raw: &serde_json::value::RawValue = map.next_value()?;
                unique_keys_depth(raw.get(), self.0 + 1, self.1).map_err(serde::de::Error::custom)?;
            }
            Ok(())
        }
        /// Borrows each element's JSON so the traversal doesn't allocate another array.
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<(), A::Error> {
            while let Some(raw) = seq.next_element::<&serde_json::value::RawValue>()? {
                self.look()?;
                unique_keys_depth(raw.get(), self.0 + 1, self.1).map_err(serde::de::Error::custom)?;
            }
            Ok(())
        }
    }
    if matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'[')) {
        // Match serde_json's whole-document nesting limit: up to 127 open containers from the
        // document root (a scalar inside the 127th is accepted; opening the 128th is rejected).
        if depth >= 127 {
            return Err("recursion limit exceeded".into());
        }
        serde::de::Deserializer::deserialize_any(&mut serde_json::Deserializer::from_str(text), Keys(depth, looked))
            .map_err(|e| e.to_string())
    } else {
        // Still validate primitive JSON syntax at root or leaves.
        let mut de = serde_json::Deserializer::from_str(text);
        let _: serde::de::IgnoredAny = serde::Deserialize::deserialize(&mut de).map_err(|e| e.to_string())?;
        de.end().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    const SOURCE: &str = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;

    /// A whole-read GeoJSON and the same sync point Add Data takes.
    fn loaded(text: &str) -> (tempfile::TempDir, std::path::PathBuf, Dataset, Synced) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.geojson");
        std::fs::write(&path, text).unwrap();
        let ds = crate::io::read_path(&path).unwrap().0;
        let sync = Synced::record(FileSync::read(&path).unwrap(), &ds).unwrap();
        (dir, path, ds, sync)
    }

    /// GeoJSON publishing refuses an oversized original with vector recovery advice.
    #[test]
    fn oversized_geojson_publish_gives_vector_advice() {
        use crate::io::{FileSizeAdvice, file_size_error_args, max_bytes};

        let (_dir, path, ds, mut sync) = loaded(SOURCE);
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(max_bytes() + 1).unwrap();
        sync.files = FileSync::read(&path).unwrap();

        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        let limit = (max_bytes() >> 20).to_string();
        assert_eq!(file_size_error_args(&error), Some((path.to_str().unwrap(), limit.as_str(), FileSizeAdvice::Vector)));
        assert_eq!(std::fs::metadata(&path).unwrap().len(), max_bytes() + 1);
    }

    /// A layer is published with its properties in its fields' order, so the file reads back as
    /// the layer is and the layer keeps its order (#4196). A layer whose sync record was taken
    /// before, when the reader sorted each feature's keys, still publishes, in its own order.
    #[test]
    fn a_layer_publishes_in_its_field_order_and_an_older_record_still_matches() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"a","zeta":1,"Beta":2,"alpha":3,"Name":"b"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let names = |ds: &Dataset| ds.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
        let edited = |ds: &Dataset, field: &str| {
            let mut ds = ds.clone();
            let at = ds.field_index(field).unwrap();
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            if let Some(v) = rows.first_mut().and_then(|f| f.attrs.get_mut(at)) {
                *v = Value::Int(9);
            }
            ds.features = rows.into();
            ds
        };
        let (_dir, path, ds, sync) = loaded(text);
        assert_eq!(names(&ds), ["name", "zeta", "Beta", "alpha", "Name"]);
        let ds = edited(&ds, "zeta");
        let published = geojson(&ds, &path, &sync).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains(r#""properties":{"name":"a","zeta":9,"Beta":2,"alpha":3,"Name":"b"}"#), "{written}");
        assert_eq!(names(&published.read), names(&ds));
        assert_eq!(published.rows, crate::sync::rows_digest(&ds).unwrap());
        // As a project saved before #4196 holds it: each feature's keys sorted (two of them told
        // apart only by case), and its record so: the layer as the same file written sorted reads.
        let (_dir, path, _, _) = loaded(text);
        let sorted =
            text.replace(r#""name":"a","zeta":1,"Beta":2,"alpha":3,"Name":"b""#, r#""Beta":2,"Name":"b","alpha":3,"name":"a","zeta":1"#);
        let before = crate::io::read_geojson(&sorted, "parcels.geojson").unwrap().0;
        assert_eq!(names(&before), ["Beta", "Name", "alpha", "name", "zeta"]);
        let sync = Synced::record(FileSync::read(&path).unwrap(), &before).unwrap();
        let published = geojson(&edited(&before, "zeta"), &path, &sync).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains(r#""properties":{"Beta":2,"Name":"b","alpha":3,"name":"a","zeta":9}"#), "{written}");
        assert_eq!(names(&published.read), names(&before));
    }

    /// A file that reads back as the layer is, to the bit, takes the layer's digests made before;
    /// one that reads back otherwise (a number in the text field, which the file then reads back
    /// as a number field) is hashed as it reads. Either way the record is the file's as it reads.
    #[test]
    fn a_file_read_back_to_the_bit_takes_the_layers_digests() {
        for (value, same) in [(Value::Text("Jones".into()), true), (Value::Int(1), false)] {
            let (_dir, path, mut ds, sync) = loaded(SOURCE);
            ds.features.set_value(0, 0, value);
            let known = crate::sync::Known::of(&ds, true).unwrap();
            let published = geojson_known(&known, &path, &sync).unwrap();
            let (again, _) = crate::io::read_path(&path).unwrap();
            assert_eq!((published.rows, published.native), crate::sync::digests(&again).unwrap());
            assert_eq!(Some(published.rows) == known.rows(), same);
        }
    }

    /// Mutates an attribute through the shared feature container's copy-on-write API.
    fn rename_owner(ds: &mut Dataset, owner: &str) {
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows.first_mut().unwrap().attrs[0] = Value::Text(owner.into());
        ds.features = rows.into();
    }

    /// A Cancel at any of a publish's checks stops it as a cancellation, not a refusal, and leaves
    /// the file as it was: in each pass over a collection with a box, and over a single Feature.
    #[test]
    fn a_cancel_at_any_check_stops_as_a_cancellation() {
        use crate::progress::tests::Counted;
        let boxed = r#"{"type":"FeatureCollection","bbox":[1,2,3,4],"features":[{"type":"Feature","properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}},{"type":"Feature","properties":{"owner":"Lee"},"geometry":{"type":"Point","coordinates":[3,4]}}]}"#;
        let single = r#"{"type":"Feature","properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}}"#;
        for text in [boxed, single] {
            let finished = (0..1000).find(|&at| {
                let (_dir, path, mut ds, sync) = loaded(text);
                rename_owner(&mut ds, "Jones");
                let probe = std::sync::Arc::new(Counted { after_checks: Some(at), ..Default::default() });
                let result = {
                    let _installed = crate::progress::install(Some(probe));
                    geojson(&ds, &path, &sync)
                };
                if let Err(e) = &result {
                    assert!(matches!(e, crate::DataError::Cancelled), "cancelled at check {at}: {e}");
                    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
                }
                result.is_ok()
            });
            assert!(finished.is_some_and(|at| at > 0), "{finished:?}");
        }
    }

    #[test]
    fn an_attribute_edit_keeps_source_members_and_integer_coordinates() {
        let (_dir, path, mut ds, sync) = loaded(SOURCE);
        rename_owner(&mut ds, "Jones");
        let out = geojson(&ds, &path, &sync).unwrap();
        assert!(out.notes.is_empty());
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(serde_json::from_str::<Json>(&text).unwrap(), serde_json::from_str::<Json>(&SOURCE.replace("Smith", "Jones")).unwrap());
        assert!(text.contains("[1,2]"));
        assert!(out.files.changed(&path).unwrap().is_empty());
        let sync = Synced { files: out.files, rows: out.rows, native: None };
        rename_owner(&mut ds, "Taylor");
        geojson(&ds, &path, &sync).unwrap();
    }

    /// A link present at load or introduced after the first fingerprint check stays intact.
    #[cfg(unix)]
    #[test]
    fn a_linked_source_is_refused_even_when_introduced_during_preparation() {
        struct Linked {
            path: std::path::PathBuf,
            target: std::path::PathBuf,
            changed: std::sync::atomic::AtomicBool,
        }
        impl Linked {
            /// Replaces the entry with a link to identical bytes, so fingerprint checks alone pass.
            fn link(&self) {
                std::fs::rename(&self.path, &self.target).unwrap();
                std::os::unix::fs::symlink(&self.target, &self.path).unwrap();
            }
        }
        impl crate::progress::Probe for Linked {
            /// Changes the source entry without requesting cancellation.
            fn cancelled(&self) -> bool {
                false
            }
            /// Installs the link when row hashing starts, after the initial file check.
            fn begin(&self, total: u64) {
                if total == 1 && !self.changed.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    self.link();
                }
            }
            /// Progress is irrelevant to this source-change probe.
            fn advance(&self, _: u64) {}
        }
        for during in [false, true] {
            let (dir, path, mut ds, sync) = loaded(SOURCE);
            rename_owner(&mut ds, "Jones");
            let target = dir.path().join("original.geojson");
            let probe = std::sync::Arc::new(Linked { path: path.clone(), target: target.clone(), changed: false.into() });
            if !during {
                probe.link();
            }
            let e = {
                let _installed = crate::progress::install(during.then_some(probe as std::sync::Arc<dyn crate::progress::Probe>));
                geojson(&ds, &path, &sync).err().unwrap().to_string()
            };
            assert!(e.contains("symbolic link") && e.contains("nothing was written"), "{e}");
            assert_eq!(std::fs::read_link(&path).unwrap(), target);
            assert_eq!(std::fs::read_to_string(target).unwrap(), SOURCE);
            assert!(sync.files.changed(&path).unwrap().is_empty());
        }
    }

    /// A file with a legacy `crs` member keeps it, and is written back in its system: an edited
    /// point lands where it was put, in the file's own coordinates.
    #[test]
    fn a_legacy_crs_member_is_kept_and_the_layer_written_back_in_it() {
        let lv95 = r#"{"type":"FeatureCollection","crs":{"type":"name","properties":{"name":"urn:ogc:def:crs:EPSG::2056"}},"features":[{"type":"Feature","properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[2600000,1200000]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(lv95);
        let system = crate::raster::Crs::from_epsg(2056).unwrap();
        assert_eq!(ds.coord_crs(), system);
        rename_owner(&mut ds, "Jones");
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows.first_mut().unwrap().geometry = Some(crate::Geometry::Point(rustgis_geom::Coord::new(2_600_010.5, 1_200_020.0)));
        ds.features = rows.into();
        let out = geojson(&ds, &path, &sync).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let want = lv95.replace("Smith", "Jones").replace("[2600000,1200000]", "[2600010.5,1200020.0]");
        assert_eq!(serde_json::from_str::<Json>(&text).unwrap(), serde_json::from_str::<Json>(&want).unwrap());
        assert_eq!(out.read.coord_crs(), system);
        // And again from what it wrote.
        let sync = Synced { files: out.files, rows: out.rows, native: out.native };
        rename_owner(&mut ds, "Taylor");
        geojson(&ds, &path, &sync).unwrap();
        // A `crs` of null says nothing and is kept as it is.
        let null = SOURCE.replace("\"features\":[", "\"crs\":null,\"features\":[");
        let (_dir, path, mut ds, sync) = loaded(&null);
        rename_owner(&mut ds, "Jones");
        geojson(&ds, &path, &sync).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().contains("\"crs\":null"));
        // A layer whose system was defined again isn't written into a file that says the old one.
        let (_dir, path, ds, sync) = loaded(lv95);
        let redefined = crate::io::define_projection(&ds, crate::raster::Crs::from_epsg(21781).unwrap()).unwrap();
        let e = geojson(&redefined, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("EPSG:2056") && e.contains("EPSG:21781") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), lv95);
    }

    #[test]
    fn a_changed_source_is_left_untouched() {
        let (_dir, path, mut ds, sync) = loaded(SOURCE);
        rename_owner(&mut ds, "Jones");
        let changed = SOURCE.replace("Smith", "Someone else");
        std::fs::write(&path, &changed).unwrap();
        assert!(geojson(&ds, &path, &sync).err().unwrap().to_string().contains("changed since"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), changed);
    }

    #[test]
    fn a_lossy_rewrite_is_refused_without_changing_the_file() {
        for text in [
            SOURCE.replace("\"type\":\"FeatureCollection\"", "\"type\":\"FeatureCollection\",\"custom\":42"),
            SOURCE.replace("\"type\":\"Point\"", "\"type\":\"Point\",\"bbox\":[1,2,1,2]"),
            SOURCE.replace("[1,2]", "[1,2,3,4]"),
            SOURCE.replace("\"features\":[", "\"bbox\":[0,0,9,9],\"features\":["),
            SOURCE.replace("[1,2]", "[1.00,2]"),
            SOURCE.replace("\"owner\":\"Smith\"", "\"owner\":\"Lost\",\"owner\":\"Smith\""),
            SOURCE.replace("\"owner\":\"Smith\"", "\"owner\":{\"name\":\"Smith\"}"),
        ] {
            let (_dir, path, ds, sync) = loaded(&text);
            let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
            assert!(error.contains("nothing was written"), "{error}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
    }

    /// The refusals say why: a member whose type a rewrite changes says from what to what, number
    /// text names the writer's spelling, and a file the reader can't read whole says what it said
    /// rather than blaming rows the layer changed.
    #[test]
    fn refusals_give_the_reason() {
        let mixed = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"age":4},"geometry":{"type":"Point","coordinates":[1,2]}},{"type":"Feature","properties":{"age":"old"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let (_dir, path, ds, sync) = loaded(mixed);
        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("would change features.[0].properties.age, whose type changes (number to text);"), "{error}");
        assert!(!error.contains("value or size"), "{error}");

        let small = SOURCE.replace("[1,2]", "[1,0.000004]");
        let (_dir, path, ds, sync) = loaded(&small);
        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("(0.000004) would be spelled 4e-6 by a rewrite"), "{error}");

        let unreadable = SOURCE
            .replace("]}", r#",{"type":"Feature","properties":{"owner":"Gone"},"geometry":{"type":"Point","coordinates":"nowhere"}}]}"#);
        let (_dir, path, ds, sync) = loaded(&unreadable);
        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("reading it isn't lossless") && !error.contains("reordered"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), unreadable);
    }

    /// Heights go back to the file with an edit: those of the features left alone, and new ones.
    #[test]
    fn heights_are_published() {
        use crate::{Shape, Zm, ZmDrops};
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2,30]}},{"type":"Feature","properties":{"owner":"Jones"},"geometry":{"type":"LineString","coordinates":[[3,4,0],[5,6]]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        let line = ds.features.geometry(1).unwrap().into_owned();
        let zm = Zm::new(Some(vec![7.5, f64::NAN]), None).unwrap();
        ds.features.set_shape(1, Some(Shape::with_zm(line, zm).unwrap()), &mut ZmDrops::default());
        let notes = geojson(&ds, &path, &sync).unwrap().notes;
        // Right as written, but a program that gives a line one number of dimensions reads a 0.
        assert!(notes.len() == 1 && notes[0].loss.is_none(), "{notes:?}");
        assert!(notes[0].text.contains("1 feature(s)") && notes[0].text.contains("at some of their vertices only"), "{notes:?}");
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let expected: Json = serde_json::from_str(text).unwrap();
        assert_eq!(written["features"][0], expected["features"][0]);
        assert_eq!(written["features"][1]["geometry"]["coordinates"], json!([[3, 4, 7.5], [5, 6]]));
    }

    /// GeoJSON has no place for a measure: a layer given one is refused, its file left as it is. A
    /// list of measures with no value in it leaves nothing out.
    #[test]
    fn measures_are_refused() {
        use crate::{Shape, Zm, ZmDrops};
        for (m, refused) in [(4.0, true), (f64::NAN, false)] {
            let (_dir, path, mut ds, sync) = loaded(SOURCE);
            let g = ds.features.geometry(0).unwrap().into_owned();
            let n = g.coord_count();
            let zm = Zm::new(Some(vec![5.0; n]), Some(vec![m; n])).unwrap();
            ds.features.set_shape(0, Some(Shape::with_zm(g, zm).unwrap()), &mut ZmDrops::default());
            let done = geojson(&ds, &path, &sync);
            let same = std::fs::read_to_string(&path).unwrap() == SOURCE;
            assert_eq!((done.is_err(), same), (refused, refused), "{m}");
            if let Err(e) = done {
                assert!(e.to_string().contains("1 feature(s) of the layer have M values (measures)"), "{e}");
            }
        }
    }

    #[test]
    fn a_bbox_is_recomputed_from_the_edited_geometry() {
        let text = r#"{"type":"FeatureCollection","bbox":[1,2,5,6],"features":[{"type":"Feature","bbox":[1,2,1,2],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}},{"type":"Feature","bbox":[3,4,5,6],"properties":{"owner":"Jones"},"geometry":{"type":"LineString","coordinates":[[3,4],[5,6]]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        rename_owner(&mut ds, "Taylor");
        geojson(&ds, &path, &sync).unwrap();
        let parsed = |t: &str| serde_json::from_str::<Json>(t).unwrap();
        assert_eq!(parsed(&std::fs::read_to_string(&path).unwrap()), parsed(&text.replace("Smith", "Taylor")));
        let (_dir, path, mut ds, sync) = loaded(text);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows.first_mut().unwrap().geometry = Some(crate::Geometry::Point(crate::Coord::new(7.5, 0.0)));
        ds.features = rows.into();
        geojson(&ds, &path, &sync).unwrap();
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["bbox"], json!([3.0, 0.0, 7.5, 6]));
        assert_eq!(written["features"][0]["bbox"], json!([7.5, 0.0, 7.5, 0.0]));
        assert_eq!(written["features"][1]["bbox"], json!([3, 4, 5, 6]));
        // A row removed shrinks the collection's box; one added gets a box of its own.
        let (_dir, path, mut ds, sync) = loaded(text);
        let mut rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        let mut added = rows.first().unwrap().clone();
        added.geometry = Some(crate::Geometry::Point(crate::Coord::new(4.0, 5.0)));
        rows.push(added);
        ds.features = rows.into();
        geojson(&ds, &path, &sync).unwrap();
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["bbox"], json!([3.0, 4.0, 5, 6]));
        assert_eq!(written["features"][1]["bbox"], json!([4.0, 5.0, 4.0, 5.0]));
    }

    /// A box of six numbers over coordinates with heights is kept up to date (RFC 7946 §5, #5861).
    #[test]
    fn a_bbox_with_heights_is_published_and_recomputed() {
        let text = r#"{"type":"FeatureCollection","bbox":[1,2,7,5,6,9],"features":[{"type":"Feature","bbox":[1,2,7,1,2,7],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2,7]}},{"type":"Feature","bbox":[3,4,8,5,6,9],"properties":{"owner":"Jones"},"geometry":{"type":"LineString","coordinates":[[3,4,8],[5,6,9]]}}]}"#;
        let single =
            r#"{"type":"Feature","bbox":[1,2,7,1,2,7],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2,7]}}"#;
        for text in [text, single] {
            let (_dir, path, mut ds, sync) = loaded(text);
            rename_owner(&mut ds, "Taylor");
            geojson(&ds, &path, &sync).unwrap();
            let parsed = |t: &str| serde_json::from_str::<Json>(t).unwrap();
            assert_eq!(parsed(&std::fs::read_to_string(&path).unwrap()), parsed(&text.replace("Smith", "Taylor")));
        }
        // A row removed takes its heights out of the collection's box.
        let (_dir, path, mut ds, sync) = loaded(text);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        geojson(&ds, &path, &sync).unwrap();
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["bbox"], json!([3.0, 4.0, 8.0, 5, 6, 9]));
    }

    /// Features given heights get a box of six; a file that had heights and a box of four keeps
    /// four (#5861).
    #[test]
    fn a_bbox_gains_heights_only_when_the_file_had_none() {
        let flat = r#"{"type":"FeatureCollection","bbox":[1,2,1,2],"features":[{"type":"Feature","bbox":[1,2,1,2],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let tall = flat.replace("[1,2]}", "[1,2,7]}");
        let publish = |text: &str, height: f64| {
            let (_dir, path, mut ds, sync) = loaded(text);
            let point = crate::Geometry::Point(crate::Coord::new(1.0, 2.0));
            let shape = crate::Shape::with_zm(point, crate::Zm::new(Some(vec![height]), None).unwrap()).unwrap();
            ds.features.set_shape(0, Some(shape), &mut crate::ZmDrops::default());
            geojson(&ds, &path, &sync).unwrap();
            serde_json::from_str::<Json>(&std::fs::read_to_string(&path).unwrap()).unwrap()
        };
        let written = publish(flat, 7.0);
        assert_eq!(written["bbox"], json!([1, 2, 7.0, 1.0, 2.0, 7.0]));
        assert_eq!(written["features"][0]["bbox"], json!([1, 2, 7.0, 1.0, 2.0, 7.0]));
        let written = publish(&tall, 9.0);
        assert_eq!(written["bbox"], json!([1, 2, 1, 2]));
        assert_eq!(written["features"][0]["bbox"], json!([1, 2, 1, 2]));
    }

    /// Boxes of four numbers over heights stay four after rows are removed and added (#5861).
    #[test]
    fn four_number_boxes_over_heights_stay_four_when_rows_change() {
        let text = r#"{"type":"FeatureCollection","bbox":[1,2,3,4],"features":[{"type":"Feature","bbox":[1,2,1,2],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2,7]}},{"type":"Feature","bbox":[3,4,3,4],"properties":{"owner":"Jones"},"geometry":{"type":"Point","coordinates":[3,4,8]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        let mut rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        rows.push(rows.first().unwrap().clone());
        rows.push(rows.first().unwrap().clone());
        ds.features = rows.into();
        geojson(&ds, &path, &sync).unwrap();
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["features"].as_array().unwrap().len(), 3);
        assert_eq!(written["bbox"].as_array().unwrap().len(), 4, "{written}");
        for feature in written["features"].as_array().unwrap() {
            assert_eq!(feature["bbox"].as_array().unwrap().len(), 4, "{written}");
        }
    }

    /// Where the file mixes boxes of four and six numbers, rows that move get six: no box loses
    /// its heights (#5861).
    #[test]
    fn mixed_boxes_keep_their_heights_when_rows_change() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","bbox":[1,2,1,2],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2,7]}},{"type":"Feature","bbox":[3,4,8,3,4,8],"properties":{"owner":"Jones"},"geometry":{"type":"Point","coordinates":[3,4,8]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        geojson(&ds, &path, &sync).unwrap();
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["features"][0]["bbox"], json!([3.0, 4.0, 8.0, 3.0, 4.0, 8.0]));
    }

    #[test]
    fn a_feature_without_a_bbox_keeps_none_beside_one_that_has_it() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","bbox":[1,2,1,2],"properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}},{"type":"Feature","properties":{"owner":"Jones"},"geometry":{"type":"Point","coordinates":[3,4]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        rename_owner(&mut ds, "Taylor");
        geojson(&ds, &path, &sync).unwrap();
        let written: Json = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written["features"][0]["bbox"], json!([1, 2, 1, 2]));
        assert!(written["features"][1].get("bbox").is_none());
    }

    #[test]
    fn a_collection_bbox_with_nothing_left_to_bound_is_refused() {
        let text = r#"{"type":"FeatureCollection","bbox":[1,2,1,2],"features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        ds.features = Vec::new().into();
        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("no geometry is left to bound"), "{error}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[test]
    fn renamed_properties_are_reported_and_an_empty_schema_is_refused() {
        let (_dir, path, mut ds, sync) = loaded(SOURCE);
        ds.fields.first_mut().unwrap().name = "new_owner".into();
        let published = geojson(&ds, &path, &sync).unwrap();
        assert_eq!(published.notes.len(), 1);
        assert!(published.notes.first().unwrap().contains("1 properties left out"));
        assert!(published.notes.first().unwrap().contains("owner"));
        let written = std::fs::read_to_string(&path).unwrap();
        let sync = Synced { files: published.files, rows: published.rows, native: None };
        ds.features = Vec::new().into();
        assert!(geojson(&ds, &path, &sync).err().unwrap().to_string().contains("empty collection has no schema"));
        assert_eq!(std::fs::read_to_string(path).unwrap(), written);
    }

    /// Changes the real source as its first row digest starts, after the initial fingerprint
    /// check. The final source check must keep those external bytes rather than place the stage.
    #[test]
    fn a_source_changed_during_validation_is_not_overwritten() {
        struct ChangedDuringRead {
            path: std::path::PathBuf,
            text: String,
            changed: std::sync::atomic::AtomicBool,
        }
        impl crate::progress::Probe for ChangedDuringRead {
            fn cancelled(&self) -> bool {
                false
            }
            /// Simulates another writer when row hashing starts after the initial file check.
            fn begin(&self, total: u64) {
                if total == 1 && !self.changed.swap(true, std::sync::atomic::Ordering::Relaxed) {
                    std::fs::write(&self.path, &self.text).unwrap();
                }
            }
            fn advance(&self, _: u64) {}
        }
        let (_dir, path, mut ds, sync) = loaded(SOURCE);
        rename_owner(&mut ds, "Jones");
        let text = SOURCE.replace("Smith", "Other");
        {
            let probe = std::sync::Arc::new(ChangedDuringRead { path: path.clone(), text: text.clone(), changed: false.into() });
            let _installed = crate::progress::install(Some(probe));
            assert!(geojson(&ds, &path, &sync).err().unwrap().to_string().contains("changed since"));
        }
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[test]
    fn external_feature_ids_survive_edits_but_refuse_row_changes() {
        let text = SOURCE.replace("\"properties\":", "\"id\":\"parcel-17\",\"properties\":");
        let (_dir, path, mut ds, sync) = loaded(&text);
        rename_owner(&mut ds, "Jones");
        let out = geojson(&ds, &path, &sync).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains("parcel-17"));
        let sync = Synced { files: out.files, rows: out.rows, native: None };
        ds.features = Vec::new().into();
        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("feature ids"), "{error}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), written);
    }

    #[test]
    fn mixed_property_shapes_refuse_row_changes() {
        let text = r#"{"type":"FeatureCollection","features":[{"type":"Feature","geometry":{"type":"Point","coordinates":[1,2]}},{"type":"Feature","properties":null,"geometry":{"type":"Point","coordinates":[3,4]}}]}"#;
        let (_dir, path, mut ds, sync) = loaded(text);
        assert!(ds.fields.is_empty());
        ds.features = ds.features.iter().skip(1).cloned().collect::<Vec<_>>().into();
        let error = geojson(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("mix absent, null and empty properties"), "{error}");
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);
    }

    #[test]
    fn a_single_feature_and_bare_geometry_keep_their_document_type() {
        for text in [
            r#"{"type":"Feature","properties":{"owner":"Smith"},"geometry":{"type":"Point","coordinates":[1,2]}}"#,
            r#"{"type":"Point","coordinates":[1,2]}"#,
        ] {
            let (_dir, path, mut ds, sync) = loaded(text);
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            rows.first_mut().unwrap().geometry = Some(crate::Geometry::Point(crate::Coord::new(3.0, 4.0)));
            ds.features = rows.into();
            geojson(&ds, &path, &sync).unwrap();
            let original: Json = serde_json::from_str(text).unwrap();
            let written: Json = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            assert_eq!(written.get("type"), original.get("type"));
        }
    }

    #[test]
    fn unique_keys_matches_serde_whole_document_nesting_limit() {
        let nested = |depth: usize| format!("{}1{}", "[".repeat(depth), "]".repeat(depth));
        assert!(unique_keys(&nested(127)).is_ok());
        assert!(unique_keys(&nested(128)).is_err());
    }
}
